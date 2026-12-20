//! The write allow-list. Every byte the app writes passes through
//! [`WriteGate`]; nothing else in the workspace opens a file for writing.
//!
//! A write is allowed only inside one of the gate's own roots (the library
//! folder, the thumbnail cache, an export folder the user picked) and never
//! inside a protected source root (a library folder). Protection wins when
//! the two overlap. New files are created with `create_new`, so an existing
//! file is never overwritten by accident; replacing one of our own files
//! goes through [`WriteGate::replace_own`], which writes a sibling and renames.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Fallback TTL for cached mounted camera-card roots.
/// Volume mount/unmount events also invalidate the cache immediately via
/// [`WriteGate::invalidate_card_roots_cache`].
const CARD_ROOTS_TTL: Duration = Duration::from_secs(30);

/// Short TTL for cached `.immich` ancestor directory probes strictly above `start_dir`.
/// `start_dir/.immich` itself is always checked directly with `exists()` and never negative-cached.
const IMMICH_ANCESTOR_TTL: Duration = Duration::from_secs(3);

/// Upper bound on cached `.immich` ancestor probe directory entries.
const IMMICH_PROBE_CACHE_MAX_ENTRIES: usize = 4096;

#[derive(Debug, Default)]
struct CardRootsCache {
    /// Resolved mount points of mounted volumes that look like camera cards.
    roots: Vec<PathBuf>,
    /// When `roots` was last refreshed from `mounted_volumes()`. `None` means invalid/unpopulated.
    populated_at: Option<Instant>,
    /// Number of times mounted camera card roots were enumerated (for diagnostics/tests).
    refreshes: u64,
}

#[derive(Debug, Default)]
struct ImmichAncestorCache {
    /// Directory -> whether `.immich` exists in that directory or any ancestor up to 36 levels.
    entries: HashMap<PathBuf, bool>,
    populated_at: Option<Instant>,
}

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
    /// Explicitly chosen `.mirume` project document paths (and their SQLite
    /// rollback `-journal` sibling). May sit beside source media without
    /// opening source media for writing.
    project_docs: RwLock<Vec<PathBuf>>,
    /// Explicitly chosen `.mirumestyle` export targets.
    style_exports: RwLock<Vec<PathBuf>>,
    /// Explicitly registered `export_folder` subdirectories (e.g. `<shoot>/export`)
    /// verified not to equal a source root or contain non-export source media.
    export_folders: RwLock<Vec<PathBuf>>,
    /// Explicitly registered Immich `edits_root` directories. Permits only
    /// `*__edit*.{heic,jpg}` renders strictly inside these roots.
    immich_edits_roots: RwLock<Vec<PathBuf>>,
    /// Explicitly forbidden camera card roots (never allow sidecars or `.mirume-team`).
    card_roots: RwLock<Vec<PathBuf>>,
    /// Explicitly forbidden Immich media roots (from DB `immich_path_mapping` —
    /// never allow exports, imports, sidecars, or `.mirume-team`).
    immich_media_roots: RwLock<Vec<PathBuf>>,
    /// Cached snapshot of mounted camera-card volume roots, invalidated on OS
    /// volume changes via [`WriteGate::invalidate_card_roots_cache`] or after [`CARD_ROOTS_TTL`].
    mounted_card_roots: RwLock<CardRootsCache>,
    /// Bounded cache for `.immich` ancestor directory probes so high-frequency writes
    /// do not re-stat up to 35 ancestors per file on network volumes.
    immich_ancestor_cache: RwLock<ImmichAncestorCache>,
    /// Monotonic epoch bumped on every cache invalidation (`invalidate_card_roots_cache`,
    /// `allow`, `protect`, `forbid_immich_root`) so an in-flight probe cannot commit stale
    /// entries after an invalidation.
    cache_epoch: AtomicU64,
}

