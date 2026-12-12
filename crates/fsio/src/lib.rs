//! File access.
//!
//! Source media is reached only through [`SourceFs`], whose handles can read
//! and seek but cannot write (invariant 1: the app never modifies, moves,
//! renames or deletes source media). Every byte the app writes goes through
//! [`write::WriteGate`], the allow-list.
//!
//! M0 lists with `std::fs`. M1 adds the per-OS fast listing measured in
//! `spikes/scanbench` (`getattrlistbulk`, `FindFirstFileExW`,
//! `getdents64` + `statx`), which never requests the four attributes that cost
//! 250–315× on NFS (Finder info, access rights, total size, resource fork).

pub mod write;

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
    fn list_dir(&self, dir: &Path) -> io::Result<Vec<Entry>> {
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

    fn open(&self, path: &Path) -> io::Result<SourceFile> {
        let file = std::fs::OpenOptions::new().read(true).open(path)?;
        Ok(SourceFile { file })
    }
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
}
