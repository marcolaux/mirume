//! Hosts `grid-engine` in a plain window: interactive, or `--bench` for the
//! scripted measurement.
//!
//! ```sh
//! grid-host --library ../../build/grid-library            # scroll, + / - zoom, s strip, j jump
//! grid-host --library ../../build/grid-library --bench    # prints a table and one RESULT line
//! ```

mod bench;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use grid_engine::{Decoder, FrameStats, Grid, GridOptions, Item, Mode};
use objc2::MainThreadMarker;
use objc2_app_kit::NSView;
use probe_engine::mac::{self, MetalView, ScreenChoice};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

struct Args {
    library: PathBuf,
    bench: bool,
    threads: usize,
    decoder: Decoder,
    budget_mb: u32,
    tile: f64,
    hdr: bool,
    screen: ScreenChoice,
    uploads: usize,
    worker_uploads: bool,
    label: String,
}

fn parse_args() -> Args {
    let mut a = Args {
        library: PathBuf::from("../../build/grid-library"),
        bench: false,
        threads: 6,
        decoder: Decoder::Turbo,
        budget_mb: 256,
        tile: 160.0,
        hdr: true,
        screen: ScreenChoice::Hdr,
        uploads: 64,
        worker_uploads: true,
        label: String::new(),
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
                    "turbo" => Decoder::Turbo,
                    other => panic!("unknown decoder {other} (zune|turbo)"),
                }
            }
            "--budget-mb" => a.budget_mb = value().parse().expect("--budget-mb"),
            "--tile" => a.tile = value().parse().expect("--tile"),
            "--uploads" => a.uploads = value().parse().expect("--uploads"),
            "--sdr-surface" => a.hdr = false,
            "--upload" => {
                a.worker_uploads = match value().as_str() {
                    "main" => false,
                    "worker" => true,
                    other => panic!("unknown upload mode {other} (main|worker)"),
                }
            }
            "--label" => a.label = value(),
            "--screen" => {
                a.screen = match value().as_str() {
                    "sdr" => ScreenChoice::Sdr,
                    "keep" => ScreenChoice::Keep,
                    _ => ScreenChoice::Hdr,
                }
            }
            other => panic!("unknown argument {other}"),
        }
    }
    a
}

/// Loads the items, newest first. Returns the items and the milliseconds it took.
fn load_items(library: &std::path::Path) -> (Vec<Item>, f64) {
    let started = Instant::now();
    let db = rusqlite::Connection::open_with_flags(
        library.join("library.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .expect("open library.sqlite");
    let mut statement = db
        .prepare("SELECT id, capture_time, width, height FROM item ORDER BY capture_time DESC, id DESC")
        .expect("prepare");
    let items: Vec<Item> = statement
        .query_map([], |row| {
            let key: i64 = row.get(1)?;
            let w: f64 = row.get(2)?;
            let h: f64 = row.get(3)?;
            Ok(Item { id: row.get(0)?, key, day: key.div_euclid(86_400) as i32, aspect: (w / h) as f32 })
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    (items, started.elapsed().as_secs_f64() * 1000.0)
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    adapter: String,
}

fn make_gpu(metal: &MetalView, hdr: bool) -> Gpu {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    // SAFETY: the layer belongs to `metal`, which outlives the surface.
    let surface = unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(metal.layer_ptr()))
    }
    .expect("surface");
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: Some(&surface),
        ..Default::default()
    }))
    .expect("adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("grid-host"),
        required_limits: wgpu::Limits {
            max_texture_array_layers: adapter.limits().max_texture_array_layers,
            ..wgpu::Limits::default()
        },
        ..Default::default()
    }))
    .expect("device");
    let caps = surface.get_capabilities(&adapter);
    let mut format = caps.formats[0];
    let mut color_space = wgpu::SurfaceColorSpace::Auto;
    let float = caps.format_capabilities.iter().any(|c| {
        c.format == wgpu::TextureFormat::Rgba16Float
            && c.color_spaces.contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
    });
    if hdr && float {
        format = wgpu::TextureFormat::Rgba16Float;
        color_space = wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
    } else if let Some(srgb) = caps.formats.iter().find(|f| f.remove_srgb_suffix() != **f) {
        format = *srgb;
    }
    let (w, h) = metal.pixel_size();
    let mut config = surface.get_default_config(&adapter, w.max(1), h.max(1)).expect("config");
    config.format = format;
    config.color_space = color_space;
    config.present_mode = wgpu::PresentMode::Fifo;
    config.desired_maximum_frame_latency = 2;
    surface.configure(&device, &config);
    Gpu { device, queue, surface, config, adapter: adapter.get_info().name }
}