impl WriteGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Invalidates cached mounted camera-card roots and `.immich` ancestor probes.
    /// Call whenever OS volumes mount or unmount (e.g. `VolumeChanged`).
    pub fn invalidate_card_roots_cache(&self) {
        {
            let mut cache = write_lock(&self.mounted_card_roots);
            self.cache_epoch.fetch_add(1, Ordering::AcqRel);
            cache.roots.clear();
            cache.populated_at = None;
        }
        self.clear_immich_ancestor_cache();
    }

    fn clear_immich_ancestor_cache(&self) {
        let mut cache = write_lock(&self.immich_ancestor_cache);
        self.cache_epoch.fetch_add(1, Ordering::AcqRel);
        cache.entries.clear();
        cache.populated_at = None;
    }

    /// Allows writes under `root` (our own data, or a folder the user picked).
    pub fn allow(&self, root: &Path) -> io::Result<()> {
        let root = resolve(root)?;
        write_lock(&self.allowed).push(root);
        self.clear_immich_ancestor_cache();
        Ok(())
    }

    /// Protects a source root: nothing under it may be written, ever.
    pub fn protect(&self, root: &Path) -> io::Result<()> {
        let root = resolve(root)?;
        write_lock(&self.protected).push(root);
        self.clear_immich_ancestor_cache();
        Ok(())
    }

    /// Explicitly marks a camera-card mount root so sidecar and `.mirume-team`
    /// writes under it are unconditionally refused.
    pub fn forbid_card_root(&self, root: &Path) -> io::Result<()> {
        let root = resolve(root)?;
        let mut guard = write_lock(&self.card_roots);
        if !guard.contains(&root) {
            guard.push(root);
        }
        Ok(())
    }

    /// Explicitly marks an Immich media root (e.g. from DB `immich_path_mapping`)
    /// so no write (import, export, sidecar, project, or `.mirume-team`) can land inside it.
    pub fn forbid_immich_root(&self, root: &Path) -> io::Result<()> {
        let root = resolve(root)?;
        let mut guard = write_lock(&self.immich_media_roots);
        if !guard.contains(&root) {
            guard.push(root);
        }
        self.clear_immich_ancestor_cache();
        Ok(())
    }

    /// Checks a path we are about to write.
    pub fn check(&self, path: &Path) -> Result<PathBuf, WriteError> {
        self.check_inner(path, false)
    }

    fn check_inner(&self, path: &Path, target_is_file: bool) -> Result<PathBuf, WriteError> {
        let resolved = resolve(path)?;
        if self.is_forbidden_card_or_immich(&resolved, false, target_is_file) {
            return Err(WriteError::NotAllowed(resolved));
        }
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
        let path = self.check_inner(path, true)?;
        Ok(std::fs::OpenOptions::new().write(true).create_new(true).open(path)?)
    }

    /// Creates an allowed root itself (the library's folder on first launch).
    /// Refused unless `root` is exactly one of the allowed roots and neither
    /// is nor holds a protected source root.
    pub fn create_allowed_root(&self, root: &Path) -> Result<(), WriteError> {
        let resolved = resolve(root)?;
        if self.is_forbidden_card_or_immich(&resolved, false, false) {
            return Err(WriteError::NotAllowed(resolved));
        }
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
        let dir = self.check_inner(dir, false)?;
        std::fs::create_dir_all(dir)?;
        Ok(())
    }

    /// Replaces one of our own files atomically (UUID `create_new` sibling, `sync_all`, rename).
    pub fn replace_own(&self, path: &Path, bytes: &[u8]) -> Result<(), WriteError> {
        let path = self.check_inner(path, true)?;
        atomic_write_sibling(&path, ".mirume-tmp", bytes)?;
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
        if self.is_forbidden_card_or_immich(&media_resolved, false, true)
            || self.is_forbidden_card_or_immich(&sidecar_resolved, false, true)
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

        atomic_write_sibling(&sidecar_resolved, ".mirume-xmp-tmp", xmp_bytes)?;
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
        if self.is_forbidden_card_or_immich(&resolved, true, false) {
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

    // ---- Narrow explicit rules: .mirume projects, .mirumestyle, export_folder, Immich edits_root ----

    /// Registers a user-chosen `.mirume` (or legacy `.imagelancer`) project document path.
    ///
    /// Refuses other extensions, symlinks, and existing directories.
    /// A project document may live beside source media (e.g. on a NAS) while
    /// keeping every source media file untouchable.
    pub fn allow_project_document(&self, path: &Path) -> Result<PathBuf, WriteError> {
        if !is_project_document_extension(path) {
            return Err(WriteError::NotAllowed(path.to_path_buf()));
        }
        if is_symlink(path) {
            return Err(WriteError::NotAllowed(path.to_path_buf()));
        }
        let resolved = resolve(path)?;
        if !is_project_document_extension(&resolved) || resolved.is_dir() {
            return Err(WriteError::NotAllowed(resolved));
        }
        if self.is_forbidden_card_or_immich(&resolved, true, true) {
            return Err(WriteError::NotAllowed(resolved));
        }
        let mut guard = write_lock(&self.project_docs);
        if !guard.contains(&resolved) {
            guard.push(resolved.clone());
        }
        Ok(resolved)
    }

    /// Verifies `path` is an explicitly registered `.mirume` project document
    /// (or its SQLite rollback journal sibling `<doc>.mirume-journal`).
    pub fn check_project_document(&self, path: &Path) -> Result<PathBuf, WriteError> {
        if is_symlink(path) {
            return Err(WriteError::NotAllowed(path.to_path_buf()));
        }
        let resolved = resolve(path)?;
        let docs = self.project_docs.read().unwrap_or_else(|e| e.into_inner());
        let ok = docs.iter().any(|doc| {
            if resolved == *doc {
                return true;
            }
            let mut journal = doc.as_os_str().to_os_string();
            journal.push("-journal");
            resolved.as_os_str() == journal.as_os_str()
        });
        if !ok {
            return Err(WriteError::NotAllowed(resolved));
        }
        Ok(resolved)
    }

    /// Registers a user-chosen `.mirumestyle` export target file.
    pub fn allow_style_export(&self, path: &Path) -> Result<PathBuf, WriteError> {
        if !has_extension_ignore_ascii(path, "mirumestyle") || is_symlink(path) {
            return Err(WriteError::NotAllowed(path.to_path_buf()));
        }
        let resolved = resolve(path)?;
        if !has_extension_ignore_ascii(&resolved, "mirumestyle") || resolved.is_dir() {
            return Err(WriteError::NotAllowed(resolved));
        }
        let mut guard = write_lock(&self.style_exports);
        if !guard.contains(&resolved) {
            guard.push(resolved.clone());
        }
        Ok(resolved)
    }

    /// Atomically writes a registered `.mirumestyle` export file without
    /// touching any source media.
    pub fn write_style_export(&self, path: &Path, bytes: &[u8]) -> Result<PathBuf, WriteError> {
        if is_symlink(path) {
            return Err(WriteError::NotAllowed(path.to_path_buf()));
        }
        let resolved = resolve(path)?;
        let allowed = self.style_exports.read().unwrap_or_else(|e| e.into_inner());
        if !allowed.contains(&resolved) {
            return Err(WriteError::NotAllowed(resolved));
        }
        if let Some(parent) = resolved.parent()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent)?;
        }
        atomic_write_sibling(&resolved, ".mirumestyle-tmp", bytes)?;
        Ok(resolved)
    }

    /// Registers an explicit `export_folder` subdirectory (such as `<shoot>/export`).
    ///
    /// Refuses:
    /// - symlinks,
    /// - any path equal to or above a protected source root (only strict
    ///   subdirectories of a source root or outside folders may be registered),
    /// - any existing directory that already contains source library media
    ///   (RAW/video/sidecar files or when `has_existing_source_files` is true).
    pub fn allow_export_folder(&self, dir: &Path) -> Result<PathBuf, WriteError> {
        self.allow_export_folder_checked(dir, false)
    }

    /// Like [`Self::allow_export_folder`], also allowing the caller (e.g.
    /// library DB) to declare that `dir` already contains tracked non-export
    /// source files.
    pub fn allow_export_folder_checked(
        &self,
        dir: &Path,
        has_existing_source_files: bool,
    ) -> Result<PathBuf, WriteError> {
        if is_symlink(dir) {
            return Err(WriteError::NotAllowed(dir.to_path_buf()));
        }
        let resolved = resolve(dir)?;
        if self.is_forbidden_card_or_immich(&resolved, true, false) {
            return Err(WriteError::NotAllowed(resolved));
        }
        let protected = self.protected.read().unwrap_or_else(|e| e.into_inner());
        // Cannot register a protected source root itself or an ancestor of one.
        if protected.iter().any(|p| *p == resolved || p.starts_with(&resolved)) {
            return Err(WriteError::Protected(resolved));
        }
        if has_existing_source_files {
            return Err(WriteError::Protected(resolved));
        }
        // If the folder already exists on disk and sits inside a protected source
        // root, verify it contains no non-export source media files.
        let inside_protected = protected.iter().any(|p| resolved.starts_with(p));
        if inside_protected && resolved.is_dir() && dir_contains_source_media(&resolved)? {
            return Err(WriteError::Protected(resolved));
        }
        let mut guard = write_lock(&self.export_folders);
        if !guard.contains(&resolved) {
            guard.push(resolved.clone());
        }
        Ok(resolved)
    }

    /// Verifies `path` sits strictly inside a registered `export_folder` and is
    /// not a symlink.
    pub fn check_export_path(&self, path: &Path) -> Result<PathBuf, WriteError> {
        if is_symlink(path) {
            return Err(WriteError::NotAllowed(path.to_path_buf()));
        }
        let resolved = resolve(path)?;
        let folders = self.export_folders.read().unwrap_or_else(|e| e.into_inner());
        if !folders.iter().any(|f| resolved.starts_with(f) && resolved != *f) {
            return Err(WriteError::NotAllowed(resolved));
        }
        Ok(resolved)
    }

    /// Creates a new file strictly inside a registered `export_folder`. Never
    /// overwrites an existing file (`create_new`).
    pub fn create_export_file(&self, path: &Path) -> Result<File, WriteError> {
        let resolved = self.check_export_path(path)?;
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(std::fs::OpenOptions::new().write(true).create_new(true).open(resolved)?)
    }

    /// Registers an Immich `edits_root` folder. Only `*__edit*.{heic,jpg}`
    /// renders may be written or removed inside this root.
    pub fn allow_immich_edits_root(&self, root: &Path) -> Result<PathBuf, WriteError> {
        if is_symlink(root) {
            return Err(WriteError::NotAllowed(root.to_path_buf()));
        }
        let resolved = resolve(root)?;
        if self.is_forbidden_card_or_immich(&resolved, true, false) {
            return Err(WriteError::NotAllowed(resolved));
        }
        let protected = self.protected.read().unwrap_or_else(|e| e.into_inner());
        if protected.iter().any(|p| resolved.starts_with(p) || p.starts_with(&resolved)) {
            return Err(WriteError::Protected(resolved));
        }
        let mut guard = write_lock(&self.immich_edits_roots);
        if !guard.contains(&resolved) {
            guard.push(resolved.clone());
        }
        Ok(resolved)
    }

    /// Verifies `path` lies strictly inside a registered Immich `edits_root`
    /// and its filename matches `*__edit*.{heic,jpg}` (case-insensitive).
    pub fn check_immich_edit_path(&self, path: &Path) -> Result<PathBuf, WriteError> {
        if is_symlink(path) {
            return Err(WriteError::NotAllowed(path.to_path_buf()));
        }
        let resolved = resolve(path)?;
        let roots = self.immich_edits_roots.read().unwrap_or_else(|e| e.into_inner());
        let under_root = roots.iter().any(|r| resolved.starts_with(r) && resolved != *r);
        if !under_root || !is_immich_edit_filename(&resolved) {
            return Err(WriteError::NotAllowed(resolved));
        }
        Ok(resolved)
    }

    /// Writes a published render (`*__edit*.{heic,jpg}`) atomically inside a
    /// registered Immich `edits_root`.
    pub fn write_immich_edit(&self, path: &Path, bytes: &[u8]) -> Result<PathBuf, WriteError> {
        let resolved = self.check_immich_edit_path(path)?;
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent)?;
        }
        atomic_write_sibling(&resolved, ".mirume-edit-tmp", bytes)?;
        Ok(resolved)
    }

    /// Removes a previously published render (`*__edit*.{heic,jpg}`) inside a
    /// registered Immich `edits_root`. Refuses any non-`__edit` file.
    pub fn remove_immich_edit(&self, path: &Path) -> Result<(), WriteError> {
        let resolved = self.check_immich_edit_path(path)?;
        match std::fs::remove_file(&resolved) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(WriteError::Io(e)),
        }
    }

    fn is_forbidden_card_or_immich(
        &self,
        resolved: &Path,
        check_parent_card_layout: bool,
        target_is_file: bool,
    ) -> bool {
        if self.has_immich_marker_above_cached(resolved, target_is_file) {
            return true;
        }
        if self
            .immich_media_roots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|r| resolved.starts_with(r))
        {
            return true;
        }
        if self
            .card_roots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|c| resolved.starts_with(c))
        {
            return true;
        }
        if has_dcim_component(resolved) {
            return true;
        }
        if check_parent_card_layout
            && let Some(parent) = resolved.parent()
            && looks_like_camera_card_root(parent)
        {
            return true;
        }
        self.is_under_mounted_camera_card(resolved)
    }

    fn is_under_mounted_camera_card(&self, resolved: &Path) -> bool {
        let epoch = self.cache_epoch.load(Ordering::Acquire);
        {
            let cache = self.mounted_card_roots.read().unwrap_or_else(|e| e.into_inner());
            if cache.populated_at.is_some_and(|t| t.elapsed() < CARD_ROOTS_TTL) {
                return cache.roots.iter().any(|mp| resolved.starts_with(mp));
            }
        }
        // Enumerate mounted volumes outside the lock so concurrent readers are never blocked on I/O.
        let mut fresh_roots = Vec::new();
        for entry in crate::volume::mounted_volumes() {
            if entry.can_be_camera_card()
                && let Ok(mp) = resolve(&entry.volume.mount_point)
                && looks_like_camera_card_root(&mp)
                && !fresh_roots.contains(&mp)
            {
                fresh_roots.push(mp);
            }
        }
        let mut cache = write_lock(&self.mounted_card_roots);
        if self.cache_epoch.load(Ordering::Acquire) != epoch {
            return fresh_roots.iter().any(|mp| resolved.starts_with(mp));
        }
        if cache.populated_at.is_none_or(|t| t.elapsed() >= CARD_ROOTS_TTL) {
            cache.roots = fresh_roots;
            cache.populated_at = Some(Instant::now());
            cache.refreshes = cache.refreshes.saturating_add(1);
        }
        cache.roots.iter().any(|mp| resolved.starts_with(mp))
    }

    fn has_immich_marker_above_cached(&self, resolved: &Path, target_is_file: bool) -> bool {
        let start_dir = if target_is_file {
            resolved.parent().unwrap_or(resolved)
        } else {
            resolved
        };

        // Always stat `start_dir/.immich` directly (1 fast `exists()` syscall, never
        // negative-cached) so creating `.immich` in a previously-checked target directory
        // is caught immediately with zero delay.
        if start_dir.join(".immich").exists() {
            return true;
        }

        let epoch = self.cache_epoch.load(Ordering::Acquire);

        // Fast read-lock probe over strict ancestor directories above `start_dir`.
        let mut uncached: Vec<PathBuf> = Vec::new();
        let mut cached_hit: Option<bool> = None;
        {
            let cache = self.immich_ancestor_cache.read().unwrap_or_else(|e| e.into_inner());
            let fresh = cache.populated_at.is_some_and(|t| t.elapsed() < IMMICH_ANCESTOR_TTL);
            if fresh {
                for anc in start_dir.ancestors().skip(1).take(35) {
                    if let Some(&hit) = cache.entries.get(anc) {
                        cached_hit = Some(hit);
                        break;
                    }
                    uncached.push(anc.to_path_buf());
                }
            } else {
                for anc in start_dir.ancestors().skip(1).take(35) {
                    uncached.push(anc.to_path_buf());
                }
            }
        }

        if cached_hit == Some(true) {
            // An ancestor already had `.immich`; record visited intermediate ancestors as `true` too.
            self.record_immich_cache_entries(epoch, &uncached, true);
            return true;
        }

        // Probe only uncached ancestors strictly above `start_dir` below the first cached-false ancestor.
        let mut probed_below = Vec::with_capacity(uncached.len());
        for anc in uncached {
            if anc.join(".immich").exists() {
                probed_below.push(anc);
                self.record_immich_cache_entries(epoch, &probed_below, true);
                return true;
            }
            probed_below.push(anc);
        }
        self.record_immich_cache_entries(epoch, &probed_below, false);
        false
    }

    fn record_immich_cache_entries(&self, expected_epoch: u64, dirs: &[PathBuf], has_marker: bool) {
        if dirs.is_empty() {
            return;
        }
        let mut cache = write_lock(&self.immich_ancestor_cache);
        if self.cache_epoch.load(Ordering::Acquire) != expected_epoch {
            return;
        }
        let expired = cache.populated_at.is_none_or(|t| t.elapsed() >= IMMICH_ANCESTOR_TTL);
        if expired || cache.entries.len().saturating_add(dirs.len()) > IMMICH_PROBE_CACHE_MAX_ENTRIES {
            cache.entries.clear();
            cache.populated_at = Some(Instant::now());
        }
        for dir in dirs {
            cache.entries.insert(dir.clone(), has_marker);
        }
    }

    #[cfg(test)]
    fn card_roots_refresh_count(&self) -> u64 {
        self.mounted_card_roots.read().unwrap_or_else(|e| e.into_inner()).refreshes
    }

    #[cfg(test)]
    fn immich_cache_len(&self) -> usize {
        self.immich_ancestor_cache.read().unwrap_or_else(|e| e.into_inner()).entries.len()
    }
}

