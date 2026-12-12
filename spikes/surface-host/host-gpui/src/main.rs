//! Spike: the engine's own GPU surface beneath GPUI chrome.
//!
//! GPUI 0.3.0 has `NativeView`, which takes an app-owned `NSView`, puts it in
//! the window *below* GPUI's own Metal view, and cuts a hole in GPUI's layer
//! wherever the handle is used as an element. Elements painted after it draw
//! over it like over any other element.
//!
//! The engine presents from its own thread; GPUI draws its chrome on the main
//! thread from its display link. The two never share a device or a frame.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, NativeView, Pixels, Window, WindowBounds, WindowOptions, canvas, div,
    point, prelude::*, px, rgb, rgba, size,
};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::{NSView, NSWindow};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use probe_engine::bench::{BenchArgs, BenchRun, report};
use probe_engine::mac::{self, MetalView, ScreenChoice};
use probe_engine::{Probe, ProbeOptions};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const TOOLBAR_HEIGHT: f32 = 44.0;
const SIDEBAR_WIDTH: f32 = 220.0;
const STATUS_HEIGHT: f32 = 26.0;
const PANEL_WIDTH: f32 = 340.0;
const PANEL_HEIGHT: f32 = 76.0;

/// The engine's surface and the view it draws into.
struct Surface {
    metal: MetalView,
    probe: Probe,
    /// The size the engine was last told, in physical pixels.
    applied_px: Cell<(u32, u32)>,
    resizes: Cell<u32>,
}

/// GPUI frames, timed on the main thread.
#[derive(Default)]
struct FrameLog {
    /// Every frame drawn since launch.
    total: u64,
    /// Set by `render`, taken once that frame has been handed to Metal.
    render_started: Option<Instant>,
    /// Set when the frame hook is painted, about half way through paint.
    hook_painted: Option<Instant>,
    last_frame: Option<Instant>,
    recording_since: Option<Instant>,
    /// Time between one frame's end and the next, while recording.
    intervals_ms: Vec<f32>,
    /// `render` to the return of GPUI's present call: layout, paint, Metal
    /// encoding and commit, all on the main thread.
    cpu_ms: Vec<f32>,
    /// The part of `cpu_ms` after the frame hook was painted: the rest of
    /// paint, then GPUI's Metal work, including any wait for a drawable.
    tail_ms: Vec<f32>,
    /// With `PROBE_DEBUG`: every frame since launch, as (seconds since launch,
    /// tail in ms), printed at the end to show when GPUI starts to block.
    trace: Vec<(f32, f32)>,
}

/// State shared by the view, its per-frame hook and the bench loop. All of it
/// lives on the main thread.
struct Shared {
    args: BenchArgs,
    /// `PROBE_DEBUG` is set: print extra detail to stderr.
    debug: bool,
    epoch: Instant,
    surface: RefCell<Option<Surface>>,
    frames: RefCell<FrameLog>,
    /// Where the centre area and the floating panel were in the last frame, in
    /// GPUI window coordinates (points, origin top left).
    centre: Cell<Option<Bounds<Pixels>>>,
    panel: Cell<Option<Bounds<Pixels>>>,
}

impl Shared {
    /// Tells the engine the surface's size if it changed.
    ///
    /// GPUI sets the `NSView`'s frame itself when it presents a scene, so the
    /// view is the one place that knows the true size; nothing here predicts it
    /// from element bounds.
    fn sync_surface_size(&self) {
        let surface = self.surface.borrow();
        let Some(surface) = surface.as_ref() else {
            return;
        };
        // Follows the window to a display with another scale factor.
        surface.metal.sync_scale();
        let px = surface.metal.pixel_size();
        if px != surface.applied_px.get() {
            surface.applied_px.set(px);
            surface.resizes.set(surface.resizes.get() + 1);
            surface.probe.resize(px.0, px.1);
        }
    }

    /// Runs once per GPUI frame, after the scene has been presented.
    fn frame_presented(&self) {
        let now = Instant::now();
        {
            let mut frames = self.frames.borrow_mut();
            frames.total += 1;
            let started = frames.render_started.take();
            let painted = frames.hook_painted.take();
            if let (true, Some(painted)) = (self.debug, painted) {
                let at = (now - self.epoch).as_secs_f32();
                frames.trace.push((at, (now - painted).as_secs_f32() * 1000.0));
            }
            if frames.recording_since.is_some() {
                if let Some(last) = frames.last_frame {
                    frames.intervals_ms.push((now - last).as_secs_f32() * 1000.0);
                }
                if let Some(started) = started {
                    frames.cpu_ms.push((now - started).as_secs_f32() * 1000.0);
                }
                if let Some(painted) = painted {
                    frames.tail_ms.push((now - painted).as_secs_f32() * 1000.0);
                }
            }
            frames.last_frame = Some(now);
        }
        self.sync_surface_size();
    }
}

