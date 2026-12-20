//! Headless workflow services for `mirume-session`:
//! - `.mirume` [`ProjectDocument`] open/create/save-as & recent projects
//! - Smart Albums (`SmartAlbumSqlCompiler`), Album Groups & Multi-Scope queries
//! - Camera Cards (`CameraCard`) & verified SHA-256 [`ImportCopier`]
//! - Missing files, [`RelinkAssessment`]/[`RelinkReport`], [`DuplicateGroup`],
//!   [`CaptureOneCatalogImporter`], and [`TrashGate`] with `Put Back` undo
//! - Lightroom `crs:` foreign XMP detection/resolution & surgical `quick-xml` sidecars
//! - On-demand 48-entry LRU [`MetadataReader`] & 3-Tier [`LogDetector`]

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::smart_album::SmartAlbumPredicate;
use mirume_core::{CommandError, MediaKind, ObservedFile};
use mirume_db::capture_one::{
    CaptureOneCatalogImporter, CaptureOneImportOptions, CaptureOneImportReport, CaptureOneInspection,
};
use mirume_db::duplicates::DuplicateGroup;
use mirume_db::project::ProjectDocument;
use mirume_db::relink::{RelinkAssessment, RelinkEvidence, RelinkReport};
use mirume_db::{AlbumGroupRecord, Library, SmartAlbumRecord};
use mirume_develop::{
    DevelopState, EditRecipe, canonical_crs, crs_hash, develop_state, extract_crs_settings, recipe_from_crs,
};
use mirume_fsio::copier::{
    ImportCopier, ImportFile, ImportFolderScheme, ImportGroup, ImportNameScheme, ImportPreset, system_time_to_secs,
};
use mirume_fsio::trash::{TrashBackend, TrashCandidate, TrashGate, TrashOutcome, TrashedMove};
use mirume_fsio::volume::{VolumeEntry, eject_volume};
use mirume_fsio::write::WriteGate;
use mirume_ingest::ListOptions;
use mirume_ingest::card::CameraCard;
use mirume_media::full_meta::{FullMetadata, MetadataReader};
use mirume_media::log_detect::{LogDetectionOutcome, LogDetector, LumaFlatness};
use mirume_media::xmp::{CrsHashPatch, LabelPatch, RatingPatch, XmpPatch, merge_xmp, sidecar_path_for};

use crate::{Item, Session, SessionHandles, db_error, to_system_time};

/// Summary of an opened `.mirume` project document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectInfo {
    pub path: PathBuf,
    pub name: String,
    pub project_id: Option<String>,
    pub read_only: bool,
}

impl ProjectInfo {
    pub fn from_doc(doc: &ProjectDocument) -> Self {
        let path = doc.path().to_path_buf();
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Mirume Project".to_owned());
        Self {
            path,
            name,
            project_id: doc.project_id().map(str::to_owned),
            read_only: doc.is_read_only(),
        }
    }
}

/// Headless scope selector for multi-scope union queries.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum QueryScope {
    AllMedia,
    Root(i64),
    Folder { root_key: i64, rel_prefix: String },
    Album(i64),
    SmartAlbum(i64),
    Camera(String),
    UnknownCamera,
    MissingFiles,
    Bin,
}

/// Parameters for a verified SHA-256 card/folder import job.
#[derive(Clone, Debug)]
pub struct CardImportRequest {
    pub source: PathBuf,
    pub destination: PathBuf,
    /// Template supporting `{YYYY}`/`{year}`, `{MM}`/`{month}`, `{DD}`/`{day}`.
    pub subfolder_template: String,
    pub name_scheme: ImportNameScheme,
    pub copy_companions: bool,
    pub eject_after: bool,
    pub auto_add_and_scan: bool,
}

impl CardImportRequest {
    pub fn preset(&self) -> ImportPreset {
        let raw = self.subfolder_template.trim();
        let folders = if raw.is_empty() {
            ImportFolderScheme::None
        } else {
            ImportFolderScheme::Custom(raw.to_owned())
        };
        ImportPreset { folders, names: self.name_scheme }
    }
}

/// Summary of a discovered import source before copying starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportDiscoverySummary {
    pub groups: usize,
    pub total_files: usize,
    pub outstanding_files: usize,
    pub already_imported_files: usize,
}

/// Summary of a completed verified import run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardImportReport {
    pub groups_discovered: usize,
    pub files_copied: usize,
    pub files_skipped: usize,
    pub bytes_copied: u64,
    pub destinations: Vec<PathBuf>,
    pub cancelled: bool,
    pub ejected: bool,
    pub eject_error: Option<String>,
}

/// Foreign Lightroom / ACR `crs:` XMP edit detected beside an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignXmpInfo {
    pub sidecar_path: PathBuf,
    pub crs_hash: String,
    pub source_app: String,
}

/// Bounded undo stack of [`TrashGate`] moves (enables *Put Back* restoring originals + `.xmp`).
#[derive(Clone, Debug, Default)]
pub struct TrashHistory {
    batches: Vec<Vec<TrashedMove>>,
}

impl TrashHistory {
    pub fn record(&mut self, moves: Vec<TrashedMove>) {
        if !moves.is_empty() {
            self.batches.push(moves);
            if self.batches.len() > 20 {
                self.batches.remove(0);
            }
        }
    }

    pub fn can_put_back(&self) -> bool {
        !self.batches.is_empty()
    }

    pub fn pop_last(&mut self) -> Option<Vec<TrashedMove>> {
        self.batches.pop()
    }
}

impl Session {
    // ---- .mirume ProjectDocument ----

    pub fn active_project(&self) -> Option<&ProjectDocument> {
        self.project.as_ref()
    }

    pub fn project_info(&self) -> Option<ProjectInfo> {
        self.project.as_ref().map(ProjectInfo::from_doc)
    }

    pub fn recent_projects(&self) -> &[PathBuf] {
        &self.recent_projects
    }

    pub fn set_recent_projects(&mut self, paths: Vec<PathBuf>) {
        self.recent_projects.clear();
        for p in paths {
            self.record_recent_project(p);
        }
    }

    fn record_recent_project(&mut self, path: PathBuf) {
        self.recent_projects.retain(|existing| existing != &path);
        self.recent_projects.insert(0, path);
        self.recent_projects.truncate(12);
    }

    /// Opens an **existing** `.mirume` or legacy `.imagelancer` project document via `WriteGate`
    /// (always `DELETE` journal mode). Fails without creating any file on disk if `path` was moved
    /// or deleted, and registers any mounted `project_root`s into the session library.
    pub fn open_project(&mut self, path: &Path) -> Result<ProjectInfo, CommandError> {
        if !path.is_file() {
            return Err(CommandError::Failed(format!(
                "project document does not exist: {}",
                path.display()
            )));
        }
        self.gate
            .allow_project_document(path)
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        if let Some(prev) = self.project.take() {
            let _ = prev.release_lock();
        }
        let doc = ProjectDocument::open(path, &self.gate).map_err(db_error)?;
        let info = ProjectInfo::from_doc(&doc);
        let proj_roots = doc.roots().unwrap_or_default();
        self.record_recent_project(info.path.clone());
        // Register mounted roots in `self.library` before attaching `self.project` so
        // `add_folder` does not write duplicate normalized rows back into `project_root`.
        for pr in proj_roots {
            let root_path = normalize_project_root_path(&pr.path);
            if root_path.is_dir() {
                let _ = self.add_folder(&root_path);
            }
        }
        self.project = Some(doc);
        self.reload_items();
        Ok(info)
    }

    /// Creates a new `.mirume` project document at `path` (appending `.mirume` if omitted).
    pub fn create_project(&mut self, path: &Path) -> Result<ProjectInfo, CommandError> {
        let target = ensure_mirume_ext(path);
        if let Some(prev) = self.project.take() {
            let _ = prev.release_lock();
        }
        self.gate
            .allow_project_document(&target)
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        let doc = ProjectDocument::create(&target, &self.gate).map_err(db_error)?;
        let info = ProjectInfo::from_doc(&doc);
        self.record_recent_project(info.path.clone());
        self.project = Some(doc);
        self.bump_revision();
        Ok(info)
    }

