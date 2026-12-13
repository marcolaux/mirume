//! macOS glue the toolkit lacks: native behind-window vibrancy & Liquid Glass
//! probing, Accessibility queries (`reduce_transparency`, `reduce_motion`),
//! traffic-light fading, stylus/Force-Touch `NSEvent.pressure`, rich
//! `NSPasteboard` file-URL & text copy, synthesized `AVAudioPlayer` rating
//! chime, `NSAppleEventManager` Open-File / Dock drop handling, system
//! appearance & accent colour, system fonts, dragging files out to Finder,
//! title-bar Zoom, Show in Finder, and the display's EDR headroom.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use mirume_ui::theme::{SystemFonts, SystemLook};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSAutoresizingMaskOptions, NSColor, NSColorSpace,
    NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSPasteboard,
    NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
    NSWindowButton, NSWindowOrderingMode, NSWorkspace,
};
use objc2_avf_audio::AVAudioPlayer;
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSArray, NSData, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSString, NSURL, NSUserDefaults, ns_string,
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

fn mtm() -> Option<MainThreadMarker> {
    MainThreadMarker::new()
}

pub fn ns_view(window: &Window) -> Option<Retained<NSView>> {
    let RawWindowHandle::AppKit(h) = window.window_handle().ok()?.as_raw() else { return None };
    // SAFETY: winit hands out a valid NSView pointer for the window's lifetime.
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    Some(view.retain())
}

pub fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    ns_view(window)?.window()
}

/// Dark or Light, and the accent colour, from the running application.
pub fn system_look() -> SystemLook {
    let Some(mtm) = mtm() else { return SystemLook::default() };
    let app = NSApplication::sharedApplication(mtm);
    let appearance = app.effectiveAppearance();
    // SAFETY: the appearance names are immutable AppKit constants.
    let names = unsafe { NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) };
    let dark = appearance
        .bestMatchFromAppearancesWithNames(&names)
        .is_some_and(|n| unsafe { &*n == NSAppearanceNameDarkAqua });
    let accent = NSColor::controlAccentColor().colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()).map(|c| {
        let to = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        [to(c.redComponent()), to(c.greenComponent()), to(c.blueComponent())]
    });
    SystemLook { dark, accent }
}

/// SF Pro and SF Mono from the system (never bundled).
pub fn system_fonts() -> SystemFonts {
    SystemFonts {
        proportional: std::fs::read("/System/Library/Fonts/SFNS.ttf").ok(),
        monospace: std::fs::read("/System/Library/Fonts/SFNSMono.ttf").ok(),
    }
}

/// The title-bar double-click action the user chose in System Settings.
pub fn zoom(window: &Window) {
    let Some(w) = ns_window(window) else { return };
    let action = NSUserDefaults::standardUserDefaults().stringForKey(ns_string!("AppleActionOnDoubleClick"));
    match action.map(|a| a.to_string()).as_deref() {
        Some("Minimize") => w.miniaturize(None),
        Some("None") => {}
        _ => w.zoom(None),
    }
}

pub fn reveal(path: &Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
}

/// The window's screen: current and potential EDR headroom.
pub fn edr_headroom(window: &Window) -> Option<(f64, f64)> {
    let screen = ns_window(window)?.screen()?;
    Some((screen.maximumExtendedDynamicRangeColorComponentValue(), screen.maximumPotentialExtendedDynamicRangeColorComponentValue()))
}

pub fn window_number(window: &Window) -> Option<isize> {
    Some(ns_window(window)?.windowNumber())
}

/// Returns the current mouse cursor position in window content coordinates
/// (points from top-left `[x, y]`), even during an external Finder drag when
/// AppKit owns the drag loop and winit does not emit `CursorMoved`.
pub fn window_mouse_position_pts(window: &Window) -> Option<[f32; 2]> {
    let (w, view) = (ns_window(window)?, ns_view(window)?);
    let loc = w.mouseLocationOutsideOfEventStream();
    let pt = view.convertPoint_fromView(loc, None);
    let bounds = view.bounds();
    let y = if view.isFlipped() { pt.y } else { bounds.size.height - pt.y };
    Some([pt.x as f32, y as f32])
}

