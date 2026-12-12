//! Hosts the edit-engine spike.
//!
//! ```sh
//! edit-host                     # window: f fit/100%, arrows pan, c/C clarity, x/X compress,
//!                               #         r/R radius, b blur/guided base, e/E exposure
//! edit-host --bench             # scripted slider drags, then a full 100 MP apply; one RESULT line
//! edit-host --quality --out DIR # headless: debug-target PNGs, halo and proxy-error numbers
//! ```
//!
//! Everything is drawn from the generated debug target; no picture is read.

use std::path::{Path, PathBuf};
use std::time::Instant;

use edit_engine::{Base, Engine, HEIGHT, Params, View, WIDTH};
use objc2::MainThreadMarker;
use objc2_app_kit::NSView;
use probe_engine::mac::{self, MetalView, ScreenChoice};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

struct Args {
    bench: bool,
    quality: bool,
    out: PathBuf,
    proxy_level: u32,
    full_moments: bool,
    label: String,
}

fn parse_args() -> Args {
    let mut a = Args {
        bench: false,
        quality: false,
        out: PathBuf::from("../../build/spike-results/edit"),
        proxy_level: 4,
        full_moments: true,
        label: String::new(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--bench" => a.bench = true,
            "--quality" => a.quality = true,
            "--out" => a.out = PathBuf::from(it.next().expect("--out needs a path")),
            "--proxy-level" => a.proxy_level = it.next().and_then(|v| v.parse().ok()).expect("--proxy-level"),
            "--mip-moments" => a.full_moments = false,
            "--label" => a.label = it.next().expect("--label"),
            other => panic!("unknown argument {other}"),
        }
    }
    a
}

fn request_device(adapter: &wgpu::Adapter) -> (wgpu::Device, wgpu::Queue) {
    let limits = adapter.limits();
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("edit-host"),
        required_features: Engine::wanted_features() & adapter.features(),
        required_limits: wgpu::Limits {
            max_texture_dimension_2d: limits.max_texture_dimension_2d,
            max_buffer_size: limits.max_buffer_size,
            ..wgpu::Limits::default()
        },
        ..Default::default()
    }))
    .expect("device")
}

/// Process memory: current and peak physical footprint, in MB.
fn footprint_mb() -> (f64, f64) {
    // SAFETY: proc_pid_rusage fills the struct for our own pid.
    unsafe {
        let mut info: libc::rusage_info_v4 = std::mem::zeroed();
        let ok = libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            &mut info as *mut libc::rusage_info_v4 as *mut libc::rusage_info_t,
        );
        if ok != 0 {
            return (f64::NAN, f64::NAN);
        }
        (info.ri_phys_footprint as f64 / 1048576.0, info.ri_lifetime_max_phys_footprint as f64 / 1048576.0)
    }
}

// ---- quality (headless) ------------------------------------------------------

fn srgb(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let y = if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
    (y * 255.0 + 0.5) as u8
}