    /// Saves a consistent copy of the active `.mirume` project to `destination` via `WriteGate`.
    pub fn save_project_as(&mut self, destination: &Path) -> Result<ProjectInfo, CommandError> {
        let target = ensure_mirume_ext(destination);
        self.gate
            .allow_project_document(&target)
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        let new_doc = if let Some(cur) = self.project.as_ref() {
            cur.save_as(&target, &self.gate).map_err(db_error)?
        } else {
            ProjectDocument::create(&target, &self.gate).map_err(db_error)?
        };
        if let Some(prev) = self.project.take() {
            let _ = prev.release_lock();
        }
        let info = ProjectInfo::from_doc(&new_doc);
        self.record_recent_project(info.path.clone());
        self.project = Some(new_doc);
        self.bump_revision();
        Ok(info)
    }

    /// Returns the active `.mirume` / `.imagelancer` project's root folder paths, or `None` when no project is open.
    pub fn active_project_roots(&self) -> Option<Vec<PathBuf>> {
        let doc = self.project.as_ref()?;
        let records = doc.roots().unwrap_or_default();
        Some(
            records
                .into_iter()
                .map(|r| {
                    let p = normalize_project_root_path(&r.path);
                    p.canonicalize().unwrap_or(p)
                })
                .collect(),
        )
    }

    /// Returns the active project's stored `project_root.id` UUIDs, or `None` when no project is open.
    pub fn active_project_root_ids(&self) -> Option<HashSet<String>> {
        let doc = self.project.as_ref()?;
        let records = doc.roots().unwrap_or_default();
        Some(records.into_iter().map(|r| r.id).collect())
    }

    /// Resolves the active project's materialized `membership` (`file_id` UUIDs) against the local
    /// library into `file.key`s, or `None` when no project is open.
    pub fn active_project_member_file_keys(&self) -> Option<HashSet<i64>> {
        let doc = self.project.as_ref()?;
        let ids = doc.membership().unwrap_or_default();
        Some(self.library.file_keys_for_ids(&ids).unwrap_or_default())
    }

    /// Adds `path` to the active `.mirume` project's `project_root` table (and registers it in the
    /// library if mounted). Returns `Ok(true)` if newly added to the project.
    pub fn add_root_to_active_project(&mut self, path: &Path) -> Result<bool, CommandError> {
        if self.project.is_none() {
            return Err(CommandError::Failed("no active project".into()));
        }
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let path_str = resolved
            .to_str()
            .ok_or_else(|| CommandError::BadArguments(format!("{} is not a Unicode path", resolved.display())))?
            .to_owned();
        let display_name = resolved.file_name().and_then(|n| n.to_str()).map(str::to_owned);
        let inserted = {
            let doc = self.project.as_ref().ok_or_else(|| CommandError::Failed("no active project".into()))?;
            let (_, ins) = doc
                .upsert_root_by_path(&path_str, display_name.as_deref())
                .map_err(db_error)?;
            ins
        };
        if resolved.is_dir() {
            let _ = self.add_folder(&resolved);
        }
        self.bump_revision();
        Ok(inserted)
    }

    pub fn close_project(&mut self) -> Result<(), CommandError> {
        if let Some(prev) = self.project.take() {
            prev.release_lock().map_err(db_error)?;
            self.bump_revision();
        }
        Ok(())
    }

    /// Refreshes the active `.mirume` project's advisory lock heartbeat (`access_lock.heartbeat_at`).
    /// Returns `Ok(true)` when an active writable project lock was refreshed.
    pub fn refresh_project_lock(&mut self) -> Result<bool, CommandError> {
        let Some(doc) = self.project.as_ref() else {
            return Ok(false);
        };
        if doc.is_read_only() {
            return Ok(false);
        };
        doc.refresh_lock().map_err(db_error)?;
        Ok(true)
    }

    /// Persists workspace layout JSON into the active `.mirume` project (`workspace_layout`).
    pub fn save_project_layout(&mut self, json: &str) -> Result<(), CommandError> {
        let Some(doc) = self.project.as_ref() else {
            return Err(CommandError::Failed("no active project".into()));
        };
        doc.set_workspace_layout_json(json).map_err(db_error)?;
        self.bump_revision();
        Ok(())
    }

    /// Loads workspace layout JSON from the active `.mirume` project, if any.
    pub fn load_project_layout(&self) -> Option<String> {
        self.project.as_ref()?.workspace_layout_json().ok().flatten()
    }

    // ---- Smart Albums, Album Groups & Multi-Scope Queries ----

    pub fn create_album_group(&mut self, name: &str, parent_key: Option<i64>) -> Result<AlbumGroupRecord, CommandError> {
        let rec = self.library.create_album_group(name, parent_key).map_err(db_error)?;
        self.bump_revision();
        Ok(rec)
    }

    pub fn rename_album_group(&mut self, group_key: i64, name: &str) -> Result<(), CommandError> {
        self.library.rename_album_group(group_key, name).map_err(db_error)?;
        self.bump_revision();
        Ok(())
    }

    pub fn move_album_to_group(&mut self, album_key: i64, group_key: Option<i64>) -> Result<(), CommandError> {
        self.library.move_album(album_key, group_key).map_err(db_error)?;
        self.bump_revision();
        Ok(())
    }

    pub fn delete_album_group(&mut self, group_key: i64) -> Result<(), CommandError> {
        self.library.delete_album_group(group_key).map_err(db_error)?;
        self.bump_revision();
        Ok(())
    }

    pub fn create_smart_album(
        &mut self,
        name: &str,
        predicate: &SmartAlbumPredicate,
        parent_key: Option<i64>,
    ) -> Result<SmartAlbumRecord, CommandError> {
        let rec = self.library.create_smart_album(name, predicate, parent_key).map_err(db_error)?;
        self.bump_revision();
        Ok(rec)
    }

    pub fn smart_album_parent_key(&self, smart_key: i64) -> Result<Option<i64>, CommandError> {
        self.library.smart_album_parent_key(smart_key).map_err(db_error)
    }

    pub fn update_smart_album_preserving_parent(
        &mut self,
        smart_key: i64,
        name: &str,
        predicate: &SmartAlbumPredicate,
    ) -> Result<(), CommandError> {
        self.library
            .update_smart_album_preserving_parent(smart_key, name, predicate)
            .map_err(db_error)?;
        self.bump_revision();
        Ok(())
    }

    pub fn update_smart_album(
        &mut self,
        smart_key: i64,
        name: &str,
        predicate: &SmartAlbumPredicate,
        parent_key: Option<i64>,
    ) -> Result<(), CommandError> {
        self.library.update_smart_album(smart_key, name, predicate, parent_key).map_err(db_error)?;
        self.bump_revision();
        Ok(())
    }

    pub fn delete_smart_album(&mut self, smart_key: i64) -> Result<(), CommandError> {
        self.library.delete_smart_album(smart_key).map_err(db_error)?;
        self.bump_revision();
        Ok(())
    }

    /// Evaluates a stored smart album via `SmartAlbumSqlCompiler` against SQLite.
    pub fn evaluate_smart_album(&self, smart_key: i64) -> Result<Vec<i64>, CommandError> {
        let albums = self.library.smart_albums().map_err(db_error)?;
        let Some(rec) = albums.into_iter().find(|a| a.key == smart_key) else {
            return Err(CommandError::BadArguments(format!("unknown smart album {smart_key}")));
        };
        let pred: SmartAlbumPredicate = serde_json::from_str(&rec.predicate_json)
            .map_err(|e| CommandError::Failed(format!("invalid smart album predicate: {e}")))?;
        self.library.smart_album_file_keys(&pred).map_err(db_error)
    }

    pub fn evaluate_smart_predicate(&self, predicate: &SmartAlbumPredicate) -> Result<Vec<i64>, CommandError> {
        self.library.smart_album_file_keys(predicate).map_err(db_error)
    }

    pub fn smart_album_counts(&self) -> Result<HashMap<i64, i64>, CommandError> {
        self.library.smart_album_counts().map_err(db_error)
    }

