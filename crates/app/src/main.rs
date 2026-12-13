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
mod workspace;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_winit::accesskit_winit;
use mirume_core::{CommandId, FileMetadata, MediaKind, Registry, Scope, catalog};
use mirume_db::{EditSnapshotRecord, Library, VirtualCopyRecord};
use mirume_develop::{EditHistory, EditRecipe};
use mirume_fsio::write::WriteGate;
use mirume_fsio::{LocalFs, SourceFs};
use mirume_gpu::test_pattern::TestPattern;
use mirume_gpu::{CHROME_FORMAT, FrameUpdate, GpuContext, PxRect, SurfaceOptions, WindowRenderer, wgpu};
use mirume_grid::{GridModel, Hit, Item as GridItem, Modifiers as GridModifiers, Nav, Params, day_number};
use mirume_media::log_color::LogProfile;
use mirume_media::{DecoderScratch, ThumbnailStore};
use mirume_session::{Item as SessionItem, ScanStats, Session};
use mirume_ui::chrome::{
    self, Action, CompareChoice, CopyEntry, DayBand, GridHeader, GridKey, InspectorFace, Settings, SidebarScope,
    SnapshotEntry, SurroundBg, VisibleTile, WindowUi,
};
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::theme::{self, Palette, SystemFonts, SystemLook};
use mirume_video::VideoPlayer;
use mirume_viewer::{ViewerItem, ViewerModel, ZoomMode};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::layer::{ActiveMode, ContentConfig, ContentLayer, LayerHandle};
use crate::prefs::UiPrefs;
use crate::workspace::{
    ExportItemSpec, ExportRequest, LibrarySnapshot, WorkspaceTab, apply_selective_paste, filter_and_sort_items,
    rate_file_with_xmp, read_snapshot, run_export_job, to_viewer_bg, to_viewer_compare,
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
    tabs: Vec<WorkspaceTab>,
    closed_tabs: Vec<WorkspaceTab>,
    active_tab: usize,
    next_tab_id: u64,
    /// Filtered & sorted view of `App::snapshot.items` shown in the active tab.
    items: Vec<SessionItem>,
    selected: Option<usize>,
    video_player: Option<(i64, VideoPlayer)>,
    video_muted: bool,
    video_volume: f32,
    log_profile: Option<LogProfile>,
    compare: CompareChoice,
    surround_bg: SurroundBg,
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
        &self.tabs[self.active_tab.min(self.tabs.len().saturating_sub(1))]
    }

    fn tab_mut(&mut self) -> &mut WorkspaceTab {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[idx]
    }

    fn is_viewing(&self) -> bool {
        self.tab().viewing
    }

    fn is_split(&self) -> bool {
        self.tab().split
    }

    fn sync_items(&mut self, snap: &LibrarySnapshot) {
        let prev_key = self
            .selected
            .and_then(|i| self.items.get(i))
            .map(|i| i.key)
            .or_else(|| self.tab().selected_key);

        let scope = self.tab().scope.clone();
        let filter = self.tab().filter.clone();
        self.ui.search = filter.search.clone();

        let (filtered, grid_order) = filter_and_sort_items(snap, &scope, &filter);
        self.items = filtered;

        let at_top = self.grid.scroll() <= 0.5;
        let grid_items: Vec<GridItem> = self.items.iter().map(to_grid_item).collect();
        self.grid.set_items(grid_items, grid_order);
        if at_top {
            // Streaming scan batches keep a browser that sits at the top at the top.
            self.grid.set_scroll(0.0);
        }
        let viewer_items: Arc<Vec<ViewerItem>> = Arc::new(self.items.iter().map(to_viewer_item).collect());
        self.viewer.set_items(viewer_items);

        self.selected = prev_key.and_then(|k| self.items.iter().position(|it| it.key == k));
        if self.selected.is_none() && self.is_split() && !self.items.is_empty() {
            self.selected = Some(0);
            self.grid.select_single(Some(0));
        }
        if self.selected.is_none() {
            self.tab_mut().viewing = false;
        }
        self.tab_mut().selected_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        self.viewer.set_current(self.selected);
        self.sync_video_player();
        if self.grid.publish() | self.viewer.publish() {
            self.renderer.request_frame();
        }
        self.dirty = true;
    }

    fn set_selected(&mut self, index: Option<usize>, reveal_grid: bool) {
        let next = index.filter(|&i| i < self.items.len());
        let prev_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let next_key = next.and_then(|i| self.items.get(i)).map(|it| it.key);
        if prev_key != next_key {
            self.active_copy_id = None;
            self.ui.notes_expanded = false;
        }
        self.selected = next;
        self.tab_mut().selected_key = next_key;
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
        self.ui.export_sheet.open = true;
        self.ui.export_sheet.batch_count = count;
        self.ui.export_sheet.status = None;
        if let Some(item) = self.selected.and_then(|i| self.items.get(i)) {
            let stem = item
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "export".to_owned());
            self.ui.export_sheet.filename = format!("{stem}.{}", self.ui.export_sheet.format.extension());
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

    fn refresh_snapshot(&mut self, last_scan: Option<ScanStats>) {
        let scan = last_scan.or_else(|| self.snapshot.last_scan.clone());
        self.snapshot = read_snapshot(&self.library, &self.thumbs, scan);
        for root in &self.snapshot.roots {
            let _ = self.gate.protect(root);
        }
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
            attrs = attrs.with_titlebar_transparent(true).with_title_hidden(true).with_fullsize_content_view(true);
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
        let mut initial_tab = WorkspaceTab::new(1, self.prefs.sidebar_scope());
        initial_tab.filter.sort = self.prefs.sort_mode();
        let (initial_items, initial_order) =
            filter_and_sort_items(&self.snapshot, &initial_tab.scope, &initial_tab.filter);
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
        grid.publish();
        let mut viewer = ViewerModel::new();
        viewer.set_background(to_viewer_bg(self.settings.default_surround_bg));
        viewer.set_items(Arc::new(initial_items.iter().map(to_viewer_item).collect()));
        viewer.publish();

        let initial_mode = if self.args.test_image {
            ActiveMode::TestPattern
        } else if self.snapshot.roots.is_empty() || initial_items.is_empty() {
            ActiveMode::Empty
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
            if std::env::var_os("MIRUME_PROBE_HITTEST").is_some() {
                mac::probe_hit_test(&window);
            }
        }
        let id = window.id();
        self.windows.insert(
            id,
            Win {
                window,
                renderer,
                layer: layer_handle,
                grid,
                viewer,
                tabs: vec![initial_tab],
                closed_tabs: Vec::new(),
                active_tab: 0,
                next_tab_id: 2,
                items: initial_items,
                selected: None,
                video_player: None,
                video_muted: false,
                video_volume: 1.0,
                log_profile: None,
                compare: CompareChoice::Off,
                surround_bg: self.settings.default_surround_bg,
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
            },
        );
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

        let tab_headers: Vec<chrome::TabHeader> = win
            .tabs
            .iter()
            .enumerate()
            .map(|(idx, tab)| tab.header(idx == win.active_tab, sidebar_data, &self.tr))
            .collect();

        let latest_histogram = win.layer.histogram_slot().latest();
        win.last_histogram_ptr = latest_histogram.as_ref().map_or(0, |h| Arc::as_ptr(h) as usize);
        win.last_viewer_image_size = win.layer.active_viewer_image_size();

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
        let log_label = win.log_profile_label();
        let active_recipe = win.active_edit.as_ref().map(|e| &e.recipe);
        let can_undo_edit = win.active_edit.as_ref().is_some_and(|e| e.history.can_undo());
        let can_redo_edit = win.active_edit.as_ref().is_some_and(|e| e.history.can_redo());
        let active_tab_idx = win.active_tab.min(win.tabs.len().saturating_sub(1));
        let scope_ref = &win.tabs[active_tab_idx].scope;
        let filter_ref = &win.tabs[active_tab_idx].filter;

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

        // Sync GPU grid viewport, split rects, and active layer mode before submitting chrome.
        let ppp = full.pixels_per_point;
        let grid_before = (win.grid.params(), win.grid.scroll());
        win.content_rect_pts = output.content;
        let desired = win.desired_mode(roots.is_empty());
        let content = if desired == ActiveMode::Split
            && let (Some(left_r), Some(right_r)) = (output.content, output.split_secondary)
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
        win.grid.publish();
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
                Action::CopyText(text) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ctx.copy_text(text);
                    }
                }
                Action::Settings(s) => self.apply_settings(s),

                // ---- Sidebar & Filter ----
                Action::SetScope(scope) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.tab_mut().scope = scope;
                        win.tab_mut().viewing = false;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::OpenInNewTab(scope) => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let tid = win.next_tab_id;
                        win.next_tab_id += 1;
                        win.tabs.push(WorkspaceTab::new(tid, scope));
                        win.active_tab = win.tabs.len() - 1;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::OpenInSplit(scope) => {
                    let roots_empty = self.snapshot.roots.is_empty();
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.tab_mut().scope = scope;
                        win.tab_mut().split = true;
                        win.tab_mut().viewing = false;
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
                                    win.sync_items(&self.snapshot);
                                }
                            }
                            Err(e) => eprintln!("mirume: create_album: {e}"),
                        }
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
                            for tab in &mut win.tabs {
                                if tab.scope == SidebarScope::Album(album_key) {
                                    tab.scope = SidebarScope::AllMedia;
                                }
                            }
                        }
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
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    for k in keys {
                        let _ = self.library.set_user_tag(k, &tag, true);
                    }
                    self.refresh_snapshot(None);
                }
                Action::RemoveTag(tag) => {
                    let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                    for k in keys {
                        let _ = self.library.set_user_tag(k, &tag, false);
                    }
                    self.refresh_snapshot(None);
                }

                // ---- Viewer & Filmstrip ----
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

                // ---- Develop, History, Copy/Paste, Snapshots, Styles, Virtual Copies ----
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
                        }
                        self.refresh_snapshot(None);
                    }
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

                // ---- Export Sheet (single & batch + resize) ----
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
                        win.ui.export_sheet.destination = Some(folder);
                        win.ui.export_sheet.status = None;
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

                // ---- Tabs & Split View ----
                Action::NewTab => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let tid = win.next_tab_id;
                        win.next_tab_id += 1;
                        let scope = win.tab().scope.clone();
                        win.tabs.push(WorkspaceTab::new(tid, scope));
                        win.active_tab = win.tabs.len() - 1;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::DuplicateTab(tab_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(orig) = win.tabs.iter().find(|t| t.id == tab_id).cloned()
                    {
                        let tid = win.next_tab_id;
                        win.next_tab_id += 1;
                        let mut dup = orig;
                        dup.id = tid;
                        win.tabs.push(dup);
                        win.active_tab = win.tabs.len() - 1;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::SelectTab(tab_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(pos) = win.tabs.iter().position(|t| t.id == tab_id)
                        && pos != win.active_tab
                    {
                        win.active_tab = pos;
                        win.active_copy_id = None;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::CloseTab(tab_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.tabs.len() > 1
                        && let Some(pos) = win.tabs.iter().position(|t| t.id == tab_id)
                    {
                        let removed = win.tabs.remove(pos);
                        win.closed_tabs.push(removed);
                        if win.active_tab >= win.tabs.len() {
                            win.active_tab = win.tabs.len() - 1;
                        }
                        win.active_copy_id = None;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::CloseOtherTabs(keep_id) => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && win.tabs.len() > 1
                    {
                        let mut kept = Vec::new();
                        for tab in std::mem::take(&mut win.tabs) {
                            if tab.id == keep_id {
                                kept.push(tab);
                            } else {
                                win.closed_tabs.push(tab);
                            }
                        }
                        if kept.is_empty() {
                            kept.push(WorkspaceTab::new(win.next_tab_id, SidebarScope::AllMedia));
                            win.next_tab_id += 1;
                        }
                        win.tabs = kept;
                        win.active_tab = 0;
                        win.active_copy_id = None;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::ReopenClosedTab => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(mut tab) = win.closed_tabs.pop()
                    {
                        tab.id = win.next_tab_id;
                        win.next_tab_id += 1;
                        win.tabs.push(tab);
                        win.active_tab = win.tabs.len() - 1;
                        win.sync_items(&self.snapshot);
                    }
                }
                Action::ToggleSplit => {
                    let roots_empty = self.snapshot.roots.is_empty();
                    if let Some(win) = self.windows.get_mut(&id) {
                        let next = !win.is_split();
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

                // ---- Settings: Cache & Team ----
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
                Action::TeamLeave => {
                    self.spawn_session_job(vec![(catalog::TEAM_LEAVE, vec![])]);
                }
                _ => {}
            }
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
        for (key, path) in &targets {
            if let Err(e) =
                rate_file_with_xmp(&*self.fs, &self.gate, &self.library, path, *key, clamped, write_xmp)
            {
                eprintln!("mirume: item.rate: {e}");
                continue;
            }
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
        let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
        if keys.is_empty() {
            return;
        }
        for key in keys {
            let _ = self.library.set_label(key, label);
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
            catalog::TAB_CLOSE => {
                if let Some(t) = target {
                    let single_tab = self.windows.get(&t).is_some_and(|w| w.tabs.len() <= 1);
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
                    catalog::WINDOW_FULL_SCREEN => {
                        let fs = win.window.fullscreen().is_some();
                        win.window.set_fullscreen((!fs).then_some(winit::window::Fullscreen::Borderless(None)));
                    }
                    catalog::VIEW_TOGGLE_SIDEBAR => win.ui.sidebar = !win.ui.sidebar,
                    catalog::VIEW_TOGGLE_INSPECTOR => win.ui.inspector = !win.ui.inspector,
                    catalog::VIEW_TOGGLE_EDIT => {
                        if win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit {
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
                    catalog::VIEW_TOGGLE_COMPARE => {
                        let next = match win.compare {
                            CompareChoice::Off => CompareChoice::SideBySide,
                            CompareChoice::SideBySide => CompareChoice::Split(0.5),
                            CompareChoice::Split(_) => CompareChoice::Before,
                            CompareChoice::Before => CompareChoice::Off,
                        };
                        win.set_compare(next);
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
                    catalog::EDIT_COPY => {
                        if win.ctx.egui_wants_keyboard_input() {
                            win.injected.push(egui::Event::Copy);
                        } else if let Some(item) = win.selected.and_then(|i| win.items.get(i)) {
                            win.ctx.copy_text(item.path.to_string_lossy().into_owned());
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
        }
        trace(self.started, "menu");
        self.open_window(event_loop);
        let has_initial_scan = !self.args.open.is_empty();
        if has_initial_scan {
            let mut jobs: Vec<_> = self
                .args
                .open
                .iter()
                .map(|p| (catalog::LIBRARY_ADD_FOLDER, vec![p.to_string_lossy().into_owned()]))
                .collect();
            jobs.push((catalog::LIBRARY_SCAN, vec![]));
            if self.args.bench.is_none() {
                jobs.push((catalog::LIBRARY_THUMBNAILS, vec![]));
            }
            self.spawn_session_job(jobs);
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
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if !self.pending_drops.is_empty() {
            let mut jobs: Vec<_> = std::mem::take(&mut self.pending_drops)
                .into_iter()
                .filter_map(|p| if p.is_dir() { Some(p) } else { p.parent().map(PathBuf::from) })
                .map(|p| (catalog::LIBRARY_ADD_FOLDER, vec![p.to_string_lossy().into_owned()]))
                .collect();
            jobs.dedup();
            jobs.push((catalog::LIBRARY_SCAN, vec![]));
            jobs.push((catalog::LIBRARY_THUMBNAILS, vec![]));
            self.spawn_session_job(jobs);
        }
        self.tick_bench(event_loop);

        let now = Instant::now();
        let mut wake: Option<Instant> = self.bench.as_ref().map(|b| if b.recording { b.end_at } else { b.record_at });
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
    let session = Arc::new(Mutex::new(Session::with_shared(
        Arc::clone(&fs),
        Arc::clone(&gate),
        Arc::clone(&library),
        Arc::clone(&thumbs),
    )));
    let snapshot = read_snapshot(&library, &thumbs, None);
    for root in &snapshot.roots {
        let _ = gate.protect(root);
    }

    let updater = updater::Updater::new();
    let prefs_path = if args.memory { None } else { UiPrefs::path_for_library(library.path()) };
    let prefs = UiPrefs::load(prefs_path.as_deref());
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
        prefs_last_saved: Instant::now(),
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
        args,
    };
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("mirume: {e}");
    }
}
