# host-gpui: the engine's surface beneath GPUI chrome

Written 2026-12-12. All runs were on macOS 27.2, Apple M2 Max, on a 60 Hz
1x external display (DELL UP3216Q), while another agent ran its own benchmark
windows. Treat every timing below as provisional.

## Verdict

It works on macOS. GPUI's `NativeView` shows our `CAMetalLayer`-backed `NSView`
beneath GPUI's content, and GPUI elements painted after it (a rounded, partly
transparent panel with text, and a status strip) draw over the image. The
engine keeps presenting from its own thread at the display's rate whether GPUI
redraws every frame or not at all.

Screenshots of the window alone:

- `build/spike-results/gpui-window.png` — surface, animated chrome
- `build/spike-results/gpui-window-no-surface.png` — `--no-surface`

It does not work on any other platform with GPUI 0.3.0 as published (see
"Windows and Linux").

## Versions

- `gpui` 0.3.0 and `gpui_platform` 0.3.0 from crates.io (the standalone
  `zed-industries/gpui` release), pinned with `=0.3.0`.
- `gpui_platform` needs `features = ["font-kit"]`. Without it the macOS backend
  has no text system and draws no text at all; it says so only through `log`.
- `raw-window-handle` 0.6, `log` 0.4, `objc2` 0.6, `objc2-app-kit` 0.3.
- Rust 1.100.1. The first release build of the GPUI tree took about a minute.

