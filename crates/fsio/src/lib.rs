//! File access.
//!
//! Source media is reached only through [`SourceFs`], whose handles can read
//! and seek but cannot write (invariant 1: the app never modifies, moves,
//! renames or deletes source media). Every byte the app writes goes through
//! [`write::WriteGate`], the allow-list.
//!
//! Listing uses the per-OS fast path measured in `spikes/scanbench`:
//! `getattrlistbulk` on macOS (M1). Windows (`FindFirstFileExW`) and Linux
//! (`getdents64` + `statx`) use `std::fs` until M5. No path requests the four
//! attributes that cost 250–315× on NFS (Finder info, access rights, total
//! size, resource fork).

pub mod copier;
pub mod hash;
#[cfg(target_os = "macos")]
mod mac;
pub mod trash;
pub mod volume;
pub mod write;

pub use copier::{CopyError, ImportCopier, ImportFile, ImportFolderScheme, ImportGroup, ImportNameScheme, ImportPreset, VerifiedCopy};
pub use hash::{content_hash_v2, sample_hash_v2};
pub use trash::{SystemTrashBackend, TrashBackend, TrashCandidate, TrashGate, TrashOutcome, TrashedGroup, TrashedMove};
pub use volume::{Volume, VolumeEntry, VolumeEvent, VolumeRegistry, VolumeWatcher, eject_volume, mounted_volumes, probe};

/// Returns the local machine's hostname for advisory lock attribution.
pub fn hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: valid buffer and length for `gethostname`.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) } == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(s) = std::str::from_utf8(&buf[..end])
                && !s.is_empty()
            {
                return s.to_owned();
            }
        }
    }
    std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_owned())
}

/// Checks whether a process ID is currently alive on this host (`kill(pid, 0)` on Unix).
pub fn is_process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 checks process existence without delivering a signal.
        let r = unsafe { libc::kill(pid, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

/// One directory entry. Symlinks are reported, not followed.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: OsString,
    pub kind: EntryKind,
    pub size: u64,
    /// Modification date: the sort key (creation dates are reset by copies).
    pub modified: Option<SystemTime>,
}

/// Read-only access to source media.
pub trait SourceFs: Send + Sync {
    fn list_dir(&self, dir: &Path) -> io::Result<Vec<Entry>>;
    fn open(&self, path: &Path) -> io::Result<SourceFile>;
}

/// A source file opened for reading only. It has no write methods, and the
/// descriptor underneath is opened read-only, so even unsafe code holding the
/// raw descriptor cannot write through it.
#[derive(Debug)]
pub struct SourceFile {
    file: File,
}

impl SourceFile {
    pub fn len(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }
}

impl Read for SourceFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Seek for SourceFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

/// The local file system (and network volumes mounted into it).
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalFs;

impl SourceFs for LocalFs {
    #[cfg(target_os = "macos")]
    fn list_dir(&self, dir: &Path) -> io::Result<Vec<Entry>> {
        mac::list_dir(dir)
    }

    #[cfg(not(target_os = "macos"))]
    fn list_dir(&self, dir: &Path) -> io::Result<Vec<Entry>> {
        std_list_dir(dir)
    }

    fn open(&self, path: &Path) -> io::Result<SourceFile> {
        match std::fs::OpenOptions::new().read(true).open(path) {
            Ok(file) => Ok(SourceFile { file }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Some(resolved) = resolve_unicode_normalized_path(path) {
                    let file = std::fs::OpenOptions::new().read(true).open(&resolved)?;
                    return Ok(SourceFile { file });
                }
                Err(e)
            }
            Err(e) => Err(e),
        }
    }
}

/// Resolves a path stored in NFC form when the on-disk file system is
/// byte-exact (e.g. Linux ext4) and the actual file or an ancestor directory
/// uses a canonically equivalent Unicode spelling such as NFD (`A\u{0308}`).
///
/// Zero overhead on pure-ASCII paths or whenever direct `open()` succeeds.
pub fn resolve_unicode_normalized_path(path: &Path) -> Option<PathBuf> {
    use unicode_normalization::UnicodeNormalization;

    let raw = path.to_str()?;
    if raw.is_ascii() {
        return None;
    }

    // Fast path: try NFD-normalizing just the filename when the parent exists.
    if let (Some(parent), Some(fname)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
        && parent.exists()
    {
        let nfd_name: String = fname.nfd().collect();
        if nfd_name != fname {
            let candidate = parent.join(&nfd_name);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }

    // General path: walk from the deepest existing ancestor down component by
    // component, matching any component whose NFC spelling equals the target.
    let mut missing_tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path;
    while !cur.exists() {
        let name = cur.file_name()?;
        missing_tail.push(name.to_os_string());
        cur = cur.parent()?;
        if cur.as_os_str().is_empty() {
            return None;
        }
    }
    let mut resolved = cur.to_path_buf();
    for seg in missing_tail.into_iter().rev() {
        let direct = resolved.join(&seg);
        if direct.exists() {
            resolved = direct;
            continue;
        }
        let seg_str = seg.to_str()?;
        let seg_nfc: String = seg_str.nfc().collect();
        let mut found = None;
        for entry in std::fs::read_dir(&resolved).ok()? {
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            if let Some(s) = name.to_str()
                && s.nfc().eq(seg_nfc.chars())
            {
                found = Some(entry.path());
                break;
            }
        }
        resolved = found?;
    }
    Some(resolved)
}

/// The portable listing: one `lstat` per entry. Used where no fast path exists
/// yet, and as the reference the fast paths are tested against.
pub fn std_list_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            // `DirEntry::metadata` does not follow symlinks.
            let meta = entry.metadata()?;
            let ft = meta.file_type();
            let kind = if ft.is_symlink() {
                EntryKind::Symlink
            } else if ft.is_dir() {
                EntryKind::Dir
            } else if ft.is_file() {
                EntryKind::File
            } else {
                EntryKind::Other
            };
            out.push(Entry { name: entry.file_name(), kind, size: meta.len(), modified: meta.modified().ok() });
        }
        Ok(out)
    }
}

