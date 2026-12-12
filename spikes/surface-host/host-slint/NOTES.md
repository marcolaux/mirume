# host-slint: our Metal surface beneath Slint's chrome

Written 2026-12-12. macOS 27.2, Apple M2 Max, Rust 1.100.

## Result

**It works on macOS, with Slint's Skia renderer only.** The engine's `Rgba16Float` /
extended-linear-sRGB `CAMetalLayer` shows in the centre of the window, and Slint draws a
translucent rounded panel and a status strip over it. Screenshot of the window:
`build/spike-results/slint-window.png`.

The final program uses a variant of approach A: our layer-hosting `NSView` is a **subview of
winit's content view, and its layer is pushed under Slint's layer with `zPosition = -1`**
(`--overlay-mode=below`, the default; reported as `"mode":"below"`,
`"placement":"content-subview-zposition"`).

## Versions and features

- `slint = "=1.19.1"`, `default-features = false`, features `std`, `compat-1-2`,
  `backend-winit`, `renderer-skia`, `renderer-femtovg`, `unstable-winit-030`.
  No `unstable-wgpu-*`.
- Resolved underneath: `i-slint-backend-winit` 1.19.1, winit 0.30.13, `skia-safe` 0.157.0,
  `raw-window-metal` 1.1.0, objc2 0.6.5. Slint's Skia renderer brings its **own wgpu 30.0.2**
  (it presents through a wgpu surface, even without the `unstable-wgpu-30` feature); the
  engine stays on wgpu 31.0.1 with its own device. Two wgpu versions in one binary link fine.
- `renderer-femtovg` is only there to test the OpenGL renderer; drop it in real use.

## How Slint puts pixels on screen (macOS, from the source and a layer dump)

- winit's `WinitView` is the `NSWindow`'s `contentView`. It is layer-backed.
- Slint's Skia renderer creates a wgpu surface from the window handle. wgpu-hal's Metal
  backend calls `raw_window_metal::Layer::from_ns_view`, which adds a new `CAMetalLayer`
  subclass (`RawWindowMetalLayer`) as a **sublayer** of the view's backing layer. Slint's whole
  scene is that one layer, 8-bit (`Rgba8Unorm`/`Bgra8Unorm`, `wgpu_30_surface.rs`).
- `Window { background: transparent; }` is the supported switch: `wants_transparent()` in
  `winitwindowadapter.rs` passes `transparent` to winit (NSWindow `opaque = NO`, clear
  `backgroundColor`) and to the renderer, which configures the surface with
  `CompositeAlphaMode::PostMultiplied`, i.e. a non-opaque layer. The canvas is cleared to the
  window background (transparent) each frame, so anything Slint does not draw stays see-through.
- Slint draws on the main thread from a `CADisplayLink` (`frame_throttle/apple_display_link.rs`,
  macOS 14+), calling `draw()` directly. It does not go through winit's `RedrawRequested`.

Layer tree of the final program (`PROBE_DEBUG=1`):

```
NSThemeFrame
  NSVisualEffectView, NSScrollPocket backdrop view   (AppKit's own, macOS 27)
  WinitView (contentView, flipped)
    backing layer
      RawWindowMetalLayer  opaque=NO  z=0     <- Slint's scene
      CAMetalLayer         opaque=YES z=-1    <- the engine (our subview's hosted layer)
  NSTitlebarContainerView
```

## What was tried

### A1. Sibling below, in the frame view: works, but breaks the title bar

`[contentView.superview addSubview:ours positioned:NSWindowBelow relativeTo:contentView]`.
The superview is AppKit's private `NSThemeFrame`. Kept as `--overlay-mode=below-sibling`.

- Compositing is correct: surface visible, panel and strip above it. This is the variant that
  ran once on the built-in XDR display: `extended_range:true`, `edr_current_max` 16.0,
  engine 117.6 fps on the 120 Hz panel with Slint animating.
- **Title bar is damaged on macOS 27**: the title text is laid out at x = 0, on top of the
  traffic lights (seen in every capture of this mode, active or inactive window, with or
  without restoring the window background). In this mode the frame view's
  `NSVisualEffectView` and scroll-pocket backdrop view, present otherwise, were missing from
  the subview list, so inserting a foreign view into `NSThemeFrame` evidently disturbs AppKit's
  own setup. Not investigated further. Capture: `build/spike-results/slint-below-clear-window.png`
  (A1 with `--clear-window`).
