//! Spike: the engine's own Metal surface hosted *beneath* Slint's chrome.
//!
//! Slint (winit backend, Skia renderer) draws its whole scene into one
//! `CAMetalLayer` that wgpu adds as a sublayer of winit's content view. We give
//! the Slint window a transparent background, which makes that layer
//! non-opaque, and add our own layer-hosting `NSView` to the same content view
//! with its layer pushed underneath by `zPosition`. Slint leaves the centre
//! area undrawn; the panel and status strip it does draw there are blended
//! over our surface by Core Animation. NOTES.md has what was tried and what
//! does not work.
//!
//! Extra flags on top of the shared bench ones (the shared parser prints
//! "ignoring unknown argument" for them; that is harmless):
//!   --overlay-mode=below          default, described above
//!   --overlay-mode=below-sibling  first attempt: sibling in AppKit's frame view
//!   --overlay-mode=above          fallback: plain subview on top of Slint
//!   --renderer=skia|femtovg       Slint renderer (default: Slint's choice, Skia)
//!   --clear-window                leave the NSWindow non-opaque as Slint made it
//!   --resize-test                 shrink the window once during warm-up
//! `PROBE_DEBUG=1` prints geometry and the view/layer tree.
#![allow(unused_unsafe)]

mod frame_count;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSColor, NSView, NSWindow, NSWindowOrderingMode};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize};
use objc2_quartz_core::CAMetalLayer;
use probe_engine::bench::{BenchArgs, BenchRun, report};
use probe_engine::mac::{self, MetalView, ScreenChoice};
use probe_engine::{Probe, ProbeOptions};
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, RenderingState};