define_class!(
    // A drag source that offers Copy only, so a drop on Finder copies the
    // file and never moves it (invariant 1), and the Trash refuses it.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MirumeDragSource"]
    struct DragSource;

    unsafe impl NSObjectProtocol for DragSource {}

    unsafe impl NSDraggingSource for DragSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operation_mask(&self, _session: &NSDraggingSession, _context: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }
);

impl DragSource {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: plain NSObject initialisation.
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    static DRAG_SOURCE: std::cell::OnceCell<Retained<DragSource>> = const { std::cell::OnceCell::new() };
}

/// Starts a native drag of `paths` from the current mouse event. Returns
/// false when there is no drag event to start from.
pub fn begin_file_drag(window: &Window, paths: &[PathBuf]) -> bool {
    let (Some(mtm), Some(view)) = (mtm(), ns_view(window)) else { return false };
    let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() else { return false };
    let at = view.convertPoint_fromView(event.locationInWindow(), None);
    let mut items = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let text = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&text);
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*url));
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&text);
        let offset = 6.0 * i as f64;
        let frame = NSRect::new(NSPoint::new(at.x - 24.0 + offset, at.y - 24.0 - offset), NSSize::new(48.0, 48.0));
        // SAFETY: the contents is an NSImage, as the API expects.
        unsafe { item.setDraggingFrame_contents(frame, Some(&*Retained::into_super(Retained::into_super(icon)) as &AnyObject)) };
        items.push(item);
    }
    let items = NSArray::from_retained_slice(&items);
    DRAG_SOURCE.with(|cell| {
        let source = cell.get_or_init(|| DragSource::new(mtm));
        let _session = view.beginDraggingSessionWithItems_event_source(&items, &event, ProtocolObject::from_ref(&**source));
    });
    true
}

/// Debugging aid (`MIRUME_PROBE_HITTEST=1`): which view AppKit would send a
/// click to at a few points of the toolbar band, so we know whether the
/// hidden title bar swallows clicks meant for the egui toolbar.
pub fn probe_hit_test(window: &Window) {
    let (Some(view), Some(w)) = (ns_view(window), ns_window(window)) else { return };
    let Some(frame_view) = (unsafe { view.superview() }) else { return };
    let h = w.contentLayoutRect().size.height + 0.0;
    let full = frame_view.frame().size;
    for y_from_top in [4.0, 14.0, 26.0, 36.0, 48.0, 60.0] {
        for x in [200.0, full.width - 120.0] {
            let p = NSPoint::new(x, full.height - y_from_top);
            let hit = frame_view.hitTest(p);
            let name = hit.map(|v| v.class().name().to_string_lossy().into_owned()).unwrap_or_else(|| "none".into());
            eprintln!("hit y={y_from_top:>4} x={x:>6.0} -> {name}");
        }
    }
    eprintln!("content layout height {h}, frame height {}", full.height);
}

/// Configures the borderless full-size titlebar to match Swift's
/// `LibraryWindowController`: no 52 pt `NSToolbar`, so traffic lights sit
/// cleanly centered in the 34 pt top sidebar band (`centerY ≈ 14.5 pt`) and
/// grid headers / viewer panes run edge-to-edge to the top of the window.
pub fn install_unified_toolbar(window: &Window) {
    let Some(w) = ns_window(window) else { return };
    w.setToolbar(None);
    w.setTitlebarSeparatorStyle(objc2_app_kit::NSTitlebarSeparatorStyle::None);
}

/// Where the window buttons end, in points from the left edge, plus a gap;
/// `None` when they are hidden (full screen).
pub fn leading_inset(window: &Window) -> Option<f32> {
    let w = ns_window(window)?;
    let zoom = w.standardWindowButton(objc2_app_kit::NSWindowButton::ZoomButton)?;
    if zoom.isHidden() || window.fullscreen().is_some() {
        return None;
    }
    let frame = zoom.convertRect_toView(zoom.bounds(), None);
    Some((frame.origin.x + frame.size.width) as f32 + 14.0)
}