struct Host {
    shared: Rc<Shared>,
    /// GPUI's handle to the attached `NSView`; `None` with `--no-surface`, and
    /// for the first moments before the surface exists.
    native: Option<NativeView>,
    status: String,
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.clone();
        shared.frames.borrow_mut().render_started = Some(Instant::now());

        // The panel travels across the centre area. With `animate_chrome` the
        // view asks for a new frame every frame, so GPUI redraws at the
        // display's rate while the engine presents underneath.
        let animate = shared.args.animate_chrome;
        if animate {
            window.request_animation_frame();
        }
        let t = if animate { shared.epoch.elapsed().as_secs_f32() } else { 0.6 };
        let centre_width = f32::from(window.viewport_size().width)
            - SIDEBAR_WIDTH
            - if shared.args.heavy_chrome { 300.0 } else { 0.0 };
        let travel = (centre_width - PANEL_WIDTH - 48.0).max(0.0);
        let panel_x = 24.0 + travel * (0.5 + 0.5 * (t * 1.1).sin());
        let panel_y = 40.0 + 30.0 * (0.5 + 0.5 * (t * 1.7).cos());
        let frame_number = shared.frames.borrow().total;

        let toolbar = div()
            .flex_none()
            .h(px(TOOLBAR_HEIGHT))
            .px_4()
            .flex()
            .items_center()
            .justify_between()
            .bg(rgb(0x2b2d31))
            .border_b_1()
            .border_color(rgb(0x1b1c1f))
            .child("host-gpui — engine surface under GPUI chrome")
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(toolbar_button("Fit"))
                    .child(toolbar_button("1:1"))
                    .child(toolbar_button("HDR")),
            );

        let sidebar = div()
            .flex_none()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_1()
            .bg(rgb(0x232428))
            .border_r_1()
            .border_color(rgb(0x1b1c1f))
            .child(div().text_xs().text_color(rgb(0x8b8d94)).child("LIBRARY"))
            .child(sidebar_row("All photographs", true))
            .child(sidebar_row("2026-12 Winter light", false))
            .child(sidebar_row("2026-11 Harbour", false))
            .child(sidebar_row("Rated ★★★★ and up", false))
            .child(sidebar_row("Bin", false));

        // The per-frame hook. A canvas paints nothing by itself; its paint
        // callback runs once for every frame GPUI actually builds. `defer`
        // runs at the end of the update that draws *and* presents the frame,
        // which is after GPUI has moved the `NSView` to its new frame.
        let hook = canvas(|_, _, _| {}, {
            let shared = shared.clone();
            move |bounds, _, _window, cx| {
                shared.centre.set(Some(bounds));
                shared.frames.borrow_mut().hook_painted = Some(Instant::now());
                cx.defer(move |_| shared.frame_presented());
            }
        })
        .absolute()
        .inset_0();

        // A stand-in for a popover: rounded, partly transparent, and it keeps
        // the mouse (`occlude`), as a real popover would.
        let panel = div()
            .absolute()
            .left(px(panel_x))
            .top(px(panel_y))
            .w(px(PANEL_WIDTH))
            .h(px(PANEL_HEIGHT))
            .occlude()
            .px_4()
            .flex()
            .flex_col()
            .justify_center()
            .gap_1()
            .rounded_xl()
            .border_1()
            .border_color(rgba(0xffffff40))
            .bg(rgba(0x1f2933b0))
            .shadow_lg()
            .child("GPUI panel over the engine surface")
            .child(
                div()
                    .text_xs()
                    .text_color(rgba(0xffffffb0))
                    .child(format!("partly transparent · GPUI frame {frame_number}")),
            );

        // Drawn over the surface but lets the mouse through to what is below.
        let status = div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(STATUS_HEIGHT))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .bg(rgba(0x000000a0))
            .text_xs()
            .child(self.status.clone())
            .child(format!("t = {t:6.2} s"));

        // Recorded for the mouse-routing check, in window coordinates.
        if let Some(centre) = shared.centre.get() {
            shared.panel.set(Some(Bounds::new(
                point(centre.origin.x + px(panel_x), centre.origin.y + px(panel_y)),
                size(px(PANEL_WIDTH), px(PANEL_HEIGHT)),
            )));
        }

        let centre = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            // Children paint in order: the surface first, chrome after it.
            .map(|this| match &self.native {
                Some(native) => this.child(native.clone()),
                None => this.child(div().size_full().bg(rgb(0x101114))),
            })
            .child(hook)
            .child(panel)
            .child(status);

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x232428))
            .text_color(rgb(0xe6e7ea))
            .text_sm()
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(sidebar)
                    .child(centre)
                    .when(shared.args.heavy_chrome, |this| this.child(inspector(t))),
            )
    }
}

