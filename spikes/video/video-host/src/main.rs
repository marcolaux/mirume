//! Hosts the hardware-video-into-wgpu spike (macOS VideoToolbox -> IOSurface -> Metal -> wgpu 31).
//!
//! ```sh
//! video-host --verify CLIP --out DIR [--mode zero-copy|cpu-transfer|software] [--tone-map]
//! video-host --throughput CLIP --mode zero-copy|cpu-transfer|software --frames 600
//! video-host --bench CLIP --mode zero-copy|cpu-transfer|software --seconds 60 [--screenshot PATH]
//! video-host CLIP  # interactive window: Space pause, e/E exposure, s/S saturation, r reset
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_app_kit::NSView;
use probe_engine::mac::{self, MetalView, ScreenChoice};
use video_engine::{
    ColorDesc, ColorHookParams, CpuUploader, DecodeMode, MetalZeroCopyImporter, VideoDecoder,
    VideoRenderer,
};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunKind {
    Interactive,
    Verify,
    Throughput,
    Bench,
}

struct Args {
    kind: RunKind,
    clip: PathBuf,
    mode: DecodeMode,
    out: PathBuf,
    frames: usize,
    seconds: f64,
    screen: ScreenChoice,
    screenshot: Option<PathBuf>,
    tone_map: bool,
    animate_hook: bool,
    label: String,
}

fn parse_mode(s: &str) -> DecodeMode {
    match s {
        "zero-copy" => DecodeMode::ZeroCopy,
        "cpu-transfer" => DecodeMode::CpuTransfer,
        "software" => DecodeMode::Software,
        other => panic!("unknown --mode {other} (expected zero-copy|cpu-transfer|software)"),
    }
}

fn parse_screen(s: &str) -> ScreenChoice {
    match s {
        "hdr" => ScreenChoice::Hdr,
        "sdr" => ScreenChoice::Sdr,
        "keep" => ScreenChoice::Keep,
        other => panic!("unknown --screen {other}"),
    }
}

fn parse_args() -> Args {
    let mut a = Args {
        kind: RunKind::Interactive,
        clip: PathBuf::new(),
        mode: DecodeMode::ZeroCopy,
        out: PathBuf::from("../../build/spike-results/video"),
        frames: 600,
        seconds: 15.0,
        screen: ScreenChoice::Hdr,
        screenshot: None,
        tone_map: false,
        animate_hook: false,
        label: String::new(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--verify" => {
                a.kind = RunKind::Verify;
                a.clip = PathBuf::from(it.next().expect("--verify needs a clip path"));
            }
            "--throughput" => {
                a.kind = RunKind::Throughput;
                a.clip = PathBuf::from(it.next().expect("--throughput needs a clip path"));
            }
            "--bench" => {
                a.kind = RunKind::Bench;
                a.clip = PathBuf::from(it.next().expect("--bench needs a clip path"));
            }
            "--mode" => a.mode = parse_mode(&it.next().expect("--mode needs value")),
            "--out" => a.out = PathBuf::from(it.next().expect("--out needs path")),
            "--frames" => a.frames = it.next().and_then(|v| v.parse().ok()).expect("--frames"),
            "--seconds" => a.seconds = it.next().and_then(|v| v.parse().ok()).expect("--seconds"),
            "--screen" => a.screen = parse_screen(&it.next().expect("--screen needs value")),
            "--screenshot" => {
                a.screenshot = Some(PathBuf::from(it.next().expect("--screenshot needs path")))
            }
            "--tone-map" => a.tone_map = true,
            "--animate-hook" => a.animate_hook = true,
            "--label" => a.label = it.next().expect("--label needs value"),
            other if !other.starts_with("--") && a.clip.as_os_str().is_empty() => {
                a.clip = PathBuf::from(other);
            }
            other => panic!("unknown argument {other}"),
        }
    }
    if a.clip.as_os_str().is_empty() {
        panic!("clip path is required");
    }
    if a.label.is_empty() {
        a.label = format!(
            "{}_{}",
            a.clip
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "clip".into()),
            a.mode.as_str()
        );
    }
    a
}

