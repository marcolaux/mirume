//! Mirume, the Rust rewrite: macOS-parity app shell.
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

mod layer;
#[cfg(target_os = "macos")]
mod mac;
mod prefs;
mod storage;
mod updater;
mod wave3_actions;
mod workspace;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_winit::accesskit_winit;
use mirume_core::{CommandId, FileMetadata, MediaKind, Registry, Scope, catalog};
use mirume_db::capture_one::CaptureOneImportOptions;
use mirume_db::{EditSnapshotRecord, Library, VirtualCopyRecord};
use mirume_develop::look_match::LookMatchReferenceProfile;
use mirume_develop::lut::{CubeLut, ExportLutOptions, LutResolver, MemoryLutResolver};
use mirume_develop::masks::ExternalMaskProvider;
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{AiSelection, EditHistory, EditRecipe, FacePart, FaceRegion};
use mirume_fsio::copier::ImportNameScheme;
use mirume_fsio::volume::VolumeWatcher;
use mirume_fsio::write::WriteGate;
use mirume_fsio::{LocalFs, SourceFs};
use mirume_gpu::liquid_glass::LiquidGlassConfig;
use mirume_gpu::test_pattern::TestPattern;
use mirume_gpu::{CHROME_FORMAT, FrameUpdate, GpuContext, PxRect, SurfaceOptions, WindowRenderer, wgpu};
use mirume_grid::{
    CopyGroupRole, EDITED_THUMB_MAX_EDGE, GridModel, Hit, Item as GridItem, Modifiers as GridModifiers, Nav, Params,
    day_number, render_edited_thumbnail_jpeg,
};
use mirume_immich::{PublishCandidate, PublishConfig, PublishFormat};
use mirume_media::log_color::LogProfile;
use mirume_media::log_detect::LogDetectionOutcome;
use mirume_media::{DecoderScratch, ThumbnailStore};
use mirume_ml::Rgba8ImageView;
use mirume_session::{
    CardImportRequest, ImmichConfigInput, Item as SessionItem, ScanStats, Session, SessionAiMaskKind,
    estimate_auto_wb, pick_white_balance_at, sample_color_range_at,
};
use mirume_ui::chrome::{
    self, Action, ActivityEntryUi, AiMaskRequestKind, CameraCardUi, CompareChoice, CopyEntry, CopyRailRole, DayBand,
    DuplicateGroupUi, FilmLutUi, FocusDirection, ForeignXmpBannerUi, GridHeader, GridKey, InspectorFace,
    OverlayTool, PaneContentKind, ReferenceLookUi, Settings, SidebarScope, SnapshotEntry, SurroundBg,
    TeamClaimBannerUi, VisibleTile, WindowUi, WorkspaceSplitAxis,
};
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::theme::{self, Palette, SystemFonts, SystemLook};
use mirume_video::VideoPlayer;
use mirume_viewer::{ViewerDiagnostics, ViewerItem, ViewerModel, ZoomMode};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::layer::{ActiveMode, ContentConfig, ContentLayer, LayerHandle, PaneLayerViewport};
use crate::prefs::UiPrefs;
use crate::wave3_actions::{
    OpenedFileKind, apply_brush_dab_to_recipe, apply_lut_to_recipe, build_camera_cards_ui,
    build_duplicate_groups_ui, build_film_lut_ui_list, build_reference_look_ui_list, cancel_token,
    classify_opened_path, decode_image_file_srgb, decode_item_pixels, load_cube_lut,
    run_multi_recipe_export_job, set_ai_mask_component_on_recipe, set_color_range_on_recipe,
};
use crate::workspace::{
    ExportItemSpec, ExportRequest, LibrarySnapshot, WorkspaceManager, WorkspaceTab, apply_selective_paste,
    filter_and_sort_items_multi, rate_file_with_xmp, read_snapshot, run_export_job, to_viewer_bg,
    to_viewer_compare,
};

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
enum UserEvent {
    #[cfg(target_os = "macos")]
    Menu(muda::MenuId),
    AccessKit(accesskit_winit::Event),
    /// A background library commit landed (Pass A / Pass B).
    DbChanged,
    /// A batch of thumbnails committed to `thumbs.sqlite`.
    ThumbnailsUpdated,
    /// Background scan or thumbnail progress update.
    Progress(Option<ProgressState>),
    /// A session job finished.
    SessionChanged(Option<ScanStats>),
    /// Background tiled export finished.
    ExportFinished { window: WindowId, result: Result<String, String> },
    /// Background multi-recipe export finished.
    MultiExportFinished { window: WindowId, activity_id: u64, result: Result<String, String> },
    /// Background verified import finished.
    ImportFinished { window: WindowId, activity_id: u64, result: Result<String, String> },
    /// Background duplicates scan finished.
    DuplicatesFinished { window: WindowId, activity_id: u64, result: Result<Vec<DuplicateGroupUi>, String> },
    /// Background activity progress update.
    ActivityUpdate { id: u64, title: String, detail: String, fraction: Option<f32>, finished: bool },
    /// Background Immich status update.
    ImmichStatus { window: Option<WindowId>, connected: Option<bool>, status: String, refresh: bool },
    /// Background 10s TeamSync tick finished.
    TeamSyncFinished,
    /// Background 512 px edited grid thumbnail finished rendering (or cleared).
    EditedThumbReady { file_key: i64, jpeg: Option<Vec<u8>> },
    /// Open-File / Dock drop event from Finder (`kAEOpenDocuments`).
    OpenFiles(Vec<PathBuf>),
    /// A window's render thread presented its first frame.
    FirstPresent,
    /// A window presented the frame the main thread was waiting for.
    Presented,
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

