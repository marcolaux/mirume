//! Spike: the engine's own Metal surface beneath egui chrome (eframe 0.38).
//!
//! eframe draws its whole UI with wgpu 30 into one `CAMetalLayer` that wgpu
//! adds as a sublayer of winit's content view, exactly as Slint's Skia
//! renderer does. With a transparent viewport that layer is non-opaque, so the
//! same trick as in `host-slint` works: our layer-hosting `NSView` is a subview
//! of the content view with its layer pushed underneath by `zPosition = -1`,
//! and egui leaves the centre area unpainted.
//!
//! The engine presents from its own thread with its own wgpu 31 device. egui
//! draws on the main thread only when it has to: it is reactive, so a still
//! window costs nothing until input or `request_repaint`.
//!
//! The bench timer runs on a helper thread, not through egui, so a still
//! window really is idle. Shared flags: `--seconds`, `--warmup`, `--screen`,
//! `--still-chrome`, `--no-surface`, `--sdr-surface`, `--heavy-chrome`.
#![allow(unused_unsafe)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};
use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSColor, NSView, NSWindow};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CAMetalLayer;
use probe_engine::bench::{BenchArgs, BenchRun, report};
use probe_engine::mac::{self, MetalView, ScreenChoice};
use probe_engine::{Probe, ProbeOptions};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const TOOLBAR_HEIGHT: f32 = 44.0;
const SIDEBAR_WIDTH: f32 = 220.0;
const INSPECTOR_WIDTH: f32 = 300.0;
const STATUS_HEIGHT: f32 = 26.0;
const PANEL_WIDTH: f32 = 340.0;
const PANEL_HEIGHT: f32 = 76.0;

define_class!(
    // Hosts the engine's layer. It never claims a mouse event, so egui
    // (winit's view) gets every click and scroll over the surface.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "HostEguiSurfaceView"]
    struct SurfaceView;

    impl SurfaceView {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

fn make_passthrough_metal_view(mtm: MainThreadMarker, frame: NSRect, scale: f64) -> MetalView {
    let layer = unsafe { CAMetalLayer::new() };
    unsafe {
        layer.setContentsScale(scale);
        layer.setOpaque(true);
    }
    let view: Retained<SurfaceView> = unsafe { msg_send![SurfaceView::alloc(mtm), initWithFrame: frame] };
    let view: Retained<NSView> = view.into_super();
    unsafe {
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        view.setAutoresizingMask(NSAutoresizingMaskOptions::empty());
    }
    MetalView { view, layer }
}

fn choice(args: &BenchArgs) -> ScreenChoice {
    match args.screen.as_str() {
        "sdr" => ScreenChoice::Sdr,
        "keep" => ScreenChoice::Keep,
        _ => ScreenChoice::Hdr,
    }
}

fn percentile(sorted: &[f32], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize] as f64
}

/// Shared between the egui thread and the bench thread.
struct BenchShared {
    recording: AtomicBool,
    finished: AtomicBool,
    probe: Mutex<Option<Arc<Probe>>>,
    run: Mutex<BenchRun>,
}

struct Native {
    // Field order: the probe must drop before the layer it draws into.
    probe: Option<Arc<Probe>>,
    metal: Option<MetalView>,
    content: Retained<NSView>,
    ns_window: Retained<NSWindow>,
    last_px: (u32, u32),
    last_rect: Option<Rect>,
}

impl Native {
    /// Moves our view under egui's centre area. `rect` is in egui points from
    /// the window's top left, which are AppKit points in the content view.
    fn place_surface(&mut self, rect: Rect) {
        if self.last_rect == Some(rect) {
            return;
        }
        self.last_rect = Some(rect);
        let Some(metal) = &self.metal else { return };
        let (x, y, w, h) = (rect.min.x as f64, rect.min.y as f64, rect.width() as f64, rect.height() as f64);
        if w < 1.0 || h < 1.0 {
            return;
        }
        let bounds = unsafe { self.content.bounds() };
        let y = if unsafe { self.content.isFlipped() } { y } else { bounds.size.height - y - h };
        unsafe { metal.view.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))) };
        self.sync_engine_size();
    }

    fn sync_engine_size(&mut self) {
        let (Some(metal), Some(probe)) = (&self.metal, &self.probe) else { return };
        metal.sync_scale();
        let px = metal.pixel_size();
        if px != self.last_px {
            self.last_px = px;
            probe.resize(px.0, px.1);
        }
    }

    /// egui's scene layer: (class, opaque), if it is a Metal sublayer of the content view.
    fn egui_layer(&self) -> Option<(String, bool)> {
        unsafe {
            let ours = self.metal.as_ref().map(|m| m.layer_ptr());
            let sublayers = self.content.layer()?.sublayers()?;
            sublayers
                .iter()
                .find(|sub| {
                    let ptr = Retained::as_ptr(sub) as *mut core::ffi::c_void;
                    Some(ptr) != ours && sub.isKindOfClass(CAMetalLayer::class())
                })
                .map(|sub| (sub.class().name().to_string_lossy().into_owned(), sub.isOpaque()))
        }
    }
}

