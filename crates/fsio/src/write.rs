//! The write allow-list. Every byte the app writes passes through
//! [`WriteGate`]; nothing else in the workspace opens a file for writing.
//!
//! A write is allowed only inside one of the gate's own roots (the library
//! folder, the thumbnail cache, an export folder the user picked) and never
//! inside a protected source root (a library folder). Protection wins when
//! the two overlap. New files are created with `create_new`, so an existing
//! file is never overwritten by accident; replacing one of our own files
//! goes through [`WriteGate::replace_own`], which writes a sibling and renames.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

#[derive(Debug)]
pub enum WriteError {
    /// The path is inside a protected source root.
    Protected(PathBuf),
    /// The path is outside every allowed root.
    NotAllowed(PathBuf),
    Io(io::Error),
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protected(p) => write!(f, "refused: {} is inside a source folder", p.display()),
            Self::NotAllowed(p) => write!(f, "refused: {} is outside every allowed folder", p.display()),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for WriteError {}

impl From<io::Error> for WriteError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug, Default)]
pub struct WriteGate {
    allowed: RwLock<Vec<PathBuf>>,
    protected: RwLock<Vec<PathBuf>>,
    /// Explicitly joined/created `.mirume-team` directories. A `.mirume-team`
    /// folder may sit inside a shared media share (which is a protected source
    /// root), so it has its own narrow allow-list that permits only files
    /// strictly inside `.mirume-team` and never touches media originals.
    team_roots: RwLock<Vec<PathBuf>>,
}

