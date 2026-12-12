# Rust rewrite: plan (2026-12-12)

Built on the research (`docs/rust-research/`) and the seven spikes (`spikes/`):
surface hosting, scan, grid, edit, video, RAW and the toolkit comparison. Every
number here was measured on one Mac (M2 Max, macOS 27.2); Windows and Linux
wait for beta testers.

**Decided by the owner on 2026-12-12:** every recommendation in section 1 was
accepted:
- egui in the direct layout, with GPUI as the fallback;
- one RAW pipeline everywhere;
- OS video decoders first, then an LGPL FFmpeg build;
- open and upgrade Swift-era libraries in place;
- no mobile for now.

The egui choice stays subject to the milestone 0 gate (Mac feel and frame
pacing). If the gate fails, GPUI takes over with the same engine crates.

## 1. Decisions, re-evaluated after the toolkit comparison

### UI toolkit: egui, in the "direct" layout (decided; changed from Slint)

The comparison (`spikes/surface-host/README.md`, "Toolkit comparison") measured
GPUI, Slint and egui hosting the same chrome over the same float surface:

| | GPUI 0.3 | Slint 1.19 | egui 0.38 |
|---|---|---|---|
| Idle cost | none | none | none |
| Main-thread cost per frame, light / worst-case chrome | 0.32 / 0.93–1.06 ms | 0.36 / **1.88–3.00 ms** | 0.27 / 0.68–1.05 ms |
| Chrome frame rate on a 120 Hz panel | 60 | 60 | **120** (or capped at 60, by our choice) |
| Idle memory, time to window | **77 MB, 0.17 s** | 94 MB, 0.30–0.37 s | 97 MB, 0.22 s |
| Hosting our surface on macOS | Public API (`NativeView`) | Layer-order workaround | Layer workaround (eframe), **or no hosting at all** (direct) |
| Hosting on Windows and Linux | Needs a fork; nothing for X11 | A second swapchain or a subsurface, untried | **Direct: the same code on every platform** |
| Mac feel | Best: native menus, Zed-quality text | Medium | Weakest: custom widgets, menus via `muda`, drag-out to Finder needs our own code |
| Mobile later | None | Yes | Android yes, iOS via winit (less mature) |
| Licence | Apache-2.0 | Royalty-free with conditions, or GPL/commercial | MIT/Apache-2.0 |
| wgpu | 31 | Own renderers | **30** (egui-wgpu 0.38) |

**Why egui, in the direct layout:**
- It is as fast as GPUI per frame and costs nothing at idle.
- It can drive the 120 Hz panel; GPUI and Slint cannot today.
- In the direct layout (`host-egui-direct`) we own the window, the device and
  one `Rgba16Float` swapchain, and egui is just a widget layer composited over
  our renderers. There is nothing platform-specific in the compositing, so
  the Windows and Linux risk of GPUI and Slint disappears. That risk was the
  biggest unknown we cannot test before beta.
- The licence is the simplest.
- Two Rust photo editors (LightCraft, PhotoCraft) ship on egui; that is their
  claim, from web summaries.

**What it costs, and the checks in milestone 0 that could overturn it:**
- **Frame pacing.** The spike draws the photo on the main thread. It needs a
  render thread, so the main thread only runs egui. Pass: late frames over
  60 s no worse than the GPUI host.
- **Mac feel.** Prototype the parts egui lacks before committing:
  - a native menu bar (`muda`);
  - dragging files out to Finder (`NSDraggingSession`);
  - text rendering and IME;
  - VoiceOver through AccessKit;
  - Dark Mode and system accent colours;
  - full-screen and multiple windows.

  If these look or feel wrong to the owner, fall back to GPUI and carry its
  Windows/Linux fork.
- **wgpu 30.** egui-wgpu 0.38 is on wgpu 30, and our spikes on 31. Either the
  whole app uses 30 until egui moves, or we carry a small egui-wgpu patch for
  31. The spike code ports either way; the API differences are listed in the
  handover.

**What changes if the owner picks differently:**
- **GPUI:** the same engine crates, hosted through `NativeView` on the Mac,
  plus a fork for Windows and Wayland.