- Needs coordinate conversion into the frame view (unflipped, includes the title bar).

### A2. Re-parenting into a container: not possible

winit 0.30 does `Retained::cast(self.window().contentView().unwrap())` to its own `WinitView`
class without checking (`window_delegate.rs`, `fn view`). Replacing the content view with a
container of ours would be undefined behaviour inside winit. Not attempted.

### A3. Subview of the content view, layer ordered below with zPosition: **final**

`contentView.addSubview(ourView)`, then `ourLayer.zPosition = -1`.

- A subview's layer becomes a sibling of Slint's `RawWindowMetalLayer` under the content
  view's backing layer. AppKit appends it, so by order it would be on top; a negative
  `zPosition` makes Core Animation draw it first. Our view is layer-hosting, so its layer's
  properties are ours to set.
- Title bar, traffic lights, rounded window corners: all normal in the capture.
- Our view's coordinates are Slint's logical coordinates one to one (the content view is
  flipped), no conversion.

### B. Something in Slint itself: nothing found

Searched `i-slint-core`, `i-slint-backend-winit`, `i-slint-renderer-skia` and the `slint` crate.
There is no native-view embedding, underlay layer or subsurface concept. What exists:

- `Window::set_rendering_notifier(BeforeRendering)`: draw under the scene, but into Slint's
  own 8-bit surface, and only with a graphics API Slint hands over (OpenGL, or wgpu with an
  `unstable-wgpu-*` feature).
- Importing a wgpu texture as an `Image` (8-bit, `unstable-wgpu-*`).

Neither gives a separate 10-bit/float layer.

### C. Our view above Slint: implemented as a flag

`--overlay-mode=above`: a plain `mac::make_metal_view` subview on top; Slint keeps an opaque
window. Chrome cannot overlap the surface (the panel and strip are hidden under it) and AppKit
hit-tests our view first (`"hit_surface":"NSView"`). Only useful as a comparison measurement.

## Workarounds, unsafe and unstable steps in the final program

1. **`unstable-winit-030`** (exempt from semver): `WinitWindowAccessor::winit_window().await`
   to get the window once it exists, and `on_winit_window_event` to see `Resized` /
   `ScaleFactorChanged`. The `Arc<Window>` from `winit_window()` must be dropped again; Slint
   keeps a hidden window on screen while one is alive.
2. **Raw pointer cast** of `RawWindowHandle::AppKit.ns_view` to `NSView` (same as host-bare).
3. **Transparent Slint window** (`background: transparent`) to get a non-opaque Slint layer.
   Side effect: the NSWindow becomes non-opaque with a clear background. Since our layer sits
   above the window background, the program sets `backgroundColor = windowBackgroundColor`
   and `opaque = YES` again right after attaching (skip with `--clear-window`). Slint would
   only undo that if the background brush later changed between opaque and non-opaque.
4. **`zPosition = -1`** on our layer. This relies on an implementation detail three crates
   deep: that Slint's scene is a *sublayer* at z = 0 rather than the view's own layer. The
   program checks it and reports `slint_layer` / `slint_layer_opaque`; it warns on stderr if
   no such sublayer exists.
5. **Custom `NSView` subclass** (`HostSlintSurfaceView`, `define_class!`) whose `hitTest:`
   returns nil, so clicks, scrolling and cursor updates over the surface reach winit's view and
   therefore Slint. `mac::make_metal_view` cannot choose the view class, so
   `make_passthrough_metal_view` in `main.rs` repeats it with the subclass and builds a
   `MetalView` from the public fields. **Engine gap:** a `make_metal_view` variant taking a
   view class (or a `hit_test_transparent` option) would remove the duplicate.
6. **Counting Slint frames** needed a hack (`frame_count.rs`):
   - `set_rendering_notifier` is accepted but never called with Skia, because the wgpu
     surface only implements `with_graphics_api` under `unstable-wgpu-30`. It does fire with
     FemtoVG.
   - winit `RedrawRequested` never arrives (display-link drawing, see above).
   - So `-[CAMetalLayer nextDrawable]` is wrapped (`method_setImplementation`) and calls are
     counted for every layer except the engine's. Reported as `chrome_fps` with
     `chrome_fps_source` = `metal_drawables` (or `rendering_notifier` with FemtoVG).
     Measurement only; a product would not ship this.