impl WriteGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allows writes under `root` (our own data, or a folder the user picked).
    pub fn allow(&self, root: &Path) -> io::Result<()> {
        let root = resolve(root)?;
        write_lock(&self.allowed).push(root);
        Ok(())
    }

    /// Protects a source root: nothing under it may be written, ever.
    pub fn protect(&self, root: &Path) -> io::Result<()> {
        let root = resolve(root)?;
        write_lock(&self.protected).push(root);
        Ok(())
    }

    /// Checks a path we are about to write.
    pub fn check(&self, path: &Path) -> Result<PathBuf, WriteError> {
        let resolved = resolve(path)?;
        let protected = self.protected.read().unwrap_or_else(|e| e.into_inner());
        // Either side containing the other is refused: a write into a source
        // root, or a write to a folder that holds one.
        if protected.iter().any(|p| resolved.starts_with(p) || p.starts_with(&resolved)) {
            return Err(WriteError::Protected(resolved));
        }
        let allowed = self.allowed.read().unwrap_or_else(|e| e.into_inner());
        if !allowed.iter().any(|a| resolved.starts_with(a) && resolved != *a) {
            return Err(WriteError::NotAllowed(resolved));
        }
        Ok(resolved)
    }

    /// Creates a new file. Fails if anything exists at `path`.
    pub fn create_new(&self, path: &Path) -> Result<File, WriteError> {
        let path = self.check(path)?;
        Ok(std::fs::OpenOptions::new().write(true).create_new(true).open(path)?)
    }

    /// Creates an allowed root itself (the library's folder on first launch).
    /// Refused unless `root` is exactly one of the allowed roots and neither
    /// is nor holds a protected source root.
    pub fn create_allowed_root(&self, root: &Path) -> Result<(), WriteError> {
        let resolved = resolve(root)?;
        let protected = self.protected.read().unwrap_or_else(|e| e.into_inner());
        if protected.iter().any(|p| resolved.starts_with(p) || p.starts_with(&resolved)) {
            return Err(WriteError::Protected(resolved));
        }
        let allowed = self.allowed.read().unwrap_or_else(|e| e.into_inner());
        if !allowed.contains(&resolved) {
            return Err(WriteError::NotAllowed(resolved));
        }
        std::fs::create_dir_all(&resolved)?;
        Ok(())
    }

    /// Creates the folders leading to `path`'s parent, inside an allowed root.
    pub fn create_dirs(&self, dir: &Path) -> Result<(), WriteError> {
        let dir = self.check(dir)?;
        std::fs::create_dir_all(dir)?;
        Ok(())
    }

    /// Replaces one of our own files atomically (write a sibling, rename).
    pub fn replace_own(&self, path: &Path, bytes: &[u8]) -> Result<(), WriteError> {
        let path = self.check(path)?;
        let mut tmp = path.clone().into_os_string();
        tmp.push(".mirume-tmp");
        let tmp = PathBuf::from(tmp);
        let _ = self.check(&tmp)?;
        {
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Writes or updates an `.xmp` sidecar adjacent to `media_path` (CLAUDE.md
    /// invariant 3: ratings live in `.xmp` sidecars only, never embedded in
    /// originals).
    ///
    /// Enforces:
    /// - `sidecar_path` has the `.xmp` extension and is distinct from `media_path`;
    /// - `sidecar_path` sits in the exact same parent directory as `media_path`;
    /// - `media_path` resides inside a known source or allowed root;
    /// - `sidecar_path` is not a symlink (no symlink escape);
    /// - writes atomically via a sibling temp file + `sync_all` + `rename`
    ///   without ever opening or modifying `media_path`.
    pub fn write_xmp_sidecar(
        &self,
        media_path: &Path,
        sidecar_path: &Path,
        xmp_bytes: &[u8],
    ) -> Result<PathBuf, WriteError> {
        let ext_ok = sidecar_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("xmp"));
        if !ext_ok {
            return Err(WriteError::NotAllowed(sidecar_path.to_path_buf()));
        }
        let media_resolved = resolve(media_path)?;
        let sidecar_resolved = resolve(sidecar_path)?;
        if sidecar_resolved == media_resolved {
            return Err(WriteError::Protected(media_resolved));
        }
        if sidecar_resolved.parent() != media_resolved.parent() {
            return Err(WriteError::NotAllowed(sidecar_resolved));
        }
        if let Ok(meta) = std::fs::symlink_metadata(&sidecar_resolved)
            && meta.file_type().is_symlink()
        {
            return Err(WriteError::NotAllowed(sidecar_resolved));
        }
        let in_protected = self
            .protected
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|p| media_resolved.starts_with(p) && media_resolved != *p);
        let in_allowed = self
            .allowed
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|a| media_resolved.starts_with(a) && media_resolved != *a);
        if !in_protected && !in_allowed {
            return Err(WriteError::NotAllowed(sidecar_resolved));
        }

        let mut tmp = sidecar_resolved.clone().into_os_string();
        tmp.push(".mirume-xmp-tmp");
        let tmp = PathBuf::from(tmp);
        {
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
            f.write_all(xmp_bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &sidecar_resolved)?;
        Ok(sidecar_resolved)
    }

    /// Registers an explicit `.mirume-team` directory for team journal writes
    /// (docs/TEAM-SYNC.md write inventory).
    ///
    /// Enforces that the directory's final component is literally `.mirume-team`
    /// and is not a symlink.
    pub fn allow_team_folder(&self, team_dir: &Path) -> Result<PathBuf, WriteError> {
        let name_ok = team_dir.file_name().and_then(|n| n.to_str()) == Some(".mirume-team");
        if !name_ok {
            return Err(WriteError::NotAllowed(team_dir.to_path_buf()));
        }
        if let Ok(meta) = std::fs::symlink_metadata(team_dir)
            && meta.file_type().is_symlink()
        {
            return Err(WriteError::NotAllowed(team_dir.to_path_buf()));
        }
        let resolved = resolve(team_dir)?;
        if resolved.file_name().and_then(|n| n.to_str()) != Some(".mirume-team") {
            return Err(WriteError::NotAllowed(resolved));
        }
        let mut guard = write_lock(&self.team_roots);
        if !guard.contains(&resolved) {
            guard.push(resolved.clone());
        }
        Ok(resolved)
    }

    /// Verifies `path` lies inside (or equals, when `allow_root_itself` is true)
    /// an explicitly registered `.mirume-team` directory and is not a symlink.
    pub fn check_team_path(&self, path: &Path, allow_root_itself: bool) -> Result<PathBuf, WriteError> {
        if let Ok(meta) = std::fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
        {
            return Err(WriteError::NotAllowed(path.to_path_buf()));
        }
        let resolved = resolve(path)?;
        let roots = self.team_roots.read().unwrap_or_else(|e| e.into_inner());
        let allowed = roots.iter().any(|root| {
            if allow_root_itself && resolved == *root {
                true
            } else {
                resolved.starts_with(root) && resolved != *root
            }
        });
        if !allowed {
            return Err(WriteError::NotAllowed(resolved));
        }
        Ok(resolved)
    }

    /// Creates a directory inside a registered `.mirume-team` folder (or the
    /// `.mirume-team` folder itself).
    pub fn create_team_dir(&self, dir: &Path) -> Result<PathBuf, WriteError> {
        let resolved = self.check_team_path(dir, true)?;
        std::fs::create_dir_all(&resolved)?;
        Ok(resolved)
    }

    /// Writes a file atomically inside a registered `.mirume-team` folder via
    /// a hidden sibling temp file (`sync_all` + `rename`).
    ///
    /// When `create_only` is true (e.g. `team.json`, immutable journal segments),
    /// refuses to overwrite an existing file.
    pub fn write_team_file(&self, path: &Path, bytes: &[u8], create_only: bool) -> Result<PathBuf, WriteError> {
        let resolved = self.check_team_path(path, false)?;
        if create_only && resolved.exists() {
            return Err(WriteError::Io(io::Error::new(io::ErrorKind::AlreadyExists, "team file already exists")));
        }
        let parent = resolved.parent().ok_or_else(|| WriteError::NotAllowed(resolved.clone()))?;
        let fname = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| WriteError::NotAllowed(resolved.clone()))?;
        let tmp = parent.join(format!(".{fname}.{}.tmp", uuid::Uuid::new_v4().hyphenated()));
        let _ = self.check_team_path(&tmp, false)?;
        let write_result = (|| -> io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(WriteError::Io(e));
        }
        if create_only && resolved.exists() {
            let _ = std::fs::remove_file(&tmp);
            return Err(WriteError::Io(io::Error::new(io::ErrorKind::AlreadyExists, "team file already exists")));
        }
        if let Err(e) = std::fs::rename(&tmp, &resolved) {
            let _ = std::fs::remove_file(&tmp);
            return Err(WriteError::Io(e));
        }
        Ok(resolved)
    }

    /// Removes an advisory claim file (`claims/c-*.json`) inside a registered
    /// `.mirume-team` folder. Refuses any other path or file type.
    pub fn remove_team_claim(&self, path: &Path) -> Result<(), WriteError> {
        let resolved = self.check_team_path(path, false)?;
        let in_claims = resolved.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("claims");
        let is_claim = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("c-") && n.ends_with(".json"));
        if !in_claims || !is_claim {
            return Err(WriteError::NotAllowed(resolved));
        }
        match std::fs::remove_file(&resolved) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(WriteError::Io(e)),
        }
    }
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
}