fn request_device(adapter: &wgpu::Adapter) -> (wgpu::Device, wgpu::Queue) {
    let limits = adapter.limits();
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("video-host"),
        required_features: VideoRenderer::wanted_features() & adapter.features(),
        required_limits: wgpu::Limits {
            max_texture_dimension_2d: limits.max_texture_dimension_2d,
            max_buffer_size: limits.max_buffer_size,
            ..wgpu::Limits::default()
        },
        ..Default::default()
    }))
    .expect("request_device")
}

/// Process memory: current and peak physical footprint, in MB.
fn footprint_mb() -> (f64, f64) {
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
        (
            info.ri_phys_footprint as f64 / 1_048_576.0,
            info.ri_lifetime_max_phys_footprint as f64 / 1_048_576.0,
        )
    }
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn linear_to_srgb_u8(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let y = if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (y * 255.0 + 0.5) as u8
}

fn write_sdr_png(path: &Path, w: u32, h: u32, pixels: &[[f32; 4]]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create_dir_all");
    }
    let mut rgb = Vec::with_capacity(pixels.len() * 3);
    for p in pixels {
        rgb.push(linear_to_srgb_u8(p[0]));
        rgb.push(linear_to_srgb_u8(p[1]));
        rgb.push(linear_to_srgb_u8(p[2]));
    }
    let file = std::fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(&rgb).expect("png data");
}

/// Canonical SMPTE HD 75% colour bars (top 7 bars inside central 75% width, x = 0.125..0.875).
/// FFmpeg's `smptehdbars` uses 75% video amplitude (191/255 in 8-bit full RGB).
const SMPTE_BARS: [(&str, [u8; 3]); 7] = [
    ("75% white", [191, 191, 191]),
    ("yellow", [191, 191, 0]),
    ("cyan", [0, 191, 191]),
    ("green", [0, 191, 0]),
    ("magenta", [191, 0, 191]),
    ("red", [191, 0, 0]),
    ("blue", [0, 0, 191]),
];

fn verify_smpte_bars(w: u32, h: u32, pixels: &[[f32; 4]]) -> (u8, f64) {
    // Top half (0..h/2) is smptehdbars; top 7 bars occupy y = 0..7/12 of that half.
    let sample_y = (h as f64 * 0.15) as usize;
    let mut max_err: u8 = 0;
    let mut sum_sq: f64 = 0.0;
    let mut count = 0usize;

    for (i, (name, expected)) in SMPTE_BARS.iter().enumerate() {
        let x_frac = 0.125 + (i as f64 + 0.5) * (0.75 / 7.0);
        let sample_x = (w as f64 * x_frac) as usize;
        // Average a 5x5 patch to avoid single-pixel chroma-subsampling edge effects.
        let mut acc = [0.0f64; 3];
        for dy in -2isize..=2 {
            for dx in -2isize..=2 {
                let px = (sample_x as isize + dx).clamp(0, w as isize - 1) as usize;
                let py = (sample_y as isize + dy).clamp(0, h as isize - 1) as usize;
                let p = pixels[py * w as usize + px];
                acc[0] += p[0] as f64;
                acc[1] += p[1] as f64;
                acc[2] += p[2] as f64;
            }
        }
        let got = [
            linear_to_srgb_u8((acc[0] / 25.0) as f32),
            linear_to_srgb_u8((acc[1] / 25.0) as f32),
            linear_to_srgb_u8((acc[2] / 25.0) as f32),
        ];
        let err = [
            got[0].abs_diff(expected[0]),
            got[1].abs_diff(expected[1]),
            got[2].abs_diff(expected[2]),
        ];
        let bar_max = err[0].max(err[1]).max(err[2]);
        max_err = max_err.max(bar_max);
        for c in 0..3 {
            let d = got[c] as f64 - expected[c] as f64;
            sum_sq += d * d;
            count += 1;
        }
        println!(
            "  bar {:<10} expected={:?} got={:?} diff={:?}",
            name, expected, got, err
        );
    }
    let rmse = (sum_sq / count as f64).sqrt();
    (max_err, rmse)
}

fn create_headless_gpu() -> (wgpu::Device, wgpu::Queue, String) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        ..Default::default()
    }))
    .expect("headless adapter");
    let name = adapter.get_info().name.clone();
    let (device, queue) = request_device(&adapter);
    (device, queue, name)
}

// ---- Headless verify ---------------------------------------------------------

