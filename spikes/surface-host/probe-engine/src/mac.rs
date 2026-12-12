//! macOS helpers shared by the hosts: the Metal-backed view the engine draws
//! into, and screen lookup so a run can be pinned to a particular display.
#![allow(unused_unsafe)]

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSScreen, NSView, NSWindow};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CAMetalLayer;

/// A layer-hosting `NSView` whose layer is a `CAMetalLayer`.
pub struct MetalView {
    pub view: Retained<NSView>,
    pub layer: Retained<CAMetalLayer>,
}

impl MetalView {
    /// Pointer to hand to `Probe::new_on_metal_layer`.
    pub fn layer_ptr(&self) -> *mut core::ffi::c_void {
        Retained::as_ptr(&self.layer) as *mut core::ffi::c_void
    }

    pub fn view_ptr(&self) -> *mut core::ffi::c_void {
        Retained::as_ptr(&self.view) as *mut core::ffi::c_void
    }

    /// Size in physical pixels.
    pub fn pixel_size(&self) -> (u32, u32) {
        let bounds = unsafe { self.view.bounds() };
        let scale = unsafe { self.layer.contentsScale() };
        (
            (bounds.size.width * scale).round().max(1.0) as u32,
            (bounds.size.height * scale).round().max(1.0) as u32,
        )
    }

    /// Call after the view moved to a window or screen so the scale matches.
    pub fn sync_scale(&self) {
        let scale = unsafe { self.view.window() }
            .map(|w| unsafe { w.backingScaleFactor() })
            .unwrap_or(2.0);
        unsafe { self.layer.setContentsScale(scale) };
    }
}

pub fn make_metal_view(mtm: MainThreadMarker, frame: NSRect, scale: f64) -> MetalView {
    let layer = unsafe { CAMetalLayer::new() };
    unsafe {
        layer.setContentsScale(scale);
        layer.setOpaque(true);
    }
    let view = unsafe { NSView::initWithFrame(NSView::alloc(mtm), frame) };
    unsafe {
        // Setting the layer before `wantsLayer` makes this a layer-hosting view.
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
    }
    MetalView { view, layer }
}

#[derive(Clone, Debug)]
pub struct ScreenInfo {
    pub name: String,
    pub max_fps: i64,
    pub scale: f64,
    pub edr_current: f64,
    pub edr_potential: f64,
}

fn describe(screen: &NSScreen) -> ScreenInfo {
    unsafe {
        ScreenInfo {
            name: screen.localizedName().to_string(),
            max_fps: screen.maximumFramesPerSecond() as i64,
            scale: screen.backingScaleFactor(),
            edr_current: screen.maximumExtendedDynamicRangeColorComponentValue(),
            edr_potential: screen.maximumPotentialExtendedDynamicRangeColorComponentValue(),
        }
    }
}

pub fn all_screens(mtm: MainThreadMarker) -> Vec<ScreenInfo> {
    let screens = unsafe { NSScreen::screens(mtm) };
    screens.iter().map(|s| describe(&s)).collect()
}

pub fn screen_of(window: &NSWindow) -> Option<ScreenInfo> {
    unsafe { window.screen() }.map(|s| describe(&s))
}

/// Which display a run should use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenChoice {
    /// The display with the most EDR headroom (the built-in XDR panel).
    Hdr,
    /// The display with the least EDR headroom (an external SDR monitor).
    Sdr,
    /// Leave the window where the toolkit put it.
    Keep,
}

/// Moves and sizes the window onto the chosen display. Returns where it landed.
pub fn place_window(
    mtm: MainThreadMarker,
    window: &NSWindow,
    choice: ScreenChoice,
    width: f64,
    height: f64,
) -> Option<ScreenInfo> {
    if choice != ScreenChoice::Keep {
        let screens = unsafe { NSScreen::screens(mtm) };
        let mut best: Option<Retained<NSScreen>> = None;
        let mut best_score = f64::NAN;
        for screen in screens.iter() {
            let potential =
                unsafe { screen.maximumPotentialExtendedDynamicRangeColorComponentValue() };
            let better = match choice {
                ScreenChoice::Hdr => best_score.is_nan() || potential > best_score,
                ScreenChoice::Sdr => best_score.is_nan() || potential < best_score,
                ScreenChoice::Keep => false,
            };
            if better {
                best_score = potential;
                best = Some(screen.clone());
            }
        }
        if let Some(screen) = best {
            let visible = unsafe { screen.visibleFrame() };
            let w = width.min(visible.size.width);
            let h = height.min(visible.size.height);
            let frame = NSRect::new(
                NSPoint::new(
                    visible.origin.x + (visible.size.width - w) / 2.0,
                    visible.origin.y + (visible.size.height - h) / 2.0,
                ),
                NSSize::new(w, h),
            );
            unsafe { window.setFrame_display(frame, true) };
        }
    }
    unsafe { window.makeKeyAndOrderFront(None) };
    screen_of(window)
}

pub fn window_number(window: &NSWindow) -> i64 {
    unsafe { window.windowNumber() as i64 }
}

/// One line describing what the layer was actually configured with.
pub fn describe_layer(metal: &MetalView) -> String {
    unsafe {
        let space = metal
            .layer
            .colorspace()
            .and_then(|c| objc2_core_graphics::CGColorSpace::name(Some(&c)))
            .map(|n| n.to_string())
            .unwrap_or_else(|| "none".into());
        format!(
            "wantsEDR={} pixelFormat={:?} colorspace={} drawable={:?}",
            metal.layer.wantsExtendedDynamicRangeContent(),
            metal.layer.pixelFormat(),
            space,
            metal.layer.drawableSize(),
        )
    }
}