7. The shared `BenchArgs::parse` prints `ignoring unknown argument` for this host's own
   flags (`--overlay-mode=...`, `--renderer=...`, `--clear-window`, `--resize-test`). Harmless.

## Geometry and resizing

- The `.slint` file exposes the centre area's `absolute-position` and size as `out`
  properties, with `changed` callbacks that call into Rust, which sets our view's frame and
  calls `probe.resize` when the pixel size differs.
- Our view also has a width+height autoresizing mask, so AppKit resizes it in the same pass as
  the window. With `--resize-test` (a programmatic `setFrame` during warm-up) the view was
  already at the right frame when Slint's callback arrived, and the engine ended at the new
  pixel size (`surface_px` 1180x824 -> 940x664; capture `build/spike-results/slint-resized.png`).
- Slint's `changed` callbacks are deferred to the next event-loop turn. For a layout that is
  not fixed-margin (a collapsible sidebar, say) the surface would trail Slint's chrome by one
  turn while the layout animates.
- At start-up Slint first reports the geometry for its preferred size (window 900 high
  including what becomes the title bar) and corrects it after the first `Resized`.

## What does not work, and limits

- **FemtoVG (OpenGL) renderer: chrome over the surface is lost.** FemtoVG draws into the
  content view's own `_NSOpenGLViewBackingLayer`; a subview's layer is always above its
  parent's own content, whatever its zPosition. Toolbar and sidebar show, panel and status
  strip do not (`build/spike-results/slint-femtovg.png`). A1 might work there; not tried.
  The approach is tied to Slint's Skia renderer.
- **No backdrop effects.** Slint cannot sample our layer, so a popover cannot blur or tint the
  photo under it (no vibrancy). It can only alpha-blend. Blur-behind would have to come from
  the engine or from an AppKit effect view placed between the two layers.
- **SDR chrome over HDR pixels.** Slint's layer is 8-bit SDR. A translucent panel over
  highlights above 1.0 lets them through brighter than the panel's own white text. Not looked
  at on an HDR display.
- **Two independent swapchains.** Slint presents from the main thread, the engine from its
  own. Nothing synchronises them, so during a resize or layout change the two can be a frame
  apart.
- **Full-window blend.** Slint's non-opaque layer covers the whole content area, so the window
  server alpha-blends the full window every time either layer presents.
- **Discipline in the UI code.** Anything opaque Slint draws over the centre hides the
  surface; the centre area and the window background must stay transparent.
- Our view is outside Slint's accessibility tree and never becomes first responder.

## Not verified

- `--no-surface` reports `"mode":"none"` and Slint's layer as opaque, as intended; it was run
  but its window was only captured once, before the frame counter existed
  (`build/spike-results/slint-nosurface.png`).

- **HDR with the final placement.** After the first run the built-in XDR display was no longer
  in `NSScreen.screens` (only the 60 Hz SDR DELL UP3216Q), so every run of the final A3
  variant was SDR at 60 Hz. The EDR result above is from A1. The layer configuration is the
  same, but A3 on an HDR panel, and at 120 Hz, is untested.
- **Real input.** Only `hitTest:` was checked (`"hit_surface":"WinitView"`). No real click,
  scroll, drag or hover was sent; the panel has a click counter and hover colour for a manual
  check.
- **Live resize by dragging**, full screen, moving between displays of different scale,
  occlusion/minimise, several windows.
- Window shadow (the capture excludes it) and how the window looks with `--clear-window`
  beyond one capture.
- Long runs. All runs were 2 to 4 seconds with other test windows open.

## Numbers seen (not final; other agents' windows were running)

| run | screen | engine fps | interval p99 ms | chrome_fps |
|---|---|---|---|---|
| A3 below, animated chrome | DELL 60 Hz | 59.6 | 20.9 | 59.8 |
| A3 below, still chrome | DELL 60 Hz | 59.8 | 17.4 | 0.0 |
| C above, animated | DELL 60 Hz | 59.5 | 20.5 | 60.2 |
| A3 below, FemtoVG, animated | DELL 60 Hz | 59.9 | 18.4 | 60.2 |
| A1 below-sibling, animated | built-in 120 Hz, EDR 16.0 | 117.6 | 15.3 | not counted yet |
| `--no-surface`, animated | DELL 60 Hz | n/a | n/a | 59.8 |