fn luma(p: &[f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

/// Writes two PNGs: SDR (clipped at white) and a log view mapping −10…+4 stops
/// to black…white, which shows halos and banding at every brightness.
fn write_png(dir: &Path, name: &str, size: (u32, u32), pixels: &[[f32; 4]]) {
    for (suffix, f) in [("sdr", 0), ("log", 1)] {
        let mut data = Vec::with_capacity(pixels.len() * 3);
        for p in pixels {
            if f == 0 {
                data.extend([srgb(p[0]), srgb(p[1]), srgb(p[2])]);
            } else {
                let y = luma(p).max(1e-6);
                let v = ((y.log2() + 10.0) / 14.0).clamp(0.0, 1.0);
                let scale = if luma(p) > 0.0 { v / y.max(1e-6) } else { 0.0 };
                // Keep hue: scale RGB so luminance lands on the log value.
                data.extend([
                    (p[0] * scale).clamp(0.0, 1.0),
                    (p[1] * scale).clamp(0.0, 1.0),
                    (p[2] * scale).clamp(0.0, 1.0),
                ]
                .map(|c| (c * 255.0 + 0.5) as u8));
            }
        }
        let path = dir.join(format!("{name}-{suffix}.png"));
        let file = std::fs::File::create(&path).expect("create png");
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().expect("png header").write_image_data(&data).expect("png data");
    }
}

/// Overshoot on the bright side and undershoot on the dark side of a vertical
/// step edge at `edge` in `row`, in stops, relative to plateaus 200–300 px away.
fn halo(row: &[[f32; 4]], edge: usize) -> (f32, f32) {
    let l = |i: usize| luma(&row[i]).max(1e-6).log2();
    let median = |range: std::ops::Range<usize>| {
        let mut v: Vec<f32> = range.map(l).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    };
    let bright = median(edge - 300..edge - 200);
    let dark = median(edge + 200..edge + 300);
    let over = (edge - 150..edge - 2).map(l).fold(f32::MIN, f32::max) - bright;
    let under = dark - (edge + 2..edge + 150).map(l).fold(f32::MAX, f32::min);
    (over.max(0.0), under.max(0.0))
}

fn quality(args: &Args) {
    std::fs::create_dir_all(&args.out).expect("out dir");
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("adapter");
    let (device, queue) = request_device(&adapter);
    let mut engine = Engine::new(device, queue, args.proxy_level, args.full_moments);
    let gen_ms = engine.generate_debug_image();
    println!(
        "debug target {WIDTH}×{HEIGHT} ({:.1} MP) generated in {gen_ms:.0} ms; proxy {:?} (level {}), moments from {}",
        WIDTH as f64 * HEIGHT as f64 / 1e6,
        engine.proxy_size(),
        engine.proxy_level(),
        if args.full_moments { "full resolution" } else { "the mip" }
    );

    let fit = (2912, 2184);
    let looks: [(&str, Params); 4] = [
        ("original", Params::default()),
        ("clarity-guided", Params { clarity: 1.0, ..Default::default() }),
        ("clarity-blur", Params { clarity: 1.0, base: Base::Blur, ..Default::default() }),
        ("tone-guided", Params { compress: 0.5, clarity: 0.3, ..Default::default() }),
    ];
    // 100% crops: name, top-left in source pixels.
    let crops: [(&str, [f32; 2]); 4] = [
        ("edge", [1689.0 - 800.0, 700.0]),
        ("silhouette", [1456.0 - 800.0, 5824.0 + 1300.0]),
        ("sun", [2912.0 + 2038.0 - 800.0, 728.0 - 500.0]),
        ("star", [4368.0 - 800.0, 4368.0 - 500.0]),
    ];
    let crop = (1600, 1000);
    let mut identity_max = 0.0f32;
    let mut originals: Vec<Vec<[f32; 4]>> = Vec::new();
    for (name, params) in looks {
        engine.set_params(params);
        let pixels = engine.render_offscreen(View::Fit, fit);
        write_png(&args.out, &format!("fit-{name}"), fit, &pixels);
        for (i, (cname, origin)) in crops.iter().enumerate() {
            let pixels = engine.render_offscreen(View::Actual { origin: *origin }, crop);
            write_png(&args.out, &format!("100-{cname}-{name}"), crop, &pixels);
            if name == "original" {
                originals.push(pixels.clone());
            }
            if name == "clarity-guided" || name == "clarity-blur" || name == "original" {
                if *cname == "edge" {
                    let row = &pixels[100 * crop.0 as usize..101 * crop.0 as usize];
                    let (over, under) = halo(row, 800);
                    println!("halo at the window edge, {name}: bright side +{over:.3} stops, dark side −{under:.3} stops");
                }
            }
            let _ = i;
        }
    }
    // Clarity 0, compress 0, contrast 1 must reproduce the source exactly.
    engine.set_params(Params::default());
    for (i, (_, origin)) in crops.iter().enumerate() {
        let again = engine.render_offscreen(View::Actual { origin: *origin }, crop);
        for (a, b) in again.iter().zip(&originals[i]) {
            identity_max = identity_max.max((a[0] - b[0]).abs().max((a[1] - b[1]).abs()));
        }
    }
    println!("identity check (neutral settings rendered twice): max difference {identity_max}");

    engine.set_params(Params { clarity: 1.0, ..Default::default() });
    for level in [2u32, 1] {
        let started = Instant::now();
        let (size, values) = engine.compare_base(level);
        let mut d: Vec<f32> = values.iter().map(|v| v[0].abs()).filter(|v| v.is_finite()).collect();
        d.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = d.len();
        let mean = d.iter().sum::<f32>() / n as f32;
        let over = |t: f32| 100.0 * d.iter().filter(|v| **v > t).count() as f64 / n as f64;
        // Which panels the large differences come from.
        let names = [
            "edges", "sky", "zone plate", "wedge", "texture", "star+lines", "skin", "patches", "silhouette", "fog",
            "noise", "ramps",
        ];
        let mut per: Vec<Vec<f32>> = vec![Vec::new(); 12];
        for (i, v) in values.iter().enumerate() {
            let x = i as u32 % size.0;
            let y = i as u32 / size.0;
            let panel = ((y * 3 / size.1).min(2) * 4 + (x * 4 / size.0).min(3)) as usize;
            if v[0].is_finite() {
                per[panel].push(v[0].abs());
            }
        }
        let summary: Vec<String> = per
            .iter_mut()
            .zip(names)
            .map(|(d, name)| {
                d.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let share = 100.0 * d.iter().filter(|v| **v > 0.25).count() as f64 / d.len().max(1) as f64;
                format!("{name} p99 {:.3} >0.25 {:.2}%", d[d.len() * 99 / 100], share)
            })
            .collect();
        println!("    by panel: {}", summary.join("; "));
        println!(
            "proxy base vs base computed at level {level} ({}×{}): mean {:.4}, p99 {:.4}, p99.9 {:.4}, max {:.3} stops; >0.1 stop {:.3}%, >0.25 stop {:.3}% ({:.0} ms)",
            size.0,
            size.1,
            mean,
            d[n * 99 / 100],
            d[n * 999 / 1000],
            d[n - 1],
            over(0.1),
            over(0.25),
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
    let (now, peak) = footprint_mb();
    println!("memory: {now:.0} MB now, {peak:.0} MB peak (quality mode holds extra comparison textures)");
}

// ---- window ----------------------------------------------------------------

struct Gpu {
    device: wgpu::Device,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    queue: wgpu::Queue,
}

#[derive(Default, Clone, Copy)]
struct Sample {
    interval_ms: f64,
    latency_ms: f64,
    cpu_ms: f64,
    base_ms: f64,
    view_ms: f64,
    rebuilt: bool,
}

struct Phase {
    name: &'static str,
    frames: u32,
    samples: Vec<Sample>,
}

struct App {
    args: Args,
    window: Option<Window>,
    metal: Option<MetalView>,
    gpu: Option<Gpu>,
    engine: Option<Engine>,
    view: View,
    params: Params,
    last_present: Option<Instant>,
    phases: Vec<Phase>,
    phase: usize,
    frame_in_phase: u32,
    screen_fps: i64,
    gen_ms: f64,
    done: bool,
    status_frames: Vec<Sample>,
    status_started: Instant,
}

fn bench_phases() -> Vec<Phase> {
    let p = |name, frames| Phase { name, frames, samples: Vec::new() };
    vec![
        p("_warm-up", 60),
        p("fit, clarity drag", 240),
        p("fit, radius drag (base every frame)", 240),
        p("fit, every slider every frame", 240),
        p("100%, clarity drag", 240),
        p("100%, pan + every slider every frame", 240),
    ]
}

impl App {
    fn script(&mut self, size: (u32, u32)) {
        let Some(phase) = self.phases.get(self.phase) else { return };
        let k = self.frame_in_phase as f32;
        let s = (k * 0.07).sin();
        let mut p = Params::default();
        match phase.name {
            "fit, clarity drag" => {
                self.view = View::Fit;
                p.clarity = 0.8 * s;
            }
            "fit, radius drag (base every frame)" => {
                self.view = View::Fit;
                p.clarity = 0.6;
                p.radius = 256.0 * (1.0 + 0.5 * s);
            }
            "fit, every slider every frame" | "100%, pan + every slider every frame" => {
                p.clarity = 0.6 + 0.4 * s;
                p.compress = 0.3 + 0.2 * (k * 0.05).cos();
                p.radius = 256.0 * (1.0 + 0.5 * s);
                p.eps = 0.05 * (1.0 + 0.5 * (k * 0.11).sin());
                p.exposure = 0.5 * (k * 0.09).sin();
                p.wb = [1.0 + 0.1 * s, 1.0, 1.0 - 0.1 * s];
                p.contrast = 1.0 + 0.2 * (k * 0.13).sin();
                p.saturation = 1.0 + 0.3 * (k * 0.08).sin();
                self.view = if phase.name.starts_with("fit") {
                    View::Fit
                } else {
                    // Pan diagonally across the frame.
                    let t = k / phase.frames as f32;
                    View::Actual {
                        origin: [t * (WIDTH - size.0) as f32, t * (HEIGHT - size.1) as f32],
                    }
                };
            }
            "100%, clarity drag" => {
                self.view = View::Actual { origin: [200.0, 300.0] };
                p.clarity = 0.8 * s;
            }
            _ => {
                self.view = View::Fit;
                p.clarity = 0.5 * s;
                p.radius = 256.0 * (1.0 + 0.3 * s);
            }
        }
        self.params = p;
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        if self.done {
            return;
        }
        let (Some(gpu), Some(_)) = (self.gpu.as_ref(), self.engine.as_ref()) else { return };
        let size = (gpu.config.width, gpu.config.height);
        let format = gpu.config.format;
        if self.args.bench {
            self.script(size);
        }
        let started = Instant::now();
        let engine = self.engine.as_mut().unwrap();
        engine.set_params(self.params);
        let gpu = self.gpu.as_ref().unwrap();
        let frame = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                gpu.surface.configure(&gpu.device, &gpu.config);
                return;
            }
        };
        let acquired = Instant::now();
        let target = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let rebuilt = engine.encode_frame(&mut encoder, &target, format, size, self.view);
        engine.finish_timing(&mut encoder);
        gpu.queue.submit([encoder.finish()]);
        gpu.queue.present(frame);
        // Recording and submitting, after the drawable arrived.
        let cpu_ms = (Instant::now() - acquired).as_secs_f64() * 1000.0;
        let timing = engine.read_timing();
        let done = Instant::now();
        let presented = done;
        let interval = self.last_present.map(|l| (presented - l).as_secs_f64() * 1000.0).unwrap_or(0.0);
        self.last_present = Some(presented);
        let get = |l: &str| timing.iter().find(|t| t.0 == l).map(|t| t.1).unwrap_or(0.0);
        let sample = Sample {
            interval_ms: interval,
            // From the new slider value to the GPU finishing the frame, minus
            // the wait for a drawable (display pacing, not work).
            latency_ms: (done - started).as_secs_f64() * 1000.0 - (acquired - started).as_secs_f64() * 1000.0,
            cpu_ms,
            base_ms: get("base") + get("moments"),
            view_ms: get("view"),
            rebuilt,
        };
        if !self.args.bench {
            self.status_frames.push(sample);
            if self.status_started.elapsed().as_secs_f64() > 2.0 {
                let n = self.status_frames.len() as f64;
                let view = self.status_frames.iter().map(|s| s.view_ms).sum::<f64>() / n;
                let base = self.status_frames.iter().filter(|s| s.rebuilt).map(|s| s.base_ms).fold(0.0, f64::max);
                eprintln!(
                    "{:.0} fps | view {:.2} ms GPU | last base {:.2} ms | clarity {:.2} compress {:.2} radius {:.0} {:?} | {:?}",
                    n / self.status_started.elapsed().as_secs_f64(),
                    view,
                    base,
                    self.params.clarity,
                    self.params.compress,
                    self.params.radius,
                    self.params.base,
                    self.view
                );
                self.status_frames.clear();
                self.status_started = Instant::now();
            }
            return;
        }
        let phase = &mut self.phases[self.phase];
        phase.samples.push(sample);
        self.frame_in_phase += 1;
        if self.frame_in_phase >= phase.frames {
            self.phase += 1;
            self.frame_in_phase = 0;
            if self.phase >= self.phases.len() {
                self.done = true;
                self.report();
                event_loop.exit();
            }
        }
    }

    fn report(&mut self) {
        let budget = 1000.0 / self.screen_fps.max(1) as f64;
        let gpu = self.gpu.as_ref().unwrap();
        println!(
            "surface {:?}, {}×{} px, display {} Hz; debug target {WIDTH}×{HEIGHT} generated in {:.0} ms",
            gpu.config.format, gpu.config.width, gpu.config.height, self.screen_fps, self.gen_ms
        );
        let engine = self.engine.as_ref().unwrap();
        println!(
            "proxy {:?} (level {}), moments from {}, timestamps {}",
            engine.proxy_size(),
            engine.proxy_level(),
            if self.args.full_moments { "full resolution" } else { "the mip" },
            engine.has_timer()
        );
        println!();
        println!(
            "{:<40} {:>6} {:>7} {:>5} {:>10} {:>10} {:>9} {:>9} {:>9}",
            "phase", "frames", "p99 ms", "late", "lat p95", "lat max", "view GPU", "base GPU", "base max"
        );
        let pct = |v: &mut Vec<f64>, q: f64| {
            if v.is_empty() {
                return f64::NAN;
            }
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[((v.len() - 1) as f64 * q).round() as usize]
        };
        let mut json = Vec::new();
        for p in self.phases.iter().filter(|p| !p.name.starts_with('_')) {
            let mut intervals: Vec<f64> = p.samples.iter().skip(1).map(|s| s.interval_ms).collect();
            let late = intervals.iter().filter(|i| **i > budget * 1.5).count();
            let mut lat: Vec<f64> = p.samples.iter().map(|s| s.latency_ms).collect();
            let mut view: Vec<f64> = p.samples.iter().map(|s| s.view_ms).collect();
            let mut base: Vec<f64> = p.samples.iter().filter(|s| s.rebuilt).map(|s| s.base_ms).collect();
            let p99 = pct(&mut intervals, 0.99);
            let lat95 = pct(&mut lat, 0.95);
            let latmax = lat.iter().cloned().fold(f64::NAN, f64::max);
            let view50 = pct(&mut view, 0.5);
            let base50 = pct(&mut base, 0.5);
            let basemax = base.iter().cloned().fold(f64::NAN, f64::max);
            println!(
                "{:<40} {:>6} {:>7.2} {:>5} {:>10.2} {:>10.2} {:>9.2} {:>9.2} {:>9.2}",
                p.name,
                p.samples.len(),
                p99,
                late,
                lat95,
                latmax,
                view50,
                base50,
                basemax
            );
            json.push(format!(
                "{{\"phase\":\"{}\",\"frames\":{},\"p99_ms\":{p99:.3},\"late\":{late},\"latency_p95_ms\":{lat95:.3},\"latency_max_ms\":{latmax:.3},\"view_gpu_ms\":{view50:.3},\"base_gpu_ms\":{base50:.3},\"base_gpu_max_ms\":{basemax:.3}}}",
                p.name,
                p.samples.len()
            ));
        }
        let size = {
            let gpu = self.gpu.as_ref().unwrap();
            (gpu.config.width, gpu.config.height)
        };
        let (after_phases, _) = footprint_mb();
        println!();
        println!("memory after the interactive phases: {after_phases:.0} MB");
        let engine = self.engine.as_mut().unwrap();
        engine.set_params(Params { clarity: 0.6, compress: 0.3, ..Default::default() });
        let fit = engine.view_throughput(View::Fit, size, 200);
        let actual = engine.view_throughput(View::Actual { origin: [4000.0, 3000.0] }, size, 200);
        println!();
        println!(
            "view pass GPU at {}x{} (throughput of 200 passes): fit {:.2} ms, 100% {:.2} ms",
            size.0, size.1, fit, actual
        );
        let box_only = engine.base_throughput(100, false);
        let with_moments = engine.base_throughput(50, true);
        println!(
            "base rebuild GPU (throughput): radius/eps change {:.2} ms, white-balance change (with moments) {:.2} ms",
            box_only, with_moments
        );
        let mut exports = Vec::new();
        for _ in 0..3 {
            exports.push(engine.export());
        }
        let best = exports.iter().cloned().min_by(|a, b| a.wall_ms.partial_cmp(&b.wall_ms).unwrap()).unwrap();
        println!();
        println!(
            "full {:.1} MP apply in {} tiles of 2048²: GPU {:.1} ms, wall {:.1} ms (best of 3; tiles wait for each other)",
            WIDTH as f64 * HEIGHT as f64 / 1e6,
            best.tiles,
            best.gpu_ms,
            best.wall_ms
        );
        let (now, peak) = footprint_mb();
        println!(
            "memory: {now:.0} MB now, {peak:.0} MB peak; source with mips {:.0} MB",
            Engine::source_bytes() as f64 / 1048576.0
        );
        println!(
            "RESULT {{\"label\":\"{}\",\"phases\":[{}],\"export_gpu_ms\":{:.2},\"export_wall_ms\":{:.2},\"memory_peak_mb\":{peak:.0}}}",
            self.args.label,
            json.join(","),
            best.gpu_ms,
            best.wall_ms
        );
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mtm = MainThreadMarker::new().expect("main thread");
        let window = event_loop
            .create_window(Window::default_attributes().with_title("edit-host"))
            .expect("window");
        let RawWindowHandle::AppKit(handle) = window.window_handle().unwrap().as_raw() else {
            panic!("not AppKit");
        };
        // SAFETY: winit hands out a live NSView for this window.
        let content: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        let ns_window = content.window().expect("view has a window");
        mac::place_window(mtm, &ns_window, ScreenChoice::Hdr, 1400.0, 900.0);
        let metal = mac::make_metal_view(mtm, content.bounds(), ns_window.backingScaleFactor());
        content.addSubview(&metal.view);
        metal.sync_scale();
        eprintln!("window_number {}", mac::window_number(&ns_window));
        if let Some(screen) = mac::screen_of(&ns_window) {
            self.screen_fps = screen.max_fps;
        }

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
        let (device, queue) = request_device(&adapter);
        let caps = surface.get_capabilities(&adapter);
        let float = caps.format_capabilities.iter().any(|c| {
            c.format == wgpu::TextureFormat::Rgba16Float
                && c.color_spaces.contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
        });
        let (w, h) = metal.pixel_size();
        let mut config = surface.get_default_config(&adapter, w.max(1), h.max(1)).expect("config");
        if float {
            config.format = wgpu::TextureFormat::Rgba16Float;
            config.color_space = wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&device, &config);

        let mut engine = Engine::new(device.clone(), queue.clone(), self.args.proxy_level, self.args.full_moments);
        self.gen_ms = engine.generate_debug_image();
        self.window = Some(window);
        self.metal = Some(metal);
        self.gpu = Some(Gpu { device, surface, config, queue });
        self.engine = Some(engine);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                let (Some(metal), Some(gpu)) = (&self.metal, &mut self.gpu) else { return };
                metal.sync_scale();
                let (w, h) = metal.pixel_size();
                gpu.config.width = w.max(1);
                gpu.config.height = h.max(1);
                gpu.surface.configure(&gpu.device, &gpu.config);
            }
            WindowEvent::KeyboardInput { event, .. } if !self.args.bench && event.state == ElementState::Pressed => {
                let p = &mut self.params;
                let pan = 400.0;
                match event.logical_key.as_ref() {
                    Key::Character("f") => {
                        self.view = match self.view {
                            View::Fit => View::Actual { origin: [889.0, 700.0] },
                            View::Actual { .. } => View::Fit,
                        }
                    }
                    Key::Character("c") => p.clarity = (p.clarity - 0.1).max(-1.0),
                    Key::Character("C") => p.clarity = (p.clarity + 0.1).min(2.0),
                    Key::Character("x") => p.compress = (p.compress - 0.1).max(0.0),
                    Key::Character("X") => p.compress = (p.compress + 0.1).min(1.0),
                    Key::Character("r") => p.radius = (p.radius / 1.25).max(16.0),
                    Key::Character("R") => p.radius = (p.radius * 1.25).min(1024.0),
                    Key::Character("e") => p.exposure -= 0.25,
                    Key::Character("E") => p.exposure += 0.25,
                    Key::Character("b") => {
                        p.base = if p.base == Base::Guided { Base::Blur } else { Base::Guided }
                    }
                    Key::Named(named) => {
                        if let View::Actual { origin } = &mut self.view {
                            match named {
                                NamedKey::ArrowLeft => origin[0] -= pan,
                                NamedKey::ArrowRight => origin[0] += pan,
                                NamedKey::ArrowUp => origin[1] -= pan,
                                NamedKey::ArrowDown => origin[1] += pan,
                                _ => {}
                            }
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

fn main() {
    let args = parse_args();
    if args.quality {
        quality(&args);
        return;
    }
    let bench = args.bench;
    let event_loop = EventLoop::new().expect("event loop");
    let mut app = App {
        args,
        window: None,
        metal: None,
        gpu: None,
        engine: None,
        view: View::Fit,
        params: Params::default(),
        last_present: None,
        phases: if bench { bench_phases() } else { Vec::new() },
        phase: 0,
        frame_in_phase: 0,
        screen_fps: 60,
        gen_ms: 0.0,
        done: false,
        status_frames: Vec::new(),
        status_started: Instant::now(),
    };
    event_loop.run_app(&mut app).expect("run");
}