struct HostApp {
    args: BenchArgs,
    epoch: Instant,
    bench: Arc<BenchShared>,
    native: Option<Native>,
    status: String,
    clicks: u32,
    chrome_frames: u64,
    frames_total: u64,
    recording_since: Option<Instant>,
    /// eframe's own figure: CPU of the previous frame, `ui` plus rendering.
    frame_cpu_ms: Vec<f32>,
    /// Our `ui` code alone: building the widgets and shapes.
    ui_ms: Vec<f32>,
    reported: bool,
    /// `--chrome-fps N`: animate the chrome at N fps instead of every display frame.
    chrome_fps_cap: Option<f64>,
}

impl HostApp {
    fn attach(&mut self, frame: &eframe::Frame) {
        let mtm = MainThreadMarker::new().expect("main thread");
        let handle = HasWindowHandle::window_handle(frame).expect("window handle");
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else { panic!("not AppKit") };
        // SAFETY: winit's live content view, on the main thread.
        let content: Retained<NSView> =
            unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }.expect("content view");
        let ns_window = unsafe { content.window() }.expect("view has a window");
        mac::place_window(mtm, &ns_window, choice(&self.args), 1400.0, 900.0);
        eprintln!("window_number {}", mac::window_number(&ns_window));

        let mut native = Native { probe: None, metal: None, content, ns_window, last_px: (0, 0), last_rect: None };
        if !self.args.no_surface {
            let scale = unsafe { native.ns_window.backingScaleFactor() };
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1100.0, 800.0));
            let metal = make_passthrough_metal_view(mtm, frame, scale);
            unsafe {
                native.content.addSubview(&metal.view);
                metal.layer.setZPosition(-1.0);
                // The transparent viewport left the window clear; our layer sits
                // above the window background, so put AppKit's defaults back.
                native.ns_window.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
                native.ns_window.setOpaque(true);
            }
            metal.sync_scale();
            let (w, h) = metal.pixel_size();
            // SAFETY: the layer lives in `native.metal`, which outlives the probe.
            let probe = unsafe { Probe::new_on_metal_layer(metal.layer_ptr(), w, h, ProbeOptions { hdr: self.args.hdr }) }
                .expect("probe");
            probe.start();
            let info = probe.info();
            self.status = format!(
                "{} · {:?} · {:?}{}",
                info.adapter,
                info.format,
                info.color_space,
                if info.extended_range { " · extended range" } else { "" }
            );
            let probe = Arc::new(probe);
            *self.bench.probe.lock().unwrap() = Some(probe.clone());
            native.last_px = (w, h);
            native.metal = Some(metal);
            native.probe = Some(probe);
        } else {
            self.status = "no surface: egui alone".into();
        }
        self.native = Some(native);
    }

    fn finish(&mut self, ctx: &egui::Context) {
        if self.reported {
            return;
        }
        self.reported = true;
        let Some(native) = &self.native else { return };
        let seconds = self.recording_since.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
        let chrome_fps = if seconds > 0.0 { self.chrome_frames as f64 / seconds } else { 0.0 };
        let mut cpu = std::mem::take(&mut self.frame_cpu_ms);
        let mut ui_ms = std::mem::take(&mut self.ui_ms);
        cpu.sort_by(|a, b| a.total_cmp(b));
        ui_ms.sort_by(|a, b| a.total_cmp(b));
        let screen = mac::screen_of(&native.ns_window).expect("window is on a screen");
        let mut run = self.bench.run.lock().unwrap();
        run.headroom.current.push(screen.edr_current);
        run.headroom.potential = screen.edr_potential;
        let stats = native.probe.as_ref().map(|p| p.stats());
        let layer = native.egui_layer();
        println!(
            "{}",
            report(
                "egui",
                &run.args,
                &screen.name,
                screen.max_fps,
                screen.scale,
                native.metal.as_ref().map(|m| m.pixel_size()).unwrap_or((0, 0)),
                native.probe.as_ref().map(|p| p.info()),
                stats.as_ref(),
                &run.headroom,
                &[
                    ("window_number", mac::window_number(&native.ns_window).to_string()),
                    ("chrome_fps", format!("{chrome_fps:.3}")),
                    ("chrome_frames", self.chrome_frames.to_string()),
                    (
                        "chrome_cpu_ms",
                        format!(
                            "{{\"p50\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
                            percentile(&cpu, 0.5),
                            percentile(&cpu, 0.99),
                            cpu.last().copied().unwrap_or(0.0)
                        ),
                    ),
                    (
                        "ui_build_ms",
                        format!(
                            "{{\"p50\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
                            percentile(&ui_ms, 0.5),
                            percentile(&ui_ms, 0.99),
                            ui_ms.last().copied().unwrap_or(0.0)
                        ),
                    ),
                    ("egui_layer", format!("\"{}\"", layer.as_ref().map(|l| l.0.as_str()).unwrap_or("none"))),
                    ("egui_layer_opaque", layer.as_ref().map(|l| l.1.to_string()).unwrap_or("null".into())),
                    ("egui_version", "\"0.38.0\"".into()),
                    ("chrome_fps_cap", self.chrome_fps_cap.map(|f| f.to_string()).unwrap_or("null".into())),
                    ("transparent_window", (!self.args.no_surface).to_string()),
                ],
            )
        );
        if let Some(probe) = &native.probe {
            probe.stop();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn chrome(&mut self, ui: &mut egui::Ui) {
        let animate = self.args.animate_chrome;
        if animate {
            match self.chrome_fps_cap {
                // Ask for the next frame one period after this one started.
                Some(fps) => ui.ctx().request_repaint_after(Duration::from_secs_f64(1.0 / fps)),
                None => ui.ctx().request_repaint(),
            }
        }
        let t = if animate { self.epoch.elapsed().as_secs_f32() } else { 0.6 };

        let bg = Color32::from_rgb(0x23, 0x24, 0x28);
        let text = Color32::from_rgb(0xe6, 0xe7, 0xea);
        let dim = Color32::from_rgb(0x8b, 0x8d, 0x94);

        egui::Panel::top("toolbar")
            .exact_size(TOOLBAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(Color32::from_rgb(0x2b, 0x2d, 0x31)).inner_margin(egui::Margin::symmetric(16, 0)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(egui::RichText::new("host-egui — engine surface under egui chrome").color(text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        for label in ["HDR", "1:1", "Fit"] {
                            let _ = ui.button(label);
                        }
                    });
                });
            });

        egui::Panel::left("sidebar")
            .exact_size(SIDEBAR_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(bg).inner_margin(12))
            .show(ui, |ui| {
                ui.label(egui::RichText::new("LIBRARY").small().color(dim));
                for (i, label) in
                    ["All photographs", "2026-12 Winter light", "2026-11 Harbour", "Rated ★★★★ and up", "Bin"]
                        .iter()
                        .enumerate()
                {
                    let _ = ui.selectable_label(i == 0, egui::RichText::new(*label).color(text));
                }
            });

        if self.args.heavy_chrome {
            egui::Panel::right("inspector")
                .exact_size(INSPECTOR_WIDTH)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(bg).inner_margin(12))
                .show(ui, |ui| inspector(ui, t, text, dim));
        }

        let response = egui::CentralPanel::no_frame().show(ui, |ui| {
            let centre = ui.max_rect();
            if self.args.no_surface {
                ui.painter().rect_filled(centre, 0.0, Color32::from_rgb(0x10, 0x11, 0x14));
            }
            // Stand-in for a popover: rounded, partly transparent.
            let travel = (centre.width() - PANEL_WIDTH - 48.0).max(0.0);
            let panel_x = centre.min.x + 24.0 + travel * (0.5 + 0.5 * (t * 1.1).sin());
            let panel_y = centre.min.y + 40.0 + 30.0 * (0.5 + 0.5 * (t * 1.7).cos());
            let panel_rect = Rect::from_min_size(Pos2::new(panel_x, panel_y), Vec2::new(PANEL_WIDTH, PANEL_HEIGHT));
            let panel_resp = ui.interact(panel_rect, ui.scope_id().with("panel"), egui::Sense::click());
            if panel_resp.clicked() {
                self.clicks += 1;
            }
            let painter = ui.painter();
            painter.rect(
                panel_rect,
                CornerRadius::same(12),
                Color32::from_rgba_unmultiplied(0x1f, 0x29, 0x33, 0xb0),
                Stroke::new(1.0, Color32::from_white_alpha(0x40)),
                egui::StrokeKind::Inside,
            );
            painter.text(
                panel_rect.min + Vec2::new(16.0, 22.0),
                egui::Align2::LEFT_CENTER,
                "egui panel over the engine surface",
                egui::FontId::proportional(14.0),
                text,
            );
            painter.text(
                panel_rect.min + Vec2::new(16.0, 48.0),
                egui::Align2::LEFT_CENTER,
                format!("partly transparent · egui frame {} · clicked {}", self.frames_total, self.clicks),
                egui::FontId::proportional(11.0),
                Color32::from_white_alpha(0xb0),
            );
            // Status strip along the bottom edge of the surface.
            let strip = Rect::from_min_max(Pos2::new(centre.min.x, centre.max.y - STATUS_HEIGHT), centre.max);
            painter.rect_filled(strip, 0.0, Color32::from_black_alpha(0xa0));
            painter.text(
                strip.left_center() + Vec2::new(12.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &self.status,
                egui::FontId::proportional(11.0),
                text,
            );
            painter.text(
                strip.right_center() - Vec2::new(12.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                format!("t = {t:6.2} s"),
                egui::FontId::proportional(11.0),
                text,
            );
            centre
        });
        if let Some(native) = self.native.as_mut() {
            native.place_surface(response.inner);
        }
    }
}

