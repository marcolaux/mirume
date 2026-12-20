//! The session: what a window shows, independent of any window.
//!
//! Every [`Scope::Session`](mirume_core::Scope::Session) command has its
//! handler here, so the app, the headless runner (`mirume-cli`) and the tests
//! drive exactly the same code.
//!
//! The session is also where ingest and the library meet (the Swift app's
//! `MirumeCoordinator`): a scan lists each root (Pass A), writes what changed
//! to the library, marks what went missing, then reads metadata for new and
//! changed files on the root's volume queue (Pass B). The items a window
//! shows are the library's grid rows.

pub mod develop_services;
pub mod immich_service;
pub mod team_folder;
pub mod team_sync;
pub mod workflow;

pub use develop_services::{
    LinearPixelSlice, SessionAiMaskKind, convert_detected_faces, estimate_auto_straighten_for_pixels,
    estimate_auto_wb, estimate_auto_wb_relative, pick_white_balance_at, pick_white_balance_at_relative,
    pick_white_balance_relative, sample_color_range_at, sample_linear_patch, solve_auto_light_for_pixels,
};
pub use immich_service::{ImmichConfigInput, is_under_immich_marker};
pub use team_folder::{SegmentContents, TeamFolder, TeamFolderError};
pub use team_sync::{ClaimOutcome, TeamPhase, TeamStatus, TeamSync};
pub use workflow::{
    CardImportReport, CardImportRequest, ForeignXmpInfo, ImportDiscoverySummary, ProjectInfo, QueryScope,
    TrashHistory, detect_foreign_xmp_with, detect_log_profile_with, file_modified_secs, smart_album_matching_keys,
};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use mirume_core::{CommandError, MediaKind, ObservedFile, Outcome, Registry, catalog};
use mirume_db::project::ProjectDocument;
use mirume_db::{DbError, Library, XmpIngestEntry};
use mirume_develop::look_match::{LookMatchModel, ReferenceLookStore};
use mirume_develop::lut::FilmLutRegistry;
use mirume_develop::{
    BlackAndWhite, Clarity, ClarityMode, Dehaze, EditHistory, EditRecipe, ExportFormat, ExportOptions, Exposure,
    Grain, HighDynamicRange, Layer, LayerAdjustments, Mask, TileImage, Vignette, WhiteBalance, export_tiled_image,
};
use mirume_fsio::SourceFs;
use mirume_fsio::write::WriteGate;
use mirume_immich::{KeyringSecretStore, SecretStore};
pub use mirume_ingest::{CancelToken, Scheduler, VolumeQueue, priority};
use mirume_ingest::ListOptions;
use mirume_ingest::pass_b::{self, Job};
use mirume_media::full_meta::MetadataReader;
use mirume_media::{DecoderScratch, PreviewPurpose, ThumbJob, ThumbOptions, ThumbStats, ThumbnailStore};
use mirume_ml::CachedVisionService;
use serde_json::json;

/// Listing and metadata batches written per transaction.
const BATCH: usize = 2048;

#[derive(Clone, Debug)]
pub struct Item {
    /// The library's `file.key`.
    pub key: i64,
    pub root_key: i64,
    pub path: PathBuf,
    pub rel_path: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Modification date in seconds since 1970 (matches `file.modification_date`).
    pub modified_secs: Option<f64>,
    pub pixel_size: Option<(u32, u32)>,
    pub orientation: Option<u16>,
    pub rating: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub has_edit: bool,
    pub has_note: bool,
    pub is_binned: bool,
    pub duration_seconds: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanStats {
    pub files_seen: usize,
    pub items: usize,
    pub sidecars: usize,
    pub unreadable_dirs: usize,
    pub unreadable_files: usize,
    pub new: usize,
    pub changed: usize,
    pub missing: usize,
    pub metadata_read: usize,
    pub bytes_read: u64,
    /// Pass A, including the library writes.
    pub list_seconds: f64,
    /// Pass B, including the library writes.
    pub metadata_seconds: f64,
    pub seconds: f64,
}

/// Lock-free cooperative cancellation handle shared between the UI thread and
/// background `Session` scan / thumbnail workers.
#[derive(Clone, Debug, Default)]
pub struct SessionCancelHandle(Arc<std::sync::Mutex<mirume_ingest::CancelToken>>);

impl SessionCancelHandle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Signals cancellation to any currently running scan or thumbnail pass without needing the `Session` mutex.
    pub fn cancel(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).cancel();
    }

    /// Replaces the active token with a fresh uncancelled `CancelToken` and returns it.
    pub fn reset(&self) -> mirume_ingest::CancelToken {
        let fresh = mirume_ingest::CancelToken::new();
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = fresh.clone();
        fresh
    }

    /// Clones the current `CancelToken`.
    pub fn current(&self) -> mirume_ingest::CancelToken {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Returns `true` if the current token has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_cancelled()
    }
}

/// Cheap, cloneable lock-free service handles cloned from [`Session`] so
/// long-running background I/O (scans, thumbnail generation, card imports,
/// duplicate hashing, relinking, XMP sidecars, Immich/ML/style operations)
/// never hold `Arc<Mutex<Session>>` across disk or NAS loops.
#[derive(Clone)]
pub struct SessionHandles {
    pub fs: Arc<dyn SourceFs>,
    pub gate: Arc<WriteGate>,
    pub library: Arc<Library>,
    pub thumbs: Arc<ThumbnailStore>,
    pub scheduler: Arc<Scheduler>,
    pub cancel_handle: SessionCancelHandle,
    pub revision: Arc<AtomicU64>,
    pub immich_secrets: Arc<dyn SecretStore>,
    pub reference_looks: Option<Arc<ReferenceLookStore>>,
    pub film_luts: Option<Arc<FilmLutRegistry>>,
    pub(crate) vision: Arc<Mutex<Option<Arc<CachedVisionService>>>>,
    pub(crate) look_match_model: Arc<Mutex<Option<Arc<LookMatchModel>>>>,
    /// Serializes Pass A/B library scans (`scan_roots`) so Put Back, single-folder
    /// rescans, card-import scans, and full-library scans never overlap and `mark_missing`
    /// cannot race a concurrent restore.
    pub(crate) scan_lock: Arc<Mutex<()>>,
}

impl SessionHandles {
    pub fn bump_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Creates a standalone [`TeamSync`] sharing the same `library`, `gate`,
    /// and `fs` so callers can synchronize team state under a dedicated mutex
    /// without blocking on scans or `Session` state locks.
    pub fn make_team_sync(&self) -> TeamSync {
        TeamSync::new(
            Arc::clone(&self.library),
            Arc::clone(&self.gate),
            std::env::consts::OS,
            concat!("Mirume ", env!("CARGO_PKG_VERSION")),
        )
        .with_fs(Arc::clone(&self.fs))
    }

    pub(crate) fn containing_root(
        &self,
        preserved: &Path,
        canon: &Path,
    ) -> Result<Option<(mirume_db::Root, String)>, CommandError> {
        let mut roots = self.library.roots().map_err(db_error)?;
        roots.sort_by_key(|r| std::cmp::Reverse(Path::new(&r.path).components().count()));
        for root in roots {
            let rp = PathBuf::from(&root.path);
            let rel = preserved.strip_prefix(&rp).ok().map(Path::to_path_buf).or_else(|| {
                let r_canon = rp.canonicalize().ok()?;
                canon.strip_prefix(&r_canon).ok().map(Path::to_path_buf)
            });
            if let Some(rel) = rel {
                let rel = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                return Ok(Some((root, rel)));
            }
        }
        Ok(None)
    }

    pub(crate) fn checked_root_path(&self, preserved: &Path, canon: &Path) -> Result<String, CommandError> {
        if let Some(lib) = self.library.path() {
            let lib_dir = lib.parent().unwrap_or(lib);
            let lib_canon = lib.canonicalize().unwrap_or_else(|_| lib.to_path_buf());
            let lib_dir_canon = lib_dir.canonicalize().unwrap_or_else(|_| lib_dir.to_path_buf());
            if lib_canon.starts_with(canon) || canon.starts_with(&lib_dir_canon) {
                return Err(CommandError::BadArguments(format!(
                    "{} holds the library, or lies inside its folder; pick another folder",
                    preserved.display()
                )));
            }
        }
        Ok(preserved
            .to_str()
            .ok_or_else(|| CommandError::BadArguments(format!("{} is not a Unicode path", preserved.display())))?
            .to_owned())
    }

    /// Lock-free equivalent of [`Session::add_folder`] (writes only to `library`
    /// and protects via `gate`; callers that also maintain `Session::project` or
    /// `Session::roots` should sync those afterwards).
    pub fn add_folder_to_library(&self, folder: &Path) -> Result<bool, CommandError> {
        let canon = folder.canonicalize().map_err(|e| CommandError::Failed(format!("{}: {e}", folder.display())))?;
        if !canon.is_dir() {
            return Err(CommandError::BadArguments(format!("{} is not a folder", folder.display())));
        }
        let preserved = normalize_lexical_absolute(folder).unwrap_or_else(|_| canon.clone());
        let partial = self.library.partial_roots().map_err(db_error)?;
        if let Some((root, rel)) = self.containing_root(&preserved, &canon)? {
            if !partial.contains_key(&root.key) {
                return Ok(false);
            }
            if rel.is_empty() {
                self.library.clear_root_selection(root.key).map_err(db_error)?;
            } else {
                self.library.add_root_selection(root.key, &[rel]).map_err(db_error)?;
            }
            self.bump_revision();
            return Ok(true);
        }
        let path_text = self.checked_root_path(&preserved, &canon)?;
        self.gate.protect(&preserved).map_err(|e| CommandError::Failed(e.to_string()))?;
        let volume = mirume_fsio::probe(&preserved).map_err(|e| CommandError::Failed(e.to_string()))?;
        self.library.add_root(&path_text, &volume).map_err(db_error)?;
        for r in self.library.roots().map_err(db_error)? {
            let rp = PathBuf::from(&r.path);
            if partial.contains_key(&r.key) && rp != preserved && rp.starts_with(&preserved) {
                self.library.clear_root_selection(r.key).map_err(db_error)?;
            }
        }
        self.bump_revision();
        Ok(true)
    }

    /// Lock-free `"Include Whole Folder"` (`library.clear_root_selection`).
    pub fn include_whole_folder(&self, root_key: i64) -> Result<bool, CommandError> {
        let cleared = self.library.clear_root_selection(root_key).map_err(db_error)?;
        if cleared {
            self.bump_revision();
        }
        Ok(cleared)
    }

