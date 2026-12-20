//! Mirume, the Rust rewrite: cross-platform RAW photo & video darkroom.
//!
//! The "direct" layout (plan, section 1): we own each window, its wgpu
//! surface (`Rgba16Float`, extended linear sRGB) and a render thread
//! (`mirume-gpu`). egui is only the widget layer: the main thread runs it
//! when the chrome changes, renders it into an 8-bit texture and hands that
//! over; the render thread composites it over `GridLayer`, `ViewerLayer`,
//! `Split` (Grid + Viewer), or `TestPattern`.
//!
//! ```text
//! mirume [--open <folder>]… [--library <file> | --memory] [--exec '<command>']… [--sdr] [--test-image]
//! mirume --bench startup|idle|pacing [--seconds S] [--warmup W] [--chrome still|anim]
//! ```

#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod layer;
mod logging;
mod look_previews;
#[cfg(target_os = "macos")]
mod mac;
mod power;
mod prefs;
mod storage;
mod updater;
mod wave3_actions;
mod workspace;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use egui_winit::accesskit_winit;
use mirume_core::team::{TeamPath, TeamPresenceItem, TeamRootId};
use mirume_core::{CommandId, FileMetadata, MediaKind, Registry, Scope, catalog};
use mirume_db::capture_one::CaptureOneImportOptions;
use mirume_db::{EditSnapshotRecord, Library, VirtualCopyRecord};
use mirume_develop::cpu::{DevelopContext, render_cpu_with_context};
use mirume_develop::look_match::LookMatchReferenceProfile;
use mirume_develop::lut::{ExportLutOptions, LutResolver, write_export_lut};
use mirume_develop::masks::{ExternalMaskProvider, encode_display_scalar};
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::tiles::srgb_to_linear;
use mirume_develop::{
    AiSelection, EditHistory, EditRecipe, FacePart, FaceRegion, Histogram, MaskComponent, MaskLayer, MaskShape,
    MomentsQuality, SwiftMask, compute_histogram_cpu,
};
use mirume_fsio::copier::ImportNameScheme;
use mirume_fsio::volume::{VolumeEvent, VolumeWatcher};
use mirume_fsio::write::WriteGate;
use mirume_fsio::{LocalFs, SourceFs};
use mirume_gpu::liquid_glass::LiquidGlassConfig;
use mirume_gpu::test_pattern::TestPattern;
use mirume_gpu::{CHROME_FORMAT, FrameUpdate, GpuContext, PxRect, SurfaceOptions, WindowRenderer, wgpu};
use mirume_grid::{
    Colors as GridColors, CopyGroupRole, EDITED_THUMB_JPEG_QUALITY, EDITED_THUMB_MAX_EDGE, EditedThumbStore,
    GridModel, Hit, Item as GridItem, Modifiers as GridModifiers, Nav, Params, PlaceAnchor, Placed,
    Selection as GridSelection, day_number,
};
use mirume_immich::{
    ImmichClient, ImmichClientConfig, ImmichMirror, ImmichPreviewResolver, PreviewDiscoveryCache, PreviewOrigin,
    PublishCandidate, PublishConfig, PublishFormat, SecretStore, SyncPhase,
};
use mirume_media::log_color::LogProfile;
use mirume_media::log_detect::LogDetectionOutcome;
use mirume_media::{
    DecodedImage, DecoderScratch, PRIORITY_AHEAD, PRIORITY_VISIBLE, ThumbJob, ThumbOptions, ThumbnailStore,
    ViewportThumbHooks, ViewportThumbProgress, ViewportThumbRequest, ViewportThumbService, ViewportThumbUpdate,
};
use mirume_ml::{AiMaskCache, Rgba8ImageView};
use mirume_session::{
    CardImportRequest, ImmichConfigInput, ImportDiscoverySummary, Item as SessionItem, ScanStats, Scheduler, Session,
    SessionAiMaskKind, SessionCancelHandle, SessionHandles, TeamSync, detect_foreign_xmp_with,
    detect_log_profile_with, estimate_auto_straighten_for_pixels, estimate_auto_wb_relative,
    pick_white_balance_at_relative, priority, sample_color_range_at, solve_auto_light_for_pixels,
};
use mirume_ui::chrome::{
    self, Action, ActiveMagnifierUi, ActivityEntryUi, AiMaskRequestKind, AlbumEntry, AlbumGroupEntry, Appearance,
    CameraCardUi, CompareChoice, CopyEntry, CopyRailRole, DayBand, DuplicateGroupUi, ExternalWorkspaceDragKind,
    ExternalWorkspaceDragUi, FilmLutNotesUi, FilmLutUi, FocusDirection, FolderNode, ForeignXmpBannerUi, GridFilter,
    GridHeader, GridKey, InspectorFace, KeyboardFocusArea, MagnifierKind, MaskPreviewMode, MultiExifSummaryUi,
    OverlayTool,
    PaneContentKind, PaneSnapshotUi, PasteEditsState, ReferenceLookUi, Settings, SidebarScope, SmartAlbumEntry,
    SnapshotEntry, SurroundBg, TeamClaimBannerUi, TeamPersonUi, TeamReviewUi, TeamSharedRootUi, VisibleTile,
    WindowUi, WorkspaceSplitAxis,
};
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::theme::{self, Palette, SystemFonts, SystemLook};
use mirume_video::VideoPlayer;
use mirume_viewer::{
    CompareMode, MagnifierRequest, ViewerDiagnostics, ViewerItem, ViewerMaskOverlayStyle, ViewerModel, ZoomMode,
};
use winit::application::ApplicationHandler;
#[cfg(not(target_os = "macos"))]
use winit::event::MouseScrollDelta;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::layer::{
    ActiveMode, ContentConfig, ContentLayer, LayerFrameCommit, LayerHandle, ModeTransition, PaneLayerViewport,
    TransitionCommit, TransitionDirection,
};
use crate::prefs::UiPrefs;
use crate::wave3_actions::{
    CombinedLutResolver, OpenedFileKind, SharedLutResolver, apply_brush_dab_to_recipe, apply_lut_to_recipe,
    apply_retouch_dab_to_recipe, build_camera_cards_ui_from_handles, build_duplicate_groups_ui, build_film_lut_notes,
    build_film_lut_ui_list, build_reference_look_ui_list_from_handles, cancel_token, classify_opened_path,
    decode_image_bytes_srgb, decode_image_file_srgb, decode_item_pixels, ensure_mask_layers_in_recipe,
    ensure_retouch_layer_in_recipe, load_persisted_user_luts, persist_imported_user_lut, pick_skin_tone_at,
    recipe_needs_external_masks, rehydrate_cached_masks_for_recipe, run_multi_recipe_export_job,
    sample_luminance_range_at, set_ai_mask_component_on_recipe, set_color_range_on_recipe,
    set_luminance_range_on_recipe,
};
use crate::workspace::{
    ActiveProjectScope, ExportItemSpec, ExportRequest, ItemPredicate, LibrarySnapshot, TriagePatch, WorkspaceManager, WorkspaceTab,
    apply_selective_paste, compute_multi_exif_summary, compute_multi_tag_counts, compute_visible_copy_rail_roles,
    filter_and_sort_items_multi, primary_immich_account, read_snapshot_with_exclusions,
    run_export_job, to_viewer_bg, to_viewer_compare,
};

/// Resolves the live GPU mask overlay `(layer_idx, style, alpha_pct)` matching Swift `DevelopMaskPreview`:
/// - Suppressed during Bare-Photo Judge Rule (slider drag in `LayerSliderStack`) or Crop/Keystone/WB eyedropper.
/// - `55%` alpha when pinned via Show Mask (`M`), `30%` alpha auto-shown while actively dragging a mask handle/brush.
fn resolve_gpu_mask_overlay(ui: &WindowUi) -> (Option<usize>, ViewerMaskOverlayStyle, u8) {
    if ui.bare_photo_judging
        || matches!(ui.overlay_tool, OverlayTool::Crop | OverlayTool::Keystone | OverlayTool::EyedropperWb)
    {
        return (None, ViewerMaskOverlayStyle::Red, 55);
    }
    let style = match ui.mask_preview_mode {
        MaskPreviewMode::Off | MaskPreviewMode::Red => ViewerMaskOverlayStyle::Red,
        MaskPreviewMode::Green => ViewerMaskOverlayStyle::Green,
        MaskPreviewMode::BlackAndWhite => ViewerMaskOverlayStyle::BlackAndWhite,
    };
    if ui.show_mask_overlay {
        (ui.active_layer_idx, style, 55)
    } else if ui.is_mask_dragging {
        (ui.active_layer_idx, style, 30)
    } else {
        (None, style, 55)
    }
}

// ---- arguments -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum BenchMode {
    Startup,
    Idle,
    Pacing,
}

#[derive(Clone, Debug)]
struct Args {
    open: Vec<PathBuf>,
    library: Option<PathBuf>,
    memory: bool,
    /// Commands to run at start, after the folders are scanned.
    exec: Vec<String>,
    sdr: bool,
    test_image: bool,
    bench: Option<BenchMode>,
    seconds: f64,
    warmup: f64,
    chrome_anim: bool,
    /// `hdr` or `sdr`: open on the display with the most or least EDR headroom.
    screen: Option<String>,
}

impl Args {
    fn parse() -> Self {
        let mut a = Args {
            open: vec![],
            library: None,
            memory: false,
            exec: vec![],
            sdr: false,
            test_image: false,
            bench: None,
            seconds: 10.0,
            warmup: 3.0,
            chrome_anim: false,
            screen: None,
        };
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--open" => a.open.extend(it.next().map(PathBuf::from)),
                "--library" => a.library = it.next().map(PathBuf::from),
                "--memory" => a.memory = true,
                "--sdr" => a.sdr = true,
                "--exec" => a.exec.extend(it.next()),
                "--test-image" => a.test_image = true,
                "--seconds" => a.seconds = it.next().and_then(|v| v.parse().ok()).unwrap_or(a.seconds),
                "--warmup" => a.warmup = it.next().and_then(|v| v.parse().ok()).unwrap_or(a.warmup),
                "--screen" => a.screen = it.next(),
                "--chrome" => a.chrome_anim = it.next().as_deref() == Some("anim"),
                "--bench" => {
                    a.bench = match it.next().as_deref() {
                        Some("startup") => Some(BenchMode::Startup),
                        Some("idle") => Some(BenchMode::Idle),
                        Some("pacing") => Some(BenchMode::Pacing),
                        other => {
                            eprintln!("unknown bench {other:?}");
                            std::process::exit(2);
                        }
                    }
                }
                // macOS passes -psn_… when launched from Finder on old systems.
                s if s.starts_with("-psn") => {}
                other if !other.starts_with('-') => a.open.push(PathBuf::from(other)),
                other => eprintln!("ignoring argument {other}"),
            }
        }
        if a.bench == Some(BenchMode::Pacing) {
            a.test_image = true;
        }
        // Benchmarks stay clean and isolated in memory unless `--library` is explicit.
        if a.bench.is_some() && a.library.is_none() {
            a.memory = true;
        }
        a
    }
}

// ---- events ----------------------------------------------------------------------

#[derive(Debug)]
struct CaptureOneInspectionUi {
    total_images: usize,
    collection_count: usize,
    mappings: Vec<(String, Option<PathBuf>)>,
}

#[derive(Debug)]
enum UserEvent {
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
        activity_id: u64,
        restored: usize,
        error: Option<String>,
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

/// Multi-image locked Full View layout constants in logical points (must match `viewer_ui.rs` 1:1).
const MULTI_PAD_TOP_PTS: f32 = 44.0;
const MULTI_PAD_BOTTOM_PTS: f32 = 56.0;
const MULTI_PAD_SIDE_PTS: f32 = 16.0;
const MULTI_GAP_PTS: f32 = 12.0;
const MULTI_MIN_CELL_PTS: f32 = 136.0;

fn apply_grid_selection(
    grid: &mut GridModel,
    items: &[SessionItem],
    primary_key: Option<i64>,
    selected_keys: &[i64],
) {
    let len = items.len() as u32;
    let mut sel = GridSelection::new(len);
    let mut first_idx: Option<u32> = None;
    let primary_idx = if selected_keys.len() <= 2 {
        for &k in selected_keys {
            if let Some(pos) = items.iter().position(|it| it.key == k) {
                let idx = pos as u32;
                sel.set_selected(idx, true);
                if first_idx.is_none() {
                    first_idx = Some(idx);
                }
            }
        }
        primary_key
            .and_then(|pk| items.iter().position(|it| it.key == pk))
            .map(|i| i as u32)
    } else {
        // O(N + S) index map instead of O(S * N) linear scan on large selections (e.g. Cmd+A).
        let mut key_to_idx: HashMap<i64, u32> = HashMap::with_capacity(items.len());
        for (pos, it) in items.iter().enumerate() {
            key_to_idx.entry(it.key).or_insert(pos as u32);
        }
        for &k in selected_keys {
            if let Some(&idx) = key_to_idx.get(&k) {
                sel.set_selected(idx, true);
                if first_idx.is_none() {
                    first_idx = Some(idx);
                }
            }
        }
        primary_key.and_then(|pk| key_to_idx.get(&pk).copied())
    };
    if let Some(pidx) = primary_idx {
        if sel.is_empty() {
            sel.set_selected(pidx, true);
        }
        sel.set_anchor(Some(pidx));
        sel.set_focus(Some(pidx));
    } else if let Some(fidx) = first_idx {
        sel.set_anchor(Some(fidx));
        sel.set_focus(Some(fidx));
    }
    // Empty off-document rect installs `sel` atomically without altering any tiles.
    grid.select_marquee_doc_rect(-1e9, -1e9, -1e9, -1e9, Some(&sel), false);
}

#[derive(Clone, Debug)]
enum ProgressState {
    Scanning,
    Thumbnails { done: u64, total: u64 },
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(e: accesskit_winit::Event) -> Self {
        Self::AccessKit(e)
    }
}

fn to_grid_item(item: &SessionItem) -> GridItem {
    let key = item.modified_secs.map(|s| s.floor() as i64).unwrap_or(0);
    let day = day_number(key, 0);
    let aspect = match item.pixel_size {
        Some((w, h)) if w > 0 && h > 0 => {
            let rotated = matches!(item.orientation, Some(5..=8));
            if rotated { h as f32 / w as f32 } else { w as f32 / h as f32 }
        }
        _ => 1.5,
    };
    GridItem { id: item.key, key, day, aspect, kind: item.kind }
}

fn to_viewer_item(item: &SessionItem) -> ViewerItem {
    ViewerItem { id: item.key, path: item.path.clone(), kind: item.kind, orientation: item.orientation }
}

fn rect_to_px(r: egui::Rect, ppp: f32) -> PxRect {
    PxRect { x: r.min.x * ppp, y: r.min.y * ppp, w: r.width() * ppp, h: r.height() * ppp }
}

fn union_px(a: PxRect, b: PxRect) -> PxRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    PxRect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
}

// ---- Filmstrip thumbnail texture cache -------------------------------------------

const FILMSTRIP_MAX_CACHED: usize = 96;
const FILMSTRIP_DECODE_BUDGET_PER_FRAME: usize = 6;
const FILMSTRIP_THUMB_MAX_EDGE: u32 = 240;

#[derive(Default)]
struct FilmstripThumbCache {
    handles: HashMap<i64, egui::TextureHandle>,
    ids: HashMap<i64, egui::TextureId>,
    sizes: HashMap<i64, [u32; 2]>,
    order: VecDeque<i64>,
    missing: std::collections::HashSet<i64>,
    scratch: DecoderScratch,
}

impl FilmstripThumbCache {
    fn clear(&mut self) {
        self.handles.clear();
        self.ids.clear();
        self.sizes.clear();
        self.order.clear();
        self.missing.clear();
    }

    fn reset_missing(&mut self) {
        self.missing.clear();
    }

    fn clear_missing_for(&mut self, ids: &[i64]) {
        for id in ids {
            self.missing.remove(id);
        }
    }

    fn contains(&self, key: i64) -> bool {
        self.ids.contains_key(&key)
    }

    fn invalidate(&mut self, key: i64) {
        self.handles.remove(&key);
        self.ids.remove(&key);
        self.sizes.remove(&key);
        self.order.retain(|&k| k != key);
        self.missing.remove(&key);
    }

    fn update_rgba(&mut self, ctx: &egui::Context, key: i64, width: u32, height: u32, rgba: &[u8]) {
        let color_img = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba);
        let handle = ctx.load_texture(format!("filmstrip-{key}"), color_img, egui::TextureOptions::LINEAR);
        let tid = handle.id();
        self.handles.insert(key, handle);
        self.ids.insert(key, tid);
        self.sizes.insert(key, [width, height]);
        self.missing.remove(&key);
        if !self.order.contains(&key) {
            self.order.push_back(key);
        }
    }

    /// Lazily decodes up to [`FILMSTRIP_DECODE_BUDGET_PER_FRAME`] visible filmstrip
    /// thumbnails from `edited_thumbs` (when available) or `thumbs` into egui textures.
    /// Returns `true` if more remain.
    fn pump(
        &mut self,
        ctx: &egui::Context,
        thumbs: &ThumbnailStore,
        edited_thumbs: Option<&EditedThumbStore>,
        snap: &LibrarySnapshot,
        items: &[SessionItem],
        selected: Option<usize>,
    ) -> bool {
        if items.is_empty() {
            return false;
        }
        let center = selected.unwrap_or(0).min(items.len() - 1);
        let start = center.saturating_sub(20);
        let end = (center + 28).min(items.len());

        let mut decoded = 0usize;
        let mut more_pending = false;

        // Prioritize the selected item and nearest neighbors outward.
        let mut indices: Vec<usize> = (start..end).collect();
        indices.sort_by_key(|&i| i.abs_diff(center));

        for idx in indices {
            let key = items[idx].key;
            if self.ids.contains_key(&key) || self.missing.contains(&key) {
                continue;
            }
            if decoded >= FILMSTRIP_DECODE_BUDGET_PER_FRAME {
                more_pending = true;
                break;
            }
            let bytes = edited_thumbs
                .and_then(|ed| ed.get(key))
                .or_else(|| {
                    let master_key = snap.master_file_key(key);
                    thumbs.get(master_key).ok().flatten()
                });
            match bytes {
                Some(bytes) => {
                    if let Ok(img) = self.scratch.decode_jpeg_bytes(&bytes, FILMSTRIP_THUMB_MAX_EDGE) {
                        let color_img = egui::ColorImage::from_rgba_unmultiplied(
                            [img.width as usize, img.height as usize],
                            &img.rgba,
                        );
                        let handle = ctx.load_texture(format!("filmstrip-{key}"), color_img, egui::TextureOptions::LINEAR);
                        let tid = handle.id();
                        self.handles.insert(key, handle);
                        self.ids.insert(key, tid);
                        self.sizes.insert(key, [img.width, img.height]);
                        self.order.push_back(key);
                        decoded += 1;
                    } else {
                        self.missing.insert(key);
                    }
                }
                None => {
                    self.missing.insert(key);
                }
            }
        }

        while self.handles.len() > FILMSTRIP_MAX_CACHED {
            if let Some(oldest) = self.order.pop_front() {
                self.handles.remove(&oldest);
                self.ids.remove(&oldest);
                self.sizes.remove(&oldest);
            } else {
                break;
            }
        }
        more_pending
    }
}

// ---- Throttled ~65 ms latest-wins Live Preview Worker (Grid + Navigator + Histogram) ----

const LIVE_PREVIEW_THROTTLE: Duration = Duration::from_millis(65);
const GRID_HISTOGRAM_MAX_EDGE: u32 = 256;

struct LiveThumbJob {
    item_key: i64,
    master_key: i64,
    recipe: EditRecipe,
    lut_resolver: Arc<CombinedLutResolver>,
    external_masks: Option<Arc<ExternalMaskProvider>>,
    #[allow(dead_code)]
    is_raw: bool,
    as_shot_wb: Option<(f64, f64)>,
    compute_histogram: bool,
}

struct LiveThumbPreviewWorker {
    slot: Arc<(Mutex<Option<LiveThumbJob>>, Condvar)>,
}

impl LiveThumbPreviewWorker {
    fn spawn(thumbs: Arc<ThumbnailStore>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let slot: Arc<(Mutex<Option<LiveThumbJob>>, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
        let slot_bg = Arc::clone(&slot);
        let _ = std::thread::Builder::new()
            .name("mirume-live-thumb".into())
            .spawn(move || {
                let (lock, cvar) = &*slot_bg;
                loop {
                    let job = {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.is_none() {
                            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        guard.take()
                    };
                    let Some(job) = job else { continue };
                    let t_start = Instant::now();
                    render_and_send_edited_thumb(&thumbs, &proxy, job);
                    if let Some(rem) = LIVE_PREVIEW_THROTTLE.checked_sub(t_start.elapsed()) {
                        std::thread::sleep(rem);
                    }
                }
            });
        Self { slot }
    }

    fn submit(&self, job: LiveThumbJob) {
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(job);
            cvar.notify_one();
        }
    }
}

/// Bounded worker pool for batch/seeded edited grid thumbnails (replaces unbounded per-item
/// OS thread spawning when pasting edits onto thousands of selected photos).
struct EditedThumbPool {
    queue: Arc<(Mutex<VecDeque<LiveThumbJob>>, Condvar)>,
}

impl EditedThumbPool {
    const MAX_QUEUED: usize = 512;

    fn spawn(thumbs: Arc<ThumbnailStore>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2);
        let queue: Arc<(Mutex<VecDeque<LiveThumbJob>>, Condvar)> =
            Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
        for idx in 0..workers {
            let q = Arc::clone(&queue);
            let t = Arc::clone(&thumbs);
            let p = proxy.clone();
            let _ = std::thread::Builder::new()
                .name(format!("mirume-edited-thumb-{idx}"))
                .spawn(move || {
                    let (lock, cvar) = &*q;
                    loop {
                        let job = {
                            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                            while guard.is_empty() {
                                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                            }
                            guard.pop_front()
                        };
                        if let Some(job) = job {
                            render_and_send_edited_thumb(&t, &p, job);
                        }
                    }
                });
        }
        Self { queue }
    }

    fn submit(&self, job: LiveThumbJob) {
        let (lock, cvar) = &*self.queue;
        if let Ok(mut guard) = lock.lock() {
            // Coalesce duplicate pending renders for the same item.
            if let Some(existing) = guard.iter_mut().find(|j| j.item_key == job.item_key) {
                *existing = job;
            } else {
                if guard.len() >= Self::MAX_QUEUED {
                    guard.pop_front();
                }
                guard.push_back(job);
            }
            cvar.notify_one();
        }
    }
}

/// Latest-wins coalescing background worker that builds `LibrarySnapshot` off the UI thread.
struct SnapshotRequest {
    generation: u64,
    last_scan: Option<ScanStats>,
    active_project: Option<ActiveProjectScope>,
    load_immich_remote: bool,
    excluded_roots: HashSet<i64>,
    select_path: Option<PathBuf>,
}

struct SnapshotWorker {
    slot: Arc<(Mutex<Option<SnapshotRequest>>, Condvar)>,
}

/// Tables that culling (rating, label, reject, bin) and edit commits write. The UI patches those
/// changes into memory itself, so a committed batch touching only these, right after one of our
/// own writes, defers the library reload instead of triggering a full one per keypress or slider
/// release.
const OWN_WRITE_TABLES: [&str; 4] = ["rating", "file_bin", "virtual_copy", "file_edit"];

/// How long after our own write the DB watcher treats an own-tables-only batch as ours.
const OWN_WRITE_WINDOW_MS: u64 = 3_000;

/// When the UI thread last wrote culling or edit state ([`unix_millis`]); read by the DB watcher.
static OWN_WRITE_AT: AtomicU64 = AtomicU64::new(0);

fn mark_own_write() {
    OWN_WRITE_AT.store(unix_millis(), Ordering::Release);
}

/// Pause in typing after which the search field refilters the grid.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// Delay after the last culling keypress or edit commit before the library is reloaded from
/// SQLite once (smart album memberships, counts and edit badges follow). Coalesces a burst.
const OWN_WRITE_RELOAD_DELAY: Duration = Duration::from_millis(1_200);

type DbJob = Box<dyn FnOnce(&Library) + Send>;

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.as_str()
    } else {
        "unknown panic payload"
    }
}

/// One background thread that runs library writes in submission order, so the UI thread never
/// waits on SQLite and later writes (and reload barriers) never overtake earlier ones.
#[derive(Clone)]
struct DbWriter {
    tx: std::sync::mpsc::Sender<DbJob>,
}

impl DbWriter {
    fn spawn(library: Arc<Library>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<DbJob>();
        let _ = std::thread::Builder::new().name("mirume-db-writer".into()).spawn(move || {
            while let Ok(job) = rx.recv() {
                let lib_ref = &*library;
                if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    job(lib_ref);
                })) {
                    let msg = panic_payload_message(&payload);
                    eprintln!("mirume: db writer job panicked: {msg}");
                    logging::error("db-writer", format!("job panicked: {msg}"));
                }
            }
        });
        Self { tx }
    }

    /// Blocks until every job queued so far has run, or `timeout` passes. Used at quit.
    fn flush(&self, timeout: Duration) -> bool {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        if self.tx.send(Box::new(move |_| {
            let _ = done_tx.send(());
        })).is_err()
        {
            return true;
        }
        done_rx.recv_timeout(timeout).is_ok()
    }

    /// Queues `job`; if the writer thread is gone, runs it here so no write is lost.
    fn submit(&self, library: &Library, job: impl FnOnce(&Library) + Send + 'static) {
        if let Err(std::sync::mpsc::SendError(job)) = self.tx.send(Box::new(job)) {
            eprintln!("mirume: db writer channel closed; running write synchronously");
            logging::error("db-writer", "writer channel closed; running write synchronously");
            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                job(library);
            })) {
                let msg = panic_payload_message(&payload);
                eprintln!("mirume: synchronous db write panicked: {msg}");
                logging::error("db-writer", format!("synchronous write panicked: {msg}"));
            }
        }
    }
}

enum XmpJob {
    WriteDevelop { path: PathBuf, recipe: Box<EditRecipe> },
    SyncTriage { file_key: i64, path: PathBuf },
    Flush(std::sync::mpsc::Sender<()>),
}

/// Single serialized worker thread for all `.xmp` sidecar writes (develop CRS +
/// triage ratings/labels/tags). Coalesces back-to-back writes targeting the same
/// file so two threads can never race on read-merge-write of the same `.xmp`
/// sidecar, and runs completely lock-free via [`SessionHandles`].
#[derive(Clone)]
struct XmpWriterWorker {
    tx: std::sync::mpsc::Sender<XmpJob>,
}

impl XmpWriterWorker {
    fn spawn(handles: SessionHandles) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<XmpJob>();
        let _ = std::thread::Builder::new().name("mirume-xmp-writer".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                    if batch.len() >= 256 {
                        break;
                    }
                }
                // Coalesce duplicate pending develop/triage writes per path (latest wins)
                // while preserving Flush barriers at the end of the batch.
                let mut develop_order: Vec<PathBuf> = Vec::new();
                let mut develop_latest: HashMap<PathBuf, EditRecipe> = HashMap::new();
                let mut triage_order: Vec<(i64, PathBuf)> = Vec::new();
                let mut triage_seen: HashSet<(i64, PathBuf)> = HashSet::new();
                let mut flushes: Vec<std::sync::mpsc::Sender<()>> = Vec::new();

                for job in batch {
                    match job {
                        XmpJob::WriteDevelop { path, recipe } => {
                            if !develop_latest.contains_key(&path) {
                                develop_order.push(path.clone());
                            }
                            develop_latest.insert(path, *recipe);
                        }
                        XmpJob::SyncTriage { file_key, path } => {
                            let key = (file_key, path.clone());
                            if triage_seen.insert(key.clone()) {
                                triage_order.push(key);
                            }
                        }
                        XmpJob::Flush(done) => flushes.push(done),
                    }
                }

                for path in develop_order {
                    if let Some(recipe) = develop_latest.remove(&path) {
                        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            handles.write_develop_xmp_sidecar(&path, &recipe)
                        })) {
                            Ok(Ok(_)) => {}
                            Ok(Err(e)) => eprintln!("mirume: develop xmp sidecar: {e}"),
                            Err(payload) => {
                                let msg = panic_payload_message(&payload);
                                eprintln!("mirume: develop xmp writer panicked for {}: {msg}", path.display());
                                logging::error(
                                    "xmp-writer",
                                    format!("develop xmp write panicked for {}: {msg}", path.display()),
                                );
                            }
                        }
                    }
                }
                for (file_key, path) in triage_order {
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        handles.sync_item_xmp(file_key, &path, true)
                    })) {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => eprintln!("mirume: triage xmp sidecar {}: {e}", path.display()),
                        Err(payload) => {
                            let msg = panic_payload_message(&payload);
                            eprintln!("mirume: triage xmp writer panicked for {}: {msg}", path.display());
                            logging::error(
                                "xmp-writer",
                                format!("triage xmp write panicked for {}: {msg}", path.display()),
                            );
                        }
                    }
                }
                for done in flushes {
                    let _ = done.send(());
                }
            }
        });
        Self { tx }
    }

    fn write_develop(&self, path: PathBuf, recipe: EditRecipe) {
        if let Err(e) = self.tx.send(XmpJob::WriteDevelop { path: path.clone(), recipe: Box::new(recipe) }) {
            eprintln!("mirume: xmp writer channel closed for {}: {e}", path.display());
            logging::error("xmp-writer", format!("failed to queue develop xmp for {}: {e}", path.display()));
        }
    }

    fn sync_triage(&self, file_key: i64, path: PathBuf) {
        if let Err(e) = self.tx.send(XmpJob::SyncTriage { file_key, path: path.clone() }) {
            eprintln!("mirume: xmp writer channel closed for {}: {e}", path.display());
            logging::error("xmp-writer", format!("failed to queue triage xmp for {}: {e}", path.display()));
        }
    }

    fn flush(&self, timeout: Duration) -> bool {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        if self.tx.send(XmpJob::Flush(done_tx)).is_err() {
            return true;
        }
        done_rx.recv_timeout(timeout).is_ok()
    }
}

enum PrefsJob {
    Save(Box<UiPrefs>),
    Flush(std::sync::mpsc::Sender<()>),
}

/// Debounced asynchronous background writer for `ui-prefs.json` so periodic
/// 500 ms `fsync` writes never stall the main UI thread.
struct PrefsWriter {
    tx: std::sync::mpsc::Sender<PrefsJob>,
}

impl PrefsWriter {
    const DEBOUNCE: Duration = Duration::from_millis(250);

    fn save_catching(prefs: UiPrefs, path: Option<&Path>, gate: &WriteGate) {
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            prefs.save(path, gate);
        })) {
            let msg = panic_payload_message(&payload);
            eprintln!("mirume: prefs writer panicked: {msg}");
            logging::error("prefs-writer", format!("save panicked: {msg}"));
        }
    }

    fn spawn(path: Option<PathBuf>, gate: Arc<WriteGate>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<PrefsJob>();
        let _ = std::thread::Builder::new().name("mirume-prefs-writer".into()).spawn(move || {
            let mut pending: Option<UiPrefs> = None;
            loop {
                let job = match pending.is_some() {
                    false => match rx.recv() {
                        Ok(j) => Some(j),
                        Err(_) => break,
                    },
                    true => match rx.recv_timeout(Self::DEBOUNCE) {
                        Ok(j) => Some(j),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            if let Some(p) = pending.take() {
                                Self::save_catching(p, path.as_deref(), &gate);
                            }
                            break;
                        }
                    },
                };
                match job {
                    Some(PrefsJob::Save(p)) => {
                        pending = Some(*p);
                    }
                    Some(PrefsJob::Flush(done)) => {
                        if let Some(p) = pending.take() {
                            Self::save_catching(p, path.as_deref(), &gate);
                        }
                        let _ = done.send(());
                    }
                    None => {
                        if let Some(p) = pending.take() {
                            Self::save_catching(p, path.as_deref(), &gate);
                        }
                    }
                }
            }
        });
        Self { tx }
    }

    fn submit(&self, prefs: UiPrefs) {
        if let Err(e) = self.tx.send(PrefsJob::Save(Box::new(prefs))) {
            eprintln!("mirume: prefs writer channel closed: {e}");
            logging::error("prefs-writer", format!("failed to queue prefs save: {e}"));
        }
    }

    fn flush(&self, timeout: Duration) -> bool {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        if self.tx.send(PrefsJob::Flush(done_tx)).is_err() {
            return true;
        }
        done_rx.recv_timeout(timeout).is_ok()
    }
}

struct SelectionProbeRequest {
    window: WindowId,
    item_key: i64,
    master_key: i64,
    path: PathBuf,
    read_foreign_xmp: bool,
    need_log: bool,
}

/// Coalescing 1-slot background worker for foreign-XMP and video-LOG probing
/// on selection changes (replaces unbounded per-selection OS thread spawns).
struct SelectionProbeWorker {
    slot: Arc<(Mutex<Option<SelectionProbeRequest>>, Condvar)>,
}

impl SelectionProbeWorker {
    fn spawn(fs: Arc<dyn SourceFs>, library: Arc<Library>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let slot: Arc<(Mutex<Option<SelectionProbeRequest>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        let slot_bg = Arc::clone(&slot);
        let _ = std::thread::Builder::new().name("mirume-sel-probe".into()).spawn(move || {
            let (lock, cvar) = &*slot_bg;
            loop {
                let req = {
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while guard.is_none() {
                        guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    guard.take()
                };
                let Some(req) = req else { continue };
                let foreign_xmp = if req.read_foreign_xmp {
                    detect_foreign_xmp_with(&*fs, &library, Some(req.master_key), &req.path)
                        .ok()
                        .flatten()
                        .map(|info| ForeignXmpBannerUi {
                            item_key: req.item_key,
                            source_app: info.source_app,
                        })
                } else {
                    None
                };
                let log_profile = if req.need_log {
                    match detect_log_profile_with(&*fs, &req.path, None) {
                        LogDetectionOutcome::Log(det) if det.confidence.applies_automatically() => {
                            Some(det.profile)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if foreign_xmp.is_some() || log_profile.is_some() {
                    let _ = proxy.send_event(UserEvent::SelectionProbeReady {
                        window: req.window,
                        item_key: req.item_key,
                        foreign_xmp,
                        log_profile,
                    });
                }
            }
        });
        Self { slot }
    }

    fn submit(&self, req: SelectionProbeRequest) {
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(req);
            cvar.notify_one();
        }
    }
}

struct VideoOpenRequest {
    window: WindowId,
    generation: u64,
    item_key: i64,
    path: PathBuf,
}

#[derive(Default)]
struct VideoOpenState {
    pending: HashMap<WindowId, VideoOpenRequest>,
    order: VecDeque<WindowId>,
    latest_gen: HashMap<WindowId, u64>,
}

/// Coalescing per-window background worker with per-window generation cancellation
/// that probes reachability and pre-warms MP4/MOV container headers (`ftyp`/`moov`
/// at head and tail) via `Scheduler` (`priority::VIEWER`) off the main UI thread so
/// clicking a sleeping NAS video or scrubbing across clips never freezes UI frames,
/// and multiple windows never cancel each other's pending video opens.
#[derive(Clone)]
struct VideoOpenWorker {
    state: Arc<(Mutex<VideoOpenState>, Condvar)>,
}

impl VideoOpenWorker {
    fn spawn(fs: Arc<dyn SourceFs>, scheduler: Arc<Scheduler>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let state: Arc<(Mutex<VideoOpenState>, Condvar)> =
            Arc::new((Mutex::new(VideoOpenState::default()), Condvar::new()));
        let state_bg = Arc::clone(&state);
        let _ = std::thread::Builder::new().name("mirume-video-open".into()).spawn(move || {
            let (lock, cvar) = &*state_bg;
            loop {
                let req = {
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        while guard.pending.is_empty() {
                            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        let next_win = guard
                            .order
                            .pop_front()
                            .or_else(|| guard.pending.keys().next().copied());
                        let Some(win_id) = next_win else { continue };
                        let Some(req) = guard.pending.remove(&win_id) else { continue };
                        if guard.latest_gen.get(&req.window).copied() == Some(req.generation) {
                            break req;
                        }
                    }
                };
                let fs_io = Arc::clone(&fs);
                let path_io = req.path.clone();
                let prewarm = move || -> bool {
                    let Ok(mut f) = fs_io.open(&path_io) else {
                        return false;
                    };
                    let mut buf = [0u8; 64 * 1024];
                    let _ = f.read(&mut buf);
                    if let Ok(len) = f.seek(SeekFrom::End(0))
                        && len > buf.len() as u64
                    {
                        let tail_start = len.saturating_sub(buf.len() as u64);
                        if f.seek(SeekFrom::Start(tail_start)).is_ok() {
                            let _ = f.read(&mut buf);
                        }
                    }
                    true
                };
                let reachable = if let Some(vol) = req
                    .path
                    .parent()
                    .and_then(|p| mirume_fsio::probe(p).ok())
                    .or_else(|| mirume_fsio::probe(&req.path).ok())
                {
                    let queue = scheduler.queue(&vol);
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    queue.submit(priority::VIEWER, None, move || {
                        let _ = tx.send(prewarm());
                    });
                    rx.recv().unwrap_or(false)
                } else {
                    prewarm()
                };
                let still_current = {
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    guard.latest_gen.get(&req.window).copied() == Some(req.generation)
                };
                if !still_current {
                    continue;
                }
                let _ = proxy.send_event(UserEvent::VideoOpenReady {
                    window: req.window,
                    generation: req.generation,
                    item_key: req.item_key,
                    path: req.path,
                    reachable,
                });
            }
        });
        Self { state }
    }

    fn cancel_window(&self, window: WindowId, next_gen: u64) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.latest_gen.insert(window, next_gen);
        guard.pending.remove(&window);
    }

    fn remove_window(&self, window: WindowId) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.latest_gen.remove(&window);
        guard.pending.remove(&window);
    }

    fn submit(&self, req: VideoOpenRequest) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.latest_gen.insert(req.window, req.generation);
        if !guard.pending.contains_key(&req.window) {
            guard.order.push_back(req.window);
        }
        guard.pending.insert(req.window, req);
        cvar.notify_one();
    }
}

/// Milliseconds since the Unix epoch, for cross-thread "recently" checks.
fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl SnapshotWorker {
    fn spawn(library: Arc<Library>, thumbs: Arc<ThumbnailStore>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let slot: Arc<(Mutex<Option<SnapshotRequest>>, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
        let slot_bg = Arc::clone(&slot);
        let _ = std::thread::Builder::new()
            .name("mirume-snapshot".into())
            .spawn(move || {
                let (lock, cvar) = &*slot_bg;
                loop {
                    let req = {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.is_none() {
                            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        guard.take()
                    };
                    let Some(req) = req else { continue };
                    let t0 = Instant::now();
                    let snap = read_snapshot_with_exclusions(
                        &library,
                        &thumbs,
                        req.last_scan,
                        req.active_project.as_ref(),
                        req.load_immich_remote,
                        &req.excluded_roots,
                    );
                    let elapsed = t0.elapsed();
                    if elapsed >= Duration::from_millis(500) {
                        logging::info(
                            "app",
                            format!(
                                "bg snapshot gen={} took {:.2}s (items={} immich_remote={} loaded_remote={})",
                                req.generation,
                                elapsed.as_secs_f64(),
                                snap.items.len(),
                                snap.immich_remote_items.len(),
                                req.load_immich_remote
                            ),
                        );
                    }
                    let _ = proxy.send_event(UserEvent::SnapshotReady {
                        generation: req.generation,
                        snapshot: Box::new(snap),
                        load_immich_remote: req.load_immich_remote,
                        select_path: req.select_path,
                    });
                }
            });
        Self { slot }
    }

    fn submit(&self, req: SnapshotRequest) {
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            // Preserve any pending `last_scan` or `select_path` from a coalesced request if the newer one is None.
            let merged = if let Some(prev) = guard.take() {
                SnapshotRequest {
                    generation: req.generation,
                    last_scan: req.last_scan.or(prev.last_scan),
                    active_project: req.active_project,
                    load_immich_remote: req.load_immich_remote || prev.load_immich_remote,
                    excluded_roots: req.excluded_roots,
                    select_path: req.select_path.or(prev.select_path),
                }
            } else {
                req
            };
            *guard = Some(merged);
            cvar.notify_one();
        }
    }
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

fn recipe_uses_external_masks(recipe: &EditRecipe) -> bool {
    recipe.mask_layers.as_ref().is_some_and(|layers| {
        layers.iter().any(|l| {
            l.is_enabled
                && l.opacity > 0.0
                && l.mask.components.iter().any(|c| {
                    matches!(
                        c.shape,
                        mirume_develop::MaskShape::Subject
                            | mirume_develop::MaskShape::People
                            | mirume_develop::MaskShape::Select(_)
                            | mirume_develop::MaskShape::Face(_)
                    )
                })
        })
    })
}

fn render_and_send_edited_thumb(
    thumbs: &ThumbnailStore,
    proxy: &EventLoopProxy<UserEvent>,
    job: LiveThumbJob,
) {
    let recipe_hash = job.recipe.content_hash();
    let file_key_str = job.item_key.to_string();
    let cache_recipe_key = match job.as_shot_wb {
        Some((temp, tint)) if temp.is_finite() && tint.is_finite() => {
            format!("{recipe_hash}|wb:{}:{}", temp.round() as i64, (tint * 10.0).round() as i64)
        }
        _ => recipe_hash.clone(),
    };
    let engine_version = (mirume_media::store::EDITED_THUMB_RENDERER_VERSION << 8)
        | ((job.recipe.process_version as u32) & 0xFF);
    let bypass_disk_cache = job.external_masks.is_some() || recipe_uses_external_masks(&job.recipe);
    let neutral = job.recipe.is_visually_neutral();
    if neutral && !job.compute_histogram {
        let _ = thumbs.delete_edited_thumbs_for_file(&file_key_str);
        let _ = proxy.send_event(UserEvent::EditedThumbReady {
            file_key: job.item_key,
            recipe_hash,
            jpeg: None,
            rgba: None,
            histogram: None,
        });
        return;
    }

    // Fast path: reuse persisted edited thumbnail from `thumbs.sqlite` when
    // no live scene-linear histogram computation is required and no external/AI
    // masks are involved (so maskless background grid renders never poison the cache).
    let mut scratch = DecoderScratch::new();
    if !neutral
        && !job.compute_histogram
        && !bypass_disk_cache
        && let Ok(Some((_w, _h, cached_jpeg))) =
            thumbs.get_edited_thumb(&file_key_str, &cache_recipe_key, engine_version)
        && let Ok(decoded_cached) = scratch.decode_jpeg_bytes(&cached_jpeg, EDITED_THUMB_MAX_EDGE)
    {
        let rgba = Some((
            decoded_cached.width,
            decoded_cached.height,
            Arc::from(decoded_cached.rgba),
        ));
        let _ = proxy.send_event(UserEvent::EditedThumbReady {
            file_key: job.item_key,
            recipe_hash,
            jpeg: Some(cached_jpeg),
            rgba,
            histogram: None,
        });
        return;
    }

    let Ok(Some(orig_bytes)) = thumbs.get(job.master_key) else {
        if neutral && !job.compute_histogram {
            let _ = proxy.send_event(UserEvent::EditedThumbReady {
                file_key: job.item_key,
                recipe_hash,
                jpeg: None,
                rgba: None,
                histogram: None,
            });
        }
        return;
    };
    let Ok(decoded) = scratch.decode_jpeg_bytes(&orig_bytes, EDITED_THUMB_MAX_EDGE) else {
        return;
    };

    // `thumbs.sqlite` stores display-referred embedded JPEG previews (never scene-linear
    // RAW sensor pixels), so `is_raw` stays `false` here to avoid double-applying the RAW
    // `BaseToneCurve::Auto` S-curve on top of the camera's baked JPEG preview.
    let mut jpeg: Option<Vec<u8>> = None;
    let mut rgba: Option<(u32, u32, Arc<[u8]>)> = None;
    let mut histogram: Option<Arc<Histogram>> = None;

    if !neutral {
        let mut linear = Vec::with_capacity((decoded.width as usize) * (decoded.height as usize));
        for px in decoded.rgba.as_chunks::<4>().0 {
            linear.push([
                srgb_to_linear(f32::from(px[0]) / 255.0),
                srgb_to_linear(f32::from(px[1]) / 255.0),
                srgb_to_linear(f32::from(px[2]) / 255.0),
                f32::from(px[3]) / 255.0,
            ]);
        }
        let ctx = DevelopContext {
            lut_resolver: Some(&*job.lut_resolver as &dyn LutResolver),
            external_masks: job.external_masks.as_deref(),
            is_raw: false,
            as_shot_wb: job.as_shot_wb,
            orientation: 1,
            ..DevelopContext::default()
        };
        let (developed, out_w, out_h) = render_cpu_with_context(
            &linear,
            decoded.width,
            decoded.height,
            &job.recipe,
            MomentsQuality::Drag,
            ctx,
        );
        if out_w > 0 && out_h > 0 && developed.len() == (out_w as usize) * (out_h as usize) {
            if job.compute_histogram {
                histogram = Some(Arc::new(compute_histogram_cpu(&developed)));
            }
            let mut rgba_out = Vec::with_capacity(developed.len() * 4);
            for px in &developed {
                rgba_out.push(linear_to_srgb_u8(px[0]));
                rgba_out.push(linear_to_srgb_u8(px[1]));
                rgba_out.push(linear_to_srgb_u8(px[2]));
                rgba_out.push((px[3].clamp(0.0, 1.0) * 255.0).round().clamp(0.0, 255.0) as u8);
            }
            let out_img = DecodedImage { width: out_w, height: out_h, rgba: rgba_out };
            jpeg = scratch.encode_jpeg(&out_img, EDITED_THUMB_JPEG_QUALITY).ok();
            if let Some(ref jpeg_bytes) = jpeg {
                if !bypass_disk_cache {
                    let _ = thumbs.put_edited_thumb(
                        &file_key_str,
                        job.master_key,
                        &cache_recipe_key,
                        engine_version,
                        out_img.width,
                        out_img.height,
                        jpeg_bytes,
                    );
                }
                rgba = Some((out_img.width, out_img.height, Arc::from(out_img.rgba)));
            }
        }
    } else if job.compute_histogram {
        let hist_img = if decoded.width.max(decoded.height) > GRID_HISTOGRAM_MAX_EDGE {
            scratch
                .decode_jpeg_bytes(&orig_bytes, GRID_HISTOGRAM_MAX_EDGE)
                .unwrap_or(decoded)
        } else {
            decoded
        };
        let mut linear = Vec::with_capacity((hist_img.width as usize) * (hist_img.height as usize));
        for px in hist_img.rgba.as_chunks::<4>().0 {
            linear.push([
                srgb_to_linear(f32::from(px[0]) / 255.0),
                srgb_to_linear(f32::from(px[1]) / 255.0),
                srgb_to_linear(f32::from(px[2]) / 255.0),
                1.0,
            ]);
        }
        histogram = Some(Arc::new(compute_histogram_cpu(&linear)));
    }

    let _ = proxy.send_event(UserEvent::EditedThumbReady {
        file_key: job.item_key,
        recipe_hash,
        jpeg,
        rgba,
        histogram,
    });
}

// ---- Zero-lag snapshot helpers, Hero Zoom & Sidebar ordering --------------------

#[derive(Clone, Debug)]
struct PendingModeTransition {
    direction: TransitionDirection,
    item_id: i64,
    item_index: usize,
    from_rect_px: Option<[f32; 4]>,
    grid_viewport_px: Option<[f32; 4]>,
    viewer_viewport_px: Option<[f32; 4]>,
}

struct GridUiSnapshot {
    grid_headers: Vec<GridHeader>,
    visible_tiles: Vec<VisibleTile>,
    day_bands: Vec<DayBand>,
    day_spans: Vec<(i32, f32, f32)>,
    grid_visible_fraction: f32,
    grid_scroll_fraction: f32,
    grid_date_range: Option<(i32, i32)>,
    grid_scroll_pts: f32,
}

fn collect_grid_ui_snapshot(
    grid: &GridModel,
    items: &[SessionItem],
    snap: &LibrarySnapshot,
    edited_thumbs: Option<&EditedThumbStore>,
    show_original: bool,
    visible: bool,
) -> GridUiSnapshot {
    let mut grid_headers = Vec::new();
    let mut visible_tiles = Vec::new();
    let mut day_bands = Vec::new();
    let mut day_spans = Vec::new();
    let mut grid_visible_fraction = 1.0f32;
    if visible {
        grid.visible_headers_with_counts(|day, count, r| {
            grid_headers.push(GridHeader {
                day,
                count,
                rect: [r.x as f32, r.y as f32, r.w as f32, r.h as f32],
            });
        });
        let sel = grid.selection().clone();
        grid.visible_tiles(|index, r| {
            let aspect = items.get(index as usize).and_then(|it| {
                if !show_original
                    && let Some(ed) = edited_thumbs
                    && let Some(ed_aspect) = ed.aspect(it.key)
                {
                    return Some(ed_aspect);
                }
                snap.thumb_sizes
                    .get(&it.key)
                    .or_else(|| snap.thumb_sizes.get(&snap.master_file_key(it.key)))
                    .map(|&(tw, th)| tw as f32 / th.max(1) as f32)
            });
            visible_tiles.push(VisibleTile {
                index: index as usize,
                rect: [r.x as f32, r.y as f32, r.w as f32, r.h as f32],
                selected: sel.contains(index),
                aspect,
            });
        });
        day_bands = grid
            .day_counts()
            .into_iter()
            .map(|(day, count)| DayBand { day, count })
            .collect();
        day_spans = grid.day_spans();
        grid_visible_fraction = grid.visible_fraction() as f32;
    }
    let grid_scroll_fraction = grid.scroll_fraction() as f32;
    let grid_date_range = grid.items().first().zip(grid.items().last()).map(|(a, b)| (a.day, b.day));
    let grid_scroll_pts = grid.scroll() as f32;
    GridUiSnapshot {
        grid_headers,
        visible_tiles,
        day_bands,
        day_spans,
        grid_visible_fraction,
        grid_scroll_fraction,
        grid_date_range,
        grid_scroll_pts,
    }
}

fn magnifier_ui_to_request(m: ActiveMagnifierUi, ppp: f32) -> MagnifierRequest {
    MagnifierRequest {
        norm_pos: m.norm_pos,
        center_px: [m.center_pts[0] * ppp, m.center_pts[1] * ppp],
        radius_px: m.radius_pts * ppp,
        zoom: m.zoom,
        pixelated: matches!(m.kind, MagnifierKind::Eyedropper),
    }
}

fn viewport_px_rect(r: egui::Rect, ppp: f32) -> [f32; 4] {
    [r.min.x * ppp, r.min.y * ppp, r.width() * ppp, r.height() * ppp]
}

fn grid_tile_image_rect_px(
    win: &Win,
    idx: usize,
    snap: &LibrarySnapshot,
    edited_thumbs: Option<&EditedThumbStore>,
    grid_rect_pts: egui::Rect,
    ppp: f32,
) -> Option<[f32; 4]> {
    let grid = &win.grid;
    let items = &win.items;
    let show_original = win.ui.diagnostics.grid_show_original;
    let it = items.get(idx)?;
    if grid_rect_pts.width() < 1.0 || grid_rect_pts.height() < 1.0 || idx >= grid.items().len() {
        return None;
    }
    let rect = grid.layout().item_rect(idx as u32);
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let (ox, oy) = match grid.mode() {
        mirume_grid::Mode::Grid => (0.0, grid.scroll()),
        mirume_grid::Mode::Strip => (grid.scroll(), 0.0),
    };
    let tile = rect.w as f32;
    let aspect = (if !show_original
        && let Some(ed) = edited_thumbs
        && let Some(a) = ed.aspect(it.key)
    {
        Some(a)
    } else {
        snap.thumb_sizes
            .get(&it.key)
            .or_else(|| snap.thumb_sizes.get(&snap.master_file_key(it.key)))
            .map(|&(tw, th)| tw as f32 / th.max(1) as f32)
    })
    .unwrap_or_else(|| grid.items()[idx].aspect)
    .max(0.01);
    let caption_h = mirume_grid::caption_height(f64::from(tile)) as f32;
    let img_h_box = (tile - caption_h).max(16.0);
    let (w, h) = if tile / img_h_box <= aspect {
        (tile, tile / aspect)
    } else {
        (img_h_box * aspect, img_h_box)
    };
    let x = grid_rect_pts.min.x + (rect.x - ox) as f32 + (tile - w) * 0.5;
    let y = grid_rect_pts.min.y + (rect.y - oy) as f32 + (img_h_box - h) * 0.5;
    Some([x * ppp, y * ppp, w * ppp, h * ppp])
}

fn query_matches(label: &str, query: &str) -> bool {
    query.is_empty() || label.to_ascii_lowercase().contains(query)
}

fn folder_node_matches(node: &FolderNode, query: &str) -> bool {
    query_matches(&node.name, query) || node.children.iter().any(|c| folder_node_matches(c, query))
}

fn push_visible_folder_scopes(
    node: &FolderNode,
    query: &str,
    ancestor_matched: bool,
    expanded_folders: &HashSet<(i64, String)>,
    out: &mut Vec<SidebarScope>,
) {
    let self_matches = query_matches(&node.name, query);
    let child_matches = !query.is_empty() && node.children.iter().any(|c| folder_node_matches(c, query));
    if !query.is_empty() && !self_matches && !child_matches && !ancestor_matched {
        return;
    }
    out.push(SidebarScope::Folder {
        root_key: node.root_key,
        rel_prefix: node.rel_prefix.clone(),
    });
    let key = (node.root_key, node.rel_prefix.clone());
    let is_expanded = (!query.is_empty() && child_matches) || expanded_folders.contains(&key);
    if !node.children.is_empty() && is_expanded {
        for child in &node.children {
            push_visible_folder_scopes(child, query, ancestor_matched || self_matches, expanded_folders, out);
        }
    }
}

fn album_group_node_matches(
    sd: &mirume_ui::chrome::SidebarData,
    group: &AlbumGroupEntry,
    query: &str,
) -> bool {
    if query_matches(&group.name, query) {
        return true;
    }
    sd.smart_albums
        .iter()
        .any(|s| s.parent_key == Some(group.key) && query_matches(&s.name, query))
        || sd
            .albums
            .iter()
            .any(|a| a.parent_key == Some(group.key) && query_matches(&a.name, query))
        || sd
            .album_groups
            .iter()
            .any(|g| g.parent_key == Some(group.key) && album_group_node_matches(sd, g, query))
}

fn push_visible_album_group_scopes(
    sd: &mirume_ui::chrome::SidebarData,
    group: &AlbumGroupEntry,
    query: &str,
    ancestor_matched: bool,
    expanded_album_groups: &HashSet<i64>,
    out: &mut Vec<SidebarScope>,
) {
    let self_matches = query_matches(&group.name, query);
    let child_smarts: Vec<&SmartAlbumEntry> =
        sd.smart_albums.iter().filter(|s| s.parent_key == Some(group.key)).collect();
    let child_groups: Vec<&AlbumGroupEntry> =
        sd.album_groups.iter().filter(|g| g.parent_key == Some(group.key)).collect();
    let child_albums: Vec<&AlbumEntry> =
        sd.albums.iter().filter(|a| a.parent_key == Some(group.key)).collect();
    let any_child_matches = !query.is_empty()
        && (child_smarts.iter().any(|s| query_matches(&s.name, query))
            || child_albums.iter().any(|a| query_matches(&a.name, query))
            || child_groups.iter().any(|g| album_group_node_matches(sd, g, query)));
    if !query.is_empty() && !self_matches && !any_child_matches && !ancestor_matched {
        return;
    }
    let is_open = (!query.is_empty() && any_child_matches) || expanded_album_groups.contains(&group.key);
    if is_open {
        let matched = ancestor_matched || self_matches;
        for s in child_smarts {
            if query.is_empty() || matched || query_matches(&s.name, query) {
                out.push(SidebarScope::SmartAlbum(s.key));
            }
        }
        for sub in child_groups {
            push_visible_album_group_scopes(sd, sub, query, matched, expanded_album_groups, out);
        }
        for a in child_albums {
            if query.is_empty() || matched || query_matches(&a.name, query) {
                out.push(SidebarScope::Album(a.key));
            }
        }
    }
}

fn flatten_visible_sidebar_scopes(
    ui: &WindowUi,
    snap: &LibrarySnapshot,
    camera_cards: &[CameraCardUi],
) -> Vec<SidebarScope> {
    let sd = &snap.sidebar_data;
    let query = ui.sidebar_search.trim().to_ascii_lowercase();
    let mut out = vec![SidebarScope::AllMedia];

    for card in camera_cards {
        if query_matches(&card.name, &query) {
            out.push(SidebarScope::CameraCard(card.mount_path.clone()));
        }
    }

    for root in &sd.roots {
        let root_matches = query_matches(&root.name, &query);
        let any_child_matches = !query.is_empty() && root.folders.iter().any(|n| folder_node_matches(n, &query));
        if !root_matches && !any_child_matches {
            continue;
        }
        out.push(SidebarScope::Root(root.key));
        let key = (root.key, String::new());
        let is_expanded = (!query.is_empty() && any_child_matches) || ui.expanded_folders.contains(&key);
        if !root.folders.is_empty() && is_expanded {
            for child in &root.folders {
                push_visible_folder_scopes(child, &query, root_matches, &ui.expanded_folders, &mut out);
            }
        }
    }

    if sd.missing_count > 0 {
        out.push(SidebarScope::MissingFiles);
    }

    let group_keys: HashSet<i64> = sd.album_groups.iter().map(|g| g.key).collect();
    for smart in &sd.smart_albums {
        let is_top = smart.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
        if is_top && query_matches(&smart.name, &query) {
            out.push(SidebarScope::SmartAlbum(smart.key));
        }
    }
    for group in &sd.album_groups {
        let is_top = group.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
        if is_top {
            push_visible_album_group_scopes(sd, group, &query, false, &ui.expanded_album_groups, &mut out);
        }
    }
    for album in &sd.albums {
        let is_top = album.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
        if is_top && query_matches(&album.name, &query) {
            out.push(SidebarScope::Album(album.key));
        }
    }

    let show_immich = snap.immich_connected
        || !snap.immich_albums.is_empty()
        || snap.immich_all_count > 0
        || snap.immich_bin_count > 0;
    if show_immich {
        out.push(SidebarScope::ImmichAll);
        for album in &snap.immich_albums {
            if query_matches(&album.name, &query) {
                out.push(SidebarScope::ImmichAlbum(album.id.clone()));
            }
        }
        out.push(SidebarScope::ImmichBin);
    }

    for (model, _) in &sd.cameras {
        if query_matches(model, &query) {
            out.push(SidebarScope::Camera(model.clone()));
        }
    }
    if sd.unknown_camera_count > 0 {
        out.push(SidebarScope::UnknownCamera);
    }

    out.push(SidebarScope::Bin);
    out
}

// ---- Secondary multi-pane Grid/Viewer models & Triage undo stack ----------------

struct SecondaryGridPane {
    scope: SidebarScope,
    multi_scopes: Vec<SidebarScope>,
    filter: GridFilter,
    selected_key: Option<i64>,
    selected_keys: Vec<i64>,
    snapshot_rev: u64,
    items: Arc<[SessionItem]>,
    grid: GridModel,
    rail_roles_grid: Arc<HashMap<i64, CopyGroupRole>>,
    last_thumb_scroll: f64,
    thumb_scroll_dir: f64,
    anchor_restored: bool,
    cached_view: Option<Arc<mirume_grid::View>>,
}

struct SecondaryViewerPane {
    scope: SidebarScope,
    multi_scopes: Vec<SidebarScope>,
    filter: GridFilter,
    selected_key: Option<i64>,
    snapshot_rev: u64,
    recipe_hash: String,
    wb_dragging: bool,
    showing_jpeg_companion: bool,
    items: Arc<[SessionItem]>,
    viewer: ViewerModel,
    cached_view: Option<mirume_viewer::ViewerView>,
}

#[derive(Clone, Debug)]
struct TriageItemState {
    item_key: i64,
    rating: Option<u8>,
    is_rejected: bool,
    label: Option<String>,
    is_binned: bool,
}

#[derive(Clone, Debug)]
struct TriageBatchOp {
    before: Vec<TriageItemState>,
    after: Vec<TriageItemState>,
}

const MAX_TRIAGE_UNDO: usize = 64;

// ---- per-window state ------------------------------------------------------------

struct ChromeTarget {
    _texture: wgpu::Texture,
    view: Arc<wgpu::TextureView>,
    size: (u32, u32),
}

/// Commands that stay live while a modal sheet / confirmation is open.
/// Text-editing commands only count while a text field in the sheet has focus:
/// otherwise ⌘A/⌘Z/⌘C would act on the grid or edit history behind the sheet.
fn command_allowed_under_modal(id: CommandId, text_focus: bool) -> bool {
    match id {
        catalog::APP_QUIT
        | catalog::APP_SETTINGS
        | catalog::WINDOW_CLOSE
        | catalog::WINDOW_FULL_SCREEN
        | catalog::VIEW_SHORTCUTS
        | catalog::APP_ABOUT => true,
        catalog::EDIT_CUT
        | catalog::EDIT_COPY
        | catalog::EDIT_PASTE
        | catalog::EDIT_SELECT_ALL
        | catalog::EDIT_UNDO
        | catalog::EDIT_REDO => text_focus,
        _ => false,
    }
}

/// Dedicated single-instance native macOS Preferences / Settings window.
struct SettingsWin {
    window: Arc<Window>,
    renderer: WindowRenderer,
    ctx: egui::Context,
    state: egui_winit::State,
    egui: egui_wgpu::Renderer,
    chrome: Option<ChromeTarget>,
    ui: WindowUi,
    dirty: bool,
    next_repaint: Option<Instant>,
    last_ticket: u64,
    want_present: Arc<AtomicBool>,
    /// Events queued by menu-driven text-editing commands (⌘C/⌘X/⌘V/⌘A/⌘Z)
    /// while this window is key; drained into the next egui frame.
    injected: Vec<egui::Event>,
}

struct SelectedMeta {
    item_key: i64,
    db_revision: u64,
    exif: Option<FileMetadata>,
    note: Option<String>,
    tags: Vec<String>,
    snapshots: Vec<EditSnapshotRecord>,
    snapshot_entries: Vec<SnapshotEntry>,
    copies: Vec<VirtualCopyRecord>,
    copy_entries: Vec<CopyEntry>,
}

struct ActiveEdit {
    /// Grid/Viewer item key (`> 0` for master, `< 0` synthetic key for virtual copy tile).
    item_key: i64,
    /// Underlying SQLite `file.key` (`> 0`).
    file_key: i64,
    copy_id: Option<String>,
    recipe: EditRecipe,
    history: EditHistory,
}

struct Win {
    window: Arc<Window>,
    renderer: WindowRenderer,
    layer: LayerHandle,
    grid: GridModel,
    last_thumb_scroll: f64,
    thumb_scroll_dir: f64,
    viewer: ViewerModel,
    viewer_pointer_down: bool,
    viewer_pan_dragging: bool,
    extra_grids: HashMap<u64, SecondaryGridPane>,
    extra_viewers: HashMap<u64, SecondaryViewerPane>,
    marquee_base_selection: Option<(egui::Pos2, f64, GridSelection)>,
    edited_preview_tex: Option<(i64, egui::TextureHandle, [u32; 2])>,
    workspace: WorkspaceManager,
    /// Filtered & sorted view of `App::snapshot.items` shown in the active tab.
    items: Vec<SessionItem>,
    /// Cached copy-rail roles for `self.items`, recomputed only when `self.items` changes.
    visible_rail_roles: HashMap<i64, CopyRailRole>,
    visible_rail_roles_grid: Arc<HashMap<i64, CopyGroupRole>>,
    /// Last `App::snapshot_gen` synced into `self.ui.extra` (avoids cloning 100k-key sets per frame).
    last_synced_snapshot_gen: u64,
    /// When a debounced search refilter is due (see `SEARCH_DEBOUNCE`).
    filter_sync_due: Option<Instant>,
    /// Last `(predicate_json, db_revision)` requested for Smart Album live match count.
    smart_album_count_sig: Option<(String, u64)>,
    /// Avoids spawning redundant background face-detection jobs for the same item.
    portrait_probe_key: Option<i64>,
    selected: Option<usize>,
    /// True when `self.items` changed while the window was in Grid mode, deferring the
    /// O(N) `ViewerItem` `PathBuf` rebuild until Viewer or Split mode is entered.
    viewer_items_dirty: bool,
    video_player: Option<(i64, VideoPlayer)>,
    video_open_gen: u64,
    video_pending_key: Option<i64>,
    video_open_worker: VideoOpenWorker,
    db_writer: DbWriter,
    battery_saver: bool,
    last_max_fps: Option<Option<f32>>,
    video_muted: bool,
    video_volume: f32,
    log_profile: Option<LogProfile>,
    last_log_profile: Option<LogProfile>,
    compare: CompareChoice,
    surround_bg: SurroundBg,
    showing_jpeg_companion: bool,
    has_faces: bool,
    detected_face_count: usize,
    foreign_xmp: Option<ForeignXmpBannerUi>,
    foreign_xmp_checked_key: Option<i64>,
    active_brush_stroke_open: bool,
    active_look_profile: Option<(String, LookMatchReferenceProfile)>,
    external_masks: ExternalMaskProvider,
    edited_thumb_dirty: bool,
    last_grid_hist_sig: Option<(i64, String)>,
    pending_grid_hist_sig: Option<(i64, String)>,
    last_thumb_refresh_rev: u64,
    last_preview_dragging: bool,
    last_traffic_lights_alpha: f32,
    last_window_title: String,
    last_cursor_x_frac: f32,
    last_drag_cursor_pts: Option<[f32; 2]>,
    pane_rects_pts: Vec<(u64, PaneContentKind, egui::Rect)>,
    /// Last committed master/copy recipe awaiting the opt-in develop `.xmp` sidecar write.
    pending_xmp_edit: Option<(i64, Option<String>, EditRecipe)>,
    cached_multi_exif: Option<(Vec<i64>, u64, Option<MultiExifSummaryUi>)>,
    /// `EditHistory::step_labels()` cached per `EditHistory::revision()` (rebuilt only when a step is pushed).
    history_labels_cache: Option<(u64, std::rc::Rc<Vec<String>>)>,
    /// Cached metadata/notes/tags/snapshots/copies for the currently selected item.
    selected_meta: Option<SelectedMeta>,
    /// Active virtual copy ID for the selected item (`None` = Master).
    active_copy_id: Option<String>,
    /// Loaded edit state for `(item_key, file_key, active_copy_id)`.
    active_edit: Option<ActiveEdit>,
    /// Bounded egui texture cache for real thumbnails in the viewer filmstrip.
    filmstrip_thumbs: FilmstripThumbCache,
    /// Strictly lazy Develop preview manager (B&W styles, B&W film stocks, toning swatches, visible LUTs).
    look_previews: look_previews::LazyLookPreviewManager,
    /// Owned egui texture handle for the embedded Mirume app icon (About & Update dialogs).
    _app_icon_tex: Option<egui::TextureHandle>,
    /// True while the live viewer canvas is showing a non-destructive hover preview over a style/LUT card.
    hover_preview_active: bool,
    /// Content hash of the currently displayed hover preview (prevents redundant viewer set_recipe calls).
    last_hover_preview_hash: Option<String>,
    /// Pointer of the last rendered GPU histogram `Arc` (detects render-thread updates).
    last_histogram_ptr: usize,
    /// Last GPU-rendered oriented viewer image size (detects preview -> full RAW upgrades).
    last_viewer_image_size: Option<(u32, u32)>,
    content_rect_pts: Option<egui::Rect>,
    viewer_rect_pts: Option<egui::Rect>,
    last_grid_rect_pts: Option<egui::Rect>,
    pending_transition: Option<PendingModeTransition>,
    last_scope_anchor: SidebarScope,
    fs: Arc<dyn SourceFs>,
    companion_orientations: HashMap<PathBuf, u16>,
    ctx: egui::Context,
    state: egui_winit::State,
    egui: egui_wgpu::Renderer,
    chrome: Option<ChromeTarget>,
    ui: WindowUi,
    /// The chrome needs a new frame.
    dirty: bool,
    next_repaint: Option<Instant>,
    injected: Vec<egui::Event>,
    release_pointer: bool,
    surface_label: String,
    headroom: Option<f32>,
    fps: Option<f32>,
    fps_window: (Instant, u64),
    /// Main-thread milliseconds per chrome frame (for the benchmarks).
    chrome_ms: Vec<f32>,
    /// The last chrome update handed to the render thread.
    last_ticket: u64,
    /// Set while the main thread waits for `last_ticket` to be presented;
    /// the render thread then wakes the event loop.
    want_present: Arc<AtomicBool>,
}

impl Win {
    fn tab(&self) -> &WorkspaceTab {
        self.workspace.active_tab()
    }

    fn tab_mut(&mut self) -> &mut WorkspaceTab {
        self.workspace.active_tab_mut()
    }

    fn is_viewing(&self) -> bool {
        self.tab().viewing
    }

    fn is_split(&self) -> bool {
        self.tab().split || self.workspace.has_split()
    }

    fn sync_frame_rate(&mut self, battery_saver: bool) {
        self.battery_saver = battery_saver;
        let playing_video_fps = self.video_player.as_ref().and_then(|(_, vp)| {
            if !vp.is_playing() {
                return None;
            }
            vp.nominal_fps().map(|fps| fps * vp.shuttle_rate().abs().max(1.0))
        });
        let target = power::effective_max_fps(battery_saver, playing_video_fps);
        if self.last_max_fps != Some(target) {
            self.renderer.set_max_fps(target);
            self.last_max_fps = Some(target);
        }
    }

    /// Resolves the ordered list of multi-selected items for a locked/linked Viewer pane
    /// (`len() >= 2`), or returns an empty `Vec` when single-image mode applies.
    fn resolve_multi_viewer_items(&self, snap: &LibrarySnapshot, viewer_pid: u64) -> Vec<SessionItem> {
        let Some(grid_pid) = self.workspace.linked_grid_for_viewer(viewer_pid) else {
            return Vec::new();
        };
        let keys: Vec<i64> = if grid_pid == self.workspace.focused_pane_id {
            self.selected_file_keys()
        } else if let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid) {
            if !grid_tab.selected_keys.is_empty() {
                grid_tab.selected_keys.clone()
            } else {
                grid_tab.selected_key.into_iter().collect()
            }
        } else {
            Vec::new()
        };
        if keys.len() < 2 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(keys.len());
        let mut seen = HashSet::with_capacity(keys.len());
        for k in keys {
            if seen.insert(k)
                && let Some(it) = snap.items.iter().find(|it| it.key == k)
            {
                out.push(it.clone());
            }
        }
        if out.len() >= 2 { out } else { Vec::new() }
    }

    /// Returns `true` whenever ANY Viewer pane in this window is in locked multi-image mode
    /// (linked to a Grid pane with `>= 2` selected items).
    fn is_edit_mode_disabled(&self) -> bool {
        self.workspace.leaf_ids().into_iter().any(|pid| {
            let Some(grid_pid) = self.workspace.linked_grid_for_viewer(pid) else {
                return false;
            };
            if grid_pid == self.workspace.focused_pane_id {
                self.selected_file_keys().len() >= 2
            } else {
                self.workspace
                    .pane_active_tab(grid_pid)
                    .is_some_and(|(t, _)| t.selected_keys.len() >= 2)
            }
        })
    }

    /// Returns the number of multi-selected keys driving the focused Viewer pane (or `0`
    /// when the focused pane is not a linked Viewer).
    fn resolve_focused_multi_keys_len(&self) -> usize {
        let Some(grid_pid) = self.workspace.linked_grid_for_viewer(self.workspace.focused_pane_id) else {
            return 0;
        };
        if grid_pid == self.workspace.focused_pane_id {
            self.selected_file_keys().len()
        } else if let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid) {
            if !grid_tab.selected_keys.is_empty() {
                grid_tab.selected_keys.len()
            } else {
                usize::from(grid_tab.selected_key.is_some())
            }
        } else {
            0
        }
    }

    /// Returns `true` iff a live GPU Viewer (either the focused single-image Viewer or a
    /// linked secondary Viewer in split mode) is rendering the single selected image and
    /// therefore owns the shared histogram, pointer sample, and as-shot WB slots.
    fn uses_gpu_viewer_for_selected(&self) -> bool {
        if self.is_viewing() && self.selected.is_some() && self.resolve_focused_multi_keys_len() < 2 {
            return true;
        }
        if self.is_split()
            && !self.ui.focus_mode
            && !self.is_viewing()
            && self.selected.is_some()
            && self.workspace.pane_has_linked_viewer(self.workspace.focused_pane_id)
            && !self.is_edit_mode_disabled()
        {
            return true;
        }
        false
    }

    /// Canonical reset of all per-image transient state whenever the active selection key changes.
    fn on_selection_key_changed(&mut self, prev_key: Option<i64>, next_key: Option<i64>) {
        if prev_key == next_key {
            return;
        }
        self.active_copy_id = None;
        self.foreign_xmp = None;
        self.foreign_xmp_checked_key = None;
        self.portrait_probe_key = None;
        self.has_faces = false;
        self.detected_face_count = 0;
        self.active_brush_stroke_open = false;
        self.last_preview_dragging = false;
        self.ui.active_layer_idx = None;
        self.ui.active_component_idx = 0;
        self.ui.layer_component_selected = false;
        self.ui.selected_face_idx = None;
        self.ui.renaming_layer_idx = None;
        self.ui.show_mask_overlay = false;
        self.ui.color_range_preview = false;
        self.ui.overlay_tool = OverlayTool::None;
        self.viewer.set_crop_editing(false);
        if let Some((tex_key, _, _)) = &self.edited_preview_tex
            && Some(*tex_key) != next_key
        {
            self.edited_preview_tex = None;
        }
        self.layer.histogram_slot().set(None);
        self.layer.as_shot_wb_slot().set(None);
        self.layer.pointer_sample_slot().set(None);
        self.last_grid_hist_sig = None;
        self.pending_grid_hist_sig = None;
    }

    fn sync_items(&mut self, snap: &LibrarySnapshot) {
        self.filter_sync_due = None;
        self.sync_items_inner(snap, false);
    }

    /// Applies triage `patches` (already written into `snap`) to this window's items in place,
    /// without refiltering, when they cannot change which items the grid shows or their order.
    /// Returns `false` when a full [`Self::sync_items`] is needed instead.
    fn try_patch_triage_in_place(&mut self, snap: &LibrarySnapshot, patches: &[TriagePatch]) -> bool {
        // A big batch (e.g. rate everything) costs no more as a full pass.
        if patches.len() > 2048 {
            return false;
        }
        let tab = self.tab();
        let pred = ItemPredicate::new(&tab.scope, &tab.multi_scopes, &tab.filter);
        let index: Option<HashMap<i64, usize>> =
            (patches.len() > 8).then(|| self.items.iter().enumerate().map(|(i, it)| (it.key, i)).collect());
        let position = |key: i64| match &index {
            Some(map) => map.get(&key).copied(),
            None => self.items.iter().position(|it| it.key == key),
        };
        let mut updates: Vec<(usize, &SessionItem)> = Vec::with_capacity(patches.len());
        for p in patches {
            let Some(it) = snap.item_by_key(p.item_key) else { return false };
            let idx = position(p.item_key);
            if pred.passes(snap, it) != idx.is_some() {
                return false;
            }
            if let Some(i) = idx {
                if pred.sort_depends_on_rating() && self.items[i].rating != it.rating {
                    return false;
                }
                updates.push((i, it));
            }
        }
        for (i, it) in updates {
            let dst = &mut self.items[i];
            dst.rating = it.rating;
            dst.is_rejected = it.is_rejected;
            dst.label.clone_from(&it.label);
            dst.is_binned = it.is_binned;
        }
        self.dirty = true;
        true
    }

    fn sync_items_for_tab_switch(&mut self, snap: &LibrarySnapshot) {
        self.filter_sync_due = None;
        self.sync_items_inner(snap, true);
    }

    fn sync_items_inner(&mut self, snap: &LibrarySnapshot, use_tab_selection: bool) {
        let old_key = self.selected.and_then(|i| self.items.get(i)).map(|i| i.key);
        let target_key = if use_tab_selection {
            self.tab().selected_key
        } else {
            old_key.or_else(|| self.tab().selected_key)
        };
        let target_keys = self.tab().selected_keys.clone();

        let scope = self.tab().scope.clone();
        let multi_scopes = self.tab().multi_scopes.clone();
        let filter = self.tab().filter.clone();
        self.ui.search = filter.search.clone();

        let (filtered, grid_order) = filter_and_sort_items_multi(snap, &scope, &multi_scopes, &filter);
        self.items = filtered;
        self.visible_rail_roles = compute_visible_copy_rail_roles(snap, &self.items);
        self.visible_rail_roles_grid = Arc::new(
            self.visible_rail_roles
                .iter()
                .map(|(&k, role)| {
                    let r = match role {
                        CopyRailRole::Solo => CopyGroupRole::Solo,
                        CopyRailRole::Leading => CopyGroupRole::Leading,
                        CopyRailRole::Middle => CopyGroupRole::Middle,
                        CopyRailRole::Trailing => CopyGroupRole::Trailing,
                    };
                    (k, r)
                })
                .collect(),
        );
        self.ui.extra.copy_group_positions = self.visible_rail_roles.clone();

        let grid_items: Vec<GridItem> = self.items.iter().map(to_grid_item).collect();
        self.grid.set_group_by_day(filter.sort.groups_by_day());
        if self.grid.scroll() <= 0.5 && self.grid.place_anchor().is_none() {
            // Streaming scan batches keep a browser that sits at the top at the top.
            self.grid.set_place_anchor(Some(PlaceAnchor::Top));
        }
        self.grid.set_items(grid_items, grid_order);

        let key_set_opt: Option<HashSet<i64>> = (target_keys.len() > 2)
            .then(|| self.items.iter().map(|it| it.key).collect());
        let has_key = |k: i64| -> bool {
            match &key_set_opt {
                Some(set) => set.contains(&k),
                None => self.items.iter().any(|it| it.key == k),
            }
        };

        if use_tab_selection {
            let valid_target_key = target_key.filter(|&k| has_key(k));
            let valid_target_keys: Vec<i64> = target_keys
                .into_iter()
                .filter(|&k| has_key(k))
                .collect();
            if valid_target_key.is_some() || !valid_target_keys.is_empty() {
                apply_grid_selection(&mut self.grid, &self.items, valid_target_key, &valid_target_keys);
            } else {
                self.grid.clear_selection();
            }
            self.selected = valid_target_key
                .and_then(|k| self.items.iter().position(|it| it.key == k))
                .or_else(|| self.grid.focus().map(|i| i as usize).filter(|&i| i < self.items.len()));
        } else {
            self.selected = target_key.and_then(|k| self.items.iter().position(|it| it.key == k));
            if target_keys.len() >= 2 && self.grid.selection().count() <= 1 {
                let valid_saved: Vec<i64> = target_keys
                    .into_iter()
                    .filter(|&k| has_key(k))
                    .collect();
                if valid_saved.len() >= 2 {
                    apply_grid_selection(&mut self.grid, &self.items, target_key, &valid_saved);
                    if self.selected.is_none() {
                        self.selected = self.grid.focus().map(|i| i as usize);
                    }
                }
            }
        }
        if self.selected.is_none() && self.is_split() && !self.items.is_empty() {
            self.selected = Some(0);
            self.grid.select_single(Some(0));
        }
        if self.selected.is_none() {
            self.tab_mut().viewing = false;
        }
        let next_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        self.on_selection_key_changed(old_key, next_key);
        let sel_keys = self.selected_file_keys();
        self.tab_mut().selected_key = next_key;
        self.tab_mut().selected_keys = sel_keys.clone();
        self.workspace.sync_linked_selection(next_key, &sel_keys);
        if self.is_viewing() || self.is_split() || self.ui.force_viewer {
            self.rebuild_viewer_items(snap);
            self.viewer.set_current(self.selected);
        } else {
            self.viewer_items_dirty = true;
        }
        self.sync_video_player();
        self.dirty = true;
    }

    fn companion_jpeg_orientation(&mut self, snap: &LibrarySnapshot, jpg_path: &Path) -> Option<u16> {
        if let Some(orient) = snap.items.iter().find(|it| it.path == jpg_path).and_then(|it| it.orientation) {
            return Some(orient);
        }
        if let Some(&cached) = self.companion_orientations.get(jpg_path) {
            return Some(cached);
        }
        let orient = self
            .fs
            .open(jpg_path)
            .ok()
            .and_then(|mut f| {
                let mut buf = vec![0u8; 256 * 1024];
                let mut total = 0usize;
                while total < buf.len() {
                    match f.read(&mut buf[total..]) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => total += n,
                    }
                }
                buf.truncate(total);
                mirume_media::preview::jpeg_orientation(&buf)
            })
            .unwrap_or(1);
        self.companion_orientations.insert(jpg_path.to_path_buf(), orient);
        Some(orient)
    }

    fn viewer_item_for_session(
        &mut self,
        snap: &LibrarySnapshot,
        item: &SessionItem,
        use_companion: bool,
    ) -> ViewerItem {
        if use_companion && let Some(jpg) = snap.raw_to_jpeg_companion.get(&item.key) {
            let jpg_path = jpg.clone();
            let orientation = self.companion_jpeg_orientation(snap, &jpg_path);
            ViewerItem {
                id: item.key,
                path: jpg_path,
                kind: MediaKind::Image,
                orientation,
            }
        } else {
            to_viewer_item(item)
        }
    }

    fn rebuild_viewer_items(&mut self, snap: &LibrarySnapshot) {
        let active_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let items_snapshot = std::mem::take(&mut self.items);
        let showing_companion = self.showing_jpeg_companion;
        let viewer_items: Arc<Vec<ViewerItem>> = Arc::new(
            items_snapshot
                .iter()
                .map(|it| {
                    let use_companion = showing_companion && Some(it.key) == active_key;
                    self.viewer_item_for_session(snap, it, use_companion)
                })
                .collect(),
        );
        self.items = items_snapshot;
        self.viewer.set_items(viewer_items);
        self.viewer_items_dirty = false;
    }

    fn ensure_viewer_items(&mut self, snap: &LibrarySnapshot) {
        if self.viewer_items_dirty {
            self.rebuild_viewer_items(snap);
            self.viewer.set_current(self.selected);
        }
    }

    fn set_selected(&mut self, snap: &LibrarySnapshot, index: Option<usize>, reveal_grid: bool) {
        let next = index.filter(|&i| i < self.items.len());
        let prev_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let next_key = next.and_then(|i| self.items.get(i)).map(|it| it.key);
        self.on_selection_key_changed(prev_key, next_key);
        self.selected = next;
        if reveal_grid {
            self.grid.select_single(next.map(|i| i as u32));
        }
        let sel_keys = self.selected_file_keys();
        self.tab_mut().selected_key = next_key;
        self.tab_mut().selected_keys = sel_keys.clone();
        self.workspace.sync_linked_selection(next_key, &sel_keys);
        if prev_key != next_key && self.showing_jpeg_companion {
            if self.is_viewing() || self.is_split() || self.ui.force_viewer {
                self.rebuild_viewer_items(snap);
            } else {
                self.viewer_items_dirty = true;
            }
        }
        if self.selected.is_none() {
            self.tab_mut().viewing = false;
        }
        if !self.viewer_items_dirty {
            self.viewer.set_current(next);
        }
        self.sync_video_player();
        self.dirty = true;
    }

    fn selected_file_keys(&self) -> Vec<i64> {
        if self.is_viewing()
            && let Some(grid_pid) = self.workspace.linked_grid_for_viewer(self.workspace.focused_pane_id)
            && let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid)
            && grid_tab.selected_keys.len() >= 2
        {
            return grid_tab.selected_keys.clone();
        }
        let mut keys: Vec<i64> = self
            .grid
            .selection()
            .iter()
            .filter_map(|i| self.items.get(i as usize).map(|it| it.key))
            .collect();
        if keys.is_empty()
            && let Some(it) = self.selected.and_then(|i| self.items.get(i))
        {
            keys.push(it.key);
        }
        keys
    }

    fn selected_items_cloned(&self) -> Vec<SessionItem> {
        self.selected_items_cloned_capped(usize::MAX)
    }

    /// Like [`Self::selected_items_cloned`], capping the cloned items to `limit` for per-frame
    /// UI summaries so `⌘A` on 100k+ items never clones the whole library on every repaint.
    fn selected_items_cloned_capped(&self, limit: usize) -> Vec<SessionItem> {
        if self.is_viewing()
            && let Some(grid_pid) = self.workspace.linked_grid_for_viewer(self.workspace.focused_pane_id)
            && let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid)
            && grid_tab.selected_keys.len() >= 2
        {
            let grid_items = self.extra_grids.get(&grid_pid).map(|g| &*g.items);
            let want = grid_tab.selected_keys.len().min(limit);
            let mut out = Vec::with_capacity(want);
            if want <= 4 {
                for &k in grid_tab.selected_keys.iter().take(want) {
                    if let Some(it) = self
                        .items
                        .iter()
                        .find(|it| it.key == k)
                        .or_else(|| grid_items.and_then(|gi| gi.iter().find(|it| it.key == k)))
                    {
                        out.push(it.clone());
                    }
                }
            } else {
                let mut by_key: HashMap<i64, &SessionItem> = HashMap::with_capacity(self.items.len());
                if let Some(gi) = grid_items {
                    for it in gi {
                        by_key.entry(it.key).or_insert(it);
                    }
                }
                for it in &self.items {
                    by_key.insert(it.key, it);
                }
                for &k in grid_tab.selected_keys.iter().take(want) {
                    if let Some(it) = by_key.get(&k) {
                        out.push((*it).clone());
                    }
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
        let mut items: Vec<SessionItem> = self
            .grid
            .selection()
            .iter()
            .take(limit)
            .filter_map(|i| self.items.get(i as usize).cloned())
            .collect();
        if items.is_empty()
            && let Some(it) = self.selected.and_then(|i| self.items.get(i))
        {
            items.push(it.clone());
        }
        items
    }

    fn selected_count_and_bytes(&self) -> (usize, u64) {
        if self.is_viewing()
            && let Some(grid_pid) = self.workspace.linked_grid_for_viewer(self.workspace.focused_pane_id)
            && let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid)
            && grid_tab.selected_keys.len() >= 2
        {
            let items = self.selected_items_cloned();
            let bytes = items.iter().fold(0u64, |acc, it| acc.saturating_add(it.size));
            return (items.len(), bytes);
        }
        let mut count = 0usize;
        let mut bytes = 0u64;
        for idx in self.grid.selection().iter() {
            if let Some(it) = self.items.get(idx as usize) {
                count += 1;
                bytes = bytes.saturating_add(it.size);
            }
        }
        if count == 0
            && let Some(it) = self.selected.and_then(|i| self.items.get(i))
        {
            return (1, it.size);
        }
        (count, bytes)
    }

    fn sync_video_player(&mut self) {
        let viewer_active = self.is_viewing() || self.is_split();
        let target = viewer_active
            .then(|| self.selected.and_then(|i| self.items.get(i)))
            .flatten()
            .filter(|it| it.kind == MediaKind::Video);
        match target {
            Some(item) => {
                if self.video_player.as_ref().is_some_and(|(k, _)| *k == item.key)
                    || self.video_pending_key == Some(item.key)
                {
                    self.sync_frame_rate(self.battery_saver);
                    return;
                }
                // Reset clip-scoped LOG profile when switching clips so a previous clip's
                // LOG setting never leaks onto a Rec.709 or differently encoded clip.
                self.log_profile = None;
                self.viewer.set_log_profile(None);
                self.video_player = None;
                self.video_open_gen = self.video_open_gen.wrapping_add(1);
                let generation = self.video_open_gen;
                self.video_pending_key = Some(item.key);
                self.video_open_worker.submit(VideoOpenRequest {
                    window: self.window.id(),
                    generation,
                    item_key: item.key,
                    path: item.path.clone(),
                });
            }
            None => {
                self.video_open_gen = self.video_open_gen.wrapping_add(1);
                self.video_open_worker.cancel_window(self.window.id(), self.video_open_gen);
                self.video_pending_key = None;
                if self.video_player.take().is_some() {
                    self.viewer.set_video_source(None);
                }
            }
        }
        self.sync_frame_rate(self.battery_saver);
    }

    fn finish_video_open(&mut self, generation: u64, item_key: i64, path: &Path, reachable: bool) {
        if self.video_open_gen != generation || self.video_pending_key != Some(item_key) {
            return;
        }
        self.video_pending_key = None;
        let still_selected = (self.is_viewing() || self.is_split())
            && self
                .selected
                .and_then(|i| self.items.get(i))
                .is_some_and(|it| it.key == item_key && it.kind == MediaKind::Video);
        if !still_selected || !reachable {
            self.video_player = None;
            self.viewer.set_video_source(None);
            self.sync_frame_rate(self.battery_saver);
            return;
        }
        match VideoPlayer::open(path) {
            Ok(mut player) => {
                player.set_log_profile(self.log_profile);
                player.set_volume(self.video_volume);
                player.set_muted(self.video_muted);
                self.viewer.set_video_source(Some(player.frame_source()));
                self.video_player = Some((item_key, player));
            }
            Err(e) => {
                eprintln!("mirume: video open {}: {e}", path.display());
                self.video_player = None;
                self.viewer.set_video_source(None);
            }
        }
        self.sync_frame_rate(self.battery_saver);
        self.renderer.request_frame();
        self.dirty = true;
    }

    fn cycle_log_profile(&mut self) {
        const ORDER: &[Option<LogProfile>] = &[
            None,
            Some(LogProfile::AppleLog),
            Some(LogProfile::SonySLog3),
            Some(LogProfile::SonySLog3Cine),
            Some(LogProfile::PanasonicVLog),
            Some(LogProfile::CanonCLog3),
            Some(LogProfile::NikonNLog),
            Some(LogProfile::FujiFLog2),
            Some(LogProfile::DjiDLog),
        ];
        let pos = ORDER.iter().position(|p| *p == self.log_profile).unwrap_or(0);
        self.log_profile = ORDER[(pos + 1) % ORDER.len()];
        if let Some(p) = self.log_profile {
            self.last_log_profile = Some(p);
        }
        if let Some((_, p)) = &mut self.video_player {
            p.set_log_profile(self.log_profile);
        }
        self.viewer.set_log_profile(self.log_profile);
        self.dirty = true;
    }

    fn set_log_correction(&mut self, enabled: bool) {
        if enabled {
            let next = self.log_profile.or(self.last_log_profile).unwrap_or(LogProfile::AppleLog);
            self.log_profile = Some(next);
            self.last_log_profile = Some(next);
        } else {
            if let Some(prev) = self.log_profile {
                self.last_log_profile = Some(prev);
            }
            self.log_profile = None;
        }
        if let Some((_, p)) = &mut self.video_player {
            p.set_log_profile(self.log_profile);
        }
        self.viewer.set_log_profile(self.log_profile);
        self.dirty = true;
    }

    fn log_profile_label(&self) -> Option<&'static str> {
        Some(match self.log_profile? {
            LogProfile::AppleLog => "Apple Log",
            LogProfile::AppleLog2 => "Apple Log 2",
            LogProfile::SonySLog3 => "S-Log3",
            LogProfile::SonySLog3Cine => "S-Log3.Cine",
            LogProfile::SonySLog2 => "S-Log2",
            LogProfile::PanasonicVLog => "V-Log",
            LogProfile::CanonCLog3 => "C-Log3",
            LogProfile::DjiDLog => "D-Log",
            LogProfile::DjiDLogM => "D-Log M",
            LogProfile::NikonNLog => "N-Log",
            LogProfile::FujiFLog2 => "F-Log2",
            LogProfile::UserLut => "Custom LUT",
        })
    }

    fn step_selection(&mut self, snap: &LibrarySnapshot, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let last = self.items.len() as isize - 1;
        let next = match self.selected {
            None if delta >= 0 => 0,
            None => last,
            Some(i) => (i as isize + delta).clamp(0, last),
        };
        self.set_selected(snap, Some(next as usize), true);
    }

    fn desired_mode(&self, roots_empty: bool) -> ActiveMode {
        if self.ui.force_viewer {
            ActiveMode::TestPattern
        } else if roots_empty || self.items.is_empty() {
            ActiveMode::Empty
        } else if self.is_split() && !self.ui.focus_mode {
            ActiveMode::Split
        } else if self.is_viewing() && self.selected.is_some() {
            ActiveMode::Viewer
        } else {
            ActiveMode::Grid
        }
    }

    fn sync_selection_meta(&mut self, library: &Library, snap: &LibrarySnapshot) {
        let cur_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let rev = library.revision();
        if let Some(ik) = cur_key
            && let (_, Some(vc_cid), _) = snap.resolve_item_target(ik)
        {
            self.active_copy_id = Some(vc_cid.to_owned());
        }
        let up_to_date = match (&self.selected_meta, cur_key) {
            (None, None) => true,
            (Some(m), Some(k)) => m.item_key == k && m.db_revision == rev,
            _ => false,
        };
        if up_to_date {
            return;
        }
        self.selected_meta = cur_key.map(|item_key| {
            let (file_key, item_vc_cid, _) = snap.resolve_item_target(item_key);
            let exif = library.metadata(file_key).ok().flatten();
            let tags = library.user_tags(file_key).unwrap_or_default();
            let snapshots = library.edit_snapshots(file_key).unwrap_or_default();
            let snapshot_entries = snapshots
                .iter()
                .map(|s| SnapshotEntry { id: s.id.clone(), name: s.name.clone(), created_at: s.created_at })
                .collect();
            let copies = library.virtual_copies(file_key).unwrap_or_default();
            let copy_entries = copies
                .iter()
                .map(|c| CopyEntry { id: c.id.clone(), number: c.number, has_edit: c.edit_recipe.is_some() })
                .collect();
            let eff_cid = item_vc_cid.or(self.active_copy_id.as_deref());
            let note = if let Some(cid) = eff_cid {
                copies
                    .iter()
                    .find(|c| c.id == cid)
                    .and_then(|c| c.note.clone())
            } else {
                library.note(file_key).ok().flatten()
            };
            SelectedMeta {
                item_key,
                db_revision: rev,
                exif,
                note,
                tags,
                snapshots,
                snapshot_entries,
                copies,
                copy_entries,
            }
        });
        if let Some(copy_id) = &self.active_copy_id {
            let still_exists = self
                .selected_meta
                .as_ref()
                .is_some_and(|m| m.copies.iter().any(|c| c.id == *copy_id));
            if !still_exists {
                self.active_copy_id = None;
            }
        }
    }

    fn sync_edit_for_selection(
        &mut self,
        library: &Library,
        snap: &LibrarySnapshot,
        ai_cache: Option<&AiMaskCache>,
    ) -> bool {
        let cur_item = self.selected.and_then(|i| self.items.get(i)).cloned();
        let cur_key = cur_item.as_ref().map(|it| it.key);
        let eff_copy_id = cur_key.and_then(|ik| {
            let (_, vc_cid, _) = snap.resolve_item_target(ik);
            vc_cid.map(str::to_owned).or_else(|| self.active_copy_id.clone())
        });
        let same_target = match (&self.active_edit, cur_key) {
            (None, None) => true,
            (Some(e), Some(k)) => e.item_key == k && e.copy_id == eff_copy_id,
            _ => false,
        };
        if same_target {
            return false;
        }
        self.active_edit = cur_item.as_ref().map(|item| {
            let (file_key, _, _) = snap.resolve_item_target(item.key);
            let recipe = if let Some(cid) = &eff_copy_id {
                self.selected_meta
                    .as_ref()
                    .and_then(|m| m.copies.iter().find(|c| c.id == *cid))
                    .and_then(|c| c.edit_recipe.as_deref())
                    .and_then(|b| EditRecipe::from_json_bytes(b).ok())
                    .unwrap_or_default()
            } else {
                library
                    .file_edit(file_key)
                    .ok()
                    .flatten()
                    .and_then(|rec| EditRecipe::from_json_bytes(&rec.recipe).ok())
                    .unwrap_or_default()
            };
            let history = EditHistory::new(recipe.clone());
            ActiveEdit {
                item_key: item.key,
                file_key,
                copy_id: eff_copy_id.clone(),
                recipe,
                history,
            }
        });
        let recipe = self.active_edit.as_ref().map(|e| e.recipe.clone()).unwrap_or_default();
        self.external_masks = ExternalMaskProvider::default();
        self.detected_face_count = 0;
        self.has_faces = false;
        if let (Some(item), Some(cache)) = (cur_item.as_ref(), ai_cache) {
            let master_key = snap.master_file_key(item.key);
            let (prov, face_cnt) = rehydrate_cached_masks_for_recipe(
                cache,
                master_key,
                item.size,
                item.orientation,
                item.pixel_size,
                &recipe,
            );
            if let Some(cnt) = face_cnt {
                self.detected_face_count = cnt;
                self.has_faces = cnt > 0;
            }
            let has_any_mask = prov.subject.is_some()
                || prov.people.is_some()
                || !prov.selections.is_empty()
                || !prov.faces.is_empty();
            self.external_masks = prov;
            if has_any_mask || recipe_needs_external_masks(&recipe) {
                self.viewer.set_external_masks(Some(Arc::new(self.external_masks.clone())));
            } else {
                self.viewer.set_external_masks(None);
            }
        } else {
            self.viewer.set_external_masks(None);
        }
        self.viewer.set_recipe(recipe, false);
        self.last_grid_hist_sig = None;
        self.pending_grid_hist_sig = None;
        self.dirty = true;
        true
    }

    fn persist_edit(db_writer: &DbWriter, library: &Library, file_key: i64, copy_id: Option<&str>, recipe: &EditRecipe) {
        mark_own_write();
        let norm = recipe.normalized();
        let cid_owned = copy_id.map(str::to_owned);
        let payload = if norm.is_identity() {
            None
        } else {
            norm.canonical_json_bytes().ok().map(|b| (b, norm.content_hash()))
        };
        db_writer.submit(library, move |lib| {
            mark_own_write();
            if let Some(cid) = cid_owned.as_deref() {
                match payload.as_ref() {
                    Some((bytes, hash)) => {
                        let _ = lib.set_virtual_copy_edit(cid, Some(bytes), Some(hash));
                    }
                    None => {
                        let _ = lib.set_virtual_copy_edit(cid, None, None);
                    }
                }
            } else {
                match payload.as_ref() {
                    Some((bytes, hash)) => {
                        let _ = lib.set_file_edit(file_key, bytes, hash);
                    }
                    None => {
                        let _ = lib.delete_file_edit(file_key);
                    }
                }
            }
            mark_own_write();
        });
    }

    fn commit_recipe(&mut self, library: &Library, recipe: EditRecipe) -> Option<(i64, Option<String>, EditRecipe)> {
        if let Some(edit) = &mut self.active_edit {
            let norm = recipe.normalized();
            edit.history.push(norm.clone());
            edit.recipe = norm.clone();
            let fk = edit.file_key;
            let cid = edit.copy_id.clone();
            Win::persist_edit(&self.db_writer, library, fk, cid.as_deref(), &norm);
            self.edited_thumb_dirty = true;
            self.last_preview_dragging = false;
            self.hover_preview_active = false;
            self.last_hover_preview_hash = None;
            self.pending_grid_hist_sig = None;
            self.pending_xmp_edit = Some((fk, cid.clone(), norm.clone()));
            self.viewer.set_recipe(norm.clone(), false);
            self.dirty = true;
            return Some((fk, cid, norm));
        }
        None
    }

    fn undo_edit(&mut self, library: &Library) -> Option<(i64, Option<String>, EditRecipe)> {
        if let Some(edit) = &mut self.active_edit
            && let Some(prev) = edit.history.undo().cloned()
        {
            edit.recipe = prev.clone();
            let fk = edit.file_key;
            let cid = edit.copy_id.clone();
            Win::persist_edit(&self.db_writer, library, fk, cid.as_deref(), &prev);
            self.edited_thumb_dirty = true;
            self.last_preview_dragging = false;
            self.hover_preview_active = false;
            self.last_hover_preview_hash = None;
            self.pending_grid_hist_sig = None;
            self.pending_xmp_edit = Some((fk, cid.clone(), prev.clone()));
            self.viewer.set_recipe(prev.clone(), false);
            self.dirty = true;
            return Some((fk, cid, prev));
        }
        None
    }

    fn redo_edit(&mut self, library: &Library) -> Option<(i64, Option<String>, EditRecipe)> {
        if let Some(edit) = &mut self.active_edit
            && let Some(next) = edit.history.redo().cloned()
        {
            edit.recipe = next.clone();
            let fk = edit.file_key;
            let cid = edit.copy_id.clone();
            Win::persist_edit(&self.db_writer, library, fk, cid.as_deref(), &next);
            self.edited_thumb_dirty = true;
            self.last_preview_dragging = false;
            self.hover_preview_active = false;
            self.last_hover_preview_hash = None;
            self.pending_grid_hist_sig = None;
            self.pending_xmp_edit = Some((fk, cid.clone(), next.clone()));
            self.viewer.set_recipe(next.clone(), false);
            self.dirty = true;
            return Some((fk, cid, next));
        }
        None
    }

    fn jump_edit_history(&mut self, library: &Library, index: usize) -> Option<(i64, Option<String>, EditRecipe)> {
        if let Some(edit) = &mut self.active_edit
            && let Some(target) = edit.history.jump(index).cloned()
        {
            edit.recipe = target.clone();
            let fk = edit.file_key;
            let cid = edit.copy_id.clone();
            Win::persist_edit(&self.db_writer, library, fk, cid.as_deref(), &target);
            self.edited_thumb_dirty = true;
            self.last_preview_dragging = false;
            self.hover_preview_active = false;
            self.last_hover_preview_hash = None;
            self.pending_grid_hist_sig = None;
            self.pending_xmp_edit = Some((fk, cid.clone(), target.clone()));
            self.viewer.set_recipe(target.clone(), false);
            self.dirty = true;
            return Some((fk, cid, target));
        }
        None
    }

    fn set_compare(&mut self, choice: CompareChoice) {
        let clamped = match choice {
            CompareChoice::Split(p) => CompareChoice::Split(p.clamp(0.05, 0.95)),
            other => other,
        };
        self.compare = clamped;
        self.viewer.set_compare(to_viewer_compare(clamped));
        self.dirty = true;
    }

    fn set_surround_bg(&mut self, bg: SurroundBg) {
        self.surround_bg = bg;
        self.viewer.set_background(to_viewer_bg(bg));
        self.dirty = true;
    }

    fn open_export_sheet(&mut self) {
        let count = self.selected_file_keys().len().max(1);
        self.ui.multi_export_sheet.open = true;
        self.ui.multi_export_sheet.batch_count = count;
        self.ui.multi_export_sheet.status = None;
        if let Some(item) = self.selected.and_then(|i| self.items.get(i))
            && let Some(name) = item.path.file_name().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty())
        {
            self.ui.multi_export_sheet.sample_filename = name;
        }
        self.dirty = true;
    }

    /// Viewer viewport and image size in physical pixels, and the window scale.
    fn viewer_zoom_geometry(&self) -> Option<([f32; 2], [f32; 2], f32)> {
        let rect = self.viewer_rect_pts.or(self.content_rect_pts)?;
        let s = self.window.scale_factor() as f32;
        Some(([rect.width() * s, rect.height() * s], self.viewer_image_px(), s))
    }

    /// Two-finger double-tap (macOS smart zoom): toggles fit / 100 % at the
    /// pointer, eased, like Preview.
    fn smart_zoom_at_pointer(&mut self) {
        if !self.is_viewing() || self.ui.has_open_modal() || self.ui.blocks_commands() {
            return;
        }
        let (Some(rect), Some((vp, img, s))) = (self.viewer_rect_pts.or(self.content_rect_pts), self.viewer_zoom_geometry())
        else {
            return;
        };
        let pos = self.ctx.input(|i| i.pointer.latest_pos()).filter(|p| rect.contains(*p));
        let anchor = pos.map_or([vp[0] * 0.5, vp[1] * 0.5], |p| [(p.x - rect.min.x) * s, (p.y - rect.min.y) * s]);
        if self.ui.extra.reduce_motion {
            self.viewer.toggle_fit_or_actual(anchor, vp, img);
        } else {
            self.viewer.animate_toggle_fit_or_actual(anchor, vp, img, Instant::now());
        }
        self.dirty = true;
    }

    fn viewer_image_px(&self) -> [f32; 2] {
        // Prefer the exact GPU-rendered oriented texture dimensions from ViewerRenderer
        // so zoom, pan, and the Navigator viewport rect match on-screen pixels 1:1.
        if let Some((w, h)) = self.layer.active_viewer_image_size() {
            return [w as f32, h as f32];
        }
        if let Some(it) = self.selected.and_then(|i| self.items.get(i)) {
            if let Some((w, h)) = it.pixel_size
                && w > 0
                && h > 0
            {
                let rotated = matches!(it.orientation, Some(5..=8));
                return if rotated { [h as f32, w as f32] } else { [w as f32, h as f32] };
            }
            if let Some(&[tw, th]) = self.filmstrip_thumbs.sizes.get(&it.key)
                && tw > 0
                && th > 0
            {
                return [tw as f32, th as f32];
            }
        }
        [1616.0, 1080.0]
    }

    fn viewer_zoom_pct(&self) -> Option<u32> {
        match self.viewer.zoom() {
            ZoomMode::Fit => None,
            ZoomMode::Custom { scale, .. } => Some((scale * 100.0).round().max(1.0) as u32),
        }
    }

    #[cfg(target_os = "macos")]
    fn update_drag_cursor_from_macos(&mut self) -> Option<[f32; 2]> {
        let pt = mac::window_mouse_position_pts(&self.window)?;
        let scale = (self.window.scale_factor() as f32).max(1.0);
        let win_w_pts = (self.window.inner_size().width as f32 / scale).max(1.0);
        self.last_cursor_x_frac = (pt[0] / win_w_pts).clamp(0.0, 1.0);
        self.last_drag_cursor_pts = Some(pt);
        Some(pt)
    }

    fn pane_at_pointer(&self, want_kind: Option<PaneContentKind>) -> Option<u64> {
        if !self.workspace.has_split() || self.pane_rects_pts.len() < 2 {
            return None;
        }
        if let Some(ptr) = self.ctx.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
            && let Some(&(pid, kind, _)) = self.pane_rects_pts.iter().find(|(_, _, r)| r.contains(ptr))
            && want_kind.is_none_or(|wk| wk == kind)
        {
            return Some(pid);
        }
        if let Some(wk) = want_kind {
            let matching: Vec<u64> = self
                .pane_rects_pts
                .iter()
                .filter(|(_, k, _)| *k == wk)
                .map(|(pid, _, _)| *pid)
                .collect();
            if matching.len() == 1 {
                return Some(matching[0]);
            }
        }
        None
    }

    fn save_current_scroll_anchor(&mut self) {
        if let Some(anchor) = self.grid.place_anchor().or_else(|| self.grid.capture_anchor()) {
            self.tab_mut().save_scroll_anchor(anchor);
        }
    }

    fn restore_tab_scroll_anchor(&mut self, from_scope_switch: bool) {
        self.grid.clear_sticky();
        let anchor = if from_scope_switch {
            self.tab_mut().restore_scope_anchor()
        } else {
            self.tab()
                .scroll_anchor
                .map(Into::into)
                .or_else(|| self.tab_mut().restore_scope_anchor())
        };
        if let Some(a) = anchor {
            self.grid.set_place_anchor(Some(a));
        } else {
            self.grid.set_place_anchor(Some(PlaceAnchor::Top));
        }
    }

    fn queue_grid_to_viewer_transition(&mut self, snap: &LibrarySnapshot) {
        let Some(idx) = self.selected else { return };
        let Some(item_id) = self.items.get(idx).map(|it| it.key) else { return };
        let ppp = (self.window.scale_factor() as f32).max(1.0);
        let grid_rect = self.last_grid_rect_pts.or(self.content_rect_pts);
        let edited = self.layer.edited_thumbs();
        let from_rect_px = grid_rect.and_then(|r| {
            grid_tile_image_rect_px(self, idx, snap, Some(&edited), r, ppp)
        });
        let grid_viewport_px = grid_rect.map(|r| viewport_px_rect(r, ppp));
        self.pending_transition = Some(PendingModeTransition {
            direction: TransitionDirection::GridToViewer,
            item_id,
            item_index: idx,
            from_rect_px,
            grid_viewport_px,
            viewer_viewport_px: None,
        });
    }

    fn queue_viewer_to_grid_transition(&mut self, _snap: &LibrarySnapshot) {
        let Some(idx) = self.selected else { return };
        let Some(item_id) = self.items.get(idx).map(|it| it.key) else { return };
        let ppp = (self.window.scale_factor() as f32).max(1.0);
        let viewer_viewport_px = self.viewer_rect_pts.or(self.content_rect_pts).map(|r| viewport_px_rect(r, ppp));
        self.grid.reveal(idx as u32);
        self.pending_transition = Some(PendingModeTransition {
            direction: TransitionDirection::ViewerToGrid,
            item_id,
            item_index: idx,
            from_rect_px: None,
            grid_viewport_px: None,
            viewer_viewport_px,
        });
    }

    /// Centralized tab activation: cancels transitions, clears transient viewer/focus state,
    /// hydrates items & selection strictly from the active tab, and restores its scroll anchor.
    fn activate_current_tab(&mut self, snap: &LibrarySnapshot, from_scope_switch: bool) {
        self.pending_transition = None;
        self.layer.cancel_transition();
        self.ui.focus_mode = false;
        self.ui.overlay_tool = OverlayTool::None;
        self.active_brush_stroke_open = false;
        self.viewer.set_crop_editing(false);
        self.set_compare(CompareChoice::Off);
        self.viewer.set_fit();
        self.active_copy_id = None;
        self.sync_items_for_tab_switch(snap);
        self.ui.focus_area = if self.is_viewing() {
            KeyboardFocusArea::Viewer
        } else {
            KeyboardFocusArea::Grid
        };
        self.restore_tab_scroll_anchor(from_scope_switch);
    }

    /// Snapshots the currently focused Grid pane's live `GridModel` (selection, scroll, viewport)
    /// into `extra_grids` before switching focus to another pane.
    fn snapshot_focused_grid_to_extra(&mut self, snap: &LibrarySnapshot, snap_rev: u64) {
        if self.is_viewing() {
            return;
        }
        let old_pid = self.workspace.focused_pane_id;
        let cur_sel_keys = self.selected_file_keys();
        self.tab_mut().selected_keys = cur_sel_keys;
        let old_tab = self.tab().clone();
        let old_params = self.grid.params();
        let old_scroll = self.grid.scroll();
        let old_anchor = self.grid.place_anchor();
        let scale = self.window.scale_factor();
        let p_items = self.items.clone();
        let p_order = self.grid.order();
        let mut gm = GridModel::new(p_items.iter().map(to_grid_item).collect(), p_order, old_params, scale);
        gm.set_group_by_day(old_tab.filter.sort.groups_by_day());
        apply_grid_selection(&mut gm, &p_items, old_tab.selected_key, &old_tab.selected_keys);
        gm.set_scroll(old_scroll);
        gm.set_place_anchor(old_anchor);
        let rail_roles_grid = Arc::clone(&self.visible_rail_roles_grid);
        let _ = snap;
        self.extra_grids.insert(
            old_pid,
            SecondaryGridPane {
                scope: old_tab.scope,
                multi_scopes: old_tab.multi_scopes,
                filter: old_tab.filter,
                selected_key: old_tab.selected_key,
                selected_keys: old_tab.selected_keys,
                snapshot_rev: snap_rev,
                items: Arc::from(p_items),
                grid: gm,
                rail_roles_grid,
                last_thumb_scroll: old_scroll,
                thumb_scroll_dir: 1.0,
                anchor_restored: true,
                cached_view: None,
            },
        );
    }

    fn focus_pane_preserving_state(&mut self, snap: &LibrarySnapshot, snap_rev: u64, target_pane_id: u64) -> bool {
        if self.workspace.focused_pane_id == target_pane_id {
            return false;
        }
        self.save_current_scroll_anchor();
        let saved_sec_grid = self
            .extra_grids
            .remove(&target_pane_id)
            .map(|sec| (sec.grid.params(), sec.grid.scroll(), sec.grid.place_anchor()));
        self.snapshot_focused_grid_to_extra(snap, snap_rev);
        if !self.workspace.focus_pane(target_pane_id) {
            return false;
        }
        self.pending_transition = None;
        self.layer.cancel_transition();
        self.grid.clear_sticky();
        self.sync_items_for_tab_switch(snap);
        self.ui.focus_area = if self.is_viewing() {
            KeyboardFocusArea::Viewer
        } else {
            KeyboardFocusArea::Grid
        };
        if let Some((params, scroll, place_anchor)) = saved_sec_grid {
            let scale = self.window.scale_factor();
            self.grid.set_viewport(params.viewport_w, params.viewport_h, scale);
            self.grid.set_tile(params.tile);
            if let Some(a) = place_anchor {
                self.grid.set_place_anchor(Some(a));
            }
            self.grid.set_scroll(scroll);
        } else {
            self.restore_tab_scroll_anchor(false);
        }
        self.dirty = true;
        true
    }

    fn focus_pane_in_direction_preserving_state(
        &mut self,
        snap: &LibrarySnapshot,
        snap_rev: u64,
        dir: FocusDirection,
    ) -> bool {
        let old_pid = self.workspace.focused_pane_id;
        if !self.workspace.focus_pane_in_direction(dir) {
            return false;
        }
        let target_pid = self.workspace.focused_pane_id;
        self.workspace.focus_pane(old_pid);
        self.focus_pane_preserving_state(snap, snap_rev, target_pid)
    }

    fn focus_next_pane_preserving_state(&mut self, snap: &LibrarySnapshot, snap_rev: u64, backwards: bool) -> bool {
        let old_pid = self.workspace.focused_pane_id;
        if !self.workspace.focus_next_pane(backwards) {
            return false;
        }
        let target_pid = self.workspace.focused_pane_id;
        self.workspace.focus_pane(old_pid);
        self.focus_pane_preserving_state(snap, snap_rev, target_pid)
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_split_panes(
        &mut self,
        snap: &LibrarySnapshot,
        snap_rev: u64,
        library: &Library,
        ai_cache: &AiMaskCache,
        lut_resolver: &Arc<CombinedLutResolver>,
        edited_thumbs: &EditedThumbStore,
        ppp: f64,
        pane_rects: &[(u64, PaneContentKind, egui::Rect)],
        desired: ActiveMode,
        want_hist: bool,
    ) -> (HashMap<u64, Arc<mirume_grid::View>>, HashMap<u64, mirume_viewer::ViewerView>, bool) {
        let leaf_ids = self.workspace.leaf_ids();
        let focused_pid = self.workspace.focused_pane_id;
        if desired != ActiveMode::Split || leaf_ids.len() < 2 {
            self.extra_grids.clear();
            self.extra_viewers.clear();
            self.ui.extra.pane_snapshots.clear();
            return (HashMap::new(), HashMap::new(), false);
        }

        let active_pane_ids: HashSet<u64> = leaf_ids.iter().copied().collect();
        self.extra_grids
            .retain(|pid, _| active_pane_ids.contains(pid) && *pid != focused_pid);
        self.extra_viewers
            .retain(|pid, _| active_pane_ids.contains(pid) && *pid != focused_pid);
        self.ui
            .extra
            .pane_snapshots
            .retain(|pid, _| active_pane_ids.contains(pid) && *pid != focused_pid);

        let tile_sz = self.grid.params().tile;
        let show_orig = self.ui.diagnostics.grid_show_original;
        let paired_arc = Arc::clone(&snap.raw_jpg_paired_arc);
        let focused_item_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let focused_live_recipe = self.active_edit.as_ref().map(|e| (e.item_key, e.recipe.clone()));
        let focused_live_masks = self.active_edit.as_ref().map(|e| (e.item_key, self.external_masks.clone()));
        let showing_companion = self.showing_jpeg_companion;
        let surround_bg = self.surround_bg;
        let fallback_rect = self
            .content_rect_pts
            .unwrap_or_else(|| egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0)));

        let mut pane_grids: HashMap<u64, Arc<mirume_grid::View>> = HashMap::new();
        let mut pane_viewers: HashMap<u64, mirume_viewer::ViewerView> = HashMap::new();
        let mut any_changed = false;

        for pid in leaf_ids {
            if pid == focused_pid {
                continue;
            }
            let Some((pane_tab_ref, linked_peer)) = self.workspace.pane_active_tab(pid) else {
                continue;
            };
            let is_linked = linked_peer.is_some();
            let pane_tab = pane_tab_ref.clone();
            let pane_kind = pane_tab.pane_kind();
            let pane_rect = pane_rects
                .iter()
                .find(|(id, _, _)| *id == pid)
                .map(|(_, _, r)| *r)
                .unwrap_or(fallback_rect);

            match pane_kind {
                PaneContentKind::Grid => {
                    self.extra_viewers.remove(&pid);
                    let mut entry_newly_created = false;
                    let entry = self.extra_grids.entry(pid).or_insert_with(|| {
                        entry_newly_created = true;
                        let (p_items, p_order) = filter_and_sort_items_multi(
                            snap,
                            &pane_tab.scope,
                            &pane_tab.multi_scopes,
                            &pane_tab.filter,
                        );
                        let mut gm = GridModel::new(
                            p_items.iter().map(to_grid_item).collect(),
                            p_order,
                            Params {
                                viewport_w: pane_rect.width() as f64,
                                viewport_h: pane_rect.height() as f64,
                                tile: tile_sz,
                                ..Params::default()
                            },
                            ppp,
                        );
                        gm.set_group_by_day(pane_tab.filter.sort.groups_by_day());
                        apply_grid_selection(&mut gm, &p_items, pane_tab.selected_key, &pane_tab.selected_keys);
                        if let Some(anchor) = pane_tab.scroll_anchor {
                            gm.set_place_anchor(Some(anchor.into()));
                        } else {
                            gm.set_place_anchor(Some(PlaceAnchor::Top));
                        }
                        let rail_roles_grid = Arc::new(
                            compute_visible_copy_rail_roles(snap, &p_items)
                                .into_iter()
                                .map(|(k, role)| {
                                    let r = match role {
                                        CopyRailRole::Solo => CopyGroupRole::Solo,
                                        CopyRailRole::Leading => CopyGroupRole::Leading,
                                        CopyRailRole::Middle => CopyGroupRole::Middle,
                                        CopyRailRole::Trailing => CopyGroupRole::Trailing,
                                    };
                                    (k, r)
                                })
                                .collect(),
                        );
                        SecondaryGridPane {
                            scope: pane_tab.scope.clone(),
                            multi_scopes: pane_tab.multi_scopes.clone(),
                            filter: pane_tab.filter.clone(),
                            selected_key: pane_tab.selected_key,
                            selected_keys: pane_tab.selected_keys.clone(),
                            snapshot_rev: snap_rev,
                            items: Arc::from(p_items),
                            grid: gm,
                            rail_roles_grid,
                            last_thumb_scroll: 0.0,
                            thumb_scroll_dir: 1.0,
                            anchor_restored: true,
                            cached_view: None,
                        }
                    });
                    if entry_newly_created {
                        any_changed = true;
                    }
                    let before = (entry.grid.params(), entry.grid.scroll());
                    if entry.scope != pane_tab.scope
                        || entry.multi_scopes != pane_tab.multi_scopes
                        || entry.filter != pane_tab.filter
                        || entry.snapshot_rev != snap_rev
                    {
                        let (p_items, p_order) = filter_and_sort_items_multi(
                            snap,
                            &pane_tab.scope,
                            &pane_tab.multi_scopes,
                            &pane_tab.filter,
                        );
                        entry.grid.set_group_by_day(pane_tab.filter.sort.groups_by_day());
                        entry.grid.set_items(p_items.iter().map(to_grid_item).collect(), p_order);
                        entry.rail_roles_grid = Arc::new(
                            compute_visible_copy_rail_roles(snap, &p_items)
                                .into_iter()
                                .map(|(k, role)| {
                                    let r = match role {
                                        CopyRailRole::Solo => CopyGroupRole::Solo,
                                        CopyRailRole::Leading => CopyGroupRole::Leading,
                                        CopyRailRole::Middle => CopyGroupRole::Middle,
                                        CopyRailRole::Trailing => CopyGroupRole::Trailing,
                                    };
                                    (k, r)
                                })
                                .collect(),
                        );
                        entry.items = Arc::from(p_items);
                        entry.scope = pane_tab.scope.clone();
                        entry.multi_scopes = pane_tab.multi_scopes.clone();
                        entry.filter = pane_tab.filter.clone();
                        entry.snapshot_rev = snap_rev;
                        entry.selected_key = None;
                        entry.selected_keys.clear();
                        if !entry.anchor_restored
                            && let Some(anchor) = pane_tab.scroll_anchor
                        {
                            entry.grid.set_place_anchor(Some(anchor.into()));
                            entry.anchor_restored = true;
                        }
                        any_changed = true;
                    }
                    if entry.selected_key != pane_tab.selected_key || entry.selected_keys != pane_tab.selected_keys {
                        entry.selected_key = pane_tab.selected_key;
                        entry.selected_keys = pane_tab.selected_keys.clone();
                        apply_grid_selection(&mut entry.grid, &entry.items, pane_tab.selected_key, &pane_tab.selected_keys);
                        any_changed = true;
                    }
                    entry.grid.set_tile(tile_sz);
                    entry.grid.set_viewport(pane_rect.width() as f64, pane_rect.height() as f64, ppp);
                    entry.grid.set_show_original(show_orig);
                    entry.grid.set_paired_items_arc(Arc::clone(&paired_arc));
                    entry.grid.set_copy_rail_roles_arc(Arc::clone(&entry.rail_roles_grid));
                    if (entry.grid.params(), entry.grid.scroll()) != before {
                        any_changed = true;
                    }
                    if let Some(staged) = entry.grid.stage_view() {
                        entry.cached_view = Some(staged);
                    }
                    let view = entry
                        .cached_view
                        .clone()
                        .unwrap_or_else(|| Arc::new(entry.grid.view()));
                    pane_grids.insert(pid, view);

                    let gs = collect_grid_ui_snapshot(
                        &entry.grid,
                        &entry.items,
                        snap,
                        Some(edited_thumbs),
                        show_orig,
                        !entry.items.is_empty(),
                    );
                    let selected_index = entry
                        .selected_key
                        .and_then(|sk| entry.items.iter().position(|it| it.key == sk));
                    let mut selected_indices: Vec<usize> =
                        entry.grid.selection().iter().map(|i| i as usize).collect();
                    if selected_indices.is_empty()
                        && let Some(idx) = selected_index
                    {
                        selected_indices.push(idx);
                    }
                    let selected_count = selected_indices.len();
                    self.ui.extra.pane_snapshots.insert(
                        pid,
                        PaneSnapshotUi {
                            pane_id: pid,
                            scope: pane_tab.scope.clone(),
                            filter: pane_tab.filter.clone(),
                            items: Arc::clone(&entry.items),
                            total_items: entry.items.len(),
                            selected_index,
                            selected_count,
                            selected_indices,
                            multi_viewer_items: Vec::new(),
                            grid_headers: gs.grid_headers,
                            visible_tiles: gs.visible_tiles,
                            day_bands: gs.day_bands,
                            grid_tile: entry.grid.params().tile as f32,
                            grid_scroll_fraction: gs.grid_scroll_fraction,
                            grid_visible_fraction: gs.grid_visible_fraction,
                            grid_date_range: gs.grid_date_range,
                            day_spans: gs.day_spans,
                            viewer_zoom_pct: None,
                            compare: CompareChoice::Off,
                            log_label: None,
                            video_playing: None,
                            video_time: None,
                            showing_jpeg_companion: false,
                        },
                    );
                }
                PaneContentKind::Viewer => {
                    self.extra_grids.remove(&pid);
                    let target_key = if is_linked {
                        pane_tab.selected_key.or(focused_item_key)
                    } else {
                        pane_tab.selected_key
                    };
                    let multi_items = self.resolve_multi_viewer_items(snap, pid);
                    let (multi_gpu, multi_edited): (Vec<ViewerItem>, HashSet<i64>) = if multi_items.len() >= 2 {
                        let mut v_items = Vec::with_capacity(multi_items.len());
                        let mut edited = HashSet::new();
                        for it in &multi_items {
                            let use_comp = showing_companion && snap.raw_to_jpeg_companion.contains_key(&it.key);
                            v_items.push(self.viewer_item_for_session(snap, it, use_comp));
                            if it.has_edit {
                                edited.insert(it.key);
                            }
                        }
                        (v_items, edited)
                    } else {
                        (Vec::new(), HashSet::new())
                    };
                    let needs_init = !self.extra_viewers.contains_key(&pid);
                    if needs_init {
                        let mut vm = ViewerModel::new();
                        vm.set_lut_resolver(Some(Arc::clone(lut_resolver) as Arc<dyn LutResolver>));
                        vm.set_background(to_viewer_bg(surround_bg));
                        self.extra_viewers.insert(
                            pid,
                            SecondaryViewerPane {
                                scope: pane_tab.scope.clone(),
                                multi_scopes: pane_tab.multi_scopes.clone(),
                                filter: pane_tab.filter.clone(),
                                selected_key: None,
                                snapshot_rev: 0,
                                recipe_hash: String::new(),
                                wb_dragging: false,
                                showing_jpeg_companion: showing_companion,
                                items: Arc::from([]),
                                viewer: vm,
                                cached_view: None,
                            },
                        );
                        any_changed = true;
                    }

                    let need_items_refresh = {
                        let entry = &self.extra_viewers[&pid];
                        entry.scope != pane_tab.scope
                            || entry.multi_scopes != pane_tab.multi_scopes
                            || entry.filter != pane_tab.filter
                            || entry.snapshot_rev != snap_rev
                    };
                    if need_items_refresh {
                        let (p_items, _) = filter_and_sort_items_multi(
                            snap,
                            &pane_tab.scope,
                            &pane_tab.multi_scopes,
                            &pane_tab.filter,
                        );
                        if let Some(entry) = self.extra_viewers.get_mut(&pid) {
                            entry.scope = pane_tab.scope.clone();
                            entry.multi_scopes = pane_tab.multi_scopes.clone();
                            entry.filter = pane_tab.filter.clone();
                            entry.items = Arc::from(p_items);
                        }
                    }

                    let live_match = target_key
                        .and_then(|tk| focused_live_recipe.as_ref().filter(|(fk, _)| *fk == tk))
                        .map(|(_, r)| r.clone());
                    let desired_hash = live_match
                        .as_ref()
                        .map(EditRecipe::content_hash)
                        .unwrap_or_default();
                    let linked_to_focused_single = is_linked
                        && target_key.is_some()
                        && target_key == focused_item_key
                        && multi_items.len() < 2
                        && self.workspace.linked_grid_for_viewer(pid) == Some(focused_pid);
                    let desired_dragging = linked_to_focused_single && self.last_preview_dragging;

                    let need_viewer_update = {
                        let entry = &self.extra_viewers[&pid];
                        entry.selected_key != target_key
                            || entry.snapshot_rev != snap_rev
                            || entry.showing_jpeg_companion != showing_companion
                            || (live_match.is_some()
                                && (entry.recipe_hash != desired_hash || entry.wb_dragging != desired_dragging))
                    };

                    let mut v_item_override: Option<ViewerItem> = None;
                    let mut target_item_opt: Option<SessionItem> = None;
                    let mut active_companion = false;
                    if need_viewer_update
                        && let Some(tk) = target_key
                        && let Some(item) = snap.item_by_key(tk).cloned()
                    {
                        let use_comp = showing_companion && snap.raw_to_jpeg_companion.contains_key(&item.key);
                        active_companion = use_comp;
                        v_item_override = Some(self.viewer_item_for_session(snap, &item, use_comp));
                        target_item_opt = Some(item);
                    }

                    let ppp_f32 = ppp as f32;
                    let scroll_px = self.ui.viewer_multi_scroll_pts.get(&pid).copied().unwrap_or(0.0) * ppp_f32;
                    let live_diagnostics = ViewerDiagnostics {
                        focus_peaking: self.ui.diagnostics.focus_peaking,
                        focus_peaking_strength: self.ui.diagnostics.peaking_strength_f32(),
                        clipping_warning: self.ui.diagnostics.clipping_warnings,
                        active_zones_mask: self.ui.diagnostics.effective_zones_mask(),
                        pixel_grid: true,
                        loupe_enabled: self.ui.diagnostics.loupe_100,
                        loupe_size_px: 220.0 * ppp_f32,
                    };
                    let live_compare = to_viewer_compare(self.compare);
                    let live_active_layer = self.ui.active_layer_idx;
                    let (live_overlay_layer, live_overlay_style, live_overlay_alpha) =
                        resolve_gpu_mask_overlay(&self.ui);
                    let live_crop_editing = self.ui.overlay_tool == OverlayTool::Crop || self.ui.straighten_dragging;
                    let entry = self.extra_viewers.get_mut(&pid).expect("inserted above");
                    entry.viewer.set_background(to_viewer_bg(surround_bg));
                    entry.viewer.set_want_histogram(want_hist && linked_to_focused_single);
                    if linked_to_focused_single {
                        entry.viewer.set_diagnostics(live_diagnostics);
                        entry.viewer.set_compare(live_compare);
                        entry.viewer.set_active_layer_index(live_active_layer);
                        entry.viewer.set_mask_overlay_layer(live_overlay_layer);
                        entry.viewer.set_mask_overlay_style(live_overlay_style, live_overlay_alpha);
                        entry.viewer.set_crop_editing(live_crop_editing);
                    } else {
                        entry.viewer.set_diagnostics(ViewerDiagnostics::default());
                        entry.viewer.set_compare(CompareMode::Off);
                        entry.viewer.set_active_layer_index(None);
                        entry.viewer.set_mask_overlay_layer(None);
                        entry.viewer.set_crop_editing(false);
                    }
                    entry.viewer.set_multi_items(Arc::new(multi_gpu));
                    entry.viewer.set_multi_edited_ids(Arc::new(multi_edited));
                    entry.viewer.set_multi_layout_px(
                        MULTI_PAD_TOP_PTS * ppp_f32,
                        MULTI_PAD_BOTTOM_PTS * ppp_f32,
                        MULTI_PAD_SIDE_PTS * ppp_f32,
                        MULTI_GAP_PTS * ppp_f32,
                        MULTI_MIN_CELL_PTS * ppp_f32,
                    );
                    entry.viewer.set_multi_scroll_px(scroll_px);
                    if need_viewer_update {
                        entry.selected_key = target_key;
                        entry.snapshot_rev = snap_rev;
                        entry.showing_jpeg_companion = showing_companion;
                        entry.wb_dragging = desired_dragging;
                        if let (Some(tk), Some(item), Some(v_item)) =
                            (target_key, target_item_opt.as_ref(), v_item_override)
                        {
                            entry.viewer.set_items(Arc::new(vec![v_item]));
                            entry.viewer.set_current(Some(0));
                            let recipe = if let Some(r) = live_match {
                                r
                            } else {
                                let (mk, vc_cid, _) = snap.resolve_item_target(tk);
                                if let Some(cid) = vc_cid {
                                    library
                                        .virtual_copies(mk)
                                        .ok()
                                        .and_then(|vcs| vcs.into_iter().find(|c| c.id == cid))
                                        .and_then(|c| c.edit_recipe)
                                        .and_then(|b| EditRecipe::from_json_bytes(&b).ok())
                                        .unwrap_or_default()
                                } else {
                                    library
                                        .file_edit(mk)
                                        .ok()
                                        .flatten()
                                        .and_then(|rec| EditRecipe::from_json_bytes(&rec.recipe).ok())
                                        .unwrap_or_default()
                                }
                            };
                            entry.recipe_hash = recipe.content_hash();
                            if let Some((_, masks)) = focused_live_masks.as_ref().filter(|(fk, _)| *fk == tk) {
                                entry.viewer.set_external_masks(Some(Arc::new(masks.clone())));
                            } else if recipe_needs_external_masks(&recipe) {
                                let mk = snap.master_file_key(tk);
                                let (prov, _) = rehydrate_cached_masks_for_recipe(
                                    ai_cache,
                                    mk,
                                    item.size,
                                    item.orientation,
                                    item.pixel_size,
                                    &recipe,
                                );
                                entry.viewer.set_external_masks(Some(Arc::new(prov)));
                            } else {
                                entry.viewer.set_external_masks(None);
                            }
                            entry.viewer.set_recipe(recipe, desired_dragging);
                        } else {
                            entry.viewer.set_items(Arc::new(Vec::new()));
                            entry.viewer.set_current(None);
                        }
                    } else if let Some(tk) = target_key {
                        active_companion = showing_companion && snap.raw_to_jpeg_companion.contains_key(&tk);
                    }
                    if let Some(staged) = entry.viewer.stage_view() {
                        entry.cached_view = Some((*staged).clone());
                    }
                    let view = entry
                        .cached_view
                        .clone()
                        .unwrap_or_else(|| entry.viewer.view());
                    pane_viewers.insert(pid, view);

                    let selected_index = target_key.and_then(|tk| entry.items.iter().position(|it| it.key == tk));
                    let selected_indices: Vec<usize> = if multi_items.len() >= 2 {
                        multi_items
                            .iter()
                            .filter_map(|mi| entry.items.iter().position(|it| it.key == mi.key))
                            .collect()
                    } else {
                        selected_index.into_iter().collect()
                    };
                    let selected_count = if multi_items.len() >= 2 {
                        multi_items.len()
                    } else {
                        usize::from(selected_index.is_some())
                    };
                    let viewer_zoom_pct = match entry.viewer.zoom() {
                        ZoomMode::Fit => None,
                        ZoomMode::Custom { scale, .. } => Some((scale * 100.0).round().max(1.0) as u32),
                    };
                    self.ui.extra.pane_snapshots.insert(
                        pid,
                        PaneSnapshotUi {
                            pane_id: pid,
                            scope: pane_tab.scope.clone(),
                            filter: pane_tab.filter.clone(),
                            items: Arc::clone(&entry.items),
                            total_items: entry.items.len(),
                            selected_index,
                            selected_count,
                            selected_indices,
                            multi_viewer_items: multi_items,
                            grid_headers: Vec::new(),
                            visible_tiles: Vec::new(),
                            day_bands: Vec::new(),
                            grid_tile: tile_sz as f32,
                            grid_scroll_fraction: 0.0,
                            grid_visible_fraction: 1.0,
                            grid_date_range: None,
                            day_spans: Vec::new(),
                            viewer_zoom_pct,
                            compare: if linked_to_focused_single { self.compare } else { CompareChoice::Off },
                            log_label: None,
                            video_playing: None,
                            video_time: None,
                            showing_jpeg_companion: active_companion,
                        },
                    );
                }
            }
        }

        (pane_grids, pane_viewers, any_changed)
    }
}

// ---- the app ---------------------------------------------------------------------

type ImmichClientCache = Arc<Mutex<Option<(String, String, Arc<ImmichClient>)>>>;

struct App {
    args: Args,
    /// The device being created on a background thread at launch.
    gpu_init: Option<std::thread::JoinHandle<Result<Arc<GpuContext>, mirume_gpu::GpuError>>>,
    started: Instant,
    proxy: EventLoopProxy<UserEvent>,
    gpu: Option<Arc<GpuContext>>,
    windows: HashMap<WindowId, Win>,
    settings_window: Option<SettingsWin>,
    order: Vec<WindowId>,
    focused: Option<WindowId>,
    fs: Arc<dyn SourceFs>,
    gate: Arc<WriteGate>,
    library: Arc<Library>,
    thumbs: Arc<ThumbnailStore>,
    thumbs_path: Option<PathBuf>,
    viewport_thumbs: ViewportThumbService,
    last_viewport_demand_sig: Vec<(i64, u64, Option<u64>, u8)>,
    viewport_thumb_progress: Option<ViewportThumbProgress>,
    prefs_path: Option<PathBuf>,
    prefs: UiPrefs,
    prefs_last_saved: Instant,
    snapshot: LibrarySnapshot,
    snapshot_gen: u64,
    applied_snapshot_gen: u64,
    loading_initial_snapshot: bool,
    snapshot_worker: SnapshotWorker,
    /// Ordered background writer for UI SQLite writes (see [`DbWriter`]).
    db_writer: DbWriter,
    /// Single serialized background worker for all `.xmp` sidecar writes.
    xmp_writer: XmpWriterWorker,
    /// Debounced async background writer for `ui-prefs.json`.
    prefs_writer: PrefsWriter,
    /// Coalescing 1-slot worker for selection-change foreign-XMP and video-LOG probing.
    sel_probe_worker: SelectionProbeWorker,
    /// Coalescing 1-slot worker with generation cancellation for async video container pre-warm.
    video_open_worker: VideoOpenWorker,
    /// When to reload the library after a burst of our own culling or edit writes.
    own_write_reload_due: Option<Instant>,
    removing_roots: Arc<Mutex<HashSet<i64>>>,
    removing_roots_count: Arc<std::sync::atomic::AtomicUsize>,
    copied_recipe: Option<EditRecipe>,
    progress: Option<ProgressState>,
    session: Arc<Mutex<Session>>,
    session_handles: SessionHandles,
    team_sync: Arc<Mutex<TeamSync>>,
    session_cancel: SessionCancelHandle,
    registry: Arc<Registry<Session>>,
    busy: Arc<AtomicBool>,
    queued: Vec<(CommandId, Vec<String>)>,
    /// `--exec` commands waiting until the initial `--open` scan finishes.
    after_scan_exec: Vec<(CommandId, Vec<String>)>,
    /// `(window, path, copy_and_import_left_zone)`
    pending_drops: Vec<(Option<WindowId>, PathBuf, bool)>,
    tr: Tr,
    settings: Settings,
    system_look: SystemLook,
    look: SystemLook,
    palette: Palette,
    battery_saver: bool,
    last_power_check: Instant,
    fonts: (Option<Vec<u8>>, Option<Vec<u8>>),
    #[cfg(target_os = "macos")]
    menu: Option<mirume_ui::menu::MenuBar>,
    updater: updater::Updater,
    bench: Option<Bench>,
    first_present: bool,
    // Wave-3 shared view-model caches & background services
    film_luts_ui: Vec<FilmLutUi>,
    user_luts_ui: Vec<FilmLutUi>,
    user_luts_base_dir: Option<PathBuf>,
    film_lut_notes: HashMap<String, FilmLutNotesUi>,
    reference_looks_ui: Vec<ReferenceLookUi>,
    camera_cards_ui: Vec<CameraCardUi>,
    card_media_counts: HashMap<PathBuf, usize>,
    active_import_sources: HashMap<u64, PathBuf>,
    recent_projects: Vec<PathBuf>,
    project_name: Option<String>,
    project_path: Option<PathBuf>,
    active_project: Option<ActiveProjectScope>,
    team_claim: Option<TeamClaimBannerUi>,
    team_shared_roots: Vec<TeamSharedRootUi>,
    team_people: Vec<TeamPersonUi>,
    team_reviews: Vec<TeamReviewUi>,
    team_scope_claims: HashMap<String, String>,
    local_scope_claims: HashMap<String, String>,
    scanning_roots: HashSet<i64>,
    can_put_back_trash: bool,
    next_activity_id: u64,
    activities: Vec<ActivityEntryUi>,
    activity_cancellers: HashMap<u64, Arc<AtomicBool>>,
    last_team_sync: Instant,
    team_sync_in_flight: Arc<AtomicBool>,
    last_team_presence_key: Option<i64>,
    last_project_lock_refresh: Instant,
    last_immich_due_check: Instant,
    immich_sync_in_flight: Arc<AtomicBool>,
    db_changed_pending: Arc<AtomicBool>,
    immich_secrets: Arc<dyn SecretStore>,
    immich_remote_assets: Arc<RwLock<HashMap<i64, String>>>,
    immich_client_cache: ImmichClientCache,
    volume_watcher: VolumeWatcher,
    last_volume_poll: Instant,
    custom_luts: Arc<SharedLutResolver>,
    lut_resolver: Arc<CombinedLutResolver>,
    ai_cache: Arc<AiMaskCache>,
    live_thumb_worker: LiveThumbPreviewWorker,
    edited_thumb_pool: EditedThumbPool,
    /// `item_key -> seeded recipe_hash`; invalidated whenever a photo's recipe hash changes
    /// (e.g. via Team Sync or DB refresh) so edited grid thumbnails stay fresh.
    seeded_edited_thumbs: HashMap<i64, String>,
    /// `item_key -> latest requested recipe_hash` across both `LiveThumbPreviewWorker` and
    /// `EditedThumbPool`, so a late stale `EditedThumbReady` never overwrites a newer render.
    latest_requested_edited_hash: HashMap<i64, String>,
    triage_undo: VecDeque<TriageBatchOp>,
    triage_redo: VecDeque<TriageBatchOp>,
}

struct Bench {
    mode: BenchMode,
    record_at: Instant,
    end_at: Instant,
    recording: bool,
    cpu0: f64,
    presents0: u64,
    chrome0: usize,
    wall0: Instant,
    done: bool,
}

/// Startup stage timings, printed when `MIRUME_TRACE_STARTUP` is set.
fn trace(started: Instant, what: &str) {
    if std::env::var_os("MIRUME_TRACE_STARTUP").is_some() {
        eprintln!("trace {:7.1} ms  {what}", started.elapsed().as_secs_f64() * 1000.0);
    }
}

fn process_cpu_seconds() -> f64 {
    #[cfg(unix)]
    {
        // SAFETY: getrusage writes into the struct we pass.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            let t = |tv: libc::timeval| tv.tv_sec as f64 + tv.tv_usec as f64 / 1e6;
            return t(usage.ru_utime) + t(usage.ru_stime);
        }
    }
    0.0
}

fn pct(v: &mut [f32], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize] as f64
}

impl App {
    fn language(&self) -> Language {
        self.settings.language.unwrap_or_else(Language::from_system)
    }

    fn progress_text(&self) -> Option<String> {
        if self.loading_initial_snapshot {
            return Some("Opening library…".to_owned());
        }
        if let Some(p) = self.progress.as_ref() {
            return match p {
                ProgressState::Scanning => Some(self.tr.t("status-scanning")),
                ProgressState::Thumbnails { done, total } => Some(self.tr.t_args(
                    "status-thumbnails",
                    &[("done", (*done).into()), ("total", (*total).into())],
                )),
            };
        }
        self.viewport_thumb_progress.map(|p| {
            self.tr.t_args(
                "status-thumbnails",
                &[("done", p.done.into()), ("total", p.total.into())],
            )
        })
    }

    fn refresh_session_views(&mut self) {
        self.reference_looks_ui = build_reference_look_ui_list_from_handles(&self.session_handles);
        self.camera_cards_ui = build_camera_cards_ui_from_handles(&self.session_handles);
        for card in &mut self.camera_cards_ui {
            if let Some(&cnt) = self.card_media_counts.get(&card.mount_path) {
                card.media_count = cnt;
            }
        }
        if let Ok(s) = self.session.try_lock() {
            self.film_luts_ui = build_film_lut_ui_list(&s);
            if self.film_lut_notes.is_empty() {
                self.film_lut_notes = build_film_lut_notes(&s);
            }
            self.can_put_back_trash = s.can_put_back_trash();
            if let Some(info) = s.project_info() {
                self.project_name = Some(info.name);
                self.project_path = Some(info.path);
                self.active_project = Some(ActiveProjectScope {
                    roots: s.active_project_roots().unwrap_or_default(),
                    root_ids: s.active_project_root_ids().unwrap_or_default(),
                    member_file_keys: s.active_project_member_file_keys().unwrap_or_default(),
                });
            } else {
                self.project_name = None;
                self.project_path = None;
                self.active_project = None;
            }
            if !s.recent_projects().is_empty() {
                self.recent_projects = s.recent_projects().to_vec();
            }
        }

        // Populate Team shared roots, online peers, active review claims & scope claims
        // under the dedicated `team_sync` mutex (never contends with `Session` or scans).
        if self.snapshot.team_status.connected {
            if let Ok(ts) = self.team_sync.try_lock() {
                let st = ts.status();
                let self_author = self.snapshot.team_status.author.clone();
                let db_roots = self.library.roots().unwrap_or_default();

                self.team_shared_roots = st
                    .roots
                    .iter()
                    .map(|tr| TeamSharedRootUi {
                        id: tr.id.as_str().to_owned(),
                        label: tr.name.clone(),
                        local_path: tr.local_path.as_deref().map(PathBuf::from),
                    })
                    .collect();

                let mut team_id_to_local_rk: HashMap<String, (i64, String)> = HashMap::new();
                for tr in &st.roots {
                    if let Some(loc) = tr.local_path.as_deref() {
                        let loc_p = PathBuf::from(loc);
                        let loc_c = loc_p.canonicalize().unwrap_or(loc_p);
                        if let Some(dr) = db_roots.iter().find(|r| {
                            let rp = PathBuf::from(&r.path);
                            rp.canonicalize().unwrap_or(rp) == loc_c
                        }) {
                            let name = Path::new(&dr.path)
                                .file_name()
                                .map_or_else(|| tr.name.clone(), |n| n.to_string_lossy().into_owned());
                            team_id_to_local_rk.insert(tr.id.as_str().to_owned(), (dr.key, name));
                        }
                    }
                }

                let mut people = Vec::new();
                let mut seen_authors = HashSet::new();
                for p in &st.presences {
                    if !p.author.is_empty() && seen_authors.insert(p.author.clone()) {
                        let active_scope = st
                            .claims
                            .iter()
                            .find(|c| c.author == p.author)
                            .map(|c| {
                                if c.folder.is_empty() {
                                    team_id_to_local_rk
                                        .get(c.root.as_str())
                                        .map_or_else(|| c.root.as_str().to_owned(), |(_, n)| n.clone())
                                } else {
                                    c.folder.clone()
                                }
                            });
                        people.push(TeamPersonUi {
                            author: p.author.clone(),
                            active_scope,
                            online: true,
                        });
                    }
                }
                for m in &st.members {
                    if !m.author.is_empty() && seen_authors.insert(m.author.clone()) {
                        people.push(TeamPersonUi {
                            author: m.author.clone(),
                            active_scope: None,
                            online: m.author == self_author,
                        });
                    }
                }
                self.team_people = people;

                let mut reviews = Vec::new();
                let mut scope_claims = self.local_scope_claims.clone();
                for c in &st.claims {
                    let clean_rel = c.folder.trim_matches('/');
                    let (scope_key, scope_label) = match team_id_to_local_rk.get(c.root.as_str()) {
                        Some((rk, root_name)) => {
                            if clean_rel.is_empty() {
                                (format!("root:{rk}"), root_name.clone())
                            } else {
                                (format!("folder:{rk}:{clean_rel}"), format!("{root_name}/{clean_rel}"))
                            }
                        }
                        None => {
                            let r_label = st
                                .roots
                                .iter()
                                .find(|r| r.id == c.root)
                                .map_or_else(|| c.root.as_str().to_owned(), |r| r.name.clone());
                            if clean_rel.is_empty() {
                                (format!("teamroot:{}", c.root.as_str()), r_label)
                            } else {
                                (format!("teamroot:{}:{clean_rel}", c.root.as_str()), format!("{r_label}/{clean_rel}"))
                            }
                        }
                    };
                    scope_claims.insert(scope_key.clone(), c.author.clone());
                    reviews.push(TeamReviewUi {
                        scope_key,
                        scope_label,
                        claimed_by: c.author.clone(),
                        claimed_by_self: c.author == self_author,
                    });
                }
                for (sk, who) in &self.local_scope_claims {
                    if !reviews.iter().any(|r| &r.scope_key == sk) {
                        reviews.push(TeamReviewUi {
                            scope_key: sk.clone(),
                            scope_label: sk.clone(),
                            claimed_by: who.clone(),
                            claimed_by_self: *who == self_author,
                        });
                    }
                }
                self.team_reviews = reviews;
                self.team_scope_claims = scope_claims;
            }
        } else {
            self.team_shared_roots.clear();
            self.team_people.clear();
            self.team_reviews.clear();
            self.team_scope_claims.clear();
            self.local_scope_claims.clear();
        }
        self.team_claim = if self.snapshot.team_status.connected {
            let active_peers = self
                .team_people
                .iter()
                .filter(|p| p.online && !p.author.is_empty() && p.author != self.snapshot.team_status.author)
                .map(|p| p.author.clone())
                .collect();
            let first_review = self.team_reviews.first();
            let claimed_by = first_review
                .map(|r| r.claimed_by.clone())
                .or_else(|| self.team_claim.as_ref().and_then(|c| c.claimed_by.clone()));
            let claimed_by_self = first_review
                .map(|r| r.claimed_by_self)
                .unwrap_or_else(|| self.team_claim.as_ref().is_some_and(|c| c.claimed_by_self));
            let scope_label = first_review
                .map(|r| r.scope_label.clone())
                .unwrap_or_else(|| self.snapshot.team_status.team_name.clone());
            Some(TeamClaimBannerUi {
                scope_label,
                claimed_by,
                claimed_by_self,
                active_peers,
            })
        } else {
            None
        };
    }

    fn sync_immich_settings_into_ui(&self, ui: &mut WindowUi) {
        if let Some(acc) = primary_immich_account(&self.library) {
            ui.immich_settings.server_url = acc.server_url;
            ui.immich_settings.connected = self.snapshot.immich_connected;
            ui.immich_settings.asset_count = self.snapshot.immich_all_count;
            if let Ok(mappings) = self.library.immich_path_mappings(&acc.id) {
                ui.immich_settings.path_mappings = mappings
                    .into_iter()
                    .map(|m| (m.server_prefix, PathBuf::from(m.local_prefix)))
                    .collect();
            }
            ui.immich_settings.has_saved_key = lookup_immich_api_key(
                &*self.immich_secrets,
                &self.library,
                &acc.id,
                &ui.immich_settings.server_url,
            )
            .ok()
            .flatten()
            .is_some();
        }
    }

    fn begin_activity(&mut self, title: impl Into<String>, detail: impl Into<String>, cancellable: bool) -> (u64, Arc<AtomicBool>) {
        let id = self.next_activity_id;
        self.next_activity_id += 1;
        let token = cancel_token();
        self.activities.push(ActivityEntryUi {
            id,
            title: title.into(),
            detail: detail.into(),
            fraction: Some(0.0),
            cancellable,
            finished: false,
        });
        if self.activities.len() > 24 {
            let excess = self.activities.len() - 24;
            self.activities.drain(..excess);
        }
        if cancellable {
            self.activity_cancellers.insert(id, Arc::clone(&token));
        }
        self.mark_all_dirty();
        (id, token)
    }

    fn update_activity(
        &mut self,
        id: u64,
        title: Option<String>,
        detail: String,
        fraction: Option<f32>,
        finished: bool,
    ) {
        if let Some(entry) = self.activities.iter_mut().find(|e| e.id == id) {
            if let Some(t) = title {
                entry.title = t;
            }
            entry.detail = detail;
            entry.fraction = fraction;
            entry.finished = finished;
            if finished {
                entry.cancellable = false;
            }
        } else {
            self.activities.push(ActivityEntryUi {
                id,
                title: title.unwrap_or_else(|| "Task".to_owned()),
                detail,
                fraction,
                cancellable: !finished,
                finished,
            });
        }
        if finished {
            self.activity_cancellers.remove(&id);
        }
        self.mark_all_dirty();
    }

    fn any_window_uses_immich_scope(&self) -> bool {
        let is_immich = |s: &SidebarScope| {
            matches!(s, SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) | SidebarScope::ImmichBin)
        };
        self.windows.values().any(|win| {
            let tab = win.tab();
            is_immich(&tab.scope) || tab.multi_scopes.iter().any(is_immich)
        })
    }

    /// Queues a coalesced background `LibrarySnapshot` rebuild without blocking the UI thread.
    fn refresh_snapshot(&mut self, last_scan: Option<ScanStats>) {
        self.refresh_snapshot_selecting(last_scan, None);
    }

    fn refresh_snapshot_selecting(&mut self, last_scan: Option<ScanStats>, select_path: Option<PathBuf>) {
        self.refresh_session_views();
        let scan = last_scan.or_else(|| self.snapshot.last_scan.clone());
        let load_immich_remote = self.any_window_uses_immich_scope();
        self.snapshot_gen = self.snapshot_gen.wrapping_add(1);
        let excluded_roots = self
            .removing_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.snapshot_worker.submit(SnapshotRequest {
            generation: self.snapshot_gen,
            last_scan: scan,
            active_project: self.active_project.clone(),
            load_immich_remote,
            excluded_roots,
            select_path,
        });
    }

    /// Syncs every open window immediately after an in-memory mutation to `self.snapshot`
    /// (rating, binning, tagging, album update, optimistic root removal) without blocking on SQLite.
    fn sync_windows_from_current_snapshot(&mut self) {
        self.snapshot_gen = self.snapshot_gen.wrapping_add(1);
        self.applied_snapshot_gen = self.snapshot_gen;
        let vc_masters = self.snapshot.virtual_copy_masters();
        for win in self.windows.values_mut() {
            win.last_thumb_refresh_rev = win.last_thumb_refresh_rev.wrapping_add(1);
            win.pending_grid_hist_sig = None;
            win.layer.set_virtual_copy_masters(vc_masters.clone());
            win.sync_items(&self.snapshot);
        }
        self.sync_viewport_thumbnails(false);
    }

    /// Installs a completed background `LibrarySnapshot` on the main thread.
    fn apply_ready_snapshot(
        &mut self,
        generation: u64,
        snapshot: LibrarySnapshot,
        load_immich_remote: bool,
        select_path: Option<PathBuf>,
    ) {
        if generation < self.applied_snapshot_gen {
            return;
        }
        let was_loading_initial = std::mem::take(&mut self.loading_initial_snapshot);
        self.applied_snapshot_gen = generation;
        if was_loading_initial {
            logging::info(
                "app",
                format!(
                    "initial snapshot ready at +{:.3}s roots={} items={} immich_connected={} immich_assets={} immich_albums={}",
                    self.started.elapsed().as_secs_f64(),
                    snapshot.roots.len(),
                    snapshot.items.len(),
                    snapshot.immich_connected,
                    snapshot.immich_all_count,
                    snapshot.immich_albums.len()
                ),
            );
        }
        let prev_connected = self.snapshot.team_status.connected;
        self.snapshot = snapshot;
        // Invalidate `seeded_edited_thumbs` whenever a photo's recipe hash changed or was
        // cleared (e.g. by Team Sync or DB refresh) so stale edited thumbnails re-render.
        let mut stale_seeded: Vec<i64> = Vec::new();
        let mut cleared_edits: Vec<i64> = Vec::new();
        for (&item_key, seeded_hash) in &self.seeded_edited_thumbs {
            match self.snapshot.edit_recipe_hashes.get(&item_key) {
                Some(current_hash) if current_hash == seeded_hash => {}
                Some(_) => stale_seeded.push(item_key),
                None => {
                    stale_seeded.push(item_key);
                    cleared_edits.push(item_key);
                }
            }
        }
        for k in stale_seeded {
            self.seeded_edited_thumbs.remove(&k);
            self.latest_requested_edited_hash.remove(&k);
        }
        if !cleared_edits.is_empty() {
            let neutral_hash = EditRecipe::default().content_hash();
            for &k in &cleared_edits {
                self.latest_requested_edited_hash.insert(k, neutral_hash.clone());
            }
            for win in self.windows.values_mut() {
                let store = win.layer.edited_thumbs();
                for &k in &cleared_edits {
                    store.remove(k);
                    win.filmstrip_thumbs.invalidate(k);
                }
                win.layer.invalidate_thumb_ids(&cleared_edits);
            }
        }
        if load_immich_remote {
            let mut guard = self.immich_remote_assets.write().unwrap_or_else(|e| e.into_inner());
            *guard = self.snapshot.immich_remote_asset_ids.clone();
        }
        for root in &self.snapshot.roots {
            let _ = self.gate.protect(root);
        }
        if self.snapshot.team_status.connected != prev_connected || was_loading_initial {
            self.refresh_session_views();
        }
        let vc_masters = self.snapshot.virtual_copy_masters();
        for win in self.windows.values_mut() {
            win.last_thumb_refresh_rev = win.last_thumb_refresh_rev.wrapping_add(1);
            win.pending_grid_hist_sig = None;
            win.layer.set_virtual_copy_masters(vc_masters.clone());
            if was_loading_initial {
                win.sync_items_for_tab_switch(&self.snapshot);
            } else {
                win.sync_items(&self.snapshot);
            }
        }
        if let Some(path) = select_path
            && let Some(win) = self.focused.and_then(|f| self.windows.get_mut(&f))
            && let Some(idx) = win.items.iter().position(|it| it.path == path)
        {
            win.set_selected(&self.snapshot, Some(idx), true);
        }
        self.sync_viewport_thumbnails(was_loading_initial);
    }

    /// Reconciles Pass C thumbnail generation and edited-thumbnail seeding with
    /// the exact currently visible grid/filmstrip viewports (plus a tight
    /// look-ahead buffer in the scroll direction). Whenever the user scrolls,
    /// unstarted reads for the previous viewport are cancelled immediately.
    fn sync_viewport_thumbnails(&mut self, force: bool) {
        if self.args.bench.is_some() {
            return;
        }
        const MAX_AHEAD_THUMB_ITEMS: usize = 48;
        const SECONDARY_VISIBLE_PRIO: u8 = PRIORITY_VISIBLE - 20;
        const SECONDARY_AHEAD_PRIO: u8 = PRIORITY_AHEAD - 20;

        let root_paths: HashMap<i64, PathBuf> = self
            .snapshot
            .sidebar_data
            .roots
            .iter()
            .map(|r| (r.key, r.path.clone()))
            .collect();

        let mut win_ids: Vec<WindowId> = Vec::with_capacity(self.windows.len());
        if let Some(fid) = self.focused
            && self.windows.contains_key(&fid)
        {
            win_ids.push(fid);
        }
        for &wid in &self.order {
            if !win_ids.contains(&wid) && self.windows.contains_key(&wid) {
                win_ids.push(wid);
            }
        }

        let mut demands: Vec<ViewportThumbRequest> = Vec::new();
        let mut demand_pos: HashMap<i64, usize> = HashMap::new();
        let mut edited_to_seed: Vec<(i64, i64, bool)> = Vec::new();

        let push_item = |it: &SessionItem,
                         prio: u8,
                         snap: &LibrarySnapshot,
                         root_paths: &HashMap<i64, PathBuf>,
                         demands: &mut Vec<ViewportThumbRequest>,
                         demand_pos: &mut HashMap<i64, usize>,
                         seeded: &mut HashMap<i64, String>,
                         edited_to_seed: &mut Vec<(i64, i64, bool)>| {
            let master_key = snap.master_file_key(it.key);
            if snap.offline_roots.contains(&it.root_key)
                && !snap.immich_all_keys.contains(&master_key)
                && !snap.immich_bin_keys.contains(&master_key)
            {
                return;
            }
            if it.has_edit && snap.thumb_sizes.contains_key(&master_key) {
                let current_hash = snap.edit_recipe_hashes.get(&it.key).map(String::as_str).unwrap_or("");
                if seeded.get(&it.key).map(String::as_str) != Some(current_hash) {
                    seeded.insert(it.key, current_hash.to_owned());
                    edited_to_seed.push((it.key, master_key, it.kind == MediaKind::Raw));
                }
            }
            if let Some(&pos) = demand_pos.get(&master_key) {
                if prio > demands[pos].priority {
                    demands[pos].priority = prio;
                }
                return;
            }
            let root_path = root_paths
                .get(&it.root_key)
                .cloned()
                .or_else(|| it.path.parent().map(PathBuf::from))
                .unwrap_or_else(|| it.path.clone());
            demand_pos.insert(master_key, demands.len());
            demands.push(ViewportThumbRequest {
                job: ThumbJob {
                    key: master_key,
                    path: it.path.clone(),
                    kind: it.kind,
                    size: it.size,
                    modified: it.modified_secs,
                    orientation: it.orientation,
                },
                root_key: it.root_key,
                root_path,
                priority: prio,
            });
        };

        let collect_grid = |grid: &GridModel,
                            items: &[SessionItem],
                            last_scroll: &mut f64,
                            dir: &mut f64,
                            vis_prio: u8,
                            ahead_prio: u8,
                            snap: &LibrarySnapshot,
                            root_paths: &HashMap<i64, PathBuf>,
                            demands: &mut Vec<ViewportThumbRequest>,
                            demand_pos: &mut HashMap<i64, usize>,
                            seeded: &mut HashMap<i64, String>,
                            edited_to_seed: &mut Vec<(i64, i64, bool)>| {
            let layout = grid.layout();
            let len = layout.viewport_len();
            if len <= 1.0 || items.is_empty() {
                return;
            }
            let scroll = grid.scroll();
            let delta = scroll - *last_scroll;
            if delta.abs() > 0.5 {
                *dir = delta.signum();
            }
            *last_scroll = scroll;
            let (from, to) = (scroll, scroll + len);
            layout.visit(from, to, |p| {
                if let Placed::Tile { index, .. } = p
                    && let Some(it) = items.get(index as usize)
                {
                    push_item(it, vis_prio, snap, root_paths, demands, demand_pos, seeded, edited_to_seed);
                }
            });
            let ahead_len = (len * 0.5).max(layout.tile * 1.5);
            let (a0, a1) = if *dir >= 0.0 { (to, to + ahead_len) } else { ((from - ahead_len).max(0.0), from) };
            let mut ahead_indices = Vec::new();
            layout.visit(a0, a1, |p| {
                if let Placed::Tile { index, .. } = p {
                    ahead_indices.push(index);
                }
            });
            if *dir < 0.0 {
                ahead_indices.reverse();
            }
            for index in ahead_indices.into_iter().take(MAX_AHEAD_THUMB_ITEMS) {
                if let Some(it) = items.get(index as usize) {
                    push_item(it, ahead_prio, snap, root_paths, demands, demand_pos, seeded, edited_to_seed);
                }
            }
        };

        for (win_idx, wid) in win_ids.into_iter().enumerate() {
            let Some(win) = self.windows.get_mut(&wid) else { continue };
            let (vis_p, ahead_p) = if win_idx == 0 {
                (PRIORITY_VISIBLE, PRIORITY_AHEAD)
            } else {
                (SECONDARY_VISIBLE_PRIO, SECONDARY_AHEAD_PRIO)
            };
            let primary_grid_visible = !win.is_viewing() || win.tab().split;
            if primary_grid_visible {
                collect_grid(
                    &win.grid,
                    &win.items,
                    &mut win.last_thumb_scroll,
                    &mut win.thumb_scroll_dir,
                    vis_p,
                    ahead_p,
                    &self.snapshot,
                    &root_paths,
                    &mut demands,
                    &mut demand_pos,
                    &mut self.seeded_edited_thumbs,
                    &mut edited_to_seed,
                );
            }
            if win.workspace.has_split() {
                for sec in win.extra_grids.values_mut() {
                    collect_grid(
                        &sec.grid,
                        &sec.items,
                        &mut sec.last_thumb_scroll,
                        &mut sec.thumb_scroll_dir,
                        SECONDARY_VISIBLE_PRIO,
                        SECONDARY_AHEAD_PRIO,
                        &self.snapshot,
                        &root_paths,
                        &mut demands,
                        &mut demand_pos,
                        &mut self.seeded_edited_thumbs,
                        &mut edited_to_seed,
                    );
                }
            }
            let need_filmstrip = (win.is_viewing()
                && !win.ui.focus_mode
                && (win.ui.filmstrip_pinned || win.ui.filmstrip_peeked))
                || (win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && win.ui.navigator_open);
            if need_filmstrip && !win.items.is_empty() {
                let center = win.selected.unwrap_or(0).min(win.items.len() - 1);
                let start = center.saturating_sub(10);
                let end = (center + 14).min(win.items.len());
                let mut indices: Vec<usize> = (start..end).collect();
                indices.sort_by_key(|&i| i.abs_diff(center));
                for idx in indices {
                    let prio = if idx.abs_diff(center) <= 6 { vis_p } else { ahead_p };
                    push_item(
                        &win.items[idx],
                        prio,
                        &self.snapshot,
                        &root_paths,
                        &mut demands,
                        &mut demand_pos,
                        &mut self.seeded_edited_thumbs,
                        &mut edited_to_seed,
                    );
                }
            }
        }

        // Highest priority first while preserving visual/proximity order within each tier.
        demands.sort_by_key(|r| std::cmp::Reverse(r.priority));

        let sig: Vec<(i64, u64, Option<u64>, u8)> = demands
            .iter()
            .map(|r| (r.job.key, r.job.size, r.job.modified.map(f64::to_bits), r.priority))
            .collect();
        if force || sig != self.last_viewport_demand_sig {
            self.last_viewport_demand_sig = sig;
            self.viewport_thumbs.set_demand(demands);
        }

        for (item_key, master_key, is_raw) in edited_to_seed {
            let recipe = self.item_recipe(item_key);
            self.schedule_edited_thumb_with_context(item_key, master_key, recipe, None, is_raw, None, false);
        }
    }

    /// Imports a user `.cube` LUT, persists it under `UserLuts/` so it survives restarts,
    /// and points every viewer at the combined (bundled + user) resolver.
    fn import_user_lut(&mut self, path: &Path) -> Result<(String, String), String> {
        let res = persist_imported_user_lut(
            self.user_luts_base_dir.as_deref(),
            &self.gate,
            path,
            &self.custom_luts,
            &mut self.user_luts_ui,
        )?;
        for win in self.windows.values_mut() {
            win.viewer.set_lut_resolver(Some(Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>));
            win.dirty = true;
        }
        Ok(res)
    }

    /// Loads the persisted recipe for any grid item key (master file or synthetic virtual copy).
    fn item_recipe(&self, item_key: i64) -> EditRecipe {
        match self.snapshot.resolve_item_target(item_key) {
            (master_key, Some(cid), _) => self
                .library
                .virtual_copies(master_key)
                .ok()
                .and_then(|vcs| vcs.into_iter().find(|c| c.id == cid))
                .and_then(|c| c.edit_recipe)
                .and_then(|b| EditRecipe::from_json_bytes(&b).ok())
                .unwrap_or_default(),
            (master_key, None, _) => self
                .library
                .file_edit(master_key)
                .ok()
                .flatten()
                .and_then(|r| EditRecipe::from_json_bytes(&r.recipe).ok())
                .unwrap_or_default(),
        }
    }

    fn save_prefs_from_focused(&mut self, force: bool) {
        if self.prefs_path.is_none() || self.loading_initial_snapshot {
            return;
        }
        if !force && self.prefs_last_saved.elapsed() < Duration::from_millis(500) {
            return;
        }
        let target = self.focused.or_else(|| self.order.first().copied());
        let Some(win) = target.and_then(|id| self.windows.get_mut(&id)) else { return };
        win.save_current_scroll_anchor();
        win.ui.extra.showing_jpeg_companion = win.showing_jpeg_companion;
        let scale = win.window.scale_factor().max(1.0);
        let sz = win.window.inner_size();
        let win_size = (sz.width as f64 / scale, sz.height as f64 / scale);
        let tab = win.tab();
        let next = UiPrefs::capture_from(
            &win.ui,
            win.grid.params().tile as f32,
            tab.filter.sort,
            &tab.scope,
            win_size,
            self.settings,
        )
        .with_workspace(&win.workspace);
        if next != self.prefs {
            self.prefs = next.clone();
            self.prefs_writer.submit(next);
            self.prefs_last_saved = Instant::now();
        }
    }

    fn open_window(&mut self, event_loop: &ActiveEventLoop) {
        self.open_window_with_tab_at(event_loop, None, None);
    }

    fn open_window_with_tab(&mut self, event_loop: &ActiveEventLoop, custom_tab: Option<WorkspaceTab>) {
        self.open_window_with_tab_at(event_loop, custom_tab, None);
    }

    fn open_window_with_tab_at(
        &mut self,
        event_loop: &ActiveEventLoop,
        custom_tab: Option<WorkspaceTab>,
        logical_pos: Option<(i32, i32)>,
    ) -> Option<WindowId> {
        let n = self.order.len();
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("Mirume")
            .with_inner_size(winit::dpi::LogicalSize::new(self.prefs.window_width, self.prefs.window_height))
            .with_min_inner_size(winit::dpi::LogicalSize::new(780.0, 500.0))
            .with_visible(false);
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs
                .with_transparent(true)
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true);
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Some((rgba, w, h)) = decoded_app_icon()
                && let Ok(icon) = winit::window::Icon::from_rgba(rgba.clone(), w, h)
            {
                attrs = attrs.with_window_icon(Some(icon));
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = WindowAttributesExtWayland::with_name(attrs, updater::APP_ID, "mirume");
            attrs = WindowAttributesExtX11::with_name(attrs, "mirume", updater::APP_ID);
        }
        if let Some((lx, ly)) = logical_pos {
            attrs = attrs.with_position(winit::dpi::LogicalPosition::new(lx, ly));
        } else if let Some(prev) = self.focused.and_then(|id| self.windows.get(&id))
            && let Ok(pos) = prev.window.outer_position()
        {
            // Cascade new windows from the focused one, as AppKit does.
            let scale = prev.window.scale_factor();
            attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(
                pos.x + (28.0 * scale) as i32,
                pos.y + (28.0 * scale) as i32,
            ));
        }
        trace(self.started, "open_window");
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("mirume: cannot open a window: {e}");
                return None;
            }
        };
        trace(self.started, "window created");
        #[cfg(not(target_os = "macos"))]
        if self.windows.is_empty()
            && let Some(t) = window.theme()
        {
            self.system_look.dark = t == winit::window::Theme::Dark;
            self.look = self.effective_look();
            self.palette = Palette::new(self.look);
        }
        window.set_theme(match self.settings.appearance {
            Appearance::System => None,
            Appearance::Light => Some(winit::window::Theme::Light),
            Appearance::Dark => Some(winit::window::Theme::Dark),
        });
        if self.gpu.is_none()
            && let Some(init) = self.gpu_init.take()
        {
            match init.join() {
                Ok(Ok(gpu)) => self.gpu = Some(gpu),
                Ok(Err(e)) => eprintln!("mirume: background device: {e}"),
                Err(_) => eprintln!("mirume: background device panicked"),
            }
            trace(self.started, "device joined");
        }
        if let Some(gpu) = &self.gpu
            && let Ok(surface) = gpu.create_surface(window.clone())
            && !gpu.supports(&surface)
        {
            drop(surface);
            self.gpu = None;
        }
        let (gpu, surface) = match &self.gpu {
            Some(gpu) => match gpu.create_surface(window.clone()) {
                Ok(s) => (gpu.clone(), s),
                Err(e) => {
                    eprintln!("mirume: {e}");
                    return None;
                }
            },
            None => match GpuContext::new(window.clone()) {
                Ok((gpu, s)) => {
                    self.gpu = Some(gpu.clone());
                    (gpu, s)
                }
                Err(e) => {
                    eprintln!("mirume: {e}");
                    event_loop.exit();
                    return None;
                }
            },
        };
        trace(self.started, "window + gpu");
        let size = window.inner_size();
        let scale = window.scale_factor();
        let is_first_main_window = custom_tab.is_none() && self.order.is_empty();
        let workspace = match custom_tab {
            Some(mut t) => {
                t.id = 1;
                WorkspaceManager::new(t)
            }
            None => {
                if is_first_main_window && let Some(persisted) = &self.prefs.persisted_workspace {
                    WorkspaceManager::from_persisted(persisted)
                } else if is_first_main_window && let Some(tree) = &self.prefs.workspace_tree {
                    let mut ws = WorkspaceManager::from_tree_ui(tree);
                    let default_sort = self.prefs.sort_mode();
                    ws.for_each_tab_mut(|tab| {
                        tab.filter.sort = default_sort;
                    });
                    ws
                } else {
                    let mut t = WorkspaceTab::new(1, self.prefs.sidebar_scope());
                    t.filter.sort = self.prefs.sort_mode();
                    WorkspaceManager::new(t)
                }
            }
        };
        let initial_tab = workspace.active_tab().clone();
        let (initial_items, initial_order) = filter_and_sort_items_multi(
            &self.snapshot,
            &initial_tab.scope,
            &initial_tab.multi_scopes,
            &initial_tab.filter,
        );
        let initial_selected = initial_tab
            .selected_key
            .and_then(|k| initial_items.iter().position(|it| it.key == k));
        let mut grid = GridModel::new(
            initial_items.iter().map(to_grid_item).collect(),
            initial_order,
            Params {
                viewport_w: size.width as f64 / scale,
                viewport_h: size.height as f64 / scale,
                tile: f64::from(self.prefs.grid_tile.clamp(64.0, 320.0)),
                ..Params::default()
            },
            scale,
        );
        grid.set_group_by_day(initial_tab.filter.sort.groups_by_day());
        if let Some(idx) = initial_selected {
            grid.select_single(Some(idx as u32));
        }
        if let Some(anchor) = initial_tab
            .scroll_anchor
            .map(Into::into)
            .or_else(|| is_first_main_window.then_some(self.prefs.last_scroll_anchor).flatten().map(Into::into))
        {
            grid.set_place_anchor(Some(anchor));
        } else {
            grid.set_place_anchor(Some(PlaceAnchor::Top));
        }
        grid.publish();
        let initial_mode = if self.args.test_image {
            ActiveMode::TestPattern
        } else if self.snapshot.roots.is_empty() || initial_items.is_empty() {
            ActiveMode::Empty
        } else if workspace.has_split() || initial_tab.split {
            ActiveMode::Split
        } else if initial_tab.viewing && initial_selected.is_some() {
            ActiveMode::Viewer
        } else {
            ActiveMode::Grid
        };
        let mut viewer = ViewerModel::new();
        viewer.set_background(to_viewer_bg(self.settings.default_surround_bg));
        let viewer_initially_open = matches!(initial_mode, ActiveMode::Viewer | ActiveMode::Split);
        let viewer_items_dirty = if viewer_initially_open {
            viewer.set_items(Arc::new(initial_items.iter().map(to_viewer_item).collect()));
            viewer.set_current(initial_selected);
            false
        } else {
            !initial_items.is_empty()
        };
        viewer.publish();

        let layer_handle = LayerHandle::new(initial_mode);
        #[cfg(target_os = "macos")]
        layer_handle.set_reduce_motion(mac::reduce_motion());
        layer_handle.set_virtual_copy_masters(self.snapshot.virtual_copy_masters());
        let layer_cfg = ContentConfig {
            handle: layer_handle.clone(),
            grid_slot: grid.view_slot(),
            viewer_slot: viewer.view_slot(),
            fs: Arc::clone(&self.fs),
            scheduler: Arc::clone(&self.session_handles.scheduler),
            thumbs: Arc::clone(&self.thumbs),
            thumbs_path: self.thumbs_path.clone(),
            test_pattern: self.args.test_image.then(|| {
                let animate = self.settings.animate || self.args.bench == Some(BenchMode::Pacing);
                let pattern_size = if self.args.bench.is_some() { TestPattern::SPIKE_SIZE } else { (4096, 2732) };
                (pattern_size, animate)
            }),
            grid_colors: GridColors::for_appearance(self.look.dark, self.look.accent),
        };

        let options = SurfaceOptions { hdr: !self.args.sdr, present_mode: wgpu::PresentMode::Fifo };
        let renderer = match WindowRenderer::new(
            gpu.clone(),
            surface,
            (size.width, size.height),
            options,
            move |gpu, format, _| Box::new(ContentLayer::new(gpu, format, layer_cfg)),
            &n.to_string(),
        ) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("mirume: {e}");
                return None;
            }
        };
        trace(self.started, "renderer + layer");
        let want_present = Arc::new(AtomicBool::new(false));
        {
            let proxy = self.proxy.clone();
            let first_window = self.order.is_empty();
            let want = want_present.clone();
            renderer.set_present_hook(move |n| {
                if n == 1 && first_window {
                    let _ = proxy.send_event(UserEvent::FirstPresent);
                }
                if want.swap(false, Ordering::AcqRel) {
                    let _ = proxy.send_event(UserEvent::Presented);
                }
            });
        }
        let surface_label = match renderer.format() {
            wgpu::TextureFormat::Rgba16Float if renderer.extended() => "16-bit float · EDR".to_owned(),
            other => format!("{other:?} · SDR"),
        };

        let ctx = egui::Context::default();
        theme::install_fonts(&ctx, SystemFonts { proportional: self.fonts.0.clone(), monospace: self.fonts.1.clone() });
        theme::apply(&ctx, &self.palette);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        trace(self.started, "egui context + fonts");
        let mut state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        // VoiceOver: the adapter must exist before the window is shown.
        state.init_accesskit(event_loop, &window, self.proxy.clone());
        let egui = egui_wgpu::Renderer::new(&gpu.device, CHROME_FORMAT, egui_wgpu::RendererOptions::default());
        let app_icon_tex = decoded_app_icon().map(|(rgba, w, h)| {
            let color_img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            ctx.load_texture("mirume-app-icon", color_img, egui::TextureOptions::LINEAR)
        });
        let mut ui = WindowUi {
            force_viewer: self.args.test_image,
            animate_overlay: self.args.chrome_anim,
            app_icon: app_icon_tex.as_ref().map(egui::TextureHandle::id),
            ..WindowUi::default()
        };
        self.prefs.apply_to_ui(&mut ui);
        trace(self.started, "egui state + renderer");
        window.set_visible(true);
        window.focus_window();
        trace(self.started, "visible");
        #[cfg(target_os = "macos")]
        {
            if (self.args.bench.is_some() || std::env::var_os("MIRUME_TRACE").is_some())
                && let Some(n) = mac::window_number(&window)
            {
                eprintln!("window_number {n}");
            }
            if let Some(screen) = self.args.screen.as_deref() {
                mac::place_on_screen(&window, screen != "sdr");
            }
            if std::env::var_os("MIRUME_NO_TOOLBAR").is_none() {
                mac::install_unified_toolbar(&window);
            }
            if std::env::var_os("MIRUME_NO_VIBRANCY").is_none() {
                mac::install_window_vibrancy(&window, self.settings.liquid_glass_transparency);
            }
            if std::env::var_os("MIRUME_PROBE_HITTEST").is_some() {
                mac::probe_hit_test(&window);
            }
        }
        let id = window.id();
        let mut viewer = viewer;
        viewer.set_lut_resolver(Some(Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>));
        let mut win = Win {
            window,
            renderer,
            layer: layer_handle,
            grid,
            last_thumb_scroll: 0.0,
            thumb_scroll_dir: 1.0,
            viewer,
            viewer_pointer_down: false,
            viewer_pan_dragging: false,
            extra_grids: HashMap::new(),
            extra_viewers: HashMap::new(),
            marquee_base_selection: None,
            edited_preview_tex: None,
            workspace,
            items: initial_items,
            visible_rail_roles: HashMap::new(),
            visible_rail_roles_grid: Arc::new(HashMap::new()),
            last_synced_snapshot_gen: 0,
            filter_sync_due: None,
            smart_album_count_sig: None,
            portrait_probe_key: None,
            selected: initial_selected,
            viewer_items_dirty,
            video_player: None,
            video_open_gen: 0,
            video_pending_key: None,
            video_open_worker: self.video_open_worker.clone(),
            db_writer: self.db_writer.clone(),
            battery_saver: self.battery_saver,
            last_max_fps: None,
            video_muted: false,
            video_volume: 1.0,
            log_profile: None,
            last_log_profile: None,
            compare: CompareChoice::Off,
            surround_bg: self.settings.default_surround_bg,
            showing_jpeg_companion: self.prefs.preferred_jpeg_companion,
            has_faces: false,
            detected_face_count: 0,
            foreign_xmp: None,
            foreign_xmp_checked_key: None,
            active_brush_stroke_open: false,
            active_look_profile: None,
            external_masks: ExternalMaskProvider::default(),
            edited_thumb_dirty: false,
            last_grid_hist_sig: None,
            pending_grid_hist_sig: None,
            last_thumb_refresh_rev: 0,
            last_preview_dragging: false,
            last_traffic_lights_alpha: 1.0,
            last_window_title: String::from("Mirume"),
            last_cursor_x_frac: 0.75,
            last_drag_cursor_pts: None,
            pane_rects_pts: Vec::new(),
            pending_xmp_edit: None,
            cached_multi_exif: None,
            history_labels_cache: None,
            selected_meta: None,
            active_copy_id: None,
            active_edit: None,
            filmstrip_thumbs: FilmstripThumbCache::default(),
            look_previews: look_previews::LazyLookPreviewManager::new(),
            _app_icon_tex: app_icon_tex,
            hover_preview_active: false,
            last_hover_preview_hash: None,
            last_histogram_ptr: 0,
            last_viewer_image_size: None,
            content_rect_pts: None,
            viewer_rect_pts: None,
            last_grid_rect_pts: None,
            pending_transition: None,
            last_scope_anchor: initial_tab.scope,
            fs: Arc::clone(&self.fs),
            companion_orientations: HashMap::new(),
            ctx,
            state,
            egui,
            chrome: None,
            ui,
            dirty: true,
            next_repaint: None,
            injected: Vec::new(),
            release_pointer: false,
            surface_label,
            headroom: None,
            fps: None,
            fps_window: (Instant::now(), 0),
            chrome_ms: Vec::new(),
            last_ticket: 0,
            want_present,
        };
        if !self.loading_initial_snapshot {
            win.sync_items_for_tab_switch(&self.snapshot);
            win.sync_video_player();
        }
        win.sync_frame_rate(self.battery_saver);
        self.windows.insert(id, win);
        self.order.push(id);
        self.focused = Some(id);
        self.update_headroom(id);
        Some(id)
    }

    fn update_headroom(&mut self, id: WindowId) {
        #[cfg(target_os = "macos")]
        if let Some(win) = self.windows.get_mut(&id) {
            win.headroom = mac::edr_headroom(&win.window).map(|(current, _)| current as f32);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = id;
    }

    fn close_window(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        self.save_prefs_from_focused(true);
        self.flush_pending_xmp_edits();
        self.video_open_worker.remove_window(id);
        if let Some(mut win) = self.windows.remove(&id) {
            #[cfg(target_os = "macos")]
            mac::remove_window_vibrancy(&win.window);
            win.renderer.stop();
        }
        self.order.retain(|w| *w != id);
        if self.focused == Some(id) {
            self.focused = self.order.last().copied();
        }
        if self.windows.is_empty() {
            self.close_settings_window();
            event_loop.exit();
        } else {
            self.sync_viewport_thumbnails(false);
        }
    }

    fn open_or_focus_settings_window(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(sw) = self.settings_window.as_mut() {
            let mut ui_sync = std::mem::take(&mut sw.ui);
            self.sync_immich_settings_into_ui(&mut ui_sync);
            ui_sync.settings_open = true;
            if let Some(sw) = self.settings_window.as_mut() {
                sw.ui = ui_sync;
                sw.window.set_visible(true);
                sw.window.focus_window();
                sw.dirty = true;
            }
            return;
        }

        let Some(gpu) = self.gpu.clone() else { return };
        let prefs_w = 600.0_f64;
        let prefs_h = 560.0_f64;
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title(self.tr.t("settings-title"))
            .with_inner_size(winit::dpi::LogicalSize::new(prefs_w, prefs_h))
            .with_min_inner_size(winit::dpi::LogicalSize::new(520.0, 440.0))
            .with_resizable(true)
            .with_visible(false);
        #[cfg(not(target_os = "macos"))]
        {
            if let Some((rgba, w, h)) = decoded_app_icon()
                && let Ok(icon) = winit::window::Icon::from_rgba(rgba.clone(), w, h)
            {
                attrs = attrs.with_window_icon(Some(icon));
            }
        }
        // Center over the focused library window when available.
        if let Some(parent) = self
            .focused
            .and_then(|fid| self.windows.get(&fid))
            .or_else(|| self.order.first().and_then(|fid| self.windows.get(fid)))
            && let Ok(pos) = parent.window.outer_position()
        {
            let scale = parent.window.scale_factor().max(1.0);
            let psz = parent.window.outer_size();
            let px = pos.x as f64 / scale + (psz.width as f64 / scale - prefs_w) * 0.5;
            let py = pos.y as f64 / scale + (psz.height as f64 / scale - prefs_h) * 0.42;
            attrs = attrs.with_position(winit::dpi::LogicalPosition::new(px.max(20.0), py.max(40.0)));
        }

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("mirume: cannot open settings window: {e}");
                return;
            }
        };
        window.set_theme(match self.settings.appearance {
            Appearance::System => None,
            Appearance::Light => Some(winit::window::Theme::Light),
            Appearance::Dark => Some(winit::window::Theme::Dark),
        });
        #[cfg(target_os = "macos")]
        mac::configure_preferences_window(&window);

        let surface = match gpu.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("mirume: settings surface: {e}");
                return;
            }
        };
        let size = window.inner_size();
        let options = SurfaceOptions { hdr: false, present_mode: wgpu::PresentMode::Fifo };
        let renderer = match WindowRenderer::new(
            gpu.clone(),
            surface,
            (size.width.max(1), size.height.max(1)),
            options,
            |_, _, _| Box::new(mirume_gpu::EmptyLayer),
            "settings",
        ) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("mirume: settings renderer: {e}");
                return;
            }
        };

        let want_present = Arc::new(AtomicBool::new(false));
        {
            let proxy = self.proxy.clone();
            let want = want_present.clone();
            renderer.set_present_hook(move |_| {
                if want.swap(false, Ordering::AcqRel) {
                    let _ = proxy.send_event(UserEvent::Presented);
                }
            });
        }

        let ctx = egui::Context::default();
        theme::install_fonts(&ctx, SystemFonts { proportional: self.fonts.0.clone(), monospace: self.fonts.1.clone() });
        theme::apply(&ctx, &self.palette);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        state.init_accesskit(event_loop, &window, self.proxy.clone());
        let egui = egui_wgpu::Renderer::new(&gpu.device, CHROME_FORMAT, egui_wgpu::RendererOptions::default());

        let mut ui = WindowUi { settings_open: true, ..WindowUi::default() };
        self.sync_immich_settings_into_ui(&mut ui);
        if let Some(src) = self.focused.and_then(|fid| self.windows.get(&fid)) {
            ui.settings_tab = src.ui.settings_tab;
            ui.immich_settings.publish_edits = src.ui.immich_settings.publish_edits;
            ui.immich_settings.edits_root = src.ui.immich_settings.edits_root.clone();
        }
        window.set_visible(true);
        window.focus_window();

        self.settings_window = Some(SettingsWin {
            window,
            renderer,
            ctx,
            state,
            egui,
            chrome: None,
            ui,
            dirty: true,
            next_repaint: None,
            last_ticket: 0,
            want_present,
            injected: Vec::new(),
        });
    }

    fn close_settings_window(&mut self) {
        if let Some(mut sw) = self.settings_window.take() {
            sw.renderer.stop();
        }
    }

    fn render_settings_window(&mut self) -> Option<(u64, Vec<Action>, bool)> {
        let gpu = self.gpu.clone()?;
        let selected_count = self
            .focused
            .and_then(|fid| self.windows.get(&fid))
            .or_else(|| self.order.first().and_then(|fid| self.windows.get(fid)))
            .map_or(0, |w| w.selected_count_and_bytes().0);
        let cache_bytes = self.snapshot.cache_bytes;
        let team_status = &self.snapshot.team_status;
        let updater_state = self.updater.state();
        #[cfg(target_os = "macos")]
        let (reduce_transparency, reduce_motion) = (mac::reduce_transparency(), mac::reduce_motion());
        #[cfg(not(target_os = "macos"))]
        let (reduce_transparency, reduce_motion) = (false, false);

        let sw = self.settings_window.as_mut()?;
        sw.dirty = false;
        sw.next_repaint = None;

        sw.ui.extra.reduce_transparency = reduce_transparency;
        sw.ui.extra.reduce_motion = reduce_motion;
        sw.ui.extra.team_shared_roots = self.team_shared_roots.clone();
        sw.ui.extra.team_people = self.team_people.clone();
        sw.ui.extra.team_reviews = self.team_reviews.clone();
        sw.ui.immich_settings.connected = self.snapshot.immich_connected;
        sw.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
        sw.ui.update_ui = updater_state.to_ui_state(false);

        let mut raw = sw.state.take_egui_input(&sw.window);
        raw.events.append(&mut sw.injected);
        let default_scope = SidebarScope::AllMedia;
        let default_filter = GridFilter::default();
        let empty_roots: &[PathBuf] = &[];
        let empty_tabs: &[chrome::TabHeader] = &[];
        let empty_items: &[SessionItem] = &[];
        let empty_headers: &[GridHeader] = &[];
        let empty_tiles: &[VisibleTile] = &[];
        let empty_bands: &[DayBand] = &[];
        let empty_filmstrip: HashMap<i64, egui::TextureId> = HashMap::new();
        let empty_filmstrip_sizes: HashMap<i64, [u32; 2]> = HashMap::new();
        let empty_styles: &[chrome::StyleEntry] = &[];
        let empty_history: &[String] = &[];

        let frame = chrome::Frame {
            tr: &self.tr,
            palette: &self.palette,
            roots: empty_roots,
            sidebar_data: &self.snapshot.sidebar_data,
            scope: &default_scope,
            filter: &default_filter,
            tabs: empty_tabs,
            items: empty_items,
            total_items: 0,
            selected_index: None,
            selected_count,
            selected_total_bytes: 0,
            selected_items: empty_items,
            selected_item: None,
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: empty_styles,
            has_copied_recipe: false,
            history_entries: empty_history,
            history_cursor: 0,
            viewing: false,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: empty_headers,
            visible_tiles: empty_tiles,
            day_bands: empty_bands,
            grid_visible_fraction: 1.0,
            grid_tile: 180.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &empty_filmstrip,
            filmstrip_thumb_sizes: &empty_filmstrip_sizes,
            viewer_zoom_pct: None,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: self.settings.default_surround_bg,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe: None,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: cfg!(target_os = "macos"),
            leading_inset: 0.0,
            surface: "",
            headroom: None,
            fps: None,
            cache_bytes,
            team_status: Some(team_status),
            updates_available: updater_state.available,
            app_version: &updater_state.version_description,
            settings: self.settings,
        };

        let mut output = chrome::Output::default();
        let full = sw.ctx.run_ui(raw, |ui| {
            output = mirume_ui::dialogs::settings_window_ui(ui, &mut sw.ui, &frame);
        });
        sw.state.handle_platform_output(&sw.window, full.platform_output);
        if let Some(vp) = full.viewport_output.get(&egui::ViewportId::ROOT) {
            if vp.repaint_delay.is_zero() {
                sw.dirty = true;
            } else if vp.repaint_delay < Duration::from_secs(3600) {
                sw.next_repaint = Some(Instant::now() + vp.repaint_delay);
            }
        }

        let size = sw.window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        if sw.chrome.as_ref().is_none_or(|c| c.size != (w, h)) {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("settings-chrome"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: CHROME_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = Arc::new(texture.create_view(&wgpu::TextureViewDescriptor::default()));
            sw.chrome = Some(ChromeTarget { _texture: texture, view, size: (w, h) });
        }
        let target = sw.chrome.as_ref()?.view.clone();
        let jobs = sw.ctx.tessellate(full.shapes, full.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: full.pixels_per_point };
        for (tid, deltas) in &full.textures_delta.set {
            for delta in deltas {
                sw.egui.update_texture(&gpu.device, &gpu.queue, *tid, delta);
            }
        }
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("settings-chrome") });
        let mut buffers = sw.egui.update_buffers(&gpu.device, &gpu.queue, &mut enc, &jobs, &screen);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("settings-chrome"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            sw.egui.render(&mut pass, &jobs, &screen);
        }
        for tid in &full.textures_delta.free {
            sw.egui.free_texture(tid);
        }
        buffers.push(enc.finish());
        gpu.queue.submit(buffers);

        let ticket = sw
            .renderer
            .update(FrameUpdate { size: Some((w, h)), chrome: Some(target), content: None });
        sw.last_ticket = ticket;
        let wants_close = !sw.ui.settings_open;
        Some((ticket, output.actions, wants_close))
    }

    fn mark_all_dirty(&mut self) {
        for win in self.windows.values_mut() {
            win.dirty = true;
        }
        if let Some(sw) = self.settings_window.as_mut() {
            sw.dirty = true;
        }
    }

    fn effective_look(&self) -> SystemLook {
        match self.settings.appearance {
            Appearance::System => self.system_look,
            Appearance::Light => SystemLook { dark: false, accent: self.system_look.accent },
            Appearance::Dark => SystemLook { dark: true, accent: self.system_look.accent },
        }
    }

    fn apply_appearance_to_all_windows(&mut self) {
        #[cfg(target_os = "macos")]
        mac::apply_app_appearance(self.settings.appearance);
        self.look = self.effective_look();
        self.palette = Palette::new(self.look);
        let grid_colors = GridColors::for_appearance(self.look.dark, self.look.accent);
        let winit_theme = match self.settings.appearance {
            Appearance::System => None,
            Appearance::Light => Some(winit::window::Theme::Light),
            Appearance::Dark => Some(winit::window::Theme::Dark),
        };
        for win in self.windows.values_mut() {
            win.window.set_theme(winit_theme);
            theme::apply(&win.ctx, &self.palette);
            win.layer.set_grid_colors(grid_colors);
            win.dirty = true;
            win.renderer.request_frame();
        }
        if let Some(sw) = self.settings_window.as_mut() {
            sw.window.set_theme(winit_theme);
            theme::apply(&sw.ctx, &self.palette);
            sw.dirty = true;
            sw.renderer.request_frame();
        }
    }

    fn refresh_power_state(&mut self) {
        let saver = power::is_battery_saver_enabled();
        self.battery_saver = saver;
        self.last_power_check = Instant::now();
        for win in self.windows.values_mut() {
            win.sync_frame_rate(saver);
        }
    }

    fn refresh_look(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.system_look = mac::system_look();
        }
        let look = self.effective_look();
        if look != self.look {
            self.look = look;
            self.palette = Palette::new(look);
            let grid_colors = GridColors::for_appearance(look.dark, look.accent);
            for win in self.windows.values_mut() {
                theme::apply(&win.ctx, &self.palette);
                win.layer.set_grid_colors(grid_colors);
                win.dirty = true;
                win.renderer.request_frame();
            }
            if let Some(sw) = self.settings_window.as_mut() {
                theme::apply(&sw.ctx, &self.palette);
                sw.dirty = true;
                sw.renderer.request_frame();
            }
        }
        #[cfg(target_os = "macos")]
        {
            let rm = mac::reduce_motion();
            for win in self.windows.values() {
                win.layer.set_reduce_motion(rm);
            }
        }
        // Re-evaluate behind-window vibrancy in case macOS Reduce Transparency changed live.
        #[cfg(target_os = "macos")]
        if std::env::var_os("MIRUME_NO_VIBRANCY").is_none() {
            for win in self.windows.values() {
                mac::install_window_vibrancy(&win.window, self.settings.liquid_glass_transparency);
            }
        }
    }

    fn rebuild_menu(&mut self) {
        #[cfg(target_os = "macos")]
        match mirume_ui::menu::build(&self.tr) {
            Ok(bar) => {
                bar.install();
                self.menu = Some(bar);
            }
            Err(e) => eprintln!("mirume: menu: {e}"),
        }
    }

    /// Runs the chrome of one window and hands its frame to the render
    /// thread. Returns the update ticket and what the chrome asked for.
    fn render_chrome(&mut self, id: WindowId) -> Option<(u64, Vec<Action>, Vec<CommandId>)> {
        let gpu = self.gpu.clone()?;
        let progress_owned = self.progress_text();
        let roots = &self.snapshot.roots;
        let sidebar_data = &self.snapshot.sidebar_data;
        let styles = &self.snapshot.style_entries;
        let last_scan = self.snapshot.last_scan.as_ref();
        let cache_bytes = self.snapshot.cache_bytes;
        let team_status = &self.snapshot.team_status;
        let has_copied_recipe = self.copied_recipe.is_some();
        let library = Arc::clone(&self.library);
        let thumbs = Arc::clone(&self.thumbs);
        let read_foreign_xmp = self.settings.read_foreign_xmp;
        let proxy_clone = self.proxy.clone();
        let cur_snap_gen = self.applied_snapshot_gen;
        #[cfg(target_os = "macos")]
        let (reduce_transparency, reduce_motion) = (mac::reduce_transparency(), mac::reduce_motion());
        #[cfg(not(target_os = "macos"))]
        let (reduce_transparency, reduce_motion) = (false, false);

        let win = self.windows.get_mut(&id)?;
        let t0 = Instant::now();
        if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
            eprintln!(
                "chrome frame at {:.3} s (dirty {}, timed {:?})",
                self.started.elapsed().as_secs_f64(),
                win.dirty,
                win.next_repaint.map(|t| t.saturating_duration_since(t0))
            );
        }
        win.dirty = false;
        win.next_repaint = None;

        // 120 Hz eased grid scroll/zoom and viewer zoom/pan-inertia: advance to now until settled.
        {
            let now = Instant::now();
            let mut grid_moving = win.grid.tick(now);
            for sec in win.extra_grids.values_mut() {
                if sec.grid.tick(now) {
                    grid_moving = true;
                }
            }
            let mut viewer_moving = win.viewer.tick(now);
            for sec in win.extra_viewers.values_mut() {
                if sec.viewer.tick(now) {
                    viewer_moving = true;
                }
            }
            if grid_moving || viewer_moving {
                win.dirty = true;
            }
        }

        if !self.first_present {
            trace(self.started, "chrome start");
        }
        let mut raw = win.state.take_egui_input(&win.window);
        raw.events.append(&mut win.injected);
        #[cfg(target_os = "macos")]
        if win.ui.hovered_files > 0
            && let Some(pt) = win.update_drag_cursor_from_macos()
        {
            raw.events.push(egui::Event::PointerMoved(egui::Pos2::new(pt[0], pt[1])));
        }
        if std::mem::take(&mut win.release_pointer) {
            let pos = win.ctx.input(|i| i.pointer.latest_pos()).unwrap_or_default();
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            raw.events.push(egui::Event::PointerGone);
        }

        let applies_log_correction = self.settings.applies_log_correction;
        let ai_cache = Arc::clone(&self.ai_cache);
        let lut_resolver = Arc::clone(&self.lut_resolver);

        win.sync_selection_meta(&library, &self.snapshot);
        win.sync_edit_for_selection(&library, &self.snapshot, Some(&ai_cache));

        // Update window title ("Mirume — <project or scope>") when project or scope changes.
        let context_title = self
            .project_name
            .clone()
            .unwrap_or_else(|| win.tab().title_with_snapshot(&self.snapshot, &self.tr));
        let desired_title = format!("Mirume — {context_title}");
        if desired_title != win.last_window_title {
            win.window.set_title(&desired_title);
            win.last_window_title = desired_title;
        }

        // Background foreign XMP detection (Lightroom crs:) & automatic video LOG detection
        // via coalescing 1-slot `SelectionProbeWorker` (no unbounded thread spawns).
        if let Some(item) = win.selected.and_then(|i| win.items.get(i)) {
            if win.foreign_xmp_checked_key != Some(item.key) {
                win.foreign_xmp_checked_key = Some(item.key);
                win.foreign_xmp = None;
                let need_log = item.kind == MediaKind::Video && applies_log_correction && win.log_profile.is_none();
                if read_foreign_xmp || need_log {
                    self.sel_probe_worker.submit(SelectionProbeRequest {
                        window: id,
                        item_key: item.key,
                        master_key: self.snapshot.master_file_key(item.key),
                        path: item.path.clone(),
                        read_foreign_xmp,
                        need_log,
                    });
                }
            }
        } else {
            win.foreign_xmp = None;
            win.foreign_xmp_checked_key = None;
        }

        let split_active = win.is_split() && !win.ui.focus_mode && !roots.is_empty();
        let viewing = win.is_viewing() && win.selected.is_some() && !split_active;
        let focused_is_viewing = win.is_viewing() && win.selected.is_some();
        if viewing || split_active || win.ui.force_viewer {
            win.ensure_viewer_items(&self.snapshot);
        }
        let grid_visible = !focused_is_viewing && !win.ui.force_viewer && !roots.is_empty() && !win.items.is_empty();

        // Enforce disabled Edit mode whenever ANY Viewer pane is in locked multi-image mode.
        let edit_disabled = win.is_edit_mode_disabled();
        win.ui.extra.edit_mode_disabled = edit_disabled;
        if edit_disabled {
            if win.ui.inspector_face == InspectorFace::Edit {
                win.ui.inspector_face = InspectorFace::Info;
            }
            if win.ui.overlay_tool != OverlayTool::None {
                win.ui.overlay_tool = OverlayTool::None;
                win.active_brush_stroke_open = false;
            }
            win.viewer.set_crop_editing(false);
            if win.compare != CompareChoice::Off {
                win.set_compare(CompareChoice::Off);
            }
        }

        // Keep frame-rate cap in sync with live video play/EOF transitions.
        if win.video_player.is_some() {
            win.sync_frame_rate(self.battery_saver);
        }

        // Pump real thumbnail textures lazily whenever ANY unlinked Viewer pane's filmstrip
        // OR the Navigator needs them.
        let edited_thumbs = win.layer.edited_thumbs();
        let any_unlinked_viewer = viewing || (split_active && win.workspace.has_any_unlinked_viewer());
        let need_filmstrip_thumbs =
            any_unlinked_viewer && !win.ui.focus_mode && (win.ui.filmstrip_pinned || win.ui.filmstrip_peeked);
        let need_navigator_thumb =
            !edit_disabled && win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && win.ui.navigator_open;
        if need_filmstrip_thumbs || need_navigator_thumb {
            let mut more = win.filmstrip_thumbs.pump(
                &win.ctx,
                &thumbs,
                Some(&edited_thumbs),
                &self.snapshot,
                &win.items,
                win.selected,
            );
            if need_filmstrip_thumbs && !more && split_active {
                let extra_viewer_lists: Vec<(Arc<[SessionItem]>, Option<usize>)> = win
                    .workspace
                    .leaf_ids()
                    .into_iter()
                    .filter(|&pid| {
                        pid != win.workspace.focused_pane_id
                            && win.workspace.linked_grid_for_viewer(pid).is_none()
                    })
                    .filter_map(|pid| {
                        let ev = win.extra_viewers.get(&pid)?;
                        let sel = ev.selected_key.and_then(|k| ev.items.iter().position(|it| it.key == k));
                        Some((Arc::clone(&ev.items), sel))
                    })
                    .collect();
                for (items, sel) in extra_viewer_lists {
                    if win.filmstrip_thumbs.pump(
                        &win.ctx,
                        &thumbs,
                        Some(&edited_thumbs),
                        &self.snapshot,
                        &items,
                        sel,
                    ) {
                        more = true;
                        break;
                    }
                }
            }
            if more {
                win.dirty = true;
            }
        }

        let uses_gpu_viewer = win.uses_gpu_viewer_for_selected();
        let want_hist_edit = win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && !edit_disabled;
        let thumb_rev = self.snapshot.thumb_sizes.len() as u64;
        if win.last_thumb_refresh_rev != thumb_rev {
            win.last_thumb_refresh_rev = thumb_rev;
            win.pending_grid_hist_sig = None;
        }

        // When no GPU Viewer owns the selected image (single-pane Grid, 2-Grid split,
        // Grid + unlinked Viewer, or focus-mode Grid), compute live CPU preview + Histogram
        // whenever the Edit Inspector is open and the signature is missing or stale.
        if !uses_gpu_viewer
            && want_hist_edit
            && let Some(edit) = &win.active_edit
        {
            let sig = (edit.item_key, edit.recipe.content_hash());
            let has_hist = win.layer.histogram_slot().latest().is_some();
            if (!has_hist || win.last_grid_hist_sig.as_ref() != Some(&sig))
                && win.pending_grid_hist_sig.as_ref() != Some(&sig)
            {
                let item_key = edit.item_key;
                let master_key = edit.file_key;
                let recipe = edit.recipe.clone();
                let recipe_hash = sig.1.clone();
                win.pending_grid_hist_sig = Some(sig);
                let is_raw = win
                    .selected
                    .and_then(|i| win.items.get(i))
                    .is_some_and(|it| it.kind == MediaKind::Raw);
                let as_shot_wb = win.layer.as_shot_wb_slot().get();
                let ext = (!win.external_masks.faces.is_empty()
                    || win.external_masks.subject.is_some()
                    || win.external_masks.people.is_some()
                    || !win.external_masks.selections.is_empty())
                .then(|| Arc::new(win.external_masks.clone()));
                self.latest_requested_edited_hash.insert(item_key, recipe_hash);
                self.live_thumb_worker.submit(LiveThumbJob {
                    item_key,
                    master_key,
                    recipe,
                    lut_resolver: Arc::clone(&lut_resolver),
                    external_masks: ext,
                    is_raw,
                    as_shot_wb,
                    compute_histogram: true,
                });
            }
        }

        win.viewer
            .set_want_histogram(want_hist_edit && win.is_viewing() && win.selected.is_some());

        win.grid.set_group_by_day(win.tab().filter.sort.groups_by_day());
        let selected_item_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
        if need_navigator_thumb
            && let Some(sk) = selected_item_key
            && !win.edited_preview_tex.as_ref().is_some_and(|(k, _, _)| *k == sk)
            && let Some(bytes) = edited_thumbs.get(sk)
            && let Ok(img) = DecoderScratch::new().decode_jpeg_bytes(&bytes, EDITED_THUMB_MAX_EDGE)
        {
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [img.width as usize, img.height as usize],
                &img.rgba,
            );
            let handle = win.ctx.load_texture(
                format!("edited-preview-{sk}"),
                color,
                egui::TextureOptions::LINEAR,
            );
            win.edited_preview_tex = Some((sk, handle, [img.width, img.height]));
        }
        let focused_pid = win.workspace.focused_pane_id;
        let focused_multi_items = win.resolve_multi_viewer_items(&self.snapshot, focused_pid);
        let (selected_items, selected_count, selected_total_bytes) = if focused_multi_items.len() >= 2 {
            let bytes = focused_multi_items
                .iter()
                .fold(0u64, |acc, it| acc.saturating_add(it.size));
            (focused_multi_items.clone(), focused_multi_items.len(), bytes)
        } else {
            let (c, b) = win.selected_count_and_bytes();
            // Cap cloned items for per-frame UI summaries so `⌘A` on 100k+ items stays 120 Hz.
            (win.selected_items_cloned_capped(2_048), c, b)
        };

        let tab_headers: Vec<chrome::TabHeader> =
            win.workspace.tab_headers_for_focused_pane_with_snapshot(&self.snapshot, &self.tr);
        let workspace_tree = win.workspace.to_tree_ui_with_snapshot(&self.snapshot, &self.tr);
        let multi_scopes = win.tab().multi_scopes.clone();

        let latest_histogram = win.layer.histogram_slot().latest();
        win.last_histogram_ptr = latest_histogram.as_ref().map_or(0, |h| Arc::as_ptr(h) as usize);
        win.last_viewer_image_size = win.layer.active_viewer_image_size();
        let latest_pointer_sample = if uses_gpu_viewer {
            win.layer.pointer_sample_slot().latest()
        } else {
            None
        };
        win.ui.diagnostics.hovered_zone = latest_pointer_sample.map(|s| s.zone);
        let pointer_rgb_zone = latest_pointer_sample.map(|s| {
            let srgb = [
                encode_display_scalar(s.rgb_linear[0]).clamp(0.0, 1.0),
                encode_display_scalar(s.rgb_linear[1]).clamp(0.0, 1.0),
                encode_display_scalar(s.rgb_linear[2]).clamp(0.0, 1.0),
            ];
            (srgb, s.zone)
        });

        let history_entries: std::rc::Rc<Vec<String>> = match win.active_edit.as_ref() {
            Some(e) => {
                let rev = e.history.revision();
                match &win.history_labels_cache {
                    Some((r, labels)) if *r == rev => labels.clone(),
                    _ => {
                        let labels = std::rc::Rc::new(e.history.step_labels());
                        win.history_labels_cache = Some((rev, labels.clone()));
                        labels
                    }
                }
            }
            None => std::rc::Rc::new(Vec::new()),
        };
        let history_cursor = win.active_edit.as_ref().map_or(0, |e| e.history.cursor());

        let scale_f32 = (win.window.scale_factor() as f32).max(1.0);
        let viewer_img_px = win.viewer_image_px();
        let viewer_zoom_pct = win.viewer_zoom_pct();

        let grid_tile = win.grid.tile_target() as f32;
        let video_state = win.video_player.as_ref().map(|(_, p)| p.state());
        let video_playing = video_state.map(|s| s.playing);
        let video_time = video_state.map(|s| (s.position_secs, s.duration_secs));
        let video_shuttle_rate = win.video_player.as_ref().map_or(0.0, |(_, p)| p.shuttle_rate());
        let log_label = win.log_profile_label();
        let can_undo_edit = win.active_edit.as_ref().is_some_and(|e| e.history.can_undo()) || !self.triage_undo.is_empty();
        let can_redo_edit = win.active_edit.as_ref().is_some_and(|e| e.history.can_redo()) || !self.triage_redo.is_empty();
        let selected_has_edit = win.active_edit.as_ref().is_some_and(|e| !e.recipe.is_visually_neutral());

        let is_raw_selected = win
            .selected
            .and_then(|i| win.items.get(i))
            .is_some_and(|i| i.kind == MediaKind::Raw);
        // Whether the picture carries colour comes from its own data (the RAW's sensor
        // layout, a finished picture's pixels), which the viewer reports once it has
        // decoded it. Until then the camera's name is the only hint there is, and so it
        // is while a RAW is shown through its companion JPEG: that JPEG may be the
        // camera's black-and-white rendering of a colour RAW.
        let is_monochrome_sensor = win.selected.and_then(|i| win.items.get(i)).is_some_and(|item| {
            win.layer.monochrome_slot().for_item(item.key, item.kind).unwrap_or_else(|| {
                item.camera_model.as_deref().is_some_and(|m| m.to_ascii_lowercase().contains("monochrom"))
            })
        });
        let as_shot_wb = win.layer.as_shot_wb_slot().get();

        // Multi-select tag counts & cached multi-select EXIF range summary.
        let multi_tag_counts = if selected_items.len() >= 2 {
            compute_multi_tag_counts(&self.snapshot, &selected_items)
        } else {
            Vec::new()
        };
        let snap_rev = library.revision();
        let multi_exif_summary = if selected_items.len() >= 2 {
            let sel_keys: Vec<i64> = selected_items.iter().map(|it| it.key).collect();
            let hit = win
                .cached_multi_exif
                .as_ref()
                .filter(|(k, r, _)| *r == snap_rev && *k == sel_keys)
                .and_then(|(_, _, sum)| sum.clone());
            if let Some(cached) = hit {
                Some(cached)
            } else {
                let computed = compute_multi_exif_summary(&library, &self.snapshot, &selected_items);
                win.cached_multi_exif = Some((sel_keys, snap_rev, computed.clone()));
                computed
            }
        } else {
            win.cached_multi_exif = None;
            None
        };
        // If PasteEditsSheet was opened directly via UI state toggle, seed 28-tool mask from copied recipe.
        let paste_was_open = win.ui.paste_sheet.open;
        if win.ui.smart_album_sheet.open {
            let pred_json = serde_json::to_string(&win.ui.smart_album_sheet.predicate).unwrap_or_default();
            let sig = (pred_json.clone(), snap_rev);
            if win.smart_album_count_sig.as_ref() != Some(&sig) {
                win.smart_album_count_sig = Some(sig);
                let pred = win.ui.smart_album_sheet.predicate.clone();
                let lib_bg = Arc::clone(&library);
                let proxy_bg = proxy_clone.clone();
                let _ = std::thread::Builder::new().name("mirume-smart-count".into()).spawn(move || {
                    let count = lib_bg.smart_album_match_count(&pred).ok();
                    let _ = proxy_bg.send_event(UserEvent::SmartAlbumCountReady {
                        window: id,
                        predicate_json: pred_json,
                        db_revision: snap_rev,
                        count,
                    });
                });
            }
        } else {
            win.smart_album_count_sig = None;
        }

        let initial_desired = win.desired_mode(roots.is_empty());
        let initial_pane_rects = win.pane_rects_pts.clone();
        win.sync_split_panes(
            &self.snapshot,
            snap_rev,
            &library,
            &ai_cache,
            &lut_resolver,
            &edited_thumbs,
            f64::from(scale_f32),
            &initial_pane_rects,
            initial_desired,
            want_hist_edit,
        );

        // Populate Wave-3 `WindowSnapshotExtra` before running chrome::show.
        // Only clone large snapshot-wide maps (`raw_jpg_paired_keys`, `smart_album_counts`,
        // `offline_roots`, `immich_albums`) when `applied_snapshot_gen` actually advances.
        if win.last_synced_snapshot_gen != cur_snap_gen {
            win.last_synced_snapshot_gen = cur_snap_gen;
            win.ui.extra.raw_jpg_paired_keys = self.snapshot.raw_jpg_paired_keys.clone();
            win.ui.extra.smart_album_counts = self.snapshot.smart_album_counts.clone();
            win.ui.extra.offline_roots = self.snapshot.offline_roots.clone();
            win.ui.extra.immich_albums = self.snapshot.immich_albums.clone();
        }
        win.ui.activity_sheet.entries = self.activities.clone();
        win.ui.extra.workspace_tree = workspace_tree;
        win.ui.extra.multi_scopes = multi_scopes;
        win.ui.extra.camera_cards = self.camera_cards_ui.clone();
        win.ui.extra.immich_connected = self.snapshot.immich_connected;
        win.ui.extra.immich_all_count = self.snapshot.immich_all_count;
        win.ui.extra.immich_bin_count = self.snapshot.immich_bin_count;
        win.ui.extra.foreign_xmp = win.foreign_xmp.clone();
        win.ui.extra.team_claim = self.team_claim.clone();
        win.ui.extra.film_luts = self.film_luts_ui.clone();
        win.ui.extra.user_luts = self.user_luts_ui.clone();
        win.ui.extra.pinned_luts = self.prefs.pinned_luts.iter().cloned().collect();
        win.ui.extra.film_lut_notes = self.film_lut_notes.clone();
        win.ui.extra.reference_looks = self.reference_looks_ui.clone();
        win.ui.extra.active_look_reference_name = win.active_look_profile.as_ref().map(|(n, _)| n.clone());
        win.ui.extra.has_faces = win.has_faces;
        win.ui.extra.detected_face_count = win.detected_face_count;
        win.ui.extra.reduce_transparency = reduce_transparency;
        win.ui.extra.reduce_motion = reduce_motion;
        win.ui.extra.project_name = self.project_name.clone();
        win.ui.extra.project_path = self.project_path.clone();
        win.ui.extra.recent_projects = self.recent_projects.clone();
        win.ui.extra.showing_jpeg_companion = win.showing_jpeg_companion;
        win.ui.extra.video_shuttle_rate = video_shuttle_rate;
        win.ui.extra.can_put_back_trash = self.can_put_back_trash;
        win.ui.extra.scanning_roots = self.scanning_roots.clone();
        win.ui.extra.as_shot_wb = as_shot_wb;
        win.ui.extra.is_raw_selected = is_raw_selected;
        win.ui.extra.is_monochrome_sensor = is_monochrome_sensor;
        win.ui.extra.pointer_rgb_zone = pointer_rgb_zone;
        win.ui.extra.edited_preview_tex = win
            .edited_preview_tex
            .as_ref()
            .filter(|(k, _, _)| selected_item_key == Some(*k))
            .map(|(k, h, sz)| (*k, h.id(), *sz));
        win.ui.extra.multi_tag_counts = multi_tag_counts;
        win.ui.extra.multi_exif_summary = multi_exif_summary;
        win.ui.extra.team_shared_roots = self.team_shared_roots.clone();
        win.ui.extra.team_people = self.team_people.clone();
        win.ui.extra.team_reviews = self.team_reviews.clone();
        win.ui.extra.team_scope_claims = self.team_scope_claims.clone();
        win.ui.extra.edit_mode_disabled = edit_disabled;
        win.ui.extra.focused_multi_viewer_items = focused_multi_items.clone();
        win.look_previews.poll_ready(&win.ctx);
        win.look_previews.write_to_extra(&mut win.ui.extra);

        #[cfg(target_os = "macos")]
        let leading_inset = mac::leading_inset(&win.window).unwrap_or(12.0);
        #[cfg(not(target_os = "macos"))]
        let leading_inset = 12.0f32;
        let full_screen = win.window.fullscreen().is_some();

        let repass_template = egui::RawInput {
            viewport_id: raw.viewport_id,
            viewports: raw.viewports.clone(),
            safe_area_insets: raw.safe_area_insets,
            screen_rect: raw.screen_rect,
            max_texture_side: raw.max_texture_side,
            time: raw.time,
            predicted_dt: raw.predicted_dt,
            focused: raw.focused,
            system_theme: raw.system_theme,
            ..Default::default()
        };
        let mut pass_raw = Some(raw);
        let first = !self.first_present;

        let mut merged_textures_delta = egui::TexturesDelta::default();
        let mut saved_actions: Vec<Action> = Vec::new();
        let mut saved_keys: Vec<CommandId> = Vec::new();
        let mut saved_preview_demand = mirume_ui::state::LazyPreviewDemand::default();
        let mut final_shapes: Vec<egui::epaint::ClippedShape> = Vec::new();
        let mut final_ppp = scale_f32;
        let mut final_glass = Vec::new();
        let mut final_gpu_magnifier: Option<ActiveMagnifierUi> = None;
        let mut final_desired = initial_desired;
        let mut final_pane_vps: Vec<PaneLayerViewport> = Vec::new();
        let mut final_split_rects: Option<(PxRect, PxRect)> = None;
        let mut final_content = PxRect::default();
        let mut final_pane_grids: HashMap<u64, Arc<mirume_grid::View>> = HashMap::new();
        let mut final_pane_viewers: HashMap<u64, mirume_viewer::ViewerView> = HashMap::new();

        for pass in 0..2 {
            let grid_snap = collect_grid_ui_snapshot(
                &win.grid,
                &win.items,
                &self.snapshot,
                Some(&edited_thumbs),
                win.ui.diagnostics.grid_show_original,
                grid_visible,
            );
            win.ui.extra.day_spans = grid_snap.day_spans.clone();
            win.ui.extra.grid_scroll_pts = grid_snap.grid_scroll_pts;

            let cur_ppp = if pass == 0 { scale_f32 } else { final_ppp };
            let viewer_visible_rect = win
                .viewer_rect_pts
                .or(win.content_rect_pts)
                .map(|rect| {
                    win.viewer
                        .visible_normalized_rect([rect.width() * cur_ppp, rect.height() * cur_ppp], viewer_img_px)
                })
                .unwrap_or([0.0, 0.0, 1.0, 1.0]);
            let viewer_image_rect = win.viewer_rect_pts.or(win.content_rect_pts).and_then(|vp_r| {
                if vp_r.width() < 1.0 || vp_r.height() < 1.0 {
                    return None;
                }
                let [rx, ry, rw, rh] =
                    win.viewer.canvas_image_rect([vp_r.width() * cur_ppp, vp_r.height() * cur_ppp], viewer_img_px);
                Some(egui::Rect::from_min_size(
                    egui::Pos2::new(vp_r.min.x + rx / cur_ppp, vp_r.min.y + ry / cur_ppp),
                    egui::Vec2::new((rw / cur_ppp).max(1.0), (rh / cur_ppp).max(1.0)),
                ))
            });
            win.ui.extra.viewer_image_rect = viewer_image_rect;

            let selected_item = win.selected.and_then(|i| win.items.get(i));
            let selected_exif = win.selected_meta.as_ref().and_then(|m| m.exif.as_ref());
            let selected_note = win.selected_meta.as_ref().and_then(|m| m.note.as_deref());
            let selected_tags: &[String] = win.selected_meta.as_ref().map_or(&[], |m| &m.tags);
            let selected_snapshots: &[SnapshotEntry] = win.selected_meta.as_ref().map_or(&[], |m| &m.snapshot_entries);
            let selected_copies: &[CopyEntry] = win.selected_meta.as_ref().map_or(&[], |m| &m.copy_entries);
            let active_copy_id = win.active_copy_id.as_deref();
            let active_recipe = win.active_edit.as_ref().map(|e| &e.recipe);
            win.ui.extra.portrait_sliders = active_recipe
                .map(|r| PortraitSliders::read_from_recipe(r, win.ui.selected_face_idx.map(|i| i as i32)))
                .unwrap_or_default();

            let updater_state = self.updater.state();
            win.ui.update_ui = updater_state.to_ui_state(win.ui.update_ui.dialog_open);
            let active_tab = win.workspace.active_tab();
            let frame = chrome::Frame {
                tr: &self.tr,
                palette: &self.palette,
                roots,
                sidebar_data,
                scope: &active_tab.scope,
                filter: &active_tab.filter,
                tabs: &tab_headers,
                items: &win.items,
                total_items: win.items.len(),
                selected_index: win.selected,
                selected_count,
                selected_total_bytes,
                selected_items: &selected_items,
                selected_item,
                selected_exif,
                selected_note,
                selected_tags,
                selected_snapshots,
                selected_copies,
                active_copy_id,
                styles,
                has_copied_recipe,
                history_entries: &history_entries,
                history_cursor,
                viewing,
                split_active,
                last_scan,
                progress: progress_owned.as_deref(),
                grid_headers: &grid_snap.grid_headers,
                visible_tiles: &grid_snap.visible_tiles,
                day_bands: &grid_snap.day_bands,
                grid_visible_fraction: grid_snap.grid_visible_fraction,
                grid_tile,
                grid_scroll_fraction: grid_snap.grid_scroll_fraction,
                grid_date_range: grid_snap.grid_date_range,
                filmstrip_thumbs: &win.filmstrip_thumbs.ids,
                filmstrip_thumb_sizes: &win.filmstrip_thumbs.sizes,
                viewer_zoom_pct,
                viewer_visible_rect,
                compare: win.compare,
                surround_bg: win.surround_bg,
                histogram: latest_histogram.as_ref(),
                video_playing,
                video_time,
                video_muted: win.video_muted,
                video_volume: win.video_volume,
                log_label,
                recipe: active_recipe,
                can_undo_edit,
                can_redo_edit,
                full_screen,
                mac: cfg!(target_os = "macos"),
                leading_inset,
                surface: &win.surface_label,
                headroom: win.headroom,
                fps: win.fps,
                cache_bytes,
                team_status: Some(team_status),
                updates_available: updater_state.available,
                app_version: &updater_state.version_description,
                settings: self.settings,
            };

            let mut output = chrome::Output::default();
            let mut pass_keys = Vec::new();
            let ui_state = &mut win.ui;
            let raw_input = pass_raw.take().unwrap_or_else(|| repass_template.clone());
            let compare_active = win.compare != CompareChoice::Off;
            let mut full = win.ctx.run_ui(raw_input, |ui| {
                if pass == 0 {
                    pass_keys = mirume_ui::shortcuts::collect_with_context(
                        ui.ctx(),
                        cfg!(target_os = "macos"),
                        mirume_ui::shortcuts::ShortcutContext {
                            viewer: focused_is_viewing || ui_state.force_viewer,
                            is_video: video_playing.is_some(),
                            focus_mode: ui_state.focus_mode,
                            has_active_overlay: ui_state.overlay_tool != OverlayTool::None,
                            selected_has_edit,
                            modal_open: ui_state.has_open_modal(),
                            compare_active,
                            brush_tool_active: matches!(
                                ui_state.overlay_tool,
                                OverlayTool::MaskBrush | OverlayTool::Heal | OverlayTool::Clone
                            ),
                            has_active_layer: ui_state.active_layer_idx.is_some(),
                            edit_disabled,
                        },
                    );
                }
                output = chrome::show(ui, ui_state, frame);
            });

            merged_textures_delta.append(std::mem::take(&mut full.textures_delta));
            win.state.handle_platform_output(&win.window, full.platform_output);
            if let Some(vp) = full.viewport_output.get(&egui::ViewportId::ROOT) {
                if vp.repaint_delay.is_zero() {
                    win.dirty = true;
                } else if vp.repaint_delay < Duration::from_secs(3600) {
                    if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
                        eprintln!("egui asks for a repaint in {:?}", vp.repaint_delay);
                    }
                    win.next_repaint = Some(Instant::now() + vp.repaint_delay);
                }
            }

            if pass == 0 {
                saved_actions = std::mem::take(&mut output.actions);
                saved_keys = pass_keys;
                saved_preview_demand = std::mem::take(&mut output.preview_demand);
                if !paste_was_open
                    && win.ui.paste_sheet.open
                    && let Some(copied) = &self.copied_recipe
                {
                    win.ui.paste_sheet = PasteEditsState::from_copied_recipe(copied);
                }
                if let Some(origin) = win.ui.grid_marquee_origin {
                    if win.marquee_base_selection.as_ref().is_none_or(|(o, _, _)| *o != origin) {
                        win.marquee_base_selection = Some((origin, win.grid.scroll(), win.grid.selection().clone()));
                    }
                } else {
                    win.marquee_base_selection = None;
                }
                if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
                    let causes = win.ctx.repaint_causes();
                    if !causes.is_empty() {
                        let (t, dt, udt) = win.ctx.input(|i| (i.time, i.stable_dt, i.unstable_dt));
                        eprintln!("repaint t={t:.4} stable_dt={dt:.5} unstable_dt={udt:.5} causes: {causes:?}");
                    }
                }
                if first {
                    trace(self.started, "egui run");
                }
                #[cfg(target_os = "macos")]
                {
                    let target_alpha = if win.ui.focus_mode {
                        let near_controls = win
                            .ui
                            .viewer_last_pointer
                            .is_some_and(|p| p.x <= 112.0 && p.y <= 52.0);
                        let recent = win
                            .ui
                            .viewer_chrome_last_active
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(2400));
                        if near_controls || recent { 1.0 } else { 0.0 }
                    } else {
                        1.0
                    };
                    if (target_alpha - win.last_traffic_lights_alpha).abs() > 0.02 {
                        mac::set_traffic_lights_alpha(&win.window, target_alpha);
                        win.last_traffic_lights_alpha = target_alpha;
                    }
                    if std::env::var_os("MIRUME_NO_VIBRANCY").is_none() {
                        let want_sb = !win.ui.focus_mode && win.ui.sidebar;
                        let sb_t = win
                            .ctx
                            .animate_bool_with_time(egui::Id::unique("sidebar-panel-slide"), want_sb, 0.20);
                        mac::sync_sidebar_vibrancy_frame(
                            &win.window,
                            self.settings.liquid_glass_transparency,
                            win.ui.sidebar_width * sb_t,
                        );
                    }
                }
            }

            let ppp = full.pixels_per_point;
            final_ppp = ppp;
            final_shapes = full.shapes;
            final_glass = std::mem::take(&mut output.glass_primitives);
            final_gpu_magnifier = output.gpu_magnifier.take();

            let grid_before = (win.grid.params(), win.grid.scroll());
            win.pane_rects_pts = output.panes.iter().map(|p| (p.pane_id, p.kind, p.rect)).collect();
            let pane_vps: Vec<PaneLayerViewport> = output
                .panes
                .iter()
                .map(|p| PaneLayerViewport {
                    pane_id: p.pane_id,
                    is_viewer: p.kind == PaneContentKind::Viewer,
                    rect: rect_to_px(p.rect, ppp),
                })
                .collect();
            win.content_rect_pts = output.content;
            let desired = win.desired_mode(roots.is_empty());

            win.grid.set_show_original(win.ui.diagnostics.grid_show_original);
            win.grid.set_paired_items_arc(Arc::clone(&self.snapshot.raw_jpg_paired_arc));
            win.grid.set_copy_rail_roles_arc(Arc::clone(&win.visible_rail_roles_grid));

            let split_rects_pts = match (output.content, output.split_secondary) {
                (Some(l), Some(r)) => Some((l, r)),
                _ if output.panes.len() >= 2 => {
                    let grid_r = output
                        .panes
                        .iter()
                        .find(|p| p.kind == PaneContentKind::Grid)
                        .map(|p| p.rect)
                        .unwrap_or(output.panes[0].rect);
                    let viewer_r = output
                        .panes
                        .iter()
                        .find(|p| p.kind == PaneContentKind::Viewer)
                        .map(|p| p.rect)
                        .unwrap_or(output.panes[1].rect);
                    Some((grid_r, viewer_r))
                }
                _ => None,
            };
            let mut split_rects_px = None;
            let content = if desired == ActiveMode::Split && output.panes.len() >= 2 {
                win.viewer_rect_pts = output
                    .panes
                    .iter()
                    .find(|p| p.focused && p.kind == PaneContentKind::Viewer)
                    .or_else(|| output.panes.iter().find(|p| p.kind == PaneContentKind::Viewer))
                    .map(|p| p.rect);
                if let Some(fg) = output
                    .panes
                    .iter()
                    .find(|p| p.focused && p.kind == PaneContentKind::Grid)
                {
                    win.last_grid_rect_pts = Some(fg.rect);
                    win.grid.set_viewport(fg.rect.width() as f64, fg.rect.height() as f64, f64::from(ppp));
                }
                if let Some((l, r)) = split_rects_pts {
                    split_rects_px = Some((rect_to_px(l, ppp), rect_to_px(r, ppp)));
                }
                let mut union_all = rect_to_px(output.panes[0].rect, ppp);
                for p in &output.panes[1..] {
                    union_all = union_px(union_all, rect_to_px(p.rect, ppp));
                }
                union_all
            } else if desired == ActiveMode::Split
                && let Some((left_r, right_r)) = split_rects_pts
            {
                win.viewer_rect_pts = Some(right_r);
                win.last_grid_rect_pts = Some(left_r);
                win.grid.set_viewport(left_r.width() as f64, left_r.height() as f64, f64::from(ppp));
                let left_px = rect_to_px(left_r, ppp);
                let right_px = rect_to_px(right_r, ppp);
                split_rects_px = Some((left_px, right_px));
                union_px(left_px, right_px)
            } else {
                win.viewer_rect_pts = output.content;
                if let Some(rect) = output.content {
                    if desired == ActiveMode::Grid {
                        win.last_grid_rect_pts = Some(rect);
                        win.grid.set_viewport(rect.width() as f64, rect.height() as f64, f64::from(ppp));
                    }
                    rect_to_px(rect, ppp)
                } else {
                    PxRect::default()
                }
            };

            let mut reveal_ran = false;
            if pass == 0
                && desired == ActiveMode::Grid
                && let Some(pt) = win.pending_transition.as_ref()
                && pt.direction == TransitionDirection::ViewerToGrid
            {
                win.grid.reveal(pt.item_index as u32);
                reveal_ran = true;
            }

            let exact_img_rect = win.viewer_rect_pts.or(win.content_rect_pts).and_then(|vp_r| {
                if vp_r.width() < 1.0 || vp_r.height() < 1.0 {
                    return None;
                }
                let [rx, ry, rw, rh] =
                    win.viewer.canvas_image_rect([vp_r.width() * ppp, vp_r.height() * ppp], viewer_img_px);
                Some(egui::Rect::from_min_size(
                    egui::Pos2::new(vp_r.min.x + rx / ppp, vp_r.min.y + ry / ppp),
                    egui::Vec2::new((rw / ppp).max(1.0), (rh / ppp).max(1.0)),
                ))
            });
            win.ui.extra.viewer_image_rect = exact_img_rect;

            let live_crop_editing = win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging;
            if win.viewer.crop_editing() != live_crop_editing {
                win.viewer.set_crop_editing(live_crop_editing);
                win.dirty = true;
            }
            win.viewer.set_diagnostics(ViewerDiagnostics {
                focus_peaking: win.ui.diagnostics.focus_peaking,
                focus_peaking_strength: win.ui.diagnostics.peaking_strength_f32(),
                clipping_warning: win.ui.diagnostics.clipping_warnings,
                active_zones_mask: win.ui.diagnostics.effective_zones_mask(),
                pixel_grid: true,
                loupe_enabled: win.ui.diagnostics.loupe_100,
                loupe_size_px: 220.0 * ppp,
            });
            let pointer_uv = win.ui.viewer_last_pointer.and_then(|pos| {
                let img_r = exact_img_rect?;
                if !img_r.contains(pos) || img_r.width() < 1.0 || img_r.height() < 1.0 {
                    return None;
                }
                Some([
                    ((pos.x - img_r.min.x) / img_r.width()).clamp(0.0, 1.0),
                    ((pos.y - img_r.min.y) / img_r.height()).clamp(0.0, 1.0),
                ])
            });
            win.viewer.set_active_layer_index(win.ui.active_layer_idx);
            let (overlay_layer, overlay_style, overlay_alpha) = resolve_gpu_mask_overlay(&win.ui);
            win.viewer.set_mask_overlay_layer(overlay_layer);
            win.viewer.set_mask_overlay_style(overlay_style, overlay_alpha);
            win.viewer.set_pointer_uv(pointer_uv);
            let (focused_multi_gpu, focused_multi_edited): (Vec<ViewerItem>, HashSet<i64>) =
                if focused_multi_items.len() >= 2 {
                    let mut v_items = Vec::with_capacity(focused_multi_items.len());
                    let mut edited = HashSet::new();
                    for it in &focused_multi_items {
                        let use_comp =
                            win.showing_jpeg_companion && self.snapshot.raw_to_jpeg_companion.contains_key(&it.key);
                        v_items.push(win.viewer_item_for_session(&self.snapshot, it, use_comp));
                        if it.has_edit {
                            edited.insert(it.key);
                        }
                    }
                    (v_items, edited)
                } else {
                    (Vec::new(), HashSet::new())
                };
            let focused_multi_scroll_px =
                win.ui.viewer_multi_scroll_pts.get(&focused_pid).copied().unwrap_or(0.0) * ppp;
            win.viewer.set_multi_items(Arc::new(focused_multi_gpu));
            win.viewer.set_multi_edited_ids(Arc::new(focused_multi_edited));
            win.viewer.set_multi_layout_px(
                MULTI_PAD_TOP_PTS * ppp,
                MULTI_PAD_BOTTOM_PTS * ppp,
                MULTI_PAD_SIDE_PTS * ppp,
                MULTI_GAP_PTS * ppp,
                MULTI_MIN_CELL_PTS * ppp,
            );
            win.viewer.set_multi_scroll_px(focused_multi_scroll_px);

            let pane_rects_now = win.pane_rects_pts.clone();
            let (pg, pv, sec_changed) = win.sync_split_panes(
                &self.snapshot,
                snap_rev,
                &library,
                &ai_cache,
                &lut_resolver,
                &edited_thumbs,
                f64::from(ppp),
                &pane_rects_now,
                desired,
                want_hist_edit,
            );

            final_desired = desired;
            final_pane_vps = pane_vps;
            final_split_rects = split_rects_px;
            final_content = content;
            final_pane_grids = pg;
            final_pane_viewers = pv;

            if pass == 0 {
                let need_repass =
                    (win.grid.params(), win.grid.scroll()) != grid_before || sec_changed || desired != initial_desired || reveal_ran;
                if !need_repass {
                    break;
                }
            } else {
                break;
            }
        }

        let staged_grid_view = win.grid.stage_view();
        let staged_viewer_view = win.viewer.stage_view();
        if final_desired == ActiveMode::Split && !final_pane_vps.is_empty() {
            let focused_pid = win.workspace.focused_pane_id;
            for pv in &final_pane_vps {
                if pv.pane_id == focused_pid {
                    if pv.is_viewer {
                        let v = staged_viewer_view
                            .as_deref()
                            .cloned()
                            .or_else(|| win.viewer.view_slot().latest().map(|v| (*v).clone()))
                            .unwrap_or_else(|| win.viewer.view());
                        final_pane_viewers.insert(focused_pid, v);
                    } else {
                        let v = staged_grid_view
                            .clone()
                            .or_else(|| win.grid.view_slot().latest())
                            .unwrap_or_else(|| Arc::new(win.grid.view()));
                        final_pane_grids.insert(focused_pid, v);
                    }
                }
            }
        }

        let transition_commit = match win.pending_transition.take() {
            Some(pt) if pt.direction == TransitionDirection::GridToViewer && final_desired == ActiveMode::Viewer => {
                let viewer_vp = win
                    .viewer_rect_pts
                    .or(win.content_rect_pts)
                    .map(|r| viewport_px_rect(r, final_ppp));
                if let (Some(from_rect_px), Some(grid_viewport_px), Some(viewer_viewport_px)) =
                    (pt.from_rect_px, pt.grid_viewport_px, viewer_vp)
                {
                    TransitionCommit::Start(ModeTransition {
                        direction: TransitionDirection::GridToViewer,
                        from_rect_px,
                        grid_viewport_px,
                        viewer_viewport_px,
                        item_id: pt.item_id,
                        duration_secs: 0.16,
                    })
                } else {
                    TransitionCommit::Keep
                }
            }
            Some(pt) if pt.direction == TransitionDirection::ViewerToGrid && final_desired == ActiveMode::Grid => {
                let grid_r_opt = win.last_grid_rect_pts.or(win.content_rect_pts);
                let from_rect_px = grid_r_opt.and_then(|r| {
                    grid_tile_image_rect_px(win, pt.item_index, &self.snapshot, Some(&edited_thumbs), r, final_ppp)
                });
                let grid_viewport_px = grid_r_opt.map(|r| viewport_px_rect(r, final_ppp));
                if let (Some(from_rect_px), Some(grid_viewport_px), Some(viewer_viewport_px)) =
                    (from_rect_px, grid_viewport_px, pt.viewer_viewport_px)
                {
                    TransitionCommit::Start(ModeTransition {
                        direction: TransitionDirection::ViewerToGrid,
                        from_rect_px,
                        grid_viewport_px,
                        viewer_viewport_px,
                        item_id: pt.item_id,
                        duration_secs: 0.16,
                    })
                } else {
                    TransitionCommit::Keep
                }
            }
            Some(_) => TransitionCommit::Cancel,
            None => TransitionCommit::Keep,
        };

        let magnifier_commit = Some(final_gpu_magnifier.map(|m| magnifier_ui_to_request(m, final_ppp)));
        let layer_commit = LayerFrameCommit {
            mode: final_desired,
            split_rects: final_split_rects,
            pane_viewports: final_pane_vps,
            pane_grid_views: final_pane_grids,
            pane_viewer_views: final_pane_viewers,
            transition: transition_commit,
            magnifier: magnifier_commit,
        };

        // Strictly lazy Develop preview reconciliation: drops all textures immediately when
        // `saved_preview_demand.is_empty()`, otherwise debounces 180 ms on recipe edits and
        // dispatches only visibly demanded B&W styles / B&W film stocks / visible LUTs.
        {
            let selected_photo = win
                .selected
                .and_then(|i| win.items.get(i))
                .filter(|it| it.kind != MediaKind::Video);
            let selected_master_key = selected_photo.map(|it| self.snapshot.master_file_key(it.key));
            let source_long_edge = selected_photo
                .and_then(|it| it.pixel_size)
                .map(|(w, h)| w.max(h))
                .filter(|&d| d > 0)
                .unwrap_or(2400);
            let base_recipe = win.active_edit.as_ref().map(|e| &e.recipe);
            let mut lut_names: HashMap<String, String> = HashMap::new();
            if !saved_preview_demand.visible_lut_ids.is_empty() {
                for l in self.film_luts_ui.iter().chain(self.user_luts_ui.iter()) {
                    lut_names.insert(l.id.clone(), l.name.clone());
                }
            }
            let resolver_dyn: Arc<dyn LutResolver> = Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>;
            let proxy = self.proxy.clone();
            if let Some(delay) = win.look_previews.reconcile(
                &win.ctx,
                &saved_preview_demand,
                selected_master_key,
                base_recipe,
                is_monochrome_sensor,
                as_shot_wb,
                source_long_edge,
                win.last_preview_dragging,
                &self.thumbs,
                &resolver_dyn,
                &lut_names,
                move || {
                    let _ = proxy.send_event(UserEvent::LookPreviewsReady);
                },
            ) {
                let soon = Instant::now() + delay;
                win.next_repaint = Some(win.next_repaint.map_or(soon, |prev| prev.min(soon)));
            }
        }

        // Render the chrome into its texture, at the window's current size.
        let size = win.window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        if win.chrome.as_ref().is_none_or(|c| c.size != (w, h)) {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("chrome"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: CHROME_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = Arc::new(texture.create_view(&wgpu::TextureViewDescriptor::default()));
            win.chrome = Some(ChromeTarget { _texture: texture, view, size: (w, h) });
        }
        let target = win.chrome.as_ref()?.view.clone();
        let jobs = win.ctx.tessellate(final_shapes, final_ppp);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: final_ppp };
        for (tid, deltas) in &merged_textures_delta.set {
            for delta in deltas {
                win.egui.update_texture(&gpu.device, &gpu.queue, *tid, delta);
            }
        }
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("chrome") });
        let mut buffers = win.egui.update_buffers(&gpu.device, &gpu.queue, &mut enc, &jobs, &screen);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("chrome"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            win.egui.render(&mut pass, &jobs, &screen);
        }
        for tid in &merged_textures_delta.free {
            win.egui.free_texture(tid);
        }
        buffers.push(enc.finish());
        gpu.queue.submit(buffers);

        if !self.first_present {
            trace(self.started, "chrome rendered");
        }
        win.renderer.set_liquid_glass(
            LiquidGlassConfig {
                enabled: self.settings.liquid_glass_transparency,
                reduce_transparency: win.ui.extra.reduce_transparency,
                scale_factor: final_ppp,
            },
            final_glass,
        );
        let layer_handle_commit = win.layer.clone();
        let grid_slot = win.grid.view_slot();
        let viewer_slot = win.viewer.view_slot();
        let ticket = win.renderer.update_with_sync(
            FrameUpdate { size: Some((w, h)), chrome: Some(target), content: Some(final_content) },
            move || {
                if let Some(gv) = staged_grid_view {
                    grid_slot.publish(gv);
                }
                if let Some(vv) = staged_viewer_view {
                    viewer_slot.publish(vv);
                }
                layer_handle_commit.apply_commit(layer_commit);
            },
        );
        win.last_ticket = ticket;
        if win.ui.animate_overlay {
            win.dirty = true;
        } else if win.video_player.as_ref().is_some_and(|(_, p)| p.is_playing()) {
            let soon = Instant::now() + Duration::from_millis(100);
            win.next_repaint = Some(win.next_repaint.map_or(soon, |prev| prev.min(soon)));
        }
        win.chrome_ms.push(t0.elapsed().as_secs_f32() * 1000.0);
        if win.chrome_ms.len() > 100_000 {
            win.chrome_ms.drain(..50_000);
        }
        #[cfg(target_os = "macos")]
        if self.focused == Some(id) {
            self.sync_menu_state();
        }
        self.sync_viewport_thumbnails(false);
        Some((ticket, saved_actions, saved_keys))
    }

    #[cfg(target_os = "macos")]
    fn sync_menu_state(&self) {
        let Some(menu) = &self.menu else { return };
        let win = self.focused.and_then(|id| self.windows.get(&id));
        let text_focus = win.is_some_and(|w| w.ctx.egui_wants_keyboard_input());
        let has_selection = win.is_some_and(|w| !w.grid.selection().is_empty() || w.selected.is_some());
        let selected_item = win.and_then(|w| w.selected.and_then(|i| w.items.get(i)));
        let in_viewer = win.is_some_and(|w| w.is_viewing() || w.is_split());
        let is_video = selected_item.is_some_and(|it| it.kind == MediaKind::Video);
        let can_undo_edit = text_focus
            || win.is_some_and(|w| w.active_edit.as_ref().is_some_and(|e| e.history.can_undo()))
            || !self.triage_undo.is_empty();
        let can_redo_edit = text_focus
            || win.is_some_and(|w| w.active_edit.as_ref().is_some_and(|e| e.history.can_redo()))
            || !self.triage_redo.is_empty();
        let can_paste_develop = self.copied_recipe.is_some() && has_selection;
        let can_reopen_tab = win.is_some_and(|w| w.workspace.can_reopen_closed_tab());
        let selected_has_edit =
            win.is_some_and(|w| w.active_edit.as_ref().is_some_and(|e| !e.recipe.is_visually_neutral()));
        let edit_disabled = win.is_some_and(Win::is_edit_mode_disabled);
        menu.release_modal(win.is_some_and(|w| w.ui.blocks_commands()));

        menu.set_command_enabled(catalog::EDIT_UNDO, can_undo_edit);
        menu.set_command_enabled(catalog::EDIT_REDO, can_redo_edit);
        menu.set_command_enabled(catalog::DEVELOP_PASTE, can_paste_develop);
        menu.set_command_enabled(catalog::DEVELOP_PASTE_SELECTIVE, can_paste_develop);
        menu.set_command_enabled(catalog::VIEW_TOGGLE_EDIT, !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_TOGGLE_COMPARE, !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_BEFORE_TOGGLE, !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_FOCUS_PEAKING, in_viewer && !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_CLIPPING_WARNING, in_viewer && !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_SURROUND_CYCLE, in_viewer);
        menu.set_command_enabled(catalog::VIEW_CYCLE_LOG, in_viewer && is_video);
        for cmd in [
            catalog::DEVELOP_AUTO_LIGHT,
            catalog::DEVELOP_AUTO_WB,
            catalog::DEVELOP_AUTO_STRAIGHTEN,
            catalog::DEVELOP_EXPORT_LUT,
        ] {
            menu.set_command_enabled(cmd, has_selection && !edit_disabled);
        }
        for cmd in [
            catalog::DEVELOP_COPY,
            catalog::DEVELOP_SYNC_SELECTED,
            catalog::DEVELOP_EXPORT_SHEET,
            catalog::ITEM_RATE,
            catalog::ITEM_LABEL,
            catalog::ITEM_REJECT,
            catalog::ITEM_BIN,
            catalog::COPY_CREATE,
            catalog::ITEM_NOTE_POPOVER,
            catalog::EDIT_COPY_FILENAME,
            catalog::EDIT_COPY_PATH,
        ] {
            menu.set_command_enabled(cmd, has_selection);
        }
        menu.set_command_enabled(catalog::APP_CHECK_UPDATES, self.updater.state().can_check);
        menu.set_command_enabled(catalog::DEVELOP_RESET, selected_has_edit && !edit_disabled);
        menu.set_command_enabled(catalog::TAB_REOPEN, can_reopen_tab);
        // A sheet or confirmation owns the window: grey out everything except
        // close/cancel, quit, settings and text editing. (Re-run on every
        // frame, so it also re-enables the items once the sheet closes.)
        let modal = win.is_some_and(|w| w.ui.blocks_commands());
        // Clipboard/select-all items stay enabled (re-enabling them when a sheet's
        // field gains focus would need extra state); dispatch drops them when no
        // text field has focus. Undo/Redo are recomputed above every frame.
        menu.block_for_modal(modal, |cmd| {
            command_allowed_under_modal(cmd, text_focus || !matches!(cmd, catalog::EDIT_UNDO | catalog::EDIT_REDO))
        });
    }

    fn submit_live_preview_for_window(&mut self, id: WindowId) {
        let Some(win) = self.windows.get_mut(&id) else { return };
        let Some(edit) = &win.active_edit else { return };
        let uses_gpu_viewer = win.uses_gpu_viewer_for_selected();
        let split_active = win.is_split() && !win.ui.focus_mode;
        let navigator_visible =
            win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && win.ui.navigator_open;
        let filmstrip_visible = win.ui.filmstrip_pinned || win.ui.filmstrip_peeked;
        let compute_histogram = !uses_gpu_viewer
            && win.ui.inspector
            && win.ui.inspector_face == InspectorFace::Edit
            && !win.is_edit_mode_disabled();
        let useful = !uses_gpu_viewer || split_active || navigator_visible || filmstrip_visible || compute_histogram;
        if !useful {
            return;
        }
        let is_raw = win
            .selected
            .and_then(|i| win.items.get(i))
            .is_some_and(|it| it.kind == MediaKind::Raw);
        let as_shot_wb = win.layer.as_shot_wb_slot().get();
        let ext = (!win.external_masks.faces.is_empty()
            || win.external_masks.subject.is_some()
            || win.external_masks.people.is_some()
            || !win.external_masks.selections.is_empty())
        .then(|| Arc::new(win.external_masks.clone()));
        let item_key = edit.item_key;
        let master_key = edit.file_key;
        let recipe = edit.recipe.clone();
        let recipe_hash = recipe.content_hash();
        if compute_histogram {
            win.pending_grid_hist_sig = Some((item_key, recipe_hash.clone()));
        }
        self.latest_requested_edited_hash.insert(item_key, recipe_hash);
        self.live_thumb_worker.submit(LiveThumbJob {
            item_key,
            master_key,
            recipe,
            lut_resolver: Arc::clone(&self.lut_resolver),
            external_masks: ext,
            is_raw,
            as_shot_wb,
            compute_histogram,
        });
    }

    fn handle_actions(&mut self, event_loop: &ActiveEventLoop, id: WindowId, actions: Vec<Action>, keys: Vec<CommandId>) {
        // Anything that acts on the grid's items sees the search the user has typed so far.
        let acts_on_items = !keys.is_empty()
            || actions.iter().any(|a| {
                matches!(
                    a,
                    Action::Command(..)
                        | Action::GridClick { .. }
                        | Action::GridMarqueeSelect { .. }
                        | Action::GridSelectIndex(_)
                        | Action::GridDragStart { .. }
                        | Action::GridContextReveal { .. }
                        | Action::GridNav { .. }
                        | Action::DragOut(_)
                )
            });
        if acts_on_items {
            self.flush_pending_filter_sync(id);
        }
        let blocked = self.windows.get(&id).is_some_and(|w| w.ui.blocks_commands());
        let text_focus = self.windows.get(&id).is_some_and(|w| w.ctx.egui_wants_keyboard_input());
        for key in keys {
            if blocked && !command_allowed_under_modal(key, text_focus) {
                continue;
            }
            self.dispatch(event_loop, Some(id), key, Vec::new());
        }
        let mut hover_preview_requested = false;
        for action in actions {
            match action {
                Action::Command(cmd, args) => self.dispatch(event_loop, Some(id), cmd, args),
                Action::DragOut(paths) => self.begin_drag_out(id, &paths),
                Action::StartWindowDrag => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let _ = win.window.drag_window();
                        win.release_pointer = true;
                        win.dirty = true;
                    }
                }
                Action::ZoomWindow => {
                    if let Some(win) = self.windows.get(&id) {
                        #[cfg(target_os = "macos")]
                        mac::zoom(&win.window);
                        #[cfg(not(target_os = "macos"))]
                        win.window.set_maximized(!win.window.is_maximized());
                    }
                }
                Action::Reveal(path) => reveal_path(&path),
                Action::OpenUrl(url) => open_external_url(&url),
                Action::DownloadUpdate => {
                    self.updater.start_download();
                    self.mark_all_dirty();
                }
                Action::InstallUpdate => {
                    match self.updater.install_and_relaunch() {
                        Ok(true) => {
                            self.dispatch(event_loop, Some(id), catalog::APP_QUIT, Vec::new());
                        }
                        Ok(false) => {}
                        Err(err) => {
                            eprintln!("mirume: update install failed: {err}");
                            self.mark_all_dirty();
                        }
                    }
                }
                Action::CopyText(text) => {
                    self.copy_text_for_window(id, &text);
                    let msg = if text.contains('/') || text.contains('\\') {
                        self.tr.t("toast-copied-path")
                    } else {
                        self.tr.t("toast-copied-filename")
                    };
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.push_toast(msg);
                        win.dirty = true;
                    }
                }
                Action::CopyMediaToClipboard => self.copy_selected_media_to_clipboard(id),
                Action::CopyFilenameToClipboard => self.copy_selected_filenames_to_clipboard(id),
                Action::CopyPathToClipboard => self.copy_selected_paths_to_clipboard(id),
                Action::Settings(s) => self.apply_settings(s),

                // ---- Projects (.mirume) ----
                Action::NewProject => {
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_title(self.tr.t("cmd-project-new"))
                        .set_file_name("Untitled.mirume")
                        .add_filter("Mirume Project", &["mirume"])
                        .save_file()
                    {
                        if let Ok(mut s) = self.session.lock()
                            && let Err(e) = s.create_project(&dest)
                        {
                            eprintln!("mirume: create_project: {e}");
                        }
                        self.refresh_snapshot(None);
                        self.prefs.recent_projects = self.recent_projects.clone();
                        self.save_prefs_from_focused(true);
                        self.mark_all_dirty();
                    }
                }
                Action::OpenProject(path_opt) => {
                    let picked = path_opt.or_else(|| {
                        rfd::FileDialog::new()
                            .set_title(self.tr.t("cmd-project-open"))
                            .add_filter("Mirume Project", &["mirume", "imagelancer"])
                            .pick_file()
                    });
                    if let Some(path) = picked {
                        self.open_project_path(path);
                    }
                }
                Action::SaveProjectAs => {
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_title(self.tr.t("cmd-project-save-as"))
                        .set_file_name("Project.mirume")
                        .add_filter("Mirume Project", &["mirume"])
                        .save_file()
                    {
                        if let Ok(mut s) = self.session.lock()
                            && let Err(e) = s.save_project_as(&dest)
                        {
                            eprintln!("mirume: save_project_as: {e}");
                        }
                        self.refresh_snapshot(None);
                        self.prefs.recent_projects = self.recent_projects.clone();
                        self.save_prefs_from_focused(true);
                        self.mark_all_dirty();
                    }
                }

                // ---- Sidebar, Multi-Scope, Albums, Album Groups & Smart Albums ----
                Action::SetScope(scope) => {
                    let needs_remote = matches!(
                        scope,
                        SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) | SidebarScope::ImmichBin
                    ) && self.snapshot.immich_connected
                        && !self.snapshot.immich_remote_loaded;
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        win.last_scope_anchor = scope.clone();
                        let tab = win.tab_mut();
                        tab.scope = scope;
                        tab.multi_scopes.clear();
                        tab.viewing = false;
                        if !needs_remote {
                            win.sync_items(&self.snapshot);
                            win.restore_tab_scroll_anchor(true);
                        }
                        win.dirty = true;
                    }
                    if needs_remote {
                        self.refresh_snapshot(None);
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::ToggleMultiScope { scope, range } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        if range {
                            let ordered = flatten_visible_sidebar_scopes(&win.ui, &self.snapshot, &self.camera_cards_ui);
                            let anchor = if ordered.contains(&win.last_scope_anchor) {
                                win.last_scope_anchor.clone()
                            } else {
                                win.tab().scope.clone()
                            };
                            if let (Some(a), Some(b)) = (
                                ordered.iter().position(|s| *s == anchor),
                                ordered.iter().position(|s| *s == scope),
                            ) {
                                let (lo, hi) = (a.min(b), a.max(b));
                                let tab = win.tab_mut();
                                tab.multi_scopes = ordered[lo..=hi].to_vec();
                                tab.scope = scope;
                            } else {
                                let tab = win.tab_mut();
                                if tab.multi_scopes.is_empty() && tab.scope != scope {
                                    tab.multi_scopes.push(tab.scope.clone());
                                }
                                if !tab.multi_scopes.contains(&scope) {
                                    tab.multi_scopes.push(scope.clone());
                                }
                                tab.scope = scope;
                            }
                        } else {
                            let tab = win.tab_mut();
                            if tab.multi_scopes.is_empty() && tab.scope != scope {
                                tab.multi_scopes.push(tab.scope.clone());
                            }
                            if let Some(pos) = tab.multi_scopes.iter().position(|s| *s == scope) {
                                tab.multi_scopes.remove(pos);
                                if tab.multi_scopes.len() == 1 {
                                    tab.scope = tab.multi_scopes.remove(0);
                                }
                            } else {
                                tab.multi_scopes.push(scope.clone());
                                tab.scope = scope.clone();
                                win.last_scope_anchor = scope;
                            }
                        }
                        win.tab_mut().viewing = false;
                        win.sync_items(&self.snapshot);
                        win.restore_tab_scroll_anchor(true);
                        win.dirty = true;
                    }
                    if self.snapshot.immich_connected
                        && !self.snapshot.immich_remote_loaded
                        && self.any_window_uses_immich_scope()
                    {
                        self.refresh_snapshot(None);
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::OpenInNewTab(scope) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        win.workspace.new_tab(scope.clone());
                        win.last_scope_anchor = scope;
                        win.activate_current_tab(&self.snapshot, false);
                        win.dirty = true;
                    }
                    if self.snapshot.immich_connected
                        && !self.snapshot.immich_remote_loaded
                        && self.any_window_uses_immich_scope()
                    {
                        self.refresh_snapshot(None);
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::OpenInSplit(scope) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        let new_tab = WorkspaceTab::new(0, scope);
                        win.workspace.split_focused_pane_with_tab(WorkspaceSplitAxis::Horizontal, new_tab, false);
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
                Action::SetFilter(filter) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        // Typing in search refilters once the keystrokes pause, not per key
                        // (a 300k-item refilter per keystroke stutters the field).
                        let search_only = {
                            let cur = &win.tab().filter;
                            cur.search != filter.search
                                && GridFilter { search: cur.search.clone(), ..filter.clone() } == *cur
                        };
                        let debounce = search_only && !filter.search.trim().is_empty();
                        win.tab_mut().filter = filter;
                        if debounce {
                            win.filter_sync_due = Some(Instant::now() + SEARCH_DEBOUNCE);
                            win.dirty = true;
                        } else {
                            win.filter_sync_due = None;
                            win.sync_items(&self.snapshot);
                        }
                    }
                }
                Action::SearchChanged(q) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let debounce = !q.trim().is_empty();
                        win.tab_mut().filter.search = q;
                        if debounce {
                            win.filter_sync_due = Some(Instant::now() + SEARCH_DEBOUNCE);
                            win.dirty = true;
                        } else {
                            win.filter_sync_due = None;
                            win.sync_items(&self.snapshot);
                        }
                    }
                }
                Action::CreateAlbum(name) => {
                    let trimmed = name.trim().to_owned();
                    if !trimmed.is_empty() {
                        let proxy = self.proxy.clone();
                        self.db_writer.submit(&self.library, move |lib| {
                            match lib.create_album(&trimmed, None) {
                                Ok(rec) => {
                                    let _ = proxy.send_event(UserEvent::AlbumCreated {
                                        window: id,
                                        album_key: rec.key,
                                    });
                                }
                                Err(e) => eprintln!("mirume: create_album: {e}"),
                            }
                        });
                    }
                }
                Action::CreateAlbumGroup { name, parent_key } => {
                    let trimmed = name.trim().to_owned();
                    if !trimmed.is_empty() {
                        self.db_writer.submit(&self.library, move |lib| {
                            if let Err(e) = lib.create_album_group(&trimmed, parent_key) {
                                eprintln!("mirume: create_album_group: {e}");
                            }
                        });
                        self.refresh_snapshot(None);
                    }
                }
                Action::MoveAlbumToGroup { album_key, group_key } => {
                    self.db_writer.submit(&self.library, move |lib| {
                        if let Err(e) = lib.move_album(album_key, group_key) {
                            eprintln!("mirume: move_album: {e}");
                        }
                    });
                    self.refresh_snapshot(None);
                }
                Action::NewAlbumWithSelected(name) => {
                    let trimmed = name.trim().to_owned();
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    if !trimmed.is_empty() {
                        let mut seen = HashSet::with_capacity(keys.len());
                        let masters: Vec<i64> = keys
                            .into_iter()
                            .map(|k| self.snapshot.master_file_key(k))
                            .filter(|k| seen.insert(*k))
                            .collect();
                        let proxy = self.proxy.clone();
                        self.db_writer.submit(&self.library, move |lib| {
                            if let Ok(rec) = lib.create_album(&trimmed, None) {
                                let _ = lib.add_to_album_batch(rec.key, &masters);
                                let _ = proxy.send_event(UserEvent::AlbumCreated {
                                    window: id,
                                    album_key: rec.key,
                                });
                            }
                        });
                    }
                }
                Action::RenameAlbum { key, name } => {
                    let trimmed = name.trim().to_owned();
                    if !trimmed.is_empty() {
                        if let Some(alb) = self.snapshot.sidebar_data.albums.iter_mut().find(|a| a.key == key) {
                            alb.name = trimmed.clone();
                        }
                        self.db_writer.submit(&self.library, move |lib| {
                            let _ = lib.rename_album(key, &trimmed);
                        });
                        self.mark_all_dirty();
                        self.refresh_snapshot(None);
                    }
                }
                Action::DeleteAlbum(album_key) => {
                    self.snapshot.sidebar_data.albums.retain(|a| a.key != album_key);
                    self.snapshot.album_memberships.remove(&album_key);
                    for win in self.windows.values_mut() {
                        win.workspace.for_each_tab_mut(|tab| {
                            if tab.scope == SidebarScope::Album(album_key) {
                                tab.scope = SidebarScope::AllMedia;
                            }
                            tab.multi_scopes.retain(|s| *s != SidebarScope::Album(album_key));
                        });
                    }
                    self.db_writer.submit(&self.library, move |lib| {
                        if let Err(e) = lib.delete_album(album_key) {
                            eprintln!("mirume: delete_album: {e}");
                        }
                    });
                    self.sync_windows_from_current_snapshot();
                    self.refresh_snapshot(None);
                }
                Action::DeleteAlbumGroup(group_key) => {
                    self.snapshot.sidebar_data.album_groups.retain(|g| g.key != group_key);
                    self.db_writer.submit(&self.library, move |lib| {
                        if let Err(e) = lib.delete_album_group(group_key) {
                            eprintln!("mirume: delete_album_group: {e}");
                        }
                    });
                    self.mark_all_dirty();
                    self.refresh_snapshot(None);
                }
                Action::AddSelectedToAlbum(album_key) => {
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    let mut seen = HashSet::with_capacity(keys.len());
                    let masters: Vec<i64> = keys
                        .into_iter()
                        .map(|k| self.snapshot.master_file_key(k))
                        .filter(|k| seen.insert(*k))
                        .collect();
                    let added_count = masters.len();
                    let album_name = self
                        .snapshot
                        .sidebar_data
                        .albums
                        .iter()
                        .find(|a| a.key == album_key)
                        .map(|a| a.name.clone());
                    self.snapshot.patch_album_members_in_memory(album_key, &masters, true);
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.add_to_album_batch(album_key, &masters);
                    });
                    if added_count > 0 {
                        let msg = match album_name {
                            Some(name) => self.tr.t_args("toast-added-to-album-named", &[("name", name.into())]),
                            None => self.tr.t("toast-added-to-album"),
                        };
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.push_toast(msg);
                            win.dirty = true;
                        }
                    }
                    self.sync_windows_from_current_snapshot();
                    self.refresh_snapshot(None);
                }
                Action::RemoveSelectedFromAlbum(album_key) => {
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    let mut seen = HashSet::with_capacity(keys.len());
                    let masters: Vec<i64> = keys
                        .into_iter()
                        .map(|k| self.snapshot.master_file_key(k))
                        .filter(|k| seen.insert(*k))
                        .collect();
                    self.snapshot.patch_album_members_in_memory(album_key, &masters, false);
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.remove_from_album_batch(album_key, &masters);
                    });
                    self.sync_windows_from_current_snapshot();
                    self.refresh_snapshot(None);
                }
                Action::OpenSmartAlbumEditor(key_opt) => {
                    let existing = key_opt.and_then(|k| {
                        self.library
                            .smart_albums()
                            .ok()?
                            .into_iter()
                            .find(|sa| sa.key == k)
                    });
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.smart_album_sheet.open = true;
                        win.ui.smart_album_sheet.editing_key = key_opt;
                        if let Some(rec) = existing {
                            win.ui.smart_album_sheet.name = rec.name;
                            if let Ok(pred) = serde_json::from_str(&rec.predicate_json) {
                                win.ui.smart_album_sheet.predicate = pred;
                            }
                        } else {
                            win.ui.smart_album_sheet.name.clear();
                            win.ui.smart_album_sheet.predicate =
                                mirume_core::smart_album::SmartAlbumPredicate::all(std::iter::empty());
                        }
                        win.dirty = true;
                    }
                }
                Action::SaveSmartAlbum { key, name, predicate } => {
                    let trimmed = name.trim().to_owned();
                    if !trimmed.is_empty() {
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.smart_album_sheet.open = false;
                            win.dirty = true;
                        }
                        let proxy = self.proxy.clone();
                        self.db_writer.submit(&self.library, move |lib| {
                            let res = match key {
                                Some(k) => lib
                                    .update_smart_album_preserving_parent(k, &trimmed, &predicate)
                                    .map(|()| k),
                                None => lib.create_smart_album(&trimmed, &predicate, None).map(|r| r.key),
                            };
                            if let Ok(sa_key) = res {
                                let _ = proxy.send_event(UserEvent::SmartAlbumSaved {
                                    window: id,
                                    smart_album_key: sa_key,
                                });
                            }
                        });
                    }
                }
                Action::DeleteSmartAlbum(sa_key) => {
                    self.snapshot.sidebar_data.smart_albums.retain(|s| s.key != sa_key);
                    self.snapshot.smart_album_memberships.remove(&sa_key);
                    self.snapshot.smart_album_counts.remove(&sa_key);
                    for win in self.windows.values_mut() {
                        win.workspace.for_each_tab_mut(|tab| {
                            if tab.scope == SidebarScope::SmartAlbum(sa_key) {
                                tab.scope = SidebarScope::AllMedia;
                            }
                            tab.multi_scopes.retain(|s| *s != SidebarScope::SmartAlbum(sa_key));
                        });
                    }
                    self.db_writer.submit(&self.library, move |lib| {
                        if let Err(e) = lib.delete_smart_album(sa_key) {
                            eprintln!("mirume: delete_smart_album: {e}");
                        }
                    });
                    self.sync_windows_from_current_snapshot();
                    self.refresh_snapshot(None);
                }

                // ---- Camera Cards & Import / Relink / Duplicates / Capture One / Trash ----
                Action::OpenImportSheet(src_opt) => {
                    self.open_import_sheet_for(id, src_opt);
                }
                Action::PickImportSource => {
                    if let Some(folder) =
                        rfd::FileDialog::new().set_title(self.tr.t("cmd-library-import-media")).pick_folder()
                    {
                        self.open_import_sheet_for(id, Some(folder));
                    }
                }
                Action::PickImportDestination => {
                    if let Some(folder) =
                        rfd::FileDialog::new().set_title(self.tr.t("export-choose-folder")).pick_folder()
                        && let Some(win) = self.windows.get_mut(&id)
                    {
                        win.ui.import_sheet.destination = Some(folder);
                        win.ui.import_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::RunImport {
                    source,
                    destination,
                    subfolder_template,
                    copy_companions,
                    date_prefix_names,
                    skip_duplicates,
                    eject_after,
                } => {
                    let (act_id, cancel) = self.begin_activity(
                        self.tr.t("cmd-library-import-media"),
                        format!("{} -> {}", source.display(), destination.display()),
                        true,
                    );
                    self.active_import_sources.insert(act_id, source.clone());
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.import_sheet.running = true;
                        win.ui.import_sheet.activity_id = Some(act_id);
                        win.ui.import_sheet.completed = 0;
                        win.ui.import_sheet.total_files = 0;
                        win.ui.import_sheet.status = Some("Importing…".to_owned());
                        win.ui.import_sheet.status_is_error = false;
                        win.dirty = true;
                    }
                    let req = CardImportRequest {
                        source,
                        destination,
                        subfolder_template,
                        name_scheme: if date_prefix_names {
                            ImportNameScheme::DatePrefix
                        } else {
                            ImportNameScheme::Original
                        },
                        copy_companions,
                        eject_after,
                        auto_add_and_scan: true,
                    };
                    let handles = self.session_handles.clone();
                    let session = Arc::clone(&self.session);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-import".into()).spawn(move || {
                        let p2 = proxy.clone();
                        let res = handles.run_verified_import_cancellable(&req, skip_duplicates, &cancel, move |done, total| {
                            let frac = (total > 0).then_some(done as f32 / total as f32);
                            let _ = p2.send_event(UserEvent::ActivityUpdate {
                                id: act_id,
                                title: "Import".to_owned(),
                                detail: format!("{done} / {total} files verified"),
                                fraction: frac,
                                finished: false,
                            });
                            let _ = p2.send_event(UserEvent::ImportProgress {
                                window: id,
                                activity_id: act_id,
                                completed: done,
                                total,
                            });
                        });
                        if res.as_ref().is_ok_and(|rep| req.auto_add_and_scan && rep.files_copied > 0) {
                            let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                            s.record_roots_in_project(std::slice::from_ref(&req.destination));
                            s.sync_roots_and_reload();
                        }
                        let (msg, eject_error) = match res {
                            Ok(rep) => {
                                let mb = rep.bytes_copied as f64 / (1024.0 * 1024.0);
                                let mut line = if rep.cancelled {
                                    format!(
                                        "Stopped after importing {} files ({} skipped, {mb:.1} MB)",
                                        rep.files_copied, rep.files_skipped
                                    )
                                } else {
                                    format!(
                                        "Imported {} files ({} skipped, {mb:.1} MB)",
                                        rep.files_copied, rep.files_skipped
                                    )
                                };
                                if rep.ejected {
                                    line.push_str(" · Ejected");
                                } else if let Some(ref err) = rep.eject_error {
                                    line.push_str(&format!(" · Eject failed: {err}"));
                                }
                                (Ok(line), rep.eject_error)
                            }
                            Err(e) => (Err(e.to_string()), None),
                        };
                        let _ = proxy.send_event(UserEvent::ImportFinished {
                            window: id,
                            activity_id: act_id,
                            result: msg,
                            eject_error,
                        });
                    });
                }
                Action::EjectVolume(mount_path) => {
                    let label = mount_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| mount_path.display().to_string());
                    let (act_id, _) = self.begin_activity(
                        self.tr.t("sidebar-eject-card"),
                        format!("Ejecting {label}…"),
                        false,
                    );
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-eject".into()).spawn(move || {
                        let result = mirume_fsio::volume::eject_volume(&mount_path).map_err(|e| e.to_string());
                        if let Err(ref e) = result {
                            eprintln!("mirume: eject {}: {e}", mount_path.display());
                        }
                        let _ = proxy.send_event(UserEvent::VolumeEjectFinished {
                            mount_path,
                            activity_id: act_id,
                            result,
                        });
                    });
                }
                Action::OpenRelinkSheet => {
                    let missing = self.snapshot.missing_items.len();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.relink_sheet.open = true;
                        win.ui.relink_sheet.missing_count = missing;
                        win.ui.relink_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::PickRelinkFolder => {
                    if let Some(folder) =
                        rfd::FileDialog::new().set_title(self.tr.t("cmd-library-relink")).pick_folder()
                        && let Some(win) = self.windows.get_mut(&id)
                    {
                        win.ui.relink_sheet.search_folder = Some(folder);
                        win.ui.relink_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::RunRelink(folder) => {
                    self.spawn_relink_folder(id, folder);
                }
                Action::OpenDuplicatesSheet => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.duplicates_sheet.open = true;
                        win.ui.duplicates_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::ScanDuplicates => {
                    let (act_id, _) = self.begin_activity(self.tr.t("cmd-library-duplicates"), "Scanning…", false);
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.duplicates_sheet.scanning = true;
                        win.ui.duplicates_sheet.status = Some("Hashing size-matched candidates…".to_owned());
                        win.dirty = true;
                    }
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-dupes".into()).spawn(move || {
                        let result = handles
                            .scan_duplicates()
                            .map(build_duplicate_groups_ui)
                            .map_err(|e| e.to_string());
                        let _ = proxy.send_event(UserEvent::DuplicatesFinished {
                            window: id,
                            activity_id: act_id,
                            result,
                        });
                    });
                }
                Action::TrashDuplicates(keys) => {
                    if !keys.is_empty() {
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.duplicates_sheet.status = Some(format!("Moving {} duplicates to Trash…", keys.len()));
                            win.dirty = true;
                        }
                        self.spawn_trash_items(Some(id), keys, Vec::new(), true);
                    }
                }
                Action::OpenCaptureOneSheet => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.capture_one_sheet.open = true;
                        win.ui.capture_one_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::PickCaptureOneCatalog => {
                    if let Some(file) = rfd::FileDialog::new()
                        .set_title(self.tr.t("cmd-library-import-capture-one"))
                        .add_filter("Capture One Catalog", &["cocatalogdb", "cocatalog"])
                        .pick_file()
                    {
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.capture_one_sheet.catalog_path = Some(file.clone());
                            win.ui.capture_one_sheet.folder_mappings.clear();
                            win.ui.capture_one_sheet.status = Some("Inspecting Capture One catalog…".to_owned());
                            win.dirty = true;
                        }
                        let handles = self.session_handles.clone();
                        let proxy = self.proxy.clone();
                        let _ = std::thread::Builder::new().name("mirume-c1-inspect".into()).spawn(move || {
                            let result = handles
                                .inspect_capture_one(&file)
                                .map(|insp| {
                                        let collection_count =
                                            insp.albums.len() + insp.smart_albums.len() + insp.groups.len();
                                        let mappings = insp
                                            .roots
                                            .into_iter()
                                            .map(|r| (r.prefix, r.suggested_local_path.map(PathBuf::from)))
                                            .collect();
                                        CaptureOneInspectionUi {
                                            total_images: insp.total_images,
                                            collection_count,
                                            mappings,
                                        }
                                    })
                                .map_err(|e| e.to_string());
                            let _ = proxy.send_event(UserEvent::CaptureOneInspected {
                                window: id,
                                catalog_path: file,
                                result,
                            });
                        });
                    }
                }
                Action::RunCaptureOneImport(catalog_path) => {
                    let (activity_id, _) = self.begin_activity(
                        self.tr.t("cmd-library-import-capture-one"),
                        catalog_path.display().to_string(),
                        false,
                    );
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.capture_one_sheet.status = Some("Importing Capture One catalog…".to_owned());
                        win.dirty = true;
                    }
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-c1-import".into()).spawn(move || {
                        let result = handles
                            .import_capture_one(&catalog_path, None, &CaptureOneImportOptions::default())
                            .map_err(|e| e.to_string());
                        let _ = proxy.send_event(UserEvent::CaptureOneImported {
                            window: id,
                            activity_id,
                            result,
                        });
                    });
                }
                Action::PutBackFromTrash => {
                    let (activity_id, _) = self.begin_activity("Put Back from Trash", "Restoring files…", false);
                    let handles = self.session_handles.clone();
                    let session = Arc::clone(&self.session);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-putback".into()).spawn(move || {
                        let moves = session
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pop_last_trash_moves();
                        let (restored, error) = match moves {
                            Some(moves) => {
                                let total = moves.len();
                                let failed = mirume_fsio::TrashGate::put_back(&moves);
                                let restored = total.saturating_sub(failed.len());
                                if restored > 0
                                    && let Ok(stats) = handles.scan_roots(None)
                                {
                                    session
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .record_scan_result(stats);
                                }
                                (restored, None)
                            }
                            None => (0, None),
                        };
                        let _ = proxy.send_event(UserEvent::PutBackFinished {
                            activity_id,
                            restored,
                            error,
                        });
                    });
                }
                Action::MoveSelectedToOsTrash => {
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    if !keys.is_empty() {
                        let mut master_keys = Vec::new();
                        let mut seen_masters = HashSet::new();
                        let mut copy_ids = Vec::new();
                        for k in keys {
                            match self.snapshot.resolve_item_target(k) {
                                (_, Some(cid), _) => copy_ids.push(cid.to_owned()),
                                (mk, None, _) => {
                                    if seen_masters.insert(mk) {
                                        master_keys.push(mk);
                                    }
                                }
                            }
                        }
                        self.spawn_trash_items(Some(id), master_keys, copy_ids, false);
                    }
                }

                // ---- Foreign XMP (Lightroom crs:) ----
                Action::ResolveForeignXmp { item_key, import_theirs } => {
                    let master_key = self.snapshot.master_file_key(item_key);
                    let meta_opt = self
                        .snapshot
                        .item_by_key(item_key)
                        .or_else(|| self.snapshot.item_by_key(master_key))
                        .map(|it| (it.path.clone(), it.kind == MediaKind::Raw, it.orientation));
                    if let Some((path, is_raw, orientation)) = meta_opt {
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.foreign_xmp = None;
                            win.dirty = true;
                        }
                        let handles = self.session_handles.clone();
                        let proxy = self.proxy.clone();
                        let _ = std::thread::Builder::new().name("mirume-foreign-xmp".into()).spawn(move || {
                            let imported = handles
                                .resolve_foreign_xmp_with_meta(
                                    master_key,
                                    &path,
                                    is_raw,
                                    orientation,
                                    import_theirs,
                                )
                                .ok()
                                .flatten();
                            let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                                window: id,
                                item_key,
                                recipe: imported.map(Box::new),
                                external_masks: None,
                                face_count: None,
                                clear_foreign_xmp: true,
                            });
                        });
                    }
                }

                // ---- Grid interactions ----
                Action::GridClick { pos, shift, toggle, double } => {
                    let snap_rev = self.library.revision();
                    let lib = Arc::clone(&self.library);
                    let ai_cache = Arc::clone(&self.ai_cache);
                    if let Some(win) = self.windows.get_mut(&id) {
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid)) {
                            win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                        }
                        let hit = win.grid.click(pos[0] as f64, pos[1] as f64, GridModifiers { extend: shift, toggle });
                        let focus = win.grid.focus().map(|i| i as usize);
                        win.set_selected(&self.snapshot, focus, false);
                        if double && matches!(hit, Some(Hit::Tile(_))) && win.selected.is_some() {
                            let focused_pid = win.workspace.focused_pane_id;
                            if !win.workspace.pane_has_linked_viewer(focused_pid) {
                                win.sync_edit_for_selection(&lib, &self.snapshot, Some(&ai_cache));
                                if !win.is_split() {
                                    win.queue_grid_to_viewer_transition(&self.snapshot);
                                }
                                win.tab_mut().viewing = true;
                            }
                            win.sync_video_player();
                            win.dirty = true;
                        }
                        win.ui.focus_area = if win.is_viewing() {
                            KeyboardFocusArea::Viewer
                        } else {
                            KeyboardFocusArea::Grid
                        };
                    }
                }
                Action::GridMarqueeSelect { min, max, additive } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid)) {
                            win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                        }
                        let local_x0 = f64::from(min[0].min(max[0]));
                        let local_y0 = f64::from(min[1].min(max[1]));
                        let local_x1 = f64::from(min[0].max(max[0]));
                        let local_y1 = f64::from(min[1].max(max[1]));
                        let (mut x0, mut y0) = win.grid.to_document(local_x0, local_y0);
                        let (mut x1, mut y1) = win.grid.to_document(local_x1, local_y1);
                        if let Some((origin, origin_scroll, _)) = &win.marquee_base_selection
                            && let Some(grid_rect) = win.last_grid_rect_pts.or(win.content_rect_pts)
                            && let Some(cur_pos) =
                                win.ctx.input(|i| i.pointer.latest_pos().or_else(|| i.pointer.interact_pos()))
                        {
                            let origin_x = f64::from(origin.x - grid_rect.min.x);
                            let cur_x = f64::from(cur_pos.x - grid_rect.min.x);
                            x0 = origin_x.min(cur_x);
                            x1 = origin_x.max(cur_x);
                            let origin_doc_y = f64::from(origin.y - grid_rect.min.y) + *origin_scroll;
                            let cur_doc_y = f64::from(cur_pos.y - grid_rect.min.y) + win.grid.scroll();
                            y0 = origin_doc_y.min(cur_doc_y);
                            y1 = origin_doc_y.max(cur_doc_y);
                        }
                        let base = if additive {
                            win.marquee_base_selection.as_ref().map(|(_, _, s)| s)
                        } else {
                            None
                        };
                        let cmd_toggle = additive && win.ctx.input(|i| i.modifiers.command && !i.modifiers.shift);
                        win.grid.select_marquee_doc_rect(x0, y0, x1, y1, base, cmd_toggle);
                        let focus = win.grid.focus().map(|i| i as usize);
                        win.set_selected(&self.snapshot, focus, false);
                        win.dirty = true;
                    }
                }
                Action::GridSelectIndex(idx) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid)) {
                            win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                        }
                        win.set_selected(&self.snapshot, Some(idx), true);
                    }
                }
                Action::GridDragStart { pos } => {
                    let snap_rev = self.library.revision();
                    let paths = self.windows.get_mut(&id).and_then(|win| {
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid)) {
                            win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                        }
                        let Hit::Tile(idx) = win.grid.hit(pos[0] as f64, pos[1] as f64)? else { return None };
                        if !win.grid.selection().contains(idx) {
                            win.grid.click(pos[0] as f64, pos[1] as f64, GridModifiers::NONE);
                            win.set_selected(&self.snapshot, Some(idx as usize), false);
                        }
                        let selected: Vec<PathBuf> = win
                            .grid
                            .selection()
                            .iter()
                            .filter_map(|i| win.items.get(i as usize).map(|it| it.path.clone()))
                            .collect();
                        (!selected.is_empty()).then_some(selected)
                    });
                    if let Some(paths) = paths {
                        self.begin_drag_out(id, &paths);
                    }
                }
                Action::GridContextReveal { pos } => {
                    let path = self.windows.get(&id).and_then(|win| {
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid))
                            && pid != win.workspace.focused_pane_id
                            && let Some(sec) = win.extra_grids.get(&pid)
                        {
                            let Hit::Tile(idx) = sec.grid.hit(pos[0] as f64, pos[1] as f64)? else { return None };
                            return sec.items.get(idx as usize).map(|it| it.path.clone());
                        }
                        let Hit::Tile(idx) = win.grid.hit(pos[0] as f64, pos[1] as f64)? else { return None };
                        win.items.get(idx as usize).map(|it| it.path.clone())
                    });
                    if let Some(p) = path {
                        reveal_path(&p);
                    }
                }
                Action::GridScroll { delta_y, zoom } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let unfocused_grid_pid = win
                            .pane_at_pointer(Some(PaneContentKind::Grid))
                            .filter(|&pid| pid != win.workspace.focused_pane_id);
                        if let Some(pid) = unfocused_grid_pid
                            && let Some(sec) = win.extra_grids.get_mut(&pid)
                        {
                            if zoom {
                                let cur = sec.grid.params().tile;
                                let next = (cur * (1.0 + delta_y as f64 * 0.005)).clamp(64.0, 320.0);
                                win.grid.set_tile(next);
                                sec.grid.set_tile(next);
                            } else {
                                sec.grid.scroll_by(-delta_y as f64);
                            }
                        } else if zoom {
                            let cur = win.grid.params().tile;
                            let next = (cur * (1.0 + delta_y as f64 * 0.005)).clamp(64.0, 320.0);
                            win.grid.set_tile(next);
                        } else {
                            win.grid.scroll_by(-delta_y as f64);
                        }
                        win.dirty = true;
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::GridScrollFraction(frac) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let unfocused_grid_pid = win
                            .pane_at_pointer(Some(PaneContentKind::Grid))
                            .filter(|&pid| pid != win.workspace.focused_pane_id);
                        if let Some(pid) = unfocused_grid_pid
                            && let Some(sec) = win.extra_grids.get_mut(&pid)
                        {
                            sec.grid.set_scroll_fraction(f64::from(frac));
                        } else {
                            win.grid.set_scroll_fraction(f64::from(frac));
                        }
                        win.dirty = true;
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::GridScrollFractionEased(frac) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let rm = win.ui.extra.reduce_motion;
                        let now = Instant::now();
                        let unfocused_grid_pid = win
                            .pane_at_pointer(Some(PaneContentKind::Grid))
                            .filter(|&pid| pid != win.workspace.focused_pane_id);
                        if let Some(pid) = unfocused_grid_pid
                            && let Some(sec) = win.extra_grids.get_mut(&pid)
                        {
                            sec.grid.set_scroll_fraction_eased(f64::from(frac), rm, now);
                        } else {
                            win.grid.set_scroll_fraction_eased(f64::from(frac), rm, now);
                        }
                        win.dirty = true;
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::GridTileSize(tile) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let animate = !win.ui.extra.reduce_motion;
                        win.grid.zoom_to(f64::from(tile).clamp(64.0, 320.0), None, animate, Instant::now());
                        win.dirty = true;
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::GridZoom { factor, pos } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let animate = !win.ui.extra.reduce_motion;
                        let target = (win.grid.tile_target() * f64::from(factor)).clamp(64.0, 320.0);
                        // `pos` is local to the hovered pane: only anchor on it when that pane is
                        // the primary grid. Over a secondary split pane the shared tile size still
                        // changes (secondaries follow it every frame) without a foreign anchor.
                        let over_secondary = win
                            .pane_at_pointer(Some(PaneContentKind::Grid))
                            .is_some_and(|pid| pid != win.workspace.focused_pane_id && win.extra_grids.contains_key(&pid));
                        let anchor = pos.filter(|_| !over_secondary).map(|p| (f64::from(p[0]), f64::from(p[1])));
                        win.grid.zoom_to(target, anchor, animate, Instant::now());
                        win.dirty = true;
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::GridNav { key, shift, toggle } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let nav = match key {
                            GridKey::Left => Nav::Left,
                            GridKey::Right => Nav::Right,
                            GridKey::Up => Nav::Up,
                            GridKey::Down => Nav::Down,
                            GridKey::Home => Nav::Home,
                            GridKey::End => Nav::End,
                            GridKey::PageUp => Nav::PageUp,
                            GridKey::PageDown => Nav::PageDown,
                        };
                        let rm = win.ui.extra.reduce_motion;
                        if let Some(target) =
                            win.grid.navigate_eased(nav, GridModifiers { extend: shift, toggle }, rm, Instant::now())
                        {
                            win.set_selected(&self.snapshot, Some(target as usize), false);
                        }
                        win.ui.focus_area = KeyboardFocusArea::Grid;
                        win.dirty = true;
                    }
                    self.sync_viewport_thumbnails(false);
                }
                Action::ToggleGridShowOriginal => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.diagnostics.grid_show_original = !win.ui.diagnostics.grid_show_original;
                        win.dirty = true;
                    }
                }
                Action::ToggleRawJpegCompanion => {
                    let mut toggled_companion = None;
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(item) = win.selected.and_then(|i| win.items.get(i))
                        && self.snapshot.raw_to_jpeg_companion.contains_key(&item.key)
                    {
                        win.showing_jpeg_companion = !win.showing_jpeg_companion;
                        win.ui.extra.showing_jpeg_companion = win.showing_jpeg_companion;
                        toggled_companion = Some(win.showing_jpeg_companion);
                        win.rebuild_viewer_items(&self.snapshot);
                        win.dirty = true;
                    }
                    if let Some(preferred) = toggled_companion {
                        self.prefs.preferred_jpeg_companion = preferred;
                        self.save_prefs_from_focused(true);
                    }
                }

                // ---- Item triage & metadata ----
                Action::SetRating(rating) => self.apply_rating_to_selected(id, rating),
                Action::RaiseRating => {
                    let base = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.selected.and_then(|i| w.items.get(i)))
                        .map_or(0, |it| if it.is_rejected { 0 } else { it.rating.unwrap_or(0) });
                    let next = if base >= 5 { 0 } else { base + 1 };
                    self.apply_rating_to_selected(id, next);
                }
                Action::ToggleReject => self.toggle_reject_selected(id),
                Action::SetColorLabel(label) => self.set_label_selected(id, label.as_deref()),
                Action::ToggleBin => self.toggle_bin_selected(id),
                Action::SaveNote(text) => {
                    let target = self.windows.get(&id).and_then(|w| {
                        let item_key = w.selected.and_then(|i| w.items.get(i)).map(|it| it.key)?;
                        Some((item_key, w.active_copy_id.clone()))
                    });
                    if let Some((item_key, copy_override)) = target {
                        self.save_note_for_item(item_key, copy_override.as_deref(), &text);
                    }
                }
                Action::AddTag(tag) => {
                    self.set_tag_on_selected(id, &tag, true);
                }
                Action::RemoveTag(tag) => {
                    self.set_tag_on_selected(id, &tag, false);
                }

                // ---- Viewer, Diagnostics, Overlays & Video ----
                Action::SelectFilmstripIndex(idx) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.set_selected(&self.snapshot, Some(idx), true);
                    }
                }
                Action::ViewerClose => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer_pan_dragging = false;
                        win.viewer.stop_pan_inertia();
                        win.tab_mut().viewing = false;
                        win.ui.focus_mode = false;
                        win.ui.focus_area = KeyboardFocusArea::Grid;
                        win.queue_viewer_to_grid_transition(&self.snapshot);
                        win.sync_video_player();
                        win.dirty = true;
                    }
                }
                Action::ViewerToggleZoom { pos } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer_pan_dragging = false;
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Viewer)) {
                            win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                        }
                        if let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts) {
                            let s = win.window.scale_factor() as f32;
                            let vp = [rect.width() * s, rect.height() * s];
                            let img = win.viewer_image_px();
                            let anchor = [pos[0] * s, pos[1] * s];
                            if win.ui.extra.reduce_motion {
                                win.viewer.toggle_fit_or_actual(anchor, vp, img);
                            } else {
                                win.viewer.animate_toggle_fit_or_actual(anchor, vp, img, Instant::now());
                            }
                            win.dirty = true;
                        }
                    }
                }
                Action::ViewerSetFit => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer_pan_dragging = false;
                        match win.viewer_zoom_geometry() {
                            Some((vp, img, _)) if !win.ui.extra.reduce_motion => {
                                win.viewer.animate_fit(vp, img, Instant::now());
                            }
                            _ => win.viewer.set_fit(),
                        }
                        win.dirty = true;
                    }
                }
                Action::ViewerSetActual => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer_pan_dragging = false;
                        match win.viewer_zoom_geometry() {
                            Some((vp, img, _)) if !win.ui.extra.reduce_motion => {
                                win.viewer.animate_actual_size(vp, img, Instant::now());
                            }
                            _ => win.viewer.set_actual(1.0),
                        }
                        win.dirty = true;
                    }
                }
                Action::ViewerPanToNormalized(center) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts)
                    {
                        win.viewer_pan_dragging = false;
                        win.viewer.stop_pan_inertia();
                        let s = win.window.scale_factor() as f32;
                        let vp = [rect.width() * s, rect.height() * s];
                        let img = win.viewer_image_px();
                        win.viewer.pan_to_normalized(center, vp, img);
                        win.dirty = true;
                    }
                }
                Action::ViewerZoom { factor, pos } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer_pan_dragging = false;
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Viewer)) {
                            win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                        }
                        if let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts) {
                            let s = win.window.scale_factor() as f32;
                            let vp = [rect.width() * s, rect.height() * s];
                            let img = win.viewer_image_px();
                            win.viewer.zoom_by(factor, [pos[0] * s, pos[1] * s], vp, img);
                            win.dirty = true;
                        }
                    }
                }
                Action::ViewerZoomStep { factor, pos } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer_pan_dragging = false;
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Viewer)) {
                            win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                        }
                        if let Some((vp, img, s)) = win.viewer_zoom_geometry() {
                            let anchor = [pos[0] * s, pos[1] * s];
                            if win.ui.extra.reduce_motion {
                                win.viewer.zoom_by(factor, anchor, vp, img);
                            } else {
                                win.viewer.animate_zoom_by(factor, anchor, vp, img, Instant::now());
                            }
                            win.dirty = true;
                        }
                    }
                }
                Action::ViewerPan { delta } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Viewer)) {
                            win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                        }
                        if let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts) {
                            let s = win.window.scale_factor() as f32;
                            let vp = [rect.width() * s, rect.height() * s];
                            let img = win.viewer_image_px();
                            let delta_px = [delta[0] * s, delta[1] * s];
                            let pointer_drag = win.viewer_pointer_down
                                || win.ctx.input(|i| {
                                    i.pointer.button_down(egui::PointerButton::Primary)
                                        || i.pointer.button_down(egui::PointerButton::Middle)
                                });
                            if pointer_drag {
                                let now = Instant::now();
                                if !win.viewer_pan_dragging {
                                    win.viewer.begin_pan_drag(now);
                                    win.viewer_pan_dragging = true;
                                }
                                win.viewer.pan_drag_by(delta_px, vp, img, now);
                            } else {
                                win.viewer_pan_dragging = false;
                                win.viewer.stop_pan_inertia();
                                win.viewer.pan_by(delta_px, vp, img);
                            }
                            win.dirty = true;
                        }
                    }
                }
                Action::SetCompare(choice) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        if win.is_edit_mode_disabled() && choice != CompareChoice::Off {
                            win.set_compare(CompareChoice::Off);
                        } else {
                            win.set_compare(choice);
                        }
                    }
                }
                Action::SetSurroundBg(bg) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.set_surround_bg(bg);
                    }
                }
                Action::ToggleFocusMode => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.focus_mode = !win.ui.focus_mode;
                        win.dirty = true;
                    }
                }
                Action::SetDiagnostics(diag) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.diagnostics = diag;
                        win.dirty = true;
                    }
                }
                Action::SetOverlayTool(tool) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        if win.is_edit_mode_disabled() && tool != OverlayTool::None {
                            win.ui.overlay_tool = OverlayTool::None;
                            win.viewer.set_crop_editing(false);
                        } else {
                            win.ui.overlay_tool = tool;
                            win.active_brush_stroke_open = false;
                            win.viewer.set_crop_editing(
                                win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging,
                            );
                        }
                        win.dirty = true;
                    }
                }
                Action::VideoTogglePlay => {
                    let saver = self.battery_saver;
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((_, player)) = &mut win.video_player
                    {
                        player.toggle_play();
                        win.sync_frame_rate(saver);
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                }
                Action::VideoSeek(secs) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((_, player)) = &mut win.video_player
                    {
                        player.seek_secs(secs);
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                }
                Action::VideoStepSecs(delta) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((_, player)) = &mut win.video_player
                    {
                        let st = player.state();
                        let next = (st.position_secs + delta).clamp(0.0, st.duration_secs.max(0.0));
                        player.seek_secs(next);
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                }
                Action::VideoStepFrames(count) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((_, player)) = &mut win.video_player
                    {
                        player.step_frames(count);
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                }
                Action::VideoShuttle(rate) => {
                    let saver = self.battery_saver;
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((_, player)) = &mut win.video_player
                    {
                        if rate.abs() < 0.01 {
                            player.shuttle_pause();
                        } else if rate > 0.0 {
                            player.shuttle_forward();
                        } else {
                            player.shuttle_reverse();
                        }
                        win.ui.extra.video_shuttle_rate = player.shuttle_rate();
                        win.sync_frame_rate(saver);
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                }
                Action::VideoToggleMute => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.video_muted = !win.video_muted;
                        if let Some((_, player)) = &mut win.video_player {
                            player.set_muted(win.video_muted);
                        }
                        win.dirty = true;
                    }
                }
                Action::VideoSetVolume(vol) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.video_volume = vol.clamp(0.0, 1.0);
                        win.video_muted = win.video_volume <= 0.001;
                        if let Some((_, player)) = &mut win.video_player {
                            player.set_volume(win.video_volume);
                            player.set_muted(win.video_muted);
                        }
                        win.dirty = true;
                    }
                }
                Action::CycleLogProfile => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.cycle_log_profile();
                    }
                }
                Action::SetLogCorrection(enabled) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.set_log_correction(enabled);
                    }
                }

                // ---- Develop, Solvers, AI Masks, LookMatch, LUTs, History, Copy/Paste, Snapshots, Styles, Virtual Copies ----
                Action::DevelopPreview { recipe, wb_dragging } => {
                    let mut should_submit_live = false;
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &mut win.active_edit
                    {
                        edit.recipe = recipe.clone();
                        win.last_preview_dragging = wb_dragging;
                        win.viewer.set_recipe(recipe, wb_dragging);
                        win.dirty = true;
                        should_submit_live = !(win.uses_gpu_viewer_for_selected() && wb_dragging);
                    }
                    if should_submit_live {
                        self.submit_live_preview_for_window(id);
                    }
                }
                Action::DevelopCommit(recipe) => {
                    let lib = Arc::clone(&self.library);
                    let mut edited: Option<(i64, bool)> = None;
                    if let Some(win) = self.windows.get_mut(&id) {
                        let prev_layer_counts = win.active_edit.as_ref().map(|e| {
                            let layers = e.recipe.effective_mask_layers();
                            let comps: usize = layers.iter().map(|l| l.mask.components.len()).sum();
                            (layers.len(), comps)
                        });
                        let next_layers = recipe.effective_mask_layers();
                        let next_layer_count = next_layers.len();
                        let next_comp_count: usize = next_layers.iter().map(|l| l.mask.components.len()).sum();
                        if win.commit_recipe(&lib, recipe).is_some() {
                            if let Some((prev_l, prev_c)) = prev_layer_counts {
                                if prev_l > next_layer_count {
                                    win.ui.push_toast(self.tr.t("toast-deleted-layer"));
                                } else if prev_l == next_layer_count && prev_c > next_comp_count {
                                    win.ui.push_toast(self.tr.t("toast-removed-mask"));
                                }
                            }
                            edited = win.active_edit.as_ref().map(|e| (e.item_key, !e.recipe.normalized().is_identity()));
                        }
                    }
                    // The edit badge follows at once; the library reload waits for the burst to settle.
                    if let Some((item_key, has_edit)) = edited {
                        self.snapshot.patch_has_edit_in_memory(&[(item_key, has_edit)]);
                        for win in self.windows.values_mut() {
                            if let Some(it) = win.items.iter_mut().find(|it| it.key == item_key)
                                && it.has_edit != has_edit
                            {
                                it.has_edit = has_edit;
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::DevelopUndo => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.undo_edit(&lib);
                    }
                }
                Action::DevelopRedo => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.redo_edit(&lib);
                    }
                }
                Action::DevelopJumpHistory(index) => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.jump_edit_history(&lib, index);
                    }
                }
                Action::DevelopReset => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.commit_recipe(&lib, EditRecipe::default()).is_some()
                    {
                        win.ui.push_toast(self.tr.t("toast-reset-edits"));
                    }
                }
                Action::DevelopSyncToSelected => {
                    let (src_opt, sel_count) = self
                        .windows
                        .get(&id)
                        .map(|win| {
                            (
                                win.active_edit.as_ref().map(|e| e.recipe.normalized()),
                                win.selected_file_keys().len().max(1),
                            )
                        })
                        .unwrap_or((None, 0));
                    if let Some(src) = src_opt {
                        self.apply_recipe_to_window_selection(id, |_, _| src.clone());
                        let msg = if sel_count > 1 {
                            self.tr.count("toast-synced-edits-many", sel_count)
                        } else {
                            self.tr.t("toast-synced-edits")
                        };
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.push_toast(msg);
                            win.dirty = true;
                        }
                    }
                }
                Action::AutoLight => self.run_auto_light(id),
                Action::AutoWhiteBalance => self.run_auto_wb(id),
                Action::AutoStraighten => self.run_auto_straighten(id),
                Action::PickWhiteBalanceAt(pt) => self.run_pick_wb(id, pt),
                Action::SampleColorRangeAt { layer_idx, component_idx, point } => {
                    self.run_sample_color_range(id, layer_idx, component_idx, point);
                }
                Action::SampleLuminanceRangeAt { layer_idx, component_idx, point } => {
                    self.run_sample_luminance_range(id, layer_idx, component_idx, point);
                }
                Action::RequestAiMask { layer_idx, component_idx, kind } => {
                    self.run_request_ai_mask(id, layer_idx, component_idx, kind);
                }
                Action::SetPortraitSliders { sliders, commit } => {
                    self.ensure_portrait_face_masks_for_window(id);
                    let lib = Arc::clone(&self.library);
                    let mut live_updated = false;
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &win.active_edit
                    {
                        let mut recipe = edit.recipe.clone();
                        let face = win.ui.selected_face_idx.map(|i| i as i32);
                        sliders.sync_into_recipe(&mut recipe, face);
                        if commit {
                            win.commit_recipe(&lib, recipe);
                        } else if let Some(edit_mut) = &mut win.active_edit {
                            edit_mut.recipe = recipe.clone();
                            win.viewer.set_recipe(recipe, false);
                            win.dirty = true;
                            live_updated = true;
                        }
                    }
                    if live_updated {
                        self.submit_live_preview_for_window(id);
                    }
                }
                Action::BrushDab { layer_idx, component_idx, point, radius, hardness, flow, pressure, erase, finished } => {
                    #[cfg(target_os = "macos")]
                    let effective_pressure = {
                        let p = mac::current_event_pressure();
                        if (p - 1.0).abs() > 0.01 { p } else { pressure }
                    };
                    #[cfg(not(target_os = "macos"))]
                    let effective_pressure = pressure;

                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &win.active_edit
                    {
                        let mut recipe = edit.recipe.clone();
                        let start_new = !win.active_brush_stroke_open;
                        let p_sizes = win.ui.brush_pressure_sizes;
                        let p_flows = win.ui.brush_pressure_flows;
                        if matches!(win.ui.overlay_tool, OverlayTool::Heal | OverlayTool::Clone) {
                            let is_clone = win.ui.overlay_tool == OverlayTool::Clone;
                            let retouch_idx = apply_retouch_dab_to_recipe(
                                &mut recipe,
                                layer_idx,
                                component_idx,
                                point,
                                radius,
                                hardness,
                                flow,
                                effective_pressure,
                                erase,
                                start_new,
                                is_clone,
                            );
                            win.ui.active_layer_idx = Some(retouch_idx);
                            win.ui.active_component_idx = 0;
                        } else {
                            let (res_l, res_c) = apply_brush_dab_to_recipe(
                                &mut recipe,
                                layer_idx,
                                component_idx,
                                point,
                                radius,
                                hardness,
                                flow,
                                effective_pressure,
                                erase,
                                start_new,
                                p_sizes,
                                p_flows,
                            );
                            win.ui.active_layer_idx = Some(res_l);
                            win.ui.active_component_idx = res_c;
                        }
                        win.active_brush_stroke_open = !finished;
                        if finished {
                            win.commit_recipe(&lib, recipe);
                        } else if let Some(edit_mut) = &mut win.active_edit {
                            edit_mut.recipe = recipe.clone();
                            win.viewer.set_recipe(recipe, true);
                            win.dirty = true;
                        }
                    }
                }
                Action::PickLutFile { slot_idx } => {
                    if let Some(file) = rfd::FileDialog::new()
                        .set_title("Choose 3D LUT (.cube)")
                        .add_filter("3D LUT", &["cube"])
                        .pick_file()
                    {
                        match self.import_user_lut(&file) {
                            Ok((name, digest)) => {
                                let lib = Arc::clone(&self.library);
                                if let Some(win) = self.windows.get_mut(&id)
                                    && let Some(edit) = &win.active_edit
                                {
                                    let mut recipe = edit.recipe.clone();
                                    apply_lut_to_recipe(&mut recipe, slot_idx, name, digest);
                                    win.commit_recipe(&lib, recipe);
                                }
                            }
                            Err(e) => eprintln!("mirume: load LUT {}: {e}", file.display()),
                        }
                    }
                }
                Action::ApplyBundledFilmLut { slot_idx, lut_id } => {
                    if let Some(meta) = self
                        .film_luts_ui
                        .iter()
                        .chain(self.user_luts_ui.iter())
                        .find(|l| l.id == lut_id)
                        .cloned()
                    {
                        let lib = Arc::clone(&self.library);
                        if let Some(win) = self.windows.get_mut(&id)
                            && let Some(edit) = &win.active_edit
                        {
                            let mut recipe = edit.recipe.clone();
                            apply_lut_to_recipe(&mut recipe, slot_idx, meta.name, meta.id);
                            win.commit_recipe(&lib, recipe);
                        }
                    }
                }
                Action::HoverPreviewRecipe(opt_recipe) => {
                    if let Some(preview_recipe) = opt_recipe {
                        hover_preview_requested = true;
                        if let Some(win) = self.windows.get_mut(&id) {
                            let h = preview_recipe.content_hash();
                            if win.last_hover_preview_hash.as_deref() != Some(h.as_str()) {
                                win.viewer.set_recipe(preview_recipe, false);
                                win.hover_preview_active = true;
                                win.last_hover_preview_hash = Some(h);
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::HoverPreviewBundledLut { slot_idx, lut_id } => {
                    if let Some(lut_id) = lut_id
                        && let Some(meta) = self
                            .film_luts_ui
                            .iter()
                            .chain(self.user_luts_ui.iter())
                            .find(|l| l.id == lut_id)
                            .cloned()
                    {
                        hover_preview_requested = true;
                        if let Some(win) = self.windows.get_mut(&id)
                            && let Some(edit) = &win.active_edit
                        {
                            let mut preview = edit.recipe.clone();
                            apply_lut_to_recipe(&mut preview, slot_idx, meta.name, meta.id);
                            let h = preview.content_hash();
                            if win.last_hover_preview_hash.as_deref() != Some(h.as_str()) {
                                win.viewer.set_recipe(preview, false);
                                win.hover_preview_active = true;
                                win.last_hover_preview_hash = Some(h);
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::OpenExportLutSheet => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.export_lut_sheet.open = true;
                        win.ui.export_lut_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::RunExportLut { cube_size, lumix_photo_style, title, destination } => {
                    self.run_export_lut_with_domain(
                        id,
                        cube_size,
                        lumix_photo_style,
                        mirume_develop::LutDomain::DisplaySrgb,
                        title,
                        destination,
                    );
                }
                Action::PickLookMatchReferenceImage => {
                    if let Some(file) = rfd::FileDialog::new()
                        .set_title("Choose Reference Image")
                        .add_filter("Images", &["jpg", "jpeg", "png", "tif", "tiff", "heic", "webp"])
                        .pick_file()
                    {
                        self.load_look_reference_from_file(id, &file);
                    }
                }
                Action::ApplyLookMatchTake(take) => self.run_apply_look_match_take(id, take),
                Action::SaveReferenceLook(name) => {
                    let trimmed = name.trim().to_owned();
                    let profile = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.active_look_profile.as_ref().map(|(_, p)| p.clone()));
                    if !trimmed.is_empty()
                        && let Some(prof) = profile
                    {
                        let handles = self.session_handles.clone();
                        let proxy = self.proxy.clone();
                        let _ = std::thread::Builder::new().name("mirume-save-ref-look".into()).spawn(move || {
                            if let Err(e) = handles.save_reference_look(
                                &trimmed,
                                &prof,
                                mirume_develop::look_match::LookMatchTake::Balanced,
                            ) {
                                eprintln!("mirume: save_reference_look: {e}");
                            }
                            let _ = proxy.send_event(UserEvent::ReferenceLooksUpdated);
                        });
                    }
                }
                Action::ApplySavedReferenceLook { id: look_id, take } => {
                    let loaded = (|| {
                        let meta = self
                            .session_handles
                            .saved_reference_looks()
                            .into_iter()
                            .find(|l| l.id == look_id)?;
                        let prof = self.session_handles.load_reference_look_profile(&look_id)?;
                        Some((meta.name, prof))
                    })();
                    if let Some((name, prof)) = loaded {
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.active_look_profile = Some((name, prof));
                        }
                        self.run_apply_look_match_take(id, take);
                    }
                }
                Action::DeleteSavedReferenceLook(look_id) => {
                    self.reference_looks_ui.retain(|l| l.id != look_id);
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-del-ref-look".into()).spawn(move || {
                        let _ = handles.delete_reference_look(&look_id);
                        let _ = proxy.send_event(UserEvent::ReferenceLooksUpdated);
                    });
                    self.mark_all_dirty();
                }
                Action::CopyEdits => {
                    if let Some(recipe) = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.active_edit.as_ref().map(|e| e.recipe.normalized()))
                    {
                        self.copied_recipe = Some(recipe);
                        let msg = self.tr.t("toast-copied-edits");
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.push_toast(msg);
                        }
                        self.mark_all_dirty();
                    }
                }
                Action::PasteEditsAll => {
                    if let Some(src) = self.copied_recipe.clone() {
                        let sel_count = self
                            .windows
                            .get(&id)
                            .map_or(0, |w| w.selected_file_keys().len().max(usize::from(w.active_edit.is_some())));
                        // Safe quick-paste: exclude Crop, Rotation/Flip, Keystone, and Mask Layers
                        // by default so `⇧⌘V` never wrecks crops or painted masks across a batch.
                        let excluded = mirume_ui::state::PasteToolGroup::Crop.bit()
                            | mirume_ui::state::PasteToolGroup::RotationFlip.bit()
                            | mirume_ui::state::PasteToolGroup::Keystone.bit()
                            | mirume_ui::state::PasteToolGroup::MaskLayers.bit();
                        let safe_opts = PasteEditsState {
                            use_tool_mask: true,
                            tool_mask: mirume_ui::state::PasteToolGroup::ALL_MASK & !excluded,
                            ..PasteEditsState::default()
                        };
                        self.apply_recipe_to_window_selection(id, |_, current| {
                            apply_selective_paste(current, &src, &safe_opts)
                        });
                        if sel_count > 0 {
                            let msg = if sel_count > 1 {
                                self.tr.count("toast-pasted-edits-many", sel_count)
                            } else {
                                self.tr.t("toast-pasted-edits")
                            };
                            if let Some(win) = self.windows.get_mut(&id) {
                                win.ui.push_toast(msg);
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::PasteEditsSelective(opts) => {
                    if let Some(src) = self.copied_recipe.clone() {
                        let sel_count = self
                            .windows
                            .get(&id)
                            .map_or(0, |w| w.selected_file_keys().len().max(usize::from(w.active_edit.is_some())));
                        self.apply_recipe_to_window_selection(id, |_, current| {
                            apply_selective_paste(current, &src, &opts)
                        });
                        if sel_count > 0 {
                            let msg = if sel_count > 1 {
                                self.tr.count("toast-pasted-edits-many", sel_count)
                            } else {
                                self.tr.t("toast-pasted-edits")
                            };
                            if let Some(win) = self.windows.get_mut(&id) {
                                win.ui.push_toast(msg);
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::CreateSnapshot(name) => {
                    let trimmed = name.trim().to_owned();
                    if !trimmed.is_empty()
                        && let Some((file_key, copy_id, bytes)) = self.windows.get(&id).and_then(|w| {
                            let e = w.active_edit.as_ref()?;
                            let b = e.recipe.normalized().canonical_json_bytes().ok();
                            Some((e.file_key, e.copy_id.clone(), b))
                        })
                    {
                        self.db_writer.submit(&self.library, move |lib| {
                            let _ = lib.create_edit_snapshot(file_key, copy_id.as_deref(), &trimmed, bytes.as_deref());
                        });
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.selected_meta = None;
                            win.dirty = true;
                        }
                        self.mark_all_dirty();
                    }
                }
                Action::ApplySnapshot(snap_id) => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id) {
                        let recipe = win
                            .selected_meta
                            .as_ref()
                            .and_then(|m| m.snapshots.iter().find(|s| s.id == snap_id))
                            .and_then(|s| s.recipe.as_deref())
                            .and_then(|b| EditRecipe::from_json_bytes(b).ok())
                            .unwrap_or_default();
                        win.commit_recipe(&lib, recipe);
                    }
                }
                Action::DeleteSnapshot(snap_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(meta) = win.selected_meta.as_mut()
                    {
                        meta.snapshots.retain(|s| s.id != snap_id);
                        meta.snapshot_entries.retain(|s| s.id != snap_id);
                    }
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.delete_edit_snapshot(&snap_id);
                    });
                    self.mark_all_dirty();
                }
                Action::SaveStyle(name) => {
                    let trimmed = name.trim().to_owned();
                    if !trimmed.is_empty()
                        && let Some(bytes) = self.windows.get(&id).and_then(|w| {
                            w.active_edit.as_ref()?.recipe.normalized().canonical_json_bytes().ok()
                        })
                    {
                        let proxy = self.proxy.clone();
                        self.db_writer.submit(&self.library, move |lib| {
                            let _ = lib.create_edit_style(&trimmed, "user", &bytes);
                            let _ = proxy.send_event(UserEvent::StyleImported);
                        });
                    }
                }
                Action::ApplyStyle(style_id) => {
                    if let Some(style_recipe) = self
                        .snapshot
                        .styles
                        .iter()
                        .find(|s| s.id == style_id)
                        .and_then(|s| EditRecipe::from_json_bytes(&s.recipe).ok())
                    {
                        // Overlay style non-destructively so target photo's Crop, WB, Geometry & Layers survive!
                        self.apply_recipe_to_window_selection(id, |_, current| current.applying_style(&style_recipe));
                    }
                }
                Action::DeleteStyle(style_id) => {
                    self.snapshot.styles.retain(|s| s.id != style_id);
                    self.snapshot.style_entries.retain(|s| s.id != style_id);
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.delete_edit_style(&style_id);
                    });
                    self.mark_all_dirty();
                    self.refresh_snapshot(None);
                }
                Action::ImportStyleFile => {
                    if let Some(file) = rfd::FileDialog::new()
                        .set_title("Import Mirume Style")
                        .add_filter("Mirume Style", &["mirumestyle", "imagelancerstyle"])
                        .pick_file()
                    {
                        let handles = self.session_handles.clone();
                        let proxy = self.proxy.clone();
                        let _ = std::thread::Builder::new().name("mirume-import-style".into()).spawn(move || {
                            if let Err(e) = handles.import_style_file(&file) {
                                eprintln!("mirume: import_style_file: {e}");
                            }
                            let _ = proxy.send_event(UserEvent::StyleImported);
                        });
                    }
                }
                Action::ExportStyleFile(style_id) => {
                    if let Some(folder) =
                        rfd::FileDialog::new().set_title("Export Mirume Style").pick_folder()
                    {
                        let handles = self.session_handles.clone();
                        let _ = std::thread::Builder::new().name("mirume-export-style".into()).spawn(move || {
                            if let Err(e) = handles.export_style_file(&style_id, &folder) {
                                eprintln!("mirume: export_style_file: {e}");
                            }
                        });
                    }
                }
                Action::CreateVirtualCopy => self.create_virtual_copy(id),
                Action::SelectVirtualCopy(copy_id) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let cur_master = win
                            .selected
                            .and_then(|i| win.items.get(i))
                            .map(|it| self.snapshot.master_file_key(it.key));
                        let target_tile_key = match &copy_id {
                            Some(cid) => self
                                .snapshot
                                .virtual_copy_map
                                .iter()
                                .find_map(|(&vc_key, (_, c, _))| (c == cid).then_some(vc_key)),
                            None => cur_master,
                        };
                        if let Some(tk) = target_tile_key
                            && let Some(idx) = win.items.iter().position(|it| it.key == tk)
                        {
                            win.set_selected(&self.snapshot, Some(idx), true);
                        }
                        win.active_copy_id = copy_id;
                        win.dirty = true;
                    }
                }
                Action::DeleteVirtualCopy(copy_id) => {
                    let reselect_info = self.windows.get(&id).and_then(|win| {
                        let cur_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key)?;
                        let (mk, vc_cid, _) = self.snapshot.resolve_item_target(cur_key);
                        if vc_cid == Some(copy_id.as_str()) || win.active_copy_id.as_deref() == Some(copy_id.as_str()) {
                            Some((mk, win.is_viewing()))
                        } else {
                            None
                        }
                    });
                    if let Some((mk, _)) = reselect_info
                        && let Some(win) = self.windows.get_mut(&id)
                    {
                        win.active_copy_id = None;
                        win.tab_mut().selected_key = Some(mk);
                        win.selected = win.items.iter().position(|it| it.key == mk);
                    }
                    let copy_id_for_db = copy_id.clone();
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.delete_virtual_copy(&copy_id_for_db);
                    });
                    self.refresh_snapshot(None);
                    if let Some(win) = self.windows.get_mut(&id) {
                        if win.active_copy_id.as_deref() == Some(copy_id.as_str()) {
                            win.active_copy_id = None;
                        }
                        if let Some((mk, was_viewing)) = reselect_info
                            && let Some(idx) = win.items.iter().position(|it| it.key == mk)
                        {
                            win.set_selected(&self.snapshot, Some(idx), true);
                            if was_viewing && !win.is_split() {
                                win.tab_mut().viewing = true;
                            }
                        }
                        win.dirty = true;
                    }
                }

                // ---- Export Sheet (single & batch + Capture One Multi-Recipe) ----
                Action::OpenExportSheet => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.open_export_sheet();
                    }
                }
                Action::PickExportDestination => {
                    if let Some(folder) =
                        rfd::FileDialog::new().set_title(self.tr.t("export-choose-folder")).pick_folder()
                        && let Some(win) = self.windows.get_mut(&id)
                    {
                        win.ui.export_sheet.destination = Some(folder.clone());
                        win.ui.export_sheet.status = None;
                        win.ui.multi_export_sheet.library.last_folder = Some(folder.to_string_lossy().into_owned());
                        win.dirty = true;
                    }
                }
                Action::RunExport { format, quality, resize, resize_px, resize_percent, destination, filename } => {
                    let selected = self.windows.get(&id).map(Win::selected_items_cloned).unwrap_or_default();
                    let active = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.active_edit.as_ref().map(|e| (e.item_key, e.recipe.clone())));
                    let as_shot_live = self.windows.get(&id).and_then(|w| w.layer.as_shot_wb_slot().get());
                    let ext = format.extension();
                    let single = selected.len() == 1;
                    let specs: Vec<ExportItemSpec> = selected
                        .iter()
                        .map(|item| {
                            let recipe = match &active {
                                Some((k, r)) if *k == item.key => r.clone(),
                                _ => self.item_recipe(item.key),
                            };
                            let master_key = self.snapshot.master_file_key(item.key);
                            let external_masks = recipe_needs_external_masks(&recipe).then(|| {
                                let (prov, _) = rehydrate_cached_masks_for_recipe(
                                    &self.ai_cache,
                                    master_key,
                                    item.size,
                                    item.orientation,
                                    item.pixel_size,
                                    &recipe,
                                );
                                Arc::new(prov)
                            });
                            let output_filename = if single {
                                filename.clone()
                            } else {
                                let stem = item
                                    .path
                                    .file_stem()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| format!("photo-{master_key}"));
                                match self.snapshot.resolve_item_target(item.key) {
                                    (_, Some(_), num) if num > 0 => format!("{stem}_copy{num}.{ext}"),
                                    _ => format!("{stem}.{ext}"),
                                }
                            };
                            ExportItemSpec {
                                source_path: item.path.clone(),
                                kind: item.kind,
                                orientation: item.orientation,
                                recipe,
                                output_filename,
                                external_masks,
                                as_shot_wb: if single && item.kind == MediaKind::Raw { as_shot_live } else { None },
                            }
                        })
                        .collect();
                    if specs.is_empty() {
                        continue;
                    }
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.export_sheet.status = Some("Exporting…".to_owned());
                        win.dirty = true;
                    }
                    let req = ExportRequest {
                        protected_roots: self.snapshot.roots.clone(),
                        items: specs,
                        format,
                        quality,
                        resize,
                        resize_px,
                        resize_percent,
                        destination,
                        lut_resolver: Some(Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>),
                        library: Some(Arc::clone(&self.library)),
                    };
                    let fs = Arc::clone(&self.fs);
                    let gpu = self.gpu.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-export".into()).spawn(move || {
                        let result = run_export_job(&*fs, &req, gpu.as_deref());
                        let _ = proxy.send_event(UserEvent::ExportFinished { window: id, result });
                    });
                }
                Action::SaveExportPresetLibrary(preset_lib) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.multi_export_sheet.library = preset_lib;
                        win.dirty = true;
                    }
                    self.save_prefs_from_focused(true);
                }
                Action::RunMultiRecipeExport(preset_lib) => {
                    let selected = self.windows.get(&id).map(Win::selected_items_cloned).unwrap_or_default();
                    if selected.is_empty() {
                        continue;
                    }
                    let chosen_folder = preset_lib.last_folder.as_deref().map(PathBuf::from).or_else(|| {
                        rfd::FileDialog::new().set_title(self.tr.t("export-choose-folder")).pick_folder()
                    });
                    let total = selected.len();
                    let (act_id, cancel) = self.begin_activity(
                        self.tr.t("cmd-develop-export"),
                        format!("0 / {total} items"),
                        true,
                    );
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.multi_export_sheet.library = preset_lib.clone();
                        win.ui.multi_export_sheet.running = true;
                        win.ui.multi_export_sheet.completed_files = 0;
                        win.ui.multi_export_sheet.total_files = total;
                        win.ui.multi_export_sheet.status = Some("Exporting…".to_owned());
                        win.dirty = true;
                    }
                    let fs = Arc::clone(&self.fs);
                    let library = Arc::clone(&self.library);
                    let roots = self.snapshot.roots.clone();
                    let vc_map = self.snapshot.virtual_copy_map.clone();
                    let lut_resolver = Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>;
                    let ai_cache = Arc::clone(&self.ai_cache);
                    let applies_log_correction = self.settings.applies_log_correction;
                    let gpu = self.gpu.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-multi-export".into()).spawn(move || {
                        let p2 = proxy.clone();
                        let result = run_multi_recipe_export_job(
                            fs,
                            &library,
                            &roots,
                            &selected,
                            &vc_map,
                            &preset_lib,
                            chosen_folder.as_deref(),
                            Some(lut_resolver),
                            Some(&ai_cache),
                            applies_log_correction,
                            gpu.as_deref(),
                            &cancel,
                            move |done, tot| {
                                let _ = p2.send_event(UserEvent::ActivityUpdate {
                                    id: act_id,
                                    title: "Multi-Recipe Export".to_owned(),
                                    detail: format!("{done} / {tot} items"),
                                    fraction: (tot > 0).then_some(done as f32 / tot as f32),
                                    finished: false,
                                });
                            },
                        );
                        let _ = proxy.send_event(UserEvent::MultiExportFinished {
                            window: id,
                            activity_id: act_id,
                            result,
                        });
                    });
                }
                Action::CancelActivity(act_id) => {
                    if let Some(token) = self.activity_cancellers.get(&act_id) {
                        token.store(true, Ordering::Release);
                    }
                    self.update_activity(act_id, None, "Cancelling…".to_owned(), None, false);
                }

                // ---- Recursive Workspace Tree, Tabs, Splits, Linked Panes & Tear-Off Windows ----
                Action::NewTab => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        let scope = win.tab().scope.clone();
                        win.workspace.new_tab(scope);
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
                Action::DuplicateTab(tab_id) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let old_pid = win.workspace.focused_pane_id;
                        let target_pid = win.workspace.pane_id_of_tab(tab_id);
                        win.save_current_scroll_anchor();
                        if target_pid.is_some_and(|pid| pid != old_pid) {
                            win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        if win.workspace.duplicate_tab(tab_id).is_some() {
                            win.activate_current_tab(&self.snapshot, false);
                        }
                    }
                }
                Action::SelectTab(tab_id) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let old_pid = win.workspace.focused_pane_id;
                        let target_pid = win.workspace.pane_id_of_tab(tab_id);
                        win.save_current_scroll_anchor();
                        if target_pid.is_some_and(|pid| pid != old_pid) {
                            win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        if win.workspace.select_tab(tab_id) {
                            win.activate_current_tab(&self.snapshot, false);
                        }
                    }
                }
                Action::CloseTab(tab_id) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let prev_pid = win.workspace.focused_pane_id;
                        let prev_tab = win.tab().id;
                        win.save_current_scroll_anchor();
                        if win.workspace.close_tab(tab_id) {
                            if win.workspace.focused_pane_id != prev_pid || win.tab().id != prev_tab {
                                win.activate_current_tab(&self.snapshot, false);
                            } else {
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::CloseOtherTabs(keep_id) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let is_focused = win.workspace.pane_id_of_tab(keep_id) == Some(win.workspace.focused_pane_id);
                        if is_focused {
                            win.save_current_scroll_anchor();
                        }
                        if win.workspace.close_other_tabs(keep_id) {
                            if is_focused {
                                win.activate_current_tab(&self.snapshot, false);
                            } else {
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::ReopenClosedTab => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        if win.workspace.reopen_closed_tab().is_some() {
                            win.activate_current_tab(&self.snapshot, false);
                        }
                    }
                }
                Action::ToggleSplit => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        // `⌘D`: one unified recursive workspace tree (Grid | linked Viewer).
                        win.tab_mut().split = false;
                        if win.workspace.has_split() {
                            win.workspace.collapse_to_focused_pane();
                        } else {
                            win.ui.focus_mode = false;
                            if win.selected.is_none() && !win.items.is_empty() {
                                win.set_selected(&self.snapshot, Some(0), true);
                            }
                            let cur_viewing = win.is_viewing();
                            win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                            win.workspace.split_focused_pane(WorkspaceSplitAxis::Horizontal, !cur_viewing, true);
                        }
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
                Action::SplitFocusedPane(axis) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        let cur_viewing = win.is_viewing();
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        win.workspace.split_focused_pane(axis, !cur_viewing, true);
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
                Action::SetSplitRatio { split_id, ratio } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.set_split_ratio(split_id, ratio)
                    {
                        win.dirty = true;
                    }
                }
                Action::FocusPane(pane_id) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pane_id);
                    }
                }
                Action::FocusPaneInDirection(dir) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.focus_pane_in_direction_preserving_state(&self.snapshot, snap_rev, dir);
                    }
                }
                Action::ToggleLinkPanes(pane_id) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let target_pane = if pane_id == 0 { win.workspace.focused_pane_id } else { pane_id };
                        let prev_peer = win.workspace.pane_active_tab(target_pane).and_then(|(_, lp)| lp);
                        let cur_focused_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
                        let cur_focused_keys = win.selected_file_keys();
                        if win.workspace.toggle_link_pane(target_pane) {
                            if let Some(old_peer) = prev_peer {
                                // Unlinked: keep each Viewer tab on its displayed single item and clear multi-selection.
                                for pid in [target_pane, old_peer] {
                                    let fallback_key = if pid == win.workspace.focused_pane_id {
                                        cur_focused_key
                                    } else {
                                        win.extra_viewers
                                            .get(&pid)
                                            .and_then(|ev| ev.selected_key)
                                            .or(cur_focused_key)
                                    };
                                    if let Some(tab) = win.workspace.pane_active_tab_mut(pid)
                                        && tab.pane_kind() == PaneContentKind::Viewer
                                    {
                                        let kept = tab.selected_key.or(fallback_key);
                                        tab.selected_key = kept;
                                        tab.selected_keys = kept.into_iter().collect();
                                        win.ui.viewer_multi_scroll_pts.remove(&pid);
                                    }
                                }
                            } else if let Some(new_peer) =
                                win.workspace.pane_active_tab(target_pane).and_then(|(_, lp)| lp)
                            {
                                // Newly linked: when linking Viewer <-> Grid, always sync Grid -> Viewer
                                // so we never overwrite Grid's selection with the Viewer's.
                                let target_kind =
                                    win.workspace.pane_active_tab(target_pane).map(|(t, _)| t.pane_kind());
                                let peer_kind = win.workspace.pane_active_tab(new_peer).map(|(t, _)| t.pane_kind());
                                let (src_pid, dst_pid) = match (target_kind, peer_kind) {
                                    (Some(PaneContentKind::Viewer), Some(PaneContentKind::Grid)) => {
                                        (new_peer, target_pane)
                                    }
                                    (Some(PaneContentKind::Grid), Some(PaneContentKind::Viewer)) => {
                                        (target_pane, new_peer)
                                    }
                                    _ => {
                                        let fp = win.workspace.focused_pane_id;
                                        if fp == target_pane {
                                            (target_pane, new_peer)
                                        } else {
                                            (new_peer, target_pane)
                                        }
                                    }
                                };
                                let (src_key, src_keys) = if src_pid == win.workspace.focused_pane_id {
                                    (cur_focused_key, cur_focused_keys)
                                } else if let Some((st, _)) = win.workspace.pane_active_tab(src_pid) {
                                    let sks = if !st.selected_keys.is_empty() {
                                        st.selected_keys.clone()
                                    } else {
                                        st.selected_key.into_iter().collect()
                                    };
                                    (st.selected_key, sks)
                                } else {
                                    (None, Vec::new())
                                };
                                if let Some(dst_tab) = win.workspace.pane_active_tab_mut(dst_pid) {
                                    dst_tab.selected_key = src_key;
                                    dst_tab.selected_keys = src_keys;
                                }
                                if dst_pid == win.workspace.focused_pane_id
                                    && let Some(sk) = src_key
                                    && let Some(idx) = win.items.iter().position(|it| it.key == sk)
                                {
                                    let prev_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
                                    win.on_selection_key_changed(prev_key, Some(sk));
                                    win.selected = Some(idx);
                                    win.viewer.set_current(Some(idx));
                                    win.sync_video_player();
                                }
                            }
                            win.dirty = true;
                        }
                    }
                }
                Action::MoveTabToPane { tab_id, target_pane_id, split } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let old_pid = win.workspace.focused_pane_id;
                        win.save_current_scroll_anchor();
                        if target_pane_id != old_pid || split.is_some() {
                            win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        if win.workspace.move_tab_to_pane(tab_id, target_pane_id, split) {
                            win.activate_current_tab(&self.snapshot, false);
                        }
                    }
                }
                Action::TearOffTabToNewWindow(tab_id) => {
                    let torn = self.windows.get_mut(&id).and_then(|win| {
                        win.save_current_scroll_anchor();
                        let tab = win.workspace.tear_off_tab(tab_id)?;
                        win.activate_current_tab(&self.snapshot, false);
                        Some(tab)
                    });
                    if let Some(tab) = torn {
                        self.open_window_with_tab(event_loop, Some(tab));
                    }
                }

                // ---- Settings: Cache, Immich & Team ----
                Action::ClearThumbnailCache => {
                    let thumbs = Arc::clone(&self.thumbs);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-clear-thumbs".into()).spawn(move || {
                        let ok = thumbs.clear().is_ok();
                        let _ = proxy.send_event(UserEvent::ThumbCacheCleared { ok });
                    });
                }
                Action::RevealDebugLog => {
                    let path = logging::log_path();
                    logging::info("app", format!("revealing diagnostic log: {}", path.display()));
                    reveal_path(&path);
                }
                Action::ImmichSaveConfig { server_url, api_key, publish_edits, edits_root, path_mappings } => {
                    let account_id = self.active_immich_account_id();
                    let provided_key = api_key.as_deref().is_some_and(|k| !k.trim().is_empty());
                    let cfg = ImmichConfigInput {
                        account_id: account_id.clone(),
                        server_url: server_url.clone(),
                        api_key,
                        path_mappings: path_mappings.clone(),
                    };
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.immich_settings.status = Some("Saving Immich configuration…".to_owned());
                        win.dirty = true;
                    }
                    if let Some(sw) = self.settings_window.as_mut() {
                        sw.ui.immich_settings.status = Some("Saving Immich configuration…".to_owned());
                        sw.dirty = true;
                    }
                    let handles = self.session_handles.clone();
                    let secrets = Arc::clone(&self.immich_secrets);
                    let library = Arc::clone(&self.library);
                    let client_cache = Arc::clone(&self.immich_client_cache);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-immich-save".into()).spawn(move || {
                        let res = handles.immich_save_config(&cfg);
                        *client_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        let has_saved_key =
                            lookup_immich_api_key(&*secrets, &library, &account_id, &server_url)
                                .ok()
                                .flatten()
                                .is_some();
                        let result = match res {
                            Ok(_) => {
                                logging::info(
                                    "immich",
                                    format!(
                                        "saved config account={} url={} provided_key={} has_saved_key={} mappings={}",
                                        account_id,
                                        server_url,
                                        provided_key,
                                        has_saved_key,
                                        path_mappings.len()
                                    ),
                                );
                                Ok(())
                            }
                            Err(e) => {
                                logging::error(
                                    "immich",
                                    format!("save config failed account={} url={}: {e}", account_id, server_url),
                                );
                                Err(e.to_string())
                            }
                        };
                        let _ = proxy.send_event(UserEvent::ImmichConfigSaved {
                            window: id,
                            server_url,
                            publish_edits,
                            edits_root,
                            path_mappings,
                            has_saved_key,
                            result,
                        });
                    });
                }
                Action::ImmichTestConnection => {
                    let account_id = self.active_immich_account_id();
                    let (server_url, key_opt) = self
                        .settings_window
                        .as_ref()
                        .map(|sw| {
                            let draft = sw.ui.immich_settings.api_key_draft.trim().to_owned();
                            (sw.ui.immich_settings.server_url.clone(), (!draft.is_empty()).then_some(draft))
                        })
                        .or_else(|| {
                            self.windows.get(&id).map(|w| {
                                let draft = w.ui.immich_settings.api_key_draft.trim().to_owned();
                                (w.ui.immich_settings.server_url.clone(), (!draft.is_empty()).then_some(draft))
                            })
                        })
                        .unwrap_or_default();
                    let library = Arc::clone(&self.library);
                    let secrets = Arc::clone(&self.immich_secrets);
                    let client_cache = Arc::clone(&self.immich_client_cache);
                    let proxy = self.proxy.clone();
                    logging::info(
                        "immich",
                        format!(
                            "testing connection account={} url={} using_draft_key={}",
                            account_id,
                            server_url,
                            key_opt.is_some()
                        ),
                    );
                    let _ = std::thread::Builder::new().name("mirume-immich-test".into()).spawn(move || {
                        let t0 = Instant::now();
                        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(String, String), String> {
                            let key = match key_opt.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
                                Some(k) => k.to_owned(),
                                None => lookup_immich_api_key(&*secrets, &library, &account_id, &server_url)
                                    .map_err(|e| format!("read Keychain API key: {e}"))?
                                    .ok_or_else(|| "Immich API key is required".to_owned())?,
                            };
                            let client = ImmichClient::new(&server_url, key).map_err(|e| e.to_string())?;
                            let (about, user) = client.validate_connection().map_err(|e| e.to_string())?;
                            let normalized_url = server_url.trim().trim_end_matches('/').to_owned();
                            let existing = library
                                .immich_accounts()
                                .map_err(|e| e.to_string())?
                                .into_iter()
                                .find(|a| a.id == account_id);
                            let preserve_watermarks = existing.as_ref().is_some_and(|ex| {
                                ex.server_url == normalized_url && (ex.user_id.is_empty() || ex.user_id == user.id)
                            });
                            let display_name = if user.name.trim().is_empty() {
                                user.email.clone().unwrap_or_else(|| "Immich".to_owned())
                            } else {
                                user.name.clone()
                            };
                            let account = mirume_db::ImmichAccountRecord {
                                id: account_id.clone(),
                                server_url: normalized_url,
                                user_id: user.id.clone(),
                                display_name: display_name.clone(),
                                is_admin: about.is_admin,
                                last_sync_at: if preserve_watermarks {
                                    existing.as_ref().and_then(|a| a.last_sync_at)
                                } else {
                                    None
                                },
                                last_asset_updated_at: if preserve_watermarks {
                                    existing.as_ref().and_then(|a| a.last_asset_updated_at)
                                } else {
                                    None
                                },
                            };
                            library.upsert_immich_account(&account).map_err(|e| e.to_string())?;
                            *client_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            Ok((
                                format!(
                                    "Connected as {} (Immich {}.{}.{})",
                                    display_name, about.version.major, about.version.minor, about.version.patch
                                ),
                                format!(
                                    "user_id={} admin={} version={}.{}.{}",
                                    user.id, about.is_admin, about.version.major, about.version.minor, about.version.patch
                                ),
                            ))
                        }));
                        let (connected, status) = match outcome {
                            Ok(Ok((msg, detail))) => {
                                logging::info(
                                    "immich",
                                    format!("connection test ok in {:.2}s ({detail})", t0.elapsed().as_secs_f64()),
                                );
                                (Some(true), msg)
                            }
                            Ok(Err(e)) => {
                                logging::error(
                                    "immich",
                                    format!("connection test failed in {:.2}s: {e}", t0.elapsed().as_secs_f64()),
                                );
                                (Some(false), format!("Connection failed: {e}"))
                            }
                            Err(_) => {
                                logging::error("immich", "connection test panicked (see PANIC entry above)");
                                (Some(false), "Connection failed: internal panic (see log)".to_owned())
                            }
                        };
                        let _ = proxy.send_event(UserEvent::ImmichStatus {
                            window: Some(id),
                            connected,
                            status,
                            refresh: true,
                        });
                    });
                }
                Action::ImmichSyncNow => {
                    self.spawn_immich_sync(Some(id), "manual");
                }
                Action::ImmichFindMyMappings => {
                    let account_id = self.active_immich_account_id();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.immich_settings.status = Some("Scanning local mounts…".to_owned());
                        win.dirty = true;
                    }
                    if let Some(sw) = self.settings_window.as_mut() {
                        sw.ui.immich_settings.status = Some("Scanning local mounts…".to_owned());
                        sw.dirty = true;
                    }
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-immich-map".into()).spawn(move || {
                        let discovered: Vec<(String, PathBuf)> = handles
                            .immich_find_my_mappings(&account_id, &[])
                            .unwrap_or_default()
                            .into_iter()
                            .map(|d| (d.mapping.server_prefix, PathBuf::from(d.mapping.local_prefix)))
                            .collect();
                        logging::info(
                            "immich",
                            format!("find-mine account={} discovered={} mappings", account_id, discovered.len()),
                        );
                        let _ = proxy.send_event(UserEvent::ImmichMappingsDiscovered {
                            window: id,
                            discovered,
                        });
                    });
                }
                Action::ImmichPublishSelectedEdits => {
                    let sw_edits_root = self
                        .settings_window
                        .as_ref()
                        .and_then(|sw| sw.ui.immich_settings.edits_root.clone());
                    let info = self.windows.get(&id).and_then(|w| {
                        let items = w.selected_items_cloned();
                        (!items.is_empty()).then_some((sw_edits_root.or_else(|| w.ui.immich_settings.edits_root.clone()), items))
                    });
                    if let Some((configured_edits_root, items)) = info {
                        let root_map: HashMap<i64, PathBuf> = self
                            .snapshot
                            .sidebar_data
                            .roots
                            .iter()
                            .map(|r| (r.key, r.path.clone()))
                            .collect();
                        let edits_root = configured_edits_root.or_else(|| {
                            items
                                .first()
                                .and_then(|it| {
                                    root_map
                                        .get(&it.root_key)
                                        .map(|rp| rp.parent().unwrap_or(rp.as_path()).join("__edit"))
                                })
                                .or_else(|| {
                                    self.snapshot
                                        .sidebar_data
                                        .roots
                                        .first()
                                        .map(|r| r.path.parent().unwrap_or(r.path.as_path()).join("__edit"))
                                })
                        });
                        if let Some(edits_root) = edits_root {
                            let mut jobs = Vec::new();
                            for item in items {
                                let Some(root_path) = root_map.get(&item.root_key).cloned() else {
                                    continue;
                                };
                                let (master_key, copy_id, copy_num) = self.snapshot.resolve_item_target(item.key);
                                let recipe = self.item_recipe(item.key);
                                if recipe.is_identity() {
                                    continue;
                                }
                                jobs.push((
                                    item,
                                    root_path,
                                    master_key,
                                    copy_id.unwrap_or_default().to_owned(),
                                    copy_num.max(0) as u32,
                                    recipe,
                                ));
                            }
                            let (activity_id, _) = self.begin_activity(
                                "Publish Immich Edits",
                                format!("Publishing {} edited file(s)…", jobs.len()),
                                false,
                            );
                            if let Some(win) = self.windows.get_mut(&id) {
                                win.ui.immich_settings.status = Some(format!("Publishing {} __edit renders…", jobs.len()));
                                win.dirty = true;
                            }
                            let publish_account_id = self.active_immich_account_id();
                            let fs = Arc::clone(&self.fs);
                            let handles = self.session_handles.clone();
                            let proxy = self.proxy.clone();
                            let _ = std::thread::Builder::new().name("mirume-immich-pub".into()).spawn(move || {
                                let cfg = PublishConfig {
                                    edits_root,
                                    enabled: true,
                                    paused: false,
                                    format: PublishFormat::Jpeg,
                                    rest_seconds: 0.0,
                                    library_id: None,
                                };
                                let total = jobs.len();
                                let mut published = 0usize;
                                let mut last_err = None;
                                for (idx, (item, root_path, master_key, copy_id, copy_number, recipe)) in jobs.into_iter().enumerate() {
                                    let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, u32::MAX) else {
                                        continue;
                                    };
                                    let tiles = mirume_develop::TileImage::from_rgba8_srgb(w, h, &rgba);
                                    let cand = PublishCandidate {
                                        file_id: master_key.to_string(),
                                        copy_id,
                                        copy_number,
                                        root_path,
                                        relative_path: item.rel_path.clone(),
                                        original_immich_asset_id: None,
                                        recipe_hash: recipe.content_hash(),
                                        recipe,
                                    };
                                    let res = handles.immich_publish_edit(&publish_account_id, &cand, &tiles, &cfg);
                                    match res {
                                        Ok(_) => published += 1,
                                        Err(e) => {
                                            logging::error("immich", format!("publish edit failed: {e}"));
                                            last_err = Some(e.to_string());
                                        }
                                    }
                                    let _ = proxy.send_event(UserEvent::ActivityUpdate {
                                        id: activity_id,
                                        title: "Publish Immich Edits".to_owned(),
                                        detail: format!("{} / {} published", idx + 1, total),
                                        fraction: (total > 0).then_some((idx + 1) as f32 / total as f32),
                                        finished: false,
                                    });
                                }
                                let _ = proxy.send_event(UserEvent::ImmichPublishFinished {
                                    window: id,
                                    activity_id,
                                    published,
                                    last_err,
                                });
                            });
                        } else {
                            let msg = "No edits folder configured or source root available".to_owned();
                            if let Some(win) = self.windows.get_mut(&id) {
                                win.ui.immich_settings.status = Some(msg.clone());
                                win.dirty = true;
                            }
                            if let Some(sw) = self.settings_window.as_mut() {
                                sw.ui.immich_settings.status = Some(msg);
                                sw.dirty = true;
                            }
                        }
                    }
                }
                Action::TeamCreate { name, author } => {
                    if let Some(folder) = rfd::FileDialog::new().set_title(self.tr.t("team-create")).pick_folder() {
                        let team_name = if name.trim().is_empty() { "Team".to_owned() } else { name.trim().to_owned() };
                        let who = if author.trim().is_empty() { "Member".to_owned() } else { author.trim().to_owned() };
                        self.spawn_session_job(vec![(
                            catalog::TEAM_CREATE,
                            vec![folder.to_string_lossy().into_owned(), team_name, who],
                        )]);
                    }
                }
                Action::TeamJoin { author } => {
                    if let Some(folder) = rfd::FileDialog::new().set_title(self.tr.t("team-join")).pick_folder() {
                        let who = if author.trim().is_empty() { "Member".to_owned() } else { author.trim().to_owned() };
                        self.spawn_session_job(vec![(
                            catalog::TEAM_JOIN,
                            vec![folder.to_string_lossy().into_owned(), who],
                        )]);
                    }
                }
                Action::TeamAddRoot => {
                    if let Some(folder) = rfd::FileDialog::new().set_title(self.tr.t("team-add-root")).pick_folder() {
                        let label = folder
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "Root".to_owned());
                        self.spawn_session_job(vec![(
                            catalog::TEAM_ADD_ROOT,
                            vec![folder.to_string_lossy().into_owned(), label],
                        )]);
                    }
                }
                Action::TeamSync => {
                    self.spawn_session_job(vec![(catalog::TEAM_SYNC, vec![])]);
                }
                Action::TeamToggleClaim => {
                    let scope_key = self
                        .windows
                        .get(&id)
                        .and_then(|w| match &w.tab().scope {
                            SidebarScope::Root(rk) => Some(format!("root:{rk}")),
                            SidebarScope::Folder { root_key, rel_prefix } => {
                                Some(format!("folder:{root_key}:{rel_prefix}"))
                            }
                            SidebarScope::Album(ak) => Some(format!("album:{ak}")),
                            _ => None,
                        })
                        .or_else(|| self.team_reviews.first().map(|r| r.scope_key.clone()))
                        .or_else(|| {
                            self.team_shared_roots
                                .first()
                                .map(|tr| format!("teamroot:{}", tr.id))
                        });
                    let currently_claimed = self.team_claim.as_ref().is_some_and(|c| c.claimed_by_self);
                    if let Some(key) = scope_key {
                        self.team_review(&key, !currently_claimed);
                    }
                    if let Some(claim) = &mut self.team_claim {
                        if currently_claimed {
                            claim.claimed_by_self = false;
                            claim.claimed_by = None;
                        } else {
                            claim.claimed_by_self = true;
                            claim.claimed_by = Some(self.snapshot.team_status.author.clone());
                        }
                    }
                    self.spawn_session_job(vec![(catalog::TEAM_SYNC, vec![])]);
                    self.mark_all_dirty();
                }
                Action::TeamForceReadAgain => {
                    let team_sync = Arc::clone(&self.team_sync);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-team-reread".into()).spawn(move || {
                        let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = ts.force_read_again();
                        let _ = proxy.send_event(UserEvent::TeamActionFinished);
                    });
                }
                Action::TeamLeave => {
                    self.spawn_session_job(vec![(catalog::TEAM_LEAVE, vec![])]);
                }

                // ---- Extended Swift-parity actions ----
                Action::AddFolderToImport(src) => self.open_import_sheet_for(id, src),
                Action::AddSingleFilesInPlace(paths) => self.route_single_media_files(Some(id), paths),
                Action::RescanRoot(root_key) => self.spawn_root_rescan(root_key, None),
                Action::IncludeWholeFolder(root_key) => {
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-include-folder".into()).spawn(move || {
                        match handles.include_whole_folder(root_key) {
                            Ok(true) => {
                                let _ = proxy.send_event(UserEvent::WholeFolderIncluded { root_key });
                            }
                            Ok(false) => {}
                            Err(e) => eprintln!("mirume: include whole folder: {e}"),
                        }
                    });
                }
                Action::RelinkRoot(root_key) => self.relink_root_from_picker(id, root_key),
                Action::RemoveRoot(root_key) => self.remove_root(root_key),
                Action::CancelScan => {
                    self.session_cancel.cancel();
                    for token in self.activity_cancellers.values() {
                        token.store(true, Ordering::Release);
                    }
                    self.queued.clear();
                    self.after_scan_exec.clear();
                    self.progress = None;
                    self.scanning_roots.clear();
                    self.mark_all_dirty();
                }
                Action::RenameAlbumGroup { key, name } => {
                    let trimmed = name.trim().to_owned();
                    if !trimmed.is_empty() {
                        if let Some(g) = self.snapshot.sidebar_data.album_groups.iter_mut().find(|g| g.key == key) {
                            g.name = trimmed.clone();
                        }
                        self.db_writer.submit(&self.library, move |lib| {
                            let _ = lib.rename_album_group(key, &trimmed);
                        });
                        self.mark_all_dirty();
                        self.refresh_snapshot(None);
                    }
                }
                Action::CloseProject => {
                    if let Ok(mut s) = self.session.lock()
                        && let Err(e) = s.close_project()
                    {
                        eprintln!("mirume: close_project: {e}");
                    }
                    self.refresh_session_views();
                    self.refresh_snapshot(None);
                }
                Action::EmptyBin => self.empty_bin(),
                Action::AddItemsToAlbum { album_key, item_keys } => {
                    let mut seen = HashSet::with_capacity(item_keys.len());
                    let masters: Vec<i64> = item_keys
                        .iter()
                        .map(|k| self.snapshot.master_file_key(*k))
                        .filter(|k| seen.insert(*k))
                        .collect();
                    let added_count = masters.len();
                    let album_name = self
                        .snapshot
                        .sidebar_data
                        .albums
                        .iter()
                        .find(|a| a.key == album_key)
                        .map(|a| a.name.clone());
                    self.snapshot.patch_album_members_in_memory(album_key, &masters, true);
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.add_to_album_batch(album_key, &masters);
                    });
                    if added_count > 0 {
                        let msg = match album_name {
                            Some(name) => self.tr.t_args("toast-added-to-album-named", &[("name", name.into())]),
                            None => self.tr.t("toast-added-to-album"),
                        };
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.push_toast(msg);
                            win.dirty = true;
                        }
                    }
                    self.sync_windows_from_current_snapshot();
                    self.refresh_snapshot(None);
                }
                Action::OpenItemInNewTab(item_key) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        let scope = win.tab().scope.clone();
                        let multi_scopes = win.tab().multi_scopes.clone();
                        win.workspace.new_tab(scope);
                        let tab = win.tab_mut();
                        tab.multi_scopes = multi_scopes;
                        tab.selected_key = Some(item_key);
                        tab.selected_keys = vec![item_key];
                        tab.viewing = true;
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
                Action::OpenItemInSplit(item_key) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        let mut tab = win.tab().clone();
                        tab.selected_key = Some(item_key);
                        tab.selected_keys = vec![item_key];
                        tab.viewing = true;
                        win.workspace.split_focused_pane_with_tab(WorkspaceSplitAxis::Horizontal, tab, false);
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
                Action::OpenItemInNewWindow(item_key) => {
                    if let Some(mut tab) = self.windows.get(&id).map(|w| w.tab().clone()) {
                        tab.selected_key = Some(item_key);
                        tab.selected_keys = vec![item_key];
                        tab.viewing = true;
                        tab.split = false;
                        self.open_window_with_tab(event_loop, Some(tab));
                    }
                }
                Action::MoveTabToPaneAt { tab_id, target_pane_id, split, index } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let old_pid = win.workspace.focused_pane_id;
                        win.save_current_scroll_anchor();
                        if target_pane_id != old_pid || split.is_some() {
                            win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        if win.workspace.move_tab_to_pane_at(tab_id, target_pane_id, split, index) {
                            win.activate_current_tab(&self.snapshot, false);
                        }
                    }
                }
                Action::GridTopInset(inset) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.grid.set_top_inset(f64::from(inset.max(0.0)));
                        win.dirty = true;
                    }
                }
                Action::SetCropEditing(on) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer.set_crop_editing(on);
                        win.dirty = true;
                    }
                }
                Action::PickSkinToneAt(pt) => self.run_pick_skin_tone(id, pt),
                Action::DetectFacesNow => {
                    self.ensure_portrait_face_masks_for_window(id);
                    self.mark_all_dirty();
                }
                Action::TogglePinLut(lut_id) => {
                    if let Some(pos) = self.prefs.pinned_luts.iter().position(|p| *p == lut_id) {
                        self.prefs.pinned_luts.remove(pos);
                    } else {
                        self.prefs.pinned_luts.push(lut_id);
                    }
                    let pinned: HashSet<String> = self.prefs.pinned_luts.iter().cloned().collect();
                    for win in self.windows.values_mut() {
                        win.ui.extra.pinned_luts = pinned.clone();
                        win.dirty = true;
                    }
                    self.save_prefs_from_focused(true);
                }
                Action::PickExportLutDestination => {
                    let default_name = self
                        .windows
                        .get(&id)
                        .map(|w| format!("{}.cube", w.ui.export_lut_sheet.title.trim()))
                        .unwrap_or_else(|| "Mirume Look.cube".to_owned());
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_title("Export LUT")
                        .set_file_name(&default_name)
                        .add_filter("3D LUT", &["cube"])
                        .save_file()
                        && let Some(win) = self.windows.get_mut(&id)
                    {
                        win.ui.export_lut_sheet.destination = Some(dest);
                        win.ui.export_lut_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::RunExportLutWithDomain { cube_size, lumix_photo_style, log_domain, title, destination } => {
                    self.run_export_lut_with_domain(id, cube_size, lumix_photo_style, log_domain, title, destination);
                }
                Action::DropLookMatchReferenceImage(path) => self.load_look_reference_from_file(id, &path),
                Action::PasteLookMatchReferenceImage => self.paste_look_reference(id),
                Action::UseSelectedAsLookMatchReference => self.use_selected_as_look_reference(id),
                Action::ReorderMaskLayer { from, to } => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &win.active_edit
                    {
                        let mut recipe = edit.recipe.clone();
                        let layers = ensure_mask_layers_in_recipe(&mut recipe);
                        if from < layers.len() && to < layers.len() && from != to {
                            let layer = layers.remove(from);
                            layers.insert(to, layer);
                            win.ui.active_layer_idx = Some(to);
                            win.commit_recipe(&lib, recipe);
                        }
                    }
                }
                Action::UpdateSnapshot(snap_id) => {
                    let bytes = self.windows.get(&id).and_then(|w| {
                        w.active_edit.as_ref()?.recipe.normalized().canonical_json_bytes().ok()
                    });
                    if let Some(bytes) = bytes {
                        self.db_writer.submit(&self.library, move |lib| {
                            let _ = lib.write(|tx| {
                                tx.execute("UPDATE edit_snapshot SET recipe = ?1 WHERE id = ?2", (&bytes, &snap_id))?;
                                Ok(())
                            });
                        });
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.selected_meta = None;
                            win.dirty = true;
                        }
                        self.mark_all_dirty();
                    }
                }
                Action::RenameSnapshot { id: snap_id, name } => {
                    let trimmed = name.trim().to_owned();
                    if !trimmed.is_empty() {
                        if let Some(win) = self.windows.get_mut(&id)
                            && let Some(meta) = win.selected_meta.as_mut()
                        {
                            for s in &mut meta.snapshots {
                                if s.id == snap_id {
                                    s.name = trimmed.clone();
                                }
                            }
                            for s in &mut meta.snapshot_entries {
                                if s.id == snap_id {
                                    s.name = trimmed.clone();
                                }
                            }
                        }
                        self.db_writer.submit(&self.library, move |lib| {
                            let _ = lib.write(|tx| {
                                tx.execute("UPDATE edit_snapshot SET name = ?1 WHERE id = ?2", (&trimmed, &snap_id))?;
                                Ok(())
                            });
                        });
                        self.mark_all_dirty();
                    }
                }
                Action::CreateSnapshotFromHistory { index, name } => {
                    let trimmed = name.trim().to_owned();
                    let payload = self.windows.get(&id).and_then(|w| {
                        let e = w.active_edit.as_ref()?;
                        let mut history = e.history.clone();
                        let recipe = history.jump(index)?.normalized();
                        Some((e.file_key, e.copy_id.clone(), recipe.canonical_json_bytes().ok()))
                    });
                    if !trimmed.is_empty()
                        && let Some((file_key, copy_id, bytes)) = payload
                    {
                        self.db_writer.submit(&self.library, move |lib| {
                            let _ = lib.create_edit_snapshot(file_key, copy_id.as_deref(), &trimmed, bytes.as_deref());
                        });
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.selected_meta = None;
                            win.dirty = true;
                        }
                        self.mark_all_dirty();
                    }
                }
                Action::SaveNoteForItem { item_key, text } => {
                    let copy_override = self
                        .windows
                        .get(&id)
                        .filter(|w| w.selected.and_then(|i| w.items.get(i)).is_some_and(|it| it.key == item_key))
                        .and_then(|w| w.active_copy_id.clone());
                    self.save_note_for_item(item_key, copy_override.as_deref(), &text);
                }
                Action::PickImmichEditsRoot => {
                    if let Some(folder) = rfd::FileDialog::new().set_title("Choose Immich Edits Folder").pick_folder() {
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.immich_settings.edits_root = Some(folder.clone());
                            win.dirty = true;
                        }
                        if let Some(sw) = self.settings_window.as_mut() {
                            sw.ui.immich_settings.edits_root = Some(folder);
                            sw.dirty = true;
                        }
                    }
                }
                Action::PickCaptureOneFolderMapping { index } => {
                    if let Some(folder) = rfd::FileDialog::new().set_title("Locate Capture One Folder").pick_folder()
                        && let Some(win) = self.windows.get_mut(&id)
                        && let Some(entry) = win.ui.capture_one_sheet.folder_mappings.get_mut(index)
                    {
                        entry.1 = Some(folder);
                        win.dirty = true;
                    }
                }
                Action::RunCaptureOneImportWithOptions {
                    catalog_path,
                    import_ratings,
                    import_labels,
                    import_albums,
                    import_keywords,
                    folder_mappings,
                } => {
                    let opts = CaptureOneImportOptions {
                        import_albums,
                        import_smart_albums: import_albums,
                        import_ratings,
                        import_color_labels: import_labels,
                        import_keywords,
                        ..CaptureOneImportOptions::default()
                    };
                    let map: HashMap<String, String> = folder_mappings
                        .into_iter()
                        .map(|(prefix, local)| (prefix, local.to_string_lossy().into_owned()))
                        .collect();
                    let (activity_id, _) = self.begin_activity(
                        self.tr.t("cmd-library-import-capture-one"),
                        catalog_path.display().to_string(),
                        false,
                    );
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.capture_one_sheet.status = Some("Importing Capture One catalog…".to_owned());
                        win.dirty = true;
                    }
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-c1-import".into()).spawn(move || {
                        let result = handles
                            .import_capture_one(&catalog_path, (!map.is_empty()).then_some(&map), &opts)
                            .map_err(|e| e.to_string());
                        let _ = proxy.send_event(UserEvent::CaptureOneImported {
                            window: id,
                            activity_id,
                            result,
                        });
                    });
                }
                Action::SetDuplicateKeeper { group_idx, key } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(group) = win.ui.duplicates_sheet.groups.get_mut(group_idx)
                    {
                        for m in &mut group.members {
                            m.keeper = m.key == key;
                            if m.keeper {
                                win.ui.duplicates_sheet.selected_trash_keys.remove(&m.key);
                            } else {
                                win.ui.duplicates_sheet.selected_trash_keys.insert(m.key);
                            }
                        }
                        win.dirty = true;
                    }
                }
                Action::RemoveDuplicatesFromLibrary(keys) => self.remove_files_from_library(id, &keys),
                Action::TeamLocateSharedRoot(root_id) => {
                    if let Some(folder) = rfd::FileDialog::new().set_title(self.tr.t("team-add-root")).pick_folder() {
                        let team_sync = Arc::clone(&self.team_sync);
                        let proxy = self.proxy.clone();
                        let _ = std::thread::Builder::new().name("mirume-team-root".into()).spawn(move || {
                            let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                            if let Err(e) = ts.map_root(&TeamRootId::new(root_id), Some(&folder)) {
                                eprintln!("mirume: team map_root: {e}");
                            }
                            let _ = proxy.send_event(UserEvent::TeamActionFinished);
                        });
                    }
                }
                Action::TeamSetAuthor(author) => {
                    let trimmed = author.trim().to_owned();
                    if !trimmed.is_empty() {
                        self.snapshot.team_status.author = trimmed.clone();
                        self.db_writer.submit(&self.library, move |lib| {
                            let _ = lib.set_team_author(&trimmed);
                        });
                        self.mark_all_dirty();
                        self.refresh_snapshot(None);
                    }
                }
                Action::TeamStartReview(key) => self.team_review(&key, true),
                Action::TeamEndReview(key) => self.team_review(&key, false),
                Action::NewTabInPane(pane_id) => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let old_pid = win.workspace.focused_pane_id;
                        win.save_current_scroll_anchor();
                        if pane_id != old_pid {
                            win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        let scope = win
                            .workspace
                            .pane_active_tab(pane_id)
                            .map(|(t, _)| t.scope.clone())
                            .unwrap_or(SidebarScope::AllMedia);
                        let title = WorkspaceTab::new(0, scope.clone()).title_with_snapshot(&self.snapshot, &self.tr);
                        if win.workspace.new_tab_in_pane(pane_id, scope, title).is_some() {
                            if win.workspace.focused_pane_id != old_pid || win.workspace.focused_pane_id == pane_id {
                                win.activate_current_tab(&self.snapshot, false);
                            } else {
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::DuplicateTabInPane { pane_id, tab_id } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let old_pid = win.workspace.focused_pane_id;
                        win.save_current_scroll_anchor();
                        if pane_id != old_pid {
                            win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        if win.workspace.duplicate_tab_in_pane(pane_id, tab_id).is_some() {
                            if win.workspace.focused_pane_id != old_pid || win.workspace.focused_pane_id == pane_id {
                                win.activate_current_tab(&self.snapshot, false);
                            } else {
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::SplitPane { pane_id, axis } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        if win.workspace.split_pane(pane_id, axis).is_some() {
                            win.activate_current_tab(&self.snapshot, false);
                        }
                    }
                }
                Action::CloseOtherTabsInPane { pane_id, keep_tab_id } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let is_focused = pane_id == win.workspace.focused_pane_id;
                        if is_focused {
                            win.save_current_scroll_anchor();
                        }
                        if win.workspace.close_other_tabs_in_pane(pane_id, keep_tab_id) > 0 {
                            if is_focused {
                                win.activate_current_tab(&self.snapshot, false);
                            } else {
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::SelectTabByIndex(idx) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        if win.workspace.select_tab_by_index(idx).is_some() {
                            win.activate_current_tab(&self.snapshot, false);
                        }
                    }
                }
                Action::CrossWindowTabDragUpdate { tab_id: _, title, local_pos: _ } => {
                    self.update_cross_window_drag_hover(id, ExternalWorkspaceDragKind::Tab { title });
                }
                Action::CrossWindowAssetDragUpdate { item_keys, label, local_pos: _ } => {
                    self.update_cross_window_drag_hover(
                        id,
                        ExternalWorkspaceDragKind::Asset { keys: item_keys, label },
                    );
                }
                Action::CrossWindowDragEnd => {
                    self.clear_cross_window_drag();
                }
                Action::TearOffTabAt { tab_id, local_pos } => {
                    self.clear_cross_window_drag();
                    let snap_rev = self.library.revision();
                    let hovered = self.find_hovered_other_window(id);
                    if let Some((dest_id, dest_pos)) = hovered {
                        let title = self
                            .windows
                            .get(&id)
                            .and_then(|w| w.workspace.pane_id_of_tab(tab_id).and_then(|pid| w.workspace.pane_active_tab(pid)))
                            .map(|(t, _)| t.title_with_snapshot(&self.snapshot, &self.tr))
                            .unwrap_or_default();
                        let torn = self.windows.get_mut(&id).and_then(|src| {
                            src.save_current_scroll_anchor();
                            let tab = src.workspace.take_tab_for_transfer(tab_id)?;
                            src.activate_current_tab(&self.snapshot, false);
                            Some(tab)
                        });
                        if let Some(tab) = torn
                            && let Some(dest) = self.windows.get_mut(&dest_id)
                        {
                            let ext_kind = ExternalWorkspaceDragKind::Tab { title };
                            let drop_target = mirume_ui::workspace_ui::resolve_external_drop_target(
                                &dest.ctx,
                                &dest.ui.extra.workspace_tree,
                                dest_pos,
                                &ext_kind,
                            );
                            let target_pane_id = drop_target
                                .map(|t| t.target_pane_id())
                                .unwrap_or(dest.workspace.focused_pane_id);
                            let split = drop_target.and_then(|t| t.split());
                            let index = drop_target.and_then(|t| t.tab_index());
                            let old_dest_pid = dest.workspace.focused_pane_id;
                            dest.save_current_scroll_anchor();
                            if target_pane_id != old_dest_pid || split.is_some() {
                                dest.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                            }
                            dest.workspace.insert_external_tab_at(tab, target_pane_id, split, index);
                            dest.activate_current_tab(&self.snapshot, false);
                            dest.window.focus_window();
                            self.focused = Some(dest_id);
                        }
                    } else {
                        let screen_pos = self.screen_drop_position(id, local_pos);
                        let torn = self.windows.get_mut(&id).and_then(|src| {
                            src.save_current_scroll_anchor();
                            let tab = src.workspace.take_tab_for_transfer(tab_id)?;
                            src.activate_current_tab(&self.snapshot, false);
                            Some(tab)
                        });
                        if let Some(tab) = torn {
                            self.open_window_with_tab_at(event_loop, Some(tab), screen_pos);
                        }
                    }
                }
                Action::DropAssetsOnPaneAt { item_keys, target_pane_id, split, index } => {
                    let snap_rev = self.library.revision();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let old_pid = win.workspace.focused_pane_id;
                        win.save_current_scroll_anchor();
                        if target_pane_id != old_pid || split.is_some() {
                            win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        let scope = win.tab().scope.clone();
                        let title = item_keys
                            .first()
                            .and_then(|&k| {
                                self.snapshot
                                    .items
                                    .iter()
                                    .find(|it| it.key == k)
                                    .and_then(|it| it.path.file_name())
                                    .map(|n| n.to_string_lossy().into_owned())
                            })
                            .unwrap_or_else(|| "Viewer".to_owned());
                        if win
                            .workspace
                            .open_assets_in_pane_at(&item_keys, scope, title, target_pane_id, split, index)
                            .is_some()
                        {
                            win.activate_current_tab(&self.snapshot, false);
                        }
                    }
                }
                Action::TearOffAssetsAt { item_keys, local_pos } => {
                    self.clear_cross_window_drag();
                    if item_keys.is_empty() {
                        continue;
                    }
                    let snap_rev = self.library.revision();
                    let src_scope = self
                        .windows
                        .get(&id)
                        .map(|w| w.tab().scope.clone())
                        .unwrap_or(SidebarScope::AllMedia);
                    let title = item_keys
                        .first()
                        .and_then(|&k| {
                            self.snapshot
                                .items
                                .iter()
                                .find(|it| it.key == k)
                                .and_then(|it| it.path.file_name())
                                .map(|n| n.to_string_lossy().into_owned())
                        })
                        .unwrap_or_else(|| "Viewer".to_owned());
                    if let Some((dest_id, dest_pos)) = self.find_hovered_other_window(id) {
                        if let Some(dest) = self.windows.get_mut(&dest_id) {
                            let ext_kind = ExternalWorkspaceDragKind::Asset {
                                keys: item_keys.clone(),
                                label: title.clone(),
                            };
                            let drop_target = mirume_ui::workspace_ui::resolve_external_drop_target(
                                &dest.ctx,
                                &dest.ui.extra.workspace_tree,
                                dest_pos,
                                &ext_kind,
                            );
                            let target_pane_id = drop_target
                                .map(|t| t.target_pane_id())
                                .unwrap_or(dest.workspace.focused_pane_id);
                            let split = drop_target.and_then(|t| t.split());
                            let index = drop_target.and_then(|t| t.tab_index());
                            let old_dest_pid = dest.workspace.focused_pane_id;
                            dest.save_current_scroll_anchor();
                            if target_pane_id != old_dest_pid || split.is_some() {
                                dest.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                            }
                            dest.workspace.open_assets_in_pane_at(
                                &item_keys,
                                src_scope,
                                title,
                                target_pane_id,
                                split,
                                index,
                            );
                            dest.activate_current_tab(&self.snapshot, false);
                            dest.window.focus_window();
                            self.focused = Some(dest_id);
                        }
                    } else {
                        let screen_pos = self.screen_drop_position(id, local_pos);
                        let mut tab = WorkspaceTab::new(0, src_scope);
                        tab.selected_key = item_keys.first().copied();
                        tab.selected_keys = item_keys;
                        tab.viewing = true;
                        tab.split = false;
                        self.open_window_with_tab_at(event_loop, Some(tab), screen_pos);
                    }
                }
                Action::NavigateDay(dir) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && !win.items.is_empty()
                    {
                        let item_day = |it: &SessionItem| day_number(it.modified_secs.map(|s| s.floor() as i64).unwrap_or(0), 0);
                        let cur_idx = win.selected.unwrap_or(0).min(win.items.len() - 1);
                        let cur_day = item_day(&win.items[cur_idx]);
                        let target_idx = if dir > 0 {
                            (cur_idx + 1..win.items.len()).find(|&i| item_day(&win.items[i]) != cur_day)
                        } else if dir < 0 {
                            (0..cur_idx)
                                .rev()
                                .find(|&i| item_day(&win.items[i]) != cur_day)
                                .map(|end_of_prev_day| {
                                    let target_day = item_day(&win.items[end_of_prev_day]);
                                    (0..=end_of_prev_day)
                                        .rev()
                                        .take_while(|&j| item_day(&win.items[j]) == target_day)
                                        .last()
                                        .unwrap_or(end_of_prev_day)
                                })
                        } else {
                            None
                        };
                        if let Some(target) = target_idx {
                            let rm = win.ui.extra.reduce_motion;
                            win.set_selected(&self.snapshot, Some(target), true);
                            win.grid.reveal_eased(target as u32, rm, Instant::now());
                        }
                    }
                }
                Action::SetPortraitSlidersForFace { sliders, face_idx, commit } => {
                    self.ensure_portrait_face_masks_for_window(id);
                    let lib = Arc::clone(&self.library);
                    let mut live_updated = false;
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.selected_face_idx = face_idx;
                        if let Some(edit) = &win.active_edit {
                            let mut recipe = edit.recipe.clone();
                            sliders.sync_into_recipe(&mut recipe, face_idx.map(|i| i as i32));
                            if commit {
                                win.commit_recipe(&lib, recipe);
                            } else if let Some(edit_mut) = &mut win.active_edit {
                                edit_mut.recipe = recipe.clone();
                                win.viewer.set_recipe(recipe, false);
                                win.dirty = true;
                                live_updated = true;
                            }
                        }
                    }
                    if live_updated {
                        self.submit_live_preview_for_window(id);
                    }
                }
                Action::RequestAiFaceMaskForFace { layer_idx, part, face_idx } => {
                    self.run_request_ai_face_mask(id, layer_idx, part, face_idx);
                }
                Action::EnsureRetouchLayer { is_clone } => {
                    let lib = Arc::clone(&self.library);
                    let mut live_updated = false;
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &win.active_edit
                    {
                        let mut recipe = edit.recipe.clone();
                        let actual_idx = ensure_retouch_layer_in_recipe(&mut recipe, is_clone);
                        win.ui.active_layer_idx = Some(actual_idx);
                        win.ui.active_component_idx = 0;
                        win.commit_recipe(&lib, recipe);
                        live_updated = true;
                    }
                    if live_updated {
                        self.submit_live_preview_for_window(id);
                    }
                }
                Action::SetColorRangePreview(on) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.color_range_preview = on;
                        win.dirty = true;
                    }
                }
                Action::OpenNewAlbumPrompt => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.sidebar = true;
                        win.ui.focus_mode = false;
                        win.ui.new_album_open = true;
                        win.dirty = true;
                    }
                }
                Action::ViewerMultiClick { pane_id, file_key, double, toggle } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let viewer_pid = if pane_id == 0 { win.workspace.focused_pane_id } else { pane_id };
                        if let Some(grid_pid) = win.workspace.linked_grid_for_viewer(viewer_pid) {
                            let (cur_primary, cur_keys) = if grid_pid == win.workspace.focused_pane_id {
                                (
                                    win.selected.and_then(|i| win.items.get(i)).map(|it| it.key),
                                    win.selected_file_keys(),
                                )
                            } else if let Some((gt, _)) = win.workspace.pane_active_tab(grid_pid) {
                                let ks = if !gt.selected_keys.is_empty() {
                                    gt.selected_keys.clone()
                                } else {
                                    gt.selected_key.into_iter().collect()
                                };
                                (gt.selected_key, ks)
                            } else {
                                (None, Vec::new())
                            };
                            let (new_primary, new_keys) = if double {
                                (Some(file_key), vec![file_key])
                            } else if toggle {
                                if cur_keys.len() > 1 && cur_keys.contains(&file_key) {
                                    let next: Vec<i64> =
                                        cur_keys.into_iter().filter(|&k| k != file_key).collect();
                                    let next_primary = if cur_primary == Some(file_key) {
                                        next.first().copied()
                                    } else {
                                        cur_primary.or_else(|| next.first().copied())
                                    };
                                    (next_primary, next)
                                } else {
                                    (cur_primary.or(Some(file_key)), cur_keys)
                                }
                            } else {
                                (Some(file_key), cur_keys)
                            };

                            // Update linked Grid pane.
                            let rm = win.ui.extra.reduce_motion;
                            let now = Instant::now();
                            if grid_pid == win.workspace.focused_pane_id {
                                apply_grid_selection(&mut win.grid, &win.items, new_primary, &new_keys);
                                win.selected =
                                    new_primary.and_then(|pk| win.items.iter().position(|it| it.key == pk));
                                if double && let Some(idx) = win.selected {
                                    win.grid.reveal_eased(idx as u32, rm, now);
                                }
                                win.tab_mut().selected_key = new_primary;
                                win.tab_mut().selected_keys = new_keys.clone();
                                win.viewer.set_current(win.selected);
                                win.sync_video_player();
                            } else {
                                if let Some(gt) = win.workspace.pane_active_tab_mut(grid_pid) {
                                    gt.selected_key = new_primary;
                                    gt.selected_keys = new_keys.clone();
                                }
                                if let Some(sec) = win.extra_grids.get_mut(&grid_pid) {
                                    sec.selected_key = new_primary;
                                    sec.selected_keys = new_keys.clone();
                                    apply_grid_selection(&mut sec.grid, &sec.items, new_primary, &new_keys);
                                    if double
                                        && let Some(pk) = new_primary
                                        && let Some(idx) = sec.items.iter().position(|it| it.key == pk)
                                    {
                                        sec.grid.reveal_eased(idx as u32, rm, now);
                                    }
                                }
                            }

                            // Update linked Viewer pane.
                            if let Some(vt) = win.workspace.pane_active_tab_mut(viewer_pid) {
                                vt.selected_key = new_primary;
                                vt.selected_keys = new_keys.clone();
                            }
                            if viewer_pid == win.workspace.focused_pane_id {
                                win.selected =
                                    new_primary.and_then(|pk| win.items.iter().position(|it| it.key == pk));
                                win.active_copy_id = None;
                                win.viewer.set_current(win.selected);
                                win.sync_video_player();
                            }
                            if new_keys.len() < 2 {
                                win.ui.viewer_multi_scroll_pts.remove(&viewer_pid);
                            }
                            win.dirty = true;
                        }
                    }
                }
            }
        }
        // Cleanly revert live hover preview whenever pointer leaves a preset/LUT card.
        if !hover_preview_requested
            && let Some(win) = self.windows.get_mut(&id)
            && win.hover_preview_active
        {
            win.hover_preview_active = false;
            win.last_hover_preview_hash = None;
            let committed = win.active_edit.as_ref().map(|e| e.recipe.clone()).unwrap_or_default();
            win.viewer.set_recipe(committed, false);
            win.dirty = true;
        }
    }

    // ---- Extended Swift-parity action helpers --------------------------------------

    fn relink_root_from_picker(&mut self, id: WindowId, root_key: i64) {
        let root_name = self
            .snapshot
            .sidebar_data
            .roots
            .iter()
            .find(|r| r.key == root_key)
            .map(|r| r.name.clone())
            .unwrap_or_default();
        let Some(folder) = rfd::FileDialog::new().set_title(format!("Relink “{root_name}”…")).pick_folder() else {
            return;
        };
        self.spawn_relink_folder(id, folder);
    }

    fn spawn_relink_folder(&mut self, id: WindowId, folder: PathBuf) {
        let (activity_id, _) = self.begin_activity("Relink Missing Files", folder.display().to_string(), false);
        if let Some(win) = self.windows.get_mut(&id) {
            win.ui.relink_sheet.open = true;
            win.ui.relink_sheet.search_folder = Some(folder.clone());
            win.ui.relink_sheet.status = Some("Searching folder…".to_owned());
            win.dirty = true;
        }
        let handles = self.session_handles.clone();
        let session = Arc::clone(&self.session);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-relink".into()).spawn(move || {
            let res = handles.relink_all_missing_from_folder(&folder);
            if res.as_ref().is_ok_and(|reports| !reports.is_empty()) {
                session.lock().unwrap_or_else(|e| e.into_inner()).sync_roots_and_reload();
            }
            let (relinked, missing_left, error) = match res {
                Ok(reports) => {
                    let count: usize = reports.iter().map(|r| r.relinked.len()).sum();
                    let missing: usize = reports.iter().map(|r| r.still_missing.len()).sum();
                    (count, missing, None)
                }
                Err(e) => (0, 0, Some(e.to_string())),
            };
            let _ = proxy.send_event(UserEvent::RelinkFinished {
                window: id,
                activity_id,
                folder,
                relinked,
                missing_left,
                error,
            });
        });
    }

    /// Removes a source folder from the library (database only — files on disk are never touched).
    /// Immediately hides the root from the in-memory snapshot and deletes its SQLite rows and
    /// cached thumbnails in bounded background chunks so huge folders never freeze the UI.
    fn remove_root(&mut self, root_key: i64) {
        let Some(root_entry) = self.snapshot.sidebar_data.roots.iter().find(|r| r.key == root_key).cloned() else {
            return;
        };
        {
            let mut rem = self.removing_roots.lock().unwrap_or_else(|e| e.into_inner());
            if !rem.insert(root_key) {
                return;
            }
        }
        self.removing_roots_count.fetch_add(1, Ordering::AcqRel);

        for win in self.windows.values_mut() {
            win.workspace.for_each_tab_mut(|tab| {
                let stale = |s: &SidebarScope| match s {
                    SidebarScope::Root(rk) => *rk == root_key,
                    SidebarScope::Folder { root_key: rk, .. } => *rk == root_key,
                    _ => false,
                };
                if stale(&tab.scope) {
                    tab.scope = SidebarScope::AllMedia;
                }
                tab.multi_scopes.retain(|s| !stale(s));
            });
        }

        // Immediately remove from the live snapshot so the sidebar & grid update on the very next frame.
        self.snapshot.remove_root_in_memory(root_key);
        self.sync_windows_from_current_snapshot();

        let (activity_id, _) = self.begin_activity(
            format!("Removing “{}”", root_entry.name),
            "Removing catalog entries…",
            false,
        );
        let library = Arc::clone(&self.library);
        let thumbs = Arc::clone(&self.thumbs);
        let removing_roots = Arc::clone(&self.removing_roots);
        let removing_roots_count = Arc::clone(&self.removing_roots_count);
        let proxy = self.proxy.clone();
        let root_name = root_entry.name;

        let spawned = std::thread::Builder::new().name("mirume-remove-root".into()).spawn(move || {
            let mut last_report = Instant::now() - Duration::from_secs(1);
            let res = library.remove_root_chunked(root_key, 2_000, |done, total| {
                if total > 0 && last_report.elapsed() >= Duration::from_millis(120) {
                    last_report = Instant::now();
                    let frac = (done as f32 / total as f32).clamp(0.0, 0.9);
                    let _ = proxy.send_event(UserEvent::ActivityUpdate {
                        id: activity_id,
                        title: format!("Removing “{root_name}”"),
                        detail: format!("Removed {done} of {total} catalog entries…"),
                        fraction: Some(frac),
                        finished: false,
                    });
                }
            });
            let (removed_files, error) = match res {
                Ok((_, deleted_keys)) => {
                    let count = deleted_keys.len();
                    if !deleted_keys.is_empty() {
                        let _ = proxy.send_event(UserEvent::ActivityUpdate {
                            id: activity_id,
                            title: format!("Removing “{root_name}”"),
                            detail: format!("Cleaning up {count} cached thumbnails…"),
                            fraction: Some(0.95),
                            finished: false,
                        });
                        let _ = thumbs.remove_chunked(&deleted_keys, 2_000);
                    }
                    (count, None)
                }
                Err(e) => (0, Some(e.to_string())),
            };
            removing_roots.lock().unwrap_or_else(|e| e.into_inner()).remove(&root_key);
            removing_roots_count.fetch_sub(1, Ordering::AcqRel);
            let _ = proxy.send_event(UserEvent::RootRemoved {
                root_key,
                activity_id,
                removed_files,
                error,
            });
        });
        if spawned.is_err() {
            self.removing_roots.lock().unwrap_or_else(|e| e.into_inner()).remove(&root_key);
            self.removing_roots_count.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// `Empty Bin…`: moves binned masters to the macOS Trash (recoverable via Finder / Put Back)
    /// and deletes binned virtual copies (database rows only), off the main thread.
    fn empty_bin(&mut self) {
        let mut master_keys = Vec::new();
        let mut copy_ids = Vec::new();
        for it in self.snapshot.items.iter().filter(|it| it.is_binned) {
            match self.snapshot.resolve_item_target(it.key) {
                (_, Some(cid), _) => copy_ids.push(cid.to_owned()),
                (mk, None, _) => master_keys.push(mk),
            }
        }
        if master_keys.is_empty() && copy_ids.is_empty() {
            return;
        }
        self.spawn_trash_items(None, master_keys, copy_ids, false);
    }

    fn spawn_trash_items(
        &mut self,
        window: Option<WindowId>,
        master_keys: Vec<i64>,
        copy_ids: Vec<String>,
        duplicates_sheet: bool,
    ) {
        let total = master_keys.len() + copy_ids.len();
        let (activity_id, _) = self.begin_activity(
            "Move to Trash",
            format!("Moving {total} item(s) to Trash…"),
            false,
        );
        let trash_targets: Vec<(i64, i64, PathBuf)> = master_keys
            .iter()
            .filter_map(|&k| {
                let it = self.snapshot.item_by_key(k)?;
                Some((it.key, it.root_key, it.path.clone()))
            })
            .collect();
        let library = Arc::clone(&self.library);
        let handles = self.session_handles.clone();
        let session = Arc::clone(&self.session);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-trash".into()).spawn(move || {
            let mut trashed = 0usize;
            let mut error = None;
            if !copy_ids.is_empty() {
                match library.delete_virtual_copies_batch(&copy_ids) {
                    Ok(()) => trashed += copy_ids.len(),
                    Err(e) => error = Some(e.to_string()),
                }
            }
            if !trash_targets.is_empty() {
                match handles.move_files_to_trash(&trash_targets, None) {
                    Ok(rep) => {
                        trashed += rep.moves.len();
                        session
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .record_trash_moves(rep.moves);
                    }
                    Err(e) => error = Some(e.to_string()),
                }
            }
            let _ = proxy.send_event(UserEvent::TrashFinished {
                window,
                activity_id,
                trashed,
                duplicates_sheet,
                error,
            });
        });
    }

    fn run_pick_skin_tone(&mut self, id: WindowId, pt: mirume_develop::NormalizedPoint) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-skin".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let mut next = base;
                pick_skin_tone_at(&linear, w, h, pt, &mut next);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn run_export_lut_with_domain(
        &mut self,
        id: WindowId,
        cube_size: u32,
        lumix_photo_style: bool,
        log_domain: mirume_develop::LutDomain,
        title: String,
        destination: PathBuf,
    ) {
        let Some(recipe) = self.windows.get(&id).and_then(|w| w.active_edit.as_ref().map(|e| e.recipe.clone())) else {
            return;
        };
        if let Some(win) = self.windows.get_mut(&id) {
            win.ui.export_lut_sheet.status = Some("Exporting .cube LUT…".to_owned());
            win.dirty = true;
        }
        let opts = ExportLutOptions {
            size: cube_size.clamp(2, 65) as usize,
            lumix_realtime_lut: lumix_photo_style,
            title: Some(title),
            domain: log_domain,
            ..ExportLutOptions::default()
        };
        let roots = self.snapshot.roots.clone();
        let library = Arc::clone(&self.library);
        let lut_resolver = Arc::clone(&self.lut_resolver);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-lut-export".into()).spawn(move || {
            let gate = WriteGate::new();
            for root in &roots {
                let _ = gate.protect(root);
            }
            let parent = destination.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            let status = match crate::workspace::allow_and_register_export_dir(
                &gate,
                Some(&library),
                &roots,
                &parent,
            ) {
                Err(e) => format!("LUT export error: {e}"),
                Ok(()) => match write_export_lut(&destination, &recipe, &opts, Some(&*lut_resolver as &dyn LutResolver), &gate) {
                    Ok((bytes, warnings)) if warnings.is_empty() => {
                        format!("Exported {} ({:.1} KB)", destination.display(), bytes as f64 / 1024.0)
                    }
                    Ok((bytes, warnings)) => format!("Exported ({:.1} KB) · {}", bytes as f64 / 1024.0, warnings.join("; ")),
                    Err(e) => format!("LUT export error: {e}"),
                },
            };
            let _ = proxy.send_event(UserEvent::LutExportFinished { window: id, status });
        });
    }

    fn load_look_reference_from_file(&mut self, id: WindowId, file: &Path) {
        let ref_name = file.file_stem().map_or_else(|| "Reference".to_owned(), |s| s.to_string_lossy().into_owned());
        let file = file.to_path_buf();
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-look-ref".into()).spawn(move || {
            if let Ok((w, h, rgba)) = decode_image_file_srgb(&*fs, &file, 512) {
                let hash = format!("ref:{}:{w}x{h}", file.display());
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let profile = handles.extract_reference_look(&hash, 1, &view);
                let _ = proxy.send_event(UserEvent::LookReferenceReady {
                    window: id,
                    name: ref_name,
                    profile,
                });
            }
        });
    }

    fn paste_look_reference(&mut self, id: WindowId) {
        #[cfg(target_os = "macos")]
        if let Some((path, bytes)) = mac::read_image_or_path_from_pasteboard() {
            if let Some(p) = path {
                self.load_look_reference_from_file(id, &p);
            } else if let Some(b) = bytes {
                let handles = self.session_handles.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-look-ref".into()).spawn(move || {
                    if let Ok((w, h, rgba)) = decode_image_bytes_srgb(&b, 512) {
                        let digest = rgba.iter().step_by(97).fold(0u64, |acc, v| acc.wrapping_mul(31).wrapping_add(u64::from(*v)));
                        let hash = format!("ref:pasteboard:{w}x{h}:{digest:016x}");
                        let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                        let profile = handles.extract_reference_look(&hash, 1, &view);
                        let _ = proxy.send_event(UserEvent::LookReferenceReady {
                            window: id,
                            name: "Pasted Image".to_owned(),
                            profile,
                        });
                    }
                });
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (id, decode_image_bytes_srgb);
    }

    fn use_selected_as_look_reference(&mut self, id: WindowId) {
        let Some(item) = self.windows.get(&id).and_then(|w| w.selected.and_then(|i| w.items.get(i)).cloned()) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-look-ref".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let name = item.path.file_stem().map_or_else(|| "Selected".to_owned(), |s| s.to_string_lossy().into_owned());
                let hash = format!("item:{master_key}:{}", item.size);
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let profile = handles.extract_reference_look(&hash, 1, &view);
                let _ = proxy.send_event(UserEvent::LookReferenceReady {
                    window: id,
                    name,
                    profile,
                });
            }
        });
    }

    /// Duplicates sheet `Remove from Library`: deletes catalog rows only (files stay on disk),
    /// chunked off the main thread so removing thousands of duplicate entries stays responsive.
    fn remove_files_from_library(&mut self, id: WindowId, keys: &[i64]) {
        if keys.is_empty() {
            return;
        }
        let keys_vec = keys.to_vec();
        let (activity_id, _) = self.begin_activity(
            "Remove from Library",
            format!("Removing {} catalog entries…", keys_vec.len()),
            false,
        );
        if let Some(win) = self.windows.get_mut(&id) {
            win.ui.duplicates_sheet.status = Some(format!("Removing {} entries…", keys_vec.len()));
            win.dirty = true;
        }
        let library = Arc::clone(&self.library);
        let thumbs = Arc::clone(&self.thumbs);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-remove-files".into()).spawn(move || {
            let error = match library.delete_files_chunked(&keys_vec, 2_000) {
                Ok(_) => {
                    let _ = thumbs.remove_chunked(&keys_vec, 2_000);
                    None
                }
                Err(e) => Some(e.to_string()),
            };
            let _ = proxy.send_event(UserEvent::CatalogFilesRemoved {
                window: id,
                activity_id,
                keys: keys_vec,
                error,
            });
        });
    }

    /// Resolves a sidebar review scope key (`root:<rk>`, `folder:<rk>:<rel>`, `teamroot:<id>[:<rel>]`)
    /// to a shared Team root + folder; album scopes stay local-only claims.
    fn team_review(&mut self, key: &str, start: bool) {
        let author = self.snapshot.team_status.author.clone();
        let resolved: Option<(TeamRootId, String)> = (|| {
            let mut parts = key.splitn(3, ':');
            let kind = parts.next()?;
            let a = parts.next()?;
            let rel = parts.next().unwrap_or("").trim_matches('/').to_owned();
            match kind {
                "teamroot" => Some((TeamRootId::new(a), rel)),
                "root" | "folder" => {
                    let rk: i64 = a.parse().ok()?;
                    let root_path = self.snapshot.sidebar_data.roots.iter().find(|r| r.key == rk)?.path.clone();
                    let root_c = root_path.canonicalize().unwrap_or(root_path);
                    let tr = self.team_shared_roots.iter().find(|tr| {
                        tr.local_path.as_ref().is_some_and(|p| p.canonicalize().unwrap_or_else(|_| p.clone()) == root_c)
                    })?;
                    Some((TeamRootId::new(tr.id.clone()), rel))
                }
                _ => None,
            }
        })();
        match resolved {
            Some((root, rel)) => {
                let team_sync = Arc::clone(&self.team_sync);
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-team-review".into()).spawn(move || {
                    let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                    let res = if start {
                        ts.start_review(&root, &rel, false).map(|_| ())
                    } else {
                        ts.end_review(&root, &rel)
                    };
                    if let Err(e) = res {
                        eprintln!("mirume: team review: {e}");
                    }
                    let _ = proxy.send_event(UserEvent::TeamActionFinished);
                });
            }
            None => {
                if start {
                    self.local_scope_claims.insert(key.to_owned(), author);
                } else {
                    self.local_scope_claims.remove(key);
                }
                self.refresh_session_views();
                self.mark_all_dirty();
            }
        }
    }

    fn copy_text_for_window(&mut self, id: WindowId, text: &str) {
        #[cfg(target_os = "macos")]
        mac::copy_text_to_pasteboard(text);
        if let Some(win) = self.windows.get_mut(&id) {
            win.ctx.copy_text(text.to_owned());
        }
    }

    fn copy_selected_media_to_clipboard(&mut self, id: WindowId) {
        let paths: Vec<PathBuf> = self
            .windows
            .get(&id)
            .map(|w| w.selected_items_cloned().into_iter().map(|it| it.path).collect())
            .unwrap_or_default();
        if paths.is_empty() {
            return;
        }
        #[cfg(target_os = "macos")]
        mac::copy_media_files_to_pasteboard(&paths);
        #[cfg(not(target_os = "macos"))]
        {
            let joined = paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n");
            self.copy_text_for_window(id, &joined);
        }
    }

    fn copy_selected_filenames_to_clipboard(&mut self, id: WindowId) {
        let names: Vec<String> = self
            .windows
            .get(&id)
            .map(|w| {
                w.selected_items_cloned()
                    .into_iter()
                    .filter_map(|it| it.path.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect()
            })
            .unwrap_or_default();
        if !names.is_empty() {
            self.copy_text_for_window(id, &names.join("\n"));
        }
    }

    fn copy_selected_paths_to_clipboard(&mut self, id: WindowId) {
        let paths: Vec<String> = self
            .windows
            .get(&id)
            .map(|w| {
                w.selected_items_cloned()
                    .into_iter()
                    .map(|it| it.path.to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        if !paths.is_empty() {
            let count = paths.len();
            self.copy_text_for_window(id, &paths.join("\n"));
            let msg = if count > 1 {
                self.tr.count("toast-copied-paths", count)
            } else {
                self.tr.t("toast-copied-path")
            };
            if let Some(win) = self.windows.get_mut(&id) {
                win.ui.push_toast(msg);
                win.dirty = true;
            }
        }
    }

    fn run_auto_light(&mut self, id: WindowId) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-light".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let next = solve_auto_light_for_pixels(&linear, w, h, &base);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }

    fn run_auto_wb(&mut self, id: WindowId) {
        let Some((item, base, as_shot_wb)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            let as_shot = (item.kind == MediaKind::Raw).then(|| w.layer.as_shot_wb_slot().get()).flatten();
            Some((item, base, as_shot))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-wb".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let wb = estimate_auto_wb_relative(&linear, w, h, base.white_balance, as_shot_wb);
                let mut next = base;
                next.white_balance = Some(wb);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }

    fn run_auto_straighten(&mut self, id: WindowId) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-straighten".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let angle_opt = estimate_auto_straighten_for_pixels(&linear, w, h);
                if let Some(angle) = angle_opt {
                    let mut next = base;
                    let mut geo = next.geometry.unwrap_or_default();
                    geo.angle = angle;
                    next.geometry = Some(geo);
                    let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                        window: id,
                        item_key,
                        recipe: Some(Box::new(next)),
                        external_masks: None,
                        face_count: None,
                        clear_foreign_xmp: false,
                    });
                }
            }
        });
    }

    fn run_pick_wb(&mut self, id: WindowId, pt: mirume_develop::NormalizedPoint) {
        let Some((item, base, as_shot_wb)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            let as_shot = (item.kind == MediaKind::Raw).then(|| w.layer.as_shot_wb_slot().get()).flatten();
            Some((item, base, as_shot))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-pick-wb".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let wb = pick_white_balance_at_relative(&linear, w, h, pt, base.white_balance, as_shot_wb);
                let mut next = base;
                next.white_balance = Some(wb);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }

    fn run_sample_color_range(
        &mut self,
        id: WindowId,
        layer_idx: usize,
        component_idx: usize,
        pt: mirume_develop::NormalizedPoint,
    ) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-color".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let range = sample_color_range_at(&linear, w, h, pt);
                let mut next = base;
                set_color_range_on_recipe(&mut next, layer_idx, component_idx, range);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }

    fn run_sample_luminance_range(
        &mut self,
        id: WindowId,
        layer_idx: usize,
        component_idx: usize,
        pt: mirume_develop::NormalizedPoint,
    ) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let fs = Arc::clone(&self.fs);
        let proxy = self.proxy.clone();
        let item_key = item.key;
        let _ = std::thread::Builder::new().name("mirume-dev-luma".into()).spawn(move || {
            if let Ok((w, h, linear, _)) = decode_item_pixels(&*fs, &item, 512) {
                let range = sample_luminance_range_at(&linear, w, h, pt);
                let mut next = base;
                set_luminance_range_on_recipe(&mut next, layer_idx, component_idx, range);
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: None,
                    face_count: None,
                    clear_foreign_xmp: false,
                });
            }
        });
    }

    fn run_request_ai_mask(
        &mut self,
        id: WindowId,
        layer_idx: usize,
        component_idx: usize,
        kind: AiMaskRequestKind,
    ) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let item_key = item.key;
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-ai-mask".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let hash = format!("item:{master_key}:{}", item.size);
                let orient = item.orientation.unwrap_or(1) as u8;
                let req = match &kind {
                    AiMaskRequestKind::Subject => SessionAiMaskKind::Subject,
                    AiMaskRequestKind::People => SessionAiMaskKind::People,
                    AiMaskRequestKind::Select { positive, negative } => SessionAiMaskKind::Select {
                        positive: positive.iter().map(|p| [p.x as f32, p.y as f32]).collect(),
                        negative: negative.iter().map(|p| [p.x as f32, p.y as f32]).collect(),
                        bbox: None,
                    },
                    AiMaskRequestKind::Face(part) => SessionAiMaskKind::Face(*part),
                };
                let (mask_opt, face_count) = {
                    let mask = handles.compute_ai_mask(&hash, orient, &view, &req).ok();
                    let faces = handles.detect_faces_for_image(&hash, orient, &view).ok().map_or(0, |f| f.len());
                    (mask, faces)
                };
                let mut next = base;
                set_ai_mask_component_on_recipe(&mut next, layer_idx, component_idx, &kind);
                let mut ext = ExternalMaskProvider::default();
                if let Some(mask) = mask_opt {
                    match &kind {
                        AiMaskRequestKind::Subject => ext.subject = Some(mask),
                        AiMaskRequestKind::People => ext.people = Some(mask),
                        AiMaskRequestKind::Select { positive, negative } => {
                            ext.selections.push((
                                AiSelection { include: positive.clone(), exclude: negative.clone() },
                                mask,
                            ));
                        }
                        AiMaskRequestKind::Face(part) => {
                            ext.faces.insert(FaceRegion { part: *part, face: None }, mask);
                        }
                    }
                }
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: Some(ext),
                    face_count: Some(face_count),
                    clear_foreign_xmp: false,
                });
            }
        });
    }

    fn run_request_ai_face_mask(&mut self, id: WindowId, layer_idx: usize, part: FacePart, face_idx: Option<usize>) {
        let Some((item, base)) = self.windows.get_mut(&id).and_then(|w| {
            w.ui.selected_face_idx = face_idx;
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let item_key = item.key;
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-ai-face".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let hash = format!("item:{master_key}:{}", item.size);
                let orient = item.orientation.unwrap_or(1) as u8;
                let region = FaceRegion { part, face: face_idx.map(|i| i as i32) };
                let (mask_opt, face_count) = {
                    let detected = handles.detect_faces_for_image(&hash, orient, &view).ok().unwrap_or_default();
                    let face_count = detected.len();
                    let mask = if !detected.is_empty() {
                        let converted = mirume_session::convert_detected_faces(&detected);
                        Some(mirume_develop::portrait::rasterize_face_external_mask(&converted, region, w, h))
                    } else if face_idx.is_none() {
                        handles.compute_ai_mask(&hash, orient, &view, &SessionAiMaskKind::Face(part)).ok()
                    } else {
                        None
                    };
                    (mask, face_count)
                };
                let mut next = base;
                let part_label = match part {
                    FacePart::Skin => "Skin",
                    FacePart::Eyes => "Eyes",
                    FacePart::Irises => "Irises",
                    FacePart::Teeth => "Teeth",
                    FacePart::Lips => "Lips",
                };
                let layer_name = match face_idx {
                    Some(fi) => format!("Portrait · Face {} {part_label}", fi + 1),
                    None => format!("Portrait · {part_label}"),
                };
                let shape = MaskShape::Face(region);
                let layers = next.mask_layers.get_or_insert_with(Vec::new);
                if layer_idx < layers.len() {
                    if let Some(first) = layers[layer_idx].mask.components.first_mut() {
                        first.shape = shape;
                    } else {
                        layers[layer_idx].mask.components.push(MaskComponent::new(shape));
                    }
                } else {
                    layers.push(MaskLayer::new(
                        layer_name,
                        SwiftMask { components: vec![MaskComponent::new(shape)], feather: 0.0 },
                        EditRecipe::default(),
                    ));
                }
                let mut ext = ExternalMaskProvider::default();
                if let Some(mask) = mask_opt {
                    ext.faces.insert(region, mask);
                }
                let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                    window: id,
                    item_key,
                    recipe: Some(Box::new(next)),
                    external_masks: Some(ext),
                    face_count: Some(face_count),
                    clear_foreign_xmp: false,
                });
            }
        });
    }

    fn ensure_portrait_face_masks_for_window(&mut self, id: WindowId) {
        let Some(item) = self.windows.get_mut(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            if !w.external_masks.faces.is_empty() || w.portrait_probe_key == Some(item.key) {
                return None;
            }
            w.portrait_probe_key = Some(item.key);
            Some(item)
        }) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let item_key = item.key;
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-portrait-faces".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let hash = format!("item:{master_key}:{}", item.size);
                let orient = item.orientation.unwrap_or(1) as u8;
                let parts = [FacePart::Skin, FacePart::Eyes, FacePart::Irises, FacePart::Teeth, FacePart::Lips];
                let (face_count, out) = {
                    let detected = handles.detect_faces_for_image(&hash, orient, &view).ok().unwrap_or_default();
                    let face_count = detected.len();
                    let mut out = Vec::new();
                    if face_count > 0 {
                        let converted = mirume_session::convert_detected_faces(&detected);
                        for part in parts {
                            if let Ok(m) = handles.compute_ai_mask(&hash, orient, &view, &SessionAiMaskKind::Face(part)) {
                                out.push((FaceRegion { part, face: None }, m));
                            }
                            for fi in 0..face_count {
                                let region = FaceRegion { part, face: Some(fi as i32) };
                                let m = mirume_develop::portrait::rasterize_face_external_mask(&converted, region, w, h);
                                out.push((region, m));
                            }
                        }
                    }
                    (face_count, out)
                };
                let _ = proxy.send_event(UserEvent::PortraitFacesReady {
                    window: id,
                    item_key,
                    face_count,
                    faces: out,
                });
            }
        });
    }

    fn find_hovered_other_window(&self, source_id: WindowId) -> Option<(WindowId, egui::Pos2)> {
        #[cfg(target_os = "macos")]
        {
            for &other_id in self.order.iter().rev() {
                if other_id == source_id {
                    continue;
                }
                let Some(other) = self.windows.get(&other_id) else {
                    continue;
                };
                if let Some(pt) = mac::window_mouse_position_pts(&other.window) {
                    let scale = other.window.scale_factor().max(1.0) as f32;
                    let sz = other.window.inner_size();
                    let w_pts = sz.width as f32 / scale;
                    let h_pts = sz.height as f32 / scale;
                    if pt[0] >= 0.0 && pt[1] >= 0.0 && pt[0] <= w_pts && pt[1] <= h_pts {
                        return Some((other_id, egui::Pos2::new(pt[0], pt[1])));
                    }
                }
            }
            None
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = source_id;
            None
        }
    }

    fn update_cross_window_drag_hover(&mut self, source_id: WindowId, kind: ExternalWorkspaceDragKind) {
        let hovered = self.find_hovered_other_window(source_id);
        for (&wid, win) in &mut self.windows {
            if let Some((dest_id, pointer_pos)) = hovered
                && wid == dest_id
            {
                let next = Some(ExternalWorkspaceDragUi {
                    kind: kind.clone(),
                    pointer_pos,
                });
                if win.ui.extra.external_workspace_drag != next {
                    win.ui.extra.external_workspace_drag = next;
                    win.dirty = true;
                }
            } else if win.ui.extra.external_workspace_drag.take().is_some() {
                win.dirty = true;
            }
        }
    }

    fn clear_cross_window_drag(&mut self) {
        for win in self.windows.values_mut() {
            if win.ui.extra.external_workspace_drag.take().is_some() {
                win.dirty = true;
            }
        }
    }

    fn screen_drop_position(&self, source_id: WindowId, local_pos: [f32; 2]) -> Option<(i32, i32)> {
        #[cfg(target_os = "macos")]
        {
            self.windows
                .get(&source_id)
                .and_then(|win| mac::screen_position_for_window_point(&win.window, local_pos))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (source_id, local_pos);
            None
        }
    }

    fn schedule_edited_thumb_for_window(&mut self, id: WindowId) {
        let Some(job) = self.windows.get(&id).and_then(|w| {
            let e = w.active_edit.as_ref()?;
            let is_raw = w.selected.and_then(|i| w.items.get(i)).is_some_and(|it| it.kind == MediaKind::Raw);
            let ext = (!w.external_masks.faces.is_empty()
                || w.external_masks.subject.is_some()
                || w.external_masks.people.is_some()
                || !w.external_masks.selections.is_empty())
            .then(|| Arc::new(w.external_masks.clone()));
            let compute_hist = !w.uses_gpu_viewer_for_selected()
                && w.ui.inspector
                && w.ui.inspector_face == InspectorFace::Edit
                && !w.is_edit_mode_disabled();
            Some((
                e.item_key,
                e.file_key,
                e.recipe.clone(),
                ext,
                is_raw,
                w.layer.as_shot_wb_slot().get(),
                compute_hist,
            ))
        }) else {
            return;
        };
        let (item_key, master_key, recipe, ext, is_raw, as_shot_wb, compute_hist) = job;
        self.schedule_edited_thumb_with_context(item_key, master_key, recipe, ext, is_raw, as_shot_wb, compute_hist);
    }

    fn schedule_edited_thumb_for_item(&mut self, item_key: i64, recipe: EditRecipe) {
        let master_key = self.snapshot.master_file_key(item_key);
        let is_raw = self
            .snapshot
            .item_by_key(item_key)
            .or_else(|| self.snapshot.item_by_key(master_key))
            .is_some_and(|it| it.kind == MediaKind::Raw);
        self.schedule_edited_thumb_with_context(item_key, master_key, recipe, None, is_raw, None, false);
    }

    fn apply_recipe_to_window_selection<F>(&mut self, id: WindowId, mut build: F)
    where
        F: FnMut(i64, &EditRecipe) -> EditRecipe,
    {
        let Some((selected_keys, active_pair)) = self.windows.get(&id).map(|w| {
            let active = w.active_edit.as_ref().map(|e| (e.item_key, e.recipe.clone()));
            (w.selected_file_keys(), active)
        }) else {
            return;
        };

        if selected_keys.len() <= 1 {
            let Some(target_key) = selected_keys.first().copied().or_else(|| active_pair.as_ref().map(|(k, _)| *k)) else {
                return;
            };
            let current = match &active_pair {
                Some((ak, r)) if *ak == target_key => r.clone(),
                _ => self.item_recipe(target_key),
            };
            let next = build(target_key, &current).normalized();
            let lib = Arc::clone(&self.library);
            let committed_via_active = self
                .windows
                .get_mut(&id)
                .is_some_and(|win| win.active_edit.as_ref().is_some_and(|e| e.item_key == target_key) && win.commit_recipe(&lib, next.clone()).is_some());
            if !committed_via_active {
                let (master_key, copy_id, _) = self.snapshot.resolve_item_target(target_key);
                let copy_id_owned = copy_id.map(str::to_owned);
                Win::persist_edit(&self.db_writer, &self.library, master_key, copy_id_owned.as_deref(), &next);
                if self.settings.write_xmp_edits
                    && copy_id_owned.is_none()
                    && let Some(item) = self.snapshot.item_by_key(master_key)
                {
                    self.xmp_writer.write_develop(item.path.clone(), next.clone());
                }
                let has_edit = !next.is_identity();
                self.schedule_edited_thumb_for_item(target_key, next);
                self.snapshot.patch_has_edit_in_memory(&[(target_key, has_edit)]);
                self.sync_windows_from_current_snapshot();
                self.refresh_snapshot(None);
            }
            return;
        }

        const MAX_BULK_EDITED_THUMBS: usize = 256;
        type OwnedEditPayload = Option<(Vec<u8>, String)>;
        let mut xmp_writes: Vec<(PathBuf, EditRecipe)> = Vec::new();
        let mut active_updated: Option<(i64, EditRecipe)> = None;
        let mut master_payloads: Vec<(i64, OwnedEditPayload)> = Vec::new();
        let mut copy_payloads: Vec<(String, OwnedEditPayload)> = Vec::new();
        let mut edit_patches: Vec<(i64, bool)> = Vec::with_capacity(selected_keys.len());
        let mut thumb_jobs: Vec<(i64, EditRecipe)> = Vec::new();

        for item_key in selected_keys {
            let current = match &active_pair {
                Some((ak, r)) if *ak == item_key => r.clone(),
                _ => self.item_recipe(item_key),
            };
            let merged = build(item_key, &current).normalized();
            let (master_key, copy_id, _) = self.snapshot.resolve_item_target(item_key);
            let copy_id_owned = copy_id.map(str::to_owned);
            let payload = if merged.is_identity() {
                None
            } else {
                merged.canonical_json_bytes().ok().map(|b| (b, merged.content_hash()))
            };
            if let Some(cid) = &copy_id_owned {
                copy_payloads.push((cid.clone(), payload));
            } else {
                master_payloads.push((master_key, payload));
            }
            edit_patches.push((item_key, !merged.is_identity()));
            if self.settings.write_xmp_edits
                && copy_id_owned.is_none()
                && let Some(item) = self.snapshot.item_by_key(master_key)
            {
                xmp_writes.push((item.path.clone(), merged.clone()));
            }
            if thumb_jobs.len() < MAX_BULK_EDITED_THUMBS {
                thumb_jobs.push((item_key, merged.clone()));
            }
            if active_pair.as_ref().is_some_and(|(ak, _)| *ak == item_key) {
                active_updated = Some((item_key, merged));
            }
        }

        mark_own_write();
        self.db_writer.submit(&self.library, move |lib| {
            let master_refs: Vec<mirume_db::MasterEditBatchEntry<'_>> = master_payloads
                .iter()
                .map(|(k, p)| (*k, p.as_ref().map(|(b, h)| (b.as_slice(), h.as_str()))))
                .collect();
            let copy_refs: Vec<mirume_db::CopyEditBatchEntry<'_>> = copy_payloads
                .iter()
                .map(|(c, p)| (c.as_str(), p.as_ref().map(|(b, h)| (b.as_slice(), h.as_str()))))
                .collect();
            mark_own_write();
            let _ = lib.set_file_edits_batch(&master_refs, &copy_refs);
            mark_own_write();
        });

        for (item_key, recipe) in thumb_jobs {
            self.schedule_edited_thumb_for_item(item_key, recipe);
        }

        for (path, recipe) in xmp_writes {
            self.xmp_writer.write_develop(path, recipe);
        }

        if let Some((active_key, merged)) = active_updated
            && let Some(win) = self.windows.get_mut(&id)
            && let Some(edit) = &mut win.active_edit
            && edit.item_key == active_key
        {
            edit.history.push(merged.clone());
            edit.recipe = merged.clone();
            win.edited_thumb_dirty = true;
            win.last_preview_dragging = false;
            win.pending_grid_hist_sig = None;
            win.viewer.set_recipe(merged, false);
            win.dirty = true;
        }

        self.snapshot.patch_has_edit_in_memory(&edit_patches);
        self.sync_windows_from_current_snapshot();
        self.refresh_snapshot(None);
    }

    fn save_note_for_item(&mut self, item_key: i64, copy_override: Option<&str>, text: &str) {
        let (master_key, resolved_cid, _) = self.snapshot.resolve_item_target(item_key);
        let cid_opt = resolved_cid.map(str::to_owned).or_else(|| copy_override.map(str::to_owned));
        let clean = (!text.trim().is_empty()).then(|| text.to_owned());
        let has_note = clean.is_some();
        for win in self.windows.values_mut() {
            if let Some(meta) = win.selected_meta.as_mut()
                && meta.item_key == item_key
            {
                meta.note = clean.clone();
            }
        }
        self.db_writer.submit(&self.library, move |lib| {
            if let Some(cid) = cid_opt.as_deref() {
                let _ = lib.set_virtual_copy_note(cid, clean.as_deref());
            } else {
                let _ = lib.set_note(master_key, clean.as_deref());
            }
        });
        self.snapshot.patch_has_note_in_memory(item_key, has_note);
        self.sync_windows_from_current_snapshot();
        self.refresh_snapshot(None);
    }

    fn set_tag_on_selected(&mut self, id: WindowId, raw_tag: &str, add: bool) {
        let tag = raw_tag.trim();
        if tag.is_empty() {
            return;
        }
        let Some(selected_keys) = self.windows.get(&id).map(|w| w.selected_file_keys()) else {
            return;
        };
        if selected_keys.is_empty() {
            return;
        }
        let mut seen_masters = HashSet::with_capacity(selected_keys.len());
        let mut master_keys: Vec<i64> = Vec::with_capacity(selected_keys.len());
        let mut master_paths: Vec<(i64, PathBuf)> = Vec::new();
        for item_key in selected_keys {
            let master_key = self.snapshot.master_file_key(item_key);
            if seen_masters.insert(master_key) {
                master_keys.push(master_key);
                if self.settings.write_xmp_tags
                    && let Some(it) = self.snapshot.item_by_key(master_key)
                {
                    master_paths.push((master_key, it.path.clone()));
                }
            }
        }
        self.snapshot.patch_tag_in_memory(&master_keys, tag, add);
        let tag_owned = tag.to_owned();
        let xmp_writer = (self.settings.write_xmp_tags && !master_paths.is_empty()).then(|| self.xmp_writer.clone());
        self.db_writer.submit(&self.library, move |lib| {
            let _ = lib.set_user_tag_batch(&master_keys, &tag_owned, add);
            if let Some(xmp) = xmp_writer {
                for (master_key, path) in master_paths {
                    xmp.sync_triage(master_key, path);
                }
            }
        });
        self.sync_windows_from_current_snapshot();
        self.refresh_snapshot(None);
    }

    fn build_team_presence_item(&self, item_key: i64) -> Option<TeamPresenceItem> {
        let (master_key, copy_id, _) = self.snapshot.resolve_item_target(item_key);
        let item = self
            .snapshot
            .item_by_key(item_key)
            .or_else(|| self.snapshot.item_by_key(master_key))?;
        for tr in &self.team_shared_roots {
            if let Some(local_root) = &tr.local_path
                && let Ok(rel) = item.path.strip_prefix(local_root)
            {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if let Some(canonical) = TeamPath::canonical_posix_relative(&rel_str) {
                    return Some(TeamPresenceItem {
                        root: TeamRootId::new(tr.id.clone()),
                        path: canonical,
                        copy: copy_id.map(str::to_owned),
                    });
                }
            }
        }
        None
    }

    /// Renders one edited grid thumbnail (plus optional CPU histogram) on the
    /// bounded `EditedThumbPool`, so bulk operations never spawn unbounded OS
    /// threads while still keeping per-item renders isolated from the latest-wins
    /// interactive slider worker.
    #[allow(clippy::too_many_arguments)]
    fn schedule_edited_thumb_with_context(
        &mut self,
        item_key: i64,
        master_key: i64,
        recipe: EditRecipe,
        external_masks: Option<Arc<ExternalMaskProvider>>,
        is_raw: bool,
        as_shot_wb: Option<(f64, f64)>,
        compute_histogram: bool,
    ) {
        self.latest_requested_edited_hash.insert(item_key, recipe.content_hash());
        let job = LiveThumbJob {
            item_key,
            master_key,
            recipe,
            lut_resolver: Arc::clone(&self.lut_resolver),
            external_masks,
            is_raw,
            as_shot_wb,
            compute_histogram,
        };
        self.edited_thumb_pool.submit(job);
    }

    fn run_apply_look_match_take(&mut self, id: WindowId, take: mirume_develop::look_match::LookMatchTake) {
        let Some((item, base, ref_name, profile)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            let (name, prof) = w.active_look_profile.as_ref()?.clone();
            Some((item, base, name, prof))
        }) else {
            return;
        };
        let master_key = self.snapshot.master_file_key(item.key);
        let item_key = item.key;
        let fs = Arc::clone(&self.fs);
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-look-match".into()).spawn(move || {
            if let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, 512) {
                let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                let hash = format!("item:{master_key}:{}", item.size);
                let orient = item.orientation.unwrap_or(1) as u8;
                let predicted = handles
                    .predict_look_match_takes(&profile, &ref_name, &hash, orient, &view, &base)
                    .ok()
                    .and_then(|mut map| map.remove(&take));
                if let Some(recipe) = predicted {
                    let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                        window: id,
                        item_key,
                        recipe: Some(Box::new(recipe)),
                        external_masks: None,
                        face_count: None,
                        clear_foreign_xmp: false,
                    });
                }
            }
        });
    }

    fn handle_opened_paths(&mut self, window: Option<WindowId>, paths: Vec<PathBuf>) {
        let mut folders_to_add = Vec::new();
        let mut single_files = Vec::new();
        for path in paths {
            match classify_opened_path(&path) {
                OpenedFileKind::Project => {
                    self.open_project_path(path);
                }
                OpenedFileKind::Style => {
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-import-style".into()).spawn(move || {
                        if let Err(e) = handles.import_style_file(&path) {
                            eprintln!("mirume: import style {}: {e}", path.display());
                        }
                        let _ = proxy.send_event(UserEvent::StyleImported);
                    });
                }
                OpenedFileKind::CubeLut => {
                    let target = window.or(self.focused).or_else(|| self.order.first().copied());
                    if let Some(wid) = target
                        && let Ok((name, digest)) = self.import_user_lut(&path)
                    {
                        let lib = Arc::clone(&self.library);
                        if let Some(win) = self.windows.get_mut(&wid)
                            && let Some(edit) = &win.active_edit
                        {
                            let mut recipe = edit.recipe.clone();
                            apply_lut_to_recipe(&mut recipe, 0, name, digest);
                            win.commit_recipe(&lib, recipe);
                        }
                    }
                }
                OpenedFileKind::FolderOrMedia => {
                    if path.is_dir() {
                        folders_to_add.push(path);
                    } else {
                        single_files.push(path);
                    }
                }
            }
        }
        if !single_files.is_empty() {
            self.route_single_media_files(window, single_files);
        }
        if !folders_to_add.is_empty() {
            folders_to_add.sort();
            folders_to_add.dedup();
            let mut jobs: Vec<_> = folders_to_add
                .into_iter()
                .map(|p| (catalog::LIBRARY_ADD_FOLDER, vec![p.to_string_lossy().into_owned()]))
                .collect();
            jobs.push((catalog::LIBRARY_SCAN, vec![]));
            self.spawn_session_job(jobs);
        }
    }

    /// Finder drops: left half opens the Copy & Import sheet; right half adds in place.
    fn handle_dropped_paths(&mut self, drops: Vec<(Option<WindowId>, PathBuf, bool)>) {
        let mut add_in_place: Vec<(Option<WindowId>, PathBuf)> = Vec::new();
        for (wid, path, copy_and_import) in drops {
            let is_media_or_folder = classify_opened_path(&path) == OpenedFileKind::FolderOrMedia;
            if copy_and_import && is_media_or_folder {
                let source = if path.is_dir() { Some(path) } else { path.parent().map(PathBuf::from) };
                let target = wid.or(self.focused).or_else(|| self.order.first().copied());
                if let Some(t) = target {
                    self.open_import_sheet_for(t, source);
                }
            } else {
                add_in_place.push((wid, path));
            }
        }
        if let Some(wid) = add_in_place.first().and_then(|(w, _)| *w).or(self.focused) {
            let paths = add_in_place.into_iter().map(|(_, p)| p).collect::<Vec<_>>();
            if !paths.is_empty() {
                self.handle_opened_paths(Some(wid), paths);
            }
        } else if !add_in_place.is_empty() {
            let paths = add_in_place.into_iter().map(|(_, p)| p).collect();
            self.handle_opened_paths(None, paths);
        }
    }

    fn open_import_sheet_for(&mut self, id: WindowId, source: Option<PathBuf>) {
        let mut copy_companions = true;
        if let Some(win) = self.windows.get_mut(&id) {
            win.ui.import_sheet.open = true;
            win.ui.import_sheet.status_is_error = false;
            copy_companions = win.ui.import_sheet.copy_companions;
            if let Some(src) = &source {
                win.ui.import_sheet.source = Some(src.clone());
                win.ui.import_sheet.discovered_count = 0;
                win.ui.import_sheet.discovered_groups = 0;
                win.ui.import_sheet.already_imported_count = 0;
                win.ui.import_sheet.total_files = 0;
                win.ui.import_sheet.status = Some("Scanning source folder…".to_owned());
            } else {
                win.ui.import_sheet.status = None;
            }
            win.dirty = true;
        }
        if let Some(src) = source {
            self.spawn_import_discovery(id, src, copy_companions);
        }
    }

    fn spawn_import_discovery(&self, id: WindowId, source: PathBuf, copy_companions: bool) {
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-import-discover".into()).spawn(move || {
            let summary = handles
                .summarize_import_source(&source, copy_companions)
                .unwrap_or_default();
            let _ = proxy.send_event(UserEvent::ImportDiscoveryReady {
                window: id,
                source,
                summary,
            });
        });
    }

    fn handle_volume_events(&mut self, events: &[VolumeEvent]) {
        if events.is_empty() {
            return;
        }
        self.gate.invalidate_card_roots_cache();
        for ev in events {
            if let VolumeEvent::Unmounted(unmounted_path) = ev {
                self.card_media_counts.retain(|p, _| !p.starts_with(unmounted_path));

                // Cancel any active import reading from the unmounted volume.
                let affected_imports: Vec<u64> = self
                    .active_import_sources
                    .iter()
                    .filter(|(_, src)| src.starts_with(unmounted_path))
                    .map(|(&act_id, _)| act_id)
                    .collect();
                for act_id in affected_imports {
                    if let Some(token) = self.activity_cancellers.get(&act_id) {
                        token.store(true, Ordering::Release);
                    }
                    self.update_activity(act_id, None, "Volume unmounted — stopping import…".to_owned(), None, false);
                }

                for win in self.windows.values_mut() {
                    let mut scope_changed = false;
                    win.workspace.for_each_tab_mut(|tab| {
                        if let SidebarScope::CameraCard(p) = &tab.scope
                            && p.starts_with(unmounted_path)
                        {
                            tab.scope = SidebarScope::AllMedia;
                            scope_changed = true;
                        }
                        let before = tab.multi_scopes.len();
                        tab.multi_scopes.retain(|s| !matches!(s, SidebarScope::CameraCard(p) if p.starts_with(unmounted_path)));
                        if tab.multi_scopes.len() != before {
                            scope_changed = true;
                        }
                    });
                    if scope_changed {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                    if win.ui.import_sheet.open
                        && !win.ui.import_sheet.running
                        && win.ui.import_sheet.source.as_ref().is_some_and(|s| s.starts_with(unmounted_path))
                    {
                        win.ui.import_sheet.source = None;
                        win.ui.import_sheet.discovered_count = 0;
                        win.ui.import_sheet.discovered_groups = 0;
                        win.ui.import_sheet.already_imported_count = 0;
                        win.ui.import_sheet.total_files = 0;
                        win.ui.import_sheet.status = Some("Selected volume was unmounted.".to_owned());
                        win.ui.import_sheet.status_is_error = true;
                    }
                    win.dirty = true;
                }
            }
        }
        self.refresh_session_views();
        self.refresh_snapshot(None);
        self.mark_all_dirty();
    }

    /// Individual media files never add their parent (e.g. `~/Downloads`) as a library root:
    /// files inside an existing root rescan only that root; files outside every root open
    /// the import sheet with the parent folder prefilled.
    /// Adds dropped files in place (PLAN.md, "Adding single files in place"):
    /// nothing is copied. A file already under a root rescans that root; any
    /// other makes its own folder a partial root reading only the files
    /// dropped from it. The first file is selected once the scan is done.
    fn route_single_media_files(&mut self, _window: Option<WindowId>, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let args: Vec<String> = files.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        if self.busy.swap(true, Ordering::AcqRel) {
            self.queued.push((catalog::LIBRARY_ADD_FILES, args));
            self.queued.push((catalog::LIBRARY_SCAN, vec![]));
            return;
        }
        let _ = self.session_cancel.reset();
        let session_cancel = self.session_cancel.clone();
        let select_path = files.first().cloned();
        let handles = self.session_handles.clone();
        let (session, busy, proxy) = (self.session.clone(), self.busy.clone(), self.proxy.clone());
        let spawned = std::thread::Builder::new().name("mirume-add-files".into()).spawn(move || {
            let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
            let add_res = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.add_files(&files)
            };
            let (root_keys, stats) = match add_res {
                Ok(keys) if !session_cancel.is_cancelled() => {
                    let stats = handles
                        .scan_roots(Some(&keys))
                        .map_err(|e| eprintln!("mirume: add files: {e}"))
                        .ok();
                    if let Some(ref st) = stats {
                        session.lock().unwrap_or_else(|e| e.into_inner()).record_scan_result(st.clone());
                    }
                    (keys, stats)
                }
                Ok(keys) => (keys, None),
                Err(e) => {
                    eprintln!("mirume: add files: {e}");
                    (Vec::new(), None)
                }
            };
            let _ = proxy.send_event(UserEvent::Progress(None));
            busy.store(false, Ordering::Release);
            let _ = proxy.send_event(UserEvent::RootScanFinished { root_keys, stats, select_path });
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
        self.mark_all_dirty();
    }

    /// Returns the primary Immich account ID (preferring the account with the most
    /// synced assets so an upgraded Swift UUID account is never shadowed by an empty
    /// `"default"` row), falling back to `"default"` when none exists yet.
    fn active_immich_account_id(&self) -> String {
        primary_immich_account(&self.library)
            .map(|a| a.id)
            .unwrap_or_else(|| "default".to_owned())
    }

    /// Runs an Immich mirror sync completely off `self.session`'s mutex using
    /// `Arc<Library>` + `Arc<dyn SecretStore>`, guarded against overlapping runs
    /// and panics, with full diagnostic logging at every phase.
    fn spawn_immich_sync(&mut self, window: Option<WindowId>, trigger: &'static str) {
        if self.immich_sync_in_flight.swap(true, Ordering::AcqRel) {
            logging::info("immich", format!("sync skipped ({trigger}): already in flight"));
            return;
        }
        let account_id = self.active_immich_account_id();
        if let Some(wid) = window
            && let Some(win) = self.windows.get_mut(&wid)
        {
            win.ui.immich_settings.syncing = true;
            win.ui.immich_settings.status = Some("Syncing Immich mirror…".to_owned());
            win.dirty = true;
        }
        if let Some(sw) = self.settings_window.as_mut() {
            sw.ui.immich_settings.syncing = true;
            sw.ui.immich_settings.status = Some("Syncing Immich mirror…".to_owned());
            sw.dirty = true;
        }
        let library = Arc::clone(&self.library);
        let secrets = Arc::clone(&self.immich_secrets);
        let proxy = self.proxy.clone();
        let flag = Arc::clone(&self.immich_sync_in_flight);
        let spawned = std::thread::Builder::new().name("mirume-immich-sync".into()).spawn(move || {
            let t0 = Instant::now();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(String, mirume_immich::SyncReport), String> {
                let account = library
                    .immich_accounts()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|a| a.id == account_id)
                    .ok_or_else(|| format!("Immich account '{account_id}' not configured"))?;
                let mappings_count = library.immich_path_mappings(&account.id).map_or(0, |m| m.len());
                logging::info(
                    "immich",
                    format!(
                        "sync start trigger={trigger} account={} url={} mappings={} prev_sync={:?} prev_updated={:?}",
                        account.id, account.server_url, mappings_count, account.last_sync_at, account.last_asset_updated_at
                    ),
                );
                let key = lookup_immich_api_key(&*secrets, &library, &account.id, &account.server_url)
                    .map_err(|e| format!("read Keychain API key: {e}"))?
                    .ok_or_else(|| "Immich API key is not saved".to_owned())?;
                let client = ImmichClient::new(&account.server_url, key).map_err(|e| e.to_string())?;
                let mirror = ImmichMirror::new(&library, &client, &account.id);
                let mut last_logged_assets = 0usize;
                let rep = mirror
                    .sync_with_progress(|phase| match phase {
                        SyncPhase::Libraries => logging::info("immich", "sync phase: libraries"),
                        SyncPhase::Assets { seen } => {
                            if seen == 0 || seen.saturating_sub(last_logged_assets) >= 1000 {
                                last_logged_assets = seen;
                                logging::info("immich", format!("sync phase: assets seen={seen}"));
                            }
                        }
                        SyncPhase::Albums => logging::info("immich", "sync phase: albums"),
                        SyncPhase::Linking => logging::info("immich", "sync phase: linking local files"),
                    })
                    .map_err(|e| e.to_string())?;
                Ok((account.id, rep))
            }));
            flag.store(false, Ordering::Release);
            let (connected, status) = match outcome {
                Ok(Ok((acc_id, rep))) => {
                    logging::info(
                        "immich",
                        format!(
                            "sync done trigger={trigger} account={acc_id} in {:.2}s: assets={} deleted={} albums={} albums_refreshed={} linked={} delta={} legacy={} initial={}",
                            t0.elapsed().as_secs_f64(),
                            rep.assets_seen,
                            rep.assets_deleted,
                            rep.albums,
                            rep.albums_refreshed,
                            rep.files_linked,
                            rep.used_delta_sync,
                            rep.used_legacy_search,
                            rep.was_initial_sync
                        ),
                    );
                    (
                        Some(true),
                        format!(
                            "Synced {} assets, {} albums ({} linked)",
                            rep.assets_seen, rep.albums, rep.files_linked
                        ),
                    )
                }
                Ok(Err(e)) => {
                    logging::error(
                        "immich",
                        format!("sync failed trigger={trigger} in {:.2}s: {e}", t0.elapsed().as_secs_f64()),
                    );
                    (None, format!("Immich sync failed: {e}"))
                }
                Err(_) => {
                    logging::error("immich", format!("sync panicked trigger={trigger} (see PANIC entry above)"));
                    (None, "Immich sync failed: internal panic (see log)".to_owned())
                }
            };
            let _ = proxy.send_event(UserEvent::ImmichStatus { window, connected, status, refresh: true });
        });
        if let Err(e) = spawned {
            self.immich_sync_in_flight.store(false, Ordering::Release);
            logging::error("immich", format!("failed to spawn sync thread: {e}"));
        }
    }

    /// Opens a `.mirume` or legacy `.imagelancer` project document off the main thread,
    /// then resets stale sidebar scopes to `AllMedia` and scans mounted project roots.
    fn open_project_path(&mut self, path: PathBuf) {
        logging::info("project", format!("opening project: {}", path.display()));
        let session = Arc::clone(&self.session);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-open-project".into()).spawn(move || {
            let res = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.open_project(&path).map(|_| ()).map_err(|e| e.to_string())
            };
            let _ = proxy.send_event(UserEvent::ProjectOpened { path, result: res });
        });
    }

    /// Scans a opened project's mounted library roots off the main thread so its
    /// media populates the grid and thumbnail store without blocking UI frames.
    fn spawn_project_roots_scan(&mut self, root_keys: Vec<i64>) {
        if root_keys.is_empty() {
            return;
        }
        if self.busy.swap(true, Ordering::AcqRel) {
            self.queued.push((catalog::LIBRARY_SCAN, vec![]));
            return;
        }
        let _ = self.session_cancel.reset();
        let session_cancel = self.session_cancel.clone();
        for &rk in &root_keys {
            self.scanning_roots.insert(rk);
        }
        let handles = self.session_handles.clone();
        let (session, busy, proxy) = (self.session.clone(), self.busy.clone(), self.proxy.clone());
        let scan_keys = root_keys.clone();
        logging::info("scan", format!("starting project roots scan root_keys={scan_keys:?}"));
        let spawned = std::thread::Builder::new().name("mirume-project-scan".into()).spawn(move || {
            let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
            let stats = if session_cancel.is_cancelled() {
                None
            } else {
                match handles.scan_roots(Some(&scan_keys)) {
                    Ok(st) => {
                        session.lock().unwrap_or_else(|e| e.into_inner()).record_scan_result(st.clone());
                        logging::info(
                            "scan",
                            format!(
                                "project roots scan finished: items={} unreadable_dirs={} in {:.2}s",
                                st.items, st.unreadable_dirs, st.seconds
                            ),
                        );
                        Some(st)
                    }
                    Err(e) => {
                        logging::error("scan", format!("project roots scan failed: {e}"));
                        None
                    }
                }
            };
            let _ = proxy.send_event(UserEvent::Progress(None));
            busy.store(false, Ordering::Release);
            let _ = proxy.send_event(UserEvent::SessionChanged(stats));
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
            for rk in root_keys {
                self.scanning_roots.remove(&rk);
            }
        }
        self.mark_all_dirty();
    }

    /// Rescans a single library root off the main thread (Swift `ScanCoordinator.rescan(root:)`).
    fn spawn_root_rescan(&mut self, root_key: i64, select_path: Option<PathBuf>) {
        if self.busy.swap(true, Ordering::AcqRel) {
            self.queued.push((catalog::LIBRARY_SCAN, vec![]));
            return;
        }
        let _ = self.session_cancel.reset();
        let session_cancel = self.session_cancel.clone();
        self.scanning_roots.insert(root_key);
        let handles = self.session_handles.clone();
        let (session, busy, proxy) = (self.session.clone(), self.busy.clone(), self.proxy.clone());
        let spawned = std::thread::Builder::new().name("mirume-rescan-root".into()).spawn(move || {
            let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
            let stats = if session_cancel.is_cancelled() {
                None
            } else {
                let res = handles
                    .scan_roots(Some(&[root_key]))
                    .map_err(|e| eprintln!("mirume: rescan root {root_key}: {e}"))
                    .ok();
                if let Some(ref st) = res {
                    session.lock().unwrap_or_else(|e| e.into_inner()).record_scan_result(st.clone());
                }
                res
            };
            let _ = proxy.send_event(UserEvent::Progress(None));
            busy.store(false, Ordering::Release);
            let _ = proxy.send_event(UserEvent::RootScanFinished { root_keys: vec![root_key], stats, select_path });
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
            self.scanning_roots.remove(&root_key);
        }
        self.mark_all_dirty();
    }

    /// Writes opt-in develop `.xmp` sidecars (masters only, through `WriteGate`) for edits
    /// committed since the last loop turn, off the UI thread so NAS mounts never stall rendering.
    /// Never runs unless `write_xmp_edits` is on.
    fn flush_pending_xmp_edits(&mut self) {
        let pending: Vec<(i64, Option<String>, EditRecipe)> =
            self.windows.values_mut().filter_map(|w| w.pending_xmp_edit.take()).collect();
        if !self.settings.write_xmp_edits || pending.is_empty() {
            return;
        }
        let writes: Vec<(PathBuf, EditRecipe)> = pending
            .into_iter()
            .filter(|(_, copy_id, _)| copy_id.is_none())
            .filter_map(|(file_key, _, recipe)| {
                self.snapshot.item_by_key(file_key).map(|it| (it.path.clone(), recipe))
            })
            .collect();
        if writes.is_empty() {
            return;
        }
        for (path, recipe) in writes {
            self.xmp_writer.write_develop(path, recipe);
        }
    }

    /// Current triage state of every selected item in `id` (virtual copies included).
    fn selected_triage_states(&self, id: WindowId) -> Vec<(TriageItemState, PathBuf)> {
        self.windows
            .get(&id)
            .map(|win| {
                let keys: HashSet<i64> = win.selected_file_keys().into_iter().collect();
                win.items
                    .iter()
                    .filter(|it| keys.contains(&it.key))
                    .map(|it| {
                        (
                            TriageItemState {
                                item_key: it.key,
                                rating: it.rating,
                                is_rejected: it.is_rejected,
                                label: it.label.clone(),
                                is_binned: it.is_binned,
                            },
                            it.path.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Writes triage `states` to SQLite in a single transaction (routing synthetic virtual-copy
    /// keys to `virtual_copy`), updates the in-memory snapshot immediately for instant UI response,
    /// and offloads any opt-in `.xmp` sidecar writes to a background thread.
    fn write_triage_states(&mut self, states: &[TriageItemState]) {
        if states.is_empty() {
            return;
        }
        type OwnedTriage<K> = (K, Option<u8>, bool, Option<String>, bool);
        let mut masters: Vec<OwnedTriage<i64>> = Vec::new();
        let mut copies: Vec<OwnedTriage<String>> = Vec::new();
        let mut xmp_targets: Vec<(i64, PathBuf)> = Vec::new();
        let mut patches: Vec<TriagePatch> = Vec::with_capacity(states.len());

        for st in states {
            let (master_key, copy_id, _) = self.snapshot.resolve_item_target(st.item_key);
            patches.push(TriagePatch {
                item_key: st.item_key,
                rating: st.rating,
                is_rejected: st.is_rejected,
                label: st.label.clone(),
                is_binned: st.is_binned,
            });
            if let Some(cid) = copy_id {
                copies.push((cid.to_owned(), st.rating, st.is_rejected, st.label.clone(), st.is_binned));
                continue;
            }
            masters.push((master_key, st.rating, st.is_rejected, st.label.clone(), st.is_binned));
            if self.settings.write_xmp_ratings
                && let Some(it) = self.snapshot.item_by_key(master_key)
            {
                xmp_targets.push((master_key, it.path.clone()));
            }
        }

        // SQLite off the UI thread, in order; `.xmp` sidecars read the committed rating, so they
        // enqueue onto the single serialized `XmpWriterWorker` right after the SQLite write.
        let xmp_writer = (self.settings.write_xmp_ratings && !xmp_targets.is_empty()).then(|| self.xmp_writer.clone());
        mark_own_write();
        self.db_writer.submit(&self.library, move |library| {
            let master_refs: Vec<mirume_db::MasterTriageBatchEntry<'_>> =
                masters.iter().map(|(k, r, rej, lbl, bin)| (*k, *r, *rej, lbl.as_deref(), *bin)).collect();
            let copy_refs: Vec<mirume_db::CopyTriageBatchEntry<'_>> =
                copies.iter().map(|(c, r, rej, lbl, bin)| (c.as_str(), *r, *rej, lbl.as_deref(), *bin)).collect();
            mark_own_write();
            if let Err(e) = library.set_triage_batch(&master_refs, &copy_refs) {
                eprintln!("mirume: triage batch: {e}");
            }
            mark_own_write();
            if let Some(xmp) = xmp_writer {
                for (master_key, path) in xmp_targets {
                    xmp.sync_triage(master_key, path);
                }
            }
        });

        self.snapshot.patch_triage_in_memory(&patches);
        self.sync_windows_after_triage(&patches);
        self.own_write_reload_due = Some(Instant::now() + OWN_WRITE_RELOAD_DELAY);
    }

    /// Culling fast path: patches each window's items in place when the change cannot alter what
    /// it shows (no 300k-item refilter per keypress); otherwise falls back to a full sync.
    fn sync_windows_after_triage(&mut self, patches: &[TriagePatch]) {
        let snapshot = &self.snapshot;
        let all_in_place = self
            .windows
            .values_mut()
            .all(|win| win.try_patch_triage_in_place(snapshot, patches));
        if !all_in_place {
            self.sync_windows_from_current_snapshot();
        }
    }

    /// Applies a debounced search to window `id` now, if one is waiting.
    fn flush_pending_filter_sync(&mut self, id: WindowId) {
        if let Some(win) = self.windows.get_mut(&id)
            && win.filter_sync_due.is_some()
        {
            win.sync_items(&self.snapshot);
        }
    }

    /// Reloads the library once a burst of our own writes has settled, behind every queued write.
    fn run_due_own_write_reload(&mut self, now: Instant) -> Option<Instant> {
        let due = self.own_write_reload_due?;
        if now < due {
            return Some(due);
        }
        self.own_write_reload_due = None;
        let proxy = self.proxy.clone();
        self.db_writer.submit(&self.library, move |_| {
            let _ = proxy.send_event(UserEvent::OwnWritesSettled);
        });
        None
    }

    /// Applies a triage change and pushes it onto the bounded `⌘Z` triage undo stack.
    fn commit_triage(&mut self, before: Vec<TriageItemState>, after: Vec<TriageItemState>) {
        if before.is_empty() {
            return;
        }
        self.write_triage_states(&after);
        self.triage_undo.push_back(TriageBatchOp { before, after });
        while self.triage_undo.len() > MAX_TRIAGE_UNDO {
            self.triage_undo.pop_front();
        }
        self.triage_redo.clear();
    }

    fn undo_triage(&mut self) -> bool {
        let Some(op) = self.triage_undo.pop_back() else { return false };
        self.write_triage_states(&op.before);
        self.triage_redo.push_back(op);
        true
    }

    fn redo_triage(&mut self) -> bool {
        let Some(op) = self.triage_redo.pop_back() else { return false };
        self.write_triage_states(&op.after);
        self.triage_undo.push_back(op);
        true
    }

    fn triage_states_for_rating_or_reject(&self, id: WindowId) -> Vec<TriageItemState> {
        let Some(win) = self.windows.get(&id) else {
            return Vec::new();
        };
        if win.is_viewing() {
            return win
                .selected
                .and_then(|i| win.items.get(i))
                .map(|it| {
                    vec![TriageItemState {
                        item_key: it.key,
                        rating: it.rating,
                        is_rejected: it.is_rejected,
                        label: it.label.clone(),
                        is_binned: it.is_binned,
                    }]
                })
                .unwrap_or_default();
        }
        self.selected_triage_states(id).into_iter().map(|(s, _)| s).collect()
    }

    fn apply_rating_to_selected(&mut self, id: WindowId, rating: u8) {
        let before = self.triage_states_for_rating_or_reject(id);
        if before.is_empty() {
            return;
        }
        let clamped = rating.min(5);
        let after: Vec<TriageItemState> = before
            .iter()
            .map(|s| TriageItemState {
                rating: (clamped > 0).then_some(clamped),
                is_rejected: false,
                ..s.clone()
            })
            .collect();
        self.commit_triage(before, after);
        #[cfg(target_os = "macos")]
        if clamped > 0 && self.settings.rating_chime {
            mac::play_rating_chime(clamped);
        }
    }

    fn toggle_reject_selected(&mut self, id: WindowId) {
        let before = self.triage_states_for_rating_or_reject(id);
        if before.is_empty() {
            return;
        }
        let any_unrejected = before.iter().any(|s| !s.is_rejected);
        let after = before
            .iter()
            .map(|s| TriageItemState {
                is_rejected: any_unrejected,
                rating: if any_unrejected { None } else { s.rating },
                ..s.clone()
            })
            .collect();
        self.commit_triage(before, after);
    }

    fn set_label_selected(&mut self, id: WindowId, label: Option<&str>) {
        let before: Vec<TriageItemState> = self.selected_triage_states(id).into_iter().map(|(s, _)| s).collect();
        let after = before
            .iter()
            .map(|s| TriageItemState { label: label.map(str::to_owned), ..s.clone() })
            .collect();
        self.commit_triage(before, after);
    }

    fn toggle_bin_selected(&mut self, id: WindowId) {
        let before: Vec<TriageItemState> = self.selected_triage_states(id).into_iter().map(|(s, _)| s).collect();
        let any_unbinned = before.iter().any(|s| !s.is_binned);
        let after = before.iter().map(|s| TriageItemState { is_binned: any_unbinned, ..s.clone() }).collect();
        self.commit_triage(before, after);
    }

    fn create_virtual_copy(&mut self, id: WindowId) {
        let info = self.windows.get(&id).and_then(|win| {
            if let Some(edit) = &win.active_edit {
                Some((edit.file_key, edit.recipe.normalized()))
            } else {
                let it = win.selected.and_then(|i| win.items.get(i))?;
                let master_key = self.snapshot.master_file_key(it.key);
                Some((master_key, self.item_recipe(it.key).normalized()))
            }
        });
        let Some((file_key, norm)) = info else { return };
        let (bytes, hash) = if norm.is_identity() {
            (None, None)
        } else {
            let Ok(b) = norm.canonical_json_bytes() else { return };
            let h = norm.content_hash();
            (Some(b), Some(h))
        };
        let proxy = self.proxy.clone();
        self.db_writer.submit(&self.library, move |lib| {
            match lib.create_virtual_copy(file_key, bytes.as_deref(), hash.as_deref()) {
                Ok(copy) => {
                    let _ = proxy.send_event(UserEvent::VirtualCopyCreated {
                        window: id,
                        file_key,
                        copy_id: copy.id,
                        copy_number: copy.number,
                        recipe: Box::new(norm),
                    });
                }
                Err(e) => eprintln!("mirume: create_virtual_copy: {e}"),
            }
        });
    }

    fn begin_drag_out(&mut self, id: WindowId, paths: &[PathBuf]) {
        #[cfg(target_os = "macos")]
        if let Some(win) = self.windows.get_mut(&id)
            && mac::begin_file_drag(&win.window, paths)
        {
            // AppKit runs the drag; the mouse-up never reaches egui.
            win.release_pointer = true;
            win.dirty = true;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (id, paths);
    }

    fn apply_settings(&mut self, s: Settings) {
        let old = self.settings;
        self.settings = s;
        if s.language != old.language {
            self.tr = Tr::new(self.language());
            self.rebuild_menu();
            if let Some(sw) = self.settings_window.as_mut() {
                sw.window.set_title(&self.tr.t("settings-title"));
                sw.dirty = true;
            }
        }
        if s.appearance != old.appearance {
            self.apply_appearance_to_all_windows();
        }
        if s.auto_check_updates != old.auto_check_updates {
            self.updater.set_auto_checks(s.auto_check_updates);
        }
        for win in self.windows.values_mut() {
            if s.animate != old.animate {
                let on = s.animate;
                win.renderer.with_layer(move |layer| layer.set_animating(on));
                win.fps = None;
            }
            if s.default_surround_bg != old.default_surround_bg {
                win.set_surround_bg(s.default_surround_bg);
            }
            #[cfg(target_os = "macos")]
            if s.liquid_glass_transparency != old.liquid_glass_transparency
                && std::env::var_os("MIRUME_NO_VIBRANCY").is_none()
            {
                mac::install_window_vibrancy(&win.window, s.liquid_glass_transparency);
            }
            win.dirty = true;
        }
        if let Some(sw) = self.settings_window.as_mut() {
            sw.dirty = true;
        }
    }

    /// Routes a menu-driven text-editing command to the Settings window's
    /// focused egui text field. Non-editing commands are ignored there.
    fn dispatch_to_settings_window(&mut self, id: CommandId) {
        let Some(sw) = self.settings_window.as_mut() else { return };
        let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        match id {
            catalog::EDIT_COPY => sw.injected.push(egui::Event::Copy),
            catalog::EDIT_CUT => sw.injected.push(egui::Event::Cut),
            catalog::EDIT_PASTE => {
                if let Some(text) = sw.state.clipboard_text() {
                    sw.injected.push(egui::Event::Paste(text));
                }
            }
            catalog::EDIT_SELECT_ALL => sw.injected.push(key(egui::Key::A, egui::Modifiers::COMMAND)),
            catalog::EDIT_UNDO => sw.injected.push(key(egui::Key::Z, egui::Modifiers::COMMAND)),
            catalog::EDIT_REDO => {
                sw.injected.push(key(egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT));
            }
            _ => return,
        }
        sw.dirty = true;
    }

    fn dispatch(&mut self, event_loop: &ActiveEventLoop, window: Option<WindowId>, id: CommandId, args: Vec<String>) {
        let Some(spec) = self.registry.spec(id.0).copied() else { return };
        // Menu accelerators arrive without a window. When the Settings window is
        // key, text-editing commands belong to *its* focused field, and library
        // commands must not leak through to the window behind it.
        let settings_key = window.is_none() && self.settings_window.as_ref().is_some_and(|sw| sw.window.has_focus());
        if settings_key && !matches!(id, catalog::APP_QUIT | catalog::APP_SETTINGS | catalog::WINDOW_CLOSE | catalog::WINDOW_NEW)
        {
            self.dispatch_to_settings_window(id);
            return;
        }
        let target = window.or(self.focused).filter(|w| self.windows.contains_key(w));
        // While a sheet or confirmation is open only close/cancel, quit and
        // text editing make sense; everything else is ignored.
        if window.is_none()
            && target.and_then(|t| self.windows.get(&t)).is_some_and(|w| {
                w.ui.blocks_commands() && !command_allowed_under_modal(id, w.ctx.egui_wants_keyboard_input())
            })
        {
            return;
        }
        let edit_disabled = target
            .and_then(|t| self.windows.get(&t))
            .is_some_and(Win::is_edit_mode_disabled);
        if edit_disabled
            && matches!(
                id,
                catalog::VIEW_TOGGLE_EDIT
                    | catalog::TOOL_CROP
                    | catalog::TOOL_BRUSH
                    | catalog::TOOL_HEAL
                    | catalog::DEVELOP_AUTO_LIGHT
                    | catalog::DEVELOP_AUTO_WB
                    | catalog::DEVELOP_AUTO_STRAIGHTEN
                    | catalog::DEVELOP_RESET
                    | catalog::VIEW_BEFORE_TOGGLE
                    | catalog::VIEW_TOGGLE_COMPARE
            )
        {
            return;
        }
        if spec.scope == Scope::Session {
            self.session_command(target, id, args);
            return;
        }
        match id {
            catalog::APP_QUIT => {
                self.save_prefs_from_focused(true);
                self.flush_pending_xmp_edits();
                self.close_settings_window();
                for (_, mut win) in self.windows.drain() {
                    win.renderer.stop();
                }
                event_loop.exit();
            }
            catalog::APP_SETTINGS => {
                self.open_or_focus_settings_window(event_loop);
            }
            catalog::APP_CHECK_UPDATES => {
                if self.updater.check_for_updates(true)
                    && let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.ui.update_ui.dialog_open = true;
                    win.dirty = true;
                }
            }
            catalog::WINDOW_NEW => self.open_window(event_loop),
            catalog::WINDOW_CLOSE => {
                if self.settings_window.as_ref().is_some_and(|sw| sw.window.has_focus()) {
                    self.close_settings_window();
                } else if let Some(t) = target {
                    self.close_window(event_loop, t);
                }
            }
            catalog::PROJECT_NEW => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::NewProject], Vec::new());
                }
            }
            catalog::PROJECT_OPEN => {
                if let Some(t) = target {
                    let p = args.first().map(PathBuf::from);
                    self.handle_actions(event_loop, t, vec![Action::OpenProject(p)], Vec::new());
                }
            }
            catalog::PROJECT_SAVE_AS => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::SaveProjectAs], Vec::new());
                }
            }
            catalog::LIBRARY_IMPORT_MEDIA => {
                if let Some(t) = target {
                    let src = args.first().map(PathBuf::from);
                    self.handle_actions(event_loop, t, vec![Action::OpenImportSheet(src)], Vec::new());
                }
            }
            catalog::LIBRARY_RELINK => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::OpenRelinkSheet], Vec::new());
                }
            }
            catalog::LIBRARY_DUPLICATES => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::OpenDuplicatesSheet], Vec::new());
                }
            }
            catalog::LIBRARY_IMPORT_CAPTURE_ONE => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::OpenCaptureOneSheet], Vec::new());
                }
            }
            catalog::EDIT_COPY_FILENAME => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::CopyFilenameToClipboard], Vec::new());
                }
            }
            catalog::EDIT_COPY_PATH => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::CopyPathToClipboard], Vec::new());
                }
            }
            catalog::TAB_CLOSE => {
                if let Some(t) = target {
                    let single_tab = self.windows.get(&t).is_some_and(|w| w.workspace.total_tab_count() <= 1);
                    if single_tab {
                        self.close_window(event_loop, t);
                    } else if let Some(active_id) = self.windows.get(&t).map(|w| w.tab().id) {
                        self.handle_actions(event_loop, t, vec![Action::CloseTab(active_id)], Vec::new());
                    }
                }
            }
            catalog::TAB_NEW => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::NewTab], Vec::new());
                }
            }
            catalog::TAB_NEXT => {
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.save_current_scroll_anchor();
                    if win.workspace.select_relative_tab(1) {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }
            catalog::TAB_PREVIOUS => {
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.save_current_scroll_anchor();
                    if win.workspace.select_relative_tab(-1) {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }
            catalog::TAB_REOPEN => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ReopenClosedTab], Vec::new());
                }
            }
            catalog::TAB_SPLIT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ToggleSplit], Vec::new());
                }
            }
            catalog::PANE_SPLIT_RIGHT => {
                if let Some(t) = target {
                    self.handle_actions(
                        event_loop,
                        t,
                        vec![Action::SplitFocusedPane(WorkspaceSplitAxis::Horizontal)],
                        Vec::new(),
                    );
                }
            }
            catalog::PANE_SPLIT_DOWN => {
                if let Some(t) = target {
                    self.handle_actions(
                        event_loop,
                        t,
                        vec![Action::SplitFocusedPane(WorkspaceSplitAxis::Vertical)],
                        Vec::new(),
                    );
                }
            }
            catalog::PANE_FOCUS_LEFT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::FocusPaneInDirection(FocusDirection::Left)], Vec::new());
                }
            }
            catalog::PANE_FOCUS_RIGHT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::FocusPaneInDirection(FocusDirection::Right)], Vec::new());
                }
            }
            catalog::PANE_FOCUS_UP => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::FocusPaneInDirection(FocusDirection::Up)], Vec::new());
                }
            }
            catalog::PANE_FOCUS_DOWN => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::FocusPaneInDirection(FocusDirection::Down)], Vec::new());
                }
            }
            catalog::PANE_FOCUS_NEXT => {
                let snap_rev = self.library.revision();
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.focus_next_pane_preserving_state(&self.snapshot, snap_rev, false);
                }
            }
            catalog::PANE_FOCUS_PREV => {
                let snap_rev = self.library.revision();
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.focus_next_pane_preserving_state(&self.snapshot, snap_rev, true);
                }
            }
            catalog::VIEWER_LINK_TOGGLE => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ToggleLinkPanes(0)], Vec::new());
                }
            }
            catalog::VIEW_TOGGLE_RAW_JPEG => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ToggleRawJpegCompanion], Vec::new());
                }
            }
            catalog::DEVELOP_AUTO_LIGHT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::AutoLight], Vec::new());
                }
            }
            catalog::DEVELOP_AUTO_WB => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::AutoWhiteBalance], Vec::new());
                }
            }
            catalog::DEVELOP_AUTO_STRAIGHTEN => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::AutoStraighten], Vec::new());
                }
            }
            catalog::DEVELOP_EXPORT_LUT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::OpenExportLutSheet], Vec::new());
                }
            }
            catalog::DEVELOP_COPY => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::CopyEdits], Vec::new());
                }
            }
            catalog::DEVELOP_PASTE => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::PasteEditsAll], Vec::new());
                }
            }
            catalog::DEVELOP_SYNC_SELECTED => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::DevelopSyncToSelected], Vec::new());
                }
            }
            catalog::LIBRARY_CLEAR_CACHE => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ClearThumbnailCache], Vec::new());
                }
            }
            catalog::VIEW_TOGGLE_TEST_ANIMATION => {
                let s = Settings { animate: !self.settings.animate, ..self.settings };
                self.apply_settings(s);
            }
            catalog::EDIT_UNDO | catalog::EDIT_REDO => {
                let undo = id == catalog::EDIT_UNDO;
                let library = Arc::clone(&self.library);
                let Some(t) = target else { return };
                let text_focus = self.windows.get(&t).is_some_and(|w| w.ctx.egui_wants_keyboard_input());
                let handled = !text_focus
                    && (self
                        .windows
                        .get_mut(&t)
                        .is_some_and(|w| if undo { w.undo_edit(&library).is_some() } else { w.redo_edit(&library).is_some() })
                        || if undo { self.undo_triage() } else { self.redo_triage() });
                if !handled && let Some(win) = self.windows.get_mut(&t) {
                    let mods = if undo {
                        egui::Modifiers::COMMAND
                    } else {
                        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT
                    };
                    win.injected.push(egui::Event::Key {
                        key: egui::Key::Z,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: mods,
                    });
                }
                self.mark_all_dirty();
            }
            _ => {
                let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) else { return };
                win.dirty = true;
                let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
                match id {
                    catalog::APP_ABOUT => win.ui.about_open = true,
                    catalog::VIEW_SHORTCUTS => win.ui.shortcuts_open = !win.ui.shortcuts_open,
                    catalog::VIEW_ACTIVITY => win.ui.activity_sheet.open = !win.ui.activity_sheet.open,
                    catalog::WINDOW_FULL_SCREEN => {
                        let fs = win.window.fullscreen().is_some();
                        win.window.set_fullscreen((!fs).then_some(winit::window::Fullscreen::Borderless(None)));
                    }
                    catalog::VIEW_TOGGLE_SIDEBAR => win.ui.sidebar = !win.ui.sidebar,
                    catalog::VIEW_TOGGLE_INSPECTOR => win.ui.inspector = !win.ui.inspector,
                    catalog::VIEW_TOGGLE_EDIT => {
                        if matches!(win.ui.overlay_tool, OverlayTool::MaskBrush | OverlayTool::Heal | OverlayTool::Clone) {
                            win.ui.brush_erase = !win.ui.brush_erase;
                        } else if win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit {
                            win.ui.inspector = false;
                        } else {
                            win.ui.inspector = true;
                            win.ui.inspector_face = InspectorFace::Edit;
                        }
                    }
                    catalog::VIEW_FOCUS_SEARCH => {
                        win.ui.search_focus_requested = true;
                    }
                    catalog::VIEW_ZOOM_TOGGLE => {
                        if let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts) {
                            let s = win.window.scale_factor() as f32;
                            let vp = [rect.width() * s, rect.height() * s];
                            let img = win.viewer_image_px();
                            let centre = [vp[0] * 0.5, vp[1] * 0.5];
                            if win.ui.extra.reduce_motion {
                                win.viewer.toggle_fit_or_actual(centre, vp, img);
                            } else {
                                win.viewer.animate_toggle_fit_or_actual(centre, vp, img, Instant::now());
                            }
                            win.dirty = true;
                        }
                    }
                    catalog::ITEM_NOTE_POPOVER => {
                        if win.selected.is_some() {
                            win.ui.note_popover_open = !win.ui.note_popover_open;
                        }
                    }
                    catalog::VIEW_TOGGLE_FOCUS => win.ui.focus_mode = !win.ui.focus_mode,
                    catalog::VIEW_TOGGLE_FILMSTRIP => win.ui.filmstrip_pinned = !win.ui.filmstrip_pinned,
                    catalog::VIEW_FOCUS_PEAKING => {
                        win.ui.diagnostics.focus_peaking = !win.ui.diagnostics.focus_peaking;
                    }
                    catalog::VIEW_CLIPPING_WARNING => {
                        win.ui.diagnostics.clipping_warnings = !win.ui.diagnostics.clipping_warnings;
                    }
                    catalog::VIEW_MASK_OVERLAY => {
                        win.ui.show_mask_overlay = !win.ui.show_mask_overlay;
                        if win.ui.show_mask_overlay && win.ui.mask_preview_mode == MaskPreviewMode::Off {
                            win.ui.mask_preview_mode = MaskPreviewMode::Red;
                        }
                    }
                    catalog::VIEW_BEFORE_TOGGLE => {
                        if win.is_viewing() || win.is_split() {
                            let next = if win.compare == CompareChoice::Before {
                                CompareChoice::Off
                            } else {
                                CompareChoice::Before
                            };
                            win.set_compare(next);
                        } else {
                            win.ui.diagnostics.grid_show_original = !win.ui.diagnostics.grid_show_original;
                        }
                    }
                    catalog::VIEW_SURROUND_CYCLE => {
                        let next = win.surround_bg.next();
                        win.set_surround_bg(next);
                    }
                    catalog::VIEW_TOGGLE_COMPARE => {
                        let next = match win.compare {
                            CompareChoice::Off => CompareChoice::SideBySide,
                            CompareChoice::SideBySide => CompareChoice::Split(0.5),
                            CompareChoice::Split(_) => CompareChoice::Before,
                            CompareChoice::Before => CompareChoice::Off,
                        };
                        win.set_compare(next);
                    }
                    catalog::TOOL_CROP => {
                        win.ui.overlay_tool = if win.ui.overlay_tool == OverlayTool::Crop {
                            OverlayTool::None
                        } else {
                            OverlayTool::Crop
                        };
                        win.active_brush_stroke_open = false;
                        win.viewer.set_crop_editing(
                            win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging,
                        );
                        win.dirty = true;
                    }
                    catalog::TOOL_BRUSH => {
                        win.ui.overlay_tool = if win.ui.overlay_tool == OverlayTool::MaskBrush {
                            OverlayTool::None
                        } else {
                            OverlayTool::MaskBrush
                        };
                        win.active_brush_stroke_open = false;
                        win.viewer.set_crop_editing(
                            win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging,
                        );
                        win.dirty = true;
                    }
                    catalog::TOOL_HEAL => {
                        win.ui.overlay_tool = if win.ui.overlay_tool == OverlayTool::Heal {
                            OverlayTool::None
                        } else {
                            OverlayTool::Heal
                        };
                        win.active_brush_stroke_open = false;
                        win.viewer.set_crop_editing(
                            win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging,
                        );
                        win.dirty = true;
                    }
                    catalog::TOOL_BRUSH_SIZE_DEC => {
                        win.ui.brush_radius_norm = (win.ui.brush_radius_norm * 0.8).clamp(0.002, 0.25);
                    }
                    catalog::TOOL_BRUSH_SIZE_INC => {
                        win.ui.brush_radius_norm = (win.ui.brush_radius_norm * 1.25).clamp(0.002, 0.25);
                    }
                    catalog::DEVELOP_EXPORT_SHEET => win.open_export_sheet(),
                    catalog::DEVELOP_PASTE_SELECTIVE => {
                        if let Some(copied) = &self.copied_recipe {
                            win.ui.paste_sheet = PasteEditsState::from_copied_recipe(copied);
                        }
                    }
                    catalog::VIEW_CYCLE_LOG => win.cycle_log_profile(),
                    catalog::VIDEO_TOGGLE_PLAY => {
                        let saver = self.battery_saver;
                        if let Some((_, player)) = &mut win.video_player {
                            player.toggle_play();
                            win.sync_frame_rate(saver);
                            win.renderer.request_frame();
                        }
                    }
                    catalog::VIDEO_SHUTTLE_REVERSE => {
                        let saver = self.battery_saver;
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_reverse();
                            win.ui.extra.video_shuttle_rate = player.shuttle_rate();
                            win.sync_frame_rate(saver);
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                    catalog::VIDEO_SHUTTLE_PAUSE => {
                        let saver = self.battery_saver;
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_pause();
                            win.ui.extra.video_shuttle_rate = player.shuttle_rate();
                            win.sync_frame_rate(saver);
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                    catalog::VIDEO_SHUTTLE_FORWARD => {
                        let saver = self.battery_saver;
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_forward();
                            win.ui.extra.video_shuttle_rate = player.shuttle_rate();
                            win.sync_frame_rate(saver);
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                    catalog::VIDEO_STEP_BACK => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.step_frames(-1);
                            win.renderer.request_frame();
                        }
                    }
                    catalog::VIDEO_STEP_FORWARD => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.step_frames(1);
                            win.renderer.request_frame();
                        }
                    }
                    catalog::EDIT_COPY => {
                        if win.ctx.egui_wants_keyboard_input() {
                            win.injected.push(egui::Event::Copy);
                        } else {
                            let paths: Vec<PathBuf> =
                                win.selected_items_cloned().into_iter().map(|it| it.path).collect();
                            if !paths.is_empty() {
                                #[cfg(target_os = "macos")]
                                mac::copy_media_files_to_pasteboard(&paths);
                                #[cfg(not(target_os = "macos"))]
                                win.ctx.copy_text(
                                    paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"),
                                );
                            }
                        }
                    }
                    catalog::EDIT_CUT => win.injected.push(egui::Event::Cut),
                    catalog::EDIT_PASTE => {
                        if let Some(text) = win.state.clipboard_text() {
                            win.injected.push(egui::Event::Paste(text));
                        }
                    }
                    catalog::EDIT_SELECT_ALL => {
                        if win.ctx.egui_wants_keyboard_input() {
                            win.injected.push(key(egui::Key::A, egui::Modifiers::COMMAND));
                        } else if !win.is_viewing() {
                            win.grid.select_all();
                            if win.selected.is_none() && !win.items.is_empty() {
                                win.selected = Some(0);
                            }
                            let cur_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
                            let sel_keys = win.selected_file_keys();
                            win.tab_mut().selected_key = cur_key;
                            win.tab_mut().selected_keys = sel_keys.clone();
                            win.workspace.sync_linked_selection(cur_key, &sel_keys);
                            win.dirty = true;
                        }
                    }
                    _ => eprintln!("mirume: {id} has no handler yet"),
                }
            }
        }
    }

    fn session_command(&mut self, target: Option<WindowId>, id: CommandId, args: Vec<String>) {
        match id {
            catalog::LIBRARY_ADD_FOLDER if args.is_empty() => {
                let picked = rfd::FileDialog::new().set_title(self.tr.t("cmd-library-add-folder")).pick_folders();
                if let Some(folders) = picked {
                    let mut jobs: Vec<_> = folders
                        .into_iter()
                        .map(|f| (catalog::LIBRARY_ADD_FOLDER, vec![f.to_string_lossy().into_owned()]))
                        .collect();
                    jobs.push((catalog::LIBRARY_SCAN, vec![]));
                    self.spawn_session_job(jobs);
                }
            }
            catalog::LIBRARY_ADD_FOLDER => {
                self.spawn_session_job(vec![(id, args), (catalog::LIBRARY_SCAN, vec![])])
            }
            catalog::LIBRARY_SCAN => self.spawn_session_job(vec![(id, args)]),
            catalog::LIBRARY_REMOVE_FOLDER
            | catalog::LIBRARY_THUMBNAILS
            | catalog::TEAM_STATUS
            | catalog::TEAM_CREATE
            | catalog::TEAM_JOIN
            | catalog::TEAM_ADD_ROOT
            | catalog::TEAM_SYNC
            | catalog::TEAM_LEAVE => self.spawn_session_job(vec![(id, args)]),
            // Per-window navigation and triage commands work live even while a
            // background scan or thumbnail job holds the session mutex.
            catalog::ALBUM_CREATE if args.is_empty() => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.ui.sidebar = true;
                    win.ui.focus_mode = false;
                    win.ui.new_album_open = true;
                    win.dirty = true;
                }
            }
            catalog::SELECT_NEXT => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.step_selection(&self.snapshot, 1);
                }
            }
            catalog::SELECT_PREVIOUS => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.step_selection(&self.snapshot, -1);
                }
            }
            catalog::SELECT_FIRST => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.set_selected(&self.snapshot, (!win.items.is_empty()).then_some(0), true);
                }
            }
            catalog::SELECT_LAST => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.set_selected(&self.snapshot, win.items.len().checked_sub(1), true);
                }
            }
            catalog::SELECT_INDEX => {
                if let Some(i) = args.first().and_then(|s| s.parse::<usize>().ok())
                    && let Some(win) = target.and_then(|t| self.windows.get_mut(&t))
                {
                    win.set_selected(&self.snapshot, Some(i), true);
                }
            }
            catalog::VIEW_OPEN_SELECTED => {
                let lib = Arc::clone(&self.library);
                let ai_cache = Arc::clone(&self.ai_cache);
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    if win.selected.is_none() && !win.items.is_empty() {
                        win.set_selected(&self.snapshot, Some(0), true);
                    }
                    if win.selected.is_some() {
                        let next_view = !win.is_viewing();
                        if next_view {
                            win.sync_edit_for_selection(&lib, &self.snapshot, Some(&ai_cache));
                            win.queue_grid_to_viewer_transition(&self.snapshot);
                            win.tab_mut().viewing = true;
                            win.tab_mut().split = false;
                            win.ui.focus_area = KeyboardFocusArea::Viewer;
                        } else {
                            win.tab_mut().viewing = false;
                            win.ui.focus_mode = false;
                            win.ui.focus_area = KeyboardFocusArea::Grid;
                            win.queue_viewer_to_grid_transition(&self.snapshot);
                        }
                        win.viewer.set_current(win.selected);
                        win.sync_video_player();
                        win.dirty = true;
                    }
                }
            }
            catalog::ITEM_RATE => {
                if let Some(rating) = args.first().and_then(|s| s.parse::<u8>().ok()).filter(|&r| r <= 5)
                    && let Some(t) = target
                {
                    self.apply_rating_to_selected(t, rating);
                }
            }
            catalog::ITEM_REJECT => {
                if let Some(t) = target {
                    self.toggle_reject_selected(t);
                }
            }
            catalog::ITEM_LABEL => {
                if let Some(t) = target {
                    let lbl = args.first().map(String::as_str).filter(|s| !s.is_empty() && *s != "none");
                    self.set_label_selected(t, lbl);
                }
            }
            catalog::ITEM_BIN => {
                if let Some(t) = target {
                    self.toggle_bin_selected(t);
                }
            }
            catalog::COPY_CREATE => {
                if let Some(t) = target {
                    self.create_virtual_copy(t);
                }
            }
            catalog::DEVELOP_RESET => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t))
                    && !win.is_edit_mode_disabled()
                {
                    win.commit_recipe(&lib, EditRecipe::default());
                }
            }
            catalog::DEVELOP_UNDO => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.undo_edit(&lib);
                }
            }
            catalog::DEVELOP_REDO => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.redo_edit(&lib);
                }
            }
            catalog::ITEM_NOTE => {
                let text = args.join(" ");
                let note_target = target.and_then(|t| {
                    let w = self.windows.get(&t)?;
                    let item_key = w.selected.and_then(|i| w.items.get(i)).map(|it| it.key)?;
                    Some((item_key, w.active_copy_id.clone()))
                });
                if let Some((item_key, copy_override)) = note_target {
                    self.save_note_for_item(item_key, copy_override.as_deref(), &text);
                }
            }
            catalog::ITEM_TAG_ADD => {
                if let Some(t) = target
                    && let Some(tag) = args.first()
                {
                    self.set_tag_on_selected(t, tag, true);
                }
            }
            catalog::ITEM_TAG_REMOVE => {
                if let Some(t) = target
                    && let Some(tag) = args.first()
                {
                    self.set_tag_on_selected(t, tag, false);
                }
            }
            _ => {
                if self.busy.load(Ordering::Acquire) {
                    return;
                }
                let ran = match self.session.try_lock() {
                    Ok(mut s) => {
                        if let Err(e) = self.registry.run(&mut s, id.0, &args) {
                            eprintln!("mirume: {id}: {e}");
                        }
                        true
                    }
                    Err(_) => false,
                };
                if ran {
                    self.refresh_snapshot(None);
                }
            }
        }
    }

    /// Runs slow session commands (adding folders, scanning, thumbnailing) off
    /// the main thread, streaming progress and thumbnail refreshes live.
    fn spawn_session_job(&mut self, jobs: Vec<(CommandId, Vec<String>)>) {
        if self.busy.swap(true, Ordering::AcqRel) {
            self.queued.extend(jobs);
            return;
        }
        let _ = self.session_cancel.reset();
        let session_cancel = self.session_cancel.clone();
        let handles = self.session_handles.clone();
        let team_sync = Arc::clone(&self.team_sync);
        let (session, registry, busy, proxy) =
            (self.session.clone(), self.registry.clone(), self.busy.clone(), self.proxy.clone());
        let spawned = std::thread::Builder::new().name("mirume-session".into()).spawn(move || {
            let mut last_scan = None;
            for (id, args) in jobs {
                if session_cancel.is_cancelled() {
                    break;
                }
                if id == catalog::LIBRARY_THUMBNAILS {
                    let p = proxy.clone();
                    let res = handles.generate_thumbnails_with_progress(move |done, total| {
                        if total > 0 {
                            let _ = p.send_event(UserEvent::Progress(Some(ProgressState::Thumbnails { done, total })));
                        }
                        let _ = p.send_event(UserEvent::ThumbnailsUpdated);
                    });
                    if let Err(e) = res {
                        eprintln!("mirume: {id}: {e}");
                    }
                    let _ = proxy.send_event(UserEvent::ThumbnailsUpdated);
                } else if id == catalog::LIBRARY_SCAN {
                    let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
                    match handles.scan_roots(None) {
                        Ok(stats) => {
                            last_scan = Some(stats.clone());
                            session.lock().unwrap_or_else(|e| e.into_inner()).record_scan_result(stats);
                        }
                        Err(e) => eprintln!("mirume: {id}: {e}"),
                    }
                } else if id == catalog::TEAM_SYNC {
                    let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = ts.sync();
                } else if id == catalog::TEAM_CREATE {
                    if let [parent, name, author] = args.as_slice() {
                        let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = ts.create_team(Path::new(parent), name, author) {
                            eprintln!("mirume: {id}: {e}");
                        }
                    }
                } else if id == catalog::TEAM_JOIN {
                    if let [folder, author] = args.as_slice() {
                        let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = ts.join_team(Path::new(folder), author) {
                            eprintln!("mirume: {id}: {e}");
                        }
                    }
                } else if id == catalog::TEAM_ADD_ROOT {
                    if let [folder, name] = args.as_slice() {
                        let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = ts.add_root(Path::new(folder), name) {
                            eprintln!("mirume: {id}: {e}");
                        }
                    }
                } else if id == catalog::TEAM_LEAVE {
                    let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = ts.leave_team() {
                        eprintln!("mirume: {id}: {e}");
                    }
                } else {
                    let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = registry.run(&mut s, id.0, &args) {
                        eprintln!("mirume: {id}: {e}");
                    }
                }
            }
            let _ = proxy.send_event(UserEvent::Progress(None));
            busy.store(false, Ordering::Release);
            let _ = proxy.send_event(UserEvent::SessionChanged(last_scan));
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
        self.mark_all_dirty();
    }

    fn tick_bench(&mut self, event_loop: &ActiveEventLoop) {
        let Some(bench) = self.bench.as_mut().filter(|b| !b.done) else { return };
        let Some(win) = self.order.first().and_then(|id| self.windows.get_mut(id)) else { return };
        let now = Instant::now();
        if !bench.recording && now >= bench.record_at {
            bench.recording = true;
            bench.cpu0 = process_cpu_seconds();
            bench.presents0 = win.renderer.presents();
            bench.chrome0 = win.chrome_ms.len();
            bench.wall0 = now;
            win.renderer.begin_recording();
        }
        if bench.recording && now >= bench.end_at {
            let wall = now.duration_since(bench.wall0).as_secs_f64();
            let cpu = process_cpu_seconds() - bench.cpu0;
            let presents = win.renderer.presents() - bench.presents0;
            let mut chrome: Vec<f32> = win.chrome_ms[bench.chrome0..].to_vec();
            let chrome_frames = chrome.len();
            let stats = win.renderer.stats();
            let mode = match bench.mode {
                BenchMode::Startup => "startup",
                BenchMode::Idle => "idle",
                BenchMode::Pacing => "pacing",
            };
            let (edr_now, edr_max) = {
                #[cfg(target_os = "macos")]
                {
                    mac::edr_headroom(&win.window).unwrap_or((0.0, 0.0))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    (0.0, 0.0)
                }
            };
            println!(
                "RESULT {{\"bench\":\"{mode}\",\"seconds\":{wall:.3},\"presents\":{presents},\"present_fps\":{:.2},\"process_cpu_pct\":{:.3},\"chrome_frames\":{chrome_frames},\"chrome_fps\":{:.2},\"chrome_ms\":{{\"p50\":{:.3},\"p99\":{:.3}}},\"surface\":\"{}\",\"edr\":[{edr_now:.2},{edr_max:.2}],\"chrome_anim\":{},\"frames\":{}}}",
                presents as f64 / wall,
                100.0 * cpu / wall,
                chrome_frames as f64 / wall,
                pct(&mut chrome, 0.5),
                pct(&mut chrome, 0.99),
                win.surface_label,
                self.args.chrome_anim,
                stats.to_json()
            );
            bench.done = true;
            event_loop.exit();
        }
    }
}

fn decoded_app_icon() -> Option<(Vec<u8>, u32, u32)> {
    static ICON: std::sync::OnceLock<Option<(Vec<u8>, u32, u32)>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        const PNG: &[u8] = include_bytes!("../../../packaging/icons/mirume-128.png");
        let img = image::load_from_memory_with_format(PNG, image::ImageFormat::Png).ok()?.to_rgba8();
        let (w, h) = img.dimensions();
        Some((img.into_raw(), w, h))
    })
    .clone()
}

fn open_external_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

fn reveal_path(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    mac::reveal(path);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }
        trace(self.started, "resumed");
        #[cfg(target_os = "macos")]
        {
            mac::apply_app_appearance(self.settings.appearance);
            self.system_look = mac::system_look();
            self.look = self.effective_look();
            self.palette = Palette::new(self.look);
            self.rebuild_menu();
            let proxy = self.proxy.clone();
            muda::MenuEvent::set_event_handler(Some(Arc::new(move |e: muda::MenuEvent| {
                let _ = proxy.send_event(UserEvent::Menu(e.id));
            })));
            let open_proxy = self.proxy.clone();
            mac::install_open_files_handler(move |paths| {
                let _ = open_proxy.send_event(UserEvent::OpenFiles(paths));
            });
            let power_proxy = self.proxy.clone();
            mac::install_power_state_observer(move || {
                let _ = power_proxy.send_event(UserEvent::PowerStateChanged);
            });
        }
        trace(self.started, "menu");
        self.refresh_session_views();
        self.open_window(event_loop);
        let initial_open = self.args.open.clone();
        let has_initial_scan = !initial_open.is_empty();
        if has_initial_scan {
            self.handle_opened_paths(None, initial_open);
        }
        let mut parsed_exec = Vec::new();
        for line in self.args.exec.clone() {
            match mirume_core::parse_line(&line) {
                Ok(Some((id, args))) => match self.registry.spec(&id).copied() {
                    Some(spec) => parsed_exec.push((spec.id, args)),
                    None => eprintln!("mirume: unknown command {id}"),
                },
                Ok(None) => {}
                Err(e) => eprintln!("mirume: {line}: {e}"),
            }
        }
        if has_initial_scan || self.loading_initial_snapshot {
            // Defer `--exec` until the initial snapshot / `--open` scan has populated window items.
            self.after_scan_exec.extend(parsed_exec);
        } else {
            for (id, args) in parsed_exec {
                self.dispatch(event_loop, None, id, args);
            }
        }
        if let Some(mode) = self.args.bench {
            let now = Instant::now();
            let warmup = Duration::from_secs_f64(self.args.warmup);
            self.bench = Some(Bench {
                mode,
                record_at: now + warmup,
                end_at: now + warmup + Duration::from_secs_f64(self.args.seconds),
                recording: false,
                cpu0: 0.0,
                presents0: 0,
                chrome0: 0,
                wall0: now,
                done: false,
            });
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.settings_window.as_ref().is_some_and(|sw| sw.window.id() == id) {
            if let Some(sw) = self.settings_window.as_mut()
                && !matches!(event, WindowEvent::RedrawRequested)
                && sw.state.on_window_event(&sw.window, &event).repaint
            {
                sw.dirty = true;
            }
            match event {
                WindowEvent::CloseRequested => self.close_settings_window(),
                WindowEvent::Focused(true) => {
                    self.refresh_look();
                    if let Some(sw) = self.settings_window.as_mut() {
                        sw.dirty = true;
                    }
                }
                WindowEvent::ThemeChanged(theme) => {
                    #[cfg(not(target_os = "macos"))]
                    {
                        self.system_look.dark = theme == winit::window::Theme::Dark;
                    }
                    #[cfg(target_os = "macos")]
                    let _ = theme;
                    self.refresh_look();
                }
                WindowEvent::Occluded(false) => {
                    if let Some(sw) = self.settings_window.as_ref() {
                        sw.renderer.request_frame();
                    }
                }
                WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    if let Some(sw) = self.settings_window.as_mut() {
                        sw.dirty = true;
                    }
                }
                WindowEvent::Resized(_) => {
                    if let Some((ticket, actions, wants_close)) = self.render_settings_window() {
                        if let Some(sw) = self.settings_window.as_ref() {
                            sw.renderer.wait_presented(ticket, Duration::from_millis(40));
                        }
                        if let Some(target_id) = self.focused.or_else(|| self.order.first().copied())
                            && !actions.is_empty()
                        {
                            self.handle_actions(event_loop, target_id, actions, Vec::new());
                        }
                        if wants_close {
                            self.close_settings_window();
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    if let Some((_, actions, wants_close)) = self.render_settings_window() {
                        if let Some(target_id) = self.focused.or_else(|| self.order.first().copied())
                            && !actions.is_empty()
                        {
                            self.handle_actions(event_loop, target_id, actions, Vec::new());
                        }
                        if wants_close {
                            self.close_settings_window();
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(win) = self.windows.get_mut(&id) else { return };
        if !matches!(event, WindowEvent::RedrawRequested) && win.state.on_window_event(&win.window, &event).repaint {
            if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
                eprintln!("dirty from event: {event:?}");
            }
            win.dirty = true;
        }
        match event {
            WindowEvent::CloseRequested => self.close_window(event_loop, id),
            WindowEvent::Focused(false) => {
                win.viewer_pointer_down = false;
                win.viewer_pan_dragging = false;
                win.viewer.stop_pan_inertia();
            }
            WindowEvent::Focused(true) => {
                self.focused = Some(id);
                self.refresh_look();
                self.refresh_power_state();
                self.update_headroom(id);
                #[cfg(target_os = "macos")]
                self.sync_menu_state();
            }
            WindowEvent::ThemeChanged(theme) => {
                #[cfg(not(target_os = "macos"))]
                {
                    self.system_look.dark = theme == winit::window::Theme::Dark;
                }
                #[cfg(target_os = "macos")]
                let _ = theme;
                self.refresh_look();
            }
            WindowEvent::Occluded(false) => win.renderer.request_frame(),
            WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.update_headroom(id);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.dirty = true;
                }
            }
            WindowEvent::Resized(_) => {
                if let Some((ticket, actions, keys)) = self.render_chrome(id) {
                    if let Some(win) = self.windows.get(&id) {
                        win.renderer.wait_presented(ticket, Duration::from_millis(40));
                    }
                    self.handle_actions(event_loop, id, actions, keys);
                }
            }
            WindowEvent::HoveredFile(_) => {
                win.ui.hovered_files += 1;
                #[cfg(target_os = "macos")]
                {
                    win.update_drag_cursor_from_macos();
                }
                win.dirty = true;
            }
            WindowEvent::HoveredFileCancelled => {
                win.ui.hovered_files = 0;
                win.last_drag_cursor_pts = None;
                win.dirty = true;
            }
            WindowEvent::DroppedFile(path) => {
                #[cfg(target_os = "macos")]
                {
                    win.update_drag_cursor_from_macos();
                }
                win.ui.hovered_files = 0;
                win.last_drag_cursor_pts = None;
                win.dirty = true;
                // Swift `FinderDropOverlay`: left half = Copy & Import, right half = Add in Place.
                let copy_and_import = win.last_cursor_x_frac < 0.5;
                self.pending_drops.push((Some(id), path, copy_and_import));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if matches!(button, MouseButton::Left | MouseButton::Middle) {
                    match state {
                        ElementState::Pressed => {
                            win.viewer_pointer_down = true;
                            if win.viewer.is_pan_inertia_animating() {
                                win.viewer.stop_pan_inertia();
                                win.dirty = true;
                            }
                        }
                        ElementState::Released => {
                            win.viewer_pointer_down = false;
                            if win.viewer_pan_dragging {
                                win.viewer_pan_dragging = false;
                                if let Some((vp, img, _)) = win.viewer_zoom_geometry() {
                                    let rm = win.ui.extra.reduce_motion;
                                    if win.viewer.end_pan_drag(vp, img, rm, Instant::now()) {
                                        win.dirty = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if win.viewer.is_pan_inertia_animating() {
                    win.viewer.stop_pan_inertia();
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = delta;
                    win.ui.extra.scroll_event_is_precise = mac::current_scroll_event_is_precise();
                }
                #[cfg(not(target_os = "macos"))]
                {
                    win.ui.extra.scroll_event_is_precise = matches!(delta, MouseScrollDelta::PixelDelta(_));
                }
            }
            WindowEvent::DoubleTapGesture { .. } => win.smart_zoom_at_pointer(),
            WindowEvent::CursorMoved { position, .. } => {
                let w = f64::from(win.window.inner_size().width.max(1));
                win.last_cursor_x_frac = (position.x / w).clamp(0.0, 1.0) as f32;
            }
            WindowEvent::CursorLeft { .. } => {
                win.viewer_pointer_down = false;
            }
            WindowEvent::RedrawRequested => {
                if let Some((_, actions, keys)) = self.render_chrome(id) {
                    if !self.first_present {
                        self.first_present = true;
                        trace(self.started, "first chrome frame handed over");
                    }
                    self.handle_actions(event_loop, id, actions, keys);
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            #[cfg(target_os = "macos")]
            UserEvent::Menu(menu_id) => {
                if let Some((cmd, args)) = self.menu.as_ref().and_then(|m| m.resolve(&menu_id)) {
                    self.dispatch(event_loop, None, cmd, args);
                }
            }
            UserEvent::AccessKit(e) => {
                if let Some(win) = self.windows.get_mut(&e.window_id) {
                    match e.window_event {
                        accesskit_winit::WindowEvent::InitialTreeRequested => {
                            win.ctx.enable_accesskit();
                            win.dirty = true;
                        }
                        accesskit_winit::WindowEvent::ActionRequested(request) => {
                            win.state.on_accesskit_action_request(request);
                            win.dirty = true;
                        }
                        accesskit_winit::WindowEvent::AccessibilityDeactivated => win.ctx.disable_accesskit(),
                    }
                } else if let Some(sw) = self.settings_window.as_mut()
                    && sw.window.id() == e.window_id
                {
                    match e.window_event {
                        accesskit_winit::WindowEvent::InitialTreeRequested => {
                            sw.ctx.enable_accesskit();
                            sw.dirty = true;
                        }
                        accesskit_winit::WindowEvent::ActionRequested(request) => {
                            sw.state.on_accesskit_action_request(request);
                            sw.dirty = true;
                        }
                        accesskit_winit::WindowEvent::AccessibilityDeactivated => sw.ctx.disable_accesskit(),
                    }
                }
            }
            UserEvent::FirstPresent => {
                let ms = self.started.elapsed().as_secs_f64() * 1000.0;
                trace(self.started, "first present");
                if self.args.bench == Some(BenchMode::Startup) {
                    println!("RESULT {{\"bench\":\"startup\",\"first_present_ms\":{ms:.1}}}");
                    event_loop.exit();
                }
            }
            UserEvent::Presented => {}
            UserEvent::DbChanged => {
                self.db_changed_pending.store(false, Ordering::Release);
                self.refresh_snapshot(None);
            }
            UserEvent::OwnWritesCommitted => {
                self.own_write_reload_due = Some(Instant::now() + OWN_WRITE_RELOAD_DELAY);
            }
            UserEvent::OwnWritesSettled => {
                self.refresh_snapshot(None);
            }
            UserEvent::UpdaterChanged => {
                self.mark_all_dirty();
            }
            UserEvent::ThumbnailsUpdated => {
                self.viewport_thumbs.refresh_known();
                self.snapshot.cache_bytes = self.thumbs.total_bytes().unwrap_or(0);
                self.snapshot.thumb_sizes = self.thumbs.dimensions().unwrap_or_default();
                for win in self.windows.values_mut() {
                    win.last_thumb_refresh_rev = win.last_thumb_refresh_rev.wrapping_add(1);
                    win.pending_grid_hist_sig = None;
                    win.filmstrip_thumbs.reset_missing();
                    win.layer.refresh_thumbnails();
                    win.renderer.request_frame();
                    win.dirty = true;
                }
                self.sync_viewport_thumbnails(false);
            }
            UserEvent::ViewportThumbnails(upd) => {
                self.viewport_thumb_progress = upd.progress;
                if !upd.generated.is_empty() {
                    let mut inv_ids: Vec<i64> = Vec::with_capacity(upd.generated.len());
                    let mut ready_masters: HashSet<i64> = HashSet::with_capacity(upd.generated.len());
                    for g in &upd.generated {
                        ready_masters.insert(g.file_id);
                        inv_ids.push(g.file_id);
                        if g.width > 0 && g.height > 0 {
                            let newly_inserted =
                                self.snapshot.thumb_sizes.insert(g.file_id, (g.width, g.height)).is_none();
                            if newly_inserted {
                                self.snapshot.cache_bytes =
                                    self.snapshot.cache_bytes.saturating_add(g.bytes as u64);
                            }
                        }
                    }
                    if !self.snapshot.virtual_copy_map.is_empty() {
                        for (&vc_key, &(master_key, _, _)) in &self.snapshot.virtual_copy_map {
                            if ready_masters.contains(&master_key) {
                                inv_ids.push(vc_key);
                                if let Some(&sz) = self.snapshot.thumb_sizes.get(&master_key) {
                                    self.snapshot.thumb_sizes.insert(vc_key, sz);
                                }
                            }
                        }
                    }
                    for win in self.windows.values_mut() {
                        win.last_thumb_refresh_rev = win.last_thumb_refresh_rev.wrapping_add(1);
                        win.pending_grid_hist_sig = None;
                        win.filmstrip_thumbs.clear_missing_for(&inv_ids);
                        win.layer.invalidate_thumb_ids(&inv_ids);
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                    self.sync_viewport_thumbnails(false);
                } else {
                    self.mark_all_dirty();
                }
            }
            UserEvent::Progress(p) => {
                self.progress = p;
                self.mark_all_dirty();
            }
            UserEvent::SessionChanged(last_scan) => {
                self.scanning_roots.clear();
                self.viewport_thumbs.clear_failed();
                self.refresh_snapshot(last_scan);
                self.sync_viewport_thumbnails(true);
                if !self.after_scan_exec.is_empty() {
                    let cmds = std::mem::take(&mut self.after_scan_exec);
                    for (id, args) in cmds {
                        self.dispatch(event_loop, None, id, args);
                    }
                }
                if !self.queued.is_empty() {
                    let jobs = std::mem::take(&mut self.queued);
                    self.spawn_session_job(jobs);
                }
                self.mark_all_dirty();
            }
            UserEvent::ExportFinished { window, result } => {
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.export_sheet.status = Some(match result {
                        Ok(msg) => msg,
                        Err(err) => format!("Export error: {err}"),
                    });
                    win.dirty = true;
                }
            }
            UserEvent::MultiExportFinished { window, activity_id, result } => {
                let detail = match &result {
                    Ok(msg) => msg.clone(),
                    Err(err) => format!("Export error: {err}"),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.multi_export_sheet.running = false;
                    win.ui.multi_export_sheet.status = Some(detail);
                    win.dirty = true;
                }
            }
            UserEvent::ImportProgress { window, activity_id, completed, total } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.ui.import_sheet.activity_id == Some(activity_id)
                {
                    win.ui.import_sheet.completed = completed;
                    win.ui.import_sheet.total_files = total;
                    win.ui.import_sheet.status = Some(format!("Verifying SHA-256: {completed} / {total}"));
                    win.ui.import_sheet.status_is_error = false;
                    win.dirty = true;
                }
            }
            UserEvent::ImportFinished { window, activity_id, result, eject_error } => {
                self.active_import_sources.remove(&activity_id);
                let is_error = result.is_err() || eject_error.is_some();
                let detail = match &result {
                    Ok(msg) => msg.clone(),
                    Err(err) => format!("Import error: {err}"),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                self.refresh_session_views();
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.import_sheet.running = false;
                    win.ui.import_sheet.activity_id = None;
                    win.ui.import_sheet.status = Some(detail);
                    win.ui.import_sheet.status_is_error = is_error;
                    win.dirty = true;
                }
            }
            UserEvent::VolumeChanged(ev) => {
                self.gate.invalidate_card_roots_cache();
                let mut batch = vec![ev];
                for extra in self.volume_watcher.poll_events() {
                    if !batch.contains(&extra) {
                        batch.push(extra);
                    }
                }
                self.handle_volume_events(&batch);
            }
            UserEvent::VolumeEjectFinished { mount_path, activity_id, result } => {
                let label = mount_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| mount_path.display().to_string());
                match &result {
                    Ok(()) => {
                        self.update_activity(activity_id, None, format!("Ejected {label}"), Some(1.0), true);
                    }
                    Err(err) => {
                        let msg = format!("Eject {label} failed: {err}");
                        logging::error("volume", &msg);
                        self.update_activity(activity_id, None, msg.clone(), Some(1.0), true);
                        for win in self.windows.values_mut() {
                            if win.ui.import_sheet.open
                                && win.ui.import_sheet.source.as_ref().is_some_and(|s| s.starts_with(&mount_path))
                            {
                                win.ui.import_sheet.status = Some(msg.clone());
                                win.ui.import_sheet.status_is_error = true;
                                win.dirty = true;
                            }
                        }
                    }
                }
                self.refresh_session_views();
                self.refresh_snapshot(None);
                self.mark_all_dirty();
            }
            UserEvent::DuplicatesFinished { window, activity_id, result } => {
                let (groups_opt, detail) = match result {
                    Ok(groups) => {
                        let n = groups.len();
                        (Some(groups), format!("Found {n} duplicate groups"))
                    }
                    Err(err) => (None, format!("Duplicates error: {err}")),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.duplicates_sheet.scanning = false;
                    if let Some(groups) = groups_opt {
                        win.ui.duplicates_sheet.groups = groups;
                    }
                    win.ui.duplicates_sheet.status = Some(detail);
                    win.dirty = true;
                }
            }
            UserEvent::ActivityUpdate { id, title, detail, fraction, finished } => {
                self.update_activity(id, Some(title), detail, fraction, finished);
                if let Some(frac) = fraction {
                    for win in self.windows.values_mut() {
                        if win.ui.multi_export_sheet.running {
                            let total = win.ui.multi_export_sheet.total_files;
                            win.ui.multi_export_sheet.completed_files =
                                ((frac.clamp(0.0, 1.0) * total as f32).round() as usize).min(total);
                            win.dirty = true;
                        }
                    }
                }
            }
            UserEvent::ImmichStatus { window, connected, status, refresh } => {
                if refresh {
                    self.viewport_thumbs.clear_failed();
                    self.refresh_snapshot(None);
                    self.sync_viewport_thumbnails(true);
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    sw.ui.immich_settings.syncing = false;
                    if let Some(c) = connected {
                        sw.ui.immich_settings.connected = c;
                    }
                    sw.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
                    sw.ui.immich_settings.status = Some(status.clone());
                    sw.dirty = true;
                }
                if let Some(wid) = window
                    && let Some(win) = self.windows.get_mut(&wid)
                {
                    win.ui.immich_settings.syncing = false;
                    if let Some(c) = connected {
                        win.ui.immich_settings.connected = c;
                    }
                    win.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
                    win.ui.immich_settings.status = Some(status);
                    win.dirty = true;
                } else {
                    for win in self.windows.values_mut() {
                        win.ui.immich_settings.syncing = false;
                        if let Some(c) = connected {
                            win.ui.immich_settings.connected = c;
                        }
                        win.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
                        win.ui.immich_settings.status = Some(status.clone());
                        win.dirty = true;
                    }
                }
            }
            UserEvent::TeamSyncFinished { applied } => {
                self.team_sync_in_flight.store(false, Ordering::Release);
                self.refresh_session_views();
                if applied > 0 {
                    self.refresh_snapshot(None);
                } else {
                    self.mark_all_dirty();
                }
            }
            UserEvent::SnapshotReady { generation, snapshot, load_immich_remote, select_path } => {
                let was_loading_initial = self.loading_initial_snapshot;
                self.apply_ready_snapshot(generation, *snapshot, load_immich_remote, select_path);
                if was_loading_initial && self.args.open.is_empty() && !self.after_scan_exec.is_empty() {
                    let pending = std::mem::take(&mut self.after_scan_exec);
                    for (cmd, args) in pending {
                        self.dispatch(event_loop, None, cmd, args);
                    }
                }
            }
            UserEvent::RootRemoved { root_key, activity_id, removed_files, error } => {
                logging::info(
                    "library",
                    format!("root removed key={root_key} files={removed_files} error={error:?}"),
                );
                let detail = match error {
                    Some(e) => format!("Remove folder error: {e}"),
                    None => format!("Removed {removed_files} catalog entries"),
                };
                self.update_activity(activity_id, None, detail, Some(1.0), true);
                self.viewport_thumbs.refresh_known();
                self.refresh_session_views();
                self.refresh_snapshot(None);
                self.mark_all_dirty();
            }
            UserEvent::ThumbCacheCleared { ok } => {
                if ok {
                    logging::info("thumb", "cleared thumbnail cache");
                    self.viewport_thumbs.clear_cache();
                    self.last_viewport_demand_sig.clear();
                    self.seeded_edited_thumbs.clear();
                    self.latest_requested_edited_hash.clear();
                    for win in self.windows.values_mut() {
                        win.filmstrip_thumbs.clear();
                        win.layer.refresh_thumbnails();
                        win.renderer.request_frame();
                    }
                    self.refresh_snapshot(None);
                    self.sync_viewport_thumbnails(true);
                }
            }
            UserEvent::SmartAlbumCountReady { window, predicate_json, db_revision, count } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.ui.smart_album_sheet.open
                    && win.smart_album_count_sig.as_ref() == Some(&(predicate_json, db_revision))
                {
                    win.ui.smart_album_sheet.live_match_count = count;
                    win.dirty = true;
                }
            }
            UserEvent::SelectionProbeReady { window, item_key, foreign_xmp, log_profile } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.selected.and_then(|i| win.items.get(i)).is_some_and(|it| it.key == item_key)
                {
                    if win.foreign_xmp != foreign_xmp {
                        win.foreign_xmp = foreign_xmp;
                        win.dirty = true;
                    }
                    if let Some(lp) = log_profile
                        && win.log_profile != Some(lp)
                    {
                        win.log_profile = Some(lp);
                        win.dirty = true;
                    }
                }
            }
            UserEvent::ImportDiscoveryReady { window, source, summary } => {
                if self.camera_cards_ui.iter().any(|c| c.mount_path == source) {
                    self.card_media_counts.insert(source.clone(), summary.total_files);
                    for card in &mut self.camera_cards_ui {
                        if card.mount_path == source {
                            card.media_count = summary.total_files;
                        }
                    }
                    self.mark_all_dirty();
                }
                if let Some(win) = self.windows.get_mut(&window)
                    && win.ui.import_sheet.source.as_ref() == Some(&source)
                {
                    win.ui.import_sheet.discovered_count = summary.total_files;
                    win.ui.import_sheet.discovered_groups = summary.groups;
                    win.ui.import_sheet.already_imported_count = summary.already_imported_files;
                    win.ui.import_sheet.total_files = if win.ui.import_sheet.skip_duplicates {
                        summary.outstanding_files
                    } else {
                        summary.total_files
                    };
                    win.ui.import_sheet.status = None;
                    win.ui.import_sheet.status_is_error = false;
                    win.dirty = true;
                }
            }
            UserEvent::RelinkFinished { window, activity_id, folder, relinked, missing_left, error } => {
                let status = match error {
                    Some(e) => format!("Relink error: {e}"),
                    None => format!("Relinked {relinked} files ({missing_left} remaining)"),
                };
                self.update_activity(activity_id, None, status.clone(), Some(1.0), true);
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.relink_sheet.open = true;
                    win.ui.relink_sheet.search_folder = Some(folder);
                    win.ui.relink_sheet.matched_count = relinked;
                    win.ui.relink_sheet.missing_count = missing_left;
                    win.ui.relink_sheet.status = Some(status);
                    win.dirty = true;
                }
            }
            UserEvent::CaptureOneInspected { window, catalog_path, result } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.ui.capture_one_sheet.catalog_path.as_ref() == Some(&catalog_path)
                {
                    match result {
                        Ok(insp) => {
                            win.ui.capture_one_sheet.folder_mappings = insp.mappings;
                            win.ui.capture_one_sheet.status = Some(format!(
                                "Catalog: {} images, {} collections",
                                insp.total_images, insp.collection_count
                            ));
                        }
                        Err(e) => {
                            win.ui.capture_one_sheet.folder_mappings.clear();
                            win.ui.capture_one_sheet.status = Some(format!("Catalog error: {e}"));
                        }
                    }
                    win.dirty = true;
                }
            }
            UserEvent::CaptureOneImported { window, activity_id, result } => {
                let status = match &result {
                    Ok(rep) => format!(
                        "Matched {} images · {} ratings, {} albums, {} keywords",
                        rep.matched_images,
                        rep.ratings_applied,
                        rep.albums_created + rep.albums_updated,
                        rep.keyword_links_added
                    ),
                    Err(e) => format!("Capture One import error: {e}"),
                };
                self.update_activity(activity_id, None, status.clone(), Some(1.0), true);
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    if let Ok(rep) = result {
                        win.ui.capture_one_sheet.imported_items = rep.matched_images;
                        win.ui.capture_one_sheet.imported_recipes = rep.ratings_applied;
                    }
                    win.ui.capture_one_sheet.status = Some(status);
                    win.dirty = true;
                }
            }
            UserEvent::TrashFinished { window, activity_id, trashed, duplicates_sheet, error } => {
                let detail = match error {
                    Some(e) if trashed == 0 => format!("Trash error: {e}"),
                    Some(e) => format!("Moved {trashed} item(s) to Trash ({e})"),
                    None => format!("Moved {trashed} item(s) to Trash"),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                self.refresh_session_views();
                self.refresh_snapshot(None);
                if duplicates_sheet
                    && let Some(wid) = window
                    && let Some(win) = self.windows.get_mut(&wid)
                {
                    win.ui.duplicates_sheet.selected_trash_keys.clear();
                    win.ui.duplicates_sheet.status = Some(detail);
                    win.dirty = true;
                }
            }
            UserEvent::PutBackFinished { activity_id, restored, error } => {
                let detail = match error {
                    Some(e) => format!("Put Back error: {e}"),
                    None => format!("Restored {restored} file(s) from Trash"),
                };
                self.update_activity(activity_id, None, detail, Some(1.0), true);
                self.refresh_session_views();
                self.refresh_snapshot(None);
            }
            UserEvent::ImmichMappingsDiscovered { window, discovered } => {
                let found = discovered.len();
                if let Some(win) = self.windows.get_mut(&window) {
                    for pair in &discovered {
                        if !win.ui.immich_settings.path_mappings.contains(pair) {
                            win.ui.immich_settings.path_mappings.push(pair.clone());
                        }
                    }
                    win.ui.immich_settings.status = Some(format!("Discovered {found} local mount mappings"));
                    win.dirty = true;
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    for pair in discovered {
                        if !sw.ui.immich_settings.path_mappings.contains(&pair) {
                            sw.ui.immich_settings.path_mappings.push(pair);
                        }
                    }
                    sw.ui.immich_settings.status = Some(format!("Discovered {found} local mount mappings"));
                    sw.dirty = true;
                }
            }
            UserEvent::ImmichPublishFinished { window, activity_id, published, last_err } => {
                let status = match last_err {
                    Some(e) if published == 0 => format!("Publish error: {e}"),
                    _ => format!("Published {published} __edit renders"),
                };
                self.update_activity(activity_id, None, status.clone(), Some(1.0), true);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.immich_settings.status = Some(status.clone());
                    win.dirty = true;
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    sw.ui.immich_settings.status = Some(status);
                    sw.dirty = true;
                }
            }
            UserEvent::LutExportFinished { window, status } => {
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.export_lut_sheet.status = Some(status);
                    win.dirty = true;
                }
            }
            UserEvent::DevelopComputeFinished {
                window,
                item_key,
                recipe,
                external_masks,
                face_count,
                clear_foreign_xmp,
            } => {
                let lib = Arc::clone(&self.library);
                let mut should_refresh = false;
                if let Some(win) = self.windows.get_mut(&window)
                    && win.selected.and_then(|i| win.items.get(i)).is_some_and(|it| it.key == item_key)
                {
                    if clear_foreign_xmp {
                        win.foreign_xmp = None;
                        should_refresh = true;
                    }
                    if let Some(fc) = face_count {
                        win.has_faces = fc > 0;
                        win.detected_face_count = fc;
                    }
                    if let Some(ext) = external_masks {
                        let mut changed = false;
                        if let Some(m) = ext.subject {
                            win.external_masks.subject = Some(m);
                            changed = true;
                        }
                        if let Some(m) = ext.people {
                            win.external_masks.people = Some(m);
                            changed = true;
                        }
                        for (region, m) in ext.faces {
                            win.external_masks.faces.insert(region, m);
                            changed = true;
                        }
                        for (sel, m) in ext.selections {
                            if let Some(existing) = win.external_masks.selections.iter_mut().find(|(s, _)| *s == sel) {
                                existing.1 = m;
                            } else {
                                win.external_masks.selections.push((sel, m));
                            }
                            changed = true;
                        }
                        if changed {
                            win.viewer.set_external_masks(Some(Arc::new(win.external_masks.clone())));
                        }
                    }
                    if let Some(next) = recipe {
                        win.commit_recipe(&lib, *next);
                    }
                    win.dirty = true;
                }
                if should_refresh {
                    self.refresh_snapshot(None);
                }
            }
            UserEvent::LookReferenceReady { window, name, profile } => {
                if let Some(win) = self.windows.get_mut(&window) {
                    win.active_look_profile = Some((name, profile));
                    win.dirty = true;
                }
            }
            UserEvent::PortraitFacesReady { window, item_key, face_count, faces } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.selected.and_then(|i| win.items.get(i)).is_some_and(|it| it.key == item_key)
                {
                    win.has_faces = face_count > 0;
                    win.detected_face_count = face_count;
                    for (region, m) in faces {
                        win.external_masks.faces.insert(region, m);
                    }
                    if !win.external_masks.faces.is_empty() {
                        win.viewer.set_external_masks(Some(Arc::new(win.external_masks.clone())));
                    }
                    win.dirty = true;
                }
            }
            UserEvent::ProjectOpened { path, result } => {
                if let Err(e) = result {
                    logging::error("project", format!("open_project {} failed: {e}", path.display()));
                    let (aid, _) = self.begin_activity("Open Project", format!("{}: {e}", path.display()), false);
                    self.update_activity(aid, None, format!("{}: {e}", path.display()), Some(1.0), true);
                } else {
                    for win in self.windows.values_mut() {
                        let tab = win.tab_mut();
                        tab.scope = SidebarScope::AllMedia;
                        tab.multi_scopes.clear();
                        tab.viewing = false;
                        win.last_scope_anchor = SidebarScope::AllMedia;
                    }
                    self.refresh_session_views();
                    self.refresh_snapshot(None);
                    self.prefs.recent_projects = self.recent_projects.clone();
                    self.save_prefs_from_focused(true);
                    let all_roots = self.library.roots().unwrap_or_default();
                    let mounted_root_keys: Vec<i64> = all_roots
                        .iter()
                        .filter(|r| {
                            let rp = PathBuf::from(&r.path);
                            let in_proj = self.active_project.as_ref().is_none_or(|p| {
                                p.roots.iter().any(|pr| pr == &rp)
                            });
                            in_proj && rp.is_dir()
                        })
                        .map(|r| r.key)
                        .collect();
                    if let Some(proj) = self.active_project.as_ref() {
                        logging::info(
                            "project",
                            format!(
                                "opened project={} roots={} mounted_scan_roots={} member_keys={}",
                                path.display(),
                                proj.roots.len(),
                                mounted_root_keys.len(),
                                proj.member_file_keys.len(),
                            ),
                        );
                    }
                    if !mounted_root_keys.is_empty() {
                        self.spawn_project_roots_scan(mounted_root_keys);
                    }
                    self.mark_all_dirty();
                }
            }
            UserEvent::CatalogFilesRemoved { window, activity_id, keys, error } => {
                let count = keys.len();
                let status = match &error {
                    None => format!("Removed {count} files from the library (files on disk untouched)"),
                    Some(e) => format!("Remove error: {e}"),
                };
                self.update_activity(activity_id, None, status.clone(), Some(1.0), true);
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    if error.is_none() {
                        let removed: HashSet<i64> = keys.into_iter().collect();
                        for g in &mut win.ui.duplicates_sheet.groups {
                            g.members.retain(|m| !removed.contains(&m.key));
                        }
                        win.ui.duplicates_sheet.groups.retain(|g| g.members.len() > 1);
                        win.ui.duplicates_sheet.selected_trash_keys.retain(|k| !removed.contains(k));
                    }
                    win.ui.duplicates_sheet.status = Some(status);
                    win.dirty = true;
                }
            }
            UserEvent::TeamActionFinished => {
                self.refresh_session_views();
                self.refresh_snapshot(None);
                self.mark_all_dirty();
            }
            UserEvent::RootScanFinished { root_keys, stats, select_path } => {
                for root_key in &root_keys {
                    self.scanning_roots.remove(root_key);
                }
                self.viewport_thumbs.clear_failed();
                self.refresh_snapshot_selecting(stats, select_path);
                self.sync_viewport_thumbnails(true);
                if !self.queued.is_empty() {
                    let jobs = std::mem::take(&mut self.queued);
                    self.spawn_session_job(jobs);
                }
                self.mark_all_dirty();
            }
            UserEvent::EditedThumbReady { file_key, recipe_hash, jpeg, rgba, histogram } => {
                if self
                    .latest_requested_edited_hash
                    .get(&file_key)
                    .is_some_and(|latest| latest != &recipe_hash)
                {
                    return;
                }
                if jpeg.is_some() {
                    self.seeded_edited_thumbs.insert(file_key, recipe_hash.clone());
                } else {
                    self.seeded_edited_thumbs.remove(&file_key);
                }
                for win in self.windows.values_mut() {
                    let store = win.layer.edited_thumbs();
                    match &jpeg {
                        Some(bytes) => store.insert(file_key, bytes.clone()),
                        None => {
                            store.remove(file_key);
                        }
                    }
                    win.layer.invalidate_thumb_ids(&[file_key]);

                    // Keep cached Viewer filmstrip thumbnails synchronized with live edits
                    // directly from worker RGBA (zero main-thread JPEG decode).
                    if win.filmstrip_thumbs.contains(file_key) {
                        match &rgba {
                            Some((w, h, pixels)) => {
                                win.filmstrip_thumbs.update_rgba(&win.ctx, file_key, *w, *h, pixels);
                            }
                            None => {
                                win.filmstrip_thumbs.invalidate(file_key);
                            }
                        }
                    } else if rgba.is_some() {
                        win.filmstrip_thumbs.clear_missing_for(&[file_key]);
                    }

                    if histogram.is_some()
                        && win
                            .pending_grid_hist_sig
                            .as_ref()
                            .is_some_and(|(k, h)| *k == file_key && h == &recipe_hash)
                    {
                        win.pending_grid_hist_sig = None;
                    }

                    // Live Navigator texture for the selected item directly from worker RGBA.
                    let is_selected = win.selected.and_then(|i| win.items.get(i)).is_some_and(|it| it.key == file_key);
                    if is_selected {
                        match &rgba {
                            Some((w, h, pixels)) => {
                                let color = egui::ColorImage::from_rgba_unmultiplied(
                                    [*w as usize, *h as usize],
                                    pixels,
                                );
                                let handle = win.ctx.load_texture(
                                    format!("edited-preview-{file_key}"),
                                    color,
                                    egui::TextureOptions::LINEAR,
                                );
                                win.edited_preview_tex = Some((file_key, handle, [*w, *h]));
                            }
                            None => {
                                if win.edited_preview_tex.as_ref().is_some_and(|(k, _, _)| *k == file_key) {
                                    win.edited_preview_tex = None;
                                }
                            }
                        }
                        // When no GPU Viewer owns the selected item, publish the CPU histogram.
                        if let Some(h) = &histogram
                            && !win.uses_gpu_viewer_for_selected()
                        {
                            win.layer.histogram_slot().set(Some(Arc::clone(h)));
                            win.last_grid_hist_sig = Some((file_key, recipe_hash.clone()));
                        }
                    }
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }
            UserEvent::LookPreviewsReady => {
                for win in self.windows.values_mut() {
                    win.dirty = true;
                }
            }
            UserEvent::VideoOpenReady { window, generation, item_key, path, reachable } => {
                if let Some(win) = self.windows.get_mut(&window) {
                    win.finish_video_open(generation, item_key, &path, reachable);
                }
            }
            UserEvent::AlbumCreated { window, album_key } => {
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.tab_mut().scope = SidebarScope::Album(album_key);
                    win.tab_mut().multi_scopes.clear();
                    win.sync_items(&self.snapshot);
                }
            }
            UserEvent::SmartAlbumSaved { window, smart_album_key } => {
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.smart_album_sheet.open = false;
                    win.tab_mut().scope = SidebarScope::SmartAlbum(smart_album_key);
                    win.tab_mut().multi_scopes.clear();
                    win.sync_items(&self.snapshot);
                }
            }
            UserEvent::VirtualCopyCreated { window, file_key, copy_id, copy_number, recipe } => {
                let vc_key = crate::workspace::synthetic_virtual_copy_key(file_key, &copy_id, copy_number);
                if !recipe.is_identity() {
                    self.schedule_edited_thumb_for_item(vc_key, *recipe);
                }
                if let Some(win) = self.windows.get_mut(&window) {
                    win.tab_mut().selected_key = Some(vc_key);
                    win.active_copy_id = Some(copy_id);
                    win.selected_meta = None;
                    win.ui.push_toast(self.tr.t("toast-created-virtual-copy"));
                    win.dirty = true;
                }
                self.refresh_snapshot(None);
            }
            UserEvent::ImmichConfigSaved {
                window,
                server_url,
                publish_edits,
                edits_root,
                path_mappings,
                has_saved_key,
                result,
            } => {
                let saved_ok = result.is_ok();
                let status_msg = match result {
                    Ok(()) => "Saved Immich configuration".to_owned(),
                    Err(e) => format!("Immich save error: {e}"),
                };
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.immich_settings.server_url = server_url.clone();
                    win.ui.immich_settings.publish_edits = publish_edits;
                    win.ui.immich_settings.edits_root = edits_root.clone();
                    win.ui.immich_settings.path_mappings = path_mappings.clone();
                    win.ui.immich_settings.api_key_draft.clear();
                    win.ui.immich_settings.has_saved_key = has_saved_key;
                    win.ui.immich_settings.status = Some(status_msg.clone());
                    win.dirty = true;
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    sw.ui.immich_settings.server_url = server_url.clone();
                    sw.ui.immich_settings.publish_edits = publish_edits;
                    sw.ui.immich_settings.edits_root = edits_root;
                    sw.ui.immich_settings.path_mappings = path_mappings;
                    sw.ui.immich_settings.api_key_draft.clear();
                    sw.ui.immich_settings.has_saved_key = has_saved_key;
                    sw.ui.immich_settings.status = Some(status_msg);
                    sw.dirty = true;
                }
                self.refresh_snapshot(None);
                if saved_ok && !server_url.trim().is_empty() && has_saved_key {
                    self.spawn_immich_sync(Some(window), "save");
                }
            }
            UserEvent::ReferenceLooksUpdated => {
                self.refresh_session_views();
                self.mark_all_dirty();
            }
            UserEvent::StyleImported => {
                self.refresh_snapshot(None);
                self.mark_all_dirty();
            }
            UserEvent::WholeFolderIncluded { root_key } => {
                self.spawn_root_rescan(root_key, None);
            }
            UserEvent::OpenFiles(paths) => {
                let focused = self.focused;
                self.handle_opened_paths(focused, paths);
            }
            UserEvent::PowerStateChanged => {
                self.refresh_power_state();
            }
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Enqueue any last committed XMP develop edit before draining the workers.
        self.flush_pending_xmp_edits();
        // Queued SQLite, XMP, and prefs writes must land before exit.
        if !self.db_writer.flush(Duration::from_secs(5)) {
            logging::info("app", "db writer did not drain within 5 s at exit");
        }
        if !self.xmp_writer.flush(Duration::from_secs(3)) {
            logging::info("app", "xmp writer did not drain within 3 s at exit");
        }
        if !self.prefs_writer.flush(Duration::from_secs(2)) {
            logging::info("app", "prefs writer did not drain within 2 s at exit");
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if !self.pending_drops.is_empty() {
            let drops = std::mem::take(&mut self.pending_drops);
            self.handle_dropped_paths(drops);
        }
        self.flush_pending_xmp_edits();
        let dirty_thumb_wins: Vec<WindowId> = self
            .windows
            .iter_mut()
            .filter_map(|(&wid, win)| {
                if win.edited_thumb_dirty {
                    win.edited_thumb_dirty = false;
                    Some(wid)
                } else {
                    None
                }
            })
            .collect();
        for wid in dirty_thumb_wins {
            self.schedule_edited_thumb_for_window(wid);
        }
        let now = Instant::now();

        // Drain any buffered OS mount/unmount notifications (primary path is immediate
        // `UserEvent::VolumeChanged` pushed from `VolumeWatcher::start_with_wakeup`).
        if now.duration_since(self.last_volume_poll) >= Duration::from_secs(2) {
            self.last_volume_poll = now;
            let events = self.volume_watcher.poll_events();
            if !events.is_empty() {
                self.handle_volume_events(&events);
            }
        }

        // Refresh OS Battery Saver / Low Power Mode periodically while active (updates Windows/Linux live too).
        if now.duration_since(self.last_power_check) >= Duration::from_secs(5) {
            self.refresh_power_state();
        }

        // Live Team editing presence when focused window's active selection changes (off main thread).
        if self.snapshot.team_status.connected {
            let active_item_key = self
                .focused
                .and_then(|fid| self.windows.get(&fid))
                .and_then(|w| w.selected.and_then(|i| w.items.get(i)).map(|it| it.key));
            if active_item_key != self.last_team_presence_key {
                self.last_team_presence_key = active_item_key;
                let presence_items = active_item_key
                    .and_then(|k| self.build_team_presence_item(k))
                    .into_iter()
                    .collect::<Vec<_>>();
                let team_sync = Arc::clone(&self.team_sync);
                let _ = std::thread::Builder::new().name("mirume-team-presence".into()).spawn(move || {
                    if let Ok(mut ts) = team_sync.try_lock() {
                        let _ = ts.set_editing(presence_items);
                    }
                });
            }
        } else if self.last_team_presence_key.is_some() {
            self.last_team_presence_key = None;
        }

        // Non-blocking 10s background TeamSync when connected to a `.mirume-team` folder.
        if self.snapshot.team_status.connected
            && now.duration_since(self.last_team_sync) >= Duration::from_secs(10)
            && !self.busy.load(Ordering::Acquire)
            && !self.team_sync_in_flight.swap(true, Ordering::AcqRel)
        {
            self.last_team_sync = now;
            let team_sync = Arc::clone(&self.team_sync);
            let proxy = self.proxy.clone();
            let flag = Arc::clone(&self.team_sync_in_flight);
            let spawned = std::thread::Builder::new().name("mirume-team-tick".into()).spawn(move || {
                let applied = if let Ok(mut ts) = team_sync.try_lock() {
                    ts.sync().last_applied
                } else {
                    0
                };
                let _ = proxy.send_event(UserEvent::TeamSyncFinished { applied });
            });
            if spawned.is_err() {
                flag.store(false, Ordering::Release);
            }
        }

        // `.mirume` project lock heartbeat (Swift `ProjectLock` refreshes every 60 s, off main thread).
        if self.active_project.is_some()
            && now.duration_since(self.last_project_lock_refresh) >= Duration::from_secs(60)
        {
            self.last_project_lock_refresh = now;
            let session = Arc::clone(&self.session);
            let _ = std::thread::Builder::new().name("mirume-project-lock".into()).spawn(move || {
                if let Ok(mut s) = session.try_lock() {
                    let _ = s.refresh_project_lock();
                }
            });
        }

        // Non-blocking 15-minute Immich mirror sync, checked once a minute without locking
        // `Session` or touching macOS Keychain on the main thread.
        if now.duration_since(self.last_immich_due_check) >= Duration::from_secs(60)
            && !self.busy.load(Ordering::Acquire)
            && !self.immich_sync_in_flight.load(Ordering::Acquire)
        {
            self.last_immich_due_check = now;
            let now_secs = mirume_db::now();
            let due = primary_immich_account(&self.library).is_some_and(|acc| {
                !acc.server_url.trim().is_empty()
                    && acc
                        .last_sync_at
                        .is_none_or(|last| (now_secs - last) >= mirume_immich::DEFAULT_SYNC_INTERVAL_SECS as f64)
            });
            if due {
                self.spawn_immich_sync(None, "auto");
            }
        }

        self.tick_bench(event_loop);

        let mut wake: Option<Instant> = self.bench.as_ref().map(|b| if b.recording { b.end_at } else { b.record_at });
        if self.snapshot.team_status.connected {
            let next_team = self.last_team_sync + Duration::from_secs(10);
            wake = Some(wake.map_or(next_team, |w| w.min(next_team)));
        }
        if let Some(due) = self.run_due_own_write_reload(now) {
            wake = Some(wake.map_or(due, |w| w.min(due)));
        }
        for win in self.windows.values_mut() {
            if win.video_player.is_some() {
                win.sync_frame_rate(self.battery_saver);
            }
            #[cfg(target_os = "macos")]
            if win.ui.hovered_files > 0 {
                let prev = win.last_drag_cursor_pts;
                if win.update_drag_cursor_from_macos() != prev {
                    win.dirty = true;
                }
                let drag_wake = now + Duration::from_millis(33);
                wake = Some(wake.map_or(drag_wake, |w| w.min(drag_wake)));
            }
            let hist_ptr = win.layer.histogram_slot().latest().map_or(0, |h| Arc::as_ptr(&h) as usize);
            if hist_ptr != win.last_histogram_ptr {
                win.dirty = true;
            }
            if win.layer.active_viewer_image_size() != win.last_viewer_image_size {
                win.dirty = true;
            }

            let presents = win.renderer.presents();
            let (t, p) = win.fps_window;
            if now.duration_since(t) >= Duration::from_millis(500) {
                let fps = (presents - p) as f32 / now.duration_since(t).as_secs_f32();
                let shown = (fps >= 10.0).then_some(fps);
                if shown.map(|v| v.round()) != win.fps.map(|v| v.round()) {
                    win.fps = shown;
                    win.dirty = true;
                }
                win.fps_window = (now, presents);
            }
            if let Some(due) = win.filter_sync_due {
                if now >= due {
                    win.sync_items(&self.snapshot);
                } else {
                    wake = Some(wake.map_or(due, |w| w.min(due)));
                }
            }
            if win.next_repaint.is_some_and(|t| now >= t)
                || win.viewer.is_animating()
                || win.grid.is_animating()
                || win.extra_grids.values().any(|g| g.grid.is_animating())
                || win.extra_viewers.values().any(|v| v.viewer.is_animating())
            {
                win.dirty = true;
            }
            if win.dirty {
                if win.renderer.presented_ticket() >= win.last_ticket {
                    win.window.request_redraw();
                } else {
                    win.want_present.store(true, Ordering::Release);
                    if win.renderer.presented_ticket() >= win.last_ticket {
                        win.want_present.store(false, Ordering::Release);
                        win.window.request_redraw();
                    }
                }
            } else if let Some(t) = win.next_repaint {
                wake = Some(wake.map_or(t, |w| w.min(t)));
            }
            if win.fps.is_some() || self.settings.animate {
                let t = win.fps_window.0 + Duration::from_millis(500);
                wake = Some(wake.map_or(t, |w| w.min(t)));
            }
        }
        if let Some(sw) = self.settings_window.as_mut() {
            if sw.next_repaint.is_some_and(|t| now >= t) {
                sw.dirty = true;
            }
            if sw.dirty {
                if sw.renderer.presented_ticket() >= sw.last_ticket {
                    sw.window.request_redraw();
                } else {
                    sw.want_present.store(true, Ordering::Release);
                    if sw.renderer.presented_ticket() >= sw.last_ticket {
                        sw.want_present.store(false, Ordering::Release);
                        sw.window.request_redraw();
                    }
                }
            } else if let Some(t) = sw.next_repaint {
                wake = Some(wake.map_or(t, |w| w.min(t)));
            }
        }
        self.save_prefs_from_focused(false);
        event_loop.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}

/// Forwards post-commit DB batches to the event loop, coalescing bursts with
/// backpressure (`pending`) so slow refreshes never pile up in the main event
/// queue, and suppressing mid-sync `immich_*` churn while `immich_sync_in_flight`
/// is active or chunked root deletions are running (`removing_roots_count > 0`).
fn spawn_db_watcher(
    library: &Library,
    proxy: EventLoopProxy<UserEvent>,
    pending: Arc<AtomicBool>,
    immich_sync_in_flight: Arc<AtomicBool>,
    removing_roots_count: Arc<std::sync::atomic::AtomicUsize>,
) {
    let rx = library.subscribe_tables();
    let _ = std::thread::Builder::new().name("mirume-db-watch".into()).spawn(move || {
        while let Ok(first) = rx.recv() {
            let mut non_immich_touched = first.tables.iter().any(|t| !t.starts_with("immich_"));
            let mut only_own = first.tables.iter().all(|t| OWN_WRITE_TABLES.contains(&t.as_str()));
            let deadline = Instant::now() + Duration::from_millis(180);
            while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(rem) {
                    Ok(batch) => {
                        if !non_immich_touched && batch.tables.iter().any(|t| !t.starts_with("immich_")) {
                            non_immich_touched = true;
                        }
                        only_own &= batch.tables.iter().all(|t| OWN_WRITE_TABLES.contains(&t.as_str()));
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            if removing_roots_count.load(Ordering::Acquire) > 0 {
                continue;
            }
            if !non_immich_touched && immich_sync_in_flight.load(Ordering::Acquire) {
                continue;
            }
            // Our own culling and edit writes are patched into memory already; the app reloads
            // once after the burst (`OWN_WRITE_RELOAD_DELAY`) instead of after every write.
            let own_recent =
                unix_millis().saturating_sub(OWN_WRITE_AT.load(Ordering::Acquire)) < OWN_WRITE_WINDOW_MS;
            if only_own && own_recent {
                if proxy.send_event(UserEvent::OwnWritesCommitted).is_err() {
                    return;
                }
                continue;
            }
            if !pending.swap(true, Ordering::AcqRel) && proxy.send_event(UserEvent::DbChanged).is_err() {
                return;
            }
        }
    });
}

fn main() {
    let started = Instant::now();
    let log_path = logging::init();
    let args = Args::parse();
    logging::info(
        "app",
        format!(
            "startup release_bundle={} memory={} open_args={} log={}",
            storage::is_release_channel_bundle(),
            args.memory,
            args.open.len(),
            log_path.display()
        ),
    );
    trace(started, "main");
    let gpu_init = std::thread::Builder::new().name("mirume-gpu-init".into()).spawn(GpuContext::new_headless).ok();
    #[cfg(target_os = "macos")]
    let fonts_init = std::thread::Builder::new()
        .name("mirume-fonts-init".into())
        .spawn(|| {
            let f = mac::system_fonts();
            (f.proportional, f.monospace)
        })
        .ok();
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(e) => e,
        Err(e) => {
            logging::error("app", format!("event loop build failed: {e}"));
            std::process::exit(1);
        }
    };
    trace(started, "event loop");
    let proxy = event_loop.create_proxy();
    let gate = Arc::new(WriteGate::new());
    let fs: Arc<dyn SourceFs> = Arc::new(LocalFs);
    let (library, thumbs, thumbs_path) = storage::open_storage(args.library.as_deref(), args.memory, &gate);
    logging::info(
        "app",
        format!(
            "storage ready library={} thumbs={}",
            library.path().map_or_else(|| "<in-memory>".to_owned(), |p| p.display().to_string()),
            thumbs_path.as_ref().map_or_else(|| "<in-memory>".to_owned(), |p| p.display().to_string())
        ),
    );
    let immich_sync_in_flight = Arc::new(AtomicBool::new(false));
    let db_changed_pending = Arc::new(AtomicBool::new(false));
    let removing_roots = Arc::new(Mutex::new(HashSet::<i64>::new()));
    let removing_roots_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    spawn_db_watcher(
        &library,
        proxy.clone(),
        Arc::clone(&db_changed_pending),
        Arc::clone(&immich_sync_in_flight),
        Arc::clone(&removing_roots_count),
    );
    let prefs_path = if args.memory { None } else { UiPrefs::path_for_library(library.path()) };
    let prefs = UiPrefs::load(prefs_path.as_deref());
    let recent_projects = prefs.recent_projects.clone();
    let mut session_inner = Session::with_shared_no_items(
        Arc::clone(&fs),
        Arc::clone(&gate),
        Arc::clone(&library),
        Arc::clone(&thumbs),
    );
    session_inner.set_recent_projects(recent_projects.clone());
    let film_luts_ui = build_film_lut_ui_list(&session_inner);
    let film_lut_notes = build_film_lut_notes(&session_inner);
    let session_handles = session_inner.handles();
    let team_sync = Arc::new(Mutex::new(session_handles.make_team_sync()));
    let reference_looks_ui = build_reference_look_ui_list_from_handles(&session_handles);
    let camera_cards_ui = build_camera_cards_ui_from_handles(&session_handles);
    let bundled_luts = session_inner.film_lut_registry().cloned();
    let session_cancel = session_inner.cancel_handle();
    let scheduler = session_inner.scheduler_arc();
    let immich_secrets = Arc::clone(session_inner.immich_secret_store());
    let session = Arc::new(Mutex::new(session_inner));

    // Fast <1 ms root lookup: protect every known source root via WriteGate
    // immediately without blocking window creation on a full 100k+ item snapshot.
    let initial_roots = library.roots().unwrap_or_default();
    for root in &initial_roots {
        let _ = gate.protect(Path::new(&root.path));
    }
    let has_persisted_data = !initial_roots.is_empty() || primary_immich_account(&library).is_some();
    let loading_initial_snapshot = has_persisted_data && !args.test_image;
    let snapshot = LibrarySnapshot::default();
    let immich_remote_assets: Arc<RwLock<HashMap<i64, String>>> = Arc::new(RwLock::new(HashMap::new()));
    let immich_client_cache: ImmichClientCache = Arc::new(Mutex::new(None));
    let preview_discovery_cache = Arc::new(PreviewDiscoveryCache::new());

    let hook_lib = Arc::clone(&library);
    let hook_fs = Arc::clone(&fs);
    let hook_secrets = Arc::clone(&immich_secrets);
    let hook_remote = Arc::clone(&immich_remote_assets);
    let hook_client_cache = Arc::clone(&immich_client_cache);
    let hook_preview_cache = Arc::clone(&preview_discovery_cache);
    let hook_hits = Arc::new(AtomicU64::new(0));
    let hook_errs = Arc::new(AtomicU64::new(0));
    let thumb_err_count = Arc::new(AtomicU64::new(0));

    let vp_hooks = ViewportThumbHooks {
        preview_override: Some(Arc::new(move |job: &ThumbJob| -> Option<Vec<u8>> {
            let (account_id, asset_id) = if job.key < 0 {
                let aid = hook_remote.read().unwrap_or_else(|e| e.into_inner()).get(&job.key).cloned()?;
                let acc = hook_lib.immich_asset(&aid).ok().flatten().map(|a| a.account_id)?;
                (acc, aid)
            } else {
                let rec = hook_lib.immich_asset_for_file_key(job.key).ok().flatten()?;
                (rec.account_id, rec.asset_id)
            };

            let client: Option<Arc<ImmichClient>> = {
                let mut guard = hook_client_cache.lock().unwrap_or_else(|e| e.into_inner());
                let acc_url = hook_lib
                    .immich_accounts()
                    .ok()
                    .and_then(|v| v.into_iter().find(|a| a.id == account_id))
                    .map(|a| a.server_url);
                match (guard.as_ref(), acc_url.as_deref()) {
                    (Some((cid, curl, c)), Some(url)) if cid == &account_id && curl == url => Some(Arc::clone(c)),
                    (_, Some(url)) if !url.trim().is_empty() => {
                        match lookup_immich_api_key(&*hook_secrets, &hook_lib, &account_id, url).ok().flatten() {
                            Some(key) => {
                                let thumb_cfg = ImmichClientConfig {
                                    connect_timeout: Duration::from_secs(5),
                                    request_timeout: Duration::from_secs(12),
                                };
                                match ImmichClient::with_config(url, key, thumb_cfg) {
                                    Ok(c) => {
                                        let arc = Arc::new(c);
                                        *guard = Some((account_id.clone(), url.to_owned(), Arc::clone(&arc)));
                                        Some(arc)
                                    }
                                    Err(e) => {
                                        let n = hook_errs.fetch_add(1, Ordering::Relaxed) + 1;
                                        if n <= 10 || n.is_multiple_of(50) {
                                            logging::warn("immich-thumb", format!("client build failed ({n}): {e}"));
                                        }
                                        None
                                    }
                                }
                            }
                            None => None,
                        }
                    }
                    _ => None,
                }
            };

            let resolver = ImmichPreviewResolver::with_shared_cache(
                &hook_lib,
                &*hook_fs,
                Arc::clone(&hook_preview_cache),
            );
            match resolver.resolve_preview(&asset_id, client.as_deref(), None, None) {
                Ok(preview) => {
                    let n = hook_hits.fetch_add(1, Ordering::Relaxed) + 1;
                    if n <= 5 || n.is_multiple_of(200) {
                        let origin = match &preview.origin {
                            PreviewOrigin::ThumbCache => "cache",
                            PreviewOrigin::MountedNas(_) => "nas",
                            PreviewOrigin::ServerHttp => "http",
                        };
                        let short_id: String = asset_id.chars().take(8).collect();
                        logging::info(
                            "immich-thumb",
                            format!(
                                "resolved preview #{n} key={} asset={short_id} origin={origin} mime={} bytes={}",
                                job.key,
                                preview.content_type,
                                preview.bytes.len()
                            ),
                        );
                    }
                    Some(preview.bytes)
                }
                Err(e) => {
                    let n = hook_errs.fetch_add(1, Ordering::Relaxed) + 1;
                    if n <= 15 || n.is_multiple_of(50) {
                        let short_id: String = asset_id.chars().take(8).collect();
                        logging::warn(
                            "immich-thumb",
                            format!(
                                "preview resolve failed (#{n}) key={} asset={short_id}: {e}",
                                job.key,
                            ),
                        );
                    }
                    None
                }
            }
        })),
        on_error: Some(Arc::new(move |msg: &str| {
            let n = thumb_err_count.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 20 || n.is_multiple_of(50) {
                logging::warn("thumb", format!("#{n} {msg}"));
            }
        })),
    };

    let vp_proxy = proxy.clone();
    let vp_generated_total = Arc::new(AtomicU64::new(0));
    let viewport_thumbs = ViewportThumbService::spawn_with_hooks(
        Arc::clone(&fs),
        scheduler,
        Arc::clone(&thumbs),
        ThumbOptions::default(),
        vp_hooks,
        move |upd| {
            let batch = upd.generated.len() as u64;
            let total = if batch > 0 {
                vp_generated_total.fetch_add(batch, Ordering::Relaxed) + batch
            } else {
                vp_generated_total.load(Ordering::Relaxed)
            };
            if (batch > 0 && upd.progress.is_none()) || (batch > 0 && (total / 50) != (total - batch) / 50) {
                logging::info(
                    "thumb",
                    format!(
                        "viewport batch +{batch} (session_total={total}, progress={:?})",
                        upd.progress
                    ),
                );
            }
            let _ = vp_proxy.send_event(UserEvent::ViewportThumbnails(upd));
        },
    );

    // Persistent user `.cube` LUTs live next to `library.sqlite` (skipped in `--memory` mode).
    let user_luts_base_dir = if args.memory { None } else { library.path().and_then(Path::parent).map(PathBuf::from) };
    let custom_luts = Arc::new(SharedLutResolver::default());
    let user_luts_ui = load_persisted_user_luts(user_luts_base_dir.as_deref(), &gate, &custom_luts);
    let lut_resolver = Arc::new(CombinedLutResolver::new(bundled_luts, Arc::clone(&custom_luts)));
    let ai_cache = Arc::new(
        thumbs_path
            .as_deref()
            .and_then(|p| AiMaskCache::open(p, &gate).ok())
            .unwrap_or_else(|| AiMaskCache::open_in_memory().expect("in-memory AiMaskCache")),
    );
    let live_thumb_worker = LiveThumbPreviewWorker::spawn(Arc::clone(&thumbs), proxy.clone());
    let edited_thumb_pool = EditedThumbPool::spawn(Arc::clone(&thumbs), proxy.clone());
    let snapshot_worker = SnapshotWorker::spawn(Arc::clone(&library), Arc::clone(&thumbs), proxy.clone());
    let db_writer = DbWriter::spawn(Arc::clone(&library));
    let xmp_writer = XmpWriterWorker::spawn(session_handles.clone());
    let prefs_writer = PrefsWriter::spawn(prefs_path.clone(), Arc::clone(&gate));
    let sel_probe_worker = SelectionProbeWorker::spawn(Arc::clone(&fs), Arc::clone(&library), proxy.clone());
    let video_open_worker = VideoOpenWorker::spawn(
        Arc::clone(&fs),
        Arc::clone(&session_handles.scheduler),
        proxy.clone(),
    );
    if loading_initial_snapshot {
        // Start loading the full library snapshot on the background worker
        // immediately so SQLite queries overlap with window + GPU creation.
        let want_immich_remote = matches!(
            prefs.sidebar_scope(),
            SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) | SidebarScope::ImmichBin
        );
        snapshot_worker.submit(SnapshotRequest {
            generation: 1,
            last_scan: None,
            active_project: None,
            load_immich_remote: want_immich_remote,
            excluded_roots: HashSet::new(),
            select_path: None,
        });
    }

    let updater_proxy = proxy.clone();
    let updater = updater::Updater::new(
        prefs.auto_check_updates,
        Arc::new(move || {
            let _ = updater_proxy.send_event(UserEvent::UpdaterChanged);
        }),
    );
    let settings = prefs.to_settings(updater.state().auto_checks);
    let language = settings.language.unwrap_or_else(Language::from_system);
    #[cfg(target_os = "macos")]
    let fonts = fonts_init
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| {
            let f = mac::system_fonts();
            (f.proportional, f.monospace)
        });
    #[cfg(not(target_os = "macos"))]
    let fonts = (None, None);
    trace(started, "fonts read");
    let system_look = SystemLook::default();
    let look = match settings.appearance {
        Appearance::System => system_look,
        Appearance::Light => SystemLook { dark: false, accent: system_look.accent },
        Appearance::Dark => SystemLook { dark: true, accent: system_look.accent },
    };
    let battery_saver = power::is_battery_saver_enabled();
    let now = Instant::now();
    let mut app = App {
        gpu_init,
        started,
        proxy,
        gpu: None,
        windows: HashMap::new(),
        settings_window: None,
        order: Vec::new(),
        focused: None,
        fs,
        gate,
        library,
        thumbs,
        thumbs_path,
        viewport_thumbs,
        last_viewport_demand_sig: Vec::new(),
        viewport_thumb_progress: None,
        prefs_path,
        prefs,
        prefs_last_saved: now,
        snapshot,
        snapshot_gen: 1,
        applied_snapshot_gen: if loading_initial_snapshot { 0 } else { 1 },
        loading_initial_snapshot,
        snapshot_worker,
        db_writer,
        xmp_writer,
        prefs_writer,
        sel_probe_worker,
        video_open_worker,
        own_write_reload_due: None,
        removing_roots,
        removing_roots_count,
        copied_recipe: None,
        progress: None,
        session,
        session_handles,
        team_sync,
        session_cancel,
        registry: Arc::new(mirume_session::registry()),
        busy: Arc::new(AtomicBool::new(false)),
        queued: Vec::new(),
        after_scan_exec: Vec::new(),
        pending_drops: Vec::new(),
        tr: Tr::new(language),
        settings,
        system_look,
        look,
        palette: Palette::new(look),
        battery_saver,
        last_power_check: now,
        fonts,
        #[cfg(target_os = "macos")]
        menu: None,
        updater,
        bench: None,
        first_present: false,
        film_luts_ui,
        user_luts_ui,
        user_luts_base_dir,
        film_lut_notes,
        reference_looks_ui,
        camera_cards_ui,
        card_media_counts: HashMap::new(),
        active_import_sources: HashMap::new(),
        recent_projects,
        project_name: None,
        project_path: None,
        active_project: None,
        team_claim: None,
        team_shared_roots: Vec::new(),
        team_people: Vec::new(),
        team_reviews: Vec::new(),
        team_scope_claims: HashMap::new(),
        local_scope_claims: HashMap::new(),
        scanning_roots: HashSet::new(),
        can_put_back_trash: false,
        next_activity_id: 1,
        activities: Vec::new(),
        activity_cancellers: HashMap::new(),
        last_team_sync: now,
        team_sync_in_flight: Arc::new(AtomicBool::new(false)),
        last_team_presence_key: None,
        last_project_lock_refresh: now,
        last_immich_due_check: now,
        immich_sync_in_flight,
        db_changed_pending,
        immich_secrets,
        immich_remote_assets,
        immich_client_cache,
        volume_watcher: {
            let vol_proxy = event_loop.create_proxy();
            VolumeWatcher::start_with_wakeup(move |ev| {
                let _ = vol_proxy.send_event(UserEvent::VolumeChanged(ev));
            })
        },
        last_volume_poll: now,
        custom_luts,
        lut_resolver,
        ai_cache,
        live_thumb_worker,
        edited_thumb_pool,
        seeded_edited_thumbs: HashMap::new(),
        latest_requested_edited_hash: HashMap::new(),
        triage_undo: VecDeque::new(),
        triage_redo: VecDeque::new(),
        args,
    };
    if let Err(e) = event_loop.run_app(&mut app) {
        logging::error("app", format!("event loop exited with error: {e}"));
    }
    logging::info("app", "shutdown complete");
}

/// Looks up the Immich API key for `account_id`, falling back to any sibling
/// configured account targeting the same normalized server URL (for example,
/// when a user saved a key under `"default"` alongside an upgraded Swift
/// account whose `id` is the server URL).
fn lookup_immich_api_key(
    secrets: &dyn SecretStore,
    library: &Library,
    account_id: &str,
    server_url: &str,
) -> Result<Option<String>, mirume_immich::ImmichError> {
    if let Some(key) = secrets.get_api_key(account_id)? {
        return Ok(Some(key));
    }
    let norm = server_url.trim().trim_end_matches('/');
    if norm.is_empty() {
        return Ok(None);
    }
    if let Ok(accounts) = library.immich_accounts() {
        for acc in accounts {
            if acc.id == account_id {
                continue;
            }
            if acc.server_url.trim().trim_end_matches('/').eq_ignore_ascii_case(norm)
                && let Some(key) = secrets.get_api_key(&acc.id)?
            {
                return Ok(Some(key));
            }
        }
    }
    Ok(None)
}