/// The inspector stand-in: a 256-bar histogram, 16 sliders and 20 metadata
/// rows. Every bar and slider value and four of the rows change every frame.
fn inspector(ui: &mut egui::Ui, t: f32, text: Color32, dim: Color32) {
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.label(egui::RichText::new("HISTOGRAM").small().color(dim));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 90.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, Color32::from_rgb(0x18, 0x19, 0x1c));
    let bar_w = rect.width() / 256.0;
    for i in 0..256 {
        let v = 0.5 + 0.35 * (t * 2.0 + i as f32 * 0.07).sin() + 0.15 * (t * 3.3 + i as f32 * 0.21).cos();
        let h = v.clamp(0.02, 1.0) * rect.height();
        let x = rect.min.x + i as f32 * bar_w;
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(x, rect.max.y - h), Pos2::new(x + bar_w.max(1.0), rect.max.y)),
            0.0,
            Color32::from_rgb(0x9a, 0xa4, 0xb5),
        );
    }
    ui.add_space(8.0);
    ui.label(egui::RichText::new("ADJUSTMENTS").small().color(dim));
    for i in 0..16 {
        let v = (t * 0.7 + i as f32 * 0.4).sin();
        ui.horizontal(|ui| {
            ui.add_sized([86.0, 16.0], egui::Label::new(egui::RichText::new(format!("Slider {i:02}")).color(text)));
            let (track, _) = ui.allocate_exact_size(Vec2::new(140.0, 6.0), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(track, 3.0, Color32::from_rgb(0x3a, 0x3d, 0x43));
            let fill = Rect::from_min_size(track.min, Vec2::new(track.width() * (0.5 + 0.5 * v), track.height()));
            p.rect_filled(fill, 3.0, Color32::from_rgb(0x3b, 0x5b, 0xdb));
            ui.label(egui::RichText::new(format!("{v:+.2}")).color(text));
        });
    }
    ui.add_space(8.0);
    ui.label(egui::RichText::new("METADATA").small().color(dim));
    for i in 0..20 {
        ui.horizontal(|ui| {
            ui.add_sized([110.0, 14.0], egui::Label::new(egui::RichText::new(format!("Field {i:02}")).small().color(dim)));
            let value = if i < 4 { format!("{:.3}", t * (i + 1) as f32) } else { format!("Value {i:02}") };
            ui.label(egui::RichText::new(value).small().color(text));
        });
    }
}