- **Slint:** drop it unless its look is decisive. It was the slowest under
  load and at start, and its hosting is a workaround.

### The other decisions (all decided as recommended)

| Decision | Decision | Basis |
|---|---|---|
| RAW rendering | One pipeline everywhere (LibRaw in a sandboxed worker, our colour and look) | LibRaw is as fast as Apple's engine and within ΔE 1 on plain profiles. The gaps are known work (DNG profiles, highlights). |
| HEVC | OS decoders first (VideoToolbox, Media Foundation, VA-API); FFmpeg LGPL build for the rest | Zero-copy VideoToolbox works through public wgpu API. FFmpeg's software HEVC carries patent exposure. |
| Swift-era libraries | Open and upgrade them in place; same Sparkle feed | Fixes the schema from day one; users keep ratings, albums and edits. |
| Mobile | Not now; keep it possible | egui and wgpu run on Android and iOS; nothing here rules it out. |

## 2. Architecture

One Cargo workspace. Engine crates never depend on the UI crate.

| Crate | Owns |
|---|---|
| `core` | Shared vocabulary: ids, media kinds (by extension), capture/modification dates, the command registry, error types, platform-neutral formats (JSON, NFC `/` paths). |
| `fsio` | Read-only file access behind one trait; per-OS fast listing (`getattrlistbulk`, `FindFirstFileExW`, `getdents64` + `statx`); the trash gate per OS; the write allow-list. |
| `db` | rusqlite: one writer thread and a reader pool; schema, migrations, Swift-library upgrade; change notifications. |
| `ingest` | Pass A (listing) and Pass B (metadata); per-volume scheduler; never requests the four costly NFS attributes. |
| `media` | Embedded-preview locator, EXIF, XMP sidecars (new files only), thumbnails, LOG detection. |
| `raw` | LibRaw in a sandboxed worker process; DNG profiles; highlight reconstruction. |
| `video` | Decode (VideoToolbox zero-copy first), audio, A/V sync, seeking. |
| `gpu` | The device, the swapchain, the render thread, frame pacing, HDR headroom, and composition of egui over our layers. |
| `grid`, `viewer`, `develop` | The spike engines grown up. `develop` holds the edit graph, tiles and the GPU/CPU kernel pairs. |
| `ui` | egui: chrome, panels, menus (`muda`), drag and drop, localisation (Fluent, English and German). |
| `app` | Wiring, settings, Sparkle, single-instance, session restore. |
| `cli` | `scanbench`, the benchmarks, and a headless runner that drives the app through commands. |

**Design rules, from the spikes and from LightCraft/PhotoCraft:**
1. **Every action is a command** with a stable id. The UI, the menus, the CLI,
   the tests and the benchmarks all go through the registry.
2. **GPU results stay on the GPU.** Histograms, clipping warnings and
   statistics are computed and drawn there. Read back only for export, and
   never stall a frame on a readback.
3. **Cache every stage of the edit chain** by its inputs, and redo only what
   follows the changed slider. The edit spike's moments cache is the pattern.
4. **Image data lives in 256² tiles, copy-on-write.** Undo, autosave and masks
   then cost the same at any image size. It also solves the 16384-pixel
   texture limit.
5. **One parameter struct per filter, shared by the GPU and CPU paths**, with a
   CI test that they agree within 1/255.
6. **Versioned processing.** Every edit records the engine version that
   rendered it, so old edits keep their look.
7. **Show in stages.** The embedded preview first, then the full render. Work
   ahead on the neighbouring images.
8. **Uploads happen off the main thread.** The main thread lays out and
   submits; it never decodes or copies pixels.
9. **Read-only by construction.** Writes go through one allow-list module.
   The CI fixture test hashes every source file and checks its modification
   time before and after a session.

## 3. Milestones

Each milestone ends with its pass criteria measured on the Mac and written into
the handover. Windows and Linux are built in CI from milestone 0, but not
tested by hand.

### M0: foundations and the toolkit gate

- **Workspace:** the crates above as empty shells.
- **CI:** macOS build and test, plus Windows and Linux build-only runners.
- **Read-only:** the fixture test (byte-identical sources, unchanged
  modification times) running from the first commit.
