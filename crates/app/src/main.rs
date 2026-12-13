//! Mirume, the Rust rewrite: M1 app shell.
//!
//! The "direct" layout (plan, section 1): we own each window, its wgpu
//! surface (`Rgba16Float`, extended linear sRGB) and a render thread
//! (`mirume-gpu`). egui is only the widget layer: the main thread runs it
//! when the chrome changes, renders it into an 8-bit texture and hands that
//! over; the render thread composites it over `GridLayer`, `ViewerLayer`, or
//! `TestPattern`.
//!
//! ```text
//! mirume [--open <folder>]… [--library <file> | --memory] [--exec '<command>']… [--sdr] [--test-image]
//! mirume --bench startup|idle|pacing [--seconds S] [--warmup W] [--chrome still|anim]
//! ```

mod layer;
#[cfg(target_os = "macos")]
mod mac;
mod storage;
mod updater;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use egui_winit::accesskit_winit;
use mirume_core::{CommandId, MediaKind, Registry, Scope, catalog};
use mirume_db::Library;
use mirume_develop::{EditHistory, EditRecipe};
use mirume_fsio::{LocalFs, SourceFs};
use mirume_fsio::write::WriteGate;
use mirume_gpu::test_pattern::TestPattern;
use mirume_gpu::{CHROME_FORMAT, FrameUpdate, GpuContext, PxRect, SurfaceOptions, WindowRenderer, wgpu};
use mirume_grid::{GridModel, Hit, Item as GridItem, Modifiers as GridModifiers, Nav, Params, SortOrder, day_number};
use mirume_media::log_color::LogProfile;
use mirume_media::ThumbnailStore;
use mirume_session::{Item as SessionItem, ScanStats, Session};
use mirume_ui::chrome::{self, Action, GridHeader, GridKey, Settings, WindowUi};
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::theme::{self, Palette, SystemFonts, SystemLook};
use mirume_video::VideoPlayer;
use mirume_viewer::{ViewerItem, ViewerModel, ZoomMode};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::layer::{ActiveMode, ContentConfig, ContentLayer, LayerHandle};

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

// ---- non-blocking library snapshot -----------------------------------------------

#[derive(Default)]
struct LibrarySnapshot {
    roots: Vec<PathBuf>,
    items: Vec<SessionItem>,
    last_scan: Option<ScanStats>,
}

fn read_snapshot(library: &Library, last_scan: Option<ScanStats>) -> LibrarySnapshot {
    let db_roots = library.roots().unwrap_or_default();
    let root_paths: HashMap<i64, PathBuf> = db_roots.iter().map(|r| (r.key, PathBuf::from(&r.path))).collect();
    let roots: Vec<PathBuf> = db_roots.iter().map(|r| PathBuf::from(&r.path)).collect();
    let items: Vec<SessionItem> = library
        .grid_rows()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let root = root_paths.get(&r.root_key)?;
            Some(SessionItem {
                key: r.key,
                path: root.join(&r.rel),
                kind: r.kind,
                size: r.size,
                modified: r.modified.and_then(to_system_time),
                modified_secs: r.modified,
                pixel_size: r.pixel_width.zip(r.pixel_height),
                orientation: r.orientation,
                rating: r.rating,
            })
        })
        .collect();
    LibrarySnapshot { roots, items, last_scan }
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

// ---- per-window state ------------------------------------------------------------

struct ChromeTarget {
    _texture: wgpu::Texture,
    view: Arc<wgpu::TextureView>,
    size: (u32, u32),
}

