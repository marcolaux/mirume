//! Streaming verified [`ImportCopier`], mirroring `ImportCopier.swift` and
//! `CardImporter.swift` (PLAN.md, "Card importer and Move").
//!
//! - Reads sources strictly read-only through [`SourceFs`] (never mutating a card).
//! - Writes strictly through [`WriteGate`] into a hidden temporary file
//!   `.<uuid>.mirume-import` in 4 MiB chunks with inline `SHA-256`.
//! - Flushes (`F_FULLFSYNC` on macOS + `sync_all`), preserves source modification
//!   timestamp, re-reads the destination file to verify its `SHA-256` matches
//!   byte-for-byte, and places it atomically without overwriting
//!   (`renamex_np(RENAME_EXCL)` on macOS, `hard_link` fallback on other Unixes).
//! - Companion `RAW+JPG+XMP` stem grouping and date/folder naming presets.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::SourceFs;
use crate::write::{WriteError, WriteGate};

/// Streaming chunk size: 4 MiB (matches Swift `ImportCopier.chunkSize`).
pub const CHUNK_SIZE: usize = 4 * 1024 * 1024;
/// Hidden temporary suffix beside target during verified copy.
pub const TEMPORARY_SUFFIX: &str = ".mirume-import";

#[derive(Debug)]
pub enum CopyError {
    /// Target path already exists; nothing was replaced.
    NameTaken(PathBuf),
    /// Read-back SHA-256 digest differed from what was read off the source.
    VerificationFailed(PathBuf),
    /// Refused by [`WriteGate`] (protected source or outside allowed roots).
    WriteGate(WriteError),
    Io(io::Error),
}