/// The inspector stand-in: a 256-bar histogram, 16 sliders and 20 metadata
/// rows. Every bar and slider value and four of the rows change every frame.
fn inspector(t: f32) -> impl IntoElement {
    let dim = rgb(0x8b8d94);
    let histogram = div()
        .flex_none()
        .h(px(90.0))
        .w_full()
        .rounded_md()
        .bg(rgb(0x18191c))
        .flex()
        .flex_row()
        .items_end()
        .children((0..256).map(|i| {
            let v = 0.5 + 0.35 * (t * 2.0 + i as f32 * 0.07).sin() + 0.15 * (t * 3.3 + i as f32 * 0.21).cos();
            div().flex_1().h(px(v.clamp(0.02, 1.0) * 90.0)).bg(rgb(0x9aa4b5))
        }));
    let sliders = (0..16).map(|i| {
        let v = (t * 0.7 + i as f32 * 0.4).sin();
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(16.0))
            .child(div().w(px(86.0)).child(format!("Slider {i:02}")))
            .child(
                div()
                    .w(px(140.0))
                    .h(px(6.0))
                    .rounded_sm()
                    .bg(rgb(0x3a3d43))
                    .child(div().h_full().w(px(140.0 * (0.5 + 0.5 * v))).rounded_sm().bg(rgb(0x3b5bdb))),
            )
            .child(format!("{v:+.2}"))
    });
    let rows = (0..20).map(|i| {
        let value = if i < 4 { format!("{:.3}", t * (i + 1) as f32) } else { format!("Value {i:02}") };
        div()
            .flex()
            .text_xs()
            .h(px(14.0))
            .child(div().w(px(110.0)).text_color(dim).child(format!("Field {i:02}")))
            .child(value)
    });
    div()
        .flex_none()
        .w(px(300.0))
        .h_full()
        .p_3()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .bg(rgb(0x232428))
        .child(div().text_xs().text_color(dim).child("HISTOGRAM"))
        .child(histogram)
        .child(div().text_xs().text_color(dim).child("ADJUSTMENTS"))
        .children(sliders)
        .child(div().text_xs().text_color(dim).child("METADATA"))
        .children(rows)
}

fn toolbar_button(label: &'static str) -> impl IntoElement {
    div()
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(0x3a3d43))
        .text_xs()
        .child(label)
}

fn sidebar_row(label: &'static str, selected: bool) -> impl IntoElement {
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .when(selected, |this| this.bg(rgb(0x3b5bdb)))
        .child(label)
}

fn choice(args: &BenchArgs) -> ScreenChoice {
    match args.screen.as_str() {
        "sdr" => ScreenChoice::Sdr,
        "keep" => ScreenChoice::Keep,
        _ => ScreenChoice::Hdr,
    }
}

/// GPUI's own `NSView`, the one its Metal layer backs. GPUI only exposes it
/// through `raw-window-handle`.
fn gpui_view_of(window: &Window) -> Retained<NSView> {
    // `Window` also has an inherent `window_handle`, so name the trait.
    let handle = HasWindowHandle::window_handle(window).expect("window handle");
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        panic!("not AppKit");
    };
    // SAFETY: GPUI hands out a pointer to its live content `NSView`.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }.expect("GPUI view")
}