    /// Lock-free Pass A + Pass B + read-only XMP sidecar scan across all roots
    /// (`only_root_keys == None`) or a specific subset (`Some(keys)`).
    pub fn scan_roots(&self, only_root_keys: Option<&[i64]>) -> Result<ScanStats, CommandError> {
        if let Some(wanted) = only_root_keys
            && wanted.is_empty()
        {
            return Ok(ScanStats::default());
        }
        let _scan_guard = self.scan_lock.lock().unwrap_or_else(|e| e.into_inner());
        let t0 = Instant::now();
        let token = self.cancel_handle.current();
        let mut stats = ScanStats::default();
        let all_roots = self.library.roots().map_err(db_error)?;
        let all_root_paths: Vec<PathBuf> = all_roots.iter().map(|r| PathBuf::from(&r.path)).collect();
        let roots: Vec<_> = match only_root_keys {
            Some(wanted) => {
                let matched: Vec<_> = all_roots.into_iter().filter(|r| wanted.contains(&r.key)).collect();
                if matched.is_empty() {
                    return Err(CommandError::BadArguments(format!("unknown root keys {wanted:?}")));
                }
                matched
            }
            None => all_roots,
        };

        if token.is_cancelled() {
            stats.items = self.library.counts().map(|c| c.present as usize).unwrap_or(0);
            stats.seconds = t0.elapsed().as_secs_f64();
            self.bump_revision();
            return Ok(stats);
        }

        let export_folder_paths: Vec<PathBuf> = self
            .library
            .export_folder_paths()
            .unwrap_or_default()
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let export_records = self.library.export_folders().unwrap_or_default();

        for root in &roots {
            if token.is_cancelled() {
                break;
            }
            let root_path = PathBuf::from(&root.path);
            let Ok(volume) = mirume_fsio::probe(&root_path) else {
                stats.unreadable_dirs += 1;
                continue;
            };
            let effective_volume_id = if root.volume_id.trim().is_empty() {
                let _ = self.library.record_root_volume(root.key, &volume);
                volume.id.clone()
            } else if volume.id != root.volume_id {
                stats.unreadable_dirs += 1;
                continue;
            } else {
                root.volume_id.clone()
            };

            let t_list = Instant::now();
            let known = match self.library.known_files(root.key) {
                Ok(k) => k,
                Err(_) => continue,
            };

            let mut excluded: Vec<PathBuf> = all_root_paths
                .iter()
                .filter(|r| **r != root_path && r.starts_with(&root_path))
                .cloned()
                .collect();
            let mut export_rel_prefixes: Vec<String> = Vec::new();
            for rec in &export_records {
                if rec.root_key == root.key {
                    let clean_rel = rec.relative_path.replace('\\', "/").trim_matches('/').to_owned();
                    if !clean_rel.is_empty() {
                        let abs = root_path.join(&clean_rel);
                        if !excluded.contains(&abs) {
                            excluded.push(abs.clone());
                        }
                        if let Ok(canon) = abs.canonicalize()
                            && !excluded.contains(&canon)
                        {
                            excluded.push(canon);
                        }
                        export_rel_prefixes.push(clean_rel);
                    }
                }
            }
            let root_canon = root_path.canonicalize().ok();
            for exp_path in &export_folder_paths {
                if exp_path.starts_with(&root_path) && *exp_path != root_path {
                    if !excluded.contains(exp_path) {
                        excluded.push(exp_path.clone());
                    }
                    if let Ok(rel) = exp_path.strip_prefix(&root_path) {
                        let clean = rel.to_string_lossy().replace('\\', "/").trim_matches('/').to_owned();
                        if !clean.is_empty() && !export_rel_prefixes.contains(&clean) {
                            export_rel_prefixes.push(clean);
                        }
                    }
                } else if let (Some(rc), Ok(ec)) = (root_canon.as_ref(), exp_path.canonicalize())
                    && ec.starts_with(rc)
                    && ec != *rc
                    && let Ok(rel) = ec.strip_prefix(rc)
                {
                    let adj = root_path.join(rel);
                    if !excluded.contains(&adj) {
                        excluded.push(adj);
                    }
                    let clean = rel.to_string_lossy().replace('\\', "/").trim_matches('/').to_owned();
                    if !clean.is_empty() && !export_rel_prefixes.contains(&clean) {
                        export_rel_prefixes.push(clean);
                    }
                }
            }

            let options = ListOptions {
                threads: if volume.is_local { 8 } else { 16 },
                excluded,
                batch: BATCH,
                selection: self.library.root_selection(root.key).unwrap_or_default(),
            };
            let mut seen: HashSet<String> = HashSet::with_capacity(known.len());
            let mut jobs: Vec<Job> = Vec::new();
            let mut xmp_candidates: Vec<(i64, PathBuf)> = Vec::new();
            let mut write_error = None;
            let listed = mirume_ingest::list_root_cancellable(
                Arc::clone(&self.fs),
                &root_path,
                &options,
                Some(&token),
                |batch| {
                    if token.is_cancelled() {
                        return;
                    }
                    let mut inserts: Vec<ObservedFile> = Vec::new();
                    let mut updates = Vec::new();
                    for f in batch {
                        if is_inside_export_prefix(&f.rel, &export_rel_prefixes) {
                            continue;
                        }
                        match known.get(&f.rel) {
                            None => inserts.push(f),
                            Some(k) => {
                                let changed = k.size != f.size || !mirume_db::dates_equal(k.modified, f.modified);
                                if changed || k.missing {
                                    stats.changed += usize::from(changed);
                                    updates.push((k.key, f.clone()));
                                }
                                let full_path = root_path.join(&f.rel);
                                if changed || !k.metadata_current {
                                    jobs.push(Job { key: k.key, path: full_path.clone(), kind: f.kind });
                                }
                                xmp_candidates.push((k.key, full_path));
                                seen.insert(f.rel);
                            }
                        }
                    }
                    if token.is_cancelled() {
                        return;
                    }
                    match self.library.apply_listing(root.key, &effective_volume_id, &inserts, &updates) {
                        Ok(keys) => {
                            stats.new += keys.len();
                            for (key, f) in keys.into_iter().zip(inserts) {
                                let full_path = root_path.join(&f.rel);
                                jobs.push(Job { key, path: full_path.clone(), kind: f.kind });
                                xmp_candidates.push((key, full_path));
                                seen.insert(f.rel);
                            }
                        }
                        Err(e) => write_error = Some(e),
                    }
                },
            );
            let (listing, was_cancelled) = match listed {
                Ok(l) => l,
                Err(_) => {
                    if token.is_cancelled() {
                        break;
                    }
                    stats.unreadable_dirs += 1;
                    continue;
                }
            };
            stats.files_seen += listing.files_seen as usize;
            stats.sidecars += listing.sidecars as usize;
            stats.unreadable_dirs += listing.unreadable_dirs as usize;
            if was_cancelled || token.is_cancelled() {
                stats.list_seconds += t_list.elapsed().as_secs_f64();
                break;
            }
            if write_error.is_some() {
                continue;
            }
            let still_same_volume = mirume_fsio::probe(&root_path)
                .is_ok_and(|re_probed| re_probed.id == effective_volume_id);
            if listing.unreadable_dirs == 0 && still_same_volume && !token.is_cancelled() {
                let gone: Vec<i64> = known
                    .iter()
                    .filter(|(rel, k)| {
                        !k.missing && !seen.contains(*rel) && !is_inside_export_prefix(rel, &export_rel_prefixes)
                    })
                    .map(|(_, k)| k.key)
                    .collect();
                stats.missing += gone.len();
                let _ = self.library.mark_missing(&gone);
            }
            stats.list_seconds += t_list.elapsed().as_secs_f64();
            if token.is_cancelled() {
                break;
            }

            let t_meta = Instant::now();
            let queue = self.scheduler.queue(&volume);
            let library = &self.library;
            let b = pass_b::run(
                Arc::clone(&self.fs),
                &queue,
                jobs,
                priority::SCAN,
                Some(token.clone()),
                BATCH,
                |done| {
                    let rows: Vec<_> = done.into_iter().filter_map(|d| Some((d.key, d.meta?))).collect();
                    let _ = library.write_metadata(&rows);
                },
            );
            stats.metadata_read += (b.files - b.unreadable) as usize;
            stats.unreadable_files += b.unreadable as usize;
            stats.bytes_read += b.bytes_read;
            stats.metadata_seconds += t_meta.elapsed().as_secs_f64();
            if token.is_cancelled() {
                break;
            }
            if !listing.xmp_rel_paths.is_empty() && !xmp_candidates.is_empty() {
                let xmp_entries = read_xmp_sidecars_for_candidates(
                    &*self.fs,
                    &root_path,
                    &listing.xmp_rel_paths,
                    &xmp_candidates,
                    Some(&token),
                );
                if token.is_cancelled() {
                    break;
                }
                if !xmp_entries.is_empty() {
                    let _ = self.library.import_xmp_sidecar_metadata(&xmp_entries);
                }
            }
            if token.is_cancelled() {
                break;
            }
            let _ = self.library.mark_scanned(root.key, mirume_db::now());
        }
        stats.items = self.library.counts().map(|c| c.present as usize).unwrap_or(0);
        stats.seconds = t0.elapsed().as_secs_f64();
        self.bump_revision();
        Ok(stats)
    }

    /// Lock-free thumbnail generation across all present library items.
    pub fn generate_thumbnails_with_progress(
        &self,
        mut on_batch: impl FnMut(u64, u64),
    ) -> Result<ThumbStats, CommandError> {
        let token = self.cancel_handle.current();
        if token.is_cancelled() {
            return Ok(ThumbStats::default());
        }
        let roots = self.library.roots().map_err(db_error)?;
        let rows = self.library.grid_rows().map_err(db_error)?;
        let mut by_root: HashMap<i64, Vec<ThumbJob>> = HashMap::new();
        let root_paths: HashMap<i64, PathBuf> = roots.iter().map(|r| (r.key, PathBuf::from(&r.path))).collect();
        for row in rows {
            let Some(root_path) = root_paths.get(&row.root_key) else { continue };
            by_root.entry(row.root_key).or_default().push(ThumbJob {
                key: row.key,
                path: root_path.join(&row.rel),
                kind: row.kind,
                size: row.size,
                modified: row.modified,
                orientation: row.orientation,
            });
        }
        let mut total = ThumbStats::default();
        for root in &roots {
            if token.is_cancelled() {
                break;
            }
            let Some(jobs) = by_root.remove(&root.key) else { continue };
            let root_path = PathBuf::from(&root.path);
            let Ok(volume) = mirume_fsio::probe(&root_path) else { continue };
            let queue = self.scheduler.queue(&volume);
            let st = mirume_media::generate_into_store_with_progress(
                Arc::clone(&self.fs),
                &queue,
                &self.thumbs,
                jobs,
                priority::SCAN,
                Some(token.clone()),
                ThumbOptions::default(),
                |done, pending| {
                    if !token.is_cancelled() {
                        on_batch(done, pending);
                    }
                },
            )
            .map_err(|e| CommandError::Failed(e.to_string()))?;
            total.requested += st.requested;
            total.generated += st.generated;
            total.skipped += st.skipped;
            total.failed += st.failed;
            total.bytes_read += st.bytes_read;
            total.reads += st.reads;
        }
        Ok(total)
    }

