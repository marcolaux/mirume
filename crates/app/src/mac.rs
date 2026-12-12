//! macOS glue the toolkit lacks: the system's appearance and accent colour,
//! the system font, dragging files out to Finder, Zoom by the user's
//! title-bar preference, Show in Finder, and the display's EDR headroom.

use std::path::{Path, PathBuf};

use mirume_ui::theme::{SystemFonts, SystemLook};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSColor, NSColorSpace, NSDragOperation, NSDraggingContext,
    NSDraggingItem, NSDraggingSession, NSDraggingSource, NSView, NSWindow, NSWorkspace,
};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL, NSUserDefaults, ns_string};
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

/// Gives the window an empty unified toolbar, so AppKit draws a 52 pt title
/// bar with the window buttons centred in it and the system's toolbar-window
/// corner radius. The egui toolbar is drawn in that band; the band's clicks
/// still reach our view (checked with `probe_hit_test`).
pub fn install_unified_toolbar(window: &Window) {
    let (Some(mtm), Some(w)) = (mtm(), ns_window(window)) else { return };
    let toolbar = objc2_app_kit::NSToolbar::initWithIdentifier(objc2_app_kit::NSToolbar::alloc(mtm), ns_string!("mirume.main"));
    w.setToolbar(Some(&toolbar));
    w.setToolbarStyle(objc2_app_kit::NSWindowToolbarStyle::Unified);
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
