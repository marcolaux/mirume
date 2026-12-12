//! Hosts `mirume-grid` in a plain winit window to try it and to measure it.
//!
//! ```sh
//! cargo run --release -p mirume-grid --example grid_host -- --library build/grid-library
//! cargo run --release -p mirume-grid --example grid_host -- --library build/grid-library --bench
//! ```
//!
//! It drives the grid the way the app will: a [`GridModel`] on the main
//! thread that publishes a view, and a [`GridLayer`] drawn through the
//! `mirume_gpu::Layer` trait into an `Rgba16Float` extended-linear surface on
//! the shared [`GpuContext`]. Here both run on the main thread, one after the
//! other each frame, so the bench can step its script in lockstep with the
//! frames; it times the model's share (the main thread's work in the app)
//! and the layer's share (the render thread's) separately.
//!
//! Keys: scroll; arrows, Home, End, Page Up/Down move the focus (Shift
//! extends, ⌘ moves only the focus); click selects (Shift, ⌘); ⌘A all;
//! `+` / `-` tile size; `s` filmstrip; `j` random jump; Esc clears.
//!
//! It only reads `library.sqlite` and `thumbs.sqlite` (synthetic, from the
//! spike's `make-library`), both opened read-only.

mod bench;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mirume_gpu::{FrameInfo, GpuContext, Layer, PxRect};
use mirume_grid::{
    Decoder, FrameStats, GridLayer, GridModel, GridRenderer, Item, MediaKind, Modifiers, Mode, Nav, Params, RenderOptions, SortOrder,
    SqliteThumbnails, day_number,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

struct Args {
    library: PathBuf,
    bench: bool,
    threads: usize,
    decoder: Decoder,
    budget_mb: u32,
    tile: f64,
    hdr: bool,
    rebuild: bool,
    label: String,
    select_demo: bool,
}

fn parse_args() -> Args {
    let mut a = Args {
        library: PathBuf::from("build/grid-library"),
        bench: false,
        threads: 6,
        decoder: Decoder::default(),
        budget_mb: 256,
        tile: 160.0,
        hdr: true,
        rebuild: false,
        label: String::new(),
        select_demo: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| panic!("{arg} needs a value"));
        match arg.as_str() {
            "--library" => a.library = PathBuf::from(value()),
            "--bench" => a.bench = true,
            "--threads" => a.threads = value().parse().expect("--threads"),
            "--decoder" => {
                a.decoder = match value().as_str() {
                    "zune" => Decoder::Zune,
                    #[cfg(feature = "turbojpeg")]
                    "turbo" => Decoder::Turbo,
                    other => panic!("unknown decoder {other} (zune, or turbo with --features turbojpeg)"),
                }
            }
            "--budget-mb" => a.budget_mb = value().parse().expect("--budget-mb"),
            "--tile" => a.tile = value().parse().expect("--tile"),
            "--sdr-surface" => a.hdr = false,
            "--cache" => {
                a.rebuild = match value().as_str() {
                    "pages" => false,
                    "rebuild" => true,
                    other => panic!("unknown cache mode {other} (pages|rebuild)"),
                }
            }
            "--label" => a.label = value(),
            "--select-demo" => a.select_demo = true,
            other => panic!("unknown argument {other}"),
        }
    }
    a
}

