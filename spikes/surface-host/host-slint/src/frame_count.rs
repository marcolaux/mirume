//! Counts the frames Slint really presents. Measurement only.
//!
//! Slint offers no working hook for this with its default macOS setup:
//! - `Window::set_rendering_notifier` is accepted but never called by the Skia
//!   renderer on its internal wgpu surface unless `unstable-wgpu-30` is on.
//! - winit `RedrawRequested` events never arrive, because on macOS 14+ Slint
//!   draws straight from a `CADisplayLink` tick.
//!
//! Every frame drawn into a `CAMetalLayer` starts with `-[CAMetalLayer
//! nextDrawable]`, so that method is wrapped here and calls are counted for
//! every layer except the engine's own.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;

type NextDrawable = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut AnyObject;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ENGINE_LAYER: AtomicUsize = AtomicUsize::new(0);
static OTHER_DRAWABLES: AtomicU64 = AtomicU64::new(0);

unsafe extern "C-unwind" fn counting_next_drawable(this: *mut AnyObject, cmd: Sel) -> *mut AnyObject {
    if this as usize != ENGINE_LAYER.load(Ordering::Relaxed) {
        OTHER_DRAWABLES.fetch_add(1, Ordering::Relaxed);
    }
    // SAFETY: `ORIGINAL` holds the implementation this function replaced, which has this signature.
    let original: NextDrawable = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Relaxed)) };
    unsafe { original(this, cmd) }
}

/// Wraps `-[CAMetalLayer nextDrawable]`. Call once, before any layer exists.
pub fn install() -> bool {
    let Some(class) = AnyClass::get(c"CAMetalLayer") else { return false };
    let Some(method) = class.instance_method(sel!(nextDrawable)) else { return false };
    if ORIGINAL.load(Ordering::Relaxed) != 0 {
        return true;
    }
    ORIGINAL.store(method.implementation() as usize, Ordering::Relaxed);
    // SAFETY: the replacement has the method's signature and forwards to the original.
    unsafe {
        method.set_implementation(std::mem::transmute::<NextDrawable, Imp>(counting_next_drawable));
    }
    true
}

/// The engine's layer, whose drawables are not Slint frames.
pub fn set_engine_layer(layer: *mut core::ffi::c_void) {
    ENGINE_LAYER.store(layer as usize, Ordering::Relaxed);
}

/// Drawables handed out so far to layers other than the engine's.
pub fn slint_drawables() -> u64 {
    OTHER_DRAWABLES.load(Ordering::Relaxed)
}