fn run_verify(args: &Args) {
    let (device, queue, adapter_name) = create_headless_gpu();
    let renderer = VideoRenderer::new(&device, wgpu::TextureFormat::Rgba16Float);
    let mut importer = MetalZeroCopyImporter::new(&device).expect("MetalZeroCopyImporter");
    let mut uploader = CpuUploader::new();

    let t_open = Instant::now();
    let mut decoder = VideoDecoder::open(&args.clip, args.mode).expect("VideoDecoder::open");
    let info = decoder.info().clone();

    let mut fourcc_seen = String::from("n/a");
    let mut iosurface_all = true;
    let mut first_import_ms = f64::NAN;
    let mut frame_rendered = false;

    for idx in 0..31 {
        let Some(frame) = decoder.next_frame().expect("next_frame") else {
            break;
        };
        let color = decoder.frame_color_desc(&frame);

        let neutral_hook = ColorHookParams {
            tone_map_sdr: args.tone_map,
            ..Default::default()
        };
        let graded_hook = ColorHookParams {
            exposure_ev: 0.65,
            contrast: 1.15,
            saturation: 1.35,
            tone_map_sdr: args.tone_map,
        };

        let (pixels_opt, graded_opt, used_color) = if args.mode == DecodeMode::ZeroCopy
            && frame.is_videotoolbox()
        {
            let imp = importer
                .import_frame(&device, &frame, color)
                .expect("import_frame");
            if idx == 0 {
                first_import_ms = t_open.elapsed().as_secs_f64() * 1000.0;
                fourcc_seen = imp.pixel_format_fourcc.clone();
            }
            if !imp.iosurface_backed {
                iosurface_all = false;
            }
            if idx == 0 {
                let p0 = renderer
                    .render_offscreen_f32(
                        &device,
                        &queue,
                        1920,
                        1080,
                        &imp.tex_y,
                        imp.tex_u.as_ref(),
                        imp.tex_v.as_ref(),
                        &imp.color,
                        &neutral_hook,
                    )
                    .expect("render neutral");
                let p1 = renderer
                    .render_offscreen_f32(
                        &device,
                        &queue,
                        1920,
                        1080,
                        &imp.tex_y,
                        imp.tex_u.as_ref(),
                        imp.tex_v.as_ref(),
                        &imp.color,
                        &graded_hook,
                    )
                    .expect("render graded");
                (Some(p0), Some(p1), imp.color)
            } else {
                (None, None, imp.color)
            }
        } else {
            let (ty, tu, tv, c) = uploader
                .upload(&device, &queue, &frame, color)
                .expect("cpu upload");
            if idx == 0 {
                first_import_ms = t_open.elapsed().as_secs_f64() * 1000.0;
                fourcc_seen = format!("{:?}", frame.format());
                let p0 = renderer
                    .render_offscreen_f32(
                        &device,
                        &queue,
                        1920,
                        1080,
                        ty,
                        Some(tu),
                        tv,
                        &c,
                        &neutral_hook,
                    )
                    .expect("render neutral");
                let p1 = renderer
                    .render_offscreen_f32(
                        &device,
                        &queue,
                        1920,
                        1080,
                        ty,
                        Some(tu),
                        tv,
                        &c,
                        &graded_hook,
                    )
                    .expect("render graded");
                (Some(p0), Some(p1), c)
            } else {
                (None, None, c)
            }
        };

        if let (Some(p0), Some(p1)) = (pixels_opt, graded_opt) {
            frame_rendered = true;
            let neutral_path = args.out.join(format!("{}_neutral.png", args.label));
            let graded_path = args.out.join(format!("{}_hook.png", args.label));
            write_sdr_png(&neutral_path, 1920, 1080, &p0);
            write_sdr_png(&graded_path, 1920, 1080, &p1);
            println!(
                "=== VERIFY {} ({}) on {} ===",
                args.clip.file_name().unwrap().to_string_lossy(),
                args.mode.as_str(),
                adapter_name
            );
            println!(
                "stream: {} {}x{} @ {:.2} fps | color: {:?} {:?} {:?} {:?} | alignment={:?} layout={:?}",
                info.codec_name,
                info.width,
                info.height,
                info.fps,
                used_color.matrix,
                used_color.range,
                used_color.transfer,
                used_color.primaries,
                used_color.alignment,
                used_color.layout
            );
            let (max_err, rmse) = verify_smpte_bars(1920, 1080, &p0);
            println!(
                "SMPTE 75% bars: max_channel_err={} (8-bit LSB), rmse={:.2} | wrote {}",
                max_err,
                rmse,
                neutral_path.display()
            );
        }
    }

    let c = decoder.counters();
    let (mem_now, mem_peak) = footprint_mb();
    println!(
        "open->first_decode={:.2} ms | open->first_gpu_import={:.2} ms | pix_fmt={} | iosurface_all={} | hw_frames={} sw_frames={} hw_transfers={} cpu_uploads={} | bytes_read={:.2} MB ({} calls) | mem={:.0}/{:.0} MB",
        decoder.first_frame_ms().unwrap_or(f64::NAN),
        first_import_ms,
        fourcc_seen,
        iosurface_all && importer.iosurface_frames == importer.imported_frames && importer.imported_frames > 0,
        c.hw_frames,
        c.sw_frames,
        c.hw_transfers,
        uploader.uploaded_frames,
        c.bytes_read as f64 / 1_048_576.0,
        c.read_calls,
        mem_now,
        mem_peak
    );
    assert!(frame_rendered, "failed to render frame 0");
}