    /// Evaluates the union of items matching any of `scopes` (preserving library order).
    pub fn items_matching_scopes(&self, scopes: &[QueryScope]) -> Result<Vec<Item>, CommandError> {
        if scopes.is_empty() {
            return Ok(self.items.iter().filter(|it| !it.is_binned).cloned().collect());
        }
        let mut wanted_keys: HashSet<i64> = HashSet::new();
        let mut include_missing = false;
        let album_memberships = self.library.all_album_memberships().unwrap_or_default();

        for scope in scopes {
            match scope {
                QueryScope::AllMedia => {
                    for it in &self.items {
                        if !it.is_binned {
                            wanted_keys.insert(it.key);
                        }
                    }
                }
                QueryScope::Bin => {
                    for it in &self.items {
                        if it.is_binned {
                            wanted_keys.insert(it.key);
                        }
                    }
                }
                QueryScope::MissingFiles => include_missing = true,
                QueryScope::Root(rk) => {
                    for it in &self.items {
                        if !it.is_binned && it.root_key == *rk {
                            wanted_keys.insert(it.key);
                        }
                    }
                }
                QueryScope::Folder { root_key, rel_prefix } => {
                    let prefix = format!("{}/", rel_prefix.trim_end_matches('/'));
                    for it in &self.items {
                        if !it.is_binned && it.root_key == *root_key {
                            let norm = it.rel_path.replace('\\', "/");
                            if norm == *rel_prefix || norm.starts_with(&prefix) {
                                wanted_keys.insert(it.key);
                            }
                        }
                    }
                }
                QueryScope::Album(ak) => {
                    if let Some(members) = album_memberships.get(ak) {
                        for &fk in members {
                            wanted_keys.insert(fk);
                        }
                    }
                }
                QueryScope::SmartAlbum(sk) => {
                    if let Ok(keys) = self.evaluate_smart_album(*sk) {
                        wanted_keys.extend(keys);
                    }
                }
                QueryScope::Camera(cam) => {
                    for it in &self.items {
                        let label = it
                            .camera_model
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or_else(|| it.camera_make.as_deref().map(str::trim).filter(|s| !s.is_empty()));
                        if !it.is_binned && label == Some(cam.as_str()) {
                            wanted_keys.insert(it.key);
                        }
                    }
                }
                QueryScope::UnknownCamera => {
                    for it in &self.items {
                        let has_cam = it.camera_model.as_deref().is_some_and(|s| !s.trim().is_empty())
                            || it.camera_make.as_deref().is_some_and(|s| !s.trim().is_empty());
                        if !it.is_binned && !has_cam {
                            wanted_keys.insert(it.key);
                        }
                    }
                }
            }
        }

        let mut out: Vec<Item> = self.items.iter().filter(|it| wanted_keys.contains(&it.key)).cloned().collect();
        if include_missing {
            for m in self.missing_items()? {
                if !wanted_keys.contains(&m.key) {
                    out.push(m);
                }
            }
        }
        Ok(out)
    }

    // ---- Camera Cards & Verified SHA-256 ImportCopier ----

    pub fn mounted_camera_cards(&self) -> Vec<CameraCard> {
        CameraCard::mounted()
    }

    pub fn detect_camera_cards_from_volumes(&self, volumes: &[VolumeEntry]) -> Vec<CameraCard> {
        CameraCard::detect_from_volumes(&*self.fs, volumes)
    }

    pub fn eject_camera_card(&self, mount_path: &Path) -> Result<(), CommandError> {
        eject_volume(mount_path).map_err(|e| CommandError::Failed(e.to_string()))
    }

    /// Discovers media & companion groups (`RAW+JPG+XMP`) under `source` read-only via `SourceFs`,
    /// extracting EXIF `capture_date` when available and checking `v2` partial SHA-256 hashes
    /// against existing non-card library files to populate `is_already_imported`.
    pub fn discover_import_groups(&self, source: &Path) -> Result<Vec<ImportGroup>, CommandError> {
        self.handles().discover_import_groups(source)
    }

    /// Discovers import groups under `source` and summarizes group, total,
    /// outstanding, and already-imported file counts.
    pub fn summarize_import_source(
        &self,
        source: &Path,
        copy_companions: bool,
    ) -> Result<ImportDiscoverySummary, CommandError> {
        self.handles().summarize_import_source(source, copy_companions)
    }

    /// Executes a streaming SHA-256 verified import with `RAW+JPG+XMP` stem grouping,
    /// automatic duplicate skipping (`is_already_imported`), strict [`WriteGate`] protection
    /// on the source card, optional library auto-add/scan, and optional volume ejection.
    pub fn run_verified_import(
        &mut self,
        req: &CardImportRequest,
        on_progress: impl FnMut(usize, usize),
    ) -> Result<CardImportReport, CommandError> {
        self.run_verified_import_with_options(req, true, on_progress)
    }

    /// Like [`Self::run_verified_import`], allowing explicit control over `skip_duplicates`.
    pub fn run_verified_import_with_options(
        &mut self,
        req: &CardImportRequest,
        skip_duplicates: bool,
        on_progress: impl FnMut(usize, usize),
    ) -> Result<CardImportReport, CommandError> {
        let never_cancel = std::sync::atomic::AtomicBool::new(false);
        self.run_verified_import_cancellable(req, skip_duplicates, &never_cancel, on_progress)
    }

    /// Like [`Self::run_verified_import_with_options`], supporting cooperative cancellation
    /// via `cancel`. Already-verified files remain intact; cancellation skips remaining
    /// files and suppresses automatic volume ejection.
    pub fn run_verified_import_cancellable(
        &mut self,
        req: &CardImportRequest,
        skip_duplicates: bool,
        cancel: &std::sync::atomic::AtomicBool,
        on_progress: impl FnMut(usize, usize),
    ) -> Result<CardImportReport, CommandError> {
        let report = self.handles().run_verified_import_cancellable(req, skip_duplicates, cancel, on_progress)?;
        if req.auto_add_and_scan && report.files_copied > 0 {
            self.record_roots_in_project(std::slice::from_ref(&req.destination));
            self.sync_roots_and_reload();
        }
        Ok(report)
    }

    // ---- Missing Files, RelinkEngine, Duplicates, Capture One & TrashGate ----