With still chrome Slint draws nothing at all (`chrome_fps` 0): the display link pauses when
there is no animation, so the idle cost is only the window server's blend.

## Command lines

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cd spikes/surface-host
cargo build --release -p host-slint
B=../../build/spike-target/release/host-slint
$B --seconds 12 --warmup 3                         # below, HDR surface, animated chrome
$B --seconds 12 --warmup 3 --still-chrome
$B --seconds 12 --warmup 3 --sdr-surface
$B --seconds 12 --warmup 3 --no-surface            # Slint alone
$B --seconds 12 --warmup 3 --overlay-mode=above    # fallback C
$B --seconds 12 --warmup 3 --overlay-mode=below-sibling   # A1, broken title bar
$B --seconds 4 --warmup 2 --renderer=femtovg       # shows the FemtoVG failure
PROBE_DEBUG=1 $B --seconds 4 --warmup 2 --resize-test
```

`window_number N` is printed to stderr as soon as the window exists.

## Windows and Linux, from the source only (nothing built or run)

The macOS trick needs two things: the toolkit's scene in its own alpha-capable compositor
layer, and a way to put a second layer under it in the same window. Whether each platform
offers that:

**Windows**

- Slint's Skia renderer uses wgpu on DX12 and forces
  `Dx12SwapchainKind::DxgiFromVisual` (`i-slint-core/graphics/wgpu_30.rs`: "a composition
  swapchain is the only kind that supports transparency"). wgpu-hal (`dx12/dcomp.rs`) creates
  its own DirectComposition device, `CreateTargetForHwnd(hwnd, topmost = false)`, and sets one
  root visual holding Slint's swapchain. So Slint's scene is an alpha-capable DComp visual.
- The alpha mode cannot be changed after creation there (`set_transparent` returns early on
  DX12), so the window must start with a transparent background.
- A **child HWND** for our surface is the wrong direction: a non-topmost DComp target is
  composited *behind* child windows (this is from Microsoft's description of
  `CreateTargetForHwnd`, recalled, not from the crates), so a child HWND lands above Slint
  (approach C, the classic airspace problem).
- What is under the DComp tree is the window's own surface. Slint's comment in
  `winitwindowadapter.rs` says so directly: "GDI, OpenGL, and software rendering present into
  the redirection bitmap, and DirectComposition visuals are composited on top of it." The
  candidate for "below" is therefore a second, ordinary flip-model swapchain created by the
  engine on the *same top-level HWND* (scRGB FP16 for HDR), with Slint's transparent visual
  over it. Slint already subclasses the window to paint the redirection bitmap black on
  `WM_ERASEBKGND` when it presents with alpha, which may fight with that. Untested; this is
  the first thing to try.
- Putting our visual into wgpu's visual tree under Slint's would be cleanest, but the DComp
  device and root visual are private to wgpu-hal; Slint exposes neither.

**Linux, Wayland**

- The protocol has the exact primitive: a `wl_subsurface` of Slint's toplevel `wl_surface`,
  `place_below(parent)`, set desynchronised so the engine presents on its own. winit's
  raw-window-handle gives the `wl_surface` and `wl_display`, so the engine can create it on
  the same connection. Slint/winit expose nothing for it; it would be raw protocol work
  beside them, like the AppKit calls here.
- Slint's surface needs alpha: with a transparent background Slint asks for it (Vulkan through
  wgpu first in the Skia renderer, else an EGL config with alpha in `opengl_surface.rs` /
  `femtovg/glcontext.rs`, which falls back to an opaque config if the system has none).
- HDR for the subsurface depends on the compositor's colour-management protocol and on wgpu's
  Vulkan surface formats there; outside what Slint's source can answer.

**Linux, X11**

- No subsurfaces. A child window is always above the parent's own drawing, so only approach C,
  or two stacked top-level windows, would work. X11 has no HDR path anyway, so Slint's 8-bit
  `Image` route would be the pragmatic choice there.

**General**

- The approach depends on which renderer Slint picks. On macOS only Skia qualifies (shown
  above). Each platform's default has to be pinned with `BackendSelector::renderer_name` and
  re-checked on every Slint upgrade, since the layer arrangement is not API.