    /// Lazily decodes up to [`FILMSTRIP_DECODE_BUDGET_PER_FRAME`] visible filmstrip
    /// thumbnails from `thumbs` into egui textures. Returns `true` if more remain.
    fn pump(
        &mut self,
        ctx: &egui::Context,
        thumbs: &ThumbnailStore,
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
            match thumbs.get(key) {
                Ok(Some(bytes)) => {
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
                Ok(None) | Err(_) => {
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

#[derive(Default)]
struct SharedLutResolver(std::sync::RwLock<MemoryLutResolver>);

impl SharedLutResolver {
    fn insert(&self, lut: Arc<CubeLut>) {
        self.0.write().unwrap_or_else(|e| e.into_inner()).insert(lut);
    }
}

impl LutResolver for SharedLutResolver {
    fn resolve(&self, digest: &str) -> Option<Arc<CubeLut>> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).resolve(digest)
    }
}

// ---- per-window state ------------------------------------------------------------

struct ChromeTarget {
    _texture: wgpu::Texture,
    view: Arc<wgpu::TextureView>,
    size: (u32, u32),
}

struct SelectedMeta {
    file_key: i64,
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
    viewer: ViewerModel,
    workspace: WorkspaceManager,
    /// Filtered & sorted view of `App::snapshot.items` shown in the active tab.
    items: Vec<SessionItem>,
    selected: Option<usize>,
    video_player: Option<(i64, VideoPlayer)>,
    video_muted: bool,
    video_volume: f32,
    log_profile: Option<LogProfile>,
    compare: CompareChoice,
    surround_bg: SurroundBg,
    showing_jpeg_companion: bool,
    has_faces: bool,
    foreign_xmp: Option<ForeignXmpBannerUi>,
    foreign_xmp_checked_key: Option<i64>,
    active_brush_stroke_open: bool,
    active_look_profile: Option<(String, LookMatchReferenceProfile)>,
    external_masks: ExternalMaskProvider,
    edited_thumb_dirty: bool,
    last_traffic_lights_alpha: f32,
    /// Cached metadata/notes/tags/snapshots/copies for the currently selected item.
    selected_meta: Option<SelectedMeta>,
    /// Active virtual copy ID for the selected item (`None` = Master).
    active_copy_id: Option<String>,
    /// Loaded edit state for `(file_key, active_copy_id)`.
    active_edit: Option<ActiveEdit>,
    /// Bounded egui texture cache for real thumbnails in the viewer filmstrip.
    filmstrip_thumbs: FilmstripThumbCache,
    /// Pointer of the last rendered GPU histogram `Arc` (detects render-thread updates).
    last_histogram_ptr: usize,
    /// Last GPU-rendered oriented viewer image size (detects preview -> full RAW upgrades).
    last_viewer_image_size: Option<(u32, u32)>,
    content_rect_pts: Option<egui::Rect>,
    viewer_rect_pts: Option<egui::Rect>,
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

    fn sync_items(&mut self, snap: &LibrarySnapshot) {
        let prev_key = self
            .selected
            .and_then(|i| self.items.get(i))
            .map(|i| i.key)
            .or_else(|| self.tab().selected_key);

        let scope = self.tab().scope.clone();
        let multi_scopes = self.tab().multi_scopes.clone();
        let filter = self.tab().filter.clone();
        self.ui.search = filter.search.clone();

        let (filtered, grid_order) = filter_and_sort_items_multi(snap, &scope, &multi_scopes, &filter);
        self.items = filtered;

        let at_top = self.grid.scroll() <= 0.5;
        let grid_items: Vec<GridItem> = self.items.iter().map(to_grid_item).collect();
        self.grid.set_items(grid_items, grid_order);
        if at_top {
            // Streaming scan batches keep a browser that sits at the top at the top.
            self.grid.set_scroll(0.0);
        }
        self.rebuild_viewer_items(snap);

        self.selected = prev_key.and_then(|k| self.items.iter().position(|it| it.key == k));
        if self.selected.is_none() && self.is_split() && !self.items.is_empty() {
            self.selected = Some(0);
            self.grid.select_single(Some(0));
        }
        if self.selected.is_none() {
            self.tab_mut().viewing = false;
        }
        let next_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        self.tab_mut().selected_key = next_key;
        self.workspace.sync_linked_selection(next_key);
        self.viewer.set_current(self.selected);
        self.sync_video_player();
        if self.grid.publish() | self.viewer.publish() {
            self.renderer.request_frame();
        }
        self.dirty = true;
    }

    fn rebuild_viewer_items(&mut self, snap: &LibrarySnapshot) {
        let active_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let viewer_items: Arc<Vec<ViewerItem>> = Arc::new(
            self.items
                .iter()
                .map(|it| {
                    if self.showing_jpeg_companion
                        && Some(it.key) == active_key
                        && let Some(jpg) = snap.raw_to_jpeg_companion.get(&it.key)
                    {
                        ViewerItem {
                            id: it.key,
                            path: jpg.clone(),
                            kind: MediaKind::Image,
                            orientation: it.orientation,
                        }
                    } else {
                        to_viewer_item(it)
                    }
                })
                .collect(),
        );
        self.viewer.set_items(viewer_items);
    }

    fn set_selected(&mut self, index: Option<usize>, reveal_grid: bool) {
        let next = index.filter(|&i| i < self.items.len());
        let prev_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let next_key = next.and_then(|i| self.items.get(i)).map(|it| it.key);
        if prev_key != next_key {
            self.active_copy_id = None;
            self.ui.notes_expanded = false;
            self.showing_jpeg_companion = false;
            self.foreign_xmp = None;
            self.foreign_xmp_checked_key = None;
            self.has_faces = false;
            self.active_brush_stroke_open = false;
        }
        self.selected = next;
        self.tab_mut().selected_key = next_key;
        self.workspace.sync_linked_selection(next_key);
        if self.selected.is_none() {
            self.tab_mut().viewing = false;
        }
        if reveal_grid {
            self.grid.select_single(next.map(|i| i as u32));
        }
        self.viewer.set_current(next);
        self.sync_video_player();
        if self.grid.publish() | self.viewer.publish() {
            self.renderer.request_frame();
        }
        self.dirty = true;
    }

    fn selected_file_keys(&self) -> Vec<i64> {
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
        let mut items: Vec<SessionItem> = self
            .grid
            .selection()
            .iter()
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
                if self.video_player.as_ref().is_some_and(|(k, _)| *k == item.key) {
                    return;
                }
                match VideoPlayer::open(&item.path) {
                    Ok(mut player) => {
                        player.set_log_profile(self.log_profile);
                        player.set_volume(self.video_volume);
                        player.set_muted(self.video_muted);
                        self.viewer.set_video_source(Some(player.frame_source()));
                        self.video_player = Some((item.key, player));
                    }
                    Err(e) => {
                        eprintln!("mirume: video open {}: {e}", item.path.display());
                        self.video_player = None;
                        self.viewer.set_video_source(None);
                    }
                }
            }
            None => {
                if self.video_player.take().is_some() {
                    self.viewer.set_video_source(None);
                }
            }
        }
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
        if let Some((_, p)) = &mut self.video_player {
            p.set_log_profile(self.log_profile);
        }
        self.viewer.set_log_profile(self.log_profile);
        if self.viewer.publish() {
            self.renderer.request_frame();
        }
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

    fn step_selection(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let last = self.items.len() as isize - 1;
        let next = match self.selected {
            None if delta >= 0 => 0,
            None => last,
            Some(i) => (i as isize + delta).clamp(0, last),
        };
        self.set_selected(Some(next as usize), true);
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

    fn sync_selection_meta(&mut self, library: &Library) {
        let cur_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let rev = library.revision();
        let up_to_date = match (&self.selected_meta, cur_key) {
            (None, None) => true,
            (Some(m), Some(k)) => m.file_key == k && m.db_revision == rev,
            _ => false,
        };
        if up_to_date {
            return;
        }
        self.selected_meta = cur_key.map(|file_key| {
            let exif = library.metadata(file_key).ok().flatten();
            let note = library.note(file_key).ok().flatten();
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
            SelectedMeta {
                file_key,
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

    fn sync_edit_for_selection(&mut self, library: &Library) {
        let cur_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let same_target = match (&self.active_edit, cur_key) {
            (None, None) => true,
            (Some(e), Some(k)) => e.file_key == k && e.copy_id == self.active_copy_id,
            _ => false,
        };
        if same_target {
            return;
        }
        let copy_id = self.active_copy_id.clone();
        self.active_edit = cur_key.map(|file_key| {
            let recipe = if let Some(cid) = &copy_id {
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
            ActiveEdit { file_key, copy_id, recipe, history }
        });
        let recipe = self.active_edit.as_ref().map(|e| e.recipe.clone()).unwrap_or_default();
        self.external_masks = ExternalMaskProvider::default();
        self.viewer.set_external_masks(None);
        self.viewer.set_recipe(recipe, false);
        if self.viewer.publish() {
            self.renderer.request_frame();
        }
    }

    fn persist_edit(library: &Library, file_key: i64, copy_id: Option<&str>, recipe: &EditRecipe) {
        let norm = recipe.normalized();
        if let Some(cid) = copy_id {
            if norm.is_identity() {
                let _ = library.set_virtual_copy_edit(cid, None, None);
            } else if let Ok(bytes) = norm.canonical_json_bytes() {
                let hash = norm.content_hash();
                let _ = library.set_virtual_copy_edit(cid, Some(&bytes), Some(&hash));
            }
        } else if norm.is_identity() {
            let _ = library.delete_file_edit(file_key);
        } else if let Ok(bytes) = norm.canonical_json_bytes() {
            let hash = norm.content_hash();
            let _ = library.set_file_edit(file_key, &bytes, &hash);
        }
    }

    fn commit_recipe(&mut self, library: &Library, recipe: EditRecipe) {
        if let Some(edit) = &mut self.active_edit {
            let norm = recipe.normalized();
            edit.history.push(norm.clone());
            edit.recipe = norm.clone();
            Win::persist_edit(library, edit.file_key, edit.copy_id.as_deref(), &norm);
            if edit.copy_id.is_none() {
                self.edited_thumb_dirty = true;
            }
            self.viewer.set_recipe(norm, false);
            if self.viewer.publish() {
                self.renderer.request_frame();
            }
            self.dirty = true;
        }
    }

    fn undo_edit(&mut self, library: &Library) -> bool {
        if let Some(edit) = &mut self.active_edit
            && let Some(prev) = edit.history.undo().cloned()
        {
            edit.recipe = prev.clone();
            Win::persist_edit(library, edit.file_key, edit.copy_id.as_deref(), &prev);
            if edit.copy_id.is_none() {
                self.edited_thumb_dirty = true;
            }
            self.viewer.set_recipe(prev, false);
            if self.viewer.publish() {
                self.renderer.request_frame();
            }
            self.dirty = true;
            return true;
        }
        false
    }

    fn redo_edit(&mut self, library: &Library) -> bool {
        if let Some(edit) = &mut self.active_edit
            && let Some(next) = edit.history.redo().cloned()
        {
            edit.recipe = next.clone();
            Win::persist_edit(library, edit.file_key, edit.copy_id.as_deref(), &next);
            if edit.copy_id.is_none() {
                self.edited_thumb_dirty = true;
            }
            self.viewer.set_recipe(next, false);
            if self.viewer.publish() {
                self.renderer.request_frame();
            }
            self.dirty = true;
            return true;
        }
        false
    }

    fn jump_edit_history(&mut self, library: &Library, index: usize) {
        if let Some(edit) = &mut self.active_edit
            && let Some(target) = edit.history.jump(index).cloned()
        {
            edit.recipe = target.clone();
            Win::persist_edit(library, edit.file_key, edit.copy_id.as_deref(), &target);
            if edit.copy_id.is_none() {
                self.edited_thumb_dirty = true;
            }
            self.viewer.set_recipe(target, false);
            if self.viewer.publish() {
                self.renderer.request_frame();
            }
            self.dirty = true;
        }
    }

    fn set_compare(&mut self, choice: CompareChoice) {
        let clamped = match choice {
            CompareChoice::Split(p) => CompareChoice::Split(p.clamp(0.05, 0.95)),
            other => other,
        };
        self.compare = clamped;
        self.viewer.set_compare(to_viewer_compare(clamped));
        if self.viewer.publish() {
            self.renderer.request_frame();
        }
        self.dirty = true;
    }

    fn set_surround_bg(&mut self, bg: SurroundBg) {
        self.surround_bg = bg;
        self.viewer.set_background(to_viewer_bg(bg));
        if self.viewer.publish() {
            self.renderer.request_frame();
        }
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
}

// ---- the app ---------------------------------------------------------------------

struct App {
    args: Args,
    /// The device being created on a background thread at launch.
    gpu_init: Option<std::thread::JoinHandle<Result<Arc<GpuContext>, mirume_gpu::GpuError>>>,
    started: Instant,
    proxy: EventLoopProxy<UserEvent>,
    gpu: Option<Arc<GpuContext>>,
    windows: HashMap<WindowId, Win>,
    order: Vec<WindowId>,
    focused: Option<WindowId>,
    fs: Arc<dyn SourceFs>,
    gate: Arc<WriteGate>,
    library: Arc<Library>,
    thumbs: Arc<ThumbnailStore>,
    thumbs_path: Option<PathBuf>,
    prefs_path: Option<PathBuf>,
    prefs: UiPrefs,
    prefs_last_saved: Instant,
    snapshot: LibrarySnapshot,
    copied_recipe: Option<EditRecipe>,
    progress: Option<ProgressState>,
    session: Arc<Mutex<Session>>,
    registry: Arc<Registry<Session>>,
    busy: Arc<AtomicBool>,
    queued: Vec<(CommandId, Vec<String>)>,
    /// `--exec` commands waiting until the initial `--open` scan finishes.
    after_scan_exec: Vec<(CommandId, Vec<String>)>,
    pending_drops: Vec<PathBuf>,
    tr: Tr,
    settings: Settings,
    look: SystemLook,
    palette: Palette,
    fonts: (Option<Vec<u8>>, Option<Vec<u8>>),
    #[cfg(target_os = "macos")]
    menu: Option<mirume_ui::menu::MenuBar>,
    updater: updater::Updater,
    bench: Option<Bench>,
    first_present: bool,
    // Wave-3 shared view-model caches & background services
    film_luts_ui: Vec<FilmLutUi>,
    reference_looks_ui: Vec<ReferenceLookUi>,
    camera_cards_ui: Vec<CameraCardUi>,
    recent_projects: Vec<PathBuf>,
    project_name: Option<String>,
    project_path: Option<PathBuf>,
    team_claim: Option<TeamClaimBannerUi>,
    can_put_back_trash: bool,
    next_activity_id: u64,
    activities: Vec<ActivityEntryUi>,
    activity_cancellers: HashMap<u64, Arc<AtomicBool>>,
    last_team_sync: Instant,
    team_sync_in_flight: Arc<AtomicBool>,
    volume_watcher: VolumeWatcher,
    last_volume_poll: Instant,
    custom_luts: Arc<SharedLutResolver>,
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
        match self.progress.as_ref()? {
            ProgressState::Scanning => Some(self.tr.t("status-scanning")),
            ProgressState::Thumbnails { done, total } => Some(self.tr.t_args(
                "status-thumbnails",
                &[("done", (*done).into()), ("total", (*total).into())],
            )),
        }
    }

    fn refresh_session_views(&mut self) {
        if let Ok(s) = self.session.try_lock() {
            self.film_luts_ui = build_film_lut_ui_list(&s);
            self.reference_looks_ui = build_reference_look_ui_list(&s);
            self.camera_cards_ui = build_camera_cards_ui(&s);
            self.can_put_back_trash = s.can_put_back_trash();
            if let Some(info) = s.project_info() {
                self.project_name = Some(info.name);
                self.project_path = Some(info.path);
            } else {
                self.project_name = None;
                self.project_path = None;
            }
            if !s.recent_projects().is_empty() {
                self.recent_projects = s.recent_projects().to_vec();
            }
        }
        self.team_claim = if self.snapshot.team_status.connected {
            let active_peers = self
                .session
                .try_lock()
                .map(|s| {
                    s.team()
                        .status()
                        .presences
                        .iter()
                        .map(|p| p.author.clone())
                        .filter(|a| !a.is_empty() && a != &self.snapshot.team_status.author)
                        .collect()
                })
                .unwrap_or_default();
            Some(TeamClaimBannerUi {
                scope_label: self.snapshot.team_status.team_name.clone(),
                claimed_by: self.team_claim.as_ref().and_then(|c| c.claimed_by.clone()),
                claimed_by_self: self.team_claim.as_ref().is_some_and(|c| c.claimed_by_self),
                active_peers,
            })
        } else {
            None
        };
    }

    fn sync_immich_settings_into_window(&self, win: &mut Win) {
        if let Ok(accounts) = self.library.immich_accounts()
            && let Some(acc) = accounts.into_iter().next()
        {
            win.ui.immich_settings.server_url = acc.server_url;
            win.ui.immich_settings.connected = self.snapshot.immich_connected;
            win.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
            if let Ok(mappings) = self.library.immich_path_mappings(&acc.id) {
                win.ui.immich_settings.path_mappings = mappings
                    .into_iter()
                    .map(|m| (m.server_prefix, PathBuf::from(m.local_prefix)))
                    .collect();
            }
            if let Ok(s) = self.session.try_lock() {
                win.ui.immich_settings.has_saved_key = s.immich_has_saved_key(&acc.id);
            }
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

    fn refresh_snapshot(&mut self, last_scan: Option<ScanStats>) {
        let scan = last_scan.or_else(|| self.snapshot.last_scan.clone());
        self.snapshot = read_snapshot(&self.library, &self.thumbs, scan);
        for root in &self.snapshot.roots {
            let _ = self.gate.protect(root);
        }
        self.refresh_session_views();
        for win in self.windows.values_mut() {
            win.sync_items(&self.snapshot);
        }
    }

    fn save_prefs_from_focused(&mut self, force: bool) {
        if self.prefs_path.is_none() {
            return;
        }
        if !force && self.prefs_last_saved.elapsed() < Duration::from_millis(500) {
            return;
        }
        let target = self.focused.or_else(|| self.order.first().copied());
        let Some(win) = target.and_then(|id| self.windows.get(&id)) else { return };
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
        );
        if next != self.prefs {
            self.prefs = next;
            self.prefs.save(self.prefs_path.as_deref(), &self.gate);
            self.prefs_last_saved = Instant::now();
        }
    }

    fn open_window(&mut self, event_loop: &ActiveEventLoop) {
        self.open_window_with_tab(event_loop, None);
    }

    fn open_window_with_tab(&mut self, event_loop: &ActiveEventLoop, custom_tab: Option<WorkspaceTab>) {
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
        // Cascade new windows from the focused one, as AppKit does.
        if let Some(prev) = self.focused.and_then(|id| self.windows.get(&id))
            && let Ok(pos) = prev.window.outer_position()
        {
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
                return;
            }
        };
        trace(self.started, "window created");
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
                    return;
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
                    return;
                }
            },
        };
        trace(self.started, "window + gpu");
        let size = window.inner_size();
        let scale = window.scale_factor();
        let initial_tab = match custom_tab {
            Some(mut t) => {
                t.id = 1;
                t
            }
            None => {
                let mut t = WorkspaceTab::new(1, self.prefs.sidebar_scope());
                t.filter.sort = self.prefs.sort_mode();
                t
            }
        };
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
        if let Some(idx) = initial_selected {
            grid.select_single(Some(idx as u32));
        }
        grid.publish();
        let mut viewer = ViewerModel::new();
        viewer.set_background(to_viewer_bg(self.settings.default_surround_bg));
        viewer.set_items(Arc::new(initial_items.iter().map(to_viewer_item).collect()));
        viewer.set_current(initial_selected);
        viewer.publish();

        let initial_mode = if self.args.test_image {
            ActiveMode::TestPattern
        } else if self.snapshot.roots.is_empty() || initial_items.is_empty() {
            ActiveMode::Empty
        } else if initial_tab.split {
            ActiveMode::Split
        } else if initial_tab.viewing && initial_selected.is_some() {
            ActiveMode::Viewer
        } else {
            ActiveMode::Grid
        };
        let layer_handle = LayerHandle::new(initial_mode);
        let layer_cfg = ContentConfig {
            handle: layer_handle.clone(),
            grid_slot: grid.view_slot(),
            viewer_slot: viewer.view_slot(),
            fs: Arc::clone(&self.fs),
            thumbs: Arc::clone(&self.thumbs),
            thumbs_path: self.thumbs_path.clone(),
            test_pattern: self.args.test_image.then(|| {
                let animate = self.settings.animate || self.args.bench == Some(BenchMode::Pacing);
                let pattern_size = if self.args.bench.is_some() { TestPattern::SPIKE_SIZE } else { (4096, 2732) };
                (pattern_size, animate)
            }),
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
                return;
            }
        };
        trace(self.started, "renderer + layer");
        renderer.set_max_fps(self.settings.cap_60.then_some(60.0));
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
        let mut ui = WindowUi {
            force_viewer: self.args.test_image,
            animate_overlay: self.args.chrome_anim,
            ..WindowUi::default()
        };
        self.prefs.apply_to_ui(&mut ui);
        trace(self.started, "egui state + renderer");
        window.set_visible(true);
        window.focus_window();
        trace(self.started, "visible");
        #[cfg(target_os = "macos")]
        {
            if let Some(n) = mac::window_number(&window) {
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
        viewer.set_lut_resolver(Some(Arc::clone(&self.custom_luts) as Arc<dyn LutResolver>));
        let mut win = Win {
            window,
            renderer,
            layer: layer_handle,
            grid,
            viewer,
            workspace: WorkspaceManager::new(initial_tab),
            items: initial_items,
            selected: initial_selected,
            video_player: None,
            video_muted: false,
            video_volume: 1.0,
            log_profile: None,
            compare: CompareChoice::Off,
            surround_bg: self.settings.default_surround_bg,
            showing_jpeg_companion: false,
            has_faces: false,
            foreign_xmp: None,
            foreign_xmp_checked_key: None,
            active_brush_stroke_open: false,
            active_look_profile: None,
            external_masks: ExternalMaskProvider::default(),
            edited_thumb_dirty: false,
            last_traffic_lights_alpha: 1.0,
            selected_meta: None,
            active_copy_id: None,
            active_edit: None,
            filmstrip_thumbs: FilmstripThumbCache::default(),
            last_histogram_ptr: 0,
            last_viewer_image_size: None,
            content_rect_pts: None,
            viewer_rect_pts: None,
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
        win.sync_video_player();
        self.sync_immich_settings_into_window(&mut win);
        self.windows.insert(id, win);
        self.order.push(id);
        self.focused = Some(id);
        self.update_headroom(id);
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
            event_loop.exit();
        }
    }

    fn mark_all_dirty(&mut self) {
        for win in self.windows.values_mut() {
            win.dirty = true;
        }
    }

    fn refresh_look(&mut self) {
        #[cfg(target_os = "macos")]
        let look = mac::system_look();
        #[cfg(not(target_os = "macos"))]
        let look = self.look;
        if look != self.look {
            self.look = look;
            self.palette = Palette::new(look);
            for win in self.windows.values_mut() {
                theme::apply(&win.ctx, &self.palette);
                win.dirty = true;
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
        let session_arc = Arc::clone(&self.session);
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

        if !self.first_present {
            trace(self.started, "chrome start");
        }
        let mut raw = win.state.take_egui_input(&win.window);
        raw.events.append(&mut win.injected);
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

        win.sync_selection_meta(&library);
        win.sync_edit_for_selection(&library);

        // Non-blocking foreign XMP detection (Lightroom crs:) & automatic video LOG detection.
        if let Some(item) = win.selected.and_then(|i| win.items.get(i)) {
            if read_foreign_xmp && win.foreign_xmp_checked_key != Some(item.key) {
                win.foreign_xmp_checked_key = Some(item.key);
                if let Ok(s) = session_arc.try_lock() {
                    win.foreign_xmp = s.detect_foreign_xmp(&item.path).ok().flatten().map(|info| {
                        ForeignXmpBannerUi { item_key: item.key, source_app: info.source_app }
                    });
                    if item.kind == MediaKind::Video
                        && win.log_profile.is_none()
                        && let LogDetectionOutcome::Log(det) = s.detect_log_profile(&item.path, None)
                        && det.confidence.applies_automatically()
                    {
                        win.log_profile = Some(det.profile);
                        if let Some((_, p)) = &mut win.video_player {
                            p.set_log_profile(Some(det.profile));
                        }
                        win.viewer.set_log_profile(Some(det.profile));
                    }
                }
            }
        } else {
            win.foreign_xmp = None;
            win.foreign_xmp_checked_key = None;
        }

        let split_active = win.is_split() && !win.ui.focus_mode && !roots.is_empty();
        let viewing = win.is_viewing() && win.selected.is_some() && !split_active;
        let grid_visible = (!viewing || split_active) && !win.ui.force_viewer && !roots.is_empty() && !win.items.is_empty();

        // Pump real thumbnail textures lazily whenever filmstrip OR Navigator needs them.
        let need_filmstrip_thumbs = viewing && !win.ui.focus_mode && (win.ui.filmstrip_pinned || win.ui.filmstrip_peeked);
        let need_navigator_thumb = win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && win.ui.navigator_open;
        if need_filmstrip_thumbs || need_navigator_thumb {
            let more = win.filmstrip_thumbs.pump(&win.ctx, &thumbs, &win.items, win.selected);
            if more {
                win.dirty = true;
            }
        }

        let want_hist = win.ui.inspector
            && win.ui.inspector_face == InspectorFace::Edit
            && (viewing || split_active);
        win.viewer.set_want_histogram(want_hist);

        let mut grid_headers = Vec::new();
        let mut visible_tiles = Vec::new();
        let mut day_bands = Vec::new();
        let mut grid_visible_fraction = 1.0f32;
        if grid_visible {
            win.grid.visible_headers_with_counts(|day, count, r| {
                grid_headers.push(GridHeader { day, count, rect: [r.x as f32, r.y as f32, r.w as f32, r.h as f32] });
            });
            let sel = win.grid.selection().clone();
            win.grid.visible_tiles(|index, r| {
                let aspect = win
                    .items
                    .get(index as usize)
                    .and_then(|it| self.snapshot.thumb_sizes.get(&it.key))
                    .map(|&(tw, th)| tw as f32 / th.max(1) as f32);
                visible_tiles.push(VisibleTile {
                    index: index as usize,
                    rect: [r.x as f32, r.y as f32, r.w as f32, r.h as f32],
                    selected: sel.contains(index),
                    aspect,
                });
            });
            day_bands = win
                .grid
                .day_counts()
                .into_iter()
                .map(|(day, count)| DayBand { day, count })
                .collect();
            grid_visible_fraction = win.grid.visible_fraction() as f32;
        }
        let grid_scroll_fraction = win.grid.scroll_fraction() as f32;
        let grid_date_range = win.grid.items().first().zip(win.grid.items().last()).map(|(a, b)| (a.day, b.day));
        let (selected_count, selected_total_bytes) = win.selected_count_and_bytes();
        let selected_items = win.selected_items_cloned();

        let tab_headers: Vec<chrome::TabHeader> = win.workspace.tab_headers_for_focused_pane(sidebar_data, &self.tr);
        let workspace_tree = win.workspace.to_tree_ui(sidebar_data, &self.tr);
        let multi_scopes = win.tab().multi_scopes.clone();

        let latest_histogram = win.layer.histogram_slot().latest();
        win.last_histogram_ptr = latest_histogram.as_ref().map_or(0, |h| Arc::as_ptr(h) as usize);
        win.last_viewer_image_size = win.layer.active_viewer_image_size();
        win.ui.diagnostics.hovered_zone = win.layer.pointer_sample_slot().latest().map(|s| s.zone);

        let selected_item = win.selected.and_then(|i| win.items.get(i));
        let selected_exif = win.selected_meta.as_ref().and_then(|m| m.exif.as_ref());
        let selected_note = win.selected_meta.as_ref().and_then(|m| m.note.as_deref());
        let selected_tags: &[String] = win.selected_meta.as_ref().map_or(&[], |m| &m.tags);
        let selected_snapshots: &[SnapshotEntry] = win.selected_meta.as_ref().map_or(&[], |m| &m.snapshot_entries);
        let selected_copies: &[CopyEntry] = win.selected_meta.as_ref().map_or(&[], |m| &m.copy_entries);
        let active_copy_id = win.active_copy_id.as_deref();

        let history_entries: Vec<String> =
            win.active_edit.as_ref().map(|e| e.history.step_labels()).unwrap_or_default();
        let history_cursor = win.active_edit.as_ref().map_or(0, |e| e.history.cursor());

        let viewer_zoom_pct = win.viewer_zoom_pct();
        let viewer_visible_rect = win
            .viewer_rect_pts
            .or(win.content_rect_pts)
            .map(|rect| {
                let s = win.window.scale_factor() as f32;
                win.viewer.visible_normalized_rect([rect.width() * s, rect.height() * s], win.viewer_image_px())
            })
            .unwrap_or([0.0, 0.0, 1.0, 1.0]);
        let grid_tile = win.grid.params().tile as f32;
        let video_state = win.video_player.as_ref().map(|(_, p)| p.state());
        let video_playing = video_state.map(|s| s.playing);
        let video_time = video_state.map(|s| (s.position_secs, s.duration_secs));
        let video_shuttle_rate = win.video_player.as_ref().map_or(0.0, |(_, p)| p.shuttle_rate());
        let log_label = win.log_profile_label();
        let active_recipe = win.active_edit.as_ref().map(|e| &e.recipe);
        let portrait_sliders = active_recipe
            .map(|r| PortraitSliders::read_from_recipe(r, None))
            .unwrap_or_default();
        let can_undo_edit = win.active_edit.as_ref().is_some_and(|e| e.history.can_undo());
        let can_redo_edit = win.active_edit.as_ref().is_some_and(|e| e.history.can_redo());

        // Populate Wave-3 `WindowSnapshotExtra` before running chrome::show.
        win.ui.activity_sheet.entries = self.activities.clone();
        win.ui.extra.workspace_tree = workspace_tree;
        win.ui.extra.multi_scopes = multi_scopes;
        win.ui.extra.camera_cards = self.camera_cards_ui.clone();
        win.ui.extra.immich_connected = self.snapshot.immich_connected;
        win.ui.extra.immich_all_count = self.snapshot.immich_all_count;
        win.ui.extra.immich_bin_count = self.snapshot.immich_bin_count;
        win.ui.extra.immich_albums = self.snapshot.immich_albums.clone();
        win.ui.extra.foreign_xmp = win.foreign_xmp.clone();
        win.ui.extra.team_claim = self.team_claim.clone();
        win.ui.extra.film_luts = self.film_luts_ui.clone();
        win.ui.extra.reference_looks = self.reference_looks_ui.clone();
        win.ui.extra.portrait_sliders = portrait_sliders;
        win.ui.extra.has_faces = win.has_faces;
        win.ui.extra.reduce_transparency = reduce_transparency;
        win.ui.extra.reduce_motion = reduce_motion;
        win.ui.extra.project_name = self.project_name.clone();
        win.ui.extra.project_path = self.project_path.clone();
        win.ui.extra.recent_projects = self.recent_projects.clone();
        win.ui.extra.raw_jpg_paired_keys = self.snapshot.raw_jpg_paired_keys.clone();
        win.ui.extra.showing_jpeg_companion = win.showing_jpeg_companion;
        win.ui.extra.copy_group_positions = self.snapshot.copy_group_positions.clone();
        win.ui.extra.video_shuttle_rate = video_shuttle_rate;
        win.ui.extra.can_put_back_trash = self.can_put_back_trash;

        let active_tab = win.workspace.active_tab();
        let scope_ref = &active_tab.scope;
        let filter_ref = &active_tab.filter;

        let frame = chrome::Frame {
            tr: &self.tr,
            palette: &self.palette,
            roots,
            sidebar_data,
            scope: scope_ref,
            filter: filter_ref,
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
            grid_headers: &grid_headers,
            visible_tiles: &visible_tiles,
            day_bands: &day_bands,
            grid_visible_fraction,
            grid_tile,
            grid_scroll_fraction,
            grid_date_range,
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
            full_screen: win.window.fullscreen().is_some(),
            mac: cfg!(target_os = "macos"),
            leading_inset: {
                #[cfg(target_os = "macos")]
                {
                    mac::leading_inset(&win.window).unwrap_or(12.0)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    12.0
                }
            },
            surface: &win.surface_label,
            headroom: win.headroom,
            fps: win.fps,
            cache_bytes,
            team_status: Some(team_status),
            updates_available: self.updater.state().available,
            app_version: &self.updater.state().version_description,
            settings: self.settings,
        };
        let mut output = chrome::Output::default();
        let mut keys = Vec::new();
        let ui_state = &mut win.ui;
        let first = !self.first_present;
        let full = win.ctx.run_ui(raw, |ui| {
            keys = mirume_ui::shortcuts::collect(
                ui.ctx(),
                cfg!(target_os = "macos"),
                viewing || split_active || ui_state.force_viewer,
            );
            output = chrome::show(ui, ui_state, frame);
        });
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

        // Smooth Focus Mode (⇧F) macOS traffic lights fade-on-idle / wake-on-pointer.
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
        }

        // Sync GPU grid viewport, multi-pane viewports, split rects, and active layer mode.
        let ppp = full.pixels_per_point;
        let pane_vps: Vec<PaneLayerViewport> = output
            .panes
            .iter()
            .map(|p| PaneLayerViewport {
                pane_id: p.pane_id,
                is_viewer: p.kind == PaneContentKind::Viewer,
                rect: rect_to_px(p.rect, ppp),
            })
            .collect();
        win.layer.set_pane_viewports(pane_vps);

        let grid_before = (win.grid.params(), win.grid.scroll());
        win.content_rect_pts = output.content;
        let desired = win.desired_mode(roots.is_empty());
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
        let content = if desired == ActiveMode::Split
            && let Some((left_r, right_r)) = split_rects_pts
        {
            win.viewer_rect_pts = Some(right_r);
            win.grid.set_viewport(left_r.width() as f64, left_r.height() as f64, ppp as f64);
            let left_px = rect_to_px(left_r, ppp);
            let right_px = rect_to_px(right_r, ppp);
            win.layer.set_split_rects(Some((left_px, right_px)));
            union_px(left_px, right_px)
        } else {
            win.viewer_rect_pts = output.content;
            win.layer.set_split_rects(None);
            if let Some(rect) = output.content {
                if desired == ActiveMode::Grid {
                    win.grid.set_viewport(rect.width() as f64, rect.height() as f64, ppp as f64);
                }
                rect_to_px(rect, ppp)
            } else {
                PxRect::default()
            }
        };
        if grid_before.1 <= 0.5 && win.grid.scroll() > 0.0 {
            win.grid.set_scroll(0.0);
        }
        win.grid.set_show_original(win.ui.diagnostics.grid_show_original);
        win.grid.set_paired_items(self.snapshot.raw_jpg_paired_keys.clone());
        let rail_roles = self
            .snapshot
            .copy_group_positions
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
            .collect();
        win.grid.set_copy_rail_roles(rail_roles);
        win.grid.publish();

        win.viewer.set_diagnostics(ViewerDiagnostics {
            focus_peaking: win.ui.diagnostics.focus_peaking,
            focus_peaking_strength: 0.5,
            clipping_warning: win.ui.diagnostics.clipping_warnings,
            active_zones_mask: win.ui.diagnostics.active_zone.map_or(0, |z| 1u16 << z.min(10)),
            pixel_grid: true,
            loupe_enabled: win.ui.diagnostics.loupe_100,
            loupe_size_px: 220.0 * ppp,
        });
        let pointer_uv = win.ui.viewer_last_pointer.and_then(|pos| {
            let r = win.viewer_rect_pts.or(win.content_rect_pts)?;
            if !r.contains(pos) || r.width() < 1.0 || r.height() < 1.0 {
                return None;
            }
            Some([
                ((pos.x - r.min.x) / r.width()).clamp(0.0, 1.0),
                ((pos.y - r.min.y) / r.height()).clamp(0.0, 1.0),
            ])
        });
        win.viewer.set_active_layer_index(win.ui.active_layer_idx);
        let overlay_layer = if win.ui.show_mask_overlay {
            win.ui.active_layer_idx
        } else {
            None
        };
        win.viewer.set_mask_overlay_layer(overlay_layer);
        win.viewer.set_pointer_uv(pointer_uv);
        win.viewer.publish();
        win.layer.set_mode(desired);
        if (win.grid.params(), win.grid.scroll()) != grid_before {
            win.dirty = true;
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
        let jobs = win.ctx.tessellate(full.shapes, full.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: full.pixels_per_point };
        for (tid, deltas) in &full.textures_delta.set {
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
        for tid in &full.textures_delta.free {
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
                scale_factor: full.pixels_per_point,
            },
            output.glass_primitives,
        );
        let ticket = win.renderer.update(FrameUpdate { size: Some((w, h)), chrome: Some(target), content: Some(content) });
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
        Some((ticket, output.actions, keys))
    }

    fn handle_actions(&mut self, event_loop: &ActiveEventLoop, id: WindowId, actions: Vec<Action>, keys: Vec<CommandId>) {
        for key in keys {
            self.dispatch(event_loop, Some(id), key, Vec::new());
        }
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
                Action::CopyText(text) => self.copy_text_for_window(id, &text),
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
                        self.refresh_session_views();
                        self.mark_all_dirty();
                    }
                }
                Action::OpenProject(path_opt) => {
                    let picked = path_opt.or_else(|| {
                        rfd::FileDialog::new()
                            .set_title(self.tr.t("cmd-project-open"))
                            .add_filter("Mirume Project", &["mirume"])
                            .pick_file()
                    });
                    if let Some(path) = picked {
                        if let Ok(mut s) = self.session.lock()
                            && let Err(e) = s.open_project(&path)
                        {
                            eprintln!("mirume: open_project: {e}");
                        }
                        self.refresh_session_views();
                        self.mark_all_dirty();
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
                        self.refresh_session_views();
                        self.mark_all_dirty();
                    }
                }

                // ---- Sidebar, Multi-Scope, Albums, Album Groups & Smart Albums ----
                Action::SetScope(scope) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let tab = win.tab_mut();
                        tab.scope = scope;
                        tab.multi_scopes.clear();
                        tab.viewing = false;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::ToggleMultiScope { scope, range: _ } => {
                    if let Some(win) = self.windows.get_mut(&id) {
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
                            tab.scope = scope;
                        }
                        tab.viewing = false;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::OpenInNewTab(scope) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.workspace.new_tab(scope);
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::OpenInSplit(scope) => {
                    let roots_empty = self.snapshot.roots.is_empty();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let tab = win.tab_mut();
                        tab.scope = scope;
                        tab.multi_scopes.clear();
                        tab.split = true;
                        tab.viewing = false;
                        win.ui.focus_mode = false;
                        win.sync_items(&self.snapshot);
                        let mode = win.desired_mode(roots_empty);
                        win.layer.set_mode(mode);
                    }
                }
                Action::SetFilter(filter) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.tab_mut().filter = filter;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::SearchChanged(q) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.tab_mut().filter.search = q;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::CreateAlbum(name) => {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        match self.library.create_album(trimmed, None) {
                            Ok(rec) => {
                                self.refresh_snapshot(None);
                                if let Some(win) = self.windows.get_mut(&id) {
                                    win.tab_mut().scope = SidebarScope::Album(rec.key);
                                    win.tab_mut().multi_scopes.clear();
                                    win.sync_items(&self.snapshot);
                                }
                            }
                            Err(e) => eprintln!("mirume: create_album: {e}"),
                        }
                    }
                }
                Action::CreateAlbumGroup { name, parent_key } => {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        if let Err(e) = self.library.create_album_group(trimmed, parent_key) {
                            eprintln!("mirume: create_album_group: {e}");
                        } else {
                            self.refresh_snapshot(None);
                        }
                    }
                }
                Action::MoveAlbumToGroup { album_key, group_key } => {
                    if let Err(e) = self.library.move_album(album_key, group_key) {
                        eprintln!("mirume: move_album: {e}");
                    } else {
                        self.refresh_snapshot(None);
                    }
                }
                Action::NewAlbumWithSelected(name) => {
                    let trimmed = name.trim();
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    if !trimmed.is_empty()
                        && let Ok(rec) = self.library.create_album(trimmed, None)
                    {
                        for k in keys {
                            let _ = self.library.add_to_album(rec.key, k);
                        }
                        self.refresh_snapshot(None);
                    }
                }
                Action::RenameAlbum { key, name } => {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() && self.library.rename_album(key, trimmed).is_ok() {
                        self.refresh_snapshot(None);
                    }
                }
                Action::DeleteAlbum(album_key) => {
                    if let Err(e) = self.library.delete_album(album_key) {
                        eprintln!("mirume: delete_album: {e}");
                    } else {
                        for win in self.windows.values_mut() {
                            win.workspace.for_each_tab_mut(|tab| {
                                if tab.scope == SidebarScope::Album(album_key) {
                                    tab.scope = SidebarScope::AllMedia;
                                }
                                tab.multi_scopes.retain(|s| *s != SidebarScope::Album(album_key));
                            });
                        }
                        self.refresh_snapshot(None);
                    }
                }
                Action::DeleteAlbumGroup(group_key) => {
                    if let Err(e) = self.library.delete_album_group(group_key) {
                        eprintln!("mirume: delete_album_group: {e}");
                    } else {
                        self.refresh_snapshot(None);
                    }
                }
                Action::AddSelectedToAlbum(album_key) => {
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    for k in keys {
                        let _ = self.library.add_to_album(album_key, k);
                    }
                    self.refresh_snapshot(None);
                }
                Action::RemoveSelectedFromAlbum(album_key) => {
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    for k in keys {
                        let _ = self.library.remove_from_album(album_key, k);
                    }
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
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        let res = match key {
                            Some(k) => self
                                .library
                                .update_smart_album(k, trimmed, &predicate, None)
                                .map(|()| k),
                            None => self.library.create_smart_album(trimmed, &predicate, None).map(|r| r.key),
                        };
                        if let Ok(sa_key) = res {
                            self.refresh_snapshot(None);
                            if let Some(win) = self.windows.get_mut(&id) {
                                win.ui.smart_album_sheet.open = false;
                                win.tab_mut().scope = SidebarScope::SmartAlbum(sa_key);
                                win.tab_mut().multi_scopes.clear();
                                win.sync_items(&self.snapshot);
                            }
                        }
                    }
                }
                Action::DeleteSmartAlbum(sa_key) => {
                    if let Err(e) = self.library.delete_smart_album(sa_key) {
                        eprintln!("mirume: delete_smart_album: {e}");
                    } else {
                        for win in self.windows.values_mut() {
                            win.workspace.for_each_tab_mut(|tab| {
                                if tab.scope == SidebarScope::SmartAlbum(sa_key) {
                                    tab.scope = SidebarScope::AllMedia;
                                }
                                tab.multi_scopes.retain(|s| *s != SidebarScope::SmartAlbum(sa_key));
                            });
                        }
                        self.refresh_snapshot(None);
                    }
                }

                // ---- Camera Cards & Import / Relink / Duplicates / Capture One / Trash ----
                Action::OpenImportSheet(src_opt) => {
                    let discovered = src_opt.as_ref().and_then(|p| {
                        self.session.try_lock().ok().and_then(|s| s.discover_import_groups(p).ok()).map(|g| g.len())
                    });
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.import_sheet.open = true;
                        if let Some(src) = src_opt {
                            win.ui.import_sheet.source = Some(src);
                        }
                        if let Some(cnt) = discovered {
                            win.ui.import_sheet.discovered_count = cnt;
                        }
                        win.ui.import_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::PickImportSource => {
                    if let Some(folder) =
                        rfd::FileDialog::new().set_title(self.tr.t("cmd-library-import-media")).pick_folder()
                    {
                        let count = self
                            .session
                            .try_lock()
                            .ok()
                            .and_then(|s| s.discover_import_groups(&folder).ok())
                            .map_or(0, |g| g.len());
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.import_sheet.source = Some(folder);
                            win.ui.import_sheet.discovered_count = count;
                            win.ui.import_sheet.status = None;
                            win.dirty = true;
                        }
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
                Action::RunImport { source, destination, subfolder_template, copy_companions, eject_after } => {
                    let (act_id, _cancel) = self.begin_activity(
                        self.tr.t("cmd-library-import-media"),
                        format!("{} -> {}", source.display(), destination.display()),
                        false,
                    );
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.import_sheet.running = true;
                        win.ui.import_sheet.completed = 0;
                        win.ui.import_sheet.status = Some("Importing…".to_owned());
                        win.dirty = true;
                    }
                    let req = CardImportRequest {
                        source,
                        destination,
                        subfolder_template,
                        name_scheme: ImportNameScheme::Original,
                        copy_companions,
                        eject_after,
                        auto_add_and_scan: true,
                    };
                    let session = Arc::clone(&self.session);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-import".into()).spawn(move || {
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        let p2 = proxy.clone();
                        let res = s.run_verified_import(&req, move |done, total| {
                            let frac = (total > 0).then_some(done as f32 / total as f32);
                            let _ = p2.send_event(UserEvent::ActivityUpdate {
                                id: act_id,
                                title: "Import".to_owned(),
                                detail: format!("{done} / {total} files verified"),
                                fraction: frac,
                                finished: false,
                            });
                        });
                        let msg = res
                            .map(|rep| {
                                format!(
                                    "Imported {} files ({} skipped, {:.1} MB){}",
                                    rep.files_copied,
                                    rep.files_skipped,
                                    rep.bytes_copied as f64 / (1024.0 * 1024.0),
                                    if rep.ejected { " · Ejected" } else { "" }
                                )
                            })
                            .map_err(|e| e.to_string());
                        let _ = proxy.send_event(UserEvent::ImportFinished { window: id, activity_id: act_id, result: msg });
                    });
                }
                Action::EjectVolume(mount_path) => {
                    if let Err(e) = mirume_fsio::volume::eject_volume(&mount_path) {
                        eprintln!("mirume: eject {}: {e}", mount_path.display());
                    }
                    self.refresh_session_views();
                    self.mark_all_dirty();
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
                    let outcome = self.session.lock().ok().map(|mut s| s.relink_all_missing_from_folder(&folder));
                    if let Some(res) = outcome {
                        match res {
                            Ok(reports) => {
                                let relinked: usize = reports.iter().map(|r| r.relinked.len()).sum();
                                let missing_left: usize = reports.iter().map(|r| r.still_missing.len()).sum();
                                self.refresh_snapshot(None);
                                if let Some(win) = self.windows.get_mut(&id) {
                                    win.ui.relink_sheet.matched_count = relinked;
                                    win.ui.relink_sheet.missing_count = self.snapshot.missing_items.len();
                                    win.ui.relink_sheet.status =
                                        Some(format!("Relinked {relinked} files ({missing_left} remaining)"));
                                    win.dirty = true;
                                }
                            }
                            Err(e) => {
                                if let Some(win) = self.windows.get_mut(&id) {
                                    win.ui.relink_sheet.status = Some(format!("Relink error: {e}"));
                                    win.dirty = true;
                                }
                            }
                        }
                    }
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
                    let session = Arc::clone(&self.session);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-dupes".into()).spawn(move || {
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        let result = s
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
                        let res = self.session.lock().ok().map(|mut s| s.move_items_to_trash(&keys, None));
                        self.refresh_snapshot(None);
                        if let Some(Ok(outcome)) = res
                            && let Some(win) = self.windows.get_mut(&id)
                        {
                            let trashed = outcome.moves.len();
                            win.ui.duplicates_sheet.selected_trash_keys.clear();
                            win.ui.duplicates_sheet.status = Some(format!("Moved {trashed} duplicate files to Trash"));
                            win.dirty = true;
                        }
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
                        && let Some(win) = self.windows.get_mut(&id)
                    {
                        win.ui.capture_one_sheet.catalog_path = Some(file);
                        win.ui.capture_one_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::RunCaptureOneImport(catalog_path) => {
                    let res = self.session.lock().ok().map(|mut s| {
                        s.import_capture_one(&catalog_path, None, &CaptureOneImportOptions::default())
                    });
                    if let Some(res) = res {
                        self.refresh_snapshot(None);
                        if let Some(win) = self.windows.get_mut(&id) {
                            match res {
                                Ok(rep) => {
                                    win.ui.capture_one_sheet.imported_items = rep.matched_images;
                                    win.ui.capture_one_sheet.imported_recipes = rep.ratings_applied;
                                    win.ui.capture_one_sheet.status = Some(format!(
                                        "Matched {} images · {} ratings, {} albums, {} keywords",
                                        rep.matched_images,
                                        rep.ratings_applied,
                                        rep.albums_created + rep.albums_updated,
                                        rep.keyword_links_added
                                    ));
                                }
                                Err(e) => {
                                    win.ui.capture_one_sheet.status = Some(format!("Capture One import error: {e}"));
                                }
                            }
                            win.dirty = true;
                        }
                    }
                }
                Action::PutBackFromTrash => {
                    if let Ok(mut s) = self.session.lock()
                        && let Err(e) = s.put_back_last_trash()
                    {
                        eprintln!("mirume: put_back_last_trash: {e}");
                    }
                    self.refresh_snapshot(None);
                }
                Action::MoveSelectedToOsTrash => {
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    if !keys.is_empty() {
                        if let Ok(mut s) = self.session.lock()
                            && let Err(e) = s.move_items_to_trash(&keys, None)
                        {
                            eprintln!("mirume: move_items_to_trash: {e}");
                        }
                        self.refresh_snapshot(None);
                    }
                }

                // ---- Foreign XMP (Lightroom crs:) ----
                Action::ResolveForeignXmp { item_key, import_theirs } => {
                    let path_opt = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.items.iter().find(|it| it.key == item_key).map(|it| it.path.clone()));
                    if let Some(path) = path_opt {
                        let imported = self
                            .session
                            .lock()
                            .ok()
                            .and_then(|mut s| s.resolve_foreign_xmp(item_key, &path, import_theirs).ok())
                            .flatten();
                        let lib = Arc::clone(&self.library);
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.foreign_xmp = None;
                            if let Some(recipe) = imported {
                                win.commit_recipe(&lib, recipe);
                            }
                            win.dirty = true;
                        }
                        self.refresh_snapshot(None);
                    }
                }

                // ---- Grid interactions ----
                Action::GridClick { pos, shift, toggle, double } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let hit = win.grid.click(pos[0] as f64, pos[1] as f64, GridModifiers { extend: shift, toggle });
                        let focus = win.grid.focus().map(|i| i as usize);
                        win.set_selected(focus, false);
                        if double && matches!(hit, Some(Hit::Tile(_))) && win.selected.is_some() {
                            if !win.is_split() {
                                win.tab_mut().viewing = true;
                                win.layer.set_mode(ActiveMode::Viewer);
                            }
                            win.sync_video_player();
                            win.viewer.publish();
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::GridMarqueeSelect { min, max, additive } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let x0 = f64::from(min[0].min(max[0]));
                        let y0 = f64::from(min[1].min(max[1]));
                        let x1 = f64::from(min[0].max(max[0]));
                        let y1 = f64::from(min[1].max(max[1]));
                        let mut hit_centers = Vec::new();
                        win.grid.visible_tiles(|idx, r| {
                            let overlaps = r.x + r.w >= x0 && r.x <= x1 && r.y + r.h >= y0 && r.y <= y1;
                            if overlaps {
                                hit_centers.push((idx as usize, r.x + r.w * 0.5, r.y + r.h * 0.5));
                            }
                        });
                        if !additive {
                            win.grid.clear_selection();
                        }
                        for (_, cx, cy) in &hit_centers {
                            win.grid.click(*cx, *cy, GridModifiers { extend: false, toggle: true });
                        }
                        if let Some((last_idx, _, _)) = hit_centers.last().copied() {
                            win.set_selected(Some(last_idx), false);
                        } else if !additive {
                            win.set_selected(None, false);
                        }
                    }
                }
                Action::GridSelectIndex(idx) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.set_selected(Some(idx), true);
                    }
                }
                Action::GridDragStart { pos } => {
                    let paths = self.windows.get_mut(&id).and_then(|win| {
                        let Hit::Tile(idx) = win.grid.hit(pos[0] as f64, pos[1] as f64)? else { return None };
                        if !win.grid.selection().contains(idx) {
                            win.grid.click(pos[0] as f64, pos[1] as f64, GridModifiers::NONE);
                            win.set_selected(Some(idx as usize), false);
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
                        let Hit::Tile(idx) = win.grid.hit(pos[0] as f64, pos[1] as f64)? else { return None };
                        win.items.get(idx as usize).map(|it| it.path.clone())
                    });
                    if let Some(p) = path {
                        reveal_path(&p);
                    }
                }
                Action::GridScroll { delta_y, zoom } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        if zoom {
                            let cur = win.grid.params().tile;
                            let next = (cur * (1.0 + delta_y as f64 * 0.005)).clamp(64.0, 320.0);
                            win.grid.set_tile(next);
                        } else {
                            win.grid.scroll_by(-delta_y as f64);
                        }
                        if win.grid.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::GridScrollFraction(frac) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.grid.set_scroll_fraction(f64::from(frac));
                        if win.grid.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::GridTileSize(tile) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.grid.set_tile(f64::from(tile).clamp(64.0, 320.0));
                        if win.grid.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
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
                        if let Some(target) = win.grid.navigate(nav, GridModifiers { extend: shift, toggle }) {
                            win.set_selected(Some(target as usize), false);
                        }
                    }
                }
                Action::ToggleGridShowOriginal => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.diagnostics.grid_show_original = !win.ui.diagnostics.grid_show_original;
                        win.dirty = true;
                    }
                }
                Action::ToggleRawJpegCompanion => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(item) = win.selected.and_then(|i| win.items.get(i))
                        && self.snapshot.raw_to_jpeg_companion.contains_key(&item.key)
                    {
                        win.showing_jpeg_companion = !win.showing_jpeg_companion;
                        win.rebuild_viewer_items(&self.snapshot);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                        }
                        win.dirty = true;
                    }
                }

                // ---- Item triage & metadata ----
                Action::SetRating(rating) => self.apply_rating_to_selected(id, rating),
                Action::RaiseRating => {
                    let cur = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.selected.and_then(|i| w.items.get(i)).and_then(|it| it.rating))
                        .unwrap_or(0);
                    let next = (cur + 1).min(5);
                    self.apply_rating_to_selected(id, next);
                }
                Action::ToggleReject => self.toggle_reject_selected(id),
                Action::SetColorLabel(label) => self.set_label_selected(id, label.as_deref()),
                Action::ToggleBin => self.toggle_bin_selected(id),
                Action::SaveNote(text) => {
                    let key = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.selected.and_then(|i| w.items.get(i)).map(|it| it.key));
                    if let Some(file_key) = key {
                        let _ = self.library.set_note(file_key, Some(&text));
                        self.refresh_snapshot(None);
                    }
                }
                Action::AddTag(tag) => {
                    let targets = self.windows.get(&id).map(Win::selected_items_cloned).unwrap_or_default();
                    for it in &targets {
                        let _ = self.library.set_user_tag(it.key, &tag, true);
                        if self.settings.write_xmp_ratings
                            && let Ok(s) = self.session.try_lock()
                        {
                            let _ = s.sync_item_xmp(it.key, &it.path, true);
                        }
                    }
                    self.refresh_snapshot(None);
                }
                Action::RemoveTag(tag) => {
                    let targets = self.windows.get(&id).map(Win::selected_items_cloned).unwrap_or_default();
                    for it in &targets {
                        let _ = self.library.set_user_tag(it.key, &tag, false);
                        if self.settings.write_xmp_ratings
                            && let Ok(s) = self.session.try_lock()
                        {
                            let _ = s.sync_item_xmp(it.key, &it.path, true);
                        }
                    }
                    self.refresh_snapshot(None);
                }

                // ---- Viewer, Diagnostics, Overlays & Video ----
                Action::SelectFilmstripIndex(idx) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.set_selected(Some(idx), true);
                    }
                }
                Action::ViewerClose => {
                    let roots_empty = self.snapshot.roots.is_empty();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.tab_mut().viewing = false;
                        win.ui.focus_mode = false;
                        let mode = win.desired_mode(roots_empty);
                        win.layer.set_mode(mode);
                        win.sync_video_player();
                        win.grid.publish();
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                }
                Action::ViewerToggleZoom { pos } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts)
                    {
                        let s = win.window.scale_factor() as f32;
                        let vp = [rect.width() * s, rect.height() * s];
                        let img = win.viewer_image_px();
                        win.viewer.toggle_fit_or_actual([pos[0] * s, pos[1] * s], vp, img);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::ViewerSetFit => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer.set_fit();
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::ViewerSetActual => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.viewer.set_actual(1.0);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::ViewerPanToNormalized(center) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts)
                    {
                        let s = win.window.scale_factor() as f32;
                        let vp = [rect.width() * s, rect.height() * s];
                        let img = win.viewer_image_px();
                        win.viewer.pan_to_normalized(center, vp, img);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::ViewerZoom { factor, pos } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts)
                    {
                        let s = win.window.scale_factor() as f32;
                        let vp = [rect.width() * s, rect.height() * s];
                        let img = win.viewer_image_px();
                        win.viewer.zoom_by(factor, [pos[0] * s, pos[1] * s], vp, img);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::ViewerPan { delta } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts)
                    {
                        let s = win.window.scale_factor() as f32;
                        let vp = [rect.width() * s, rect.height() * s];
                        let img = win.viewer_image_px();
                        win.viewer.pan_by([delta[0] * s, delta[1] * s], vp, img);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                }
                Action::SetCompare(choice) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.set_compare(choice);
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
                        win.ui.overlay_tool = tool;
                        win.active_brush_stroke_open = false;
                        win.dirty = true;
                    }
                }
                Action::VideoTogglePlay => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((_, player)) = &mut win.video_player
                    {
                        player.toggle_play();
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

                // ---- Develop, Solvers, AI Masks, LookMatch, LUTs, History, Copy/Paste, Snapshots, Styles, Virtual Copies ----
                Action::DevelopPreview { recipe, wb_dragging } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &mut win.active_edit
                    {
                        edit.recipe = recipe.clone();
                        win.viewer.set_recipe(recipe, wb_dragging);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                        }
                        win.dirty = true;
                    }
                }
                Action::DevelopCommit(recipe) => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.commit_recipe(&lib, recipe);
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
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.commit_recipe(&lib, EditRecipe::default());
                    }
                }
                Action::DevelopSyncToSelected => {
                    let payload = self.windows.get(&id).and_then(|win| {
                        let recipe = win.active_edit.as_ref()?.recipe.normalized();
                        let keys = win.selected_file_keys();
                        (!keys.is_empty()).then_some((recipe, keys))
                    });
                    if let Some((recipe, keys)) = payload {
                        for key in keys {
                            Win::persist_edit(&self.library, key, None, &recipe);
                            self.schedule_edited_thumb_for_item(key, recipe.clone());
                        }
                        self.refresh_snapshot(None);
                    }
                }
                Action::AutoLight => self.run_auto_light(id),
                Action::AutoWhiteBalance => self.run_auto_wb(id),
                Action::AutoStraighten => self.run_auto_straighten(id),
                Action::PickWhiteBalanceAt(pt) => self.run_pick_wb(id, pt),
                Action::SampleColorRangeAt { layer_idx, component_idx, point } => {
                    self.run_sample_color_range(id, layer_idx, component_idx, point);
                }
                Action::RequestAiMask { layer_idx, kind } => self.run_request_ai_mask(id, layer_idx, kind),
                Action::SetPortraitSliders { sliders, commit } => {
                    self.ensure_portrait_face_masks_for_window(id);
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(edit) = &win.active_edit
                    {
                        let mut recipe = edit.recipe.clone();
                        sliders.sync_into_recipe(&mut recipe, None);
                        if commit {
                            win.commit_recipe(&lib, recipe);
                        } else if let Some(edit_mut) = &mut win.active_edit {
                            edit_mut.recipe = recipe.clone();
                            win.viewer.set_recipe(recipe, false);
                            if win.viewer.publish() {
                                win.renderer.request_frame();
                            }
                            win.dirty = true;
                        }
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
                        apply_brush_dab_to_recipe(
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
                        );
                        win.active_brush_stroke_open = !finished;
                        if finished {
                            win.commit_recipe(&lib, recipe);
                        } else if let Some(edit_mut) = &mut win.active_edit {
                            edit_mut.recipe = recipe.clone();
                            win.viewer.set_recipe(recipe, false);
                            if win.viewer.publish() {
                                win.renderer.request_frame();
                            }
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
                        match load_cube_lut(&file) {
                            Ok((name, digest, cube)) => {
                                self.custom_luts.insert(cube);
                                let lib = Arc::clone(&self.library);
                                if let Some(win) = self.windows.get_mut(&id)
                                    && let Some(edit) = &win.active_edit
                                {
                                    win.viewer
                                        .set_lut_resolver(Some(Arc::clone(&self.custom_luts) as Arc<dyn LutResolver>));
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
                    if let Some(meta) = self.film_luts_ui.iter().find(|l| l.id == lut_id).cloned() {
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
                Action::OpenExportLutSheet => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.export_lut_sheet.open = true;
                        win.ui.export_lut_sheet.status = None;
                        win.dirty = true;
                    }
                }
                Action::RunExportLut { cube_size, lumix_photo_style, title, destination } => {
                    let file_key = self.windows.get(&id).and_then(|w| w.active_edit.as_ref().map(|e| e.file_key));
                    if let Some(fk) = file_key {
                        let opts = ExportLutOptions {
                            size: cube_size.clamp(17, 65) as usize,
                            lumix_realtime_lut: lumix_photo_style,
                            title: Some(title.clone()),
                            ..ExportLutOptions::default()
                        };
                        let res = self
                            .session
                            .lock()
                            .ok()
                            .map(|mut s| s.export_cube_lut(fk, &destination, &opts));
                        if let Some(res) = res
                            && let Some(win) = self.windows.get_mut(&id)
                        {
                            win.ui.export_lut_sheet.status = Some(match res {
                                Ok((bytes, warnings)) => {
                                    if warnings.is_empty() {
                                        format!("Exported {} ({:.1} KB)", destination.display(), bytes as f64 / 1024.0)
                                    } else {
                                        format!("Exported ({:.1} KB) · {}", bytes as f64 / 1024.0, warnings.join("; "))
                                    }
                                }
                                Err(e) => format!("LUT export error: {e}"),
                            });
                            win.dirty = true;
                        }
                    }
                }
                Action::PickLookMatchReferenceImage => {
                    if let Some(file) = rfd::FileDialog::new()
                        .set_title("Choose Reference Image")
                        .add_filter("Images", &["jpg", "jpeg", "png", "tif", "tiff", "heic", "webp"])
                        .pick_file()
                    {
                        let ref_name = file
                            .file_stem()
                            .map_or_else(|| "Reference".to_owned(), |s| s.to_string_lossy().into_owned());
                        if let Ok((w, h, rgba)) = decode_image_file_srgb(&*self.fs, &file, 512) {
                            let view = Rgba8ImageView { width: w, height: h, data: &rgba };
                            let hash = format!("ref:{}:{w}x{h}", file.display());
                            let profile = self
                                .session
                                .lock()
                                .ok()
                                .map(|mut s| s.extract_reference_look(&hash, 1, &view));
                            if let Some(profile) = profile
                                && let Some(win) = self.windows.get_mut(&id)
                            {
                                win.active_look_profile = Some((ref_name, profile));
                                win.dirty = true;
                            }
                        }
                    }
                }
                Action::ApplyLookMatchTake(take) => self.run_apply_look_match_take(id, take),
                Action::SaveReferenceLook(name) => {
                    let trimmed = name.trim();
                    let profile = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.active_look_profile.as_ref().map(|(_, p)| p.clone()));
                    if !trimmed.is_empty()
                        && let Some(prof) = profile
                        && let Ok(mut s) = self.session.lock()
                        && let Err(e) = s.save_reference_look(
                            trimmed,
                            &prof,
                            mirume_develop::look_match::LookMatchTake::Balanced,
                        )
                    {
                        eprintln!("mirume: save_reference_look: {e}");
                    }
                    self.refresh_session_views();
                    self.mark_all_dirty();
                }
                Action::ApplySavedReferenceLook { id: look_id, take } => {
                    let loaded = self.session.try_lock().ok().and_then(|s| {
                        let meta = s.saved_reference_looks().into_iter().find(|l| l.id == look_id)?;
                        let prof = s.load_reference_look_profile(&look_id)?;
                        Some((meta.name, prof))
                    });
                    if let Some((name, prof)) = loaded {
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.active_look_profile = Some((name, prof));
                        }
                        self.run_apply_look_match_take(id, take);
                    }
                }
                Action::DeleteSavedReferenceLook(look_id) => {
                    if let Ok(mut s) = self.session.lock() {
                        let _ = s.delete_reference_look(&look_id);
                    }
                    self.refresh_session_views();
                    self.mark_all_dirty();
                }
                Action::CopyEdits => {
                    if let Some(recipe) = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.active_edit.as_ref().map(|e| e.recipe.normalized()))
                    {
                        self.copied_recipe = Some(recipe);
                        self.mark_all_dirty();
                    }
                }
                Action::PasteEditsAll => {
                    if let Some(src) = self.copied_recipe.clone() {
                        let lib = Arc::clone(&self.library);
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.commit_recipe(&lib, src);
                        }
                    }
                }
                Action::PasteEditsSelective(opts) => {
                    if let Some(src) = self.copied_recipe.clone() {
                        let lib = Arc::clone(&self.library);
                        if let Some(win) = self.windows.get_mut(&id) {
                            let current = win.active_edit.as_ref().map(|e| e.recipe.clone()).unwrap_or_default();
                            let merged = apply_selective_paste(&current, &src, &opts);
                            win.commit_recipe(&lib, merged);
                        }
                    }
                }
                Action::CreateSnapshot(name) => {
                    let trimmed = name.trim();
                    if !trimmed.is_empty()
                        && let Some((file_key, copy_id, bytes)) = self.windows.get(&id).and_then(|w| {
                            let e = w.active_edit.as_ref()?;
                            let b = e.recipe.normalized().canonical_json_bytes().ok();
                            Some((e.file_key, e.copy_id.clone(), b))
                        })
                    {
                        let _ = self.library.create_edit_snapshot(file_key, copy_id.as_deref(), trimmed, bytes.as_deref());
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
                    let _ = self.library.delete_edit_snapshot(&snap_id);
                    self.mark_all_dirty();
                }
                Action::SaveStyle(name) => {
                    let trimmed = name.trim();
                    if !trimmed.is_empty()
                        && let Some(bytes) = self.windows.get(&id).and_then(|w| {
                            w.active_edit.as_ref()?.recipe.normalized().canonical_json_bytes().ok()
                        })
                    {
                        let _ = self.library.create_edit_style(trimmed, "user", &bytes);
                        self.refresh_snapshot(None);
                    }
                }
                Action::ApplyStyle(style_id) => {
                    if let Some(recipe) = self
                        .snapshot
                        .styles
                        .iter()
                        .find(|s| s.id == style_id)
                        .and_then(|s| EditRecipe::from_json_bytes(&s.recipe).ok())
                    {
                        let lib = Arc::clone(&self.library);
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.commit_recipe(&lib, recipe);
                        }
                    }
                }
                Action::DeleteStyle(style_id) => {
                    let _ = self.library.delete_edit_style(&style_id);
                    self.refresh_snapshot(None);
                }
                Action::ImportStyleFile => {
                    if let Some(file) = rfd::FileDialog::new()
                        .set_title("Import Mirume Style")
                        .add_filter("Mirume Style", &["mirumestyle"])
                        .pick_file()
                    {
                        if let Ok(mut s) = self.session.lock()
                            && let Err(e) = s.import_style_file(&file)
                        {
                            eprintln!("mirume: import_style_file: {e}");
                        }
                        self.refresh_snapshot(None);
                    }
                }
                Action::ExportStyleFile(style_id) => {
                    if let Some(folder) =
                        rfd::FileDialog::new().set_title("Export Mirume Style").pick_folder()
                        && let Ok(s) = self.session.lock()
                        && let Err(e) = s.export_style_file(&style_id, &folder)
                    {
                        eprintln!("mirume: export_style_file: {e}");
                    }
                }
                Action::CreateVirtualCopy => self.create_virtual_copy(id),
                Action::SelectVirtualCopy(copy_id) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.active_copy_id = copy_id;
                        win.dirty = true;
                    }
                }
                Action::DeleteVirtualCopy(copy_id) => {
                    let _ = self.library.delete_virtual_copy(&copy_id);
                    if let Some(win) = self.windows.get_mut(&id) {
                        if win.active_copy_id.as_deref() == Some(copy_id.as_str()) {
                            win.active_copy_id = None;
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
                    let req = self.windows.get_mut(&id).and_then(|win| {
                        let selected = win.selected_items_cloned();
                        if selected.is_empty() {
                            return None;
                        }
                        let ext = format.extension();
                        let specs: Vec<ExportItemSpec> = if selected.len() == 1 {
                            let item = &selected[0];
                            let recipe = win.active_edit.as_ref().map(|e| e.recipe.clone()).unwrap_or_default();
                            vec![ExportItemSpec {
                                source_path: item.path.clone(),
                                kind: item.kind,
                                orientation: item.orientation,
                                recipe,
                                output_filename: filename,
                            }]
                        } else {
                            selected
                                .iter()
                                .map(|item| {
                                    let recipe = self
                                        .library
                                        .file_edit(item.key)
                                        .ok()
                                        .flatten()
                                        .and_then(|r| EditRecipe::from_json_bytes(&r.recipe).ok())
                                        .unwrap_or_default();
                                    let stem = item
                                        .path
                                        .file_stem()
                                        .map(|s| s.to_string_lossy().into_owned())
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| format!("photo-{}", item.key));
                                    ExportItemSpec {
                                        source_path: item.path.clone(),
                                        kind: item.kind,
                                        orientation: item.orientation,
                                        recipe,
                                        output_filename: format!("{stem}.{ext}"),
                                    }
                                })
                                .collect()
                        };
                        win.ui.export_sheet.status = Some("Exporting…".to_owned());
                        win.dirty = true;
                        Some(ExportRequest {
                            protected_roots: self.snapshot.roots.clone(),
                            items: specs,
                            format,
                            quality,
                            resize,
                            resize_px,
                            resize_percent,
                            destination,
                        })
                    });
                    if let Some(req) = req {
                        let fs = Arc::clone(&self.fs);
                        let gpu = self.gpu.clone();
                        let proxy = self.proxy.clone();
                        let _ = std::thread::Builder::new().name("mirume-export".into()).spawn(move || {
                            let result = run_export_job(&*fs, &req, gpu.as_deref());
                            let _ = proxy.send_event(UserEvent::ExportFinished { window: id, result });
                        });
                    }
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
                    let gpu = self.gpu.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-multi-export".into()).spawn(move || {
                        let p2 = proxy.clone();
                        let result = run_multi_recipe_export_job(
                            &*fs,
                            &library,
                            &roots,
                            &selected,
                            &preset_lib,
                            chosen_folder.as_deref(),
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
                        let scope = win.tab().scope.clone();
                        win.workspace.new_tab(scope);
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::DuplicateTab(tab_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.duplicate_tab(tab_id).is_some()
                    {
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::SelectTab(tab_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.select_tab(tab_id)
                    {
                        win.active_copy_id = None;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::CloseTab(tab_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.close_tab(tab_id)
                    {
                        win.active_copy_id = None;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::CloseOtherTabs(keep_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.close_other_tabs(keep_id)
                    {
                        win.active_copy_id = None;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::ReopenClosedTab => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.reopen_closed_tab().is_some()
                    {
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::ToggleSplit => {
                    let roots_empty = self.snapshot.roots.is_empty();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let next = !win.tab().split;
                        win.tab_mut().split = next;
                        if next {
                            win.ui.focus_mode = false;
                            if win.selected.is_none() && !win.items.is_empty() {
                                win.set_selected(Some(0), true);
                            }
                        }
                        let mode = win.desired_mode(roots_empty);
                        win.layer.set_mode(mode);
                        win.sync_video_player();
                        win.grid.publish();
                        win.viewer.publish();
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                }
                Action::SplitFocusedPane(axis) => {
                    let roots_empty = self.snapshot.roots.is_empty();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let cur_viewing = win.is_viewing();
                        win.workspace.split_focused_pane(axis, !cur_viewing, true);
                        win.ui.focus_mode = false;
                        win.sync_items(&self.snapshot);
                        let mode = win.desired_mode(roots_empty);
                        win.layer.set_mode(mode);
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
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.focus_pane(pane_id)
                    {
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::FocusPaneInDirection(dir) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.focus_pane_in_direction(dir)
                    {
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::ToggleLinkPanes(pane_id) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let target_pane = if pane_id == 0 { win.workspace.focused_pane_id } else { pane_id };
                        if win.workspace.toggle_link_pane(target_pane) {
                            let cur_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
                            win.workspace.sync_linked_selection(cur_key);
                            win.dirty = true;
                        }
                    }
                }
                Action::MoveTabToPane { tab_id, target_pane_id, split } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.workspace.move_tab_to_pane(tab_id, target_pane_id, split)
                    {
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::TearOffTabToNewWindow(tab_id) => {
                    let torn = self.windows.get_mut(&id).and_then(|win| {
                        let tab = win.workspace.tear_off_tab(tab_id)?;
                        win.sync_items(&self.snapshot);
                        Some(tab)
                    });
                    if let Some(tab) = torn {
                        self.open_window_with_tab(event_loop, Some(tab));
                    }
                }

                // ---- Settings: Cache, Immich & Team ----
                Action::ClearThumbnailCache => {
                    if self.thumbs.clear().is_ok() {
                        for win in self.windows.values_mut() {
                            win.filmstrip_thumbs.clear();
                            win.layer.refresh_thumbnails();
                            win.renderer.request_frame();
                        }
                        self.refresh_snapshot(None);
                        self.spawn_session_job(vec![(catalog::LIBRARY_THUMBNAILS, vec![])]);
                    }
                }
                Action::ImmichSaveConfig { server_url, api_key, publish_edits, edits_root, path_mappings } => {
                    let cfg = ImmichConfigInput {
                        account_id: "default".to_owned(),
                        server_url: server_url.clone(),
                        api_key,
                        path_mappings: path_mappings.clone(),
                    };
                    let res = self.session.lock().ok().map(|mut s| s.immich_save_config(&cfg));
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.immich_settings.server_url = server_url;
                        win.ui.immich_settings.publish_edits = publish_edits;
                        win.ui.immich_settings.edits_root = edits_root;
                        win.ui.immich_settings.path_mappings = path_mappings;
                        win.ui.immich_settings.api_key_draft.clear();
                        match res {
                            Some(Ok(_)) => {
                                win.ui.immich_settings.has_saved_key = true;
                                win.ui.immich_settings.status = Some("Saved Immich configuration".to_owned());
                            }
                            Some(Err(e)) => {
                                win.ui.immich_settings.status = Some(format!("Immich save error: {e}"));
                            }
                            None => {}
                        }
                        win.dirty = true;
                    }
                    self.refresh_snapshot(None);
                }
                Action::ImmichTestConnection => {
                    let (server_url, key_opt) = self
                        .windows
                        .get(&id)
                        .map(|w| {
                            let draft = w.ui.immich_settings.api_key_draft.trim().to_owned();
                            (w.ui.immich_settings.server_url.clone(), (!draft.is_empty()).then_some(draft))
                        })
                        .unwrap_or_default();
                    let session = Arc::clone(&self.session);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-immich-test".into()).spawn(move || {
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        let (connected, status) = match s.immich_test_connection("default", &server_url, key_opt.as_deref()) {
                            Ok((about, user)) => (
                                Some(true),
                                format!(
                                    "Connected as {} (Immich {}.{}.{})",
                                    user.name, about.version.major, about.version.minor, about.version.patch
                                ),
                            ),
                            Err(e) => (Some(false), format!("Connection failed: {e}")),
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
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.immich_settings.syncing = true;
                        win.ui.immich_settings.status = Some("Syncing Immich mirror…".to_owned());
                        win.dirty = true;
                    }
                    let session = Arc::clone(&self.session);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-immich-sync".into()).spawn(move || {
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        let (connected, status) = match s.immich_sync_now("default") {
                            Ok(rep) => (
                                Some(true),
                                format!(
                                    "Synced {} assets, {} albums ({} deleted)",
                                    rep.assets_seen, rep.albums, rep.assets_deleted
                                ),
                            ),
                            Err(e) => (None, format!("Immich sync failed: {e}")),
                        };
                        let _ = proxy.send_event(UserEvent::ImmichStatus {
                            window: Some(id),
                            connected,
                            status,
                            refresh: true,
                        });
                    });
                }
                Action::ImmichFindMyMappings => {
                    let discovered = self
                        .session
                        .lock()
                        .ok()
                        .and_then(|s| s.immich_find_my_mappings("default", &[]).ok())
                        .unwrap_or_default();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let found = discovered.len();
                        for d in discovered {
                            let pair = (d.mapping.server_prefix, PathBuf::from(d.mapping.local_prefix));
                            if !win.ui.immich_settings.path_mappings.contains(&pair) {
                                win.ui.immich_settings.path_mappings.push(pair);
                            }
                        }
                        win.ui.immich_settings.status = Some(format!("Discovered {found} local mount mappings"));
                        win.dirty = true;
                    }
                }
                Action::ImmichPublishSelectedEdits => {
                    let info = self.windows.get(&id).and_then(|w| {
                        let edits_root = w.ui.immich_settings.edits_root.clone()?;
                        let items = w.selected_items_cloned();
                        (!items.is_empty()).then_some((edits_root, items))
                    });
                    if let Some((edits_root, items)) = info {
                        let mut published = 0usize;
                        let mut last_err = None;
                        let cfg = PublishConfig {
                            edits_root,
                            enabled: true,
                            paused: false,
                            format: PublishFormat::Jpeg,
                            rest_seconds: 0.0,
                            library_id: None,
                        };
                        let root_map: HashMap<i64, PathBuf> = self
                            .library
                            .roots()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|r| (r.key, PathBuf::from(r.path)))
                            .collect();
                        for item in &items {
                            let Some(root_path) = root_map.get(&item.root_key).cloned() else {
                                continue;
                            };
                            let recipe = self
                                .library
                                .file_edit(item.key)
                                .ok()
                                .flatten()
                                .and_then(|r| EditRecipe::from_json_bytes(&r.recipe).ok())
                                .unwrap_or_default();
                            if recipe.is_identity() {
                                continue;
                            }
                            let Ok((w, h, _, rgba)) = decode_item_pixels(&*self.fs, item, u32::MAX) else {
                                continue;
                            };
                            let tiles = mirume_develop::TileImage::from_rgba8_srgb(w, h, &rgba);
                            let cand = PublishCandidate {
                                file_id: item.key.to_string(),
                                copy_id: String::new(),
                                copy_number: 0,
                                root_path,
                                relative_path: item.rel_path.clone(),
                                original_immich_asset_id: None,
                                recipe_hash: recipe.content_hash(),
                                recipe,
                            };
                            if let Ok(s) = self.session.lock() {
                                match s.immich_publish_edit("default", &cand, &tiles, &cfg) {
                                    Ok(_) => published += 1,
                                    Err(e) => last_err = Some(e.to_string()),
                                }
                            }
                        }
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.immich_settings.status = Some(match last_err {
                                Some(e) if published == 0 => format!("Publish error: {e}"),
                                _ => format!("Published {published} __edit renders"),
                            });
                            win.dirty = true;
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
                    if let Some(claim) = &mut self.team_claim {
                        if claim.claimed_by_self {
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
                    if let Ok(mut s) = self.session.lock() {
                        let _ = s.team_mut().force_read_again();
                    }
                    self.refresh_snapshot(None);
                }
                Action::TeamLeave => {
                    self.spawn_session_job(vec![(catalog::TEAM_LEAVE, vec![])]);
                }
                _ => {}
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
            self.copy_text_for_window(id, &paths.join("\n"));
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
        if let Ok((w, h, linear, _)) = decode_item_pixels(&*self.fs, &item, 512) {
            let solved = self
                .session
                .lock()
                .ok()
                .map(|s| s.solve_auto_light_for_pixels(&linear, w, h, &base));
            if let Some(next) = solved {
                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.commit_recipe(&lib, next);
                }
            }
        }
    }

    fn run_auto_wb(&mut self, id: WindowId) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        if let Ok((w, h, linear, _)) = decode_item_pixels(&*self.fs, &item, 512) {
            let wb = estimate_auto_wb(&linear, w, h, base.white_balance);
            let mut next = base;
            next.white_balance = Some(wb);
            let lib = Arc::clone(&self.library);
            if let Some(win) = self.windows.get_mut(&id) {
                win.commit_recipe(&lib, next);
            }
        }
    }

    fn run_auto_straighten(&mut self, id: WindowId) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        if let Ok((w, h, linear, _)) = decode_item_pixels(&*self.fs, &item, 512)
            && let Ok(s) = self.session.lock()
            && let Some(angle) = s.estimate_auto_straighten_for_pixels(&linear, w, h)
        {
            let mut next = base;
            let mut geo = next.geometry.unwrap_or_default();
            geo.angle = angle;
            next.geometry = Some(geo);
            let lib = Arc::clone(&self.library);
            if let Some(win) = self.windows.get_mut(&id) {
                win.commit_recipe(&lib, next);
            }
        }
    }

    fn run_pick_wb(&mut self, id: WindowId, pt: mirume_develop::NormalizedPoint) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        if let Ok((w, h, linear, _)) = decode_item_pixels(&*self.fs, &item, 512) {
            let wb = pick_white_balance_at(&linear, w, h, pt, base.white_balance);
            let mut next = base;
            next.white_balance = Some(wb);
            let lib = Arc::clone(&self.library);
            if let Some(win) = self.windows.get_mut(&id) {
                win.commit_recipe(&lib, next);
            }
        }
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
        if let Ok((w, h, linear, _)) = decode_item_pixels(&*self.fs, &item, 512) {
            let range = sample_color_range_at(&linear, w, h, pt);
            let mut next = base;
            set_color_range_on_recipe(&mut next, layer_idx, component_idx, range);
            let lib = Arc::clone(&self.library);
            if let Some(win) = self.windows.get_mut(&id) {
                win.commit_recipe(&lib, next);
            }
        }
    }

    fn run_request_ai_mask(&mut self, id: WindowId, layer_idx: usize, kind: AiMaskRequestKind) {
        let Some((item, base)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            let base = w.active_edit.as_ref()?.recipe.clone();
            Some((item, base))
        }) else {
            return;
        };
        if let Ok((w, h, _, rgba)) = decode_item_pixels(&*self.fs, &item, 512) {
            let view = Rgba8ImageView { width: w, height: h, data: &rgba };
            let hash = format!("item:{}:{}", item.key, item.size);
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
            let computed = self.session.lock().ok().map(|mut s| {
                let mask = s.compute_ai_mask(&hash, orient, &view, &req).ok();
                let faces = s.detect_faces_for_image(&hash, orient, &view).ok().is_some_and(|f| !f.is_empty());
                (mask, faces)
            });
            let mut next = base;
            set_ai_mask_component_on_recipe(&mut next, layer_idx, &kind);
            let lib = Arc::clone(&self.library);
            if let Some(win) = self.windows.get_mut(&id) {
                if let Some((mask_opt, has_faces)) = computed {
                    win.has_faces = has_faces;
                    if let Some(mask) = mask_opt {
                        match &kind {
                            AiMaskRequestKind::Subject => win.external_masks.subject = Some(mask),
                            AiMaskRequestKind::People => win.external_masks.people = Some(mask),
                            AiMaskRequestKind::Select { positive, negative } => {
                                let sel = AiSelection {
                                    include: positive.clone(),
                                    exclude: negative.clone(),
                                };
                                if let Some(existing) = win.external_masks.selections.iter_mut().find(|(s, _)| *s == sel) {
                                    existing.1 = mask;
                                } else {
                                    win.external_masks.selections.push((sel, mask));
                                }
                            }
                            AiMaskRequestKind::Face(part) => {
                                win.external_masks
                                    .faces
                                    .insert(FaceRegion { part: *part, face: None }, mask);
                            }
                        }
                        win.viewer.set_external_masks(Some(Arc::new(win.external_masks.clone())));
                    }
                }
                win.commit_recipe(&lib, next);
            }
        }
    }

    fn ensure_portrait_face_masks_for_window(&mut self, id: WindowId) {
        let Some((already_loaded, item)) = self.windows.get(&id).and_then(|w| {
            let item = w.selected.and_then(|i| w.items.get(i))?.clone();
            Some((!w.external_masks.faces.is_empty(), item))
        }) else {
            return;
        };
        if already_loaded {
            return;
        }
        if let Ok((w, h, _, rgba)) = decode_item_pixels(&*self.fs, &item, 512) {
            let view = Rgba8ImageView { width: w, height: h, data: &rgba };
            let hash = format!("item:{}:{}", item.key, item.size);
            let orient = item.orientation.unwrap_or(1) as u8;
            let parts = [FacePart::Skin, FacePart::Eyes, FacePart::Irises, FacePart::Teeth, FacePart::Lips];
            let masks = self.session.lock().ok().map(|mut s| {
                let has_faces = s.detect_faces_for_image(&hash, orient, &view).ok().is_some_and(|f| !f.is_empty());
                let mut out = Vec::new();
                if has_faces {
                    for part in parts {
                        if let Ok(m) = s.compute_ai_mask(&hash, orient, &view, &SessionAiMaskKind::Face(part)) {
                            out.push((part, m));
                        }
                    }
                }
                (has_faces, out)
            });
            if let Some((has_faces, out)) = masks
                && let Some(win) = self.windows.get_mut(&id)
            {
                win.has_faces = has_faces;
                for (part, m) in out {
                    win.external_masks.faces.insert(FaceRegion { part, face: None }, m);
                }
                if !win.external_masks.faces.is_empty() {
                    win.viewer.set_external_masks(Some(Arc::new(win.external_masks.clone())));
                }
            }
        }
    }

    fn schedule_edited_thumb_for_window(&self, id: WindowId) {
        let Some((file_key, copy_id, recipe)) = self.windows.get(&id).and_then(|w| {
            let e = w.active_edit.as_ref()?;
            Some((e.file_key, e.copy_id.clone(), e.recipe.clone()))
        }) else {
            return;
        };
        if copy_id.is_some() {
            return;
        }
        self.schedule_edited_thumb_for_item(file_key, recipe);
    }

    fn schedule_edited_thumb_for_item(&self, file_key: i64, recipe: EditRecipe) {
        if recipe.is_visually_neutral() {
            let _ = self.proxy.send_event(UserEvent::EditedThumbReady { file_key, jpeg: None });
            return;
        }
        let thumbs = Arc::clone(&self.thumbs);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-edited-thumb".into()).spawn(move || {
            let Ok(Some(orig_bytes)) = thumbs.get(file_key) else { return };
            let mut scratch = DecoderScratch::new();
            let Ok(decoded) = scratch.decode_jpeg_bytes(&orig_bytes, EDITED_THUMB_MAX_EDGE) else { return };
            // `thumbs.sqlite` thumbnails are already upright (`orientation = 1`).
            if let Ok(jpeg) = render_edited_thumbnail_jpeg(&decoded, 1, &recipe, EDITED_THUMB_MAX_EDGE) {
                let _ = proxy.send_event(UserEvent::EditedThumbReady { file_key, jpeg: Some(jpeg) });
            }
        });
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
        if let Ok((w, h, _, rgba)) = decode_item_pixels(&*self.fs, &item, 512) {
            let view = Rgba8ImageView { width: w, height: h, data: &rgba };
            let hash = format!("item:{}:{}", item.key, item.size);
            let orient = item.orientation.unwrap_or(1) as u8;
            let predicted = self.session.lock().ok().and_then(|mut s| {
                s.predict_look_match_takes(&profile, &ref_name, &hash, orient, &view, &base)
                    .ok()
                    .and_then(|mut map| map.remove(&take))
            });
            if let Some(recipe) = predicted {
                let lib = Arc::clone(&self.library);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.commit_recipe(&lib, recipe);
                }
            }
        }
    }

    fn handle_opened_paths(&mut self, window: Option<WindowId>, paths: Vec<PathBuf>) {
        let mut folders_to_add = Vec::new();
        for path in paths {
            match classify_opened_path(&path) {
                OpenedFileKind::Project => {
                    if let Ok(mut s) = self.session.lock()
                        && let Err(e) = s.open_project(&path)
                    {
                        eprintln!("mirume: open project {}: {e}", path.display());
                    }
                    self.refresh_session_views();
                    self.mark_all_dirty();
                }
                OpenedFileKind::Style => {
                    if let Ok(mut s) = self.session.lock()
                        && let Err(e) = s.import_style_file(&path)
                    {
                        eprintln!("mirume: import style {}: {e}", path.display());
                    }
                    self.refresh_snapshot(None);
                }
                OpenedFileKind::CubeLut => {
                    let target = window.or(self.focused).or_else(|| self.order.first().copied());
                    if let Some(wid) = target
                        && let Ok((name, digest, cube)) = load_cube_lut(&path)
                    {
                        self.custom_luts.insert(cube);
                        let lib = Arc::clone(&self.library);
                        if let Some(win) = self.windows.get_mut(&wid)
                            && let Some(edit) = &win.active_edit
                        {
                            win.viewer
                                .set_lut_resolver(Some(Arc::clone(&self.custom_luts) as Arc<dyn LutResolver>));
                            let mut recipe = edit.recipe.clone();
                            apply_lut_to_recipe(&mut recipe, 0, name, digest);
                            win.commit_recipe(&lib, recipe);
                        }
                    }
                }
                OpenedFileKind::FolderOrMedia => {
                    if let Some(dir) = if path.is_dir() { Some(path) } else { path.parent().map(PathBuf::from) } {
                        folders_to_add.push(dir);
                    }
                }
            }
        }
        if !folders_to_add.is_empty() {
            folders_to_add.sort();
            folders_to_add.dedup();
            let mut jobs: Vec<_> = folders_to_add
                .into_iter()
                .map(|p| (catalog::LIBRARY_ADD_FOLDER, vec![p.to_string_lossy().into_owned()]))
                .collect();
            jobs.push((catalog::LIBRARY_SCAN, vec![]));
            if self.args.bench.is_none() {
                jobs.push((catalog::LIBRARY_THUMBNAILS, vec![]));
            }
            self.spawn_session_job(jobs);
        }
    }

    fn apply_rating_to_selected(&mut self, id: WindowId, rating: u8) {
        let targets: Vec<(i64, PathBuf)> = self
            .windows
            .get(&id)
            .map(|win| {
                let keys = win.selected_file_keys();
                win.items
                    .iter()
                    .filter(|it| keys.contains(&it.key))
                    .map(|it| (it.key, it.path.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        let clamped = rating.min(5);
        let db_r = (clamped > 0).then_some(clamped);
        let write_xmp = self.settings.write_xmp_ratings;
        let mut any_updated = false;
        for (key, path) in &targets {
            if let Err(e) =
                rate_file_with_xmp(&*self.fs, &self.gate, &self.library, path, *key, clamped, write_xmp)
            {
                eprintln!("mirume: item.rate: {e}");
                continue;
            }
            any_updated = true;
            for it in &mut self.snapshot.items {
                if it.key == *key {
                    it.rating = db_r;
                }
            }
            for win in self.windows.values_mut() {
                for it in &mut win.items {
                    if it.key == *key {
                        it.rating = db_r;
                    }
                }
                win.dirty = true;
            }
        }
        #[cfg(target_os = "macos")]
        if any_updated && clamped > 0 && self.settings.rating_chime {
            mac::play_rating_chime(clamped);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = any_updated;
    }

    fn toggle_reject_selected(&mut self, id: WindowId) {
        let targets: Vec<(i64, bool)> = self
            .windows
            .get(&id)
            .map(|win| {
                let keys = win.selected_file_keys();
                win.items
                    .iter()
                    .filter(|it| keys.contains(&it.key))
                    .map(|it| (it.key, it.is_rejected))
                    .collect()
            })
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        let any_unrejected = targets.iter().any(|(_, rej)| !*rej);
        for (key, _) in targets {
            let _ = self.library.set_rejected(key, any_unrejected);
        }
        self.refresh_snapshot(None);
    }

    fn set_label_selected(&mut self, id: WindowId, label: Option<&str>) {
        let targets = self.windows.get(&id).map(Win::selected_items_cloned).unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        for it in &targets {
            let _ = self.library.set_label(it.key, label);
            if self.settings.write_xmp_ratings
                && let Ok(s) = self.session.try_lock()
            {
                let _ = s.sync_item_xmp(it.key, &it.path, true);
            }
        }
        self.refresh_snapshot(None);
    }

    fn toggle_bin_selected(&mut self, id: WindowId) {
        let targets: Vec<(i64, bool)> = self
            .windows
            .get(&id)
            .map(|win| {
                let keys = win.selected_file_keys();
                win.items
                    .iter()
                    .filter(|it| keys.contains(&it.key))
                    .map(|it| (it.key, it.is_binned))
                    .collect()
            })
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        let any_unbinned = targets.iter().any(|(_, b)| !*b);
        for (key, _) in targets {
            let _ = self.library.set_binned(key, any_unbinned);
        }
        self.refresh_snapshot(None);
    }

    fn create_virtual_copy(&mut self, id: WindowId) {
        let info = self.windows.get(&id).and_then(|win| {
            let edit = win.active_edit.as_ref()?;
            let norm = edit.recipe.normalized();
            let (bytes, hash) = if norm.is_identity() {
                (None, None)
            } else {
                let b = norm.canonical_json_bytes().ok()?;
                let h = norm.content_hash();
                (Some(b), Some(h))
            };
            Some((edit.file_key, bytes, hash))
        });
        if let Some((file_key, bytes, hash)) = info {
            match self.library.create_virtual_copy(file_key, bytes.as_deref(), hash.as_deref()) {
                Ok(copy) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.active_copy_id = Some(copy.id);
                        win.dirty = true;
                    }
                }
                Err(e) => eprintln!("mirume: create_virtual_copy: {e}"),
            }
        }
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
        }
        if s.auto_check_updates != old.auto_check_updates {
            self.updater.set_auto_checks(s.auto_check_updates);
        }
        for win in self.windows.values_mut() {
            if s.cap_60 != old.cap_60 {
                win.renderer.set_max_fps(s.cap_60.then_some(60.0));
            }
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
    }

    fn dispatch(&mut self, event_loop: &ActiveEventLoop, window: Option<WindowId>, id: CommandId, args: Vec<String>) {
        let Some(spec) = self.registry.spec(id.0).copied() else { return };
        let target = window.or(self.focused).filter(|w| self.windows.contains_key(w));
        if spec.scope == Scope::Session {
            self.session_command(target, id, args);
            return;
        }
        match id {
            catalog::APP_QUIT => event_loop.exit(),
            catalog::APP_CHECK_UPDATES => self.updater.check_for_updates(),
            catalog::WINDOW_NEW => self.open_window(event_loop),
            catalog::WINDOW_CLOSE => {
                if let Some(t) = target {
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
                    && win.workspace.select_relative_tab(1)
                {
                    win.sync_items(&self.snapshot);
                }
            }
            catalog::TAB_PREVIOUS => {
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                    && win.workspace.select_relative_tab(-1)
                {
                    win.sync_items(&self.snapshot);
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
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                    && win.workspace.focus_next_pane(false)
                {
                    win.sync_items(&self.snapshot);
                }
            }
            catalog::PANE_FOCUS_PREV => {
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                    && win.workspace.focus_next_pane(true)
                {
                    win.sync_items(&self.snapshot);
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
            _ => {
                let library = Arc::clone(&self.library);
                let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) else { return };
                win.dirty = true;
                let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
                match id {
                    catalog::APP_ABOUT => win.ui.about_open = true,
                    catalog::APP_SETTINGS => win.ui.settings_open = true,
                    catalog::VIEW_SHORTCUTS => win.ui.shortcuts_open = !win.ui.shortcuts_open,
                    catalog::VIEW_ACTIVITY => win.ui.activity_sheet.open = !win.ui.activity_sheet.open,
                    catalog::WINDOW_FULL_SCREEN => {
                        let fs = win.window.fullscreen().is_some();
                        win.window.set_fullscreen((!fs).then_some(winit::window::Fullscreen::Borderless(None)));
                    }
                    catalog::VIEW_TOGGLE_SIDEBAR => win.ui.sidebar = !win.ui.sidebar,
                    catalog::VIEW_TOGGLE_INSPECTOR => win.ui.inspector = !win.ui.inspector,
                    catalog::VIEW_TOGGLE_EDIT => {
                        if win.ui.overlay_tool == OverlayTool::MaskBrush {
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
                            win.viewer.toggle_fit_or_actual([vp[0] * 0.5, vp[1] * 0.5], vp, img);
                            if win.viewer.publish() {
                                win.renderer.request_frame();
                            }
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
                    }
                    catalog::TOOL_BRUSH => {
                        win.ui.overlay_tool = if win.ui.overlay_tool == OverlayTool::MaskBrush {
                            OverlayTool::None
                        } else {
                            OverlayTool::MaskBrush
                        };
                    }
                    catalog::TOOL_HEAL => {
                        win.ui.overlay_tool = if win.ui.overlay_tool == OverlayTool::Heal {
                            OverlayTool::None
                        } else {
                            OverlayTool::Heal
                        };
                    }
                    catalog::TOOL_BRUSH_SIZE_DEC => {
                        win.ui.brush_radius_norm = (win.ui.brush_radius_norm * 0.85).clamp(0.004, 0.35);
                    }
                    catalog::TOOL_BRUSH_SIZE_INC => {
                        win.ui.brush_radius_norm = (win.ui.brush_radius_norm / 0.85).clamp(0.004, 0.35);
                    }
                    catalog::DEVELOP_EXPORT_SHEET => win.open_export_sheet(),
                    catalog::DEVELOP_PASTE_SELECTIVE => {
                        if self.copied_recipe.is_some() {
                            win.ui.paste_sheet.open = true;
                        }
                    }
                    catalog::VIEW_CYCLE_LOG => win.cycle_log_profile(),
                    catalog::VIDEO_TOGGLE_PLAY => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.toggle_play();
                            win.renderer.request_frame();
                        }
                    }
                    catalog::VIDEO_SHUTTLE_REVERSE => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_reverse();
                            win.renderer.request_frame();
                        }
                    }
                    catalog::VIDEO_SHUTTLE_PAUSE => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_pause();
                            win.renderer.request_frame();
                        }
                    }
                    catalog::VIDEO_SHUTTLE_FORWARD => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_forward();
                            win.renderer.request_frame();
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
                            if win.grid.publish() {
                                win.renderer.request_frame();
                            }
                        }
                    }
                    catalog::EDIT_UNDO => {
                        if win.ctx.egui_wants_keyboard_input() || !win.undo_edit(&library) {
                            win.injected.push(key(egui::Key::Z, egui::Modifiers::COMMAND));
                        }
                    }
                    catalog::EDIT_REDO => {
                        if win.ctx.egui_wants_keyboard_input() || !win.redo_edit(&library) {
                            win.injected.push(key(egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT));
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
                    jobs.push((catalog::LIBRARY_THUMBNAILS, vec![]));
                    self.spawn_session_job(jobs);
                }
            }
            catalog::LIBRARY_ADD_FOLDER => {
                self.spawn_session_job(vec![(id, args), (catalog::LIBRARY_SCAN, vec![]), (catalog::LIBRARY_THUMBNAILS, vec![])])
            }
            catalog::LIBRARY_SCAN => self.spawn_session_job(vec![(id, args), (catalog::LIBRARY_THUMBNAILS, vec![])]),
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
            catalog::SELECT_NEXT => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.step_selection(1);
                }
            }
            catalog::SELECT_PREVIOUS => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.step_selection(-1);
                }
            }
            catalog::SELECT_FIRST => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.set_selected((!win.items.is_empty()).then_some(0), true);
                }
            }
            catalog::SELECT_LAST => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.set_selected(win.items.len().checked_sub(1), true);
                }
            }
            catalog::SELECT_INDEX => {
                if let Some(i) = args.first().and_then(|s| s.parse::<usize>().ok())
                    && let Some(win) = target.and_then(|t| self.windows.get_mut(&t))
                {
                    win.set_selected(Some(i), true);
                }
            }
            catalog::VIEW_OPEN_SELECTED => {
                let roots_empty = self.snapshot.roots.is_empty();
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    if win.selected.is_none() && !win.items.is_empty() {
                        win.set_selected(Some(0), true);
                    }
                    if win.selected.is_some() {
                        let next_view = !win.is_viewing();
                        win.tab_mut().viewing = next_view;
                        if next_view {
                            win.tab_mut().split = false;
                        }
                        let mode = win.desired_mode(roots_empty);
                        win.layer.set_mode(mode);
                        win.viewer.set_current(win.selected);
                        win.sync_video_player();
                        win.viewer.publish();
                        win.grid.publish();
                        win.renderer.request_frame();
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
        let (session, registry, busy, proxy) =
            (self.session.clone(), self.registry.clone(), self.busy.clone(), self.proxy.clone());
        let spawned = std::thread::Builder::new().name("mirume-session".into()).spawn(move || {
            let mut last_scan = None;
            {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                for (id, args) in jobs {
                    if id == catalog::LIBRARY_THUMBNAILS {
                        let p = proxy.clone();
                        let res = s.generate_thumbnails_with_progress(move |done, total| {
                            if total > 0 {
                                let _ = p.send_event(UserEvent::Progress(Some(ProgressState::Thumbnails { done, total })));
                            }
                            let _ = p.send_event(UserEvent::ThumbnailsUpdated);
                        });
                        if let Err(e) = res {
                            eprintln!("mirume: {id}: {e}");
                        }
                        let _ = proxy.send_event(UserEvent::ThumbnailsUpdated);
                    } else {
                        if id == catalog::LIBRARY_SCAN {
                            let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
                        }
                        if let Err(e) = registry.run(&mut s, id.0, &args) {
                            eprintln!("mirume: {id}: {e}");
                        }
                        if id == catalog::LIBRARY_SCAN {
                            last_scan = s.last_scan().cloned();
                        }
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

fn reveal_path(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    mac::reveal(path);
    #[cfg(not(target_os = "macos"))]
    let _ = path;
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }
        trace(self.started, "resumed");
        #[cfg(target_os = "macos")]
        {
            self.look = mac::system_look();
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
        }
        trace(self.started, "menu");
        self.refresh_session_views();
        self.open_window(event_loop);
        let initial_open = self.args.open.clone();
        let has_initial_scan = !initial_open.is_empty();
        if has_initial_scan {
            self.handle_opened_paths(None, initial_open);
        } else if !self.snapshot.roots.is_empty() && self.args.bench.is_none() {
            self.spawn_session_job(vec![(catalog::LIBRARY_SCAN, vec![]), (catalog::LIBRARY_THUMBNAILS, vec![])]);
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
        if has_initial_scan {
            // Defer `--exec` until the `--open` scan has populated window items.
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
        let Some(win) = self.windows.get_mut(&id) else { return };
        if !matches!(event, WindowEvent::RedrawRequested) && win.state.on_window_event(&win.window, &event).repaint {
            if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
                eprintln!("dirty from event: {event:?}");
            }
            win.dirty = true;
        }
        match event {
            WindowEvent::CloseRequested => self.close_window(event_loop, id),
            WindowEvent::Focused(true) => {
                self.focused = Some(id);
                self.refresh_look();
                self.update_headroom(id);
            }
            WindowEvent::ThemeChanged(_) => self.refresh_look(),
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
                win.dirty = true;
            }
            WindowEvent::HoveredFileCancelled => {
                win.ui.hovered_files = 0;
                win.dirty = true;
            }
            WindowEvent::DroppedFile(path) => {
                win.ui.hovered_files = 0;
                win.dirty = true;
                self.pending_drops.push(path);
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
                if let Some(cmd) = self.menu.as_ref().and_then(|m| m.ids.get(&menu_id)).copied() {
                    self.dispatch(event_loop, None, cmd, Vec::new());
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
                self.refresh_snapshot(None);
            }
            UserEvent::ThumbnailsUpdated => {
                self.snapshot.cache_bytes = self.thumbs.total_bytes().unwrap_or(0);
                self.snapshot.thumb_sizes = self.thumbs.dimensions().unwrap_or_default();
                for win in self.windows.values_mut() {
                    win.filmstrip_thumbs.reset_missing();
                    win.layer.refresh_thumbnails();
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }
            UserEvent::Progress(p) => {
                self.progress = p;
                self.mark_all_dirty();
            }
            UserEvent::SessionChanged(last_scan) => {
                self.refresh_snapshot(last_scan);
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
            UserEvent::ImportFinished { window, activity_id, result } => {
                let detail = match &result {
                    Ok(msg) => msg.clone(),
                    Err(err) => format!("Import error: {err}"),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.import_sheet.running = false;
                    win.ui.import_sheet.status = Some(detail);
                    win.dirty = true;
                }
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
            }
            UserEvent::ImmichStatus { window, connected, status, refresh } => {
                if refresh {
                    self.refresh_snapshot(None);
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
                }
            }
            UserEvent::TeamSyncFinished => {
                self.team_sync_in_flight.store(false, Ordering::Release);
                self.refresh_snapshot(None);
            }
            UserEvent::EditedThumbReady { file_key, jpeg } => {
                for win in self.windows.values_mut() {
                    let store = win.layer.edited_thumbs();
                    match &jpeg {
                        Some(bytes) => store.insert(file_key, bytes.clone()),
                        None => {
                            store.remove(file_key);
                        }
                    }
                    win.layer.invalidate_thumb_ids(&[file_key]);
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }
            UserEvent::OpenFiles(paths) => {
                let focused = self.focused;
                self.handle_opened_paths(focused, paths);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if !self.pending_drops.is_empty() {
            let paths = std::mem::take(&mut self.pending_drops);
            let focused = self.focused;
            self.handle_opened_paths(focused, paths);
        }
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

        // Poll OS mount/unmount notifications to keep Camera Cards live in the sidebar.
        if now.duration_since(self.last_volume_poll) >= Duration::from_secs(2) {
            self.last_volume_poll = now;
            if !self.volume_watcher.poll_events().is_empty() {
                self.refresh_session_views();
                self.mark_all_dirty();
            }
        }

        // Non-blocking 10s background TeamSync when connected to a `.mirume-team` folder.
        if self.snapshot.team_status.connected
            && now.duration_since(self.last_team_sync) >= Duration::from_secs(10)
            && !self.busy.load(Ordering::Acquire)
            && !self.team_sync_in_flight.swap(true, Ordering::AcqRel)
        {
            self.last_team_sync = now;
            let session = Arc::clone(&self.session);
            let proxy = self.proxy.clone();
            let flag = Arc::clone(&self.team_sync_in_flight);
            let spawned = std::thread::Builder::new().name("mirume-team-tick".into()).spawn(move || {
                if let Ok(mut s) = session.try_lock() {
                    let _ = s.team_mut().sync();
                }
                let _ = proxy.send_event(UserEvent::TeamSyncFinished);
            });
            if spawned.is_err() {
                flag.store(false, Ordering::Release);
            }
        }

        self.tick_bench(event_loop);

        let mut wake: Option<Instant> = self.bench.as_ref().map(|b| if b.recording { b.end_at } else { b.record_at });
        if self.snapshot.team_status.connected {
            let next_team = self.last_team_sync + Duration::from_secs(10);
            wake = Some(wake.map_or(next_team, |w| w.min(next_team)));
        }
        for win in self.windows.values_mut() {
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
            if win.next_repaint.is_some_and(|t| now >= t) {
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
        self.save_prefs_from_focused(false);
        event_loop.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}

/// Forwards post-commit DB batches to the event loop, coalescing bursts so a
/// 300k-file scan streams items into the grid smoothly without flooding the UI.
fn spawn_db_watcher(library: &Library, proxy: EventLoopProxy<UserEvent>) {
    let rx = library.subscribe();
    let _ = std::thread::Builder::new().name("mirume-db-watch".into()).spawn(move || {
        while rx.recv().is_ok() {
            let deadline = Instant::now() + Duration::from_millis(120);
            while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(rem) {
                    Ok(_) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            if proxy.send_event(UserEvent::DbChanged).is_err() {
                return;
            }
        }
    });
}

fn main() {
    let started = Instant::now();
    let args = Args::parse();
    trace(started, "main");
    let gpu_init = std::thread::Builder::new().name("mirume-gpu-init".into()).spawn(GpuContext::new_headless).ok();
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("mirume: {e}");
            std::process::exit(1);
        }
    };
    trace(started, "event loop");
    let proxy = event_loop.create_proxy();
    let gate = Arc::new(WriteGate::new());
    let fs: Arc<dyn SourceFs> = Arc::new(LocalFs);
    let (library, thumbs, thumbs_path) = storage::open_storage(args.library.as_deref(), args.memory, &gate);
    spawn_db_watcher(&library, proxy.clone());
    let prefs_path = if args.memory { None } else { UiPrefs::path_for_library(library.path()) };
    let prefs = UiPrefs::load(prefs_path.as_deref());
    let recent_projects = prefs.recent_projects.clone();
    let mut session_inner = Session::with_shared(
        Arc::clone(&fs),
        Arc::clone(&gate),
        Arc::clone(&library),
        Arc::clone(&thumbs),
    );
    session_inner.set_recent_projects(recent_projects.clone());
    let film_luts_ui = build_film_lut_ui_list(&session_inner);
    let reference_looks_ui = build_reference_look_ui_list(&session_inner);
    let camera_cards_ui = build_camera_cards_ui(&session_inner);
    let session = Arc::new(Mutex::new(session_inner));

    let snapshot = read_snapshot(&library, &thumbs, None);
    for root in &snapshot.roots {
        let _ = gate.protect(root);
    }

    let updater = updater::Updater::new();
    let settings = prefs.to_settings(updater.state().auto_checks);
    let language = settings.language.unwrap_or_else(Language::from_system);
    #[cfg(target_os = "macos")]
    let fonts = {
        let f = mac::system_fonts();
        (f.proportional, f.monospace)
    };
    #[cfg(not(target_os = "macos"))]
    let fonts = (None, None);
    trace(started, "fonts read");
    let look = SystemLook::default();
    let now = Instant::now();
    let mut app = App {
        gpu_init,
        started,
        proxy,
        gpu: None,
        windows: HashMap::new(),
        order: Vec::new(),
        focused: None,
        fs,
        gate,
        library,
        thumbs,
        thumbs_path,
        prefs_path,
        prefs,
        prefs_last_saved: now,
        snapshot,
        copied_recipe: None,
        progress: None,
        session,
        registry: Arc::new(mirume_session::registry()),
        busy: Arc::new(AtomicBool::new(false)),
        queued: Vec::new(),
        after_scan_exec: Vec::new(),
        pending_drops: Vec::new(),
        tr: Tr::new(language),
        settings,
        look,
        palette: Palette::new(look),
        fonts,
        #[cfg(target_os = "macos")]
        menu: None,
        updater,
        bench: None,
        first_present: false,
        film_luts_ui,
        reference_looks_ui,
        camera_cards_ui,
        recent_projects,
        project_name: None,
        project_path: None,
        team_claim: None,
        can_put_back_trash: false,
        next_activity_id: 1,
        activities: Vec::new(),
        activity_cancellers: HashMap::new(),
        last_team_sync: now,
        team_sync_in_flight: Arc::new(AtomicBool::new(false)),
        volume_watcher: VolumeWatcher::start(),
        last_volume_poll: now,
        custom_luts: Arc::new(SharedLutResolver::default()),
        args,
    };
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("mirume: {e}");
    }
}