// ---- Headless unthrottled throughput -----------------------------------------

fn run_throughput(args: &Args) {
    let (device, queue, adapter_name) = create_headless_gpu();
    let renderer = VideoRenderer::new(&device, wgpu::TextureFormat::Rgba16Float);
    let mut importer = MetalZeroCopyImporter::new(&device).expect("MetalZeroCopyImporter");
    let mut uploader = CpuUploader::new();

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("throughput-target"),
        size: wgpu::Extent3d {
            width: 3840,
            height: 2160,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let t_open = Instant::now();
    let mut decoder = VideoDecoder::open(&args.clip, args.mode).expect("VideoDecoder::open");
    let mut first_gpu_ms = f64::NAN;
    let mut fourcc_seen = String::from("n/a");

    let mut decode_ms = Vec::with_capacity(args.frames);
    let mut import_ms = Vec::with_capacity(args.frames);
    let mut render_ms = Vec::with_capacity(args.frames);
    let mut mem_early_mb = f64::NAN;

    let hook = ColorHookParams {
        exposure_ev: 0.1,
        contrast: 1.05,
        saturation: 1.05,
        tone_map_sdr: args.tone_map,
    };

    let t_wall_start = Instant::now();
    let mut done = 0usize;
    while done < args.frames {
        let t0 = Instant::now();
        let frame = match decoder.next_frame().expect("next_frame") {
            Some(f) => f,
            None => {
                decoder.seek_start().expect("seek_start");
                match decoder.next_frame().expect("next_frame after seek") {
                    Some(f) => f,
                    None => break,
                }
            }
        };
        let t1 = Instant::now();
        let color = decoder.frame_color_desc(&frame);

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("throughput-enc"),
        });

        if args.mode == DecodeMode::ZeroCopy && frame.is_videotoolbox() {
            let imp = importer
                .import_frame(&device, &frame, color)
                .expect("import_frame");
            let t2 = Instant::now();
            if done == 0 {
                first_gpu_ms = t_open.elapsed().as_secs_f64() * 1000.0;
                fourcc_seen = imp.pixel_format_fourcc.clone();
            }
            renderer.render_planes(
                &device,
                &queue,
                &mut enc,
                &target_view,
                (3840, 2160),
                &imp.tex_y,
                imp.tex_u.as_ref(),
                imp.tex_v.as_ref(),
                &imp.color,
                &hook,
            );
            queue.submit(Some(enc.finish()));
            // Keep at most ~2 frames in flight so VideoToolbox's CVPixelBuffer pool never stalls.
            if done % 2 == 1 {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
            let t3 = Instant::now();
            decode_ms.push((t1 - t0).as_secs_f64() * 1000.0);
            import_ms.push((t2 - t1).as_secs_f64() * 1000.0);
            render_ms.push((t3 - t2).as_secs_f64() * 1000.0);
        } else {
            let (ty, tu, tv, c) = uploader
                .upload(&device, &queue, &frame, color)
                .expect("upload");
            let t2 = Instant::now();
            if done == 0 {
                first_gpu_ms = t_open.elapsed().as_secs_f64() * 1000.0;
                fourcc_seen = format!("{:?}", frame.format());
            }
            renderer.render_planes(
                &device,
                &queue,
                &mut enc,
                &target_view,
                (3840, 2160),
                ty,
                Some(tu),
                tv,
                &c,
                &hook,
            );
            queue.submit(Some(enc.finish()));
            if done % 2 == 1 {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
            let t3 = Instant::now();
            decode_ms.push((t1 - t0).as_secs_f64() * 1000.0);
            import_ms.push((t2 - t1).as_secs_f64() * 1000.0);
            render_ms.push((t3 - t2).as_secs_f64() * 1000.0);
        }

        done += 1;
        if done == 30 {
            mem_early_mb = footprint_mb().0;
        }
    }
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let wall_s = t_wall_start.elapsed().as_secs_f64();
    let fps = done as f64 / wall_s;
    let c = decoder.counters();
    let (mem_end, mem_peak) = footprint_mb();

    let dec50 = pct(&mut decode_ms, 0.50);
    let dec95 = pct(&mut decode_ms, 0.95);
    let imp50 = pct(&mut import_ms, 0.50);
    let imp95 = pct(&mut import_ms, 0.95);
    let ren50 = pct(&mut render_ms, 0.50);

    println!(
        "THROUGHPUT {:<32} mode={:<12} gpu={} | {} frames in {:.2}s = {:.1} fps | first_dec={:.1}ms first_gpu={:.1}ms | pix={} | dec p50/p95={:.2}/{:.2}ms | imp/up p50/p95={:.3}/{:.3}ms | ren p50={:.2}ms | hw={} sw={} xfer={} up={} iosurf={} | mem early/end/peak={:.0}/{:.0}/{:.0} MB",
        args.label,
        args.mode.as_str(),
        adapter_name,
        done,
        wall_s,
        fps,
        decoder.first_frame_ms().unwrap_or(f64::NAN),
        first_gpu_ms,
        fourcc_seen,
        dec50,
        dec95,
        imp50,
        imp95,
        ren50,
        c.hw_frames,
        c.sw_frames,
        c.hw_transfers,
        uploader.uploaded_frames,
        importer.iosurface_frames,
        mem_early_mb,
        mem_end,
        mem_peak
    );
}

// ---- Windowed real-time bench / interactive playback -------------------------

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

struct WindowApp {
    args: Args,
    window: Option<Window>,
    window_num: i64,
    metal: Option<MetalView>,
    gpu: Option<Gpu>,
    renderer: Option<VideoRenderer>,
    importer: Option<MetalZeroCopyImporter>,
    uploader: CpuUploader,
    decoder: Option<VideoDecoder>,
    screen_fps: i64,
    clip_fps: f64,
    hook: ColorHookParams,
    paused: bool,
    open_started: Option<Instant>,
    first_present_ms: Option<f64>,
    playback_start: Option<Instant>,
    frames_presented: u64,
    last_present: Option<Instant>,
    intervals_ms: Vec<f64>,
    decode_ms: Vec<f64>,
    import_ms: Vec<f64>,
    lateness_ms: Vec<f64>,
    dropped_frames: u64,
    over_budget_frames: u64,
    fourcc_seen: String,
    mem_at_2s_mb: f64,
    screenshot_taken: bool,
    reported: bool,
}

impl WindowApp {
    fn new(args: Args) -> Self {
        let tone_map = args.tone_map;
        Self {
            args,
            window: None,
            window_num: 0,
            metal: None,
            gpu: None,
            renderer: None,
            importer: None,
            uploader: CpuUploader::new(),
            decoder: None,
            screen_fps: 60,
            clip_fps: 60.0,
            hook: ColorHookParams {
                tone_map_sdr: tone_map,
                ..Default::default()
            },
            paused: false,
            open_started: None,
            first_present_ms: None,
            playback_start: None,
            frames_presented: 0,
            last_present: None,
            intervals_ms: Vec::new(),
            decode_ms: Vec::new(),
            import_ms: Vec::new(),
            lateness_ms: Vec::new(),
            dropped_frames: 0,
            over_budget_frames: 0,
            fourcc_seen: String::from("n/a"),
            mem_at_2s_mb: f64::NAN,
            screenshot_taken: false,
            reported: false,
        }
    }

    fn finish_bench(&mut self, event_loop: &ActiveEventLoop) {
        if self.reported {
            return;
        }
        self.reported = true;
        let elapsed = self
            .playback_start
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let c = self
            .decoder
            .as_ref()
            .map(|d| d.counters())
            .unwrap_or_default();
        let imp_frames = self.importer.as_ref().map(|i| i.imported_frames).unwrap_or(0);
        let iosurf_frames = self
            .importer
            .as_ref()
            .map(|i| i.iosurface_frames)
            .unwrap_or(0);
        let first_dec_ms = self
            .decoder
            .as_ref()
            .and_then(|d| d.first_frame_ms())
            .unwrap_or(f64::NAN);
        let (mem_end, mem_peak) = footprint_mb();

        let int50 = pct(&mut self.intervals_ms, 0.50);
        let int95 = pct(&mut self.intervals_ms, 0.95);
        let int99 = pct(&mut self.intervals_ms, 0.99);
        let intmax = self
            .intervals_ms
            .iter()
            .cloned()
            .fold(f64::NAN, f64::max);
        let dec50 = pct(&mut self.decode_ms, 0.50);
        let dec99 = pct(&mut self.decode_ms, 0.99);
        let imp50 = pct(&mut self.import_ms, 0.50);
        let imp99 = pct(&mut self.import_ms, 0.99);
        let late99 = pct(&mut self.lateness_ms, 0.99);
        let latemax = self.lateness_ms.iter().cloned().fold(f64::NAN, f64::max);

        let gpu_info = self
            .gpu
            .as_ref()
            .map(|g| format!("{:?}/{:?}", g.config.format, g.config.color_space))
            .unwrap_or_default();

        println!(
            "BENCH {} mode={} surface={} screen_hz={} clip_fps={:.2}",
            self.args.label,
            self.args.mode.as_str(),
            gpu_info,
            self.screen_fps,
            self.clip_fps
        );
        println!(
            "  frames={} elapsed={:.2}s avg_fps={:.2} | dropped(interval>1.5x)={} over_budget(work>16.67ms)={}",
            self.frames_presented,
            elapsed,
            self.frames_presented as f64 / elapsed.max(1e-6),
            self.dropped_frames,
            self.over_budget_frames
        );
        println!(
            "  first_frame: decode={:.2} ms, present={:.2} ms | pix_fmt={}",
            first_dec_ms,
            self.first_present_ms.unwrap_or(f64::NAN),
            self.fourcc_seen
        );
        println!(
            "  interval_ms: p50={:.2} p95={:.2} p99={:.2} max={:.2} | lateness_ms: p99={:.2} max={:.2}",
            int50, int95, int99, intmax, late99, latemax
        );
        println!(
            "  decode_ms: p50={:.2} p99={:.2} | import_or_upload_ms: p50={:.3} p99={:.3}",
            dec50, dec99, imp50, imp99
        );
        println!(
            "  counters: hw={} sw={} hw_transfers={} cpu_uploads={} zero_copy_imports={} iosurface_backed={} | read={:.1} MB ({} calls)",
            c.hw_frames,
            c.sw_frames,
            c.hw_transfers,
            self.uploader.uploaded_frames,
            imp_frames,
            iosurf_frames,
            c.bytes_read as f64 / 1_048_576.0,
            c.read_calls
        );
        println!(
            "  memory_mb: at_2s={:.0} end={:.0} peak={:.0} (delta={:+.0} MB)",
            self.mem_at_2s_mb,
            mem_end,
            mem_peak,
            mem_end - self.mem_at_2s_mb
        );

        event_loop.exit();
    }

    fn step_frame(&mut self, event_loop: &ActiveEventLoop) {
        if self.paused {
            return;
        }
        let period = Duration::from_secs_f64(1.0 / self.clip_fps.max(1.0));
        if let Some(start) = self.playback_start {
            let due = start + period.mul_f64(self.frames_presented as f64);
            let now = Instant::now();
            if now < due {
                let rem = due - now;
                if rem > Duration::from_millis(2) {
                    std::thread::sleep(rem - Duration::from_millis(1));
                }
                return;
            }
        }

        let (Some(gpu), Some(renderer), Some(importer), Some(decoder)) = (
            self.gpu.as_ref(),
            self.renderer.as_ref(),
            self.importer.as_mut(),
            self.decoder.as_mut(),
        ) else {
            return;
        };

        let t0 = Instant::now();
        let frame = match decoder.next_frame() {
            Ok(Some(f)) => f,
            Ok(None) => {
                decoder.seek_start().expect("seek_start");
                match decoder.next_frame().expect("next_frame after seek") {
                    Some(f) => f,
                    None => return,
                }
            }
            Err(e) => panic!("decode error: {e}"),
        };
        let t1 = Instant::now();
        let color: ColorDesc = decoder.frame_color_desc(&frame);

        if self.args.animate_hook {
            let phase = self.frames_presented as f32 * 0.05;
            self.hook.exposure_ev = 0.25 * phase.sin();
            self.hook.saturation = 1.0 + 0.2 * phase.cos();
        }

        let surface_tex = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                gpu.surface.configure(&gpu.device, &gpu.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => panic!("surface validation error"),
        };
        let target_view = surface_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("video-present-enc"),
            });

        let t_imp_start = Instant::now();
        if self.args.mode == DecodeMode::ZeroCopy && frame.is_videotoolbox() {
            let imp = importer
                .import_frame(&gpu.device, &frame, color)
                .expect("import_frame");
            if self.frames_presented == 0 {
                self.fourcc_seen = imp.pixel_format_fourcc.clone();
            }
            let t_imp_end = Instant::now();
            renderer.render_planes(
                &gpu.device,
                &gpu.queue,
                &mut enc,
                &target_view,
                (gpu.config.width, gpu.config.height),
                &imp.tex_y,
                imp.tex_u.as_ref(),
                imp.tex_v.as_ref(),
                &imp.color,
                &self.hook,
            );
            gpu.queue.submit(Some(enc.finish()));
            gpu.queue.present(surface_tex);
            self.import_ms
                .push((t_imp_end - t_imp_start).as_secs_f64() * 1000.0);
        } else {
            let (ty, tu, tv, c) = self
                .uploader
                .upload(&gpu.device, &gpu.queue, &frame, color)
                .expect("upload");
            if self.frames_presented == 0 {
                self.fourcc_seen = format!("{:?}", frame.format());
            }
            let t_imp_end = Instant::now();
            renderer.render_planes(
                &gpu.device,
                &gpu.queue,
                &mut enc,
                &target_view,
                (gpu.config.width, gpu.config.height),
                ty,
                Some(tu),
                tv,
                &c,
                &self.hook,
            );
            gpu.queue.submit(Some(enc.finish()));
            gpu.queue.present(surface_tex);
            self.import_ms
                .push((t_imp_end - t_imp_start).as_secs_f64() * 1000.0);
        }
        let t_done = Instant::now();

        let dec_ms = (t1 - t0).as_secs_f64() * 1000.0;
        let work_ms = (t_done - t0).as_secs_f64() * 1000.0;
        self.decode_ms.push(dec_ms);
        if work_ms > (1000.0 / self.clip_fps) {
            self.over_budget_frames += 1;
        }

        if self.first_present_ms.is_none() {
            self.first_present_ms = self
                .open_started
                .map(|s| s.elapsed().as_secs_f64() * 1000.0);
            self.playback_start = Some(t_done);
        } else {
            let start = self.playback_start.unwrap();
            let target = start + period.mul_f64(self.frames_presented as f64);
            let late_ms = if t_done > target {
                (t_done - target).as_secs_f64() * 1000.0
            } else {
                0.0
            };
            self.lateness_ms.push(late_ms);
            if let Some(prev) = self.last_present {
                let dt_ms = (t_done - prev).as_secs_f64() * 1000.0;
                self.intervals_ms.push(dt_ms);
                if dt_ms > (1000.0 / self.clip_fps) * 1.5 {
                    self.dropped_frames += 1;
                }
            }
        }
        self.last_present = Some(t_done);
        self.frames_presented += 1;

        // Capture ONLY our own window via `screencapture -x -o -l <window_number>` if requested.
        if !self.screenshot_taken
            && self.frames_presented == 45
            && let Some(path) = self.args.screenshot.clone()
        {
            self.screenshot_taken = true;
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let status = Command::new("screencapture")
                .args(["-x", "-o", "-l", &self.window_num.to_string()])
                .arg(&path)
                .status();
            eprintln!("screencapture window={} -> {} ({:?})", self.window_num, path.display(), status);
        }

        if self.mem_at_2s_mb.is_nan()
            && self
                .playback_start
                .is_some_and(|s| s.elapsed().as_secs_f64() >= 2.0)
        {
            self.mem_at_2s_mb = footprint_mb().0;
        }

        if self.args.kind == RunKind::Bench
            && self
                .playback_start
                .is_some_and(|s| s.elapsed().as_secs_f64() >= self.args.seconds)
        {
            self.finish_bench(event_loop);
        }
    }
}