impl eframe::App for HostApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.native.is_none() {
            self.attach(frame);
        }
        self.frames_total += 1;
        if let Some(cpu) = frame.info().cpu_usage
            && self.recording_since.is_some()
        {
            self.frame_cpu_ms.push(cpu * 1000.0);
        }
        if self.bench.recording.load(Ordering::Relaxed) {
            if self.recording_since.is_none() {
                self.recording_since = Some(Instant::now());
            } else {
                self.chrome_frames += 1;
            }
        }
        let started = Instant::now();
        self.chrome(ui);
        if self.recording_since.is_some() {
            self.ui_ms.push(started.elapsed().as_secs_f32() * 1000.0);
        }
        if self.bench.finished.load(Ordering::Relaxed) {
            self.finish(ui.ctx());
        }
    }
}

fn main() -> eframe::Result {
    let args = BenchArgs::parse();
    let chrome_fps_cap: Option<f64> = {
        let all: Vec<String> = std::env::args().collect();
        all.iter().position(|a| a == "--chrome-fps").and_then(|i| all.get(i + 1)).and_then(|v| v.parse().ok())
    };
    let bench = Arc::new(BenchShared {
        recording: AtomicBool::new(false),
        finished: AtomicBool::new(false),
        probe: Mutex::new(None),
        run: Mutex::new(BenchRun::new(args.clone())),
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("host-egui")
            .with_inner_size([1400.0, 900.0])
            // Only see-through when our surface has to show beneath the chrome.
            .with_transparent(!args.no_surface),
        ..Default::default()
    };

    eframe::run_native(
        "host-egui",
        options,
        Box::new(move |cc| {
            // The bench clock lives on its own thread so that a still window
            // gets no repaints from it; it only wakes egui to start and finish.
            let ctx = cc.egui_ctx.clone();
            let shared = bench.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(250));
                    let probe = shared.probe.lock().unwrap().clone();
                    let mut run = shared.run.lock().unwrap();
                    let was = run.is_recording();
                    let done = run.tick(probe.as_deref(), f64::NAN, f64::NAN);
                    if run.is_recording() && !was {
                        shared.recording.store(true, Ordering::Relaxed);
                        ctx.request_repaint();
                    }
                    if done {
                        shared.finished.store(true, Ordering::Relaxed);
                        ctx.request_repaint();
                        break;
                    }
                }
            });
            Ok(Box::new(HostApp {
                args: args.clone(),
                epoch: Instant::now(),
                bench: bench.clone(),
                native: None,
                status: "starting…".into(),
                clicks: 0,
                chrome_frames: 0,
                frames_total: 0,
                recording_since: None,
                frame_cpu_ms: Vec::new(),
                ui_ms: Vec::new(),
                reported: false,
                chrome_fps_cap,
            }))
        }),
    )
}