    pub fn missing_items(&self) -> Result<Vec<Item>, CommandError> {
        let roots: HashMap<i64, PathBuf> = self
            .library
            .roots()
            .map_err(db_error)?
            .into_iter()
            .map(|r| (r.key, PathBuf::from(r.path)))
            .collect();
        let rows = self.library.missing_rows().map_err(db_error)?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let root = roots.get(&r.root_key)?;
                Some(Item {
                    key: r.key,
                    root_key: r.root_key,
                    path: root.join(&r.rel),
                    rel_path: r.rel,
                    kind: r.kind,
                    size: r.size,
                    modified: r.modified.and_then(to_system_time),
                    modified_secs: r.modified,
                    pixel_size: r.pixel_width.zip(r.pixel_height),
                    orientation: r.orientation,
                    rating: r.rating,
                    is_rejected: r.is_rejected,
                    label: r.label,
                    camera_make: r.camera_make,
                    camera_model: r.camera_model,
                    has_edit: r.has_edit,
                    has_note: r.has_note,
                    is_binned: r.is_binned,
                    duration_seconds: r.duration_seconds,
                })
            })
            .collect())
    }

    /// Scans `search_folder` read-only and evaluates relink matches for `root_key`.
    pub fn assess_relink_folder(&self, root_key: i64, search_folder: &Path) -> Result<RelinkAssessment, CommandError> {
        self.handles().assess_relink_folder(root_key, search_folder)
    }

    pub fn apply_relink_folder(
        &mut self,
        root_key: i64,
        search_folder: &Path,
        minimum_evidence: RelinkEvidence,
    ) -> Result<RelinkReport, CommandError> {
        let assessment = self.assess_relink_folder(root_key, search_folder)?;
        let report = self.library.apply_relink(&assessment, minimum_evidence).map_err(db_error)?;
        let canon = search_folder.canonicalize().unwrap_or_else(|_| search_folder.to_path_buf());
        let _ = self.gate.protect(&canon);
        if !self.roots.contains(&canon) {
            self.roots = self
                .library
                .roots()
                .unwrap_or_default()
                .into_iter()
                .map(|r| PathBuf::from(r.path))
                .collect();
        }
        self.reload_items();
        Ok(report)
    }

    /// Relinks every root that has missing files against `search_folder` (picking matching roots).
    pub fn relink_all_missing_from_folder(&mut self, search_folder: &Path) -> Result<Vec<RelinkReport>, CommandError> {
        let reports = self.handles().relink_all_missing_from_folder(search_folder)?;
        if !reports.is_empty() {
            self.sync_roots_and_reload();
        }
        Ok(reports)
    }

    /// Hashes size-colliding unhashed files via `content_hash_v2` and returns duplicate groups.
    pub fn scan_duplicates(&mut self) -> Result<Vec<DuplicateGroup>, CommandError> {
        self.handles().scan_duplicates()
    }

    /// Moves `file_keys` to the OS Trash strictly via [`TrashGate`] (`NSFileManager::trashItemAtURL`
    /// on macOS; custom `backend` for headless tests). Records moves for *Put Back* undo.
    pub fn move_items_to_trash(
        &mut self,
        file_keys: &[i64],
        backend: Option<&dyn TrashBackend>,
    ) -> Result<TrashOutcome, CommandError> {
        let roots: HashMap<i64, (PathBuf, String)> = self
            .library
            .roots()
            .map_err(db_error)?
            .into_iter()
            .map(|r| (r.key, (PathBuf::from(r.path), r.volume_id)))
            .collect();
        let immich_roots: HashSet<i64> = self
            .library
            .immich_sources()
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.root_key)
            .collect();
        let key_set: HashSet<i64> = file_keys.iter().copied().collect();

        let mut candidates = Vec::new();
        for it in &self.items {
            if !key_set.contains(&it.key) {
                continue;
            }
            let Some((root_path, volume_id)) = roots.get(&it.root_key) else { continue };
            candidates.push(TrashCandidate {
                file_key: it.key,
                path: it.path.clone(),
                root_path: root_path.clone(),
                expected_volume_id: volume_id.clone(),
                is_local_placement: !immich_roots.contains(&it.root_key),
            });
        }

        let card_vols: Vec<String> = self
            .mounted_camera_cards()
            .into_iter()
            .map(|c| c.volume.id)
            .collect();
        let mut protected_folders: Vec<PathBuf> = Vec::new();
        if let Some(lib_dir) = self.library.path().and_then(|p| p.parent()) {
            protected_folders.push(lib_dir.to_path_buf());
        }
        if let Ok(prefixes) = self.library.all_immich_local_prefixes() {
            for lp in prefixes {
                protected_folders.push(PathBuf::from(lp));
            }
        }
        let trash_gate = TrashGate::new(protected_folders, card_vols);
        let outcome = match backend {
            Some(b) => trash_gate.move_to_trash_with(&candidates, b),
            None => trash_gate.move_to_trash(&candidates),
        };

        if !outcome.forgotten.is_empty() {
            // Clear `file_bin` entries before marking missing so trashed files do not
            // remain stuck in both Bin and Missing Files simultaneously.
            let _ = self.library.set_binned_batch(&outcome.forgotten, false);
            self.library.mark_missing(&outcome.forgotten).map_err(db_error)?;
        }
        if !outcome.moves.is_empty() {
            self.trash_history.record(outcome.moves.clone());
        }
        self.reload_items();
        Ok(outcome)
    }

    pub fn can_put_back_trash(&self) -> bool {
        self.trash_history.can_put_back()
    }

    /// Restores the most recently trashed batch (files + `.xmp` sidecars) via [`TrashGate::put_back`]
    /// and rescans so restored items immediately reappear in the library.
    pub fn put_back_last_trash(&mut self) -> Result<(usize, Vec<TrashedMove>), CommandError> {
        let Some(moves) = self.trash_history.pop_last() else {
            return Ok((0, Vec::new()));
        };
        let total = moves.len();
        let failed = TrashGate::put_back(&moves);
        let restored = total.saturating_sub(failed.len());
        if restored > 0 {
            let _ = self.scan();
        }
        Ok((restored, failed))
    }

    pub fn inspect_capture_one(&self, catalog_path: &Path) -> Result<CaptureOneInspection, CommandError> {
        self.handles().inspect_capture_one(catalog_path)
    }

    pub fn import_capture_one(
        &mut self,
        catalog_path: &Path,
        mappings: Option<&HashMap<String, String>>,
        options: &CaptureOneImportOptions,
    ) -> Result<CaptureOneImportReport, CommandError> {
        let report = self.handles().import_capture_one(catalog_path, mappings, options)?;
        self.reload_items();
        Ok(report)
    }

    // ---- Lightroom CRSImport & Surgical quick-xml .xmp Sidecars ----

    pub fn detect_foreign_xmp(&self, media_path: &Path) -> Result<Option<ForeignXmpInfo>, CommandError> {
        let fk_opt = self.find_file_key_for_path(media_path);
        self.detect_foreign_xmp_inner(fk_opt, media_path)
    }

    pub fn detect_foreign_xmp_for_item(
        &self,
        file_key: i64,
        media_path: &Path,
    ) -> Result<Option<ForeignXmpInfo>, CommandError> {
        self.detect_foreign_xmp_inner(Some(file_key), media_path)
    }

    fn detect_foreign_xmp_inner(
        &self,
        file_key: Option<i64>,
        media_path: &Path,
    ) -> Result<Option<ForeignXmpInfo>, CommandError> {
        detect_foreign_xmp_with(&*self.fs, &self.library, file_key, media_path)
    }

    /// Persists `(file_key, crs_hash)` in SQLite (`dismissed_foreign_xmp`) without
    /// ever touching or mutating the user's `.xmp` sidecar on disk.
    pub fn acknowledge_foreign_xmp(&self, file_key: i64, crs_hash: &str) -> Result<(), CommandError> {
        self.library
            .set_dismissed_foreign_xmp_hash(file_key, crs_hash)
            .map_err(db_error)
    }

    /// Resolves foreign `crs:` settings in a sidecar **without mutating the `.xmp` file on disk**:
    /// - `import_theirs == true`: imports Lightroom adjustments via `recipe_from_crs`, commits to library,
    ///   and records `(file_key, crs_hash)` in `dismissed_foreign_xmp` in SQLite.
    /// - `import_theirs == false` (*Keep Mine*): records `(file_key, crs_hash)` in `dismissed_foreign_xmp`
    ///   in SQLite without altering the recipe or touching the sidecar file on disk.
    pub fn resolve_foreign_xmp(
        &mut self,
        file_key: i64,
        media_path: &Path,
        import_theirs: bool,
    ) -> Result<Option<EditRecipe>, CommandError> {
        let sidecar = sidecar_path_for(media_path);
        let mut f = self
            .fs
            .open(&sidecar)
            .map_err(|e| CommandError::Failed(format!("open {}: {e}", sidecar.display())))?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)
            .map_err(|e| CommandError::Failed(format!("read {}: {e}", sidecar.display())))?;

        let crs = extract_crs_settings(&bytes)
            .map_err(|e| CommandError::Failed(format!("parse XMP crs: {e}")))?;
        let item_meta = self.items.iter().find(|it| it.key == file_key).map(|it| (it.kind, it.orientation));
        let is_raw = item_meta.is_some_and(|(k, _)| k == MediaKind::Raw);
        let orientation = item_meta.and_then(|(_, o)| o);

        let imported = if import_theirs {
            let recipe = recipe_from_crs(&crs, is_raw, orientation);
            self.set_recipe(file_key, recipe.clone())?;
            Some(recipe)
        } else {
            None
        };

        if let Some(hash) = compute_foreign_crs_digest(&bytes) {
            self.acknowledge_foreign_xmp(file_key, &hash)?;
        }
        Ok(imported)
    }

    fn find_file_key_for_path(&self, media_path: &Path) -> Option<i64> {
        if let Some(it) = self.items.iter().find(|it| it.path == media_path) {
            return Some(it.key);
        }
        if let Ok(canon) = media_path.canonicalize()
            && let Some(it) = self.items.iter().find(|it| it.path == canon)
        {
            return Some(it.key);
        }
        self.library.file_key_for_path(media_path).ok().flatten()
    }

    /// Exports approximate Adobe Camera Raw / Lightroom `crs:` develop adjustments
    /// (`crs:Exposure2012`, `crs:Contrast2012`, `crs:Highlights2012`, `crs:Shadows2012`,
    /// `crs:Whites2012`, `crs:Blacks2012`, `crs:Saturation`, `crs:Clarity2012`,
    /// `crs:Dehaze`, `crs:Temperature`, `crs:Tint`) + `mirume:crsHash` into the
    /// adjacent `.xmp` sidecar via [`WriteGate::write_xmp_sidecar`].
    ///
    /// Preserves existing ratings/labels/keywords and strictly refuses camera cards
    /// and `.immich` media roots.
    pub fn write_develop_xmp_sidecar(
        &self,
        gate: &WriteGate,
        media_path: &Path,
        recipe: &EditRecipe,
    ) -> Result<PathBuf, CommandError> {
        self.handles().write_develop_xmp_sidecar_with_gate(gate, media_path, recipe)
    }

    /// Applies a surgical `quick-xml` [`XmpPatch`] to the adjacent `.xmp` sidecar via [`WriteGate`].
    pub fn write_xmp_sidecar_patch(&self, media_path: &Path, patch: &XmpPatch) -> Result<PathBuf, CommandError> {
        self.handles().write_xmp_sidecar_patch(media_path, patch)
    }

    /// Syncs a library item's rating, rejection, color label, and tags into its `.xmp` sidecar via `WriteGate`.
    pub fn sync_item_xmp(
        &self,
        file_key: i64,
        media_path: &Path,
        write_ratings: bool,
    ) -> Result<Option<PathBuf>, CommandError> {
        self.handles().sync_item_xmp(file_key, media_path, write_ratings)
    }

    // ---- MetadataReader (48-entry LRU) & 3-Tier LogDetector ----

    pub fn metadata_reader(&self) -> &MetadataReader {
        &self.metadata_reader
    }

    pub fn read_full_metadata(&self, item: &Item) -> FullMetadata {
        self.metadata_reader.read(&*self.fs, item.key, item.size, &item.path, item.kind)
    }

    pub fn detect_log_profile(
        &self,
        clip_path: &Path,
        poster_flatness: Option<LumaFlatness>,
    ) -> LogDetectionOutcome {
        detect_log_profile_with(&*self.fs, clip_path, poster_flatness)
    }
}

