# 01 — UI framework and app shell

Researched 2026-12-12. Versions and dates were read from crates.io, GitHub and project changelogs on that day unless a line says "from memory, unverified". Nothing was built or measured; every performance statement about a framework is a reading of its source or docs, not a benchmark.

## Requirements

What the Swift app does today (145 files, about 63,000 lines in `App/Mirume`) and the rewrite must keep:

- **Grid.** `NSCollectionView` with layer-backed cells, 300k items, stable IDs, date section headers, a date timeline scroller, pinch-to-column-count snapping, scroll anchoring across reloads, prefetch with real cancellation, click/shift/cmd/marquee selection, keyboard navigation, rating keys on the selection. Decode and upload never happen on the main thread.
- **Viewer and develop canvas.** A GPU surface the app owns (Metal today): zoom/pan, EDR/HDR, the LOG shader, live edit preview, video frames in the same surface, mask overlays and brush painting, with chrome on top (status strip, filmstrip, floating inspector, glass buttons).
- **Inspector.** Around 25 edit panels: sliders, curves, colour wheels, histogram, LUT browser, layer and mask outline, history.
- **Shell.** Sidebar tree with counts and badges, AppKit toolbar with menu items and search field, Obsidian-style tabs and split panes with drag-to-split, multiple windows, session restore (`v4.workspace-layout`).
- **Platform integration.** Native menu bar and key equivalents, file dialogs, drop from Finder, drag real file URLs out to Resolve/Finder, context menus, tooltips, dark/light, mixed DPI, IME, VoiceOver labels, English and German, Liquid Glass sidebar and toolbar.
- **Not built yet but planned.** PureRef-like infinite canvas, slideshow.

The pattern matters more than the list: the three hot surfaces (grid, viewer, canvas) are already hand-built on `CALayer`/Metal, not on toolkit widgets. The toolkit supplies the chrome around them. The Rust choice should be judged the same way.

## Candidates

| Candidate | Version seen (date) | Desktop / mobile | Renderer; app-owned GPU content | Virtual lists | Menus · drag-out · a11y · IME | Licence | Fit |
|---|---|---|---|---|---|---|---|
| **GPUI** + GPUI Kit (`gpui-component`) | gpui 0.3.0 (2026-12-09); gpui-component 0.13.0 (2026-12-07) | mac, Win, Linux, web; iOS experimental; no Android | Metal / D3D11 / wgpu 31 (Linux, web). `NativeView` hosts an app `NSView` beneath GPUI content: macOS only. No external-texture API | `uniform_list`, `list`; Kit tables "hundreds of thousands of rows" | native mac menu bar · file drag-out mac/Wayland (Windows unreleased) · AccessKit · yes | Apache-2.0 | **Primary** |
| **Slint** | 1.19.1 (2026-11-24) | mac, Win, Linux, web, iOS, Android | Skia / FemtoVG / software. Shares the app's wgpu 30 device; `wgpu::Texture` → `Image`; underlay via rendering notifier | `ListView` only | native menu bar (muda) · in-window DnD, OS drag-out only verified on Qt backend · AccessKit · yes | GPLv3, or royalty-free with attribution, or paid | **Fallback** |
| egui / eframe | 0.38.0 (2026-12-01) | all + web | wgpu 30; paint callbacks and native textures; app can own surface | manual (`show_rows`) | none · none · AccessKit · improved in 0.35 | MIT/Apache | Tooling look |
| iced | 0.14.0 (2025-12-07); master 0.15-dev | mac, Win, Linux, web | wgpu 27 (master 30); `shader` widget | partial | none · none · no AccessKit dependency on master · 0.14 | MIT | No a11y, slow releases |
| Xilem / Masonry | 0.5.0 (2026-12-03) | desktop, Android | Vello on wgpu 30 | virtual scroll widget | none · none · AccessKit · yes | Apache-2.0 | "Experimental" |
| Floem | 0.2.0 (2024-11-14); main active | desktop | vger/Vello/Skia, wgpu 27 | `virtual_list` | muda · none · none · partial | MIT | No release in two years |
| Makepad | makepad-widgets 1.0.0 (2025-05-13) | all + web | own renderer and shader DSL; no wgpu | yes | none · none · none · weak | MIT/Apache | Closed world |
| Freya | 0.5.4 (2026-11-22) | desktop, Android | Skia | `VirtualScrollView` | none · none · AccessKit · yes | MIT | Young |
| Dioxus Native (Blitz) | dioxus 0.7.12 (GitHub, 2026-12-10; crates.io showed 0.7.10); blitz 0.3.0-beta.7 | desktop, mobile | Vello on wgpu; wgpu-texture example | DOM-style | muda · none · AccessKit · partial | MIT/Apache | "Beta" |
| Tauri v2 / Dioxus desktop | tauri 2.13.0 (2026-11-28); wry 0.58.2 | all | system webview; native surface only under a transparent webview | JS | muda · plugin · web · web | MIT/Apache | Breaks speed |
| Qt 6 via cxx-qt | cxx-qt 0.10.0 (2026-08-24); Qt 6.11.0 (2026-03-23) | all | QRhi; `QQuickRhiItem`, native texture wrap in C++ | `TableView` | all native | LGPLv3 or paid | Heavy, C++ glue |
| Rust core + native UI ×3 | uniffi 0.33.0, swift-bridge 0.1.59, gtk4 0.11.5, libadwaita 0.9.2 | each OS its own | platform's own; full control | platform's own | all native | permissive | Three UIs |
| Custom shell (winit + wgpu) | winit 0.30.13 stable, 0.31.0-beta.5; wgpu 31.0.1 (2026-12-05) | all | yours | yours | muda 0.22.2 · `drag` 2.1.1 · AccessKit 0.25.2 · winit | permissive | You write a toolkit |