struct Win {
    window: Arc<Window>,
    renderer: WindowRenderer,
    layer: LayerHandle,
    grid: GridModel,
    viewer: ViewerModel,
    /// Filtered view of `App::snapshot.items` shown in this window.
    items: Vec<SessionItem>,
    selected: Option<usize>,
    viewing: bool,
    video_player: Option<(i64, VideoPlayer)>,
    log_profile: Option<LogProfile>,
    /// Loaded edit state for the currently selected item `(file_key, live_recipe, history)`.
    active_edit: Option<(i64, EditRecipe, EditHistory)>,
    content_rect_pts: Option<egui::Rect>,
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
    fn sync_items(&mut self, all_items: &[SessionItem]) {
        let prev_key = self.selected.and_then(|i| self.items.get(i)).map(|i| i.key);
        let q = self.ui.search.trim().to_ascii_lowercase();
        self.items = if q.is_empty() {
            all_items.to_vec()
        } else {
            all_items
                .iter()
                .filter(|it| {
                    it.path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_ascii_lowercase().contains(&q))
                        .unwrap_or(false)
                })
                .cloned()
                .collect()
        };
        let grid_items: Vec<GridItem> = self.items.iter().map(to_grid_item).collect();
        self.grid.set_items(grid_items, SortOrder::OldestFirst);
        let viewer_items: Arc<Vec<ViewerItem>> = Arc::new(self.items.iter().map(to_viewer_item).collect());
        self.viewer.set_items(viewer_items);