slint::slint! {
    #[edition = "1.19"]
    component SidebarRow inherits Rectangle {
        in property <string> label;
        in property <bool> selected;
        height: 28px;
        border-radius: 6px;
        background: selected ? #3a6df0 : touch.has-hover ? #ffffff20 : transparent;
        touch := TouchArea {}
        Text {
            x: 10px;
            height: parent.height;
            text: root.label;
            color: white;
            font-size: 13px;
            vertical-alignment: center;
        }
    }

    component SliderRow inherits HorizontalLayout {
        in property <int> index;
        in property <float> seconds;
        property <float> v: sin((root.seconds * 0.7 + root.index * 0.4) * 1rad);
        height: 16px;
        spacing: 6px;
        Text {
            width: 86px;
            text: "Slider " + (root.index < 10 ? "0" : "") + root.index;
            color: #e6e7ea;
            font-size: 13px;
            vertical-alignment: center;
        }
        Rectangle {
            width: 140px;
            Rectangle {
                y: (parent.height - 6px) / 2;
                height: 6px;
                border-radius: 3px;
                background: #3a3d43;
                Rectangle {
                    x: 0;
                    width: parent.width * (0.5 + 0.5 * root.v);
                    border-radius: 3px;
                    background: #3b5bdb;
                }
            }
        }
        Text {
            text: round(root.v * 100) / 100;
            color: #e6e7ea;
            font-size: 13px;
            vertical-alignment: center;
        }
    }

    export component HostWindow inherits Window {
        // True when our surface sits below Slint: the window background and
        // the centre area are then left transparent.
        in property <bool> see-through: true;
        in property <bool> animate: true;
        // Adds the inspector stand-in that changes every frame.
        in property <bool> heavy: false;
        in property <string> status-text: "starting";

        // Where the centre area is, in logical pixels from the window's top left.
        out property <length> surface-x: surface-area.absolute-position.x;
        out property <length> surface-y: surface-area.absolute-position.y;
        out property <length> surface-width: surface-area.width;
        out property <length> surface-height: surface-area.height;
        callback surface-geometry-changed();
        changed surface-x => { root.surface-geometry-changed(); }
        changed surface-y => { root.surface-geometry-changed(); }
        changed surface-width => { root.surface-geometry-changed(); }
        changed surface-height => { root.surface-geometry-changed(); }

        // Reading `animation-tick()` makes Slint redraw every frame.
        property <duration> t: root.animate ? animation-tick() : 0ms;
        property <int> clicks: 0;

        title: "host-slint";
        preferred-width: 1400px;
        preferred-height: 900px;
        // A non-opaque background is what makes Slint ask winit for a
        // transparent window and wgpu for a non-opaque Metal layer.
        background: root.see-through ? transparent : #101012;

        VerticalLayout {
            Rectangle {
                height: 44px;
                background: #2b2b2f;
                HorizontalLayout {
                    padding-left: 14px;
                    spacing: 18px;
                    alignment: start;
                    Text {
                        text: "Mirume surface spike";
                        color: white;
                        font-size: 14px;
                        font-weight: 600;
                        vertical-alignment: center;
                    }
                    Text {
                        text: "Library";
                        color: #ffffffb0;
                        font-size: 13px;
                        vertical-alignment: center;
                    }
                    Text {
                        text: "Develop";
                        color: #ffffffb0;
                        font-size: 13px;
                        vertical-alignment: center;
                    }
                }
            }

            HorizontalLayout {
                Rectangle {
                    width: 220px;
                    background: #222225;
                    VerticalLayout {
                        padding: 8px;
                        spacing: 2px;
                        alignment: start;
                        Text {
                            text: "FOLDERS";
                            color: #ffffff80;
                            font-size: 11px;
                            height: 22px;
                            vertical-alignment: center;
                        }
                        SidebarRow { label: "2026-12 Lisbon"; selected: true; }
                        SidebarRow { label: "2026-11 Studio"; }
                        SidebarRow { label: "2026-10 Iceland"; }
                        SidebarRow { label: "Bin"; }
                    }
                }

                surface-area := Rectangle {
                    // Below mode: nothing is drawn here, so our surface shows through.
                    // Above mode and --no-surface: plain black.
                    background: root.see-through ? transparent : #000000;

                    // Stand-in for a popover: rounded, translucent, over the surface.
                    Rectangle {
                        width: 320px;
                        height: 78px;
                        x: (parent.width - self.width) * (0.5 + 0.45 * sin(360deg * (root.t / 4s)));
                        y: (parent.height - self.height - 28px) * (0.35 + 0.25 * sin(360deg * (root.t / 5.3s)));
                        border-radius: 16px;
                        border-width: 1px;
                        border-color: #ffffff60;
                        background: panel-touch.has-hover ? #30303ad0 : #202024c8;
                        panel-touch := TouchArea {
                            clicked => { root.clicks += 1; }
                        }
                        VerticalLayout {
                            padding: 14px;
                            spacing: 4px;
                            Text {
                                text: "Slint panel above the surface";
                                color: white;
                                font-size: 15px;
                                font-weight: 600;
                            }
                            Text {
                                text: "clicked " + root.clicks + " times";
                                color: #ffffffc0;
                                font-size: 12px;
                            }
                        }
                    }

                    // Status strip along the bottom edge of the surface.
                    Rectangle {
                        x: 0;
                        y: parent.height - self.height;
                        width: parent.width;
                        height: 28px;
                        background: #000000b0;
                        Text {
                            x: 12px;
                            height: parent.height;
                            text: root.status-text;
                            color: white;
                            font-size: 12px;
                            vertical-alignment: center;
                        }
                    }
                }

                // The inspector stand-in: a 256-bar histogram, 16 sliders and
                // 20 metadata rows; bars, slider values and four rows change
                // every frame.
                if root.heavy : Rectangle {
                    width: 300px;
                    background: #222225;
                    VerticalLayout {
                        padding: 12px;
                        spacing: 2px;
                        alignment: start;
                        Text { text: "HISTOGRAM"; color: #8b8d94; font-size: 11px; }
                        Rectangle {
                            height: 90px;
                            border-radius: 4px;
                            background: #18191c;
                            for i in 256 : Rectangle {
                                x: parent.width * i / 256;
                                width: max(1px, parent.width / 256);
                                height: parent.height * clamp(
                                    0.5 + 0.35 * sin((root.t / 1s * 2 + i * 0.07) * 1rad)
                                        + 0.15 * cos((root.t / 1s * 3.3 + i * 0.21) * 1rad),
                                    0.02, 1.0);
                                y: parent.height - self.height;
                                background: #9aa4b5;
                            }
                        }
                        Text { text: "ADJUSTMENTS"; color: #8b8d94; font-size: 11px; }
                        for i in 16 : SliderRow { index: i; seconds: root.t / 1s; }
                        Text { text: "METADATA"; color: #8b8d94; font-size: 11px; }
                        for i in 20 : HorizontalLayout {
                            height: 14px;
                            Text {
                                width: 110px;
                                text: "Field " + (i < 10 ? "0" : "") + i;
                                color: #8b8d94;
                                font-size: 11px;
                            }
                            Text {
                                text: i < 4 ? "" + round(root.t / 1ms * (i + 1)) / 1000 : "Value " + (i < 10 ? "0" : "") + i;
                                color: #e6e7ea;
                                font-size: 11px;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Where our view goes relative to Slint's rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Approach A, final form: a subview of winit's content view whose hosted
    /// layer is pushed under Slint's layer with `zPosition`.
    BelowInContent,
    /// Approach A as first tried: a sibling of winit's content view in
    /// AppKit's frame view, ordered below it. Works, but breaks the title bar.
    BelowFrameSibling,
    /// Approach C: a plain subview on top of winit's content view.
    Above,
}

impl Mode {
    /// The `mode` field of the report.
    fn name(self) -> &'static str {
        match self {
            Mode::BelowInContent | Mode::BelowFrameSibling => "below",
            Mode::Above => "above",
        }
    }

    fn placement(self) -> &'static str {
        match self {
            Mode::BelowInContent => "content-subview-zposition",
            Mode::BelowFrameSibling => "frame-view-sibling",
            Mode::Above => "content-subview-on-top",
        }
    }

    fn is_below(self) -> bool {
        self != Mode::Above
    }
}

define_class!(
    // The view that hosts the engine's layer in the below modes. It never
    // claims a mouse event, so hit-testing lands on winit's view and Slint
    // gets every click, scroll and cursor update over the surface.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "HostSlintSurfaceView"]
    struct SurfaceView;

    impl SurfaceView {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

/// `mac::make_metal_view` with `SurfaceView` in place of a plain `NSView`.
/// (The engine's helper has no way to choose the view class.)
fn make_passthrough_metal_view(mtm: MainThreadMarker, frame: NSRect, scale: f64) -> MetalView {
    let layer = unsafe { CAMetalLayer::new() };
    unsafe {
        layer.setContentsScale(scale);
        layer.setOpaque(true);
    }
    let view: Retained<SurfaceView> = unsafe { msg_send![SurfaceView::alloc(mtm), initWithFrame: frame] };
    let view: Retained<NSView> = view.into_super();
    unsafe {
        // Setting the layer before `wantsLayer` makes this a layer-hosting view.
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
    }
    MetalView { view, layer }
}

/// Options this host adds on top of `BenchArgs` (which warns about them and moves on).
struct HostArgs {
    mode: Mode,
    /// Slint renderer name, e.g. "skia" or "femtovg". None lets Slint choose.
    renderer: Option<String>,
    /// Keep AppKit's normal window background behind the title bar. See NOTES.md.
    restore_window_background: bool,
    /// Shrink the window once during warm-up, to check the surface follows.
    resize_test: bool,
}

impl HostArgs {
    fn parse() -> Self {
        let mut out = HostArgs {
            mode: Mode::BelowInContent,
            renderer: None,
            restore_window_background: true,
            resize_test: false,
        };
        for arg in std::env::args().skip(1) {
            match arg.as_str() {
                "--overlay-mode=above" => out.mode = Mode::Above,
                "--overlay-mode=below" => out.mode = Mode::BelowInContent,
                "--overlay-mode=below-sibling" => out.mode = Mode::BelowFrameSibling,
                "--clear-window" => out.restore_window_background = false,
                "--resize-test" => out.resize_test = true,
                other => {
                    if let Some(name) = other.strip_prefix("--renderer=") {
                        out.renderer = Some(name.to_string());
                    }
                }
            }
        }
        out
    }
}

fn choice(args: &BenchArgs) -> ScreenChoice {
    match args.screen.as_str() {
        "sdr" => ScreenChoice::Sdr,
        "keep" => ScreenChoice::Keep,
        _ => ScreenChoice::Hdr,
    }
}

/// Everything that exists once the native window does.
struct Host {
    // Field order matters: the probe must drop before the layer it draws into.
    probe: Option<Probe>,
    metal: Option<MetalView>,
    /// winit's `WinitView`, the window's content view. Slint's layer lives in it.
    content: Retained<NSView>,
    ns_window: Retained<NSWindow>,
    mode: Mode,
    last_px: (u32, u32),
}

impl Host {
    /// Moves our view to where Slint's layout put the centre area.
    /// `rect` is (x, y, width, height) in logical pixels from the window's top left,
    /// which are AppKit points in the content view.
    fn place_surface(&mut self, rect: (f32, f32, f32, f32)) {
        let Some(metal) = &self.metal else { return };
        let (x, y, w, h) = (rect.0 as f64, rect.1 as f64, rect.2 as f64, rect.3 as f64);
        if w < 1.0 || h < 1.0 {
            return;
        }
        let bounds = unsafe { self.content.bounds() };
        // Slint counts y downwards; an unflipped NSView counts it upwards.
        let y_in_content = if unsafe { self.content.isFlipped() } { y } else { bounds.size.height - y - h };
        let in_content = NSRect::new(NSPoint::new(x, y_in_content), NSSize::new(w, h));
        let frame = match unsafe { metal.view.superview() } {
            // Sibling mode: our parent is the window's frame view, not the content view.
            Some(parent) if !std::ptr::eq(&*parent, &*self.content) => unsafe {
                self.content.convertRect_toView(in_content, Some(&parent))
            },
            _ => in_content,
        };
        if debug() {
            let before = unsafe { metal.view.frame() };
            eprintln!(
                "place_surface slint=({x:.1},{y:.1},{w:.1},{h:.1}) frame before=({:.1},{:.1},{:.1},{:.1}) after=({:.1},{:.1},{:.1},{:.1})",
                before.origin.x, before.origin.y, before.size.width, before.size.height,
                frame.origin.x, frame.origin.y, frame.size.width, frame.size.height,
            );
        }
        unsafe { metal.view.setFrame(frame) };
        self.sync_engine_size();
    }

    /// Class of the view AppKit would send a click in the middle of the
    /// surface to. `WinitView` means Slint gets the input.
    fn hit_class_at_surface_centre(&self) -> String {
        let Some(metal) = &self.metal else { return "none".into() };
        unsafe {
            let Some(frame_view) = self.content.superview() else { return "none".into() };
            let bounds = metal.view.bounds();
            let centre = NSPoint::new(bounds.size.width / 2.0, bounds.size.height / 2.0);
            // `hitTest:` takes a point in the receiver's superview's coordinates;
            // the frame view fills the window, so window coordinates do.
            let in_window = metal.view.convertPoint_toView(centre, None);
            match frame_view.hitTest(in_window) {
                Some(view) => view.class().name().to_string_lossy().into_owned(),
                None => "nil".into(),
            }
        }
    }

    /// The layer Slint draws its scene into, if it is a Metal sublayer of the
    /// content view: (class name, opaque). The in-content below mode depends
    /// on that arrangement; FemtoVG, for one, draws into the view's own
    /// OpenGL backing layer instead, and then nothing can go underneath.
    fn slint_layer(&self) -> Option<(String, bool)> {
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

    /// Tells the engine when the view's pixel size changed.
    fn sync_engine_size(&mut self) {
        let (Some(metal), Some(probe)) = (&self.metal, &self.probe) else { return };
        metal.sync_scale();
        let px = metal.pixel_size();
        if px != self.last_px {
            self.last_px = px;
            probe.resize(px.0, px.1);
        }
    }
}

fn debug() -> bool {
    std::env::var_os("PROBE_DEBUG").is_some()
}

/// Prints the view and layer tree around the content view, to see what Slint made.
fn dump_hierarchy(content: &NSView) {
    unsafe {
        let Some(parent) = content.superview() else { return };
        eprintln!("frame view {} flipped={}", parent.class().name().to_string_lossy(), parent.isFlipped());
        for view in parent.subviews().iter() {
            let frame = view.frame();
            eprintln!(
                "  subview {} frame=({:.0},{:.0},{:.0},{:.0}) flipped={}",
                view.class().name().to_string_lossy(),
                frame.origin.x, frame.origin.y, frame.size.width, frame.size.height,
                view.isFlipped(),
            );
            if let Some(layer) = view.layer() {
                eprintln!(
                    "    layer {} opaque={} z={}",
                    layer.class().name().to_string_lossy(),
                    layer.isOpaque(),
                    layer.zPosition(),
                );
                if let Some(sublayers) = layer.sublayers() {
                    for sub in sublayers.iter() {
                        eprintln!(
                            "      sublayer {} opaque={} z={}",
                            sub.class().name().to_string_lossy(),
                            sub.isOpaque(),
                            sub.zPosition(),
                        );
                    }
                }
            }
        }
    }
}

/// Runs once the winit window exists: finds the AppKit objects, places the
/// window, and (unless `--no-surface`) inserts our view and starts the engine.
fn attach(
    winit_window: &slint::winit_030::winit::window::Window,
    args: &BenchArgs,
    host_args: &HostArgs,
) -> Host {
    let mtm = MainThreadMarker::new().expect("main thread");
    if debug() {
        for screen in mac::all_screens(mtm) {
            eprintln!("screen {screen:?}");
        }
    }
    let RawWindowHandle::AppKit(handle) = winit_window.window_handle().expect("window handle").as_raw() else {
        panic!("not AppKit");
    };
    // SAFETY: winit hands out its live content view, and we are on the main thread.
    let content: Retained<NSView> = unsafe { handle.ns_view.cast::<NSView>().as_ref() }.retain();
    let ns_window = unsafe { content.window() }.expect("view has a window");
    mac::place_window(mtm, &ns_window, choice(args), 1400.0, 900.0);
    eprintln!("window_number {}", mac::window_number(&ns_window));

    let mut host = Host {
        probe: None,
        metal: None,
        content,
        ns_window,
        mode: host_args.mode,
        last_px: (0, 0),
    };
    if args.no_surface {
        return host;
    }

    let scale = unsafe { host.ns_window.backingScaleFactor() };
    let bounds = unsafe { host.content.bounds() };
    let metal = match host.mode {
        Mode::BelowInContent => unsafe {
            // Slint's scene is one CAMetalLayer that wgpu (through
            // raw-window-metal) adds as a plain sublayer of the content view's
            // backing layer. A subview's layer becomes a sibling of that
            // sublayer, and AppKit puts it on top. Our view is layer-hosting,
            // so its layer is ours to configure: a negative zPosition makes
            // Core Animation composite it first, under Slint's layer.
            let metal = make_passthrough_metal_view(mtm, bounds, scale);
            host.content.addSubview(&metal.view);
            metal.layer.setZPosition(-1.0);
            metal
        },
        Mode::BelowFrameSibling => unsafe {
            // winit's view is the window's contentView and winit casts
            // `contentView` back to its own class without checking, so the
            // content view cannot be wrapped in a container of ours. Its
            // superview is AppKit's private frame view (NSThemeFrame); a
            // sibling there, ordered below the content view, is under Slint's
            // layer and above the window background.
            let metal = make_passthrough_metal_view(mtm, bounds, scale);
            let parent = host.content.superview().expect("content view has a superview");
            parent.addSubview_positioned_relativeTo(&metal.view, NSWindowOrderingMode::Below, Some(&host.content));
            metal
        },
        Mode::Above => unsafe {
            // Plain subview: on top of Slint's layer, so no chrome can overlap
            // it, and it is the view AppKit hit-tests first.
            let metal = mac::make_metal_view(mtm, bounds, scale);
            host.content.addSubview(&metal.view);
            metal
        },
    };
    if host.mode.is_below() && host_args.restore_window_background {
        // A transparent Slint window arrives with `opaque = NO` and a clear
        // `backgroundColor`. Our layer is above the window background, so the
        // window itself does not need to be see-through: put AppKit's
        // defaults back. Slint only touches these again if the background
        // brush changes between opaque and not.
        unsafe {
            host.ns_window.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
            host.ns_window.setOpaque(true);
        }
    }
    metal.sync_scale();
    frame_count::set_engine_layer(metal.layer_ptr());
    let (w, h) = metal.pixel_size();
    // SAFETY: the layer lives in `host.metal`, which outlives `host.probe`.
    let probe = unsafe { Probe::new_on_metal_layer(metal.layer_ptr(), w, h, ProbeOptions { hdr: args.hdr }) }
        .expect("probe");
    probe.start();
    host.last_px = (w, h);
    host.metal = Some(metal);
    host.probe = Some(probe);
    host
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = BenchArgs::parse();
    let host_args = Rc::new(HostArgs::parse());

    let mut selector = slint::BackendSelector::new().backend_name("winit".into());
    if let Some(name) = &host_args.renderer {
        selector = selector.renderer_name(name.clone());
    }
    selector.select()?;

    let app = HostWindow::new()?;
    let below = host_args.mode.is_below() && !args.no_surface;
    app.set_see_through(below);
    app.set_animate(args.animate_chrome);
    app.set_heavy(args.heavy_chrome);

    // Count the frames Slint draws. The rendering notifier is the documented
    // way, but with Skia on Slint's internal wgpu surface it is only invoked
    // when `unstable-wgpu-30` is on, so it stays silent by default (it does
    // fire with FemtoVG). `frame_count` counts Metal drawables instead.
    let counting_drawables = frame_count::install();
    let notifier_frames = Rc::new(Cell::new(0u64));
    {
        let notifier_frames = notifier_frames.clone();
        let result = app.window().set_rendering_notifier(move |state, _| {
            if matches!(state, RenderingState::AfterRendering) {
                notifier_frames.set(notifier_frames.get() + 1);
            }
        });
        if let Err(err) = result {
            eprintln!("no rendering notifier with this renderer: {err}");
        }
    }

    let host: Rc<RefCell<Option<Host>>> = Rc::new(RefCell::new(None));
    let run = Rc::new(RefCell::new(BenchRun::new(args.clone())));

    let surface_rect = |app: &HostWindow| {
        (app.get_surface_x(), app.get_surface_y(), app.get_surface_width(), app.get_surface_height())
    };

    // Slint's layout moved or resized the centre area.
    {
        let host = host.clone();
        let app_weak = app.as_weak();
        app.on_surface_geometry_changed(move || {
            let Some(app) = app_weak.upgrade() else { return };
            if let Some(host) = host.borrow_mut().as_mut() {
                host.place_surface(surface_rect(&app));
            }
        });
    }

    // AppKit has already resized our view (autoresizing mask) by the time winit
    // reports the new size, and Slint has not laid out yet, so only the pixel
    // size is passed on here; the geometry callback follows after the layout.
    {
        let host = host.clone();
        app.window().on_winit_window_event(move |_, event| {
            if matches!(event, WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }) {
                if let Ok(mut host) = host.try_borrow_mut() {
                    if let Some(host) = host.as_mut() {
                        host.sync_engine_size();
                    }
                }
            }
            EventResult::Propagate
        });
    }

    // The winit window only exists once the event loop runs.
    {
        let host = host.clone();
        let app_weak = app.as_weak();
        let args = args.clone();
        let host_args = host_args.clone();
        slint::spawn_local(async move {
            let Some(app) = app_weak.upgrade() else { return };
            let winit_window = match app.window().winit_window().await {
                Ok(window) => window,
                Err(err) => {
                    eprintln!("no winit window: {err}");
                    return;
                }
            };
            let mut new_host = attach(&winit_window, &args, &host_args);
            // Slint keeps the window on screen while this Arc is alive; let go of it.
            drop(winit_window);
            new_host.place_surface(surface_rect(&app));
            let status = match &new_host.probe {
                Some(probe) => format!(
                    "{:?} {:?}  surface {}  Slint renderer {}",
                    probe.info().format,
                    probe.info().color_space,
                    new_host.mode.placement(),
                    host_args.renderer.as_deref().unwrap_or("default"),
                ),
                None => "no surface".to_string(),
            };
            app.set_status_text(status.into());
            *host.borrow_mut() = Some(new_host);
        })?;
    }

    // Bench flow, as in host-bare: tick about four times a second on the main thread.
    let timer = slint::Timer::default();
    {
        let host = host.clone();
        let run = run.clone();
        let host_args = host_args.clone();
        // (drawable count, notifier count, time) when recording began.
        let mut recording_since: Option<(u64, u64, Instant)> = None;
        let started = Instant::now();
        let mut resize_pending = host_args.resize_test;
        let mut dump_pending = debug();
        let mut layer_check_pending = true;
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
            let mut host_slot = host.borrow_mut();
            let Some(host) = host_slot.as_mut() else { return };
            if resize_pending && started.elapsed().as_secs_f64() >= run.borrow().args.warmup / 2.0 {
                // Stand-in for the user dragging the window edge: winit reports
                // the new size, Slint lays out, and the surface has to follow.
                resize_pending = false;
                unsafe {
                    let mut frame = host.ns_window.frame();
                    frame.size.width -= 240.0;
                    frame.size.height -= 160.0;
                    host.ns_window.setFrame_display(frame, true);
                }
            }
            host.sync_engine_size();
            if layer_check_pending {
                layer_check_pending = false;
                if host.mode == Mode::BelowInContent && host.probe.is_some() && host.slint_layer().is_none() {
                    eprintln!(
                        "warning: Slint is not drawing into a Metal sublayer of the content view; \
                         its chrome will not show above the surface in this mode"
                    );
                }
            }
            if dump_pending {
                // Not at attach time: AppKit adds a new subview's layer to the tree lazily.
                dump_pending = false;
                dump_hierarchy(&host.content);
            }
            let screen = mac::screen_of(&host.ns_window);
            let (current, potential) =
                screen.as_ref().map(|s| (s.edr_current, s.edr_potential)).unwrap_or((f64::NAN, f64::NAN));
            if debug() {
                if let Some(metal) = &host.metal {
                    eprintln!("edr current={current:.3} potential={potential:.3} | {}", mac::describe_layer(metal));
                }
            }
            let mut run = run.borrow_mut();
            let done = run.tick(host.probe.as_ref(), current, potential);
            if run.is_recording() && recording_since.is_none() {
                recording_since = Some((frame_count::slint_drawables(), notifier_frames.get(), Instant::now()));
            }
            if !done {
                return;
            }
            let (drawable_fps, notifier_fps) = recording_since
                .map(|(drawables, notified, since)| {
                    let seconds = since.elapsed().as_secs_f64();
                    (
                        (frame_count::slint_drawables() - drawables) as f64 / seconds,
                        (notifier_frames.get() - notified) as f64 / seconds,
                    )
                })
                .unwrap_or((0.0, 0.0));
            // FemtoVG draws with OpenGL, where there are no Metal drawables to count.
            let (chrome_fps, chrome_fps_source) = if notifier_fps > 0.0 {
                (notifier_fps, "rendering_notifier")
            } else if counting_drawables {
                (drawable_fps, "metal_drawables")
            } else {
                (0.0, "none")
            };
            let stats = host.probe.as_ref().map(|p| p.stats());
            let screen = screen.expect("window is on a screen");
            let mode = if host.probe.is_some() { host.mode.name() } else { "none" };
            let slint_layer = host.slint_layer();
            println!(
                "{}",
                report(
                    "slint",
                    &run.args,
                    &screen.name,
                    screen.max_fps,
                    screen.scale,
                    host.metal.as_ref().map(|m| m.pixel_size()).unwrap_or((0, 0)),
                    host.probe.as_ref().map(|p| p.info()),
                    stats.as_ref(),
                    &run.headroom,
                    &[
                        ("chrome_fps", format!("{chrome_fps:.3}")),
                        ("chrome_fps_source", format!("\"{chrome_fps_source}\"")),
                        ("mode", format!("\"{mode}\"")),
                        ("window_number", mac::window_number(&host.ns_window).to_string()),
                        ("placement", format!("\"{}\"", if host.probe.is_some() { host.mode.placement() } else { "none" })),
                        ("hit_surface", format!("\"{}\"", host.hit_class_at_surface_centre())),
                        ("slint_layer", format!("\"{}\"", slint_layer.as_ref().map(|l| l.0.as_str()).unwrap_or("none"))),
                        ("slint_layer_opaque", slint_layer.as_ref().map(|l| l.1.to_string()).unwrap_or("null".into())),
                        ("renderer", format!("\"{}\"", host_args.renderer.as_deref().unwrap_or("default"))),
                    ],
                )
            );
            if let Some(probe) = &host.probe {
                probe.stop();
            }
            let _ = slint::quit_event_loop();
        });
    }

    app.run()?;
    // Drop the engine before the layer and the window go away.
    host.borrow_mut().take();
    Ok(())
}