/// Resolves a path that may not exist yet: canonicalises the longest existing
/// ancestor (so symlinks and `..` cannot escape a check) and appends the rest.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir()?.join(path) };
    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    loop {
        match existing.canonicalize() {
            Ok(base) => {
                let mut out = base;
                for part in rest.iter().rev() {
                    out.push(part);
                }
                return Ok(out);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let name = existing.file_name().ok_or(e)?;
                if Path::new(name).components().any(|c| matches!(c, Component::ParentDir)) {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "parent component"));
                }
                rest.push(name.to_os_string());
                existing = existing.parent().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no ancestor"))?;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protection_wins_and_nothing_is_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        let src = dir.path().join("own/photos");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.jpg"), b"original").unwrap();
        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        gate.protect(&src).unwrap();

        assert!(matches!(gate.create_new(&src.join("a.jpg.xmp")), Err(WriteError::Protected(_))));
        assert!(matches!(gate.create_new(&src.join("../photos/b.jpg")), Err(WriteError::Protected(_))));
        // A folder that holds a source root is refused too.
        assert!(matches!(gate.check(&own), Err(WriteError::Protected(_))));
        assert!(matches!(gate.create_new(&dir.path().join("elsewhere.db")), Err(WriteError::NotAllowed(_))));

        assert!(matches!(gate.create_allowed_root(&dir.path().join("x")), Err(WriteError::NotAllowed(_))));
        gate.allow(&dir.path().join("lib")).unwrap();
        gate.create_allowed_root(&dir.path().join("lib")).unwrap();
        assert!(dir.path().join("lib").is_dir());

        let cache = own.join("cache/thumbs.db");
        gate.create_dirs(cache.parent().unwrap()).unwrap();
        gate.create_new(&cache).unwrap();
        assert!(matches!(gate.create_new(&cache), Err(WriteError::Io(_))), "create_new never overwrites");
        gate.replace_own(&cache, b"v2").unwrap();
        assert_eq!(std::fs::read(&cache).unwrap(), b"v2");
        assert_eq!(std::fs::read(src.join("a.jpg")).unwrap(), b"original");

        // Dedicated XMP sidecar write works beside a protected source without touching it,
        // while refusing non-XMP extensions or outside paths.
        let media = src.join("a.jpg");
        let xmp = src.join("a.xmp");
        assert!(matches!(gate.write_xmp_sidecar(&media, &media, b"bad"), Err(WriteError::NotAllowed(_))));
        assert!(matches!(gate.write_xmp_sidecar(&media, &src.join("b.jpg"), b"bad"), Err(WriteError::NotAllowed(_))));
        gate.write_xmp_sidecar(&media, &xmp, b"<x:xmpmeta/>").unwrap();
        assert_eq!(std::fs::read(&xmp).unwrap(), b"<x:xmpmeta/>");
        assert_eq!(std::fs::read(&media).unwrap(), b"original");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        let src = dir.path().join("src");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::os::unix::fs::symlink(&src, own.join("link")).unwrap();
        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        gate.protect(&src).unwrap();
        assert!(matches!(gate.create_new(&own.join("link/x")), Err(WriteError::Protected(_))));
    }

    #[test]
    fn team_gate_allows_only_registered_dot_mirume_team_and_claim_removal() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("photo.jpg"), b"original").unwrap();

        let gate = WriteGate::new();
        gate.protect(&share).unwrap();

        // Must be literally named `.mirume-team`.
        assert!(matches!(gate.allow_team_folder(&share.join("not-team")), Err(WriteError::NotAllowed(_))));

        let team = share.join(".mirume-team");
        gate.allow_team_folder(&team).unwrap();
        gate.create_team_dir(&team.join("claims")).unwrap();
        gate.create_team_dir(&team.join("journal/d-1")).unwrap();

        // Immutable create_only write works once and refuses overwrite.
        let seg = team.join("journal/d-1/0000000001.jsonl");
        gate.write_team_file(&seg, b"{}\n", true).unwrap();
        assert!(matches!(gate.write_team_file(&seg, b"{}\n", true), Err(WriteError::Io(_))));

        // Cannot write outside `.mirume-team`, even via `..`.
        assert!(matches!(gate.write_team_file(&team.join("../photo.jpg"), b"x", false), Err(WriteError::Io(_) | WriteError::NotAllowed(_))));

        // Only `claims/c-*.json` may be removed.
        assert!(matches!(gate.remove_team_claim(&seg), Err(WriteError::NotAllowed(_))));
        let claim = team.join("claims/c-0123456789abcdef01234567.json");
        gate.write_team_file(&claim, b"{}", false).unwrap();
        gate.remove_team_claim(&claim).unwrap();
        assert!(!claim.exists());
        assert_eq!(std::fs::read(share.join("photo.jpg")).unwrap(), b"original");
    }
}