/// Moves the window to the display with the most (or least) EDR headroom,
/// centred, like the spikes' `--screen hdr|sdr`, so benchmarks compare on
/// the same panel.
pub fn place_on_screen(window: &Window, most_headroom: bool) {
    let (Some(mtm), Some(w)) = (mtm(), ns_window(window)) else { return };
    let screens = objc2_app_kit::NSScreen::screens(mtm);
    let pick = screens.iter().max_by(|a, b| {
        let (x, y) = (
            a.maximumPotentialExtendedDynamicRangeColorComponentValue(),
            b.maximumPotentialExtendedDynamicRangeColorComponentValue(),
        );
        if most_headroom { x.total_cmp(&y) } else { y.total_cmp(&x) }
    });
    if let Some(screen) = pick {
        let visible = screen.visibleFrame();
        let size = w.frame().size;
        let origin = NSPoint::new(
            visible.origin.x + (visible.size.width - size.width).max(0.0) / 2.0,
            visible.origin.y + (visible.size.height - size.height).max(0.0) / 2.0,
        );
        w.setFrame_display(NSRect::new(origin, size), true);
    }
}

// ---- Accessibility queries -------------------------------------------------------

/// System Settings -> Accessibility -> Display -> Reduce Transparency.
pub fn reduce_transparency() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
}

/// System Settings -> Accessibility -> Display -> Reduce Motion.
pub fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

// ---- Behind-Window Vibrancy (Sidebar & Titlebar) ---------------------------------

thread_local! {
    static VIBRANCY_VIEWS: RefCell<HashMap<isize, Retained<NSView>>> = RefCell::new(HashMap::new());
}

/// Returns true when macOS 26/27 AppKit `NSGlassEffectView` is present at runtime.
pub fn has_native_glass_effect_view() -> bool {
    AnyClass::get(c"NSGlassEffectView").is_some()
}

/// Configures native behind-window vibrancy for the Sidebar & empty titlebar
/// while keeping the photo/video canvas and Develop Inspector strictly opaque
/// (`alpha = 1.0` emitted by egui/wgpu).
///
/// Honors `reduce_transparency()` live: when `enabled == false` or Reduce
/// Transparency is active, hides the behind-window effect view and restores an
/// opaque `NSWindow` and `CALayer`.
pub fn install_window_vibrancy(window: &Window, enabled: bool) {
    let (Some(mtm), Some(view), Some(w)) = (mtm(), ns_view(window), ns_window(window)) else {
        return;
    };
    let active = enabled && !reduce_transparency();
    let win_num = w.windowNumber();

    w.setOpaque(!active);
    if active {
        w.setBackgroundColor(Some(&NSColor::clearColor()));
    } else {
        w.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
    }

    // Ensure winit's NSView backing CALayer / CAMetalLayer honors transparency.
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setOpaque(!active);
        // SAFETY: `layer` is owned by the view on the main thread; sublayers are CALayers.
        if let Some(sublayers) = unsafe { layer.sublayers() } {
            for i in 0..sublayers.count() {
                let sub = sublayers.objectAtIndex(i);
                sub.setOpaque(!active);
            }
        }
    }

    // Probe macOS 26+ NSGlassEffectView availability (we use NSVisualEffectView
    // BehindWindow + Sidebar material for desktop wallpaper blur behind our
    // premultiplied wgpu Metal surface so it works cleanly across macOS 13..27).
    let _native_glass_available = has_native_glass_effect_view();

    VIBRANCY_VIEWS.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(existing) = map.get(&win_num) {
            existing.setHidden(!active);
            return;
        }
        if !active {
            return;
        }
        // Attach an NSVisualEffectView behind winit's Metal contentView in NSThemeFrame.
        // SAFETY: `superview` is the window's theme frame owned by AppKit on the main thread.
        let Some(superview) = (unsafe { view.superview() }) else {
            return;
        };
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(220.0, view.frame().size.height));
        let effect = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setMaterial(NSVisualEffectMaterial::Sidebar);
        effect.setState(NSVisualEffectState::Active);
        effect.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
        let effect_as_view: Retained<NSView> = Retained::into_super(effect);
        superview.addSubview_positioned_relativeTo(
            &effect_as_view,
            NSWindowOrderingMode::Below,
            Some(&view),
        );
        map.insert(win_num, effect_as_view);
    });
}