- **Commands:** the registry and the headless runner.
- **`gpu` and `ui`:** the direct layout with a render thread, egui chrome, a
  `muda` menu bar and file drop in.
- **The Mac-feel prototype** from section 1, then a go/no-go with the owner.
- **wgpu:** settle 30 or 31.
- **Pass:**
  - an idle window draws nothing;
  - late frames are no worse than in the GPUI host;
  - the window appears in ≤0.25 s;
  - the owner accepts the Mac feel.

### M1: browse

Drag folders in and see everything sorted by modification date, fast.

- **`fsio` and `ingest`:** Pass A with the spike's fast listing; Pass B for
  dates and EXIF.
- **`db`:** the schema, written in a way that keeps the Swift-library upgrade
  possible.
- **`media`:** embedded previews into a second SQLite file of thumbnails.
- **`grid`:** the spike engine with day headers, selection and keyboard
  navigation. Fix the 17–26 ms hitch on tile-size changes.
- **`viewer`:** the embedded preview on the float surface; then neighbouring
  images.
- **Pass:**
  - NAS listing within 2× of the spike (0.45 s for 8,072 files cold);
  - the grid at the display rate with no placeholders at 30 screens/s;
  - the screen full ≤17 ms after a jump (median);
  - ≤0.1 ms main-thread work per frame;
  - the first preview ≤100 ms after a key press;
  - 300,000 items scroll without a hitch;
  - the read-only test green.

### M2: view

- **RAW:** the LibRaw worker with DNG profiles and highlight
  reconstruction; rerun the RAW comparison with the debug library's card
  (749 files).
- **Video:** zero-copy playback, seeking and scrubbing with a warm decoder
  session, audio.
- **HDR:** stills and video, once the EDR headroom is confirmed with only the
  built-in display attached.
- **LOG correction:** display-only, as a shader (invariant 2).
- **Ratings:** written to new `.xmp` sidecars (invariant 3).
- **Pass:**
  - 4K60 10-bit plays with ≤1 dropped frame per minute;
  - RAW median ΔE ≤1.5 against Apple's engine on the card set;
  - a full render ≤0.8 s for 24 MP.

### M3: library compatibility

- **Upgrade:** open and upgrade a Swift-era library, with a backup first.
- **Team sync:** read and write the `.mirume-team` journal in its existing
  formats.
- **Updates:** Sparkle over the Swift app.
- **Pass:** a copy of the debug library upgrades with every rating, album and
  edit intact.

### M4: develop

- **Edit engine:** the spike's guided base, pointwise `develop` and tiled
  export.
- **Speed:** the moments cache with a mip-level-1 preview while white balance
  is dragged.
- **Clarity:** local Laplacian.
- **Format:** versioned processing and copy-on-write tiles.
- **Ported tools:** masks, then the remaining Swift tools in the order of
  `PLAN.md`.
- **Pass:**
  - slider-to-present p95 ≤8.3 ms at 120 Hz on 100 MP;
  - memory ≤3 GB;
  - the GPU and CPU paths agree within 1/255.

### M5: Windows and Linux beta

- **Builds:** per-platform `fsio`, trash gates, decoders and packaging (signed
  installer, AppImage).
- **Hand-off:** builds go to beta testers with the benchmarks in `cli`, so
  they can send numbers back.

## 4. Risks

| Risk | Mitigation |
|---|---|
| egui's Mac feel falls short | M0 gate; GPUI as the fallback with the same engine crates. |
| egui tracks wgpu a version behind | Pin the app's wgpu to egui's, or carry a small egui-wgpu patch. |
| RAW colour parity takes years (report 04) | One pipeline, the camera matrix plus DNG profiles first; fit per-camera looks to the embedded JPEGs later. |
| HDR on glass is unconfirmed | Test with only the built-in display attached before M2. |
| Untested platforms | Build in CI from M0; benchmarks in `cli` for testers. |
| The NAS and confidential pictures | The read-only `fsio` and the sandboxed runs as in the spikes; numbers only. |