impl SessionHandles {
    pub fn mounted_camera_cards(&self) -> Vec<CameraCard> {
        CameraCard::mounted()
    }

    pub fn discover_import_groups(&self, source: &Path) -> Result<Vec<ImportGroup>, CommandError> {
        let source_canon = source.canonicalize().unwrap_or_else(|_| source.to_path_buf());
        let mut raw_observed: Vec<ObservedFile> = Vec::new();
        let mut dirs_seen: HashSet<String> = HashSet::new();
        let mut rels_seen: HashSet<String> = HashSet::new();
        let options = ListOptions { threads: 4, excluded: Vec::new(), batch: 512, selection: None };
        mirume_ingest::list_root(Arc::clone(&self.fs), source, &options, |batch| {
            for f in batch {
                let dir_rel = f.rel.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_owned());
                dirs_seen.insert(dir_rel);
                rels_seen.insert(f.rel.clone());
                raw_observed.push(f);
            }
        })
        .map_err(|e| CommandError::Failed(format!("scan source {}: {e}", source.display())))?;

        let candidate_sizes: Vec<u64> = raw_observed
            .iter()
            .filter(|f| matches!(f.kind, MediaKind::Image | MediaKind::Raw | MediaKind::Video))
            .map(|f| f.size)
            .collect();
        if let Ok(unhashed) = self.library.unhashed_non_card_files_matching_sizes(&candidate_sizes)
            && !unhashed.is_empty()
        {
            let mut computed: Vec<(i64, [u8; 32])> = Vec::new();
            for (fk, lib_path) in unhashed {
                let lib_canon = lib_path.canonicalize().unwrap_or_else(|_| lib_path.clone());
                if lib_canon.starts_with(&source_canon) {
                    continue;
                }
                if let Ok((digest, _)) = mirume_fsio::hash::sample_hash_v2(&*self.fs, &lib_path) {
                    computed.push((fk, digest));
                }
            }
            if !computed.is_empty() {
                let entries: Vec<(i64, i32, &[u8])> = computed
                    .iter()
                    .map(|(fk, d)| (*fk, mirume_core::team::ContentKey::ALGO_SAMPLED_HEAD_TAIL_V2, d.as_slice()))
                    .collect();
                let _ = self.library.store_content_hashes_if_missing(&entries);
            }
        }
        let known_hashes = self.library.non_card_v2_content_hashes().unwrap_or_default();

        let mut files = Vec::with_capacity(raw_observed.len());
        let mut exif_dates_by_group: HashMap<String, f64> = HashMap::new();
        let mut has_exif_date: Vec<bool> = Vec::new();
        let mut meta_buf = Vec::new();

        for f in raw_observed {
            let filename = f.name().to_owned();
            let is_displayable = matches!(f.kind, MediaKind::Image | MediaKind::Raw | MediaKind::Video);
            let full_path = source.join(&f.rel);
            let mut exif_capture = None;
            let mut is_already_imported = false;

            if is_displayable {
                if let Ok(mut sf) = self.fs.open(&full_path)
                    && let Ok((meta, _)) = mirume_ingest::meta::extract(&mut sf, f.kind, &mut meta_buf)
                {
                    exif_capture = meta.capture_date;
                }
                if let Ok((digest, _)) = mirume_fsio::hash::sample_hash_v2(&*self.fs, &full_path) {
                    is_already_imported = known_hashes.contains(&digest);
                }
            }

            if let Some(cd) = exif_capture {
                let gkey = group_stem_key(&f.rel, &filename);
                exif_dates_by_group
                    .entry(gkey)
                    .and_modify(|prev| {
                        if cd < *prev {
                            *prev = cd;
                        }
                    })
                    .or_insert(cd);
            }

            has_exif_date.push(exif_capture.is_some());
            files.push(ImportFile {
                relative_path: f.rel,
                filename,
                size: f.size,
                capture_or_modified_date: exif_capture.or(f.modified),
                is_displayable,
                is_already_imported,
            });
        }

        for (idx, file) in files.iter_mut().enumerate() {
            if !has_exif_date[idx] {
                let gkey = group_stem_key(&file.relative_path, &file.filename);
                if let Some(&cd) = exif_dates_by_group.get(&gkey) {
                    file.capture_or_modified_date = Some(cd);
                }
            }
        }