/// Which view AppKit would deliver a mouse press to at a point given in GPUI
/// window coordinates. No event is sent; this is AppKit's own hit test.
///
/// Must run outside a GPUI update: GPUI's view answers `hitTest:` by asking the
/// app which element is under the point, which borrows the app.
fn hit_kind(
    window: &NSWindow,
    gpui_view: &NSView,
    surface_view: Option<&NSView>,
    at: gpui::Point<Pixels>,
) -> &'static str {
    let (x, y) = (f64::from(f32::from(at.x)), f64::from(f32::from(at.y)));
    let height = gpui_view.bounds().size.height;
    let local = NSPoint::new(x, if gpui_view.isFlipped() { y } else { height - y });
    let in_window = gpui_view.convertPoint_toView(local, None);
    let Some(content) = window.contentView() else {
        return "none";
    };
    // The topmost view (the window's frame view) has no superview, so it takes
    // the point in window coordinates. GPUI's own routing asks it the same way.
    let mut root = content;
    // SAFETY: plain AppKit getters on live views, on the main thread.
    while let Some(parent) = unsafe { root.superview() } {
        root = parent;
    }
    let hit = root.hitTest(in_window);
    if std::env::var_os("PROBE_DEBUG").is_some() {
        eprintln!(
            "hit test at gpui ({x:.1}, {y:.1}) = window ({:.1}, {:.1}); root {} flipped {}; hit {:?}",
            in_window.x,
            in_window.y,
            root.class().name().to_string_lossy(),
            gpui_view.isFlipped(),
            hit.as_ref().map(|v| v.class().name().to_string_lossy().into_owned()),
        );
    }
    match hit {
        None => "none",
        Some(view) if std::ptr::eq(&*view, gpui_view) => "gpui",
        Some(view) if surface_view.is_some_and(|s| std::ptr::eq(&*view, s)) => "surface",
        Some(_) => "other",
    }
}

fn percentile(sorted: &[f32], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize] as f64
}