Versions, renderers and wgpu pins in the table are verified. The integration cells for Floem, Makepad, Freya and Dioxus Native, and the absence of a tree widget and of OS drag-out on Slint's winit backend, are from memory or from not finding it, unverified. GPUI's Windows file drag-out is merged on `main` but not in 0.3.0 (checked in the published crate).

**GPUI.** Now a standalone repository (`zed-industries/gpui`, 5.7k stars, pushed today) with its own docs, release notes and website; it states it is "pre-1.0" and that "releases can include breaking API changes". It ships Zed (v1.32.0, 2026-12-09) and Longbridge Pro. It draws with Metal on macOS, Direct3D 11 on Windows and wgpu 31.0.1 on Linux and the web, uses CoreText and DirectWrite for text, and has AccessKit, IME (`InputHandler`), native macOS menus and window tabs (`tabbing_identifier`), native file dialogs, `PinchEvent`, and blurred/Mica window backgrounds in 0.3.0. GPUI Kit adds 75+ components including a dock with "draggable tabs, nested splits, and edge docks — all serializable", tree, sidebar, slider, colour picker, virtual list and table. Two verified gaps: `paint_image` inserts pixels into the sprite atlas synchronously during paint, so thumbnails drawn as GPUI images upload on the main thread; and `NativeView` — "composited beneath the window's GPUI content… elements painted after it cover it" — is macOS-only (Windows is community PR #407, opened 2026-12-11, unreviewed; Linux has nothing; external textures are open issue #14).

**Slint.** Steady cadence (five minor releases in 2026). The only candidate with a documented, cross-platform way to put app-rendered wgpu textures inside the UI tree on a shared device today. Weak spots for this app: no dock or tree widget that I could find, list virtualization only for vertical lists, the wgpu features carry an `unstable-` prefix and lag (30, not 31), the swapchain is Slint's so no HDR through it, and its desktop-product record is thin next to Zed. The royalty-free licence allows a paid proprietary desktop app if the `AboutSlint` widget or a web badge is shown.

**egui.** The best GPU integration (you can own the device, surface and frame, and 0.38 adds `EmbeddedView` for native views). 0.37 brought system fonts, colour emoji and rubber-band kinetic scrolling. It still redraws and re-lays-out the whole UI every frame and has no native menus or drag-out. A calm Mac-like shell is possible but against the grain; it is the right tool for an internal debug overlay.

**iced.** One release a year, on a forked winit, no accessibility dependency on master. COSMIC ships on a fork (from memory, unverified). Not a base for a commercial Mac-first product.

**Xilem/Masonry, Floem, Freya, Dioxus Native.** All active, all self-described experimental, beta or pre-release, none with a shipped product of this class. Revisit in a year.

**Makepad.** Fast, but a closed world: own shader language, no AccessKit, IME long weak (2025 maintainer statement; a 2.0 exists per third-party pages, unverified). The engine could not share a device with it.

**Tauri / webview.** Breaks the speed promise structurally: thumbnails and frames cross an IPC or URL boundary into a browser image pipeline the app does not control, a native GPU surface can only sit under a transparent webview, WebKitGTK has documented GPU-driver failures, and there is no HDR control. Good for settings-style apps, wrong for a 120 Hz grid.

**Qt via cxx-qt.** The only mature all-native option in one codebase, and what Resolve uses (from memory). Costs: QML plus C++ glue for every custom GPU item, LGPL dynamic-link obligations or a commercial licence, 40–80 MB of libraries (from memory, unverified), and Rust becomes the guest language.

**Rust core + native UI per platform.** The only way to get real Liquid Glass, `NSToolbar` and WinUI controls. It is also three shells of roughly the current app's size, and WinUI 3 has no maintained Rust binding (from memory, unverified). It contradicts the decision to rewrite as one Rust app; keep it as the escape hatch for macOS only.

**Custom winit + wgpu shell.** Total control and one device. But text fields, IME, focus, accessibility trees, menus, popovers and docking are a toolkit's worth of work before the first slider.

Binary sizes were not measured for any candidate.

## Recommendation

**Primary: GPUI 0.3.x with GPUI Kit for the chrome, and the app's own wgpu renderer for the grid, viewer and canvas, hosted in the window as native surfaces (`NativeView` on macOS).**

**Fallback: Slint 1.19 on its winit backend, sharing one wgpu device with the engine, content imported as textures.**

The architectural rule that makes either workable: **the grid, viewer and canvas are framework-independent crates.** Each takes a surface (or texture) and a stream of input events and knows nothing about GPUI. The shell framework then owns only what toolkits are good at — sidebar, inspector, tabs, menus, dialogs, text — and can be replaced without touching the hot paths. The same crates can later sit inside a UIKit or Slint shell on iPadOS.

Against **speed**:

- GPUI is the only Rust toolkit with a shipped editor-class product running at 120 Hz. Its chrome will not be the bottleneck.
- The grid must not be GPUI widgets. Synchronous atlas upload in `paint_image` fails "uploaded off the main thread" by construction. A dedicated renderer (instanced quads over texture arrays, uploads from worker threads through `wgpu::Queue`) meets the 300k/120 Hz target on its own terms, and virtualization becomes arithmetic rather than a framework feature.
- On macOS the hosted `NSView` receives raw `NSEvent`s, so scroll momentum phases, magnify gestures and pressure arrive unfiltered; it can also sit inside a real `NSScrollView` for system rubber-banding and scrollers.
- Startup: GPUI opens a window quickly, but the 500 ms reopen is unmeasured and is a spike.

Against **clean**:

- GPUI's controls are drawn, not native — "inspired by macOS and Windows" in the Kit's own words. Text, menus, window chrome, IME, file dialogs and drags are native, which is where non-native toolkits usually give themselves away. Zed is the existence proof that this reads as a Mac app.
- What is lost on macOS: `NSToolbar` behaviour (press-and-drag menus, overflow, customisation), automatic Liquid Glass, and elastic overscroll in GPUI-drawn lists (no overscroll code in 0.3.0 outside the touch fling model). The sidebar and inspector will scroll with OS momentum but stop dead at the edge.
- The never-modify-source promise is unaffected by the UI choice, with one rule: drags out must carry the original file URL, never a promise or a copy (`FileDragPaths` does this).

Why not Slint first: it wins on GPU sharing but loses on the shell — no dock, no tree, thinner desktop record — and that is the larger body of work.

**Glass per platform.** macOS: a behind-window blur (`NSVisualEffectView`, which GPUI's `Blurred` background already uses) is realistic. True Liquid Glass over the grid would need an `NSGlassEffectView` hosted as a second native view above the grid's view; plausible because both are AppKit siblings, unproven. Windows 11: Mica or Acrylic through the DWM backdrop (GPUI exposes Mica variants). Linux: KDE has a blur protocol, GNOME has none — ship an opaque sidebar.

**Mobile.** GPUI has an experimental iOS backend (`gpui_platform_ios` 0.3.0; its gesture module says pinch recognition "is not implemented yet") and no Android. Slint supports both. Plan on a separate touch shell over the shared crates rather than porting the desktop one.

**Biggest risks.**

1. **App-owned surfaces off macOS.** Windows depends on an unreviewed PR or a carried patch; Linux needs either a patch to `gpui_renderer_wgpu` (issue #14: it "builds a `surfaces` pipeline but skips" it) or a subsurface. Expect to maintain a small GPUI fork.
2. **GPUI churn and lineage.** 0.2.2 → 0.3.0 took fourteen months with crate renames. GPUI Kit 0.13.0 depends on `gpui-pre =0.3.16` (a third-party snapshot "of zed@344bcda") or the `gpui-fast` fork, not on `gpui` 0.3.0, though its README says it pins the standalone release. I could not reconcile these; mixing them yields two incompatible `App` types.
3. **Two renderers, one frame.** Chrome and content present through separate layers. Resizing a split or animating a panel can show a one-frame mismatch unless presentation is synchronised.

## What must be native per platform

Written once behind a small `platform` crate, whatever the framework:

- **macOS** — `objc2` 0.6.5 (2026-10-05), `objc2-app-kit` 0.3.2, plus `objc2-quartz-core`, `objc2-metal`, `objc2-core-video`. The hosting `NSView` and its `CAMetalLayer` (`wantsExtendedDynamicRangeContent`, colour space, `CAMetalDisplayLink`); optional `NSScrollView` wrapper for native scroll physics; `NSGlassEffectView` experiments; Quick Look, Services, "Open With", Trash (`NSWorkspace.recycle`), volume mount/eject notifications, security-scoped bookmarks if ever sandboxed; Sparkle for updates.
- **Windows** — `windows` 0.101.0 (2026-11-30; GPUI itself pins `^0.62`, both can coexist). Child `HWND` or DirectComposition visual for the surface, DXGI HDR swapchain metadata, precision-touchpad pan/zoom with inertia (DirectManipulation), `IFileOperation` for Recycle Bin, shell drag source if PR #316's support is not enough, jump lists, WinSparkle or MSIX updates. Menus are drawn in-window by GPUI Kit, which is the Windows 11 convention anyway.
- **Linux** — Wayland subsurface or X11 child for the surface, xdg-desktop-portal for dialogs (GPUI uses it), client-side kinetic scrolling (the compositor sends none), `trash` spec, UDisks for cards. No global menu bar to honour.
- **Cross-platform crates** to use where GPUI has no answer: `accesskit` 0.25.2 with `accesskit_macos` 0.27.3 / `accesskit_windows` to expose grid items from the app's own surface (GPUI's tree cannot see inside a native view); `rfd` 0.18.0 and `muda` 0.22.2 only if the fallback is taken; `raw-window-handle` 0.6.2 as the seam between shell and engine.
- **Localisation** — `rust-i18n` 4.2.4 (GPUI Kit already depends on it and ships its own strings through it) for UI strings; `icu` 2.4.0 for locale-aware dates in section headers and number formatting. German needs no plural machinery beyond one/other.

## Constraints on other areas

- **Engine API.** Render into a `wgpu::Surface` created from a raw layer/window handle supplied by the shell, and equally into a `wgpu::Texture` (needed for the Slint fallback, export and tests). No GPUI types in the engine.
- **wgpu version.** GPUI does not use wgpu on macOS or Windows, so nothing is pinned there. On Linux `gpui_renderer_wgpu` 0.3.0 requires `wgpu ^31.0.1`; use 31.x in the engine to avoid linking two copies and to keep device sharing possible. The fallback pins **wgpu 30** (`unstable-wgpu-30`; egui 0.38, Vello 0.12.1 and Masonry 0.5 are also on 30). Keep wgpu calls behind a thin module so moving one major version is days of work.
- **No texture hand-off to the UI.** There is no way to give GPUI an external texture today. Anything the engine draws appears only in its own surface. Small previews inside chrome (layer thumbnails, LUT swatches, histogram) either go through GPUI's CPU image path — main-thread upload, keep them small — or get their own mini native view.
- **HDR.** Neither GPUI nor Slint renders HDR. HDR/EDR exists only in the engine's own surface; chrome over it is SDR composited by the OS. Under the Slint fallback the swapchain is Slint's, so an HDR viewer would still need a separate surface.
- **Video.** `gpui::surface()` accepts a `CVPixelBuffer` on macOS, but it bypasses the LOG shader and exists nowhere else — do not use it. Decoded frames must arrive as textures on the engine's device, and the engine surface needs its own display-linked present loop driven by the video clock, independent of GPUI's frame scheduling.
- **Text in surfaces.** Filenames, date headers, badges and canvas labels that scroll with content must be drawn by the engine (for example `parley` 0.14.0 plus a glyph atlas), not overlaid from GPUI, or they will lag the scroll by a frame.
- **Threading.** GPUI owns the main thread and brings its own executor; it is not Tokio. Database, ingest and decode should expose channel or callback APIs and not assume a runtime on the UI thread.
- **Build.** GPUI needs full Xcode (Metal compiler) on macOS and `fxc.exe` from the Windows SDK for release builds on Windows.

## Spikes

1. **Viewer surface on macOS.** GPUI window, `NativeView` hosting a `CAMetalLayer` driven by wgpu, a 45 MP image with pan/zoom, EDR on, a GPUI status strip and a popover overlapping the image. Pass: p99 frame time under 8.3 ms on a 120 Hz display; chrome and image never more than one frame apart while dragging a split divider; menu shortcuts work with focus in the surface.
2. **Grid at 300k.** Own wgpu grid renderer in a `NativeView`, synthetic 300k items, thumbnails uploaded from worker threads, flick-scroll for 60 s. Pass: no frame over 8.3 ms, under 2 ms of main-thread work per frame, first tiles visible within 1 s of launch. Run a GPUI `uniform_list` + `img` version beside it to record how far the simple path falls short.
3. **Surface on Windows and Linux.** Build PR #407 on Windows 11 with a wgpu child surface; on GNOME/Wayland and KDE try a patched `gpui_renderer_wgpu` drawing an app texture. Pass: the spike-1 scene runs at display rate on all three with chrome above the image. Fail on either OS triggers the fallback for that OS or for the project.
4. **Shell fidelity.** GPUI Kit dock with drag-to-split and JSON round-trip of the layout; sidebar tree with 10k rows; German dead keys and a CJK IME in a text field; VoiceOver walking the sidebar; 500 files dragged to Finder and to DaVinci Resolve as real URLs; two windows on displays of different scale. Pass: every item works; confirm with `cargo tree -d` that exactly one GPUI is linked.
5. **Reopen time.** Launch to first presented grid frame against a 300k-row library. Pass: 500 ms or less on the reference Mac.
6. **Fallback probe, two days.** Slint 1.19 with a shared wgpu 30 device, the grid renderer's texture shown as an `Image`, forty sliders bound to a dummy edit. Pass: 120 Hz on macOS and Windows, one device, file drop in and drag out working on the winit backend.

## Sources

- crates.io API, per crate: `https://crates.io/api/v1/crates/<name>` and `/<version>/dependencies` (gpui, gpui_platform_*, gpui_renderer_wgpu, gpui-component, gpui-kit, gpui-pre, gpui-fast, slint, i-slint-backend-winit, egui, eframe, egui-wgpu, iced, iced_wgpu, xilem, masonry_winit, vello, floem, makepad-widgets, freya, dioxus, dioxus-native, blitz, tauri, wry, winit, wgpu, cxx-qt, uniffi, swift-bridge, gtk4, libadwaita, objc2, objc2-app-kit, windows, accesskit, accesskit_macos, muda, rfd, drag, rust-i18n, icu, parley, raw-window-handle)
- https://github.com/zed-industries/gpui — README, `RELEASE_NOTES.md`, `docs/src/platforms/{macos,windows,linux}.md`, `docs/src/app/accessibility.md`, `docs/src/reference/versioning.md`, `crates/gpui/src/window/native_view.rs`, `crates/gpui/src/elements/surface.rs`, `crates/gpui/src/scene.rs`, `crates/gpui/examples/native_view.rs`
- gpui 0.3.0, gpui-pre 0.3.16, gpui_platform_macos 0.3.0 and gpui-component 0.13.0 source tarballs from static.crates.io (`window.rs` `paint_image`, `interactive.rs`, `platform.rs`, `gestures.rs`)
- https://github.com/zed-industries/gpui/issues/14 · https://github.com/zed-industries/gpui/issues/11 · https://github.com/zed-industries/gpui/pull/407
- https://github.com/longbridge/gpui-kit (README) · https://gpui-kit.com
- https://github.com/zed-industries/zed/releases (v1.32.0)
- https://github.com/slint-ui/slint/blob/master/CHANGELOG.md · https://docs.rs/slint/1.19.1/slint/wgpu_30/index.html · https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md · https://slint.dev/pricing
- https://github.com/emilk/egui/blob/main/CHANGELOG.md · https://github.com/emilk/egui/releases/tag/0.38.0 · `crates/egui-wgpu/CHANGELOG.md`
- https://github.com/iced-rs/iced — `CHANGELOG.md`, `Cargo.toml` (master)
- https://github.com/linebender/xilem (README) · https://github.com/lapce/floem (README, `Cargo.toml`) · https://github.com/makepad/makepad · https://github.com/freya-rs/freya · https://github.com/DioxusLabs/blitz (README) · https://github.com/DioxusLabs/dioxus/releases
- https://github.com/tauri-apps/tauri/releases · https://v2.tauri.app/develop/debug/linux-graphics/ · https://docs.rs/crate/wry/latest/source/examples/wgpu.rs
- https://github.com/KDAB/cxx-qt/blob/main/CHANGELOG.md · https://www.qt.io/blog/qt-6.11-released
- https://github.com/rust-windowing/winit (README)