        for dir_rel in dirs_seen {
            let dir_path = if dir_rel.is_empty() { source.to_path_buf() } else { source.join(&dir_rel) };
            let Ok(entries) = self.fs.list_dir(&dir_path) else { continue };
            for entry in entries {
                if entry.kind != mirume_fsio::EntryKind::File {
                    continue;
                }
                let Some(name) = entry.name.to_str() else { continue };
                let is_xmp = Path::new(name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("xmp"));
                if !is_xmp {
                    continue;
                }
                let rel = if dir_rel.is_empty() { name.to_owned() } else { format!("{dir_rel}/{name}") };
                if rels_seen.insert(rel.clone()) {
                    let _ = system_time_to_secs;
                    files.push(ImportFile {
                        relative_path: rel,
                        filename: name.to_owned(),
                        size: entry.size,
                        capture_or_modified_date: None,
                        is_displayable: false,
                        is_already_imported: false,
                    });
                }
            }
        }
        Ok(ImportGroup::group_by_stem(files))
    }

    pub fn summarize_import_source(
        &self,
        source: &Path,
        copy_companions: bool,
    ) -> Result<ImportDiscoverySummary, CommandError> {
        let groups = self.discover_import_groups(source)?;
        let mut total_files = 0usize;
        let mut outstanding_files = 0usize;
        for g in &groups {
            total_files += g
                .members
                .iter()
                .filter(|m| copy_companions || m.is_displayable)
                .count();
            outstanding_files += g
                .outstanding()
                .into_iter()
                .filter(|m| copy_companions || m.is_displayable)
                .count();
        }
        Ok(ImportDiscoverySummary {
            groups: groups.len(),
            total_files,
            outstanding_files,
            already_imported_files: total_files.saturating_sub(outstanding_files),
        })
    }

    pub fn run_verified_import_cancellable(
        &self,
        req: &CardImportRequest,
        skip_duplicates: bool,
        cancel: &std::sync::atomic::AtomicBool,
        mut on_progress: impl FnMut(usize, usize),
    ) -> Result<CardImportReport, CommandError> {
        if crate::is_under_immich_marker(&req.destination) {
            return Err(CommandError::Failed(format!(
                "import destination refused: {} is inside an Immich media root",
                req.destination.display()
            )));
        }
        let source_canon = req.source.canonicalize().unwrap_or_else(|_| req.source.clone());
        let groups = self.discover_import_groups(&source_canon)?;
        let preset = req.preset();

        let dest_gate = WriteGate::new();
        let _ = dest_gate.protect(&source_canon);
        let _ = dest_gate.forbid_card_root(&source_canon);
        if let Some(lib_dir) = self.library.path().and_then(|p| p.parent()) {
            let _ = dest_gate.protect(lib_dir);
        }
        for card in self.mounted_camera_cards() {
            let _ = dest_gate.forbid_card_root(&card.volume.mount_point);
        }
        if let Ok(prefixes) = self.library.all_immich_local_prefixes() {
            for lp in prefixes {
                let _ = dest_gate.forbid_immich_root(Path::new(&lp));
            }
        }
        if let Ok(exp_paths) = self.library.export_folder_paths() {
            for exp in exp_paths {
                let _ = dest_gate.protect(Path::new(&exp));
            }
        }
        let dest_canon = req.destination.canonicalize().unwrap_or_else(|_| req.destination.clone());
        if let Ok(db_roots) = self.library.roots() {
            for r in db_roots {
                let root = PathBuf::from(&r.path);
                if !dest_canon.starts_with(&root) {
                    let _ = dest_gate.protect(&root);
                }
            }
        }
        dest_gate
            .allow(&req.destination)
            .map_err(|e| CommandError::Failed(format!("import destination refused: {e}")))?;
        dest_gate
            .check(&req.destination.join(".mirume-import-probe"))
            .map_err(|e| CommandError::Failed(format!("import destination refused: {e}")))?;
        if !req.destination.exists() {
            dest_gate
                .create_allowed_root(&req.destination)
                .map_err(|e| CommandError::Failed(format!("create destination failed: {e}")))?;
        }

        let total_files: usize = groups
            .iter()
            .map(|g| {
                let pool: Vec<&ImportFile> = if skip_duplicates {
                    g.outstanding()
                } else {
                    g.members.iter().collect()
                };
                pool.into_iter()
                    .filter(|m| req.copy_companions || m.is_displayable)
                    .count()
            })
            .sum();

        let mut report = CardImportReport { groups_discovered: groups.len(), ..CardImportReport::default() };
        let mut done = 0usize;
        on_progress(0, total_files);

        'groups: for group in &groups {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                report.cancelled = true;
                break;
            }
            let all_wanted_count = group
                .members
                .iter()
                .filter(|m| req.copy_companions || m.is_displayable)
                .count();
            let members: Vec<&ImportFile> = if skip_duplicates {
                group
                    .outstanding()
                    .into_iter()
                    .filter(|m| req.copy_companions || m.is_displayable)
                    .collect()
            } else {
                group
                    .members
                    .iter()
                    .filter(|m| req.copy_companions || m.is_displayable)
                    .collect()
            };
            report.files_skipped += all_wanted_count.saturating_sub(members.len());
            if members.is_empty() {
                continue;
            }
            let date = group.earliest_date();
            let sub = preset.subfolder(date);
            let folder = if sub.is_empty() { req.destination.clone() } else { req.destination.join(&sub) };
            let desired_base = preset.base_name(&group.stem, date);
            let base = group.free_base_name(&desired_base, &folder);

            for member in members {
                if cancel.load(std::sync::atomic::Ordering::Acquire) {
                    report.cancelled = true;
                    break 'groups;
                }
                let src_path = source_canon.join(&member.relative_path);
                let suffix = member.filename.get(group.stem.len()..).unwrap_or("");
                let target_path = folder.join(format!("{base}{suffix}"));
                match ImportCopier::copy_verified(&*self.fs, &dest_gate, &src_path, &target_path, |_| {}) {
                    Ok(verified) => {
                        report.files_copied += 1;
                        report.bytes_copied = report.bytes_copied.saturating_add(verified.bytes);
                        report.destinations.push(verified.destination);
                    }
                    Err(mirume_fsio::copier::CopyError::NameTaken(_)) => {
                        report.files_skipped += 1;
                    }
                    Err(e) => {
                        return Err(CommandError::Failed(format!("import {}: {e}", member.filename)));
                    }
                }
                done += 1;
                on_progress(done, total_files);
            }
        }

        if req.auto_add_and_scan && report.files_copied > 0 {
            let _ = self.add_folder_to_library(&req.destination);
            let _ = self.scan_roots(None);
            let mut new_hashes: Vec<(i64, [u8; 32])> = Vec::new();
            for dest_path in &report.destinations {
                if let Ok(Some(fk)) = self.library.file_key_for_path(dest_path)
                    && let Ok((digest, _)) = mirume_fsio::hash::sample_hash_v2(&*self.fs, dest_path)
                {
                    new_hashes.push((fk, digest));
                }
            }
            if !new_hashes.is_empty() {
                let entries: Vec<(i64, i32, &[u8])> = new_hashes
                    .iter()
                    .map(|(fk, d)| (*fk, mirume_core::team::ContentKey::ALGO_SAMPLED_HEAD_TAIL_V2, d.as_slice()))
                    .collect();
                let _ = self.library.store_content_hashes_if_missing(&entries);
            }
        }

        if req.eject_after && !report.cancelled {
            match eject_volume(&source_canon) {
                Ok(()) => report.ejected = true,
                Err(e) => report.eject_error = Some(e.to_string()),
            }
        }

        Ok(report)
    }

    pub fn assess_relink_folder(&self, root_key: i64, search_folder: &Path) -> Result<RelinkAssessment, CommandError> {
        let canon = search_folder.canonicalize().unwrap_or_else(|_| search_folder.to_path_buf());
        let volume = mirume_fsio::probe(&canon).map_err(|e| CommandError::Failed(e.to_string()))?;
        let mut candidates: Vec<ObservedFile> = Vec::new();
        let options = ListOptions { threads: 4, excluded: Vec::new(), batch: 512, selection: None };
        mirume_ingest::list_root(Arc::clone(&self.fs), &canon, &options, |batch| {
            candidates.extend(batch);
        })
        .map_err(|e| CommandError::Failed(format!("list {}: {e}", canon.display())))?;

        self.library
            .assess_relink(root_key, &canon.to_string_lossy(), &volume.id, &candidates)
            .map_err(db_error)
    }

    pub fn relink_all_missing_from_folder(&self, search_folder: &Path) -> Result<Vec<RelinkReport>, CommandError> {
        let missing_roots = self.library.roots_with_missing_files().map_err(db_error)?;
        let mut reports = Vec::new();
        for (root_key, _) in missing_roots {
            let assessment = self.assess_relink_folder(root_key, search_folder)?;
            let strong = assessment
                .matches
                .iter()
                .filter(|m| m.evidence >= RelinkEvidence::FilenameAndSize)
                .count();
            if strong > 0 {
                let rep = self
                    .library
                    .apply_relink(&assessment, RelinkEvidence::FilenameAndSize)
                    .map_err(db_error)?;
                reports.push(rep);
            }
        }
        if !reports.is_empty() {
            let canon = search_folder.canonicalize().unwrap_or_else(|_| search_folder.to_path_buf());
            let _ = self.gate.protect(&canon);
            self.bump_revision();
        }
        Ok(reports)
    }

    pub fn scan_duplicates(&self) -> Result<Vec<DuplicateGroup>, CommandError> {
        let candidates = self.library.unhashed_duplicate_candidates().map_err(db_error)?;
        let mut computed: Vec<(i64, [u8; 32])> = Vec::new();
        for cand in &candidates {
            if let Ok((digest, _)) = mirume_fsio::content_hash_v2(&*self.fs, &cand.path) {
                computed.push((cand.file_key, digest));
            }
        }
        if !computed.is_empty() {
            let entries: Vec<(i64, i32, &[u8])> = computed
                .iter()
                .map(|(fk, d)| (*fk, mirume_core::team::ContentKey::ALGO_SAMPLED_HEAD_TAIL_V2, d.as_slice()))
                .collect();
            self.library.store_content_hashes_if_missing(&entries).map_err(db_error)?;
        }
        self.library.duplicate_groups().map_err(db_error)
    }

    pub fn inspect_capture_one(&self, catalog_path: &Path) -> Result<CaptureOneInspection, CommandError> {
        CaptureOneCatalogImporter::inspect(catalog_path, &self.library).map_err(db_error)
    }

    pub fn import_capture_one(
        &self,
        catalog_path: &Path,
        mappings: Option<&HashMap<String, String>>,
        options: &CaptureOneImportOptions,
    ) -> Result<CaptureOneImportReport, CommandError> {
        let auto_map;
        let map_ref = match mappings {
            Some(m) => m,
            None => {
                let insp = self.inspect_capture_one(catalog_path)?;
                auto_map = insp
                    .roots
                    .into_iter()
                    .filter_map(|r| r.suggested_local_path.map(|loc| (r.prefix, loc)))
                    .collect::<HashMap<_, _>>();
                &auto_map
            }
        };
        let report =
            CaptureOneCatalogImporter::perform_import(catalog_path, map_ref, options, &self.library).map_err(db_error)?;
        self.bump_revision();
        Ok(report)
    }

    pub fn write_develop_xmp_sidecar(&self, media_path: &Path, recipe: &EditRecipe) -> Result<PathBuf, CommandError> {
        self.write_develop_xmp_sidecar_with_gate(&self.gate, media_path, recipe)
    }

    pub fn write_develop_xmp_sidecar_with_gate(
        &self,
        gate: &WriteGate,
        media_path: &Path,
        recipe: &EditRecipe,
    ) -> Result<PathBuf, CommandError> {
        if crate::is_under_immich_marker(media_path) || self.is_in_db_immich_mapping(media_path) {
            return Err(CommandError::Failed(format!(
                "refused: {} is inside an Immich media root",
                media_path.display()
            )));
        }
        if self.is_on_camera_card(media_path) {
            return Err(CommandError::Failed(format!(
                "refused: {} is on a camera card",
                media_path.display()
            )));
        }
        let sidecar = sidecar_path_for(media_path);
        let existing = match self.fs.open(&sidecar) {
            Ok(mut f) => {
                let mut buf = String::new();
                f.read_to_string(&mut buf)
                    .map_err(|e| CommandError::Failed(format!("read {}: {e}", sidecar.display())))?;
                Some(buf)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(CommandError::Failed(format!("open {}: {e}", sidecar.display()))),
        };
        if let Some(ref xml_str) = existing
            && compute_foreign_crs_digest(xml_str.as_bytes()).is_some()
        {
            return Err(CommandError::Failed(format!(
                "refused: {} contains foreign develop settings (not written by Mirume)",
                sidecar.display()
            )));
        }
        let xml = build_develop_crs_xmp_xml(existing.as_deref(), recipe)
            .map_err(|e| CommandError::Failed(format!("serialize XMP crs: {e}")))?;
        gate.write_xmp_sidecar(media_path, &sidecar, xml.as_bytes())
            .map_err(|e| CommandError::Failed(e.to_string()))
    }

    fn is_in_db_immich_mapping(&self, path: &Path) -> bool {
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.library.all_immich_local_prefixes().ok().is_some_and(|prefixes| {
            prefixes.into_iter().any(|lp| {
                let lp_path = PathBuf::from(&lp);
                let lp_canon = lp_path.canonicalize().unwrap_or(lp_path);
                resolved.starts_with(&lp_canon) || path.starts_with(&lp)
            })
        })
    }

    fn is_on_camera_card(&self, path: &Path) -> bool {
        if path.components().any(|c| {
            matches!(c, std::path::Component::Normal(os) if os.to_str().is_some_and(|s| s.eq_ignore_ascii_case("dcim")))
        }) {
            return true;
        }
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.mounted_camera_cards().into_iter().any(|card| {
            let mp = card
                .volume
                .mount_point
                .canonicalize()
                .unwrap_or(card.volume.mount_point);
            resolved.starts_with(&mp)
        })
    }

    pub fn write_xmp_sidecar_patch(&self, media_path: &Path, patch: &XmpPatch) -> Result<PathBuf, CommandError> {
        let sidecar = sidecar_path_for(media_path);
        let existing = match self.fs.open(&sidecar) {
            Ok(mut f) => {
                let mut buf = String::new();
                f.read_to_string(&mut buf)
                    .map_err(|e| CommandError::Failed(format!("read {}: {e}", sidecar.display())))?;
                Some(buf)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(CommandError::Failed(format!("open {}: {e}", sidecar.display()))),
        };
        if let Some(updated) =
            merge_xmp(existing.as_deref(), patch).map_err(|e| CommandError::Failed(e.to_string()))?
        {
            self.gate
                .write_xmp_sidecar(media_path, &sidecar, updated.as_bytes())
                .map_err(|e| CommandError::Failed(e.to_string()))?;
        }
        Ok(sidecar)
    }

    pub fn sync_item_xmp(
        &self,
        file_key: i64,
        media_path: &Path,
        write_ratings: bool,
    ) -> Result<Option<PathBuf>, CommandError> {
        if !write_ratings {
            return Ok(None);
        }
        let rating_row = self.library.rating(file_key).map_err(db_error)?;
        let tags = self.library.user_tags(file_key).map_err(db_error)?;
        let rating = match rating_row.as_ref() {
            Some(r) if r.is_rejected => RatingPatch::Set(-1),
            Some(r) => match r.stars {
                Some(stars) if stars > 0 => RatingPatch::Set(stars as i8),
                _ => RatingPatch::Clear,
            },
            None => RatingPatch::Clear,
        };
        let label = match rating_row.as_ref().and_then(|r| r.label.as_deref()) {
            Some(l) if !l.trim().is_empty() => LabelPatch::Set(l.to_owned()),
            _ => LabelPatch::Clear,
        };
        let patch = XmpPatch {
            rating,
            label,
            keywords: Some(tags),
            crs_hash: CrsHashPatch::Keep,
        };
        self.write_xmp_sidecar_patch(media_path, &patch).map(Some)
    }
}

/// Pure helper usable outside `Session` (e.g. from `mirume-app`) to read a file's modified time in seconds.
pub fn file_modified_secs(path: &Path) -> Option<f64> {
    std::fs::metadata(path).ok()?.modified().ok().map(system_time_to_secs)
}

fn ensure_mirume_ext(path: &Path) -> PathBuf {
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mirume")) {
        path.to_path_buf()
    } else {
        path.with_extension("mirume")
    }
}