    /// Lock-free OS Trash execution via [`mirume_fsio::TrashGate`].
    /// Callers that maintain [`Session::trash_history`] should pass `outcome.moves`
    /// to [`Session::record_trash_moves`] under a brief lock.
    pub fn move_files_to_trash(
        &self,
        targets: &[(i64, i64, PathBuf)],
        backend: Option<&dyn mirume_fsio::TrashBackend>,
    ) -> Result<mirume_fsio::TrashOutcome, CommandError> {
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

        let mut candidates = Vec::with_capacity(targets.len());
        for (file_key, root_key, path) in targets {
            let Some((root_path, volume_id)) = roots.get(root_key) else { continue };
            candidates.push(mirume_fsio::TrashCandidate {
                file_key: *file_key,
                path: path.clone(),
                root_path: root_path.clone(),
                expected_volume_id: volume_id.clone(),
                is_local_placement: !immich_roots.contains(root_key),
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
        let trash_gate = mirume_fsio::TrashGate::new(protected_folders, card_vols);
        let outcome = match backend {
            Some(b) => trash_gate.move_to_trash_with(&candidates, b),
            None => trash_gate.move_to_trash(&candidates),
        };

        if !outcome.forgotten.is_empty() {
            let _ = self.library.set_binned_batch(&outcome.forgotten, false);
            self.library.mark_missing(&outcome.forgotten).map_err(db_error)?;
        }
        self.bump_revision();
        Ok(outcome)
    }

    /// Lock-free foreign Lightroom/ACR `.xmp` resolution.
    pub fn resolve_foreign_xmp_with_meta(
        &self,
        file_key: i64,
        media_path: &Path,
        is_raw: bool,
        orientation: Option<u16>,
        import_theirs: bool,
    ) -> Result<Option<EditRecipe>, CommandError> {
        use std::io::Read;
        let sidecar = mirume_media::xmp::sidecar_path_for(media_path);
        let imported = if import_theirs {
            let mut f = self
                .fs
                .open(&sidecar)
                .map_err(|e| CommandError::Failed(format!("open {}: {e}", sidecar.display())))?;
            let mut bytes = Vec::new();
            f.read_to_end(&mut bytes)
                .map_err(|e| CommandError::Failed(format!("read {}: {e}", sidecar.display())))?;
            let crs = mirume_develop::extract_crs_settings(&bytes)
                .map_err(|e| CommandError::Failed(format!("parse XMP crs: {e}")))?;
            let recipe = mirume_develop::recipe_from_crs(&crs, is_raw, orientation).normalized();
            let hash = recipe.content_hash();
            if recipe.is_identity() {
                self.library.delete_file_edit(file_key).map_err(db_error)?;
            } else {
                let json_bytes = recipe.canonical_json_bytes().map_err(|e| CommandError::Failed(e.to_string()))?;
                self.library.set_file_edit(file_key, &json_bytes, &hash).map_err(db_error)?;
            }
            self.bump_revision();
            Some(recipe)
        } else {
            None
        };

        if let Some(info) = detect_foreign_xmp_with(&*self.fs, &self.library, None, media_path)? {
            self.library
                .set_dismissed_foreign_xmp_hash(file_key, &info.crs_hash)
                .map_err(db_error)?;
        }
        Ok(imported)
    }
}

pub struct Session {
    fs: Arc<dyn SourceFs>,
    gate: Arc<WriteGate>,
    library: Arc<Library>,
    thumbs: Arc<ThumbnailStore>,
    team: TeamSync,
    scheduler: Arc<Scheduler>,
    cancel_handle: SessionCancelHandle,
    roots: Vec<PathBuf>,
    items: Vec<Item>,
    /// When `true` (default for CLI/tests), `Session::items` is eagerly loaded on startup
    /// and kept synchronized after scans/mutations. When `false` (used by `mirume-app`,
    /// which maintains its own async WAL `LibrarySnapshot`), `Session::items` stays empty
    /// to avoid synchronously loading 100k–300k unused rows before window creation or after
    /// every background scan.
    eager_items: bool,
    selected: Option<usize>,
    viewing: bool,
    last_scan: Option<ScanStats>,
    edit_histories: HashMap<i64, EditHistory>,
    project: Option<ProjectDocument>,
    recent_projects: Vec<PathBuf>,
    trash_history: TrashHistory,
    metadata_reader: MetadataReader,
    film_luts: Option<Arc<FilmLutRegistry>>,
    look_match_model: Arc<Mutex<Option<Arc<LookMatchModel>>>>,
    reference_looks: Option<Arc<ReferenceLookStore>>,
    vision: Arc<Mutex<Option<Arc<CachedVisionService>>>>,
    immich_secrets: Arc<dyn SecretStore>,
    /// Bumped atomically on every change, so a UI knows when to rebuild.
    revision: Arc<AtomicU64>,
    /// Shared with [`SessionHandles::scan_lock`] to serialize `scan_roots`.
    scan_lock: Arc<Mutex<()>>,
}

impl Session {
    /// A session over a library that lives in memory only.
    pub fn new(fs: Arc<dyn SourceFs>, gate: Arc<WriteGate>) -> Self {
        let library = Library::open_in_memory().unwrap_or_else(|e| panic!("an in-memory library cannot fail to open: {e}"));
        Self::with_library(fs, gate, library)
    }

    /// A session over an opened library with an in-memory thumbnail store.
    /// Its roots are protected at once, and the items it already holds are
    /// shown before any scan.
    pub fn with_library(fs: Arc<dyn SourceFs>, gate: Arc<WriteGate>, library: Library) -> Self {
        let thumbs = ThumbnailStore::open_in_memory()
            .unwrap_or_else(|e| panic!("an in-memory thumbnail store cannot fail to open: {e}"));
        Self::with_library_and_thumbs(fs, gate, library, thumbs)
    }

    /// A session over an opened library and thumbnail cache (`thumbs.sqlite`).
    pub fn with_library_and_thumbs(
        fs: Arc<dyn SourceFs>,
        gate: Arc<WriteGate>,
        library: Library,
        thumbs: ThumbnailStore,
    ) -> Self {
        Self::with_shared(fs, gate, Arc::new(library), Arc::new(thumbs))
    }

    /// A session sharing `Arc<Library>` and `Arc<ThumbnailStore>` so the UI
    /// thread can read via WAL readers without blocking on a running scan.
    pub fn with_shared(
        fs: Arc<dyn SourceFs>,
        gate: Arc<WriteGate>,
        library: Arc<Library>,
        thumbs: Arc<ThumbnailStore>,
    ) -> Self {
        Self::with_shared_inner(fs, gate, library, thumbs, true)
    }

    /// Like [`Self::with_shared`], but skips eagerly loading and repopulating
    /// [`Session::items`]. Intended for GUI shells (`mirume-app`) that read the
    /// grid asynchronously via WAL snapshots instead of holding a duplicate
    /// 100k–300k item vector inside `Session`.
    pub fn with_shared_no_items(
        fs: Arc<dyn SourceFs>,
        gate: Arc<WriteGate>,
        library: Arc<Library>,
        thumbs: Arc<ThumbnailStore>,
    ) -> Self {
        Self::with_shared_inner(fs, gate, library, thumbs, false)
    }

    fn with_shared_inner(
        fs: Arc<dyn SourceFs>,
        gate: Arc<WriteGate>,
        library: Arc<Library>,
        thumbs: Arc<ThumbnailStore>,
        eager_items: bool,
    ) -> Self {
        let team = TeamSync::new(
            Arc::clone(&library),
            Arc::clone(&gate),
            std::env::consts::OS,
            concat!("Mirume ", env!("CARGO_PKG_VERSION")),
        )
        .with_fs(Arc::clone(&fs));
        let reference_looks = library.path().and_then(|p| p.parent()).map(|dir| {
            Arc::new(ReferenceLookStore::with_gate(dir.join("reference_looks"), Arc::clone(&gate)))
        });
        let mut s = Self {
            fs,
            gate,
            library,
            thumbs,
            team,
            scheduler: Arc::new(Scheduler::new()),
            cancel_handle: SessionCancelHandle::new(),
            roots: Vec::new(),
            items: Vec::new(),
            eager_items,
            selected: None,
            viewing: false,
            last_scan: None,
            edit_histories: HashMap::new(),
            project: None,
            recent_projects: Vec::new(),
            trash_history: TrashHistory::default(),
            metadata_reader: MetadataReader::new(),
            film_luts: FilmLutRegistry::load_bundled().ok().map(Arc::new),
            look_match_model: Arc::new(Mutex::new(None)),
            reference_looks,
            vision: Arc::new(Mutex::new(None)),
            immich_secrets: Arc::new(KeyringSecretStore::new()),
            revision: Arc::new(AtomicU64::new(0)),
            scan_lock: Arc::new(Mutex::new(())),
        };
        for r in s.library.roots().unwrap_or_default() {
            let path = PathBuf::from(&r.path);
            if s.gate.protect(&path).is_ok() {
                s.roots.push(path);
            }
        }
        if s.eager_items {
            s.reload_items();
        }
        s
    }

    pub fn library(&self) -> &Library {
        &self.library
    }
    pub fn library_arc(&self) -> Arc<Library> {
        Arc::clone(&self.library)
    }
    pub fn thumbnails(&self) -> &ThumbnailStore {
        &self.thumbs
    }
    pub fn thumbnails_arc(&self) -> Arc<ThumbnailStore> {
        Arc::clone(&self.thumbs)
    }
    pub fn scheduler_arc(&self) -> Arc<Scheduler> {
        Arc::clone(&self.scheduler)
    }
    pub fn team(&self) -> &TeamSync {
        &self.team
    }
    pub fn team_mut(&mut self) -> &mut TeamSync {
        &mut self.team
    }
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn eager_items(&self) -> bool {
        self.eager_items
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn viewing(&self) -> bool {
        self.viewing
    }
    pub fn last_scan(&self) -> Option<&ScanStats> {
        self.last_scan.as_ref()
    }
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
    pub fn revision_arc(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.revision)
    }
    pub fn bump_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::AcqRel) + 1
    }
    pub fn handles(&self) -> SessionHandles {
        SessionHandles {
            fs: Arc::clone(&self.fs),
            gate: Arc::clone(&self.gate),
            library: Arc::clone(&self.library),
            thumbs: Arc::clone(&self.thumbs),
            scheduler: Arc::clone(&self.scheduler),
            cancel_handle: self.cancel_handle.clone(),
            revision: Arc::clone(&self.revision),
            immich_secrets: Arc::clone(&self.immich_secrets),
            reference_looks: self.reference_looks.as_ref().map(Arc::clone),
            film_luts: self.film_luts.as_ref().map(Arc::clone),
            vision: Arc::clone(&self.vision),
            look_match_model: Arc::clone(&self.look_match_model),
            scan_lock: Arc::clone(&self.scan_lock),
        }
    }
    /// Commits a completed lock-free scan's stats and root list into `Session`
    /// without running any I/O while holding `Session`'s mutex.
    pub fn record_scan_result(&mut self, stats: ScanStats) {
        self.sync_roots_from_library();
        self.reload_items();
        self.last_scan = Some(stats);
    }
    /// Refreshes `Session::roots` from `library` and reloads items if eager.
    pub fn sync_roots_and_reload(&mut self) {
        self.sync_roots_from_library();
        self.reload_items();
    }
    /// Records OS Trash moves from a lock-free [`SessionHandles::move_files_to_trash`]
    /// run so *Put Back* undo remains functional.
    pub fn record_trash_moves(&mut self, moves: Vec<mirume_fsio::TrashedMove>) {
        if !moves.is_empty() {
            self.trash_history.record(moves);
        }
        self.reload_items();
    }
    /// Pops the most recent trash batch so *Put Back* can run off `Session`'s mutex.
    pub fn pop_last_trash_moves(&mut self) -> Option<Vec<mirume_fsio::TrashedMove>> {
        self.trash_history.pop_last()
    }
    pub fn cancel_handle(&self) -> SessionCancelHandle {
        self.cancel_handle.clone()
    }
    pub fn cancel_active_work(&self) {
        self.cancel_handle.cancel();
    }

    fn select(&mut self, index: Option<usize>) {
        let index = index.filter(|&i| i < self.items.len());
        if index != self.selected {
            self.selected = index;
            self.bump_revision();
        }
    }

    fn sync_roots_from_library(&mut self) {
        if let Ok(db_roots) = self.library.roots() {
            self.roots = db_roots.into_iter().map(|r| PathBuf::from(r.path)).collect();
        }
    }

    fn add_folder(&mut self, folder: &Path) -> Result<bool, CommandError> {
        self.sync_roots_from_library();
        let canon = folder.canonicalize().map_err(|e| CommandError::Failed(format!("{}: {e}", folder.display())))?;
        if !canon.is_dir() {
            return Err(CommandError::BadArguments(format!("{} is not a folder", folder.display())));
        }
        // Preserve symlinked NAS share spellings (v0.1.4 `LibrarySpelling` / Immich mapping
        // compatibility) by keeping the user's absolute lexical path rather than collapsing
        // symlinks, while comparing canonical paths for duplicate/library safety guards.
        let preserved = normalize_lexical_absolute(folder).unwrap_or_else(|_| canon.clone());
        let partial = self.library.partial_roots().map_err(db_error)?;
        if let Some((root, rel)) = self.containing_root(&preserved, &canon)? {
            if !partial.contains_key(&root.key) {
                return Ok(false);
            }
            // A partial root: the folder itself makes it whole; a folder inside
            // it joins its list and is walked whole (PLAN.md, "Adding single
            // files in place").
            if rel.is_empty() {
                self.library.clear_root_selection(root.key).map_err(db_error)?;
            } else {
                self.library.add_root_selection(root.key, &[rel]).map_err(db_error)?;
            }
            self.bump_revision();
            return Ok(true);
        }
        let path_text = self.checked_root_path(&preserved, &canon)?;
        // Protect before anything else touches it: nothing below may be written.
        self.gate.protect(&preserved).map_err(|e| CommandError::Failed(e.to_string()))?;
        let volume = mirume_fsio::probe(&preserved).map_err(|e| CommandError::Failed(e.to_string()))?;
        self.library.add_root(&path_text, &volume).map_err(db_error)?;
        self.record_root_in_project(&path_text, &preserved);
        // Roots inside the new one stay roots of their own (their files keep
        // their rows); the new root's listing skips them. A partial one among
        // them is made whole: its siblings are now meant to be in the library.
        for r in self.library.roots().map_err(db_error)? {
            let rp = PathBuf::from(&r.path);
            if partial.contains_key(&r.key) && rp != preserved && rp.starts_with(&preserved) {
                self.library.clear_root_selection(r.key).map_err(db_error)?;
            }
        }
        self.roots.push(preserved);
        self.bump_revision();
        Ok(true)
    }

    /// Adds single files in place (PLAN.md, "Adding single files in place"):
    /// nothing is copied. A file inside a whole-folder root is already in the
    /// library; one inside a partial root joins its list; any other makes its
    /// own folder a partial root that reads only the files dropped from it.
    ///
    /// Returns the keys of the roots to scan, in the order of the files.
    pub fn add_files(&mut self, files: &[PathBuf]) -> Result<Vec<i64>, CommandError> {
        self.sync_roots_from_library();
        let partial = self.library.partial_roots().map_err(db_error)?;
        let mut touched: Vec<i64> = Vec::new();
        // New partial roots: folder (as the user spelled it) -> names dropped from it.
        let mut new_roots: Vec<(PathBuf, PathBuf, Vec<String>)> = Vec::new();
        for file in files {
            let canon = file.canonicalize().map_err(|e| CommandError::Failed(format!("{}: {e}", file.display())))?;
            if !canon.is_file() {
                return Err(CommandError::BadArguments(format!("{} is not a file", file.display())));
            }
            let preserved = normalize_lexical_absolute(file).unwrap_or_else(|_| canon.clone());
            if let Some((root, rel)) = self.containing_root(&preserved, &canon)? {
                if partial.contains_key(&root.key) {
                    self.library.add_root_selection(root.key, &[rel]).map_err(db_error)?;
                }
                touched.push(root.key);
                continue;
            }
            let (Some(parent), Some(name)) = (preserved.parent(), preserved.file_name().and_then(|n| n.to_str())) else {
                return Err(CommandError::BadArguments(format!("{} has no folder", file.display())));
            };
            let parent_canon = canon.parent().map_or_else(|| parent.to_path_buf(), Path::to_path_buf);
            match new_roots.iter_mut().find(|(p, _, _)| p == parent) {
                Some((_, _, names)) => names.push(name.to_owned()),
                None => new_roots.push((parent.to_path_buf(), parent_canon, vec![name.to_owned()])),
            }
        }
        for (folder, folder_canon, names) in new_roots {
            let path_text = self.checked_root_path(&folder, &folder_canon)?;
            self.gate.protect(&folder).map_err(|e| CommandError::Failed(e.to_string()))?;
            let volume = mirume_fsio::probe(&folder).map_err(|e| CommandError::Failed(e.to_string()))?;
            let root = self.library.add_partial_root(&path_text, &volume, &names).map_err(db_error)?;
            self.record_root_in_project(&path_text, &folder);
            self.roots.push(folder);
            touched.push(root.key);
        }
        let mut seen = HashSet::new();
        touched.retain(|k| seen.insert(*k));
        self.bump_revision();
        Ok(touched)
    }

    /// Makes a partial root whole ("Include Whole Folder"); its next scan reads
    /// the entire folder. False when it already was.
    pub fn include_whole_folder(&mut self, root_key: i64) -> Result<bool, CommandError> {
        self.handles().include_whole_folder(root_key)
    }

    /// The root that holds `path` (spelled as the user gave it, or canonical),
    /// and `path` relative to it with `/` separators (empty for the root itself).
    ///
    /// Roots can nest (a folder added inside another stays a root of its own,
    /// and its parent's listing skips it), so the deepest one wins: that is the
    /// root whose listing actually holds the file.
    fn containing_root(&self, preserved: &Path, canon: &Path) -> Result<Option<(mirume_db::Root, String)>, CommandError> {
        let mut roots = self.library.roots().map_err(db_error)?;
        roots.sort_by_key(|r| std::cmp::Reverse(Path::new(&r.path).components().count()));
        for root in roots {
            let rp = PathBuf::from(&root.path);
            let rel = preserved.strip_prefix(&rp).ok().map(Path::to_path_buf).or_else(|| {
                let r_canon = rp.canonicalize().ok()?;
                canon.strip_prefix(&r_canon).ok().map(Path::to_path_buf)
            });
            if let Some(rel) = rel {
                let rel = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                return Ok(Some((root, rel)));
            }
        }
        Ok(None)
    }

    /// Refuses a folder that holds the library or lies inside its folder, or
    /// whose path is not Unicode; returns the path as the library stores it.
    fn checked_root_path(&self, preserved: &Path, canon: &Path) -> Result<String, CommandError> {
        if let Some(lib) = self.library.path() {
            let lib_dir = lib.parent().unwrap_or(lib);
            let lib_canon = lib.canonicalize().unwrap_or_else(|_| lib.to_path_buf());
            let lib_dir_canon = lib_dir.canonicalize().unwrap_or_else(|_| lib_dir.to_path_buf());
            if lib_canon.starts_with(canon) || canon.starts_with(&lib_dir_canon) {
                return Err(CommandError::BadArguments(format!(
                    "{} holds the library, or lies inside its folder; pick another folder",
                    preserved.display()
                )));
            }
        }
        Ok(preserved
            .to_str()
            .ok_or_else(|| CommandError::BadArguments(format!("{} is not a Unicode path", preserved.display())))?
            .to_owned())
    }

    /// Records one or more root folders in the currently open writable `.mirume`
    /// project (if any), using the same path normalization and `project_root`
    /// upsert logic as [`Self::add_folder`].
    pub fn record_roots_in_project(&mut self, roots: &[PathBuf]) {
        if self.project.as_ref().is_none_or(ProjectDocument::is_read_only) {
            return;
        }
        let mut recorded_any = false;
        for folder in roots {
            let canon = folder.canonicalize().unwrap_or_else(|_| folder.clone());
            let preserved = normalize_lexical_absolute(folder).unwrap_or(canon);
            if let Some(path_text) = preserved.to_str() {
                self.record_root_in_project(path_text, &preserved);
                recorded_any = true;
            }
        }
        if recorded_any {
            self.bump_revision();
        }
    }

    fn record_root_in_project(&self, path_text: &str, folder: &Path) {
        if let Some(doc) = self.project.as_ref()
            && !doc.is_read_only()
        {
            let dn = folder.file_name().and_then(|n| n.to_str());
            let _ = doc.upsert_root_by_path(path_text, dn);
        }
    }

    fn remove_folder(&mut self, folder: &Path) -> Result<bool, CommandError> {
        let canon = folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf());
        let raw_text = folder.to_string_lossy();
        let canon_text = canon.to_string_lossy();
        let mut removed_any = false;
        for r in self.library.roots().map_err(db_error)? {
            let rp = PathBuf::from(&r.path);
            let r_canon = rp.canonicalize().unwrap_or_else(|_| rp.clone());
            if (r.path == raw_text || r.path == canon_text || r_canon == canon)
                && self.library.remove_root(r.key).map_err(db_error)?
            {
                removed_any = true;
            }
        }
        let prev_len = self.roots.len();
        self.roots.retain(|r| {
            let rc = r.canonicalize().unwrap_or_else(|_| r.clone());
            *r != folder && *r != canon && rc != canon
        });
        if !removed_any && self.roots.len() == prev_len {
            return Ok(false);
        }
        self.reload_items();
        Ok(true)
    }

