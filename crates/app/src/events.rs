use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use egui_winit::accesskit_winit;
use mirume_develop::look_match::LookMatchReferenceProfile;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_develop::{EditRecipe, FaceRegion, Histogram};
use mirume_fsio::volume::VolumeEvent;
use mirume_media::log_color::LogProfile;
use mirume_media::ViewportThumbUpdate;
use mirume_session::{ImportDiscoverySummary, ScanStats};
use mirume_ui::chrome::{DuplicateGroupUi, ForeignXmpBannerUi};
use winit::window::WindowId;

use crate::workspace::LibrarySnapshot;

// ---- events ----------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct CaptureOneInspectionUi {
    pub(crate) total_images: usize,
    pub(crate) collection_count: usize,
    pub(crate) mappings: Vec<(String, Option<PathBuf>)>,
}

#[derive(Debug)]
pub(crate) enum UserEvent {
    #[cfg(target_os = "macos")]
    Menu(muda::MenuId),
    AccessKit(accesskit_winit::Event),
    /// A background library commit landed (Pass A / Pass B).
    DbChanged,
    /// Only our own culling or edit writes committed: reload once the burst settles.
    OwnWritesCommitted,
    /// Every write queued before a settled burst has committed; reload once.
    OwnWritesSettled,
    /// A batch of thumbnails committed to `thumbs.sqlite`.
    ThumbnailsUpdated,
    /// Incremental viewport-driven Pass C thumbnails committed to `thumbs.sqlite`.
    ViewportThumbnails(ViewportThumbUpdate),
    /// Background scan or thumbnail progress update.
    Progress(Option<ProgressState>),
    /// A session job finished.
    SessionChanged(Option<ScanStats>),
    /// Background tiled export finished.
    ExportFinished { window: WindowId, result: Result<String, String> },
    /// Background multi-recipe export finished.
    MultiExportFinished { window: WindowId, activity_id: u64, result: Result<String, String> },
    /// Live per-file progress from a running verified import.
    ImportProgress { window: WindowId, activity_id: u64, completed: usize, total: usize },
    /// Background verified import finished.
    ImportFinished { window: WindowId, activity_id: u64, result: Result<String, String>, eject_error: Option<String> },
    /// OS volume mounted or unmounted (sent immediately by `VolumeWatcher` wakeup).
    VolumeChanged(VolumeEvent),
    /// Background volume eject finished.
    VolumeEjectFinished { mount_path: PathBuf, activity_id: u64, result: Result<(), String> },
    /// Background duplicates scan finished.
    DuplicatesFinished { window: WindowId, activity_id: u64, result: Result<Vec<DuplicateGroupUi>, String> },
    /// Background activity progress update.
    ActivityUpdate { id: u64, title: String, detail: String, fraction: Option<f32>, finished: bool },
    /// Background Immich status update.
    ImmichStatus { window: Option<WindowId>, connected: Option<bool>, status: String, refresh: bool },
    /// Background 10s TeamSync tick finished.
    TeamSyncFinished { applied: usize },
    /// Background coalesced `LibrarySnapshot` finished building off the main thread.
    SnapshotReady {
        generation: u64,
        snapshot: Box<LibrarySnapshot>,
        load_immich_remote: bool,
        select_path: Option<PathBuf>,
    },
    /// Background chunked root removal + thumbnail prune finished.
    RootRemoved {
        root_key: i64,
        activity_id: u64,
        removed_files: usize,
        error: Option<String>,
    },
    /// Background `thumbs.sqlite` clear finished.
    ThumbCacheCleared { ok: bool },
    /// Background Smart Album live match count finished.
    SmartAlbumCountReady {
        window: WindowId,
        predicate_json: String,
        db_revision: u64,
        count: Option<usize>,
    },
    /// Background per-selection foreign XMP & video LOG probe finished.
    SelectionProbeReady {
        window: WindowId,
        item_key: i64,
        foreign_xmp: Option<ForeignXmpBannerUi>,
        log_profile: Option<LogProfile>,
    },
    /// Background import-source discovery finished.
    ImportDiscoveryReady {
        window: WindowId,
        source: PathBuf,
        summary: ImportDiscoverySummary,
    },
    /// Background relink finished.
    RelinkFinished {
        window: WindowId,
        activity_id: u64,
        folder: PathBuf,
        relinked: usize,
        missing_left: usize,
        error: Option<String>,
    },
    /// Background Capture One catalog inspection finished.
    CaptureOneInspected {
        window: WindowId,
        catalog_path: PathBuf,
        result: Result<CaptureOneInspectionUi, String>,
    },
    /// Background Capture One catalog import finished.
    CaptureOneImported {
        window: WindowId,
        activity_id: u64,
        result: Result<mirume_db::CaptureOneImportReport, String>,
    },
    /// Background OS Trash move (Empty Bin / Move to Trash / Trash Duplicates) finished.
    TrashFinished {
        window: Option<WindowId>,
        activity_id: u64,
        trashed: usize,
        duplicates_sheet: bool,
        error: Option<String>,
    },
    /// Background Put Back from Trash finished.
    PutBackFinished {
        window: Option<WindowId>,
        activity_id: u64,
        restored: usize,
        conflicts: usize,
        error: Option<String>,
    },
    /// Background OS Trash reconciliation against Finder completed.
    TrashReconciled {
        entries: Vec<mirume_ui::state::TrashedItemUi>,
        total_bytes: u64,
        thumbs_rgba: HashMap<i64, (u32, u32, Vec<u8>)>,
        thumbs_loaded: bool,
    },
    /// Background Immich "Find Mine" local mapping discovery finished.
    ImmichMappingsDiscovered {
        window: WindowId,
        discovered: Vec<(String, PathBuf)>,
    },
    /// Background Immich `__edit` batch publish finished.
    ImmichPublishFinished {
        window: WindowId,
        activity_id: u64,
        published: usize,
        last_err: Option<String>,
    },
    /// Background `.cube` LUT export finished.
    LutExportFinished {
        window: WindowId,
        status: String,
    },
    /// Background Develop solver / AI mask / LookMatch / foreign XMP import finished.
    DevelopComputeFinished {
        window: WindowId,
        item_key: i64,
        recipe: Option<Box<EditRecipe>>,
        external_masks: Option<ExternalMaskProvider>,
        face_count: Option<usize>,
        clear_foreign_xmp: bool,
    },
    /// Background LookMatch reference image extraction finished.
    LookReferenceReady {
        window: WindowId,
        name: String,
        profile: LookMatchReferenceProfile,
    },
    /// Background Portrait face detection + per-part mask generation finished.
    PortraitFacesReady {
        window: WindowId,
        item_key: i64,
        face_count: usize,
        faces: Vec<(FaceRegion, mirume_develop::masks::ExternalMask)>,
    },
    /// Background `.mirume` project open finished.
    ProjectOpened {
        path: PathBuf,
        result: Result<(), String>,
    },
    /// Background catalog-only file removal (Duplicates sheet) finished.
    CatalogFilesRemoved {
        window: WindowId,
        activity_id: u64,
        keys: Vec<i64>,
        error: Option<String>,
    },
    /// Background team operation (force-read-again / locate root) finished.
    TeamActionFinished,
    /// Cross-platform updater state changed (check result, download progress, ready to install).
    UpdaterChanged,
    /// Background rescan of one or more roots finished.
    RootScanFinished {
        root_keys: Vec<i64>,
        stats: Option<ScanStats>,
        select_path: Option<PathBuf>,
    },
    /// Background 512 px edited grid thumbnail + optional Grid-mode histogram finished rendering.
    EditedThumbReady {
        file_key: i64,
        recipe_hash: String,
        jpeg: Option<Vec<u8>>,
        rgba: Option<(u32, u32, Arc<[u8]>)>,
        histogram: Option<Arc<Histogram>>,
        as_shot_wb: Option<(f64, f64)>,
        from_gpu_viewer: bool,
    },
    /// Strictly-lazy Develop look / B&W / LUT preview tiles finished rendering on the background worker.
    LookPreviewsReady,
    /// Background video file reachability & container pre-warm completed; ready to attach `VideoPlayer`.
    VideoOpenReady {
        window: WindowId,
        generation: u64,
        item_key: i64,
        path: PathBuf,
        reachable: bool,
    },
    /// Background `DbWriter` created an album and requests focusing it in `window`.
    AlbumCreated {
        window: WindowId,
        album_key: i64,
    },
    /// Background `DbWriter` created or updated a smart album and requests focusing it in `window`.
    SmartAlbumSaved {
        window: WindowId,
        smart_album_key: i64,
    },
    /// Background `DbWriter` created a virtual copy and requests selecting/seeding it in `window`.
    VirtualCopyCreated {
        window: WindowId,
        file_key: i64,
        copy_id: String,
        copy_number: i64,
        recipe: Box<EditRecipe>,
    },
    /// Background `ImmichSaveConfig` (Keychain + SQLite) finished off the main thread.
    ImmichConfigSaved {
        window: WindowId,
        server_url: String,
        publish_edits: bool,
        edits_root: Option<PathBuf>,
        path_mappings: Vec<(String, PathBuf)>,
        has_saved_key: bool,
        result: Result<(), String>,
    },
    /// Background `SaveReferenceLook` / `DeleteSavedReferenceLook` finished.
    ReferenceLooksUpdated,
    /// Background `ImportStyleFile` finished.
    StyleImported,
    /// Background `IncludeWholeFolder` cleared partial selection and needs a root rescan.
    WholeFolderIncluded {
        root_key: i64,
    },
    /// Open-File / Dock drop event from Finder (`kAEOpenDocuments`).
    OpenFiles(Vec<PathBuf>),
    /// OS Low Power Mode / Battery Saver state changed.
    PowerStateChanged,
    /// A window's render thread presented its first frame.
    FirstPresent,
    /// A window presented the frame the main thread was waiting for.
    Presented,
}

#[derive(Clone, Debug)]
pub(crate) enum ProgressState {
    Scanning,
    Thumbnails { done: u64, total: u64 },
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(e: accesskit_winit::Event) -> Self {
        Self::AccessKit(e)
    }
}