fn normalize_project_root_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    let cleaned = if stripped.len() > 1 { stripped.trim_end_matches('/') } else { stripped };
    PathBuf::from(cleaned)
}

/// Evaluates a stored smart album predicate directly against `library`.
pub fn smart_album_matching_keys(library: &Library, smart_key: i64) -> HashSet<i64> {
    let Ok(albums) = library.smart_albums() else { return HashSet::new() };
    let Some(rec) = albums.into_iter().find(|a| a.key == smart_key) else { return HashSet::new() };
    let Ok(pred) = serde_json::from_str::<SmartAlbumPredicate>(&rec.predicate_json) else { return HashSet::new() };
    library.smart_album_file_keys(&pred).unwrap_or_default().into_iter().collect()
}

fn group_stem_key(rel_path: &str, filename: &str) -> String {
    let dir = rel_path.rsplit_once('/').map_or("", |(d, _)| d);
    let stem = filename.split('.').next().filter(|s| !s.is_empty()).unwrap_or(filename);
    format!("{}/{}", dir.to_lowercase(), stem.to_lowercase())
}

/// Computes a deterministic SHA-256 hex digest over ALL `crs:` settings in `xmp_bytes`
/// (both scalar/list `crs:` values and structured `crs:` subtrees like masks/looks),
/// returning `None` unless [`develop_state`] reports [`DevelopState::Foreign`].
///
/// Used identically by both `detect_foreign_xmp` and `resolve_foreign_xmp` so
/// structured Lightroom masks never cause a re-prompt loop, while remaining invariant
/// to non-`crs:` updates (`xmp:Rating`, `xmp:Label`, `dc:subject`).
/// Lock-free foreign Lightroom/ACR `.xmp` sidecar detection suitable for background threads.
pub fn detect_foreign_xmp_with(
    fs: &dyn mirume_fsio::SourceFs,
    library: &Library,
    file_key: Option<i64>,
    media_path: &Path,
) -> Result<Option<ForeignXmpInfo>, CommandError> {
    let sidecar = sidecar_path_for(media_path);
    let bytes = match fs.open(&sidecar) {
        Ok(mut f) => {
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)
                .map_err(|e| CommandError::Failed(format!("read {}: {e}", sidecar.display())))?;
            buf
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(CommandError::Failed(format!("open {}: {e}", sidecar.display()))),
    };
    let Some(hash) = compute_foreign_crs_digest(&bytes) else {
        return Ok(None);
    };
    if let Some(fk) = file_key
        && let Ok(Some(dismissed)) = library.dismissed_foreign_xmp_hash(fk)
        && dismissed == hash
    {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&bytes);
    let source_app = if text.contains("Lightroom") {
        "Adobe Lightroom".to_owned()
    } else if text.contains("Camera Raw") || text.contains("crs:") {
        "Adobe Camera Raw / Lightroom".to_owned()
    } else {
        "External Editor".to_owned()
    };
    Ok(Some(ForeignXmpInfo { sidecar_path: sidecar, crs_hash: hash, source_app }))
}