    /// Rebuilds the item list from the library, keeping the selection on the
    /// same file where it is still shown.
    ///
    /// When `self.eager_items` is `false` (GUI shell mode), skips the full
    /// `library.grid_rows()` load and only bumps `self.revision`.
    fn reload_items(&mut self) {
        if !self.eager_items {
            self.bump_revision();
            return;
        }
        let previous = self.selected.and_then(|i| self.items.get(i)).map(|i| i.key);
        let roots: std::collections::HashMap<i64, PathBuf> =
            self.library.roots().unwrap_or_default().into_iter().map(|r| (r.key, PathBuf::from(r.path))).collect();
        self.items = self
            .library
            .grid_rows()
            .unwrap_or_default()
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
            .collect();
        self.selected = previous.and_then(|k| self.items.iter().position(|i| i.key == k));
        if self.selected.is_none() {
            self.viewing = false;
        }
        self.bump_revision();
    }

    /// Scans every root: Pass A into the library, missing files marked,
    /// then Pass B for new and changed files, plus read-only `.xmp` sidecar ingestion.
    pub fn scan(&mut self) -> ScanStats {
        self.scan_roots_internal(None).unwrap_or_default()
    }

    /// Rescans a single library root (`"Rescan Folder"`), enforcing the same
    /// volume-ID unmount safety, `export_folder` exclusion, and read-only `.xmp`
    /// sidecar ingestion as [`Self::scan`].
    pub fn scan_root(&mut self, root_key: i64) -> Result<ScanStats, CommandError> {
        self.scan_roots_internal(Some(&[root_key]))
    }

    /// Scans a specific subset of library roots (e.g. the mounted roots of an opened project).
    pub fn scan_roots(&mut self, root_keys: &[i64]) -> Result<ScanStats, CommandError> {
        if root_keys.is_empty() {
            return Ok(ScanStats::default());
        }
        self.scan_roots_internal(Some(root_keys))
    }

    fn scan_roots_internal(&mut self, only_root_keys: Option<&[i64]>) -> Result<ScanStats, CommandError> {
        let mut stats = self.handles().scan_roots(only_root_keys)?;
        self.sync_roots_from_library();
        self.reload_items();
        stats.items = self.present_item_count();
        self.last_scan = Some(stats.clone());
        Ok(stats)
    }

    fn present_item_count(&self) -> usize {
        if self.eager_items {
            self.items.len()
        } else {
            self.library.counts().map(|c| c.present as usize).unwrap_or(0)
        }
    }

    /// Moves explicit `(file_key, root_key, path)` targets to the OS Trash strictly
    /// via [`mirume_fsio::TrashGate`] without consulting `self.items` (so lazy-items
    /// GUI sessions work identically without loading the full item list).
    pub fn move_files_to_trash(
        &mut self,
        targets: &[(i64, i64, PathBuf)],
        backend: Option<&dyn mirume_fsio::TrashBackend>,
    ) -> Result<mirume_fsio::TrashOutcome, CommandError> {
        let outcome = self.handles().move_files_to_trash(targets, backend)?;
        self.record_trash_moves(outcome.moves.clone());
        Ok(outcome)
    }

    /// Resolves a foreign Lightroom/ACR `.xmp` sidecar using caller-supplied
    /// `(is_raw, orientation)` metadata without consulting `self.items`.
    pub fn resolve_foreign_xmp_with_meta(
        &mut self,
        file_key: i64,
        media_path: &Path,
        is_raw: bool,
        orientation: Option<u16>,
        import_theirs: bool,
    ) -> Result<Option<EditRecipe>, CommandError> {
        let imported = self
            .handles()
            .resolve_foreign_xmp_with_meta(file_key, media_path, is_raw, orientation, import_theirs)?;
        if let Some(ref recipe) = imported {
            self.history_for_mut(file_key).push(recipe.clone());
            if let Some(slot) = self.items.iter_mut().find(|it| it.key == file_key) {
                slot.has_edit = !recipe.is_identity();
            }
        }
        Ok(imported)
    }

    /// Generates thumbnails for every present library item whose thumbnail is
    /// missing or stale, scheduled per volume and stored in `thumbs.sqlite`.
    pub fn generate_thumbnails(&mut self) -> Result<ThumbStats, CommandError> {
        self.generate_thumbnails_with_progress(|_, _| {})
    }

    /// Like [`Self::generate_thumbnails`], calling `on_batch(done, total)`
    /// right after each batch commits to `thumbs.sqlite`.
    pub fn generate_thumbnails_with_progress(
        &mut self,
        on_batch: impl FnMut(u64, u64),
    ) -> Result<ThumbStats, CommandError> {
        self.handles().generate_thumbnails_with_progress(on_batch)
    }

    /// Sets the star rating (`0` clears, `1..=5` sets stars) on `index`,
    /// writing ONLY to the adjacent `.xmp` sidecar through [`WriteGate`]
    /// (invariant 3: never touches the original media file) and persisting the
    /// rating in `library.sqlite`.
    pub fn rate_item(&mut self, index: usize, rating: u8) -> Result<PathBuf, CommandError> {
        if rating > 5 {
            return Err(CommandError::BadArguments(format!("rating {rating} must be 0..=5")));
        }
        let item = self
            .items
            .get(index)
            .ok_or_else(|| CommandError::BadArguments(format!("index {index} out of range")))?
            .clone();
        let sidecar = mirume_media::xmp::sidecar_path_for(&item.path);
        let existing = match self.fs.open(&sidecar) {
            Ok(mut f) => {
                use std::io::Read;
                let mut buf = String::new();
                f.read_to_string(&mut buf)
                    .map_err(|e| CommandError::Failed(format!("read {}: {e}", sidecar.display())))?;
                Some(buf)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(CommandError::Failed(format!("open {}: {e}", sidecar.display()))),
        };
        let xmp_rating = (rating > 0).then_some(rating as i8);
        if let Some(updated) = mirume_media::xmp::merge_rating(existing.as_deref(), xmp_rating, None)
            .map_err(|e| CommandError::Failed(e.to_string()))?
        {
            self.gate
                .write_xmp_sidecar(&item.path, &sidecar, updated.as_bytes())
                .map_err(|e| CommandError::Failed(e.to_string()))?;
        }
        let db_rating = (rating > 0).then_some(rating);
        self.library.set_rating(item.key, db_rating).map_err(db_error)?;
        if let Some(slot) = self.items.get_mut(index) {
            slot.rating = db_rating;
        }
        self.bump_revision();
        Ok(sidecar)
    }

    // ---- Develop (non-destructive edits, history, gated tiled export) ----

    fn selected_item_cloned(&self) -> Result<Item, CommandError> {
        let idx = self.selected.ok_or_else(|| CommandError::Failed("no item selected".into()))?;
        self.items
            .get(idx)
            .cloned()
            .ok_or_else(|| CommandError::Failed("selected index out of range".into()))
    }

    fn history_for_mut(&mut self, file_key: i64) -> &mut EditHistory {
        self.edit_histories.entry(file_key).or_insert_with(|| {
            let initial = self
                .library
                .file_edit(file_key)
                .ok()
                .flatten()
                .and_then(|rec| EditRecipe::from_json_bytes(&rec.recipe).ok())
                .unwrap_or_default();
            EditHistory::new(initial)
        })
    }

    pub fn current_recipe(&mut self, file_key: i64) -> EditRecipe {
        self.history_for_mut(file_key).current().clone()
    }

    fn persist_recipe(&mut self, file_key: i64, recipe: &EditRecipe) -> Result<String, CommandError> {
        let norm = recipe.normalized();
        let hash = norm.content_hash();
        let has_edit = !norm.is_identity();
        if !has_edit {
            self.library.delete_file_edit(file_key).map_err(db_error)?;
        } else {
            let bytes = norm.canonical_json_bytes().map_err(|e| CommandError::Failed(e.to_string()))?;
            self.library.set_file_edit(file_key, &bytes, &hash).map_err(db_error)?;
        }
        if let Some(slot) = self.items.iter_mut().find(|it| it.key == file_key) {
            slot.has_edit = has_edit;
        }
        self.bump_revision();
        Ok(hash)
    }

    pub fn set_recipe(&mut self, file_key: i64, recipe: EditRecipe) -> Result<String, CommandError> {
        self.history_for_mut(file_key).push(recipe.clone());
        self.persist_recipe(file_key, &recipe)
    }

    fn develop_set_param(&mut self, param: &str, value: &str) -> Result<serde_json::Value, CommandError> {
        let item = self.selected_item_cloned()?;
        let mut recipe = self.current_recipe(item.key);
        let parse_f64 = |v: &str| -> Result<f64, CommandError> {
            v.parse::<f64>().map_err(|_| CommandError::BadArguments(format!("{v} is not a number")))
        };
        match param {
            "exposure" => {
                let e = recipe.exposure.get_or_insert_with(Exposure::default);
                e.exposure = parse_f64(value)?.clamp(-4.0, 4.0);
            }
            "contrast" => {
                let e = recipe.exposure.get_or_insert_with(Exposure::default);
                e.contrast = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "brightness" => {
                let e = recipe.exposure.get_or_insert_with(Exposure::default);
                e.brightness = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "saturation" => {
                let e = recipe.exposure.get_or_insert_with(Exposure::default);
                e.saturation = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "highlights" => {
                let h = recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default);
                h.highlights = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "shadows" => {
                let h = recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default);
                h.shadows = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "whites" => {
                let h = recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default);
                h.whites = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "blacks" => {
                let h = recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default);
                h.blacks = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "clarity" => {
                let c = recipe.clarity.get_or_insert_with(Clarity::default);
                c.amount = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "structure" => {
                let c = recipe.clarity.get_or_insert_with(Clarity::default);
                c.structure = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "compress" => {
                let c = recipe.clarity.get_or_insert_with(Clarity::default);
                c.compress = parse_f64(value)?.clamp(0.0, 100.0);
            }
            "radius" => {
                let c = recipe.clarity.get_or_insert_with(Clarity::default);
                c.radius = parse_f64(value)?.clamp(8.0, 1024.0);
            }
            "eps" => {
                let c = recipe.clarity.get_or_insert_with(Clarity::default);
                c.eps = parse_f64(value)?.clamp(1e-4, 4.0);
            }
            "clarity-mode" => {
                let c = recipe.clarity.get_or_insert_with(Clarity::default);
                c.mode = match value {
                    "llap" | "local-laplacian" => ClarityMode::LocalLaplacian,
                    "guided" => ClarityMode::Guided,
                    "blur" => ClarityMode::Blur,
                    _ => return Err(CommandError::BadArguments(format!("unknown clarity-mode {value}"))),
                };
            }
            "temperature" => {
                let w = recipe.white_balance.get_or_insert_with(WhiteBalance::default);
                w.temperature = Some(parse_f64(value)?.clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX));
            }
            "tint" => {
                let w = recipe.white_balance.get_or_insert_with(WhiteBalance::default);
                w.tint = Some(parse_f64(value)?.clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX));
            }
            "dehaze" => {
                let d = recipe.dehaze.get_or_insert_with(Dehaze::default);
                d.amount = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "vignette" => {
                let v = recipe.vignette.get_or_insert_with(Vignette::default);
                v.amount = parse_f64(value)?.clamp(-100.0, 100.0);
            }
            "grain" => {
                let g = recipe.grain.get_or_insert_with(Grain::default);
                g.amount = parse_f64(value)?.clamp(0.0, 100.0);
            }
            "bw" => {
                let b = recipe.black_and_white.get_or_insert_with(BlackAndWhite::default);
                b.enabled = matches!(value, "1" | "true" | "on" | "yes");
            }
            _ => return Err(CommandError::BadArguments(format!("unknown develop parameter {param}"))),
        }
        let hash = self.set_recipe(item.key, recipe.clone())?;
        let norm = recipe.normalized();
        let (can_undo, can_redo) = {
            let h = self.history_for_mut(item.key);
            (h.can_undo(), h.can_redo())
        };
        Ok(json!({
            "file_key": item.key,
            "hash": hash,
            "is_identity": norm.is_identity(),
            "can_undo": can_undo,
            "can_redo": can_redo,
            "recipe": norm,
        }))
    }

    fn develop_export_selected(&mut self, dest: &Path, format: ExportFormat) -> Result<serde_json::Value, CommandError> {
        let item = self.selected_item_cloned()?;
        let recipe = self.current_recipe(item.key);
        let mut scratch = DecoderScratch::new();
        let (decoded, _) = scratch
            .load_preview(&*self.fs, &item.path, item.kind, PreviewPurpose::Viewer, 16384, item.orientation)
            .map_err(|e| CommandError::Failed(format!("decode {}: {e}", item.path.display())))?;
        let tiles = TileImage::from_rgba8_srgb(decoded.width, decoded.height, &decoded.rgba);
        let outcome = export_tiled_image(
            &tiles,
            &recipe,
            dest,
            &ExportOptions { format },
            &self.gate,
            None,
        )
        .map_err(|e| CommandError::Failed(e.to_string()))?;
        Ok(json!({
            "output": outcome.output_path,
            "width": outcome.width,
            "height": outcome.height,
            "bytes": outcome.bytes_written,
            "tiles": outcome.tiles,
            "used_gpu": outcome.used_gpu,
        }))
    }

    fn step(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let last = self.items.len() as isize - 1;
        let next = match self.selected {
            None if delta >= 0 => 0,
            None => last,
            Some(i) => (i as isize + delta).clamp(0, last),
        };
        self.select(Some(next as usize));
    }

    fn selection_json(&self) -> serde_json::Value {
        match self.selected {
            Some(i) => json!({ "index": i, "path": self.items[i].path, "viewing": self.viewing }),
            None => json!({ "index": null, "viewing": self.viewing }),
        }
    }
}

fn is_inside_export_prefix(rel: &str, prefixes: &[String]) -> bool {
    if prefixes.is_empty() {
        return false;
    }
    let norm = rel.replace('\\', "/");
    let norm_lower = norm.to_lowercase();
    prefixes.iter().any(|p| {
        let pl = p.to_lowercase();
        norm_lower == pl || norm_lower.starts_with(&format!("{pl}/"))
    })
}

fn normalize_lexical_absolute(path: &Path) -> std::io::Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

fn read_xmp_sidecars_for_candidates(
    fs: &dyn SourceFs,
    root_path: &Path,
    observed_xmp_rels: &[String],
    candidates: &[(i64, PathBuf)],
    token: Option<&CancelToken>,
) -> Vec<XmpIngestEntry> {
    // Build a lookup from lowercase observed `.xmp` relative path -> actual relative path
    // so we ONLY open sidecars that Pass A actually saw on disk (zero wasted NAS round trips)
    // and prefer Adobe `<stem>.xmp` over `<file>.xmp` (matching `sidecar_path_for` & Swift).
    let mut observed: HashMap<String, &str> = HashMap::with_capacity(observed_xmp_rels.len());
    for rel in observed_xmp_rels {
        observed.insert(rel.to_lowercase(), rel.as_str());
    }
    let mut out = Vec::new();
    for (file_key, media_path) in candidates {
        if token.is_some_and(CancelToken::is_cancelled) {
            break;
        }
        let Ok(rel_path) = media_path.strip_prefix(root_path) else { continue };
        let Some(rel_str) = rel_path.to_str() else { continue };
        let rel_norm = rel_str.replace('\\', "/");

        let stem_xmp_lower = rel_path
            .with_extension("xmp")
            .to_str()
            .map(|s| s.replace('\\', "/").to_lowercase());
        let full_xmp_lower = format!("{}.xmp", rel_norm.to_lowercase());

        let matched_rel = stem_xmp_lower
            .as_deref()
            .filter(|s| *s != rel_norm.to_lowercase())
            .and_then(|s| observed.get(s).copied())
            .or_else(|| observed.get(&full_xmp_lower).copied());

        let Some(actual_xmp_rel) = matched_rel else { continue };
        let xmp_full = root_path.join(actual_xmp_rel);
        let Some(meta) = mirume_media::xmp::read_sidecar(fs, &xmp_full).ok().flatten() else {
            continue;
        };
        let (stars, is_rejected) = match meta.rating {
            Some(-1) => (None, true),
            Some(s @ 1..=5) => (Some(s as u8), false),
            _ => (None, false),
        };
        let label = meta.label.as_deref().and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(
                    mirume_core::smart_album::ColorLabel::from_xmp_label(trimmed)
                        .map_or_else(|| trimmed.to_owned(), |c| c.xmp_name().to_owned()),
                )
            }
        });
        let keywords: Vec<String> = meta
            .keywords
            .into_iter()
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .collect();
        if stars.is_some() || is_rejected || label.is_some() || !keywords.is_empty() {
            out.push(XmpIngestEntry {
                file_key: *file_key,
                stars,
                is_rejected,
                label,
                keywords,
            });
        }
    }
    out
}

fn db_error(e: DbError) -> CommandError {
    CommandError::Failed(e.to_string())
}

fn to_system_time(secs: f64) -> Option<SystemTime> {
    if !secs.is_finite() {
        return None;
    }
    if secs >= 0.0 {
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs_f64(secs))
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs_f64(-secs))
    }
}