impl ApplicationHandler for WindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mtm = MainThreadMarker::new().expect("main thread");
        let window = event_loop
            .create_window(Window::default_attributes().with_title("video-host"))
            .expect("window");
        let RawWindowHandle::AppKit(handle) = window.window_handle().unwrap().as_raw() else {
            panic!("not AppKit");
        };
        let content: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        let ns_window = content.window().expect("view has window");
        mac::place_window(mtm, &ns_window, self.args.screen, 1400.0, 900.0);
        let metal = mac::make_metal_view(mtm, content.bounds(), ns_window.backingScaleFactor());
        content.addSubview(&metal.view);
        metal.sync_scale();
        self.window_num = mac::window_number(&ns_window);
        eprintln!("window_number {}", self.window_num);
        if let Some(screen) = mac::screen_of(&ns_window) {
            self.screen_fps = screen.max_fps;
        }

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(
                metal.layer_ptr(),
            ))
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
        let float_hdr = caps.format_capabilities.iter().any(|c| {
            c.format == wgpu::TextureFormat::Rgba16Float
                && c.color_spaces
                    .contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
        });
        let (w, h) = metal.pixel_size();
        let mut config = surface
            .get_default_config(&adapter, w.max(1), h.max(1))
            .expect("config");
        if float_hdr {
            config.format = wgpu::TextureFormat::Rgba16Float;
            config.color_space = wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&device, &config);

        let renderer = VideoRenderer::new(&device, config.format);
        let importer = MetalZeroCopyImporter::new(&device).expect("MetalZeroCopyImporter");

        self.open_started = Some(Instant::now());
        let decoder = VideoDecoder::open(&self.args.clip, self.args.mode).expect("open clip");
        self.clip_fps = decoder.info().fps;

        self.window = Some(window);
        self.metal = Some(metal);
        self.gpu = Some(Gpu {
            device,
            queue,
            surface,
            config,
        });
        self.renderer = Some(renderer);
        self.importer = Some(importer);
        self.decoder = Some(decoder);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                let (Some(metal), Some(gpu)) = (&self.metal, &mut self.gpu) else {
                    return;
                };
                metal.sync_scale();
                let (w, h) = metal.pixel_size();
                gpu.config.width = w.max(1);
                gpu.config.height = h.max(1);
                gpu.surface.configure(&gpu.device, &gpu.config);
            }
            WindowEvent::KeyboardInput { event, .. }
                if self.args.kind == RunKind::Interactive
                    && event.state == ElementState::Pressed =>
            {
                match event.logical_key.as_ref() {
                    Key::Named(NamedKey::Space) => self.paused = !self.paused,
                    Key::Character("e") => self.hook.exposure_ev -= 0.25,
                    Key::Character("E") => self.hook.exposure_ev += 0.25,
                    Key::Character("s") => self.hook.saturation = (self.hook.saturation - 0.1).max(0.0),
                    Key::Character("S") => self.hook.saturation += 0.1,
                    Key::Character("r") => self.hook = ColorHookParams::default(),
                    Key::Named(NamedKey::Escape) => event_loop.exit(),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.step_frame(event_loop);
    }
}

fn main() {
    let args = parse_args();
    match args.kind {
        RunKind::Verify => run_verify(&args),
        RunKind::Throughput => run_throughput(&args),
        RunKind::Bench | RunKind::Interactive => {
            let event_loop = EventLoop::new().expect("event_loop");
            event_loop.set_control_flow(ControlFlow::Poll);
            let mut app = WindowApp::new(args);
            event_loop.run_app(&mut app).expect("run_app");
        }
    }
}