/// Resizes the behind-window `NSVisualEffectView` strictly to `[0, 0, sidebar_width_pt, content_height]`
/// so behind-window vibrancy never bleeds underneath the photo/video canvas or Develop Inspector.
pub fn sync_sidebar_vibrancy_frame(window: &Window, enabled: bool, sidebar_width_pt: f32) {
    let (Some(view), Some(w)) = (ns_view(window), ns_window(window)) else {
        return;
    };
    let active = enabled && !reduce_transparency();
    let clamped_w = if sidebar_width_pt.is_finite() { f64::from(sidebar_width_pt.max(0.0)) } else { 0.0 };
    let show = active && clamped_w > 1.0;
    let win_num = w.windowNumber();
    if show && VIBRANCY_VIEWS.with(|cell| !cell.borrow().contains_key(&win_num)) {
        install_window_vibrancy(window, enabled);
    }
    let content_h = view.frame().size.height.max(0.0);
    VIBRANCY_VIEWS.with(|cell| {
        let map = cell.borrow();
        let Some(existing) = map.get(&win_num) else { return };
        existing.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
        let cur = existing.frame();
        if (cur.origin.x).abs() > 0.25
            || (cur.origin.y).abs() > 0.25
            || (cur.size.width - clamped_w).abs() > 0.25
            || (cur.size.height - content_h).abs() > 0.25
        {
            existing.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(clamped_w, content_h)));
        }
        let want_hidden = !show;
        if existing.isHidden() != want_hidden {
            existing.setHidden(want_hidden);
        }
    });
}

/// Releases any tracked behind-window vibrancy view when a window closes.
pub fn remove_window_vibrancy(window: &Window) {
    let Some(w) = ns_window(window) else { return };
    let win_num = w.windowNumber();
    VIBRANCY_VIEWS.with(|cell| {
        if let Some(v) = cell.borrow_mut().remove(&win_num) {
            v.removeFromSuperview();
        }
    });
}

// ---- Focus Mode Traffic Lights Fade ----------------------------------------------

/// Smoothly fades macOS Close / Minimize / Zoom window buttons (used by `⇧F` Focus Mode).
pub fn set_traffic_lights_alpha(window: &Window, alpha: f32) {
    let Some(w) = ns_window(window) else { return };
    let a = f64::from(alpha.clamp(0.0, 1.0));
    for kind in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(btn) = w.standardWindowButton(kind) {
            btn.setAlphaValue(a);
        }
    }
}

// ---- Stylus / Force-Touch Pressure -----------------------------------------------

/// Reads live pressure (`0.0..=1.0`) from the current AppKit `NSEvent`
/// (Wacom / Apple Pencil / Force Touch trackpad), defaulting to `1.0` for standard
/// mouse clicks where AppKit reports `0.0`.
pub fn current_event_pressure() -> f32 {
    let Some(mtm) = mtm() else { return 1.0 };
    let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() else {
        return 1.0;
    };
    let p = event.pressure();
    if p.is_finite() && p > 0.001 { p.clamp(0.0, 1.0) } else { 1.0 }
}

// ---- Rich NSPasteboard (File URLs & Text) ----------------------------------------

/// Copies media files as `NSURL` file objects onto `NSPasteboard::generalPasteboard`
/// so pasting into Finder, Messages, or Mail pastes the actual photo/video file(s).
pub fn copy_media_files_to_pasteboard(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let urls: Vec<Retained<NSURL>> = paths
        .iter()
        .map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy())))
        .collect();
    let writers: Vec<&ProtocolObject<dyn NSPasteboardWriting>> =
        urls.iter().map(|u| ProtocolObject::from_ref(&**u)).collect();
    let array = NSArray::from_slice(&writers);
    pb.writeObjects(&array)
}