/// Loads the synthetic library's items, newest first. The spike's capture
/// time stands in for the modification date.
fn load_items(library: &std::path::Path) -> (Vec<Item>, f64) {
    let started = Instant::now();
    let db = rusqlite::Connection::open_with_flags(
        library.join("library.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .expect("open library.sqlite");
    let mut statement = db
        .prepare("SELECT id, capture_time, width, height, kind FROM item ORDER BY capture_time DESC, id DESC")
        .expect("prepare");
    let items: Vec<Item> = statement
        .query_map([], |row| {
            let key: i64 = row.get(1)?;
            let w: f64 = row.get(2)?;
            let h: f64 = row.get(3)?;
            let kind = match row.get::<_, i64>(4)? {
                1 => MediaKind::Raw,
                2 => MediaKind::Video,
                _ => MediaKind::Image,
            };
            Ok(Item { id: row.get(0)?, key, day: day_number(key, 0), aspect: (w / h) as f32, kind })
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    (items, started.elapsed().as_secs_f64() * 1000.0)
}

struct Surface {
    gpu: Arc<GpuContext>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    extended: bool,
}

/// The same choice as `gpu::WindowRenderer`: `Rgba16Float` in extended linear
/// sRGB when the surface offers it, else 8-bit sRGB; Fifo; two frames.
fn make_surface(window: Arc<Window>, hdr: bool) -> Surface {
    let (gpu, surface) = GpuContext::new(window.clone()).expect("gpu");
    let caps = surface.get_capabilities(&gpu.adapter);
    let float_ok = caps.format_capabilities.iter().any(|c| {
        c.format == wgpu::TextureFormat::Rgba16Float && c.color_spaces.contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
    });
    let extended = hdr && float_ok;
    let size = window.inner_size();
    let mut config = surface.get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1)).expect("config");
    if extended {
        config.format = wgpu::TextureFormat::Rgba16Float;
        config.color_space = wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
    } else if let Some(srgb) = caps.formats.iter().find(|f| f.is_srgb()) {
        config.format = *srgb;
    }
    config.present_mode = wgpu::PresentMode::Fifo;
    config.desired_maximum_frame_latency = 2;
    surface.configure(&gpu.device, &config);
    Surface { gpu, surface, config, extended }
}

struct App {
    args: Args,
    window: Option<Arc<Window>>,
    surface: Option<Surface>,
    model: Option<GridModel>,
    layer: Option<GridLayer>,
    template: Vec<Item>,
    load_ms: f64,
    create_ms: f64,
    runner: Option<bench::Runner>,
    last_present: Option<Instant>,
    epoch: Instant,
    screen_hz: f64,
    screen_name: String,
    mods: ModifiersState,
    cursor: (f64, f64),
    status_started: Instant,
    status_frames: Vec<(f64, FrameStats)>,
    jump_rng: u64,
    reported: bool,
    sections_at_start: usize,
    input_dirty: bool,
}

impl App {
    fn scale(&self) -> f64 {
        self.window.as_ref().map(|w| w.scale_factor()).unwrap_or(2.0)
    }

    /// The viewport in points, and the scale.
    fn viewport(&self) -> (f64, f64, f64) {
        let scale = self.scale();
        let size = self.window.as_ref().map(|w| w.inner_size()).unwrap_or_default();
        (size.width as f64 / scale, size.height as f64 / scale, scale)
    }

    fn selection_mods(&self) -> Modifiers {
        Modifiers {
            extend: self.mods.shift_key(),
            toggle: if cfg!(target_os = "macos") { self.mods.super_key() } else { self.mods.control_key() },
        }
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        let viewport = self.viewport();
        let (Some(s), Some(model), Some(layer)) = (self.surface.as_mut(), self.model.as_mut(), self.layer.as_mut()) else {
            return;
        };

        // Main-thread share: the script's input, then the hand-over.
        let model_started = Instant::now();
        if let Some(runner) = self.runner.as_mut() {
            runner.before_frame(model, layer.renderer().loader_stats(), &self.template, viewport);
            if runner.done {
                if !self.reported {
                    self.reported = true;
                    report(self);
                }
                event_loop.exit();
                return;
            }
        }
        let changed = model.publish();
        let model_ms = model_started.elapsed().as_secs_f64() * 1000.0;
        if !changed && !layer.animating() && self.runner.is_none() {
            // Idle: draw nothing.
            return;
        }

        let frame = match s.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return,
            _ => {
                s.surface.configure(&s.gpu.device, &s.config);
                return;
            }
        };
        // Render-thread share: the layer.
        let (w, h) = (s.config.width as f32, s.config.height as f32);
        let info = FrameInfo {
            gpu: &s.gpu,
            format: s.config.format,
            extended: s.extended,
            viewport: PxRect { x: 0.0, y: 0.0, w, h },
            time: self.epoch.elapsed(),
        };
        layer.prepare(&info);
        let stats = layer.renderer().last_stats();
        let target = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = s.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_viewport(0.0, 0.0, w, h, 0.0, 1.0);
            layer.draw(&mut pass);
        }
        s.gpu.queue.submit([encoder.finish()]);
        s.gpu.queue.present(frame);
        let presented = Instant::now();
        let interval = self.last_present.map(|l| (presented - l).as_secs_f64() * 1000.0).unwrap_or(0.0);
        self.last_present = Some(presented);

        if let Some(runner) = self.runner.as_mut() {
            runner.after_frame(stats, model_ms, interval, presented);
        } else {
            self.status_frames.push((interval, stats));
            if self.status_started.elapsed() > Duration::from_secs(2) {
                let n = self.status_frames.len() as f64;
                let mut prep: Vec<f64> = self.status_frames.iter().map(|f| f.1.prepare_ms).collect();
                let missing: u32 = self.status_frames.iter().map(|f| f.1.missing).sum();
                let visible: u32 = self.status_frames.iter().map(|f| f.1.visible).sum();
                let (cell, cap, used, _) = layer.renderer().cache_info();
                eprintln!(
                    "{:.0} fps | prepare p99 {:.2} ms | placeholders {:.1}% | cache {used}/{cap} × {cell}px | tile {} pt | selected {}",
                    n / self.status_started.elapsed().as_secs_f64(),
                    bench::percentile(&mut prep, 0.99),
                    100.0 * missing as f64 / visible.max(1) as f64,
                    model.params().tile,
                    model.selection().count(),
                );
                self.status_frames.clear();
                self.status_started = Instant::now();
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // The sharpest, then fastest screen: the built-in 2x, 120 Hz panel here
        // (an external 4K at 1x may be the main display).
        for m in event_loop.available_monitors() {
            eprintln!(
                "monitor {:?}: scale {}, refresh {:?} mHz, {:?} at {:?}",
                m.name().unwrap_or_default(),
                m.scale_factor(),
                m.refresh_rate_millihertz(),
                m.size(),
                m.position()
            );
        }
        let monitor = event_loop
            .available_monitors()
            .max_by_key(|m| ((m.scale_factor() * 100.0) as u32, m.refresh_rate_millihertz().unwrap_or(0)));
        let mut attributes = Window::default_attributes().with_title("grid_host").with_inner_size(LogicalSize::new(1400.0, 900.0));
        if let Some(m) = &monitor {
            // macOS lays screens out in points: convert with that screen's scale.
            let p = m.position().to_logical::<f64>(m.scale_factor());
            attributes = attributes.with_position(LogicalPosition::new(p.x + 40.0, p.y + 40.0));
            self.screen_hz = m.refresh_rate_millihertz().map(|r| r as f64 / 1000.0).unwrap_or(60.0);
            self.screen_name = m.name().unwrap_or_default();
        }
        let window = Arc::new(event_loop.create_window(attributes).expect("window"));
        if let Some(m) = &monitor {
            // Some macOS set-ups ignore the position at creation.
            let p = m.position().to_logical::<f64>(m.scale_factor());
            window.set_outer_position(LogicalPosition::new(p.x + 40.0, p.y + 40.0));
        }
        print_window_number(&window);
        eprintln!("window scale {}", window.scale_factor());
        let surface = make_surface(window.clone(), self.args.hdr);
        let (items, load_ms) = load_items(&self.args.library);
        self.load_ms = load_ms;
        self.template = items.iter().take(4096).copied().collect();
        self.window = Some(window);
        let (vw, vh, scale) = self.viewport();

        let started = Instant::now();
        let params = Params { viewport_w: vw, viewport_h: vh, tile: self.args.tile, ..Params::default() };
        let mut model = GridModel::new(items, SortOrder::NewestFirst, params, scale);
        let source = SqliteThumbnails::open(self.args.library.join("thumbs.sqlite")).expect("thumbs.sqlite");
        let renderer = GridRenderer::new(
            &surface.gpu.device,
            &surface.gpu.queue,
            surface.config.format,
            &source,
            RenderOptions {
                threads: self.args.threads,
                decoder: self.args.decoder,
                budget_mb: self.args.budget_mb,
                rebuild_on_class_change: self.args.rebuild,
                ..Default::default()
            },
        )
        .expect("renderer");
        let layer = GridLayer::new(renderer, model.view_slot());
        self.create_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.sections_at_start = model.layout().section_count();
        if self.args.select_demo {
            // A range, a toggled item and a focus, for a screenshot.
            model.navigate(Nav::Home, Modifiers::NONE);
            model.navigate(Nav::Right, Modifiers::EXTEND);
            model.navigate(Nav::Right, Modifiers::EXTEND);
            model.navigate(Nav::Down, Modifiers::TOGGLE);
        }
        if self.args.bench {
            self.runner = Some(bench::Runner::new(bench::script()));
        }
        self.surface = Some(surface);
        self.model = Some(model);
        self.layer = Some(layer);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if !matches!(event, WindowEvent::RedrawRequested | WindowEvent::CursorMoved { .. }) {
            self.input_dirty = true;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(s) = &mut self.surface {
                    s.config.width = size.width.max(1);
                    s.config.height = size.height.max(1);
                    s.surface.configure(&s.gpu.device, &s.config);
                }
                let (vw, vh, scale) = self.viewport();
                if let Some(m) = &mut self.model {
                    m.set_viewport(vw, vh, scale);
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let scale = self.scale();
                self.cursor = (position.x / scale, position.y / scale);
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } if self.runner.is_none() => {
                let mods = self.selection_mods();
                let (x, y) = self.cursor;
                if let Some(m) = &mut self.model {
                    m.click(x, y, mods);
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.runner.is_none() => {
                let scale = self.scale();
                let Some(m) = &mut self.model else { return };
                let (dx, dy) = match delta {
                    MouseScrollDelta::PixelDelta(p) => (p.x / scale, p.y / scale),
                    MouseScrollDelta::LineDelta(x, y) => (x as f64 * 40.0, y as f64 * 40.0),
                };
                let d = if m.mode() == Mode::Strip && dx.abs() > dy.abs() { dx } else { dy };
                m.scroll_by(-d);
            }
            WindowEvent::KeyboardInput { event, .. } if self.runner.is_none() && event.state == ElementState::Pressed => {
                let mods = self.selection_mods();
                let command = self.mods.super_key() || self.mods.control_key();
                let Some(m) = &mut self.model else { return };
                let nav = match event.logical_key.as_ref() {
                    Key::Named(NamedKey::ArrowLeft) => Some(Nav::Left),
                    Key::Named(NamedKey::ArrowRight) => Some(Nav::Right),
                    Key::Named(NamedKey::ArrowUp) => Some(Nav::Up),
                    Key::Named(NamedKey::ArrowDown) => Some(Nav::Down),
                    Key::Named(NamedKey::Home) => Some(Nav::Home),
                    Key::Named(NamedKey::End) => Some(Nav::End),
                    Key::Named(NamedKey::PageUp) => Some(Nav::PageUp),
                    Key::Named(NamedKey::PageDown) => Some(Nav::PageDown),
                    _ => None,
                };
                if let Some(nav) = nav {
                    m.navigate(nav, mods);
                    return;
                }
                match event.logical_key.as_ref() {
                    Key::Character("a") if command => m.select_all(),
                    Key::Named(NamedKey::Escape) => m.clear_selection(),
                    Key::Character("+") | Key::Character("=") => m.set_tile((m.params().tile * 1.25).min(600.0)),
                    Key::Character("-") => m.set_tile((m.params().tile / 1.25).max(40.0)),
                    Key::Character("s") => {
                        let next = if m.mode() == Mode::Grid { Mode::Strip } else { Mode::Grid };
                        m.set_mode(next);
                    }
                    Key::Character("j") => {
                        self.jump_rng = self.jump_rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        let f = (self.jump_rng >> 11) as f64 / (1u64 << 53) as f64;
                        m.set_scroll(f * m.max_scroll());
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // The bench runs flat out. Interactively the loop sleeps until input
        // arrives or thumbnails are still coming, so an idle window presents
        // nothing.
        let bench = self.runner.is_some();
        event_loop.set_control_flow(if bench { ControlFlow::Poll } else { ControlFlow::Wait });
        let wanted = bench || std::mem::take(&mut self.input_dirty) || self.layer.as_ref().is_some_and(|l| l.animating());
        if wanted && let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

#[cfg(target_os = "macos")]
fn print_window_number(window: &Window) {
    use objc2_app_kit::NSView;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = window.window_handle() else { return };
    if let RawWindowHandle::AppKit(h) = handle.as_raw() {
        // SAFETY: winit hands out a live NSView for this window, used on the main thread.
        let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
        if let Some(w) = view.window() {
            eprintln!("window_number {}", w.windowNumber());
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn print_window_number(_: &Window) {}

fn report(app: &App) {
    let (Some(runner), Some(model), Some(layer), Some(s)) = (&app.runner, &app.model, &app.layer, &app.surface) else { return };
    let budget = 1000.0 / app.screen_hz.max(1.0);
    let (cell, capacity, _, bytes) = layer.renderer().cache_info();
    println!(
        "screen {} {:.0} Hz, scale {}, surface {:?}, {}",
        app.screen_name,
        app.screen_hz,
        app.scale(),
        s.config.format,
        s.gpu.adapter_name()
    );
    println!(
        "items {}, sections {}, load from SQLite {:.0} ms, model + renderer created in {:.1} ms",
        model.items().len(),
        app.sections_at_start,
        app.load_ms,
        app.create_ms
    );
    println!(
        "decoder {:?}, {} threads, cache {} MB ({} cells × {} px at the end), cache mode {}",
        app.args.decoder,
        app.args.threads,
        bytes / (1024 * 1024),
        capacity,
        cell,
        if app.args.rebuild { "rebuild per class (the spike's)" } else { "pages" }
    );
    println!("late = interval > {:.1} ms; model = main-thread share, prep = render-thread share", budget * 1.5);
    println!();
    println!(
        "{:<44} {:>6} {:>6} {:>7} {:>7} {:>5} {:>9} {:>8} {:>8} {:>8} {:>7} {:>7} {:>8} {:>8}",
        "phase",
        "frames",
        "fps",
        "p99 ms",
        "max ms",
        "late",
        "model p99",
        "prep p50",
        "prep p99",
        "prep max",
        "placeh%",
        "stale%",
        "full p50",
        "full max"
    );
    let mut json = Vec::new();
    for p in runner.phases.iter().filter(|p| !p.name.starts_with('_')) {
        let mut intervals: Vec<f64> = p.samples.iter().skip(1).map(|s| s.interval_ms).collect();
        let late = intervals.iter().filter(|i| **i > budget * 1.5).count();
        let mut prep: Vec<f64> = p.samples.iter().map(|s| s.stats.prepare_ms).collect();
        let mut model_ms: Vec<f64> = p.samples.iter().map(|s| s.model_ms).collect();
        let uploads: u32 = p.samples.iter().map(|s| s.stats.uploads).sum();
        let missing: u64 = p.samples.iter().map(|s| s.stats.missing as u64).sum();
        let stale: u64 = p.samples.iter().map(|s| s.stats.stale as u64).sum();
        let visible: u64 = p.samples.iter().map(|s| s.stats.visible as u64).sum();
        let placeholders = 100.0 * missing as f64 / visible.max(1) as f64;
        let stale_pct = 100.0 * stale as f64 / visible.max(1) as f64;
        let mut fills = p.fills_ms.clone();
        let mut sharp = p.sharp_ms.clone();
        let fps = p.samples.len() as f64 / p.seconds.max(1e-9);
        let p99 = bench::percentile(&mut intervals, 0.99);
        let max = intervals.iter().cloned().fold(f64::NAN, f64::max);
        let model99 = bench::percentile(&mut model_ms, 0.99);
        let model_max = model_ms.iter().cloned().fold(f64::NAN, f64::max);
        let prep50 = bench::percentile(&mut prep, 0.5);
        let prep99 = bench::percentile(&mut prep, 0.99);
        let prepmax = prep.iter().cloned().fold(f64::NAN, f64::max);
        let fill50 = bench::percentile(&mut fills, 0.5);
        let fillmax = fills.iter().cloned().fold(f64::NAN, f64::max);
        let sharp50 = bench::percentile(&mut sharp, 0.5);
        println!(
            "{:<44} {:>6} {:>6.1} {:>7.2} {:>7.2} {:>5} {:>9.3} {:>8.3} {:>8.3} {:>8.2} {:>7.1} {:>7.1} {:>8.0} {:>8.0}",
            p.name, p.samples.len(), fps, p99, max, late, model99, prep50, prep99, prepmax, placeholders, stale_pct, fill50, fillmax
        );
        for (k, v) in &p.notes {
            println!("    {k}: {v:.2}");
        }
        if !sharp.is_empty() && sharp50 > fill50 + 0.5 {
            println!("    sharp (right size class) after, p50: {sharp50:.0} ms");
        }
        if p.unfilled > 0 {
            println!("    not full within the limit: {}", p.unfilled);
        }
        if p.loader.done > 0 {
            let n = p.loader.done as f64;
            println!(
                "    loader: {} thumbnails, {:.0}/s, per thumbnail read {:.2} ms, decode {:.2} ms, resize {:.2} ms; uploads {} ({:.3} ms each), refused {}",
                p.loader.done,
                n / p.seconds.max(1e-9),
                p.loader.read_ms / n,
                p.loader.decode_ms / n,
                p.loader.resize_ms / n,
                p.loader.uploaded,
                p.loader.upload_ms / (p.loader.uploaded + p.loader.refused).max(1) as f64,
                p.loader.refused,
            );
        }
        json.push(format!(
            "{{\"phase\":\"{}\",\"frames\":{},\"fps\":{:.2},\"p99_ms\":{:.3},\"max_ms\":{:.3},\"late\":{},\"model_p99_ms\":{:.4},\"model_max_ms\":{:.4},\"prepare_p50_ms\":{:.4},\"prepare_p99_ms\":{:.4},\"prepare_max_ms\":{:.3},\"uploads\":{},\"placeholder_pct\":{:.2},\"stale_pct\":{:.2},\"fills_ms\":[{}],\"sharp_ms\":[{}],\"unfilled\":{},\"loaded\":{}}}",
            p.name,
            p.samples.len(),
            fps,
            p99,
            max,
            late,
            model99,
            model_max,
            prep50,
            prep99,
            prepmax,
            uploads,
            placeholders,
            stale_pct,
            p.fills_ms.iter().map(|f| format!("{f:.1}")).collect::<Vec<_>>().join(","),
            p.sharp_ms.iter().map(|f| format!("{f:.1}")).collect::<Vec<_>>().join(","),
            p.unfilled,
            p.loader.done
        ));
    }
    println!(
        "RESULT {{\"label\":\"{}\",\"cache\":\"{}\",\"decoder\":\"{:?}\",\"threads\":{},\"screen_hz\":{:.0},\"items\":{},\"phases\":[{}]}}",
        app.args.label,
        if app.args.rebuild { "rebuild" } else { "pages" },
        app.args.decoder,
        app.args.threads,
        app.screen_hz,
        model.items().len(),
        json.join(",")
    );
}

fn main() {
    let args = parse_args();
    let event_loop = EventLoop::new().expect("event loop");
    let mut app = App {
        args,
        window: None,
        surface: None,
        model: None,
        layer: None,
        template: Vec::new(),
        load_ms: 0.0,
        create_ms: 0.0,
        runner: None,
        last_present: None,
        epoch: Instant::now(),
        screen_hz: 60.0,
        screen_name: String::new(),
        mods: ModifiersState::empty(),
        cursor: (0.0, 0.0),
        status_started: Instant::now(),
        status_frames: Vec::new(),
        jump_rng: 99,
        reported: false,
        sections_at_start: 0,
        input_dirty: true,
    };
    event_loop.run_app(&mut app).expect("run");
}