fn has_dcim_component(path: &Path) -> bool {
    path.components().any(|c| {
        matches!(c, Component::Normal(os) if os.to_str().is_some_and(|s| s.eq_ignore_ascii_case("dcim")))
    })
}

fn has_subdir_case_insensitive(dir: &Path, wanted_lower: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|n| n.to_ascii_lowercase() == wanted_lower)
            && e.file_type().is_ok_and(|ft| ft.is_dir())
    })
}

fn looks_like_camera_card_root(root: &Path) -> bool {
    if has_subdir_case_insensitive(root, "dcim") || has_subdir_case_insensitive(root, "avchd") {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(root) else { return false };
    for entry in entries.flatten() {
        if entry.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case("private"))
            && entry.file_type().is_ok_and(|ft| ft.is_dir())
        {
            let priv_dir = entry.path();
            if has_subdir_case_insensitive(&priv_dir, "m4root") || has_subdir_case_insensitive(&priv_dir, "avchd") {
                return true;
            }
        }
    }
    false
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn has_extension_ignore_ascii(path: &Path, ext: &str) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn is_project_document_extension(path: &Path) -> bool {
    has_extension_ignore_ascii(path, "mirume") || has_extension_ignore_ascii(path, "imagelancer")
}

fn is_immich_edit_filename(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let ext_ok = ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("jpg");
    ext_ok && !stem.starts_with("__edit") && stem.contains("__edit")
}

fn dir_contains_source_media(dir: &Path) -> io::Result<bool> {
    const SOURCE_EXTS: &[&str] = &[
        "arw", "cr2", "cr3", "crw", "nef", "nrw", "orf", "raf", "rw2", "dng", "pef", "srw", "3fr", "iiq", "fff", "x3f",
        "erf", "mos", "mrw", "rwl", "sr2", "srf", "kdc", "dcr", "mov", "mp4", "m4v", "mts", "m2ts", "avi", "mkv", "mxf",
        "insv", "3gp", "webm", "braw", "r3d", "xmp", "jpg", "jpeg", "heic", "heif", "png", "tif", "tiff", "webp",
    ];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        for entry in std::fs::read_dir(&cur)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.file_type().is_dir() {
                stack.push(entry.path());
            } else if meta.file_type().is_file() {
                let p = entry.path();
                if let Some(ext) = p.extension().and_then(|e| e.to_str())
                    && SOURCE_EXTS.contains(&ext.to_ascii_lowercase().as_str())
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn atomic_write_sibling(target: &Path, suffix: &str, bytes: &[u8]) -> Result<(), WriteError> {
    let parent = target.parent().ok_or_else(|| WriteError::NotAllowed(target.to_path_buf()))?;
    let fname = target.file_name().and_then(|n| n.to_str()).ok_or_else(|| WriteError::NotAllowed(target.to_path_buf()))?;
    let tmp = parent.join(format!(".{fname}.{}{suffix}", uuid::Uuid::new_v4().hyphenated()));
    let write_res = (|| -> io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(WriteError::Io(e));
    }
    if let Err(e) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(WriteError::Io(e));
    }
    Ok(())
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

    #[test]
    fn narrow_rules_for_projects_styles_export_folders_and_immich_edits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("shoot");
        let edits = dir.path().join("immich-edits");
        std::fs::create_dir_all(&src).expect("mkdir src");
        std::fs::create_dir_all(&edits).expect("mkdir edits");
        std::fs::write(src.join("DSC0001.ARW"), b"raw").expect("write raw");

        let gate = WriteGate::new();
        gate.protect(&src).expect("protect");

        // 1. User-chosen `.mirume` project document may sit beside source media.
        let proj = src.join("client.mirume");
        assert!(matches!(gate.allow_project_document(&src.join("client.db")), Err(WriteError::NotAllowed(_))));
        gate.allow_project_document(&proj).expect("allow .mirume");
        gate.check_project_document(&proj).expect("check .mirume");
        gate.check_project_document(&src.join("client.mirume-journal")).expect("check journal");
        assert!(matches!(gate.check_project_document(&src.join("DSC0001.ARW")), Err(WriteError::NotAllowed(_))));

        // 2. `.mirumestyle` export file.
        let style = dir.path().join("film.mirumestyle");
        assert!(matches!(gate.allow_style_export(&dir.path().join("film.json")), Err(WriteError::NotAllowed(_))));
        gate.allow_style_export(&style).expect("allow .mirumestyle");
        gate.write_style_export(&style, br#"{"schema":1}"#).expect("write style");
        assert_eq!(std::fs::read(&style).expect("read style"), br#"{"schema":1}"#);

        // 3. `export_folder`: refuses protected root itself and folders holding existing source media.
        assert!(matches!(gate.allow_export_folder(&src), Err(WriteError::Protected(_))));
        let existing_sub = src.join("day1");
        std::fs::create_dir_all(&existing_sub).expect("mkdir day1");
        std::fs::write(existing_sub.join("IMG_0001.JPG"), b"jpg").expect("write jpg");
        assert!(matches!(gate.allow_export_folder(&existing_sub), Err(WriteError::Protected(_))));

        let export_sub = src.join("export");
        gate.allow_export_folder(&export_sub).expect("allow clean export subfolder");
        let mut f = gate.create_export_file(&export_sub.join("out.jpg")).expect("create export");
        f.write_all(b"rendered").expect("write export");
        assert!(matches!(gate.create_export_file(&export_sub.join("out.jpg")), Err(WriteError::Io(_))));

        // 4. Immich `edits_root`: only `*__edit*.{heic,jpg}` allowed.
        gate.allow_immich_edits_root(&edits).expect("allow edits root");
        assert!(matches!(gate.write_immich_edit(&edits.join("DSC0001.jpg"), b"x"), Err(WriteError::NotAllowed(_))));
        assert!(matches!(gate.write_immich_edit(&edits.join("DSC0001__edit.png"), b"x"), Err(WriteError::NotAllowed(_))));
        let ok_edit = edits.join("2026/DSC0001__edit.heic");
        gate.write_immich_edit(&ok_edit, b"heic-render").expect("write heic edit");
        assert_eq!(std::fs::read(&ok_edit).expect("read edit"), b"heic-render");
        gate.remove_immich_edit(&ok_edit).expect("remove edit");
        assert!(!ok_edit.exists());

        // Original RAW untouched.
        assert_eq!(std::fs::read(src.join("DSC0001.ARW")).expect("read raw"), b"raw");
    }

    #[test]
    fn refuses_team_folder_and_xmp_sidecar_on_camera_cards_and_immich_roots() {
        let dir = tempfile::tempdir().expect("tempdir");

        // 1. Camera card layout (`DCIM`)
        let card = dir.path().join("SDCARD");
        let dcim_sub = card.join("DCIM/100MSDCF");
        std::fs::create_dir_all(&dcim_sub).expect("mkdir dcim");
        let card_raw = dcim_sub.join("DSC0001.ARW");
        std::fs::write(&card_raw, b"card-raw").expect("write card raw");

        let gate = WriteGate::new();
        gate.protect(&card).expect("protect card");
        assert!(matches!(gate.allow_team_folder(&card.join(".mirume-team")), Err(WriteError::NotAllowed(_))));
        assert!(matches!(gate.allow_team_folder(&dcim_sub.join(".mirume-team")), Err(WriteError::NotAllowed(_))));
        assert!(matches!(
            gate.write_xmp_sidecar(&card_raw, &dcim_sub.join("DSC0001.xmp"), b"<x:xmpmeta/>"),
            Err(WriteError::NotAllowed(_))
        ));

        // 2. Immich media root (`.immich` marker)
        let immich = dir.path().join("immich-library");
        let immich_sub = immich.join("upload/user1");
        std::fs::create_dir_all(&immich_sub).expect("mkdir immich");
        std::fs::write(immich.join(".immich"), b"").expect("write .immich");
        let immich_img = immich_sub.join("IMG_0001.JPG");
        std::fs::write(&immich_img, b"immich-jpg").expect("write immich jpg");

        gate.protect(&immich).expect("protect immich");
        assert!(matches!(gate.allow_team_folder(&immich.join(".mirume-team")), Err(WriteError::NotAllowed(_))));
        assert!(matches!(gate.allow_team_folder(&immich_sub.join(".mirume-team")), Err(WriteError::NotAllowed(_))));
        assert!(matches!(
            gate.write_xmp_sidecar(&immich_img, &immich_sub.join("IMG_0001.xmp"), b"<x:xmpmeta/>"),
            Err(WriteError::NotAllowed(_))
        ));
    }

    #[test]
    fn card_roots_and_immich_caches_reuse_snapshots_and_invalidate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let own = dir.path().join("own");
        let sub = own.join("nested/sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");

        let gate = WriteGate::new();
        gate.allow(&own).expect("allow own");
        assert_eq!(gate.card_roots_refresh_count(), 0);
        assert_eq!(gate.immich_cache_len(), 0);

        // First file check populates both caches once.
        gate.create_new(&sub.join("a.txt")).expect("first create_new");
        assert_eq!(gate.card_roots_refresh_count(), 1);
        assert!(gate.immich_cache_len() > 0);

        // Second check in the same folder reuses cached mounted card roots & `.immich` probe.
        gate.create_new(&sub.join("b.txt")).expect("second create_new");
        assert_eq!(gate.card_roots_refresh_count(), 1);

        // Introduce a `.immich` marker at `own` and invalidate (as `VolumeChanged` does).
        std::fs::write(own.join(".immich"), b"").expect("write .immich");
        gate.invalidate_card_roots_cache();
        assert_eq!(gate.immich_cache_len(), 0);

        // Next check sees `.immich` immediately and refuses the write.
        assert!(matches!(gate.create_new(&sub.join("c.txt")), Err(WriteError::NotAllowed(_))));
        assert!(gate.immich_cache_len() > 0);

        // Remove `.immich`, invalidate again, and confirm mounted card roots refresh on next check.
        std::fs::remove_file(own.join(".immich")).expect("remove .immich");
        gate.invalidate_card_roots_cache();
        gate.create_new(&sub.join("d.txt")).expect("create_new after invalidate");
        assert_eq!(gate.card_roots_refresh_count(), 2);
    }

    #[test]
    fn immich_marker_created_in_checked_start_dir_is_caught_immediately() {
        let dir = tempfile::tempdir().expect("tempdir");
        let own = dir.path().join("own");
        let active = own.join("nested/active");
        std::fs::create_dir_all(&active).expect("mkdir active");

        let gate = WriteGate::new();
        gate.allow(&own).expect("allow own");

        // Warm the ancestor cache with a successful write inside `active`.
        gate.create_new(&active.join("first.txt")).expect("initial write succeeds");
        assert!(gate.immich_cache_len() > 0);

        // Create `.immich` directly inside the previously-checked `start_dir` WITHOUT invalidating.
        std::fs::write(active.join(".immich"), b"").expect("write .immich");

        // WriteGate must catch `.immich` immediately with 0 delay (both file writes and dir checks).
        assert!(matches!(gate.create_new(&active.join("second.txt")), Err(WriteError::NotAllowed(_))));
        assert!(matches!(gate.check(&active), Err(WriteError::NotAllowed(_))));
    }
}