/// Copies plain UTF-8 text (`Copy Filename`, `Copy Path`) onto the general pasteboard.
pub fn copy_text_to_pasteboard(text: &str) -> bool {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    // SAFETY: NSPasteboardTypeString is an immutable AppKit constant.
    unsafe { pb.setString_forType(&NSString::from_str(text), NSPasteboardTypeString) }
}

/// Reads PNG/TIFF image data (or a copied image file path) from `NSPasteboard::generalPasteboard`
/// for LookMatch reference image paste (`⌘V`).
pub fn read_image_or_path_from_pasteboard() -> Option<(Option<PathBuf>, Option<Vec<u8>>)> {
    let pb = NSPasteboard::generalPasteboard();
    // SAFETY: NSPasteboardType constants are immutable AppKit strings.
    unsafe {
        if let Some(url_str) = pb.stringForType(NSPasteboardTypeFileURL)
            && let Some(ns_url) = NSURL::URLWithString(&url_str)
            && let Some(p) = ns_url.path()
        {
            let pb_path = PathBuf::from(p.to_string());
            if pb_path.is_file() {
                return Some((Some(pb_path), None));
            }
        }
        if let Some(png) = pb.dataForType(NSPasteboardTypePNG) {
            let bytes = png.to_vec();
            if !bytes.is_empty() {
                return Some((None, Some(bytes)));
            }
        }
        if let Some(tiff) = pb.dataForType(NSPasteboardTypeTIFF) {
            let bytes = tiff.to_vec();
            if !bytes.is_empty() {
                return Some((None, Some(bytes)));
            }
        }
    }
    None
}

// ---- RatingChime (Synthesized Warm Marimba/Bell WAV via AVAudioPlayer) -----------

thread_local! {
    static ACTIVE_CHIME: RefCell<Option<Retained<AVAudioPlayer>>> = const { RefCell::new(None) };
}

/// Synthesizes a subtle, warm pentatonic marimba/bell chime (16-bit 44.1 kHz mono WAV)
/// pitched gently by star rating (`1..=5`).
pub fn synthesize_rating_chime_wav(stars: u8) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    const DURATION_MS: usize = 175;
    let num_samples = (SAMPLE_RATE as usize * DURATION_MS) / 1000;
    // Gentle C5 major pentatonic intervals (Hz) for 1..=5 stars.
    let freq: f64 = match stars.clamp(1, 5) {
        1 => 523.25, // C5
        2 => 587.33, // D5
        3 => 659.25, // E5
        4 => 783.99, // G5
        _ => 880.00, // A5
    };
    let data_bytes = (num_samples * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // Mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // Byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // Block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // Bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let two_pi = std::f64::consts::TAU;
    for i in 0..num_samples {
        let t = i as f64 / f64::from(SAMPLE_RATE);
        let attack = (t / 0.005).min(1.0);
        let decay = (-t * 22.0).exp();
        let overtone_decay = (-t * 42.0).exp();
        let fundamental = (two_pi * freq * t).sin();
        let harmonic2 = 0.22 * (two_pi * freq * 2.0 * t).sin() * overtone_decay;
        let sample = (attack * (fundamental * decay + harmonic2) * 0.45).clamp(-1.0, 1.0);
        let pcm = (sample * f64::from(i16::MAX)).round() as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    wav
}

/// Plays a subtle non-blocking rating confirmation chime for `1..=5` stars.
pub fn play_rating_chime(stars: u8) {
    if !(1..=5).contains(&stars) {
        return;
    }
    let wav = synthesize_rating_chime_wav(stars);
    let data = NSData::with_bytes(&wav);
    // SAFETY: `data` is a valid in-memory PCM WAV NSData; AVAudioPlayer methods are called on main thread.
    let Ok(player) = (unsafe { AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data) }) else {
        return;
    };
    unsafe {
        player.setVolume(0.24);
        player.prepareToPlay();
        player.play();
    }
    ACTIVE_CHIME.with(|slot| {
        *slot.borrow_mut() = Some(player);
    });
}

// ---- Open-File / Dock Drop (NSAppleEventManager kAEOpenDocuments) ----------------