/// Lock-free 3-tier video LOG profile detection suitable for background threads.
pub fn detect_log_profile_with(
    fs: &dyn mirume_fsio::SourceFs,
    clip_path: &Path,
    poster_flatness: Option<LumaFlatness>,
) -> LogDetectionOutcome {
    let detector = LogDetector;
    let mut outcome = detector.detect_clip(fs, clip_path);
    if outcome == LogDetectionOutcome::Unknown
        && let Some(sony) = mirume_media::log_detect::SonyClipMetadata::gamma_beside_clip(fs, clip_path)
    {
        outcome = detector.evaluate(&mirume_media::log_detect::ClipColorEvidence::default(), Some(sony));
    }
    match poster_flatness {
        Some(flat) => detector.refine(outcome, flat),
        None => outcome,
    }
}

fn compute_foreign_crs_digest(xmp_bytes: &[u8]) -> Option<String> {
    if !matches!(develop_state(xmp_bytes), Ok(DevelopState::Foreign)) {
        return None;
    }
    let vals = extract_crs_settings(xmp_bytes).unwrap_or_default();
    let canon = canonical_crs(&vals);
    let structured = extract_structured_crs_blocks(xmp_bytes, &vals);
    let payload = if structured.is_empty() {
        canon
    } else {
        format!("{canon}\n--structured--\n{}", structured.join("\n"))
    };
    Some(crs_hash(&payload))
}

fn extract_structured_crs_blocks(
    xmp_bytes: &[u8],
    scalar_vals: &std::collections::BTreeMap<String, mirume_develop::XmpValue>,
) -> Vec<String> {
    let text = String::from_utf8_lossy(xmp_bytes);
    let mut blocks = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel_idx) = text[search_from..].find("<crs:") {
        let start = search_from + rel_idx;
        let after_prefix = start + "<crs:".len();
        let rest = &text[after_prefix..];
        let name_len = rest
            .bytes()
            .take_while(|b| !b.is_ascii_whitespace() && *b != b'>' && *b != b'/')
            .count();
        if name_len == 0 {
            search_from = after_prefix;
            continue;
        }
        let prop_name = &rest[..name_len];
        let Some(tag_end_rel) = text[start..].find('>') else {
            break;
        };
        let tag_end = start + tag_end_rel;
        let is_self_closing = text.as_bytes().get(tag_end.saturating_sub(1)) == Some(&b'/');
        let block_end = if is_self_closing {
            tag_end + 1
        } else {
            let close_tag = format!("</crs:{prop_name}>");
            match text[tag_end + 1..].find(&close_tag) {
                Some(close_rel) => tag_end + 1 + close_rel + close_tag.len(),
                None => tag_end + 1,
            }
        };
        if !scalar_vals.contains_key(prop_name) {
            let normalized_ws = text[start..block_end].split_whitespace().collect::<Vec<_>>().join(" ");
            blocks.push(normalized_ws);
        }
        search_from = block_end;
    }
    blocks.sort();
    blocks
}

fn format_crs_signed_int(val: f64) -> String {
    let n = val.round() as i64;
    if n > 0 {
        format!("+{n}")
    } else {
        n.to_string()
    }
}

fn build_develop_crs_xmp_xml(existing_xml: Option<&str>, recipe: &EditRecipe) -> Result<String, String> {
    let norm = recipe.normalized();
    let exp = norm.exposure.unwrap_or_default();
    let hdr = norm.high_dynamic_range.unwrap_or_default();
    let clarity_amt = norm.clarity.as_ref().map_or(0.0, |c| c.amount);
    let dehaze_amt = norm.dehaze.as_ref().map_or(0.0, |d| d.amount);
    let has_settings = if norm.is_identity() { "False" } else { "True" };

    let mut crs_attrs: Vec<(&str, String)> = vec![
        ("crs:Version", "15.0".to_owned()),
        ("crs:ProcessVersion", "11.0".to_owned()),
        ("crs:HasSettings", has_settings.to_owned()),
        (
            "crs:Exposure2012",
            if exp.exposure > 0.0 {
                format!("+{:.2}", exp.exposure)
            } else {
                format!("{:.2}", exp.exposure)
            },
        ),
        ("crs:Contrast2012", format_crs_signed_int(exp.contrast)),
        ("crs:Highlights2012", format_crs_signed_int(hdr.highlights)),
        ("crs:Shadows2012", format_crs_signed_int(hdr.shadows)),
        ("crs:Whites2012", format_crs_signed_int(hdr.whites)),
        ("crs:Blacks2012", format_crs_signed_int(hdr.blacks)),
        ("crs:Saturation", format_crs_signed_int(exp.saturation)),
        ("crs:Clarity2012", format_crs_signed_int(clarity_amt)),
        ("crs:Dehaze", format_crs_signed_int(dehaze_amt)),
    ];

    if let Some(wb) = norm.white_balance.as_ref()
        && (wb.temperature.is_some() || wb.tint.is_some())
    {
        crs_attrs.push(("crs:WhiteBalance", "Custom".to_owned()));
        if let Some(temp) = wb.temperature {
            crs_attrs.push(("crs:Temperature", (temp.round() as i64).to_string()));
        }
        if let Some(tint) = wb.tint {
            crs_attrs.push(("crs:Tint", format_crs_signed_int(tint)));
        }
    } else {
        crs_attrs.push(("crs:WhiteBalance", "As Shot".to_owned()));
    }

    // Compute canonical `mirume:crsHash` over the serialized `crs:` attributes, then
    // surgically merge ONLY those attributes + `mirume:crsHash` into `existing_xml`
    // so every foreign namespace (IPTC, GPS, exif, xmpMM, Bridge, ratings, tags) is preserved verbatim.
    let probe_doc = mirume_media::xmp::merge_crs_attributes(None, &crs_attrs, "")
        .map_err(|e| e.to_string())?;
    let extracted = extract_crs_settings(probe_doc.as_bytes()).map_err(|e| e.to_string())?;
    let own_hash = crs_hash(&canonical_crs(&extracted));
    mirume_media::xmp::merge_crs_attributes(existing_xml, &crs_attrs, &own_hash)
        .map_err(|e| e.to_string())
}