fn one_path(args: &[String]) -> Result<PathBuf, CommandError> {
    match args {
        [p] => Ok(PathBuf::from(p)),
        _ => Err(CommandError::BadArguments("expected one folder".into())),
    }
}

fn no_args(args: &[String]) -> Result<(), CommandError> {
    if args.is_empty() { Ok(()) } else { Err(CommandError::BadArguments("takes no arguments".into())) }
}

fn parse_bool_toggle(args: &[String], current: bool) -> Result<bool, CommandError> {
    let [v] = args else {
        return Err(CommandError::BadArguments("expected <true|false|toggle>".into()));
    };
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        "toggle" => Ok(!current),
        _ => Err(CommandError::BadArguments(format!("{v} must be true, false, or toggle"))),
    }
}

fn parse_label(args: &[String]) -> Result<Option<&'static str>, CommandError> {
    let [v] = args else {
        return Err(CommandError::BadArguments("expected <none|red|orange|yellow|green|blue|purple|pink>".into()));
    };
    let trimmed = v.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    match mirume_core::smart_album::ColorLabel::from_xmp_label(trimmed) {
        Some(lbl) => Ok(Some(lbl.xmp_name())),
        None => Err(CommandError::BadArguments(format!("unknown label {v}"))),
    }
}

fn parse_album_key(args: &[String]) -> Result<i64, CommandError> {
    match args {
        [k] => k.parse::<i64>().map_err(|_| CommandError::BadArguments(format!("{k} is not an album key"))),
        _ => Err(CommandError::BadArguments("expected <album_key>".into())),
    }
}

fn one_non_empty<'a>(args: &'a [String], expected: &str) -> Result<&'a str, CommandError> {
    match args {
        [v] => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                Err(CommandError::BadArguments(format!("expected {expected}")))
            } else {
                Ok(trimmed)
            }
        }
        _ => Err(CommandError::BadArguments(format!("expected {expected}"))),
    }
}

fn stats_json(s: &ScanStats) -> serde_json::Value {
    json!({
        "files_seen": s.files_seen,
        "items": s.items,
        "sidecars": s.sidecars,
        "unreadable_dirs": s.unreadable_dirs,
        "unreadable_files": s.unreadable_files,
        "new": s.new,
        "changed": s.changed,
        "missing": s.missing,
        "metadata_read": s.metadata_read,
        "bytes_read": s.bytes_read,
        "list_seconds": s.list_seconds,
        "metadata_seconds": s.metadata_seconds,
        "seconds": s.seconds,
    })
}

fn team_status_json(st: &TeamStatus) -> serde_json::Value {
    let phase = match &st.phase {
        TeamPhase::NotJoined => "not-joined",
        TeamPhase::Offline => "offline",
        TeamPhase::Idle => "idle",
        TeamPhase::Failed(_) => "failed",
    };
    let error = match &st.phase {
        TeamPhase::Failed(e) => Some(e.as_str()),
        _ => None,
    };
    json!({
        "phase": phase,
        "error": error,
        "team": st.membership.as_ref().map(|m| json!({
            "id": m.team_id,
            "name": m.team_name,
            "folder": m.folder_path,
            "device": m.device.as_str(),
            "author": m.author,
        })),
        "roots": st.roots.len(),
        "members": st.members.len(),
        "claims": st.claims.len(),
        "outbox": st.outbox,
        "parked": st.parked.values().sum::<usize>(),
        "last_applied": st.last_applied,
        "unreadable_lines": st.unreadable_lines,
    })
}