type OpenFilesCallback = Box<dyn Fn(Vec<PathBuf>) + Send + 'static>;

static OPEN_FILES_CB: OnceLock<Mutex<Option<OpenFilesCallback>>> = OnceLock::new();

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MirumeOpenDocHandler"]
    struct OpenDocHandler;

    unsafe impl NSObjectProtocol for OpenDocHandler {}

    impl OpenDocHandler {
        #[unsafe(method(handleOpenDocuments:withReplyEvent:))]
        fn handle_open_documents(
            &self,
            event: &NSAppleEventDescriptor,
            _reply: &NSAppleEventDescriptor,
        ) {
            const KEY_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
            // SAFETY: `event` is a valid AppleEvent descriptor supplied by NSAppleEventManager.
            let list: Option<Retained<NSAppleEventDescriptor>> =
                unsafe { msg_send![event, paramDescriptorForKeyword: KEY_DIRECT_OBJECT] };
            let Some(list) = list else {
                return;
            };
            let count = list.numberOfItems();
            let mut paths = Vec::new();
            if count > 0 {
                for idx in 1..=count {
                    if let Some(item) = list.descriptorAtIndex(idx)
                        && let Some(path) = descriptor_to_path(&item)
                    {
                        paths.push(path);
                    }
                }
            } else if let Some(path) = descriptor_to_path(&list) {
                paths.push(path);
            }
            if !paths.is_empty()
                && let Some(lock) = OPEN_FILES_CB.get()
                && let Ok(guard) = lock.lock()
                && let Some(cb) = guard.as_ref()
            {
                cb(paths);
            }
        }
    }
);

fn descriptor_to_path(desc: &NSAppleEventDescriptor) -> Option<PathBuf> {
    if let Some(url) = desc.fileURLValue()
        && let Some(p) = url.path()
    {
        return Some(PathBuf::from(p.to_string()));
    }
    if let Some(s) = desc.stringValue() {
        let raw = s.to_string();
        if let Some(stripped) = raw.strip_prefix("file://") {
            let ns_url = NSURL::URLWithString(&NSString::from_str(&raw));
            if let Some(path) = ns_url.and_then(|u| u.path()) {
                return Some(PathBuf::from(path.to_string()));
            }
            return Some(PathBuf::from(stripped));
        }
        if raw.starts_with('/') {
            return Some(PathBuf::from(raw));
        }
    }
    None
}

impl OpenDocHandler {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: plain NSObject init on main thread.
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    static OPEN_DOC_HANDLER: std::cell::OnceCell<Retained<OpenDocHandler>> = const { std::cell::OnceCell::new() };
}

/// Registers an `NSAppleEventManager` handler for `kAEOpenDocuments` so opening
/// `.mirume` projects, `.mirumestyle` styles, `.cube` LUTs, or folders from Finder
/// or dropping them onto the Dock icon delivers their paths into `callback`.
pub fn install_open_files_handler(callback: impl Fn(Vec<PathBuf>) + Send + 'static) {
    let Some(mtm) = mtm() else { return };
    let lock = OPEN_FILES_CB.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = Some(Box::new(callback));
    }
    OPEN_DOC_HANDLER.with(|cell| {
        let handler = cell.get_or_init(|| OpenDocHandler::new(mtm));
        let mgr = NSAppleEventManager::sharedAppleEventManager();
        const K_CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
        const K_AE_OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
        // SAFETY: `handler` stays alive in thread-local storage for the app's lifetime
        // and implements `handleOpenDocuments:withReplyEvent:`.
        unsafe {
            let _: () = msg_send![
                &mgr,
                setEventHandler: &**handler,
                andSelector: sel!(handleOpenDocuments:withReplyEvent:),
                forEventClass: K_CORE_EVENT_CLASS,
                andEventID: K_AE_OPEN_DOCUMENTS
            ];
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rating_chime_synthesizes_valid_pcm_wav() {
        for stars in 1..=5 {
            let wav = synthesize_rating_chime_wav(stars);
            assert!(wav.len() > 44);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[36..40], b"data");
        }
    }
}