/// Reads up to `buf.len()` bytes from the start of a source file. Returns how
/// many were read (fewer only at the end of the file).
pub fn read_prefix(file: &mut SourceFile, buf: &mut [u8]) -> io::Result<usize> {
    file.seek(SeekFrom::Start(0))?;
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

/// A file found by [`walk`].
#[derive(Clone, Debug)]
pub struct Found {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// Lists every regular file under `root`, depth first. Hidden entries (a
/// leading `.`) are skipped, symlinks are not followed, and unreadable
/// folders are counted, not fatal.
pub fn walk(fs: &dyn SourceFs, root: &Path) -> io::Result<(Vec<Found>, usize)> {
    let mut files = Vec::new();
    let mut unreadable = 0;
    let mut stack = vec![root.to_path_buf()];
    let mut first = true;
    while let Some(dir) = stack.pop() {
        let entries = match fs.list_dir(&dir) {
            Ok(e) => e,
            Err(e) if first => return Err(e),
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        first = false;
        for entry in entries {
            if entry.name.as_encoded_bytes().first() == Some(&b'.') {
                continue;
            }
            let path = dir.join(&entry.name);
            match entry.kind {
                EntryKind::Dir => stack.push(path),
                EntryKind::File => files.push(Found { path, size: entry.size, modified: entry.modified }),
                EntryKind::Symlink | EntryKind::Other => {}
            }
        }
    }
    Ok((files, unreadable))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_without_hidden_or_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join("a/b/x.jpg"), b"x").unwrap();
        std::fs::write(root.join("a/y.mov"), b"yy").unwrap();
        std::fs::write(root.join(".hidden/z.jpg"), b"z").unwrap();
        std::fs::write(root.join(".DS_Store"), b"").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("a"), root.join("loop")).unwrap();
        let (mut found, unreadable) = walk(&LocalFs, root).unwrap();
        found.sort_by(|a, b| a.path.cmp(&b.path));
        let names: Vec<_> = found.iter().map(|f| f.path.strip_prefix(root).unwrap().to_path_buf()).collect();
        assert_eq!(names, vec![PathBuf::from("a/b/x.jpg"), PathBuf::from("a/y.mov")]);
        assert_eq!(unreadable, 0);
        let mut f = LocalFs.open(&root.join("a/y.mov")).unwrap();
        let mut s = String::new();
        f.read_to_string(&mut s).unwrap();
        assert_eq!(s, "yy");
    }

    /// The fast listing must report exactly what the portable one does.
    #[test]
    fn fast_listing_matches_std() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        // NFD name, as macOS file systems may hand it over, a long name and an empty file.
        std::fs::write(root.join("A\u{0308}pfel.jpg"), vec![7u8; 1234]).unwrap();
        std::fs::write(root.join(format!("{}.arw", "x".repeat(200))), b"raw").unwrap();
        std::fs::write(root.join("empty.mov"), b"").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("sub"), root.join("link")).unwrap();
        for i in 0..600 {
            std::fs::write(root.join("sub").join(format!("{i:04}.jpg")), [0u8; 3]).unwrap();
        }
        for d in [root.to_path_buf(), root.join("sub")] {
            let key = |e: &Entry| (e.name.clone(), e.kind as u8, e.size, e.modified);
            let mut fast: Vec<_> = LocalFs.list_dir(&d).unwrap().iter().map(key).collect();
            let mut slow: Vec<_> = std_list_dir(&d).unwrap().iter().map(key).collect();
            fast.sort();
            slow.sort();
            // Folder sizes differ by file system; compare them as 0.
            let zero_dirs = |v: &mut Vec<(OsString, u8, u64, Option<SystemTime>)>| {
                for e in v.iter_mut() {
                    if e.1 != EntryKind::File as u8 {
                        e.2 = 0;
                    }
                }
            };
            zero_dirs(&mut fast);
            zero_dirs(&mut slow);
            assert_eq!(fast, slow);
        }
    }
}