## Running it

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cd spikes/surface-host
cargo build --release -p host-gpui
../../build/spike-target/release/host-gpui --seconds 12 --warmup 3
../../build/spike-target/release/host-gpui --still-chrome       # GPUI idle, engine alone
../../build/spike-target/release/host-gpui --no-surface         # GPUI alone
../../build/spike-target/release/host-gpui --sdr-surface --screen sdr
```

The window number is printed to stderr as `window_number N` as soon as the
window is placed. Two environment variables add checks:

- `PROBE_DEBUG=1` prints the layer state four times a second, the AppKit hit
  tests, and at the end the wait of every GPUI frame since launch.
- `HOST_GPUI_RESIZE_TEST=1` shrinks the window by 240 x 130 pt once recording
  starts, to check that the engine follows.

## How GPUI does it (from the 0.3.0 source)

`gpui/src/window/native_view.rs`, `gpui_platform_macos/src/window/native_views.rs`,
`gpui_platform_apple/src/metal_renderer.rs`.

- `unsafe NativeView::new(NonNull<c_void>, &mut Window, &mut App)` retains the
  `NSView`, puts it in a clipping container view of GPUI's own
  (`GPUINativeViewContainer`), and adds that container to the window's content
  view *below* GPUI's own Metal-backed view.
- The handle is an element. Where it is painted, the scene gets a
  `PaintNativeView` primitive. The Metal renderer draws it with a pipeline
  that has blending off and writes `(0, 0, 0, 0)`: a hole in GPUI's layer.
  Elements painted later blend over the hole and leave premultiplied alpha, so
  Core Animation composites them over our layer correctly. Partial
  transparency works (seen in the screenshot).
- While any native view shows, GPUI sets its own `CAMetalLayer` non-opaque
  (`gpui_layer_opaque: false` in the result). GPUI's layer is `BGRA8Unorm`.
- After drawing a scene GPUI sets the container's and the view's frames from
  the element's bounds, snapped to device pixels, and hides the container when
  the element is not painted.
- The view is treated as opaque. Element opacity and transforms do not apply
  to it.

## What the host does

1. Opens the window and returns from GPUI's start-up closure.
2. In a task spawned on the main thread, outside any GPUI update: gets GPUI's
   `NSView` through `raw-window-handle`, takes its `NSWindow`, and calls
   `mac::place_window`.
3. Makes the `MetalView`, attaches it with `NativeView::new` inside a window
   update, calls `sync_scale`, creates the `Probe` on the layer and starts it.
4. Paints the handle first in the centre area, then the chrome over it.
5. A `canvas` element is the per-frame hook. Its paint callback calls
   `cx.defer`, which runs at the end of the update in which GPUI draws and
   presents the frame. By then GPUI has set the `NSView`'s frame, so the hook
   reads `MetalView::pixel_size()` and calls `Probe::resize` when it changed.
   The four-times-a-second bench tick does the same check as a fallback.
6. With animated chrome (the default; `--still-chrome` turns it off), `render`
   calls `window.request_animation_frame()`, so GPUI redraws on every
   display-link tick.

## Workarounds and unsafe steps

- **AppKit calls must run outside a GPUI update.** `setFrame:display:` makes
  AppKit call GPUI's resize callback at once, which borrows the app
  (`RefCell::borrow_mut`, a panic if it is already borrowed). The same goes
  for `hitTest:`, which GPUI's view answers by asking the app. The body of a
  `cx.spawn` task, between `update` calls, is on the main thread with the app
  unborrowed, so window placement and the hit tests live there.
- **`NativeView::new` is `unsafe`.** The view must be a live `NSView` in no
  hierarchy; afterwards GPUI owns its frame, hidden state and superview. The
  host never touches those again. It only reads the bounds.
- **`Probe::new_on_metal_layer` is `unsafe`** as in every host. The
  `MetalView` and the `Probe` are kept together until the process exits.
- **GPUI's `NSView` and `NSWindow` come through `raw-window-handle`**
  (`HasWindowHandle for Window`). `Window` also has an inherent
  `window_handle` returning something else, so the trait must be named.
- **`inactive_frame_interval: None`.** GPUI caps a window that is not the
  active one at about 30 fps. The host lifts the cap so a run that is not
  frontmost still measures the full rate. `window_active` is in the result.
  Low Power Mode has its own 30 fps cap, left on.
- **A logger.** GPUI reports a missing text system or a drawable it could not
  get only through `log`. The host prints warnings and errors to stderr.
- **Layout detail.** An `absolute()` child needs `inset_0()`; with only
  `size_full()` it is laid out after its in-flow siblings.
- No private API, no method swizzling, no patch to GPUI or the engine.
- Adding GPUI to the workspace changed the shared `Cargo.lock` (cargo did
  this, I did not edit it) and made cargo rebuild `objc2-app-kit` with more
  features for every member.

The engine needed nothing new.

## What the runs showed

Short runs (`--seconds 4 --warmup 2`), shared machine, 60 Hz display.

- Engine with animated GPUI chrome over it: 59.0 to 59.5 fps, interval p50
  16.67 ms, p99 20 to 25 ms.
- GPUI chrome: 59.0 to 60.0 fps (`chrome_fps`).
- `--still-chrome` (one run, with the test resize): GPUI drew three frames at
  start-up and one for the resize, none otherwise; the engine ran at 59.7 fps.
  The engine does not need GPUI to redraw.
- `--no-surface`: GPUI 60.0 fps, `chrome_cpu_ms` p50 0.8 ms.
- Resize: with `HOST_GPUI_RESIZE_TEST=1` the surface went from 1180 x 824 to
  940 x 694 px and the layer's drawable size followed on the next tick shown.

Extra result fields:

- `chrome_fps`, `chrome_frames`, `chrome_interval_ms` — GPUI frames drawn while
  recording, counted in the per-frame hook after present.
- `chrome_cpu_ms` — main-thread time from `render` to the return of GPUI's
  present call.
- `chrome_tail_ms` — the part of that after the hook was painted: the rest of
  paint, Metal encoding, and the wait for a drawable.
- `window_number`, `window_active`, `gpui_layer_opaque`, `surface_resizes`,
  `gpui_version`.
- `hit_bare_surface`, `hit_panel`, `hit_status_strip`, `hit_sidebar` — see
  "Mouse and keyboard".

### Open: GPUI's main thread sometimes waits a whole frame for a drawable

GPUI draws on the main thread and takes its drawable with a blocking
`-[CAMetalLayer nextDrawable]` (three drawables at most).

In six runs with the surface and animated chrome:

- two had `chrome_cpu_ms` p50 of about 16.5 ms; in the one where the tail was
  measured it was 16.2 ms of that. The main thread spent nearly every frame
  waiting;
- one had the wait in 33 of 354 frames, in three short bursts;
- one had two slow frames (9 and 21 ms);
- two had none (p50 about 1 ms, max 2 to 4.5 ms). One of those two was the
  build without a text system.

A stack sample of the run with two slow frames put the main thread's waits in
`nextDrawable` under GPUI's draw (47 of 1269 samples). The one `--no-surface`
run showed no wait (tail max 0.8 ms). Frame rate stayed at 59 to 60 fps in
every case; what suffers is main-thread time, so input handling.

I did not establish the cause. The candidates are load from the other agent's
windows and the screen captures, or GPUI's layer being non-opaque while a
native view shows. One `--no-surface` run is not enough to tell them apart.
This needs repeated runs on a quiet machine before a decision rests on it.

## Mouse and keyboard

Checked with AppKit's own `hitTest:` on the window's frame view, at points
taken from the last GPUI frame. No events were sent.

| Point | View AppKit would deliver a press to |
|---|---|
| bare surface | our `NSView` |
| the panel, which calls `.occlude()` | GPUI's view |
| the status strip, which does not block the mouse | our `NSView` |
| the sidebar | GPUI's view |

So the mouse over the uncovered surface goes to the `NSView`, not to GPUI.
From the source and its documentation, not tested here:

- An element behind the view gets no mouse moves while the pointer is over it.
- An element over the view that does not block the mouse is told of a press
  before the view is, but gets no moves or scrolling there.
- To handle pan, zoom and scroll in GPUI, cover the surface with an element
  that calls `.occlude()`. Our plain `NSView` handles no events, so today a
  drag on the surface does nothing.
- A click on the view focuses the handle's `FocusHandle` and gives the view
  keyboard input; keys it does not use come back to GPUI's key bindings.
  `reserve_action` keeps chosen bindings ahead of the view.

## Not verified

- **HDR.** `--screen hdr` chose a display whose potential headroom was 1.0, so
  no run had EDR headroom. The engine got `Rgba16Float` / extended linear sRGB
  under GPUI, but whether highlights stay above SDR white beneath GPUI's
  non-opaque 8-bit layer was not seen.
- 120 Hz and a 2x display. Every run was 60 Hz at 1x.
- Live resize by dragging. During a live resize GPUI draws inside AppKit's
  transaction (`presentsWithTransaction`), while the engine presents on its
  own thread. Expect the surface to trail the hole by a frame or two; GPUI
  fills the gap with the window background colour, which
  `NativeView::set_background` sets (black by default).
- Real mouse and key events, focus, and VoiceOver.
- Moving the window between displays of different scale.
- Several native views, or one inside a scrolling or clipped container.
- Text drawn directly over the surface with no backing fill.

## Windows and Linux

Read from the 0.3.0 source. Nothing was built or run.

**`NativeView` is macOS only.** `PlatformWindow::attach_native_view` has a
default that returns `None`, and only `gpui_platform_macos` overrides it.
`NativeView::new` returns an error elsewhere. The Direct3D 11 renderer and the
wgpu renderer both skip the `NativeViews` batch, so no hole is cut either.

There is no cross-platform element for an app-owned GPU texture. `paint_surface`
exists on macOS and iOS only and takes a `CVPixelBuffer` that must be 8-bit
NV12, which rules it out for HDR stills. Elsewhere an image reaches GPUI as
CPU pixels (`RenderImage`).

**Windows** (`gpui_platform_windows`, `gpui_renderer_d3d11`):

- GPUI presents through DirectComposition: a premultiplied-alpha swap chain
  made with `CreateSwapChainForComposition`, set as the content of one visual,
  on a window with `WS_EX_NOREDIRECTIONBITMAP`.
  `GPUI_DISABLE_DIRECT_COMPOSITION` switches to a plain HWND swap chain.
- The target is made with `CreateTargetForHwnd(hwnd, false)`. `false` puts the
  visual tree *behind* the window's child windows. A child `HWND` carrying our
  swap chain would therefore sit above GPUI's content: chrome around the
  surface, none over it. That is the wrong order.
- The `HWND` is available through `raw-window-handle`. The composition device,
  target and visual are private to the renderer.
- The same design as macOS looks feasible with a patch to GPUI: implement
  `attach_native_view` for a visual or swap chain inserted below GPUI's visual
  in the same tree, and cut the hole in the renderer. Without a patch I see no
  way to get GPUI content over our surface in one window.

**Linux** (`gpui_platform_linux`, `gpui_renderer_wgpu`):

- GPUI renders with its own wgpu device, on wgpu 31.0.1, the version the
  engine uses. `WgpuContext` in `gpui_renderer_wgpu` has public `device` and
  `queue` fields, but I found no way to reach it from `gpui::Window` or `App`,
  and the scene has no primitive that takes a wgpu texture. Sharing a texture
  with GPUI would need a patch.
- Wayland: the `wl_surface` is available through `raw-window-handle`, and GPUI
  supports a transparent window background with premultiplied alpha. An
  app-owned `wl_subsurface` placed below GPUI's surface is the equivalent of
  the macOS arrangement. GPUI has no subsurface code, so the host would create
  and position it itself, and would get the hole by leaving the area unpainted
  in a transparent window rather than through `NativeView`. Input would go to
  GPUI's surface, which is the better default for us.
- X11: a child window always draws above its parent's content, and there are
  no subsurfaces. I see no way to put GPUI chrome over our surface in one X11
  window. The fallbacks are chrome only around the surface, or overlays as
  separate windows.

In short: on macOS GPUI gives this as a supported, documented API. On Windows
it needs a GPUI patch. On Wayland it needs our own subsurface code against
GPUI's raw handle. On X11 it is not available.