impl std::fmt::Display for CopyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NameTaken(p) => write!(f, "refused: destination already exists: {}", p.display()),
            Self::VerificationFailed(p) => write!(f, "verification failed after copy: {}", p.display()),
            Self::WriteGate(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CopyError {}

impl From<WriteError> for CopyError {
    fn from(e: WriteError) -> Self {
        Self::WriteGate(e)
    }
}

impl From<io::Error> for CopyError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Result of one verified copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedCopy {
    pub destination: PathBuf,
    pub bytes: u64,
    pub sha256: [u8; 32],
}

/// Streaming verified file copier.
pub struct ImportCopier;

impl ImportCopier {
    /// Copies `source` (read via `fs`) to `target` (gated via `gate`),
    /// verifying full `SHA-256` on read-back and refusing to overwrite an
    /// existing `target`.
    pub fn copy_verified(
        fs: &dyn SourceFs,
        gate: &WriteGate,
        source: &Path,
        target: &Path,
        mut on_progress: impl FnMut(u64),
    ) -> Result<VerifiedCopy, CopyError> {
        let checked_target = gate.check(target)?;
        if checked_target.exists() {
            return Err(CopyError::NameTaken(checked_target));
        }
        let parent = checked_target
            .parent()
            .ok_or_else(|| CopyError::WriteGate(WriteError::NotAllowed(checked_target.clone())))?;
        if !parent.exists() {
            gate.create_dirs(parent)?;
        }

        let temp_name = format!(".{}{TEMPORARY_SUFFIX}", uuid::Uuid::new_v4().hyphenated());
        let temporary = parent.join(temp_name);
        let checked_tmp = gate.check(&temporary)?;

        struct TempGuard(PathBuf);
        impl Drop for TempGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _guard = TempGuard(checked_tmp.clone());

        let source_mtime = std::fs::metadata(source).ok().and_then(|m| m.modified().ok());
        let mut input = fs.open(source)?;
        let mut output = gate.create_new(&checked_tmp)?;

        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: F_NOCACHE on a valid open file descriptor.
            unsafe {
                let _ = libc::fcntl(output.as_raw_fd(), libc::F_NOCACHE, 1);
            }
        }

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;

        loop {
            let n = match input.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(CopyError::Io(e)),
            };
            hasher.update(&buf[..n]);
            output.write_all(&buf[..n])?;
            total += n as u64;
            on_progress(total);
        }

        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: F_FULLFSYNC flushes out of the drive cache on macOS.
            let r = unsafe { libc::fcntl(output.as_raw_fd(), libc::F_FULLFSYNC) };
            if r != 0 {
                output.sync_all()?;
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            output.sync_all()?;
        }
        drop(output);
        drop(input);

        if let Some(mtime) = source_mtime {
            let _ = preserve_mtime(&checked_tmp, mtime);
        }

        let expected: [u8; 32] = hasher.finalize().into();
        let read_back = read_back_sha256(&checked_tmp, &mut buf)?;
        if read_back != expected {
            return Err(CopyError::VerificationFailed(checked_target));
        }

        place_no_overwrite(&checked_tmp, &checked_target)?;

        Ok(VerifiedCopy { destination: checked_target, bytes: total, sha256: expected })
    }

    /// Removes abandoned `.*.mirume-import` temporary files inside an allowed
    /// destination folder (left behind if a previous import crashed mid-copy).
    pub fn remove_abandoned_temporaries(gate: &WriteGate, folder: &Path) -> io::Result<usize> {
        let mut removed = 0;
        let Ok(entries) = std::fs::read_dir(folder) else { return Ok(0) };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            if s.starts_with('.') && s.ends_with(TEMPORARY_SUFFIX) {
                let path = entry.path();
                if gate.check(&path).is_ok() && std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

fn read_back_sha256(path: &Path, buf: &mut [u8]) -> io::Result<[u8; 32]> {
    let mut f = std::fs::OpenOptions::new().read(true).open(path)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: F_NOCACHE forces the read-back to hit the disk rather than page cache.
        unsafe {
            let _ = libc::fcntl(f.as_raw_fd(), libc::F_NOCACHE, 1);
        }
    }
    let mut hasher = Sha256::new();
    loop {
        let n = match f.read(buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

#[cfg(unix)]
fn preserve_mtime(path: &Path, mtime: SystemTime) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let (secs, nanos) = match mtime.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as libc::time_t, d.subsec_nanos() as libc::c_long),
        Err(err) => {
            let d = err.duration();
            let secs = -(d.as_secs() as libc::time_t);
            let nanos = d.subsec_nanos() as libc::c_long;
            if nanos == 0 { (secs, 0) } else { (secs - 1, 1_000_000_000 - nanos) }
        }
    };
    let times = [
        libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT },
        libc::timespec { tv_sec: secs, tv_nsec: nanos },
    ];
    // SAFETY: valid C string and two-element timespec array.
    if unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(unix))]
fn preserve_mtime(_path: &Path, _mtime: SystemTime) -> io::Result<()> {
    Ok(())
}

/// Atomic no-overwrite placement: `renamex_np(RENAME_EXCL)` on macOS,
/// `hard_link` fallback on volumes without `RENAME_EXCL` (exFAT / SMB).
fn place_no_overwrite(temporary: &Path, target: &Path) -> Result<(), CopyError> {
    if target.exists() {
        return Err(CopyError::NameTaken(target.to_path_buf()));
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        const RENAME_EXCL: libc::c_uint = 0x0000_0004;
        unsafe extern "C" {
            fn renamex_np(from: *const libc::c_char, to: *const libc::c_char, flags: libc::c_uint) -> libc::c_int;
        }
        let from = CString::new(temporary.as_os_str().as_bytes())
            .map_err(|_| CopyError::Io(io::Error::from(io::ErrorKind::InvalidInput)))?;
        let to = CString::new(target.as_os_str().as_bytes())
            .map_err(|_| CopyError::Io(io::Error::from(io::ErrorKind::InvalidInput)))?;
        // SAFETY: valid NUL-terminated paths.
        if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EEXIST) => Err(CopyError::NameTaken(target.to_path_buf())),
            Some(libc::ENOTSUP | libc::EINVAL | libc::ENOSYS) => {
                // Fallback for exFAT / SMB volumes without RENAME_EXCL.
                match std::fs::hard_link(temporary, target) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(CopyError::NameTaken(target.to_path_buf())),
                    Err(_) => {
                        if target.exists() {
                            return Err(CopyError::NameTaken(target.to_path_buf()));
                        }
                        std::fs::rename(temporary, target)?;
                        Ok(())
                    }
                }
            }
            _ => Err(CopyError::Io(err)),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        match std::fs::hard_link(temporary, target) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(CopyError::NameTaken(target.to_path_buf())),
            Err(_) => {
                if target.exists() {
                    return Err(CopyError::NameTaken(target.to_path_buf()));
                }
                std::fs::rename(temporary, target)?;
                Ok(())
            }
        }
    }
}