        self.selected = prev_key.and_then(|k| self.items.iter().position(|it| it.key == k));
        if self.selected.is_none() {
            self.viewing = false;
        }
        self.viewer.set_current(self.selected);
        self.sync_video_player();
        if self.grid.publish() | self.viewer.publish() {
            self.renderer.request_frame();
        }
        self.dirty = true;
    }

    fn set_selected(&mut self, index: Option<usize>, reveal_grid: bool) {
        let next = index.filter(|&i| i < self.items.len());
        self.selected = next;
        if self.selected.is_none() {
            self.viewing = false;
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

    fn sync_video_player(&mut self) {
        let target = self
            .viewing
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
        } else if roots_empty {
            ActiveMode::Empty
        } else if self.viewing && self.selected.is_some() {
            ActiveMode::Viewer
        } else {
            ActiveMode::Grid
        }
    }

    fn sync_edit_for_selection(&mut self, library: &Library) {
        let cur_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let loaded_key = self.active_edit.as_ref().map(|(k, _, _)| *k);
        if cur_key == loaded_key {
            return;
        }
        self.active_edit = cur_key.map(|key| {
            let recipe = library
                .file_edit(key)
                .ok()
                .flatten()
                .and_then(|rec| EditRecipe::from_json_bytes(&rec.recipe).ok())
                .unwrap_or_default();
            let history = EditHistory::new(recipe.clone());
            (key, recipe, history)
        });
        let recipe = self.active_edit.as_ref().map(|(_, r, _)| r.clone()).unwrap_or_default();
        self.viewer.set_recipe(recipe, false);
        if self.viewer.publish() {
            self.renderer.request_frame();
        }
    }

    fn persist_edit(library: &Library, key: i64, recipe: &EditRecipe) {
        let norm = recipe.normalized();
        if norm.is_identity() {
            let _ = library.delete_file_edit(key);
        } else if let Ok(bytes) = norm.canonical_json_bytes() {
            let hash = norm.content_hash();
            let _ = library.set_file_edit(key, &bytes, &hash);
        }
    }

    fn viewer_image_px(&self) -> [f32; 2] {
        self.selected
            .and_then(|i| self.items.get(i))
            .and_then(|it| {
                let (w, h) = it.pixel_size?;
                let rotated = matches!(it.orientation, Some(5..=8));
                Some(if rotated { [h as f32, w as f32] } else { [w as f32, h as f32] })
            })
            .unwrap_or([1616.0, 1080.0])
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
    library: Arc<Library>,
    thumbs: Arc<ThumbnailStore>,
    thumbs_path: Option<PathBuf>,
    snapshot: LibrarySnapshot,
    progress: Option<ProgressState>,
    session: Arc<Mutex<Session>>,
    registry: Arc<Registry<Session>>,
    busy: Arc<AtomicBool>,
    queued: Vec<(CommandId, Vec<String>)>,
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
        self.snapshot = read_snapshot(&self.library, scan);
        let items = &self.snapshot.items;
        for win in self.windows.values_mut() {
            win.sync_items(items);
        }
    }

    fn open_window(&mut self, event_loop: &ActiveEventLoop) {
        let n = self.order.len();
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("Mirume")
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(winit::dpi::LogicalSize::new(760.0, 480.0))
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
        let mut grid = GridModel::new(
            self.snapshot.items.iter().map(to_grid_item).collect(),
            SortOrder::OldestFirst,
            Params { viewport_w: size.width as f64 / scale, viewport_h: size.height as f64 / scale, tile: 140.0, ..Params::default() },
            scale,
        );
        grid.publish();
        let mut viewer = ViewerModel::new();
        viewer.set_items(Arc::new(self.snapshot.items.iter().map(to_viewer_item).collect()));
        viewer.publish();

        let initial_mode = if self.args.test_image {
            ActiveMode::TestPattern
        } else if self.snapshot.roots.is_empty() {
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
        let mut ui = WindowUi::default();
        ui.force_viewer = self.args.test_image;
        ui.animate_overlay = self.args.chrome_anim;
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
                items: self.snapshot.items.clone(),
                selected: None,
                viewing: false,
                video_player: None,
                log_profile: None,
                active_edit: None,
                content_rect_pts: None,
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
        let last_scan = self.snapshot.last_scan.as_ref();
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

        let mut grid_headers = Vec::new();
        if !win.viewing && !win.ui.force_viewer && !roots.is_empty() {
            win.grid.visible_headers(|day, r| {
                grid_headers.push(GridHeader { day, rect: [r.x as f32, r.y as f32, r.w as f32, r.h as f32] });
            });
        }
        let library = Arc::clone(&self.library);
        win.sync_edit_for_selection(&library);
        let selected_item = win.selected.and_then(|i| win.items.get(i));
        let viewer_zoom_pct = win.viewer_zoom_pct();
        let grid_tile = win.grid.params().tile as f32;
        let viewing = win.viewing && selected_item.is_some();
        let video_state = win.video_player.as_ref().map(|(_, p)| p.state());
        let video_playing = video_state.map(|s| s.playing);
        let video_time = video_state.map(|s| (s.position_secs, s.duration_secs));
        let log_label = win.log_profile_label();
        let active_recipe = win.active_edit.as_ref().map(|(_, r, _)| r);
        let can_undo_edit = win.active_edit.as_ref().is_some_and(|(_, _, h)| h.can_undo());
        let can_redo_edit = win.active_edit.as_ref().is_some_and(|(_, _, h)| h.can_redo());

        let frame = chrome::Frame {
            tr: &self.tr,
            palette: &self.palette,
            roots,
            total_items: win.items.len(),
            selected_index: win.selected,
            selected_item,
            viewing,
            last_scan,
            progress: progress_owned.as_deref(),
            grid_headers: &grid_headers,
            grid_tile,
            viewer_zoom_pct,
            video_playing,
            video_time,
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
            updates_available: self.updater.state().available,
            app_version: &self.updater.state().version_description,
            settings: self.settings,
        };
        let mut output = chrome::Output::default();
        let mut keys = Vec::new();
        let ui_state = &mut win.ui;
        let first = !self.first_present;
        let full = win.ctx.run_ui(raw, |ui| {
            keys = mirume_ui::shortcuts::collect(ui.ctx(), cfg!(target_os = "macos"), viewing || ui_state.force_viewer);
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

        // Sync GPU grid viewport and active layer mode before submitting chrome.
        let ppp = full.pixels_per_point;
        win.content_rect_pts = output.content;
        if let Some(rect) = output.content {
            win.grid.set_viewport(rect.width() as f64, rect.height() as f64, ppp as f64);
            win.grid.publish();
            win.viewer.publish();
        }
        let desired = win.desired_mode(roots.is_empty());
        win.layer.set_mode(desired);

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
        let content = output
            .content
            .map(|r| PxRect { x: r.min.x * ppp, y: r.min.y * ppp, w: r.width() * ppp, h: r.height() * ppp })
            .unwrap_or_default();
        let ticket = win.renderer.update(FrameUpdate { size: Some((w, h)), chrome: Some(target), content: Some(content) });
        win.last_ticket = ticket;
        if win.ui.animate_overlay {
            win.dirty = true;
        } else if win.video_player.as_ref().is_some_and(|(_, p)| p.is_playing()) {
            // Keep video timecode/scrubber HUD fresh at ~10 Hz while playing.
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
                Action::Settings(s) => self.apply_settings(s),
                Action::SearchChanged(_) => {
                    let all_items = &self.snapshot.items;
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.sync_items(all_items);
                    }
                }
                Action::GridClick { pos, shift, toggle, double } => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        let hit = win.grid.click(pos[0] as f64, pos[1] as f64, GridModifiers { extend: shift, toggle });
                        let focus = win.grid.focus().map(|i| i as usize);
                        win.set_selected(focus, false);
                        if double && matches!(hit, Some(Hit::Tile(_))) && win.selected.is_some() {
                            win.viewing = true;
                            win.layer.set_mode(ActiveMode::Viewer);
                            win.sync_video_player();
                            win.viewer.publish();
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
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
                Action::ViewerToggleZoom { pos } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(rect) = win.content_rect_pts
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
                Action::ViewerZoom { factor, pos } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some(rect) = win.content_rect_pts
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
                        && let Some(rect) = win.content_rect_pts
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
                Action::CycleLogProfile => {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.cycle_log_profile();
                    }
                }
                Action::DevelopPreview { recipe, wb_dragging } => {
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((_, live, _)) = &mut win.active_edit
                    {
                        *live = recipe.clone();
                        win.viewer.set_recipe(recipe, wb_dragging);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                        }
                        win.dirty = true;
                    }
                }
                Action::DevelopCommit(recipe) => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((key, live, hist)) = &mut win.active_edit
                    {
                        let norm = recipe.normalized();
                        hist.push(norm.clone());
                        *live = norm.clone();
                        Win::persist_edit(&lib, *key, &norm);
                        win.viewer.set_recipe(norm, false);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                        }
                        win.dirty = true;
                    }
                }
                Action::DevelopUndo => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((key, live, hist)) = &mut win.active_edit
                        && let Some(prev) = hist.undo().cloned()
                    {
                        *live = prev.clone();
                        Win::persist_edit(&lib, *key, &prev);
                        win.viewer.set_recipe(prev, false);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                        }
                        win.dirty = true;
                    }
                }
                Action::DevelopRedo => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((key, live, hist)) = &mut win.active_edit
                        && let Some(next) = hist.redo().cloned()
                    {
                        *live = next.clone();
                        Win::persist_edit(&lib, *key, &next);
                        win.viewer.set_recipe(next, false);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                        }
                        win.dirty = true;
                    }
                }
                Action::DevelopReset => {
                    let lib = Arc::clone(&self.library);
                    if let Some(win) = self.windows.get_mut(&id)
                        && let Some((key, live, hist)) = &mut win.active_edit
                    {
                        let empty = EditRecipe::default();
                        hist.push(empty.clone());
                        *live = empty.clone();
                        Win::persist_edit(&lib, *key, &empty);
                        win.viewer.set_recipe(empty, false);
                        if win.viewer.publish() {
                            win.renderer.request_frame();
                        }
                        win.dirty = true;
                    }
                }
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
            catalog::VIEW_TOGGLE_TEST_ANIMATION => {
                let s = Settings { animate: !self.settings.animate, ..self.settings };
                self.apply_settings(s);
            }
            _ => {
                let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) else { return };
                win.dirty = true;
                let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
                match id {
                    catalog::APP_ABOUT => win.ui.about_open = true,
                    catalog::APP_SETTINGS => win.ui.settings_open = true,
                    catalog::WINDOW_FULL_SCREEN => {
                        let fs = win.window.fullscreen().is_some();
                        win.window.set_fullscreen((!fs).then_some(winit::window::Fullscreen::Borderless(None)));
                    }
                    catalog::VIEW_TOGGLE_SIDEBAR => win.ui.sidebar = !win.ui.sidebar,
                    catalog::VIEW_TOGGLE_INSPECTOR => win.ui.inspector = !win.ui.inspector,
                    catalog::VIEW_CYCLE_LOG => win.cycle_log_profile(),
                    catalog::VIDEO_TOGGLE_PLAY => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.toggle_play();
                            win.renderer.request_frame();
                        }
                    }
                    catalog::EDIT_COPY => win.injected.push(egui::Event::Copy),
                    catalog::EDIT_CUT => win.injected.push(egui::Event::Cut),
                    catalog::EDIT_PASTE => {
                        if let Some(text) = win.state.clipboard_text() {
                            win.injected.push(egui::Event::Paste(text));
                        }
                    }
                    catalog::EDIT_SELECT_ALL => {
                        if win.ctx.egui_wants_keyboard_input() {
                            win.injected.push(key(egui::Key::A, egui::Modifiers::COMMAND));
                        } else if !win.viewing {
                            win.grid.select_all();
                            if win.grid.publish() {
                                win.renderer.request_frame();
                            }
                        }
                    }
                    catalog::EDIT_UNDO => win.injected.push(key(egui::Key::Z, egui::Modifiers::COMMAND)),
                    catalog::EDIT_REDO => win.injected.push(key(egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)),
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
            // Per-window navigation and viewing commands work live even while a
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
                        win.viewing = !win.viewing;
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
                let Some(rating) = args.first().and_then(|s| s.parse::<u8>().ok()).filter(|&r| r <= 5) else {
                    return;
                };
                let target_key = target
                    .and_then(|t| self.windows.get(&t))
                    .and_then(|w| w.selected.and_then(|i| w.items.get(i)).map(|it| it.key));
                let Some(key) = target_key else { return };
                if let Ok(mut s) = self.session.try_lock()
                    && let Some(idx) = s.items().iter().position(|it| it.key == key)
                {
                    match s.rate_item(idx, rating) {
                        Ok(_) => {
                            let db_r = (rating > 0).then_some(rating);
                            for it in &mut self.snapshot.items {
                                if it.key == key {
                                    it.rating = db_r;
                                }
                            }
                            for win in self.windows.values_mut() {
                                for it in &mut win.items {
                                    if it.key == key {
                                        it.rating = db_r;
                                    }
                                }
                                win.dirty = true;
                            }
                        }
                        Err(e) => eprintln!("mirume: item.rate: {e}"),
                    }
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
                    self.mark_all_dirty();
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
        if !self.args.open.is_empty() {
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
            // Reopened persisted library: show cached items at once, then catch up
            // on any changes and missing thumbnails in the background.
            self.spawn_session_job(vec![(catalog::LIBRARY_SCAN, vec![]), (catalog::LIBRARY_THUMBNAILS, vec![])]);
        }
        let mut window_cmds = Vec::new();
        let mut session_cmds = Vec::new();
        for line in self.args.exec.clone() {
            match mirume_core::parse_line(&line) {
                Ok(Some((id, args))) => match self.registry.spec(&id).copied() {
                    Some(spec) if spec.scope == Scope::Session => session_cmds.push((spec.id, args)),
                    Some(spec) => window_cmds.push((spec.id, args)),
                    None => eprintln!("mirume: unknown command {id}"),
                },
                Ok(None) => {}
                Err(e) => eprintln!("mirume: {line}: {e}"),
            }
        }
        if !session_cmds.is_empty() {
            self.spawn_session_job(session_cmds);
        }
        for (id, args) in window_cmds {
            self.dispatch(event_loop, None, id, args);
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
                for win in self.windows.values_mut() {
                    win.layer.refresh_thumbnails();
                    win.renderer.request_frame();
                }
            }
            UserEvent::Progress(p) => {
                self.progress = p;
                self.mark_all_dirty();
            }
            UserEvent::SessionChanged(last_scan) => {
                self.refresh_snapshot(last_scan);
                if !self.queued.is_empty() {
                    let jobs = std::mem::take(&mut self.queued);
                    self.spawn_session_job(jobs);
                }
                self.mark_all_dirty();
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
        gate,
        Arc::clone(&library),
        Arc::clone(&thumbs),
    )));
    let snapshot = read_snapshot(&library, None);

    let updater = updater::Updater::new();
    let settings = Settings {
        language: None,
        cap_60: false,
        animate: false,
        auto_check_updates: updater.state().auto_checks,
    };
    let language = Language::from_system();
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
        library,
        thumbs,
        thumbs_path,
        snapshot,
        progress: None,
        session,
        registry: Arc::new(mirume_session::registry()),
        busy: Arc::new(AtomicBool::new(false)),
        queued: Vec::new(),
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