/// GPUI reports trouble (no text system, a drawable it could not get) only
/// through `log`. Print warnings and errors so a run cannot fail silently.
struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("[{}] {}: {}", record.level(), record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

fn main() {
    log::set_logger(&StderrLog).expect("no other logger");
    log::set_max_level(log::LevelFilter::Warn);
    let args = BenchArgs::parse();
    let mut run = BenchRun::new(args.clone());
    let shared = Rc::new(Shared {
        args: args.clone(),
        debug: std::env::var_os("PROBE_DEBUG").is_some(),
        epoch: Instant::now(),
        surface: RefCell::new(None),
        frames: RefCell::new(FrameLog::default()),
        centre: Cell::new(None),
        panel: Cell::new(None),
    });

    gpui_platform::application().run(move |cx: &mut App| {
        // Open the window on the display the run targets, instead of opening on
        // the main display and moving it afterwards: GPUI reads the display's
        // refresh rate when the window is created, so a window that starts on a
        // 60 Hz monitor keeps a 60 Hz frame clock after it moves to a 120 Hz one.
        let target_display = {
            let mut displays = cx.displays();
            displays.sort_by_key(|d| d.refresh_interval().unwrap_or(Duration::from_millis(17)));
            match args.screen.as_str() {
                "hdr" => displays.first().map(|d| d.id()),
                "sdr" => displays.last().map(|d| d.id()),
                _ => None,
            }
        };
        let options = WindowOptions {
            display_id: target_display,
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                target_display,
                size(px(1400.), px(900.)),
                cx,
            ))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("host-gpui".into()),
                ..Default::default()
            }),
            // GPUI caps a window that is not the active one at about 30 fps.
            // Benchmark runs share the screen with other windows, so lift it.
            inactive_frame_interval: None,
            ..Default::default()
        };
        let opening = cx.open_window(options, {
            let shared = shared.clone();
            move |_, cx| {
                cx.new(|_| Host {
                    shared,
                    native: None,
                    status: "starting…".into(),
                })
            }
        });
        cx.activate(true);
        // Closing the window ends the run; GPUI would otherwise keep the app
        // alive without one.
        cx.on_window_closed(|cx, _| cx.quit()).detach();

        // Everything below runs on the main thread, but *between* GPUI updates:
        // the app is only borrowed inside `update`. That matters, because
        // moving the window makes AppKit call straight back into GPUI (resize,
        // scale change), and GPUI would panic on a second borrow of the app.
        cx.spawn(async move |cx| {
            let window = opening.await.expect("open window");
            let mtm = MainThreadMarker::new().expect("main thread");
            let gpui_view = window
                .update(cx, |_, window, _| gpui_view_of(window))
                .expect("window");
            let ns_window = gpui_view.window().expect("GPUI view has a window");

            mac::place_window(mtm, &ns_window, choice(&args), 1400.0, 900.0);
            let window_number = mac::window_number(&ns_window);
            eprintln!("window_number {window_number}");

            if !args.no_surface {
                // The frame is a placeholder: GPUI sets the real one when it
                // first presents a scene that contains the view.
                let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1180.0, 830.0));
                let metal = mac::make_metal_view(mtm, frame, ns_window.backingScaleFactor());
                let view_ptr = NonNull::new(metal.view_ptr()).expect("metal view");
                window
                    .update(cx, |host, window, cx| {
                        // SAFETY: a live `NSView` that is in no view hierarchy.
                        // GPUI retains it, puts it in a clipping container below
                        // its own view, and owns its frame from here on.
                        let native = unsafe { NativeView::new(view_ptr, window, cx) }
                            .expect("macOS composites native views");
                        host.native = Some(native);
                        cx.notify();
                    })
                    .expect("window");
                // The view is in the window now, so it can take its scale.
                metal.sync_scale();
                let (w, h) = metal.pixel_size();
                // SAFETY: the layer is retained by `metal`, which lives in
                // `shared` beside the probe until the process exits.
                let probe = unsafe {
                    Probe::new_on_metal_layer(metal.layer_ptr(), w, h, ProbeOptions { hdr: args.hdr })
                }
                .expect("probe");
                probe.start();
                let info = probe.info();
                let status = format!(
                    "{} · {:?} · {:?}{}",
                    info.adapter,
                    info.format,
                    info.color_space,
                    if info.extended_range { " · extended range" } else { "" }
                );
                *shared.surface.borrow_mut() = Some(Surface {
                    metal,
                    probe,
                    applied_px: Cell::new((w, h)),
                    resizes: Cell::new(0),
                });
                window
                    .update(cx, |host, _, cx| {
                        host.status = status;
                        cx.notify();
                    })
                    .expect("window");
            } else {
                window
                    .update(cx, |host, _, cx| {
                        host.status = "no surface: GPUI alone".into();
                        cx.notify();
                    })
                    .expect("window");
            }

            let mut hits: Option<[&'static str; 4]> = None;
            // `HOST_GPUI_RESIZE_TEST=1` shrinks the window once while recording,
            // to check that the engine follows the surface's new size.
            let mut resize_pending = std::env::var_os("HOST_GPUI_RESIZE_TEST").is_some();
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                if resize_pending && run.is_recording() {
                    resize_pending = false;
                    let frame = ns_window.frame();
                    let smaller = NSSize::new(frame.size.width - 240.0, frame.size.height - 130.0);
                    ns_window.setFrame_display(NSRect::new(frame.origin, smaller), true);
                }
                // Also catches a size change that no GPUI frame followed.
                shared.sync_surface_size();

                let screen = mac::screen_of(&ns_window);
                let (current, potential) = screen
                    .as_ref()
                    .map(|s| (s.edr_current, s.edr_potential))
                    .unwrap_or((f64::NAN, f64::NAN));
                let surface = shared.surface.borrow();
                let surface = surface.as_ref();
                if shared.debug {
                    if let Some(surface) = surface {
                        eprintln!(
                            "edr current={current:.3} potential={potential:.3} | {}",
                            mac::describe_layer(&surface.metal)
                        );
                    }
                }

                let was_recording = run.is_recording();
                let finished = run.tick(surface.map(|s| &s.probe), current, potential);
                if run.is_recording() && !was_recording {
                    let mut frames = shared.frames.borrow_mut();
                    frames.recording_since = Some(Instant::now());
                    frames.last_frame = None;
                    frames.intervals_ms.clear();
                    frames.cpu_ms.clear();
                    frames.tail_ms.clear();
                }

                // Once, while recording: where would a mouse press go? Over the
                // bare surface, over the panel (which occludes), over the status
                // strip (which does not), and over the sidebar.
                if run.is_recording() && hits.is_none() {
                    if let (Some(centre), Some(panel)) = (shared.centre.get(), shared.panel.get()) {
                        let surface_view = surface.map(|s| &*s.metal.view);
                        let at = |p| hit_kind(&ns_window, &gpui_view, surface_view, p);
                        hits = Some([
                            // Below the panel's track, above the status strip.
                            at(point(centre.center().x, centre.bottom() - centre.size.height * 0.25)),
                            at(panel.center()),
                            at(point(centre.center().x, centre.bottom() - px(STATUS_HEIGHT / 2.0))),
                            at(point(px(SIDEBAR_WIDTH / 2.0), centre.center().y)),
                        ]);
                    }
                }

                if !finished {
                    continue;
                }

                let (chrome_frames, chrome_seconds, intervals, cpu, tail) = {
                    let mut frames = shared.frames.borrow_mut();
                    let seconds = frames
                        .recording_since
                        .map(|s| s.elapsed().as_secs_f64())
                        .unwrap_or(0.0);
                    let mut intervals = std::mem::take(&mut frames.intervals_ms);
                    let mut cpu = std::mem::take(&mut frames.cpu_ms);
                    let mut tail = std::mem::take(&mut frames.tail_ms);
                    intervals.sort_by(|a, b| a.total_cmp(b));
                    cpu.sort_by(|a, b| a.total_cmp(b));
                    tail.sort_by(|a, b| a.total_cmp(b));
                    // One frame more than there are intervals between frames.
                    (cpu.len(), seconds, intervals, cpu, tail)
                };
                let chrome_fps = if chrome_seconds > 0.0 {
                    chrome_frames as f64 / chrome_seconds
                } else {
                    0.0
                };
                let window_active = window
                    .update(cx, |_, window, _| window.is_window_active())
                    .unwrap_or(false);
                // GPUI's view is layer-backed by its `CAMetalLayer`. The layer
                // stops being opaque while a native view shows beneath it.
                // SAFETY: plain getters on a live view and its layer.
                let gpui_layer_opaque: bool = unsafe {
                    let layer: *mut AnyObject = msg_send![&*gpui_view, layer];
                    !layer.is_null() && msg_send![layer, isOpaque]
                };
                let hits = hits.unwrap_or(["unknown"; 4]);
                let scale = ns_window.backingScaleFactor();
                let surface_px = match surface {
                    Some(surface) => surface.metal.pixel_size(),
                    None => shared
                        .centre
                        .get()
                        .map(|b| {
                            (
                                (f64::from(f32::from(b.size.width)) * scale).round() as u32,
                                (f64::from(f32::from(b.size.height)) * scale).round() as u32,
                            )
                        })
                        .unwrap_or((0, 0)),
                };
                let stats = surface.map(|s| s.probe.stats());
                let screen = screen.expect("window is on a screen");
                println!(
                    "{}",
                    report(
                        "gpui",
                        &run.args,
                        &screen.name,
                        screen.max_fps,
                        screen.scale,
                        surface_px,
                        surface.map(|s| s.probe.info()),
                        stats.as_ref(),
                        &run.headroom,
                        &[
                            ("window_number", window_number.to_string()),
                            ("chrome_fps", format!("{chrome_fps:.3}")),
                            ("chrome_frames", chrome_frames.to_string()),
                            (
                                "chrome_interval_ms",
                                format!(
                                    "{{\"p50\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
                                    percentile(&intervals, 0.5),
                                    percentile(&intervals, 0.99),
                                    intervals.last().copied().unwrap_or(0.0)
                                ),
                            ),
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
                                "chrome_tail_ms",
                                format!(
                                    "{{\"p50\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
                                    percentile(&tail, 0.5),
                                    percentile(&tail, 0.99),
                                    tail.last().copied().unwrap_or(0.0)
                                ),
                            ),
                            ("window_active", window_active.to_string()),
                            ("gpui_layer_opaque", gpui_layer_opaque.to_string()),
                            ("hit_bare_surface", format!("\"{}\"", hits[0])),
                            ("hit_panel", format!("\"{}\"", hits[1])),
                            ("hit_status_strip", format!("\"{}\"", hits[2])),
                            ("hit_sidebar", format!("\"{}\"", hits[3])),
                            (
                                "surface_resizes",
                                surface.map(|s| s.resizes.get()).unwrap_or(0).to_string(),
                            ),
                            ("gpui_version", "\"0.3.0\"".into()),
                        ],
                    )
                );
                if shared.debug {
                    let trace = &shared.frames.borrow().trace;
                    let line: Vec<String> =
                        trace.iter().map(|(at, tail)| format!("{at:.2}:{tail:.1}")).collect();
                    eprintln!("frame trace (seconds:tail ms) {}", line.join(" "));
                }
                if let Some(surface) = surface {
                    surface.probe.stop();
                }
                cx.update(|cx| cx.quit());
                break;
            }
        })
        .detach();
    });
}