// ---- Folder & Date Templates (mirrors Swift ImportPreset) ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportFolderScheme {
    /// Straight into the chosen folder.
    None,
    /// `2026-11-04`
    Day,
    /// `2026/2026-11-04`
    YearAndDay,
    /// `2026/11/2026-11-04`
    YearMonthDay,
    /// Custom pattern using `{year}`, `{month}`, `{day}` and `/`.
    Custom(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportNameScheme {
    /// `P1000001`
    Original,
    /// `20261104_P1000001`
    DatePrefix,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportPreset {
    pub folders: ImportFolderScheme,
    pub names: ImportNameScheme,
}

impl Default for ImportPreset {
    fn default() -> Self {
        Self { folders: ImportFolderScheme::Day, names: ImportNameScheme::Original }
    }
}

impl ImportPreset {
    pub const DEFAULT_CUSTOM_PATTERN: &'static str = "{year}/{month}/{day}";

    /// Computes the relative destination subfolder for a UTC timestamp (seconds
    /// since 1970). Always sanitized so `..`, leading/trailing dots, and
    /// SMB/exFAT-forbidden characters can never escape the chosen folder.
    pub fn subfolder(&self, unix_secs: Option<f64>) -> String {
        let pattern = match &self.folders {
            ImportFolderScheme::None => "",
            ImportFolderScheme::Day => "{day}",
            ImportFolderScheme::YearAndDay => "{year}/{day}",
            ImportFolderScheme::YearMonthDay => "{year}/{month}/{day}",
            ImportFolderScheme::Custom(p) => p.as_str(),
        };
        if pattern.is_empty() {
            return String::new();
        }
        let needs_date = ["{year}", "{month}", "{day}", "{YYYY}", "{MM}", "{DD}"]
            .iter()
            .any(|tok| pattern.contains(tok));
        let replaced = if needs_date {
            let Some(ts) = unix_secs else {
                return "Undated".to_owned();
            };
            let (y, m, d) = civil_ymd_utc(ts);
            let ys = format!("{y:04}");
            let ms = format!("{m:02}");
            let dd = format!("{d:02}");
            let ds = format!("{ys}-{ms}-{dd}");
            pattern
                .replace("{YYYY}", &ys)
                .replace("{MM}", &ms)
                .replace("{DD}", &dd)
                .replace("{year}", &ys)
                .replace("{month}", &ms)
                .replace("{day}", &ds)
        } else {
            pattern.to_owned()
        };
        replaced
            .split('/')
            .filter_map(sanitize_folder_component)
            .collect::<Vec<_>>()
            .join("/")
    }

    pub fn base_name(&self, stem: &str, unix_secs: Option<f64>) -> String {
        match (self.names, unix_secs) {
            (ImportNameScheme::DatePrefix, Some(ts)) => {
                let (y, m, d) = civil_ymd_utc(ts);
                format!("{y:04}{m:02}{d:02}_{stem}")
            }
            _ => stem.to_owned(),
        }
    }
}

fn sanitize_folder_component(part: &str) -> Option<String> {
    let cleaned: String = part
        .chars()
        .map(|c| {
            if matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn civil_ymd_utc(unix_secs: f64) -> (i64, i64, i64) {
    let days = (unix_secs.floor() as i64).div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as i64, d as i64)
}

// ---- Companion RAW+JPG+XMP Stem Grouping ----

/// One source file considered for grouped import.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportFile {
    /// Relative path inside the card/source folder (using `/`).
    pub relative_path: String,
    pub filename: String,
    pub size: u64,
    pub capture_or_modified_date: Option<f64>,
    pub is_displayable: bool,
    pub is_already_imported: bool,
}

/// One frame and every companion file sharing its directory and stem (everything
/// before the first dot, so `P1.RW2`, `P1.JPG`, `P1.RW2.xmp`, `P1.xmp` travel
/// together).
#[derive(Clone, Debug, PartialEq)]
pub struct ImportGroup {
    pub directory: String,
    pub stem: String,
    pub members: Vec<ImportFile>,
}

impl ImportGroup {
    pub fn earliest_date(&self) -> Option<f64> {
        self.members
            .iter()
            .filter_map(|m| m.capture_or_modified_date)
            .min_by(|a, b| a.total_cmp(b))
    }

    /// Files that still need copying; empty if every displayable frame in this
    /// group has already been imported.
    pub fn outstanding(&self) -> Vec<&ImportFile> {
        if !self.members.iter().any(|m| m.is_displayable && !m.is_already_imported) {
            return Vec::new();
        }
        self.members.iter().filter(|m| !m.is_already_imported).collect()
    }

    /// Groups files by `(directory, stem)` case-insensitively and returns only
    /// groups containing at least one displayable media file, sorted by date
    /// then stem.
    pub fn group_by_stem(files: Vec<ImportFile>) -> Vec<Self> {
        let mut by_key: HashMap<String, ImportGroup> = HashMap::new();
        for f in files {
            let (dir, stem) = split_dir_and_stem(&f.relative_path, &f.filename);
            let key = format!("{}/{}", dir.to_lowercase(), stem.to_lowercase());
            by_key
                .entry(key)
                .or_insert_with(|| ImportGroup { directory: dir, stem, members: Vec::new() })
                .members
                .push(f);
        }
        let mut groups: Vec<ImportGroup> = by_key
            .into_values()
            .filter(|g| g.members.iter().any(|m| m.is_displayable))
            .collect();
        groups.sort_by(|a, b| {
            let da = a.earliest_date().unwrap_or(f64::NEG_INFINITY);
            let db = b.earliest_date().unwrap_or(f64::NEG_INFINITY);
            da.total_cmp(&db).then_with(|| a.stem.cmp(&b.stem))
        });
        groups
    }

    /// Allocates a collision-free base name inside `folder` so every member of
    /// a `RAW+JPG+XMP` group lands with the same base (`P1`, then `P1-2`, …).
    pub fn free_base_name(&self, desired_base: &str, folder: &Path) -> String {
        let suffixes: Vec<&str> = self
            .members
            .iter()
            .map(|m| m.filename.get(self.stem.len()..).unwrap_or(""))
            .collect();
        for n in 1..10_000usize {
            let candidate = if n == 1 { desired_base.to_owned() } else { format!("{desired_base}-{n}") };
            let taken = suffixes.iter().any(|suf| folder.join(format!("{candidate}{suf}")).exists());
            if !taken {
                return candidate;
            }
        }
        format!("{desired_base}-{}", uuid::Uuid::new_v4().hyphenated())
    }
}

fn split_dir_and_stem(rel_path: &str, filename: &str) -> (String, String) {
    let dir = rel_path.rsplit_once('/').map(|(d, _)| d.to_owned()).unwrap_or_default();
    let stem = filename.split('.').next().filter(|s| !s.is_empty()).unwrap_or(filename).to_owned();
    (dir, stem)
}

/// Helper to convert a `SystemTime` to epoch seconds.
pub fn system_time_to_secs(t: SystemTime) -> f64 {
    t.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs_f64()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalFs;

    #[test]
    fn verified_copy_succeeds_and_refuses_overwrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let card = dir.path().join("card");
        let dest = dir.path().join("dest");
        std::fs::create_dir_all(&card).expect("mkdir card");
        std::fs::create_dir_all(&dest).expect("mkdir dest");

        let src = card.join("P1000001.RW2");
        let payload: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &payload).expect("write src");

        let gate = WriteGate::new();
        gate.protect(&card).expect("protect card");
        gate.allow(&dest).expect("allow dest");

        let target = dest.join("2026-11-04/P1000001.RW2");
        let mut progress_seen = 0u64;
        let copied = ImportCopier::copy_verified(&LocalFs, &gate, &src, &target, |n| progress_seen = n).expect("copy");
        assert_eq!(copied.bytes, payload.len() as u64);
        assert_eq!(progress_seen, payload.len() as u64);
        assert_eq!(std::fs::read(&target).expect("read target"), payload);

        // Second copy to the exact same path must be refused without overwriting.
        let err = ImportCopier::copy_verified(&LocalFs, &gate, &src, &target, |_| {}).expect_err("must refuse collision");
        assert!(matches!(err, CopyError::NameTaken(_)), "got {err:?}");

        // Attempting to copy into the protected card must be refused by WriteGate.
        let card_target = card.join("copy.RW2");
        let err2 = ImportCopier::copy_verified(&LocalFs, &gate, &src, &card_target, |_| {})
            .expect_err("must refuse protected card");
        assert!(matches!(err2, CopyError::WriteGate(WriteError::Protected(_))), "got {err2:?}");
    }

    #[test]
    fn stem_grouping_and_folder_templates_match_swift() {
        let files = vec![
            ImportFile {
                relative_path: "DCIM/100MSDCF/DSC0001.ARW".into(),
                filename: "DSC0001.ARW".into(),
                size: 40_000_000,
                capture_or_modified_date: Some(1_793_750_400.0), // 2026-11-04T00:00:00Z
                is_displayable: true,
                is_already_imported: false,
            },
            ImportFile {
                relative_path: "DCIM/100MSDCF/DSC0001.JPG".into(),
                filename: "DSC0001.JPG".into(),
                size: 5_000_000,
                capture_or_modified_date: Some(1_793_750_400.0),
                is_displayable: true,
                is_already_imported: false,
            },
            ImportFile {
                relative_path: "DCIM/100MSDCF/DSC0001.ARW.xmp".into(),
                filename: "DSC0001.ARW.xmp".into(),
                size: 512,
                capture_or_modified_date: None,
                is_displayable: false,
                is_already_imported: false,
            },
            ImportFile {
                relative_path: "DCIM/100MSDCF/ORPHAN.xmp".into(),
                filename: "ORPHAN.xmp".into(),
                size: 200,
                capture_or_modified_date: None,
                is_displayable: false,
                is_already_imported: false,
            },
        ];
        let groups = ImportGroup::group_by_stem(files);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].stem, "DSC0001");
        assert_eq!(groups[0].members.len(), 3);

        let ts = Some(1_793_750_400.0); // 2026-11-04
        assert_eq!(ImportPreset { folders: ImportFolderScheme::None, names: ImportNameScheme::Original }.subfolder(ts), "");
        assert_eq!(
            ImportPreset { folders: ImportFolderScheme::Day, names: ImportNameScheme::Original }.subfolder(ts),
            "2026-11-04"
        );
        assert_eq!(
            ImportPreset { folders: ImportFolderScheme::YearAndDay, names: ImportNameScheme::Original }.subfolder(ts),
            "2026/2026-11-04"
        );
        assert_eq!(
            ImportPreset { folders: ImportFolderScheme::YearMonthDay, names: ImportNameScheme::Original }.subfolder(ts),
            "2026/11/2026-11-04"
        );
        assert_eq!(
            ImportPreset {
                folders: ImportFolderScheme::Custom("../{year}/..hidden/{day} Berlin:Trip".into()),
                names: ImportNameScheme::DatePrefix,
            }
            .subfolder(ts),
            "2026/hidden/2026-11-04 Berlin-Trip"
        );
        assert_eq!(
            ImportPreset {
                folders: ImportFolderScheme::Custom("{YYYY}/{MM}/{DD}".into()),
                names: ImportNameScheme::Original,
            }
            .subfolder(ts),
            "2026/11/04"
        );
        assert_eq!(
            ImportPreset { folders: ImportFolderScheme::Day, names: ImportNameScheme::DatePrefix }.base_name("DSC0001", ts),
            "20261104_DSC0001"
        );
        assert_eq!(ImportPreset::default().subfolder(None), "Undated");
    }
}