/// The registry with every session command's handler.
pub fn registry() -> Registry<Session> {
    let mut r: Registry<Session> = Registry::new();
    r.on(catalog::LIBRARY_ADD_FOLDER, |s, a| {
        let added = s.add_folder(&one_path(a)?)?;
        Ok(Outcome::data(json!({ "added": added, "roots": s.roots.len() })))
    });
    r.on(catalog::LIBRARY_ADD_FILES, |s, a| {
        if a.is_empty() {
            return Err(CommandError::BadArguments("expected one or more files".into()));
        }
        let files: Vec<PathBuf> = a.iter().map(PathBuf::from).collect();
        let roots = s.add_files(&files)?;
        Ok(Outcome::data(json!({ "roots": roots })))
    });
    r.on(catalog::LIBRARY_REMOVE_FOLDER, |s, a| {
        let removed = s.remove_folder(&one_path(a)?)?;
        Ok(Outcome::data(json!({ "removed": removed, "roots": s.roots.len() })))
    });
    r.on(catalog::LIBRARY_SCAN, |s, a| {
        no_args(a)?;
        let stats = s.scan();
        Ok(Outcome::data(stats_json(&stats)))
    });
    r.on(catalog::LIBRARY_THUMBNAILS, |s, a| {
        no_args(a)?;
        let st = s.generate_thumbnails()?;
        let cached = s.thumbs.count().unwrap_or(0);
        Ok(Outcome::data(json!({
            "requested": st.requested,
            "generated": st.generated,
            "skipped": st.skipped,
            "failed": st.failed,
            "bytes_read": st.bytes_read,
            "reads": st.reads,
            "cached": cached,
        })))
    });
    r.on(catalog::LIBRARY_STATUS, |s, a| {
        no_args(a)?;
        Ok(Outcome::data(json!({
            "roots": s.roots,
            "items": s.items.len(),
            "library": s.library.counts().ok().map(|c| json!({
                "roots": c.roots, "present": c.present, "missing": c.missing, "with_metadata": c.with_metadata,
            })),
            "compat": s.library.compat_counts().ok().map(|c| json!({
                "ratings": c.ratings, "albums": c.albums, "album_members": c.album_members,
                "file_edits": c.file_edits, "virtual_copies": c.virtual_copies,
                "edit_snapshots": c.edit_snapshots, "edit_styles": c.edit_styles,
                "notes": c.notes, "user_tags": c.user_tags, "binned": c.binned,
            })),
            "selection": s.selection_json(),
            "last_scan": s.last_scan.as_ref().map(stats_json),
        })))
    });
    r.on(catalog::TEAM_STATUS, |s, a| {
        no_args(a)?;
        Ok(Outcome::data(team_status_json(s.team.status())))
    });
    r.on(catalog::TEAM_CREATE, |s, a| {
        let [parent, name, author] = a else {
            return Err(CommandError::BadArguments("expected <folder> <name> <author>".into()));
        };
        let st = s.team.create_team(Path::new(parent), name, author).map_err(CommandError::Failed)?;
        s.reload_items();
        Ok(Outcome::data(team_status_json(&st)))
    });
    r.on(catalog::TEAM_JOIN, |s, a| {
        let [folder, author] = a else {
            return Err(CommandError::BadArguments("expected <folder> <author>".into()));
        };
        let st = s.team.join_team(Path::new(folder), author).map_err(CommandError::Failed)?;
        s.reload_items();
        Ok(Outcome::data(team_status_json(&st)))
    });
    r.on(catalog::TEAM_ADD_ROOT, |s, a| {
        let [folder, name] = a else {
            return Err(CommandError::BadArguments("expected <folder> <name>".into()));
        };
        let root_id = s.team.add_root(Path::new(folder), name).map_err(CommandError::Failed)?;
        s.reload_items();
        Ok(Outcome::data(json!({ "root_id": root_id.as_str(), "status": team_status_json(s.team.status()) })))
    });
    r.on(catalog::TEAM_SYNC, |s, a| {
        no_args(a)?;
        let st = s.team.sync();
        s.reload_items();
        Ok(Outcome::data(team_status_json(&st)))
    });
    r.on(catalog::TEAM_LEAVE, |s, a| {
        no_args(a)?;
        s.team.leave_team().map_err(CommandError::Failed)?;
        Ok(Outcome::data(team_status_json(s.team.status())))
    });
    let select = |delta: Option<isize>, to_end: Option<bool>| {
        move |s: &mut Session, a: &[String]| {
            no_args(a)?;
            match (delta, to_end) {
                (Some(d), _) => s.step(d),
                (None, Some(false)) => s.select((!s.items.is_empty()).then_some(0)),
                (None, Some(true)) => s.select(s.items.len().checked_sub(1)),
                (None, None) => {}
            }
            Ok(Outcome::data(s.selection_json()))
        }
    };
    r.on(catalog::SELECT_NEXT, select(Some(1), None));
    r.on(catalog::SELECT_PREVIOUS, select(Some(-1), None));
    r.on(catalog::SELECT_FIRST, select(None, Some(false)));
    r.on(catalog::SELECT_LAST, select(None, Some(true)));
    r.on(catalog::SELECT_INDEX, |s, a| {
        let index: usize = match a {
            [i] => i.parse().map_err(|_| CommandError::BadArguments(format!("{i} is not an index")))?,
            _ => return Err(CommandError::BadArguments("expected one index".into())),
        };
        if index >= s.items.len() {
            return Err(CommandError::BadArguments(format!("index {index} is past the last item")));
        }
        s.select(Some(index));
        Ok(Outcome::data(s.selection_json()))
    });
    r.on(catalog::ITEM_RATE, |s, a| {
        let rating: u8 = match a {
            [v] => v.parse().map_err(|_| CommandError::BadArguments(format!("{v} is not a rating 0..=5")))?,
            _ => return Err(CommandError::BadArguments("expected rating 0..=5".into())),
        };
        let Some(idx) = s.selected else {
            return Err(CommandError::Failed("no item selected".into()));
        };
        let sidecar = s.rate_item(idx, rating)?;
        Ok(Outcome::data(json!({
            "index": idx,
            "rating": rating,
            "sidecar": sidecar,
        })))
    });
    r.on(catalog::ITEM_REJECT, |s, a| {
        let Some(idx) = s.selected else {
            return Err(CommandError::Failed("no item selected".into()));
        };
        let item = s.selected_item_cloned()?;
        let rejected = parse_bool_toggle(a, item.is_rejected)?;
        s.library.set_rejected(item.key, rejected).map_err(db_error)?;
        if let Some(slot) = s.items.get_mut(idx) {
            slot.is_rejected = rejected;
        }
        s.bump_revision();
        Ok(Outcome::data(json!({
            "index": idx,
            "file_key": item.key,
            "is_rejected": rejected,
        })))
    });
    r.on(catalog::ITEM_LABEL, |s, a| {
        let label = parse_label(a)?;
        let Some(idx) = s.selected else {
            return Err(CommandError::Failed("no item selected".into()));
        };
        let item = s.selected_item_cloned()?;
        s.library.set_label(item.key, label).map_err(db_error)?;
        if let Some(slot) = s.items.get_mut(idx) {
            slot.label = label.map(str::to_owned);
        }
        s.bump_revision();
        Ok(Outcome::data(json!({
            "index": idx,
            "file_key": item.key,
            "label": label,
        })))
    });
    r.on(catalog::ITEM_BIN, |s, a| {
        let Some(idx) = s.selected else {
            return Err(CommandError::Failed("no item selected".into()));
        };
        let item = s.selected_item_cloned()?;
        let binned = parse_bool_toggle(a, item.is_binned)?;
        s.library.set_binned(item.key, binned).map_err(db_error)?;
        if let Some(slot) = s.items.get_mut(idx) {
            slot.is_binned = binned;
        }
        s.bump_revision();
        Ok(Outcome::data(json!({
            "index": idx,
            "file_key": item.key,
            "is_binned": binned,
        })))
    });
    r.on(catalog::ITEM_NOTE, |s, a| {
        if a.is_empty() {
            return Err(CommandError::BadArguments("expected <text>".into()));
        }
        let Some(idx) = s.selected else {
            return Err(CommandError::Failed("no item selected".into()));
        };
        let item = s.selected_item_cloned()?;
        let joined = a.join(" ");
        let trimmed = joined.trim();
        let body = (!trimmed.is_empty()).then_some(trimmed);
        s.library.set_note(item.key, body).map_err(db_error)?;
        if let Some(slot) = s.items.get_mut(idx) {
            slot.has_note = body.is_some();
        }
        s.bump_revision();
        Ok(Outcome::data(json!({
            "index": idx,
            "file_key": item.key,
            "note": body,
            "has_note": body.is_some(),
        })))
    });
    r.on(catalog::ITEM_TAG_ADD, |s, a| {
        let tag = one_non_empty(a, "<tag>")?;
        let Some(idx) = s.selected else {
            return Err(CommandError::Failed("no item selected".into()));
        };
        let item = s.selected_item_cloned()?;
        s.library.set_user_tag(item.key, tag, true).map_err(db_error)?;
        s.bump_revision();
        let tags = s.library.user_tags(item.key).map_err(db_error)?;
        Ok(Outcome::data(json!({
            "index": idx,
            "file_key": item.key,
            "tag": tag,
            "tags": tags,
        })))
    });
    r.on(catalog::ITEM_TAG_REMOVE, |s, a| {
        let tag = one_non_empty(a, "<tag>")?;
        let Some(idx) = s.selected else {
            return Err(CommandError::Failed("no item selected".into()));
        };
        let item = s.selected_item_cloned()?;
        s.library.set_user_tag(item.key, tag, false).map_err(db_error)?;
        s.bump_revision();
        let tags = s.library.user_tags(item.key).map_err(db_error)?;
        Ok(Outcome::data(json!({
            "index": idx,
            "file_key": item.key,
            "tag": tag,
            "tags": tags,
        })))
    });
    r.on(catalog::ALBUM_CREATE, |s, a| {
        let name = one_non_empty(a, "<name>")?;
        let album = s.library.create_album(name, None).map_err(db_error)?;
        s.bump_revision();
        Ok(Outcome::data(json!({
            "key": album.key,
            "id": album.id,
            "name": album.name,
        })))
    });
    r.on(catalog::ALBUM_ADD_SELECTED, |s, a| {
        let album_key = parse_album_key(a)?;
        let item = s.selected_item_cloned()?;
        s.library.add_to_album(album_key, item.key).map_err(db_error)?;
        s.bump_revision();
        Ok(Outcome::data(json!({
            "album_key": album_key,
            "file_key": item.key,
        })))
    });
    r.on(catalog::ALBUM_REMOVE_SELECTED, |s, a| {
        let album_key = parse_album_key(a)?;
        let item = s.selected_item_cloned()?;
        s.library.remove_from_album(album_key, item.key).map_err(db_error)?;
        s.bump_revision();
        Ok(Outcome::data(json!({
            "album_key": album_key,
            "file_key": item.key,
        })))
    });
    r.on(catalog::ALBUM_DELETE, |s, a| {
        let album_key = parse_album_key(a)?;
        s.library.delete_album(album_key).map_err(db_error)?;
        s.bump_revision();
        Ok(Outcome::data(json!({
            "album_key": album_key,
        })))
    });
    r.on(catalog::DEVELOP_STATUS, |s, a| {
        no_args(a)?;
        let item = s.selected_item_cloned()?;
        let recipe = s.current_recipe(item.key).normalized();
        let (can_undo, can_redo) = {
            let h = s.history_for_mut(item.key);
            (h.can_undo(), h.can_redo())
        };
        Ok(Outcome::data(json!({
            "file_key": item.key,
            "hash": recipe.content_hash(),
            "is_identity": recipe.is_identity(),
            "can_undo": can_undo,
            "can_redo": can_redo,
            "layers": recipe.layers.as_ref().map_or(0, Vec::len),
            "recipe": recipe,
        })))
    });
    r.on(catalog::DEVELOP_SET, |s, a| {
        let [param, value] = a else {
            return Err(CommandError::BadArguments("expected <param> <value>".into()));
        };
        Ok(Outcome::data(s.develop_set_param(param, value)?))
    });
    r.on(catalog::DEVELOP_RESET, |s, a| {
        no_args(a)?;
        let item = s.selected_item_cloned()?;
        let hash = s.set_recipe(item.key, EditRecipe::default())?;
        Ok(Outcome::data(json!({ "file_key": item.key, "hash": hash, "is_identity": true })))
    });
    r.on(catalog::DEVELOP_UNDO, |s, a| {
        no_args(a)?;
        let item = s.selected_item_cloned()?;
        let prev = s.history_for_mut(item.key).undo().cloned();
        let Some(recipe) = prev else {
            return Ok(Outcome::data(json!({ "changed": false })));
        };
        let hash = s.persist_recipe(item.key, &recipe)?;
        Ok(Outcome::data(json!({
            "changed": true,
            "file_key": item.key,
            "hash": hash,
            "is_identity": recipe.is_identity(),
            "recipe": recipe,
        })))
    });
    r.on(catalog::DEVELOP_REDO, |s, a| {
        no_args(a)?;
        let item = s.selected_item_cloned()?;
        let next = s.history_for_mut(item.key).redo().cloned();
        let Some(recipe) = next else {
            return Ok(Outcome::data(json!({ "changed": false })));
        };
        let hash = s.persist_recipe(item.key, &recipe)?;
        Ok(Outcome::data(json!({
            "changed": true,
            "file_key": item.key,
            "hash": hash,
            "is_identity": recipe.is_identity(),
            "recipe": recipe,
        })))
    });
    r.on(catalog::DEVELOP_MASK_ADD, |s, a| {
        let (kind, exposure) = match a {
            [k] => (k.as_str(), -0.5_f64),
            [k, exp] => {
                let v = exp.parse::<f64>().map_err(|_| CommandError::BadArguments(format!("{exp} is not a number")))?;
                (k.as_str(), v.clamp(-4.0, 4.0))
            }
            _ => return Err(CommandError::BadArguments("expected <linear|radial|luma> [exposure]".into())),
        };
        let mask = match kind {
            "linear" => Mask::LinearGradient { start: [0.5, 0.0], end: [0.5, 0.55], invert: false },
            "radial" => Mask::RadialGradient { center: [0.5, 0.5], radius: [0.35, 0.35], feather: 0.5, invert: false },
            "luma" => Mask::LuminanceRange { low: 0.5, high: 1.0, feather: 0.15, invert: false },
            _ => return Err(CommandError::BadArguments(format!("unknown mask kind {kind}"))),
        };
        let item = s.selected_item_cloned()?;
        let mut recipe = s.current_recipe(item.key);
        let layers = recipe.layers.get_or_insert_with(Vec::new);
        let idx = layers.len() + 1;
        layers.push(Layer {
            id: format!("mask-{idx}"),
            name: format!("{kind} {idx}"),
            enabled: true,
            opacity: 1.0,
            mask,
            adjustments: LayerAdjustments { exposure, ..Default::default() },
        });
        let count = layers.len();
        let hash = s.set_recipe(item.key, recipe)?;
        Ok(Outcome::data(json!({ "file_key": item.key, "layers": count, "hash": hash })))
    });
    r.on(catalog::DEVELOP_MASK_CLEAR, |s, a| {
        no_args(a)?;
        let item = s.selected_item_cloned()?;
        let mut recipe = s.current_recipe(item.key);
        recipe.layers = None;
        let hash = s.set_recipe(item.key, recipe)?;
        Ok(Outcome::data(json!({ "file_key": item.key, "layers": 0, "hash": hash })))
    });
    r.on(catalog::DEVELOP_EXPORT, |s, a| {
        let (path, fmt) = match a {
            [p] => (PathBuf::from(p), ExportFormat::Jpeg { quality: 92 }),
            [p, f] => {
                let fmt = match f.as_str() {
                    "jpeg" | "jpg" => ExportFormat::Jpeg { quality: 92 },
                    "png8" | "png" => ExportFormat::Png8,
                    "png16" => ExportFormat::Png16,
                    "tiff16" | "tiff" => ExportFormat::Tiff16,
                    _ => return Err(CommandError::BadArguments(format!("unknown export format {f}"))),
                };
                (PathBuf::from(p), fmt)
            }
            _ => return Err(CommandError::BadArguments("expected <output-file> [jpeg|png8|png16|tiff16]".into())),
        };
        Ok(Outcome::data(s.develop_export_selected(&path, fmt)?))
    });
    r.on(catalog::DEVELOP_SNAPSHOT_CREATE, |s, a| {
        let name = one_non_empty(a, "<name>")?;
        let item = s.selected_item_cloned()?;
        let recipe = s.current_recipe(item.key).normalized();
        let bytes = if recipe.is_identity() {
            None
        } else {
            Some(recipe.canonical_json_bytes().map_err(|e| CommandError::Failed(e.to_string()))?)
        };
        let snap = s.library.create_edit_snapshot(item.key, None, name, bytes.as_deref()).map_err(db_error)?;
        s.bump_revision();
        Ok(Outcome::data(json!({
            "id": snap.id,
            "file_key": snap.file_key,
            "name": snap.name,
        })))
    });
    r.on(catalog::DEVELOP_STYLE_SAVE, |s, a| {
        let name = one_non_empty(a, "<name>")?;
        let item = s.selected_item_cloned()?;
        let recipe = s.current_recipe(item.key).normalized();
        let bytes = recipe.canonical_json_bytes().map_err(|e| CommandError::Failed(e.to_string()))?;
        let style = s.library.create_edit_style(name, "style", &bytes).map_err(db_error)?;
        s.bump_revision();
        Ok(Outcome::data(json!({
            "id": style.id,
            "name": style.name,
            "kind": style.kind,
        })))
    });
    r.on(catalog::COPY_CREATE, |s, a| {
        no_args(a)?;
        let item = s.selected_item_cloned()?;
        let recipe = s.current_recipe(item.key).normalized();
        let (bytes, hash) = if recipe.is_identity() {
            (None, None)
        } else {
            let bytes = recipe.canonical_json_bytes().map_err(|e| CommandError::Failed(e.to_string()))?;
            let hash = recipe.content_hash();
            (Some(bytes), Some(hash))
        };
        let copy = s.library.create_virtual_copy(item.key, bytes.as_deref(), hash.as_deref()).map_err(db_error)?;
        s.bump_revision();
        Ok(Outcome::data(json!({
            "id": copy.id,
            "file_key": copy.file_key,
            "number": copy.number,
        })))
    });
    r.on(catalog::VIEW_OPEN_SELECTED, |s, a| {
        no_args(a)?;
        if s.selected.is_some() {
            s.viewing = !s.viewing;
            s.bump_revision();
        }
        Ok(Outcome::data(s.selection_json()))
    });
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_core::Scope;
    use mirume_fsio::LocalFs;
    use std::time::Duration;

    #[test]
    fn every_session_command_has_a_handler() {
        let r = registry();
        for spec in r.specs() {
            assert_eq!(r.has_handler(spec.id.0), spec.scope == Scope::Session, "{}", spec.id);
        }
    }

    #[test]
    fn scans_sorted_and_navigates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, secs) in [("b.jpg", 300), ("a.mov", 100), ("c.arw", 200), ("c.arw.xmp", 50), ("readme.txt", 1)] {
            let p = root.join(name);
            std::fs::write(&p, name).unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + secs)).unwrap();
        }
        let mut s = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
        let r = registry();
        let arg = vec![root.to_string_lossy().into_owned()];
        r.run(&mut s, "library.add-folder", &arg).unwrap();
        r.run(&mut s, "library.scan", &[]).unwrap();
        let names: Vec<_> = s.items().iter().map(|i| i.path.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["a.mov", "c.arw", "b.jpg"]);
        assert_eq!(s.last_scan().unwrap().sidecars, 1);
        r.run(&mut s, "select.last", &[]).unwrap();
        r.run(&mut s, "select.next", &[]).unwrap();
        assert_eq!(s.selected(), Some(2));
        r.run(&mut s, "select.previous", &[]).unwrap();
        assert_eq!(s.selected(), Some(1));
        // Adding a folder inside a root is a no-op.
        std::fs::create_dir(root.join("sub")).unwrap();
        let sub = vec![root.join("sub").to_string_lossy().into_owned()];
        assert_eq!(r.run(&mut s, "library.add-folder", &sub).unwrap().data["added"], false);
    }

    fn set_mtime(p: &Path, secs: u64) {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    #[test]
    fn rescans_incrementally_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        let own = dir.path().join("own");
        std::fs::create_dir_all(photos.join("day1")).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        for i in 0..5u64 {
            let p = photos.join(format!("day1/{i}.jpg"));
            let date = format!("2024:01:0{} 10:00:00", i + 1);
            std::fs::write(&p, mirume_ingest::fixtures::jpeg_with_exif(&date, None, "Make", "Model", 4000, 3000, 1)).unwrap();
            set_mtime(&p, 1_700_000_000 + i);
        }
        let gate = Arc::new(WriteGate::new());
        gate.allow(&own).unwrap();
        let lib_path = own.join("library.sqlite");
        let r = registry();
        let arg = vec![photos.to_string_lossy().into_owned()];
        {
            let lib = Library::open(&lib_path, &gate).unwrap();
            let mut s = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate), lib);
            r.run(&mut s, "library.add-folder", &arg).unwrap();
            let st = s.scan();
            assert_eq!((st.new, st.changed, st.missing, st.metadata_read), (5, 0, 0, 5));
            assert_eq!(s.items()[0].pixel_size, Some((4000, 3000)));
            // Nothing changed: nothing written, nothing read.
            let st = s.scan();
            assert_eq!((st.new, st.changed, st.missing, st.metadata_read, st.bytes_read), (0, 0, 0, 0, 0));
            // The library refuses to be a source, and a source cannot hold it.
            let own_arg = vec![own.to_string_lossy().into_owned()];
            assert!(r.run(&mut s, "library.add-folder", &own_arg).is_err());
        }
        // Change one, remove one, add one; reopen from disk.
        set_mtime(&photos.join("day1/0.jpg"), 1_800_000_000);
        std::fs::remove_file(photos.join("day1/1.jpg")).unwrap();
        std::fs::write(photos.join("day1/new.mov"), mirume_ingest::fixtures::quicktime(1_600_000_000, 600, 600, 1920, 1080, b"avc1", true)).unwrap();
        let lib = Library::open(&lib_path, &gate).unwrap();
        let mut s = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate), lib);
        assert_eq!(s.roots().len(), 1);
        assert_eq!(s.items().len(), 5, "shown from the library before any scan");
        let st = s.scan();
        assert_eq!((st.new, st.changed, st.missing, st.metadata_read), (1, 1, 1, 2));
        assert_eq!(s.items().len(), 5);
        let last = s.items().last().unwrap();
        assert!(last.path.ends_with("day1/0.jpg"), "newest modification date last");
        let c = s.library().counts().unwrap();
        assert_eq!((c.present, c.missing, c.with_metadata), (5, 1, 6));
    }

    #[test]
    fn team_journal_syncs_two_devices_merges_tools_and_reads_swift_segments() {
        use mirume_core::team::{TeamDeviceId, TeamField, TeamFileRef, TeamOperation, TeamStamp};

        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().canonicalize().unwrap().join("share");
        let photos = share.join("Kunden/2026/Hochzeit M\u{00FC}ller");
        std::fs::create_dir_all(&photos).unwrap();
        let p1 = photos.join("IMG_0001.JPG");
        let p2 = photos.join("A7S_0412.ARW");
        std::fs::write(&p1, mirume_ingest::fixtures::jpeg_with_exif("2026:06:01 12:00:00", None, "Sony", "ILCE-7M4", 6000, 4000, 1)).unwrap();
        std::fs::write(&p2, mirume_ingest::fixtures::tiff_with_exif("2026:06:01 12:01:00", "Sony", "ILCE-7M4", b"II*\0")).unwrap();
        set_mtime(&p1, 1_760_000_100);
        set_mtime(&p2, 1_760_000_200);

        let kunden = share.join("Kunden");

        // Device A ("Anna")
        let own_a = dir.path().canonicalize().unwrap().join("mac_a");
        std::fs::create_dir_all(&own_a).unwrap();
        let gate_a = Arc::new(WriteGate::new());
        gate_a.allow(&own_a).unwrap();
        let lib_a = Library::open(&own_a.join("library.sqlite"), &gate_a).unwrap();
        let mut sess_a = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate_a), lib_a);
        let reg = registry();
        reg.run(&mut sess_a, "library.add-folder", &[kunden.to_string_lossy().into_owned()]).unwrap();
        sess_a.scan();
        assert_eq!(sess_a.items().len(), 2);
        let key1_a = sess_a.items()[0].key;

        // Anna creates the team in `share` (creating `share/.mirume-team`), shares `Kunden`.
        let st_a = sess_a.team_mut().create_team(&share, "Studio", "Anna").unwrap();
        assert_eq!(st_a.phase, TeamPhase::Idle);
        let team_root_id = sess_a.team_mut().add_root(&kunden, "Kunden").unwrap();

        // Anna sets rating, label, note, album + membership, and exposure edit.
        sess_a.library().set_rating(key1_a, Some(4)).unwrap();
        sess_a.library().set_label(key1_a, Some("Green")).unwrap();
        sess_a.library().set_note(key1_a, Some("Hero wedding frame")).unwrap();
        let album = sess_a.library().create_album("Selects", None).unwrap();
        sess_a.library().add_to_album(album.key, key1_a).unwrap();
        sess_a
            .library()
            .set_file_edit(key1_a, br#"{"exposure":{"exposure":0.7},"schema":1}"#, "hash-a1")
            .unwrap();

        // Anna claims the shoot folder for review and syncs.
        assert_eq!(
            sess_a.team_mut().start_review(&team_root_id, "2026/Hochzeit M\u{00FC}ller", false).unwrap(),
            ClaimOutcome::Started
        );
        let st_a = sess_a.team_mut().sync();
        assert_eq!(st_a.phase, TeamPhase::Idle);
        assert_eq!(st_a.outbox, 0);

        // Verify on-disk `.mirume-team` layout matches Swift wire format.
        let team_dir = share.join(".mirume-team");
        assert!(team_dir.join("team.json").is_file());
        let anna_dev = st_a.membership.as_ref().unwrap().device.clone();
        let seg1 = team_dir.join("journal").join(anna_dev.as_str()).join("0000000001.jsonl");
        assert!(seg1.is_file(), "immutable segment 0000000001.jsonl must exist");
        let seg_text = std::fs::read_to_string(&seg1).unwrap();
        assert!(seg_text.contains(r#""v":1"#) && !seg_text.contains("\\/"), "{seg_text}");

        // Device B ("Ben") has its own separate library and joins the team.
        let own_b = dir.path().canonicalize().unwrap().join("mac_b");
        std::fs::create_dir_all(&own_b).unwrap();
        let gate_b = Arc::new(WriteGate::new());
        gate_b.allow(&own_b).unwrap();
        let lib_b = Library::open(&own_b.join("library.sqlite"), &gate_b).unwrap();
        let mut sess_b = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate_b), lib_b);
        reg.run(&mut sess_b, "library.add-folder", &[kunden.to_string_lossy().into_owned()]).unwrap();
        sess_b.scan();
        let key1_b = sess_b.items()[0].key;
        let key2_b = sess_b.items()[1].key;

        let st_b = sess_b.team_mut().join_team(&share, "Ben").unwrap();
        assert_eq!(st_b.phase, TeamPhase::Idle);
        assert!(st_b.last_applied >= 5, "Ben should apply Anna's operations: {st_b:?}");

        // Ben sees Anna's rating, label, note, album, membership, and exposure edit.
        let r1_b = sess_b.library().rating(key1_b).unwrap().unwrap();
        assert_eq!((r1_b.stars, r1_b.label.as_deref()), (Some(4), Some("Green")));
        assert_eq!(sess_b.library().note(key1_b).unwrap().as_deref(), Some("Hero wedding frame"));
        let albums_b = sess_b.library().albums().unwrap();
        assert_eq!(albums_b.len(), 1);
        assert_eq!(albums_b[0].name, "Selects");
        assert_eq!(sess_b.library().album_members(albums_b[0].key).unwrap(), vec![key1_b]);
        let edit_b: serde_json::Value =
            serde_json::from_slice(&sess_b.library().file_edit(key1_b).unwrap().unwrap().recipe).unwrap();
        assert_eq!(edit_b["exposure"]["exposure"], 0.7);

        // Ben cannot silently steal Anna's live claim without take_over.
        assert!(matches!(
            sess_b.team_mut().start_review(&team_root_id, "2026/hochzeit m\u{00FC}ller", false).unwrap(),
            ClaimOutcome::HeldBy(c) if c.author == "Anna"
        ));

        // Ben adjusts a DIFFERENT develop tool (whiteBalance) and adds a user tag.
        sess_b
            .library()
            .set_file_edit(
                key1_b,
                br#"{"exposure":{"exposure":0.7},"schema":1,"whiteBalance":{"temp":5800}}"#,
                "hash-b1",
            )
            .unwrap();
        sess_b.library().set_user_tag(key1_b, "Wedding", true).unwrap();
        let st_b = sess_b.team_mut().sync();
        assert_eq!(st_b.phase, TeamPhase::Idle);

        // Also drop a synthetic Swift-originated segment with a valid v1 op AND a future v9 line
        // to prove Rust reads Swift segments verbatim and skips/counts unknown future versions.
        let swift_dev = TeamDeviceId::new("d-swift-colleague");
        let swift_dir = team_dir.join("journal").join(swift_dev.as_str());
        std::fs::create_dir_all(&swift_dir).unwrap();
        let swift_op = TeamOperation {
            stamp: TeamStamp::new((mirume_db::now() * 1000.0) as i64 + 10_000, 0, swift_dev.clone()),
            author: "Clara (Swift)".into(),
            file: Some(TeamFileRef::new(team_root_id.clone(), "2026/Hochzeit M\u{00FC}ller/A7S_0412.ARW")),
            field: TeamField::RATING.into(),
            value: Some(json!({"rejected": false, "stars": 5})),
        };
        let mut swift_seg = swift_op.encoded_line().unwrap();
        swift_seg.push(b'\n');
        swift_seg.extend_from_slice(br#"{"v":9,"t":"0001765540000999-0000-d-swift","by":"Future","field":"rating","value":null}"#);
        swift_seg.push(b'\n');
        std::fs::write(swift_dir.join("0000000001.jsonl"), swift_seg).unwrap();

        // Anna syncs: receives Ben's whiteBalance merged WITH Anna's exposure, Ben's tag,
        // Clara's 5-star Swift rating on photo 2, and counts 1 skipped future line.
        let st_a = sess_a.team_mut().sync();
        assert_eq!(st_a.phase, TeamPhase::Idle);
        assert_eq!(st_a.unreadable_lines, 1);
        let edit_a: serde_json::Value =
            serde_json::from_slice(&sess_a.library().file_edit(key1_a).unwrap().unwrap().recipe).unwrap();
        assert_eq!(edit_a["exposure"]["exposure"], 0.7, "Anna's exposure must survive");
        assert_eq!(edit_a["whiteBalance"]["temp"], 5800, "Ben's whiteBalance must merge in");
        assert_eq!(sess_a.library().user_tags(key1_a).unwrap(), vec!["Wedding"]);
        let key2_a = sess_a.items()[1].key;
        assert_eq!(sess_a.library().rating(key2_a).unwrap().unwrap().stars, Some(5));

        // Ben also sees Clara's rating when Ben syncs.
        let st_b = sess_b.team_mut().sync();
        assert_eq!(st_b.unreadable_lines, 1);
        assert_eq!(sess_b.library().rating(key2_b).unwrap().unwrap().stars, Some(5));

        // Anna ends review and leaves cleanly.
        sess_a.team_mut().end_review(&team_root_id, "2026/Hochzeit M\u{00FC}ller").unwrap();
        sess_a.team_mut().leave_team().unwrap();
        assert!(sess_a.library().team_membership().unwrap().is_none());
        // Local data remains intact after leaving team.
        assert_eq!(sess_a.library().rating(key1_a).unwrap().unwrap().stars, Some(4));
    }

    #[test]
    fn team_parks_missing_files_and_matches_renamed_files_by_v2_content_hash() {
        use mirume_core::team::{ContentKey, TeamDeviceId, TeamField, TeamFileRef, TeamOperation, TeamStamp};

        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().canonicalize().unwrap().join("share");
        let photos = share.join("Shoot");
        std::fs::create_dir_all(&photos).unwrap();

        let own = dir.path().canonicalize().unwrap().join("own");
        std::fs::create_dir_all(&own).unwrap();
        let gate = Arc::new(WriteGate::new());
        gate.allow(&own).unwrap();
        let lib = Library::open(&own.join("library.sqlite"), &gate).unwrap();
        let mut sess = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate), lib);
        let reg = registry();
        reg.run(&mut sess, "library.add-folder", &[photos.to_string_lossy().into_owned()]).unwrap();
        sess.scan();

        sess.team_mut().create_team(&share, "Studio", "Anna").unwrap();
        let root_id = sess.team_mut().add_root(&photos, "Shoot").unwrap();

        // Incoming operation arrives BEFORE `late.jpg` has been scanned: must park.
        let colleague = TeamDeviceId::new("d-colleague");
        let now_ms = (mirume_db::now() * 1000.0) as i64 + 1000;
        let op_late = TeamOperation {
            stamp: TeamStamp::new(now_ms, 0, colleague.clone()),
            author: "Ben".into(),
            file: Some(TeamFileRef::new(root_id.clone(), "late.jpg")),
            field: TeamField::RATING.into(),
            value: Some(json!({"stars": 5, "rejected": false})),
        };
        let report = sess.library().apply_team_operations(&[op_late]).unwrap();
        assert_eq!((report.applied, report.parked), (0, 1));

        // Now `late.jpg` arrives on disk and is scanned; next sync retries parked ops.
        let late_path = photos.join("late.jpg");
        std::fs::write(&late_path, mirume_ingest::fixtures::jpeg_with_exif("2026:07:01 10:00:00", None, "Sony", "A7", 100, 100, 1)).unwrap();
        sess.scan();
        let st = sess.team_mut().sync();
        assert_eq!(st.parked.values().sum::<usize>(), 0);
        let late_key = sess.items()[0].key;
        assert_eq!(sess.library().rating(late_key).unwrap().unwrap().stars, Some(5));

        // Content hash v2 fallback: store v2 hash for `late.jpg`, then receive an op
        // referring to its old filename `renamed_away.jpg` with the same v2 hash + size.
        let (digest, size) = mirume_fsio::content_hash_v2(&LocalFs, &late_path).unwrap();
        sess.library().set_content_hash(late_key, ContentKey::ALGO_SAMPLED_HEAD_TAIL_V2, &digest).unwrap();
        let hash_text = ContentKey::v2(digest.to_vec()).hash_text().unwrap();
        let op_renamed = TeamOperation {
            stamp: TeamStamp::new(now_ms + 5000, 0, colleague),
            author: "Ben".into(),
            file: Some(TeamFileRef {
                root: root_id,
                path: "renamed_away.jpg".into(),
                size: Some(size as i64),
                hash: Some(hash_text),
            }),
            field: TeamField::NOTE.into(),
            value: Some(json!("Matched across rename via v2 hash")),
        };
        let report2 = sess.library().apply_team_operations(&[op_renamed]).unwrap();
        assert_eq!(report2.applied, 1);
        assert_eq!(sess.library().note(late_key).unwrap().as_deref(), Some("Matched across rename via v2 hash"));
    }

    #[test]
    fn session_commands_cover_triage_albums_snapshots_styles_and_copies() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("photo.jpg");
        std::fs::write(&p, mirume_ingest::fixtures::jpeg_with_exif("2026:07:01 10:00:00", None, "Sony", "A7", 400, 300, 1)).unwrap();

        let mut s = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
        let r = registry();
        r.run(&mut s, "library.add-folder", &[dir.path().to_string_lossy().into_owned()]).unwrap();
        r.run(&mut s, "library.scan", &[]).unwrap();
        r.run(&mut s, "select.first", &[]).unwrap();

        assert_eq!(s.items()[0].rel_path, "photo.jpg");
        assert_eq!(s.items()[0].camera_make.as_deref(), Some("Sony"));
        assert_eq!(s.items()[0].camera_model.as_deref(), Some("A7"));

        // Reject, label, bin, note, tags.
        r.run(&mut s, "item.reject", &["toggle".into()]).unwrap();
        assert!(s.items()[0].is_rejected);
        r.run(&mut s, "item.reject", &["false".into()]).unwrap();
        assert!(!s.items()[0].is_rejected);

        r.run(&mut s, "item.label", &["green".into()]).unwrap();
        assert_eq!(s.items()[0].label.as_deref(), Some("Green"));
        r.run(&mut s, "item.label", &["none".into()]).unwrap();
        assert_eq!(s.items()[0].label, None);

        r.run(&mut s, "item.bin", &["true".into()]).unwrap();
        assert!(s.items()[0].is_binned);
        r.run(&mut s, "item.bin", &["toggle".into()]).unwrap();
        assert!(!s.items()[0].is_binned);

        r.run(&mut s, "item.note", &["Keeper shot".into()]).unwrap();
        assert!(s.items()[0].has_note);
        assert_eq!(s.library().note(s.items()[0].key).unwrap().as_deref(), Some("Keeper shot"));
        r.run(&mut s, "item.note", &["".into()]).unwrap();
        assert!(!s.items()[0].has_note);

        r.run(&mut s, "item.tag-add", &["Portfolio".into()]).unwrap();
        assert_eq!(s.library().user_tags(s.items()[0].key).unwrap(), vec!["Portfolio"]);
        r.run(&mut s, "item.tag-remove", &["portfolio".into()]).unwrap();
        assert!(s.library().user_tags(s.items()[0].key).unwrap().is_empty());

        // Albums.
        let created = r.run(&mut s, "album.create", &["Selects".into()]).unwrap();
        let album_key = created.data["key"].as_i64().unwrap();
        r.run(&mut s, "album.add-selected", &[album_key.to_string()]).unwrap();
        assert_eq!(s.library().album_members(album_key).unwrap(), vec![s.items()[0].key]);
        r.run(&mut s, "album.remove-selected", &[album_key.to_string()]).unwrap();
        assert!(s.library().album_members(album_key).unwrap().is_empty());
        r.run(&mut s, "album.delete", &[album_key.to_string()]).unwrap();
        assert!(s.library().albums().unwrap().is_empty());

        // Develop snapshot, style, and virtual copy.
        r.run(&mut s, "develop.set", &["exposure".into(), "0.75".into()]).unwrap();
        assert!(s.items()[0].has_edit);
        r.run(&mut s, "develop.snapshot-create", &["Warm draft".into()]).unwrap();
        assert_eq!(s.library().edit_snapshots(s.items()[0].key).unwrap().len(), 1);
        r.run(&mut s, "develop.style-save", &["My Style".into()]).unwrap();
        assert_eq!(s.library().edit_styles().unwrap().len(), 1);
        let c1 = r.run(&mut s, "copy.create", &[]).unwrap();
        assert_eq!(c1.data["number"], 1);
        let c2 = r.run(&mut s, "copy.create", &[]).unwrap();
        assert_eq!(c2.data["number"], 2);
        assert_eq!(s.library().virtual_copies(s.items()[0].key).unwrap().len(), 2);
    }

    #[test]
    fn with_shared_no_items_skips_eager_load_and_scan_reload() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        let own = dir.path().join("own");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        for i in 0..3u64 {
            let p = photos.join(format!("{i}.jpg"));
            let date = format!("2025:02:0{} 10:00:00", i + 1);
            std::fs::write(&p, mirume_ingest::fixtures::jpeg_with_exif(&date, None, "Sony", "A7", 400, 300, 1)).unwrap();
            set_mtime(&p, 1_750_000_000 + i);
        }

        let gate = Arc::new(WriteGate::new());
        gate.allow(&own).unwrap();
        let lib_path = own.join("library.sqlite");

        // Populate library first via standard eager session.
        {
            let lib = Arc::new(Library::open(&lib_path, &gate).unwrap());
            let thumbs = Arc::new(ThumbnailStore::open_in_memory().unwrap());
            let mut eager = Session::with_shared(Arc::new(LocalFs), Arc::clone(&gate), lib, thumbs);
            assert!(eager.eager_items());
            let r = registry();
            r.run(&mut eager, "library.add-folder", &[photos.to_string_lossy().into_owned()]).unwrap();
            let st = eager.scan();
            assert_eq!(st.items, 3);
            assert_eq!(eager.items().len(), 3);
        }

        // Reopen with lazy-items GUI mode: startup must NOT load `Session::items`.
        let lib = Arc::new(Library::open(&lib_path, &gate).unwrap());
        let thumbs = Arc::new(ThumbnailStore::open_in_memory().unwrap());
        let mut lazy = Session::with_shared_no_items(Arc::new(LocalFs), Arc::clone(&gate), Arc::clone(&lib), Arc::clone(&thumbs));
        assert!(!lazy.eager_items());
        assert_eq!(lazy.roots().len(), 1);
        assert!(lazy.items().is_empty(), "lazy-items mode must not synchronously load Session::items on open");

        // Scanning updates SQLite and reports accurate `stats.items` while still keeping `Session::items` empty.
        let p_new = photos.join("3.jpg");
        std::fs::write(&p_new, mirume_ingest::fixtures::jpeg_with_exif("2025:02:04 10:00:00", None, "Sony", "A7", 400, 300, 1)).unwrap();
        let rev_before = lazy.revision();
        let st = lazy.scan();
        assert_eq!(st.new, 1);
        assert_eq!(st.items, 4);
        assert!(lazy.items().is_empty(), "lazy-items mode must not repopulate Session::items after scan");
        assert!(lazy.revision() > rev_before);
        assert_eq!(lazy.library().counts().unwrap().present, 4);

        // Existing `Session::with_shared` remains 100% backwards-compatible.
        let eager2 = Session::with_shared(Arc::new(LocalFs), Arc::clone(&gate), lib, thumbs);
        assert!(eager2.eager_items());
        assert_eq!(eager2.items().len(), 4);
    }

    #[test]
    fn auto_light_and_straighten_free_functions_run_without_session() {
        let mut pixels = Vec::with_capacity(32 * 32);
        for y in 0..32 {
            for x in 0..32 {
                let v = if x < 16 { 0.02f32 } else { 0.92f32 } + (y as f32) * 0.001;
                pixels.push([v, v, v, 1.0]);
            }
        }
        let base = EditRecipe::default();
        let sess = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
        let free_light = solve_auto_light_for_pixels(&pixels, 32, 32, &base);
        let sess_light = sess.solve_auto_light_for_pixels(&pixels, 32, 32, &base);
        assert_eq!(free_light, sess_light);
        assert_eq!(
            estimate_auto_straighten_for_pixels(&pixels, 32, 32),
            sess.estimate_auto_straighten_for_pixels(&pixels, 32, 32)
        );
    }

    #[test]
    fn session_handles_share_scan_lock_and_serialize_scans() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::write(
            photos.join("a.jpg"),
            mirume_ingest::fixtures::jpeg_with_exif("2025:02:01 10:00:00", None, "Sony", "A7", 400, 300, 1),
        )
        .unwrap();

        let sess = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
        let h1 = sess.handles();
        let h2 = sess.handles();
        assert!(Arc::ptr_eq(&h1.scan_lock, &h2.scan_lock));
        assert!(Arc::ptr_eq(&sess.scan_lock, &h1.scan_lock));

        h1.add_folder_to_library(&photos).unwrap();

        // Hold `scan_lock` via `h1`; a concurrent `h2.scan_roots(None)` must block until released.
        let guard = h1.scan_lock.lock().unwrap();
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished_bg = Arc::clone(&finished);
        let h2_bg = h2.clone();
        let thread = std::thread::spawn(move || {
            let st = h2_bg.scan_roots(None).unwrap();
            finished_bg.store(true, Ordering::Release);
            st
        });
        std::thread::sleep(Duration::from_millis(40));
        assert!(!finished.load(Ordering::Acquire), "scan_roots must wait while scan_lock is held");
        drop(guard);
        let stats = thread.join().unwrap();
        assert!(finished.load(Ordering::Acquire));
        assert_eq!(stats.items, 1);
    }

    #[test]
    fn record_roots_in_project_records_import_destination() {
        let dir = tempfile::tempdir().unwrap();
        let proj_path = dir.path().join("shoot.mirume");
        let dest = dir.path().join("imported_shoot");
        std::fs::create_dir_all(&dest).unwrap();

        let mut sess = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
        sess.create_project(&proj_path).unwrap();
        assert!(sess.active_project_roots().unwrap().is_empty());

        sess.record_roots_in_project(std::slice::from_ref(&dest));
        let roots = sess.active_project_roots().unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0], dest.canonicalize().unwrap());

        // Calling again is idempotent (upsert, no duplicates).
        sess.record_roots_in_project(std::slice::from_ref(&dest));
        assert_eq!(sess.active_project_roots().unwrap().len(), 1);
    }
}