struct App {
    args: Args,
    window: Option<Window>,
    metal: Option<MetalView>,
    gpu: Option<Gpu>,
    grid: Option<Grid>,
    template: Vec<Item>,
    load_ms: f64,
    initial_layout_ms: f64,
    runner: Option<bench::Runner>,
    last_present: Option<Instant>,
    scale: f64,
    screen_fps: i64,
    screen_name: String,
    // Interactive status.
    window_started: Instant,
    window_frames: Vec<(f64, FrameStats)>,
    jump_rng: u64,
    reported: bool,
    sections_at_start: usize,
}

impl App {
    fn viewport(&self) -> (f64, f64, f64) {
        let (w, h) = self.metal.as_ref().map(|m| m.pixel_size()).unwrap_or((1, 1));
        (w as f64 / self.scale, h as f64 / self.scale, self.scale)
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        let viewport = self.viewport();
        let (Some(gpu), Some(grid)) = (self.gpu.as_mut(), self.grid.as_mut()) else { return };
        if let Some(runner) = self.runner.as_mut() {
            runner.before_frame(grid, &self.template, viewport);
            if runner.done {
                if !self.reported {
                    self.reported = true;
                    report(self);
                }
                event_loop.exit();
                return;
            }
        }
        let stats = grid.prepare();
        let frame = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return,
            _ => {
                gpu.surface.configure(&gpu.device, &gpu.config);
                return;
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        grid.render(&mut encoder, &view, (gpu.config.width, gpu.config.height));
        gpu.queue.submit([encoder.finish()]);
        gpu.queue.present(frame);
        let presented = Instant::now();
        let interval = self
            .last_present
            .map(|l| (presented - l).as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        self.last_present = Some(presented);

        if let Some(runner) = self.runner.as_mut() {
            runner.after_frame(stats, interval, presented);
        } else {
            self.window_frames.push((interval, stats));
            if self.window_started.elapsed() > Duration::from_secs(2) {
                let n = self.window_frames.len() as f64;
                let mut prep: Vec<f64> = self.window_frames.iter().map(|f| f.1.prepare_ms).collect();
                let missing: u32 = self.window_frames.iter().map(|f| f.1.missing).sum();
                let visible: u32 = self.window_frames.iter().map(|f| f.1.visible).sum();
                let (slot, cap, used, _) = grid.cache_info();
                eprintln!(
                    "{:.0} fps | prepare p99 {:.2} ms | placeholders {:.1}% | cache {used}/{cap} × {slot}px | tile {} pt",
                    n / self.window_started.elapsed().as_secs_f64(),
                    bench::percentile(&mut prep, 0.99),
                    100.0 * missing as f64 / visible.max(1) as f64,
                    grid.params().tile
                );
                self.window_frames.clear();
                self.window_started = Instant::now();
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mtm = MainThreadMarker::new().expect("main thread");
        let window = event_loop
            .create_window(Window::default_attributes().with_title("grid-host"))
            .expect("window");
        let RawWindowHandle::AppKit(handle) = window.window_handle().unwrap().as_raw() else {
            panic!("not AppKit");
        };
        // SAFETY: winit hands out a live NSView for this window.
        let content: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        let ns_window = content.window().expect("view has a window");
        mac::place_window(mtm, &ns_window, self.args.screen, 1400.0, 900.0);
        let metal = mac::make_metal_view(mtm, content.bounds(), ns_window.backingScaleFactor());
        content.addSubview(&metal.view);
        metal.sync_scale();
        self.scale = ns_window.backingScaleFactor();
        if let Some(screen) = mac::screen_of(&ns_window) {
            self.screen_fps = screen.max_fps;
            self.screen_name = screen.name;
        }
        eprintln!("window_number {}", mac::window_number(&ns_window));
        let gpu = make_gpu(&metal, self.args.hdr);
        let (items, load_ms) = load_items(&self.args.library);
        self.load_ms = load_ms;
        self.template = items.iter().take(4096).copied().collect();
        let (pw, ph) = metal.pixel_size();
        let started = Instant::now();
        let grid = Grid::new(
            gpu.device.clone(),
            gpu.queue.clone(),
            gpu.config.format,
            items,
            &self.args.library.join("thumbs.sqlite"),
            (pw as f64 / self.scale, ph as f64 / self.scale),
            self.scale,
            GridOptions {
                threads: self.args.threads,
                decoder: self.args.decoder,
                budget_mb: self.args.budget_mb,
                tile: self.args.tile,
                mode: Mode::Grid,
                uploads_per_frame: self.args.uploads,
                worker_uploads: self.args.worker_uploads,
                ..Default::default()
            },
        )
        .expect("grid");
        self.initial_layout_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.sections_at_start = grid.section_count();
        if self.args.bench {
            self.runner = Some(bench::Runner::new(bench::script()));
        }
        self.window = Some(window);
        self.metal = Some(metal);
        self.gpu = Some(gpu);
        self.grid = Some(grid);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                let Some(metal) = &self.metal else { return };
                metal.sync_scale();
                if let Some(w) = metal.view.window() {
                    self.scale = w.backingScaleFactor();
                }
                let (w, h) = metal.pixel_size();
                if let Some(gpu) = &mut self.gpu {
                    gpu.config.width = w.max(1);
                    gpu.config.height = h.max(1);
                    gpu.surface.configure(&gpu.device, &gpu.config);
                }
                let (vw, vh, s) = self.viewport();
                if let Some(grid) = &mut self.grid {
                    grid.set_viewport(vw, vh, s);
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.runner.is_none() => {
                let Some(grid) = &mut self.grid else { return };
                let (dx, dy) = match delta {
                    MouseScrollDelta::PixelDelta(p) => (p.x / self.scale, p.y / self.scale),
                    MouseScrollDelta::LineDelta(x, y) => (x as f64 * 40.0, y as f64 * 40.0),
                };
                let d = if grid.mode() == Mode::Strip && dx.abs() > dy.abs() { dx } else { dy };
                grid.scroll_by(-d);
            }
            WindowEvent::KeyboardInput { event, .. } if self.runner.is_none() && event.state == ElementState::Pressed => {
                let Some(grid) = &mut self.grid else { return };
                match event.logical_key.as_ref() {
                    Key::Character("+") | Key::Character("=") => grid.set_tile((grid.params().tile * 1.25).min(600.0)),
                    Key::Character("-") => grid.set_tile((grid.params().tile / 1.25).max(48.0)),
                    Key::Character("s") => {
                        let next = if grid.mode() == Mode::Grid { Mode::Strip } else { Mode::Grid };
                        grid.set_mode(next);
                    }
                    Key::Character("j") => {
                        self.jump_rng = self.jump_rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        let f = (self.jump_rng >> 11) as f64 / (1u64 << 53) as f64;
                        grid.set_scroll(f * grid.max_scroll());
                    }
                    Key::Named(NamedKey::Home) => grid.set_scroll(0.0),
                    Key::Named(NamedKey::End) => grid.set_scroll(f64::MAX),
                    Key::Named(NamedKey::ArrowRight) | Key::Named(NamedKey::ArrowDown) => {
                        if let Some(i) = grid.anchor().and_then(|a| grid_engine::layout::find(grid.items(), a.key, a.id)) {
                            let step = if grid.mode() == Mode::Grid && event.logical_key == Key::Named(NamedKey::ArrowDown) { grid.columns() } else { 1 };
                            grid.center_on(i + step);
                        }
                    }
                    Key::Named(NamedKey::ArrowLeft) | Key::Named(NamedKey::ArrowUp) => {
                        if let Some(i) = grid.anchor().and_then(|a| grid_engine::layout::find(grid.items(), a.key, a.id)) {
                            let step = if grid.mode() == Mode::Grid && event.logical_key == Key::Named(NamedKey::ArrowUp) { grid.columns() } else { 1 };
                            grid.center_on(i.saturating_sub(step));
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::Poll);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

fn report(app: &App) {
    let (Some(runner), Some(grid), Some(gpu)) = (&app.runner, &app.grid, &app.gpu) else { return };
    let budget = 1000.0 / app.screen_fps.max(1) as f64;
    let (slot, capacity, _, bytes) = grid.cache_info();
    println!(
        "screen {} {} Hz, scale {}, surface {:?}, {}",
        app.screen_name, app.screen_fps, app.scale, gpu.config.format, gpu.adapter
    );
    println!(
        "items {}, sections {}, load from SQLite {:.0} ms, grid created in {:.1} ms",
        grid.items().len(),
        app.sections_at_start,
        app.load_ms,
        app.initial_layout_ms
    );
    println!(
        "decoder {:?}, {} threads, uploads by {}, cache {} MB ({} slots × {} px at the end), main-thread uploads ≤ {}/frame",
        app.args.decoder,
        app.args.threads,
        if app.args.worker_uploads { "loader threads" } else { "the main thread" },
        bytes / (1024 * 1024),
        capacity,
        slot,
        app.args.uploads
    );
    println!();
    println!(
        "{:<38} {:>6} {:>6} {:>7} {:>7} {:>5} {:>8} {:>8} {:>7} {:>8} {:>8} {:>7}",
        "phase", "frames", "fps", "p99 ms", "max ms", "late", "prep p99", "prep max", "uploads", "placeh.%", "fill p50", "fill max"
    );
    let mut json = Vec::new();
    for p in runner.phases.iter().filter(|p| !p.name.starts_with('_')) {
        let mut intervals: Vec<f64> = p.samples.iter().skip(1).map(|s| s.interval_ms).collect();
        let late = intervals.iter().filter(|i| **i > budget * 1.5).count();
        let mut prep: Vec<f64> = p.samples.iter().map(|s| s.stats.prepare_ms).collect();
        let uploads: u32 = p.samples.iter().map(|s| s.stats.uploads).sum();
        let refused: u32 = p.samples.iter().map(|s| s.stats.refused).sum();
        let missing: u64 = p.samples.iter().map(|s| s.stats.missing as u64).sum();
        let visible: u64 = p.samples.iter().map(|s| s.stats.visible as u64).sum();
        let placeholders = 100.0 * missing as f64 / visible.max(1) as f64;
        let mut fills = p.fills_ms.clone();
        let fps = p.samples.len() as f64 / p.seconds.max(1e-9);
        let p99 = bench::percentile(&mut intervals, 0.99);
        let max = intervals.iter().cloned().fold(f64::NAN, f64::max);
        let prep99 = bench::percentile(&mut prep, 0.99);
        let prepmax = prep.iter().cloned().fold(f64::NAN, f64::max);
        let fill50 = bench::percentile(&mut fills, 0.5);
        let fillmax = fills.iter().cloned().fold(f64::NAN, f64::max);
        println!(
            "{:<38} {:>6} {:>6.1} {:>7.2} {:>7.2} {:>5} {:>8.2} {:>8.2} {:>7} {:>8.1} {:>8.0} {:>7.0}",
            p.name,
            p.samples.len(),
            fps,
            p99,
            max,
            late,
            prep99,
            prepmax,
            uploads,
            placeholders,
            fill50,
            fillmax
        );
        for (k, v) in &p.notes {
            println!("    {k}: {v:.2}");
        }
        let mean = |f: &dyn Fn(&FrameStats) -> f64| {
            p.samples.iter().map(|s| f(&s.stats)).sum::<f64>() / p.samples.len().max(1) as f64
        };
        let upload_total: f64 = p.samples.iter().map(|s| s.stats.upload_ms).sum();
        if !p.samples.is_empty() {
            println!(
                "    prepare, mean ms: region {:.3}, uploads {:.3} ({:.3} per upload), instances {:.3}, wanted list {:.3}",
                mean(&|s| s.region_ms),
                mean(&|s| s.upload_ms),
                upload_total / uploads.max(1) as f64,
                mean(&|s| s.instances_ms),
                mean(&|s| s.wants_ms)
            );
        }
        if p.unfilled > 0 {
            println!("    not full within the limit: {}", p.unfilled);
        }
        if refused > 0 {
            println!("    uploads refused (cache full of more urgent tiles): {refused}");
        }
        if p.loader.done > 0 {
            let n = p.loader.done as f64;
            println!(
                "    loader: {} thumbnails, {:.0}/s, per thumbnail read {:.2} ms, decode {:.2} ms, resize {:.2} ms",
                p.loader.done,
                n / p.seconds.max(1e-9),
                p.loader.read_ms / n,
                p.loader.decode_ms / n,
                p.loader.resize_ms / n
            );
            println!(
                "    uploads: {} done, {} refused, {:.3} ms each on {}",
                p.loader.uploaded,
                p.loader.refused,
                p.loader.upload_ms / (p.loader.uploaded + p.loader.refused).max(1) as f64,
                if app.args.worker_uploads { "loader threads" } else { "the main thread" }
            );
        }
        json.push(format!(
            "{{\"phase\":\"{}\",\"frames\":{},\"fps\":{:.2},\"p99_ms\":{:.3},\"max_ms\":{:.3},\"late\":{},\"prepare_p99_ms\":{:.3},\"prepare_max_ms\":{:.3},\"uploads\":{},\"placeholder_pct\":{:.2},\"fills_ms\":[{}],\"unfilled\":{},\"loaded\":{}}}",
            p.name,
            p.samples.len(),
            fps,
            p99,
            max,
            late,
            prep99,
            prepmax,
            uploads,
            placeholders,
            p.fills_ms.iter().map(|f| format!("{f:.1}")).collect::<Vec<_>>().join(","),
            p.unfilled,
            p.loader.done
        ));
    }
    println!(
        "RESULT {{\"label\":\"{}\",\"worker_uploads\":{},\"decoder\":\"{:?}\",\"threads\":{},\"screen_hz\":{},\"phases\":[{}]}}",
        app.args.label,
        app.args.worker_uploads,
        app.args.decoder,
        app.args.threads,
        app.screen_fps,
        json.join(",")
    );
}

fn main() {
    let args = parse_args();
    let event_loop = EventLoop::new().expect("event loop");
    let mut app = App {
        args,
        window: None,
        metal: None,
        gpu: None,
        grid: None,
        template: Vec::new(),
        load_ms: 0.0,
        initial_layout_ms: 0.0,
        runner: None,
        last_present: None,
        scale: 2.0,
        screen_fps: 60,
        screen_name: String::new(),
        window_started: Instant::now(),
        window_frames: Vec::new(),
        jump_rng: 99,
        reported: false,
        sections_at_start: 0,
    };
    event_loop.run_app(&mut app).expect("run");
}
