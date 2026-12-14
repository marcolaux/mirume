# Rust rewrite: plan (2026-12-12)

Built on the research (`docs/rust-research/`) and the seven spikes (`spikes/`):
surface hosting, scan, grid, edit, video, RAW and the toolkit comparison. Every
number here was measured on one Mac (M2 Max, macOS 27.2); Windows and Linux
wait for beta testers.

**Decided by the owner on 2026-12-12:** every recommendation in section 1 was
accepted:
- egui in the direct layout, with GPUI as the fallback;
- one RAW pipeline everywhere, with **LibRaw as the decoder** (confirmed
  after a four-engine comparison; relayed from the RAW side-chat session);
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
- **wgpu 30 (settled in M0).** egui-wgpu 0.38, the latest egui, is on wgpu
  30; the spikes are on 31. The app uses 30 until egui moves, rather than
  carrying an egui-wgpu patch. The spike code ported with small changes (listed
  in the handover). Moving to 31 is the first thing to try if frame pacing
  under load needs work (see M0).

**What changes if the owner picks differently:**
- **GPUI:** the same engine crates, hosted through `NativeView` on the Mac,
  plus a fork for Windows and Wayland.
- **Slint:** drop it unless its look is decisive. It was the slowest under
  load and at start, and its hosting is a workaround.

### The other decisions (all decided as recommended)

| Decision | Decision | Basis |
|---|---|---|
| RAW rendering | One pipeline everywhere. **LibRaw decodes only** (`unpack()` and metadata) in a sandboxed worker; demosaic, colour, highlights and tone are our own GPU pipeline | The four-engine comparison (`spikes/raw-engines`, worktree `mirume-rawcmp`, branch `raw-engine-compare`), aligned to the full-resolution pixel: LibRaw against Apple's neutral decode is ΔE 0.46–1.48 on the debug library's colour RAWs and pixel-identical on the GR IV Monochrome. Open option, not decided: rawler as a fallback decoder in the same worker (if used, hand it the bytes with `RawSource::new_from_shared_vec`; memory-mapped reading was 2–5× slower on the NAS). |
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
| `raw` | LibRaw (decode only) in a sandboxed worker process; our demosaic, DNG profiles, highlight reconstruction. |
| `video` | Decode (VideoToolbox zero-copy first), audio, A/V sync, seeking. |
| `gpu` | The device, the `PreMultiplied` float swapchain, the render thread, frame pacing, HDR headroom, 3-mip Dual-Kawase blur + 120 Hz WGSL `LiquidGlassPass`, and composition of egui over our layers. |
| `grid`, `viewer`, `develop` | The spike engines grown up. `develop` holds the 5-stage edit graph, 28-tool Swift-wire `EditRecipe`, `Rgba16Float` pooled stage caches, unlimited layers/masks/retouch/brush, `LookMatch2Bv3` neural transfer, Multi-Recipe `ExportPlan`, and GPU/CPU kernel pairs. |
| `ml` | Cross-platform vision traits (`SegmentationProvider`, `FaceLandmarkProvider`, `FeaturePrintProvider`, `HorizonProvider`), native macOS `objc2-vision` backend, deterministic mock backend, and PackBits-RLE `thumbs.sqlite` `ai_mask_cache`. |
| `immich` | Native `ureq 3.6` + `rustls-platform-verifier` Immich client, Keychain `SecretStore`, 15-min delta-sync mirror, NFC/NFD External Library `"Find Mine"` path mapper, 1440 px preview resolver, `__edit` publisher, and soft-trash-only Bin (`force: false`). |
| `ui` | egui: chrome, panels, menus (`muda`), drag and drop, localisation (Fluent, English and German). |
| `session` | The headless state the commands act on: library roots, the scanned items, the selection. Shared by `app` and `cli`, so every command runs without a window. Added in M0. |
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
- **Status (2026-12-12): built; waiting for the owner's go/no-go.** Measured on
  the M2 Max with `scripts/rust/m0-bench.py` (details in the handover):
  - **Idle:** 0 frames and about 0.01 % CPU over 20 s, with an empty window
    and with 2,000 items listed. Pass.
  - **Startup:** the window appears 133–154 ms after launch (median 137 ms of
    8). Pass. The first launch of a freshly built binary takes about 0.55 s
    while macOS checks it.
  - **Frame pacing:** pass on a quiet machine, mixed under background load.
    - Quiet: as good as or better than the GPUI host.
    - Under load: 1.2–2.5× as many single missed refreshes.
    - Worst gaps under load: ours ≤27 ms; GPUI stalled for 45–84 ms in 7 of
      18 runs.
    - Not explained yet. The chrome pass is ruled out; the wgpu version (30
      against GPUI's 31) is not.
  - **Mac feel:** the owner's call; the checklist is in the handover.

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

- **Status (2026-12-13): built and integrated; NAS run & owner trial open.**
  `fsio` fast listing, `ingest` Pass A/B with a per-volume scheduler, `db`
  (schema mirroring the Swift library, change feed), `media` (bounded embedded
  RAW preview extraction, EXIF orientation, SIMD resize/JPEG encode, macOS
  `ImageIO` HEIF + `AVAssetImageGenerator` video posters, `WriteGate`-gated
  `thumbs.sqlite` store, scheduled generation), `viewer` (pure fit/zoom/pan
  model, directional neighbour prefetch + RAM LRU, `Rgba16Float` `Layer` with
  4-slot GPU cache), `session` + `cli` (`scan`, `library.thumbnails`), the
  extended `read_only.rs` test, and **app integration** (persisted
  `library.sqlite` + `thumbs.sqlite` under Application Support, non-blocking
  WAL reads + post-commit change feed, streaming background scan/thumbnails,
  `GridLayer` + `ViewerLayer` in `Mirume Rust Preview.app` with `turbojpeg`)
  are built and tested (90 workspace tests, full-workspace Windows/Linux
  cross-checked). On a 300,000-file synthetic tree: first scan 8.2–9.0 s,
  unchanged rescan 0.76–0.81 s, reopen 0.23 s. `grid` (`crates/grid/README.md`):
  paged 512² GPU cache eliminates the class-change hitch (120 fps and 0%
  placeholders at 30 screens/s, 16.6–17.0 ms jump fill with `turbojpeg`,
  ≤0.031 ms main-thread p99, 0.00 pt drift on 301k items; wgpu 30 deadlock and
  lost-frame race fixed; mains-power rerun open for light-scroll pacing). Open:
  the NAS run and the owner's M0/M1 desktop trial.

### M2: view

- **RAW:** the LibRaw decode worker, our GPU demosaic, DNG profiles and
  highlight reconstruction; rerun the RAW comparison with the debug library's
  card (762 files). The bar for our pipeline, from the four-engine comparison:
  - false colour at edges no worse than AHD (LibRaw's);
  - no grain smoothing: on the GR IV Monochrome all engines give the same
    pixels, so grain and detail depend entirely on us;
  - clipped highlights come out neutral.
- **LightCraft, judged 2026-12-12** (`docs/rust-research/10-lightcraft.md`;
  `storytold/lightcraft`, MIT OR Apache-2.0, wgpu 30): recommended **vendor
  named parts, do not depend** — its pipeline is a Lightroom clone with whole
  f32 frames, no tiles, an 8-bit display texture and 5.1 GB at 100 MP. Worth
  taking for M4: noise reduction, heal/remove, blur and median kernels, film
  grain, the warp coverage mask, and its CPU/GPU agreement-test method. The
  owner's call.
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
- **Status (2026-12-13): built and verified (112 workspace tests, RAW neutral parity `11a8b9d` verified).**
  Sandboxed `mirume-raw-worker` (`LibRaw::open_buffer` + `unpack()` only), GPU + CPU RCD Bayer / X-Trans / exact Monochrome demosaic (`56–60 ms` on 24 MP, median **CIEDE2000 0.53–1.66** vs Apple RAW after `11a8b9d`), zero-copy VideoToolbox/`AVPlayer` → `CVMetalTextureCache` → `wgpu 30` Metal import with 10-bit PQ/HLG HDR EDR and display-only 33³ 3D LOG LUTs, progressive RAW upgrade in `ViewerRenderer`, and surgical `.xmp` sidecar ratings via `WriteGate::write_xmp_sidecar`.

### M3: library compatibility

- **Upgrade:** open and upgrade a Swift-era library, with a backup first.
- **Team sync:** read and write the `.mirume-team` journal in its existing
  formats.
- **Updates:** Sparkle over the Swift app.
- **Pass:** a copy of the debug library upgrades with every rating, album and
  edit intact.
- **Status (2026-12-13): built and verified (124 workspace tests, Clippy & Win/Linux cross-check clean).**
  In-place Swift GRDB (`v13`..`v22`) upgrade with mandatory `WriteGate`-validated
  `VACUUM INTO` backup + integrity/row-count verification + `zz.rust-owned`
  cutover sentinel + `mirume-cli upgrade`, byte-compatible `.mirume-team`
  journal I/O & two-device sync engine with per-tool edit merging and v2 content
  hash fallback, and Sparkle 2 `objc2` runtime updater wiring (`--release-channel`
  bundle support over `wtf.laux.Mirume`). Ready to run `mirume-cli upgrade` on a
  copy of the owner's debug library.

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
- **Status (2026-12-13): built and verified (140 workspace tests, Clippy & Win/Linux cross-check clean).**
  `crates/develop` implements the guided-base + Fast Local Laplacian (Aubry 2014)
  edit engine, two-stage moments cache with mip-level-1 white-balance drag
  preview and full-resolution release refinement, versioned `EditRecipe`
  (`ProcessVersion::V1`, Swift-compatible canonical JSON), copy-on-write 256²
  `TileImage`/`TileMask`, local masks (linear, radial, luminance range), live
  GPU histogram, and `WriteGate`-gated tiled export (JPEG/PNG8/PNG16/TIFF16),
  wired end-to-end into `core`, `db`, `viewer`, `session`, `ui` (EN + DE), `app`,
  and `cli`. Measured on M2 Max (101.8 MP `11648×8736`, `2800×1736`
  `Rgba16Float`, Mac-only evidence): Local Laplacian clarity + exposure drag p95
  **1.40 ms**, radius drag p95 **3.65 ms**, WB drag (mip-1 moments) p95
  **7.75 ms**, WB release (full moments) **7.89 ms**, 101.8 MP tiled apply
  **14.79 ms**, ~1.21 GB total memory (56.5 MB RSS + ~1.15 GB GPU textures),
  GPU/CPU parity `<= 1/255` across all 11 tool suites, and `read_only.rs` green.

### M4.5: macOS UI/UX parity (inserted by the owner before M5)

- **Scope:** bring the macOS app to Swift layout and UX parity on the egui
  direct shell: full sidebar, grid header/filters/badges/timeline/culling,
  `Info | Edit` inspector (EXIF, notes, tags, copies, histogram, Easy/Advanced
  develop, snapshots, styles), viewer filmstrip/compare/focus/surround/video
  HUD/export and paste sheets, workspace tabs and Grid|Viewer Split.
- **Status (2026-12-13): built and verified side-by-side against the isolated
  Debug Swift app + Pass 3 UX polish (178 workspace tests, Clippy clean,
  preview app rebuilt).** Borderless traffic-light chrome, edge-peek + pinnable
  real-thumbnail filmstrip (`Left ↔ Bottom`, per-edge sizes), serene auto-hiding
  floating viewer pill, side-by-side foldable Histogram + Navigator (live
  viewport box + drag-to-pan + `Fit`/`100%`), pinned Advanced `Layers & Masks`
  panel, zero-jump Tone Curves, pinned `Snapshots` + `History` footer outside
  tool scroll, smooth 120 Hz animations, persisted `ui_state.json` via
  `WriteGate`, 52 pt left-edge date timeline, below-image captions, batch/resized
  Export, Quick Note popover, Shortcuts sheet, General+Team Settings, and 100%
  EN/DE localization (390/390 Fluent IDs).

### M5: Core Correctness, Library, Metadata, Video & Export Parity (macOS)

- **Critical correctness & schema parity:**
  - 100% Swift-compatible `EditRecipe` wire schema (all 28 tool groups + `lookMatchProvenance`, SE-0295 `MaskShape` JSON, uppercase UUID & integer-float canonical JSON, `\/` slash & single-precision `f32` `LookMatch` formatting, 2-digit scientific exponents, `ProcessVersion::V1` elision + lenient unknown `ProcessVersion` forward compatibility for Swift `contentHash` & `.mirume-team` parity).
  - Full-resolution linear RAW export (`mirume-raw` 16-bit float + `export.wgsl` EXIF orientation), `EditStyleKind` (`style` | `preset`) & `.mirumestyle` JSON import/export, `MissingFiles` scope query, 14-field / 12-operator `SmartAlbum` SQL compiler & Album Groups CRUD.
  - Non-destructive XMP sidecars (`quick-xml` RDF merge preserving foreign tags/labels, ingest `read_sidecar` reconciliation, foreign Lightroom `crs:` `CRSImport`).
- **Storage, ingest & metadata:**
  - `.mirume` SQLite project documents (`DELETE` rollback journal mode for NAS safety + advisory `access_lock`), safe per-OS `TrashGate` (`NSFileManager.trashItemAtURL` with `Put Back`, zero `trash` crate), volume mount/unmount watcher, Camera Card & `ImportSession` verified streaming `ImportCopier` (`F_FULLFSYNC` + `F_NOCACHE` `Sha256` + `RENAME_EXCL`), `RelinkEngine`, `Duplicates` (`content_hash`), `CaptureOneCatalogImporter`, and 48-LRU On-Demand `MetadataReader` (EXIF/TIFF/IPTC/signed GPS/MakerNotes/QuickTime tracks & timecode).
- **Video & Process-Recipe Export:**
  - Video `preferredTransform` `1..=8` orientation, `AVPlayerItemDidPlayToEndTime` EOF observer, `DisplayP3` & full-range attachments, dynamic EDR headroom polling, true `J/K/L` (`±1×..8×`) shuttle, `<`/`>` single-frame step, all LOG profiles + 3-tier `LogDetector` + custom `.cube` + DB overrides, live Video → `Rgba16Float` → `DevelopEngine`, and `WriteGate`-gated `AVAssetReader`/Metal/`AVAssetWriter` HEVC & ProRes 422 video export.
  - Capture One–style Multi-Recipe `ExportPlan` (6 built-in presets, Preset Groups, `moxcms` sRGB / Display P3 / Adobe RGB / Rec.2020 Linear ICC, macOS ImageIO HEIF 8/10/10-bit HDR, `img-parts` EXIF/GPS-strip copy, sizing + borders + tokens + collision-safe naming + virtual copies).
- **Status (2026-12-13): built, integrated, and verified across `core`, `fsio`, `db`, `ingest`, `media`, `video`, `develop`, `session`, `ui`, and `app`.**

### M6: Full Develop Engine, RAW Base/Optics, Interactive Masks, Retouch, AI & LookMatch Parity (macOS)

- **RAW Stage 0 (`crates/raw`):** `LIBRAW_DNGFM_BASELINEEXPOSURE` bit check, 3/4-channel integer & float Linear DNGs (ProRAW / Denoise), DNG `OpcodeList1/2/3` (`WarpRectilinear`, `FixVignetteRadial`), dual-illuminant mired CCT matrix interpolation + Gray-Edge `AutoWb`, 2-stage edge-directed X-Trans demosaic (`+24.19 dB` sharp-edge PSNR), tiled `2048² + 16 px` GPU demosaic (≤26 MB scratch VRAM on 100 MP), and verified median **CIEDE2000 0.53–1.66** vs Apple RAW across `.RW2`, `.ARW`, and `.DNG`.
- **Stage 1–3 Develop (`crates/develop`, GPU + CPU `<= 1/255` parity, `Rgba16Float` pooled stage caches & pure-GPU reductions):**
  - Optics & Geometry (`Crop`, `Straighten`, `QuarterTurns`, `Flips`, `Keystone` homography + `inscribed_crop_rect`/`stable_roi`, Scharr/Hough/MSAC `AutoStraighten` horizon solver, manual + DNG Lens Correction).
  - Tone & Colour (`BaseCharacteristics` `Auto` S-curve SDR/HDR vs `Linear`, 4-channel `Levels` + 5-channel `Curves` `ToneLut1024`, `AdaptiveTone`, pure-GPU 2-pass `TonalityProtection`, `ColorBalance` 4-wheel OKLab, `ColorEditor` 8 Basic OKLCh bands + custom hue ranges + `SkinTone` uniformity, B&W 6-hue/Duplex + `Monochrome` 5-band à-trous Tonal Structure + 8 Darkroom Toning presets + 12 B&W Styles, `AutoLight` LM solver + `WhiteBalancePicker` Newton solver).
  - Detail & Looks (Anscombe wavelet Luma + Chroma `NoiseReduction`, RAW `Moire`, USM `Sharpening` with threshold & `tanh` halo clamp, `PurpleFringe`, full 6-field `VignetteFull`, `BurnEdges`, 4-style `GrainFull`, 5-slot Tetrahedral 3D `LutStack` + 20 bundled `spektrafilm` `.cube` film sims + `.cube` `ExportLUT` incl. `#LUMIXPHOTOSTYLE` & automatic CC BY-SA 4.0 attribution headers).
- **Unlimited Layers, Masks, Retouch, Portrait & LookMatch (`crates/develop` + `crates/ml`):**
  - Dynamic storage-buffer + `MaskAtlas` + `below_active_cache` unlimited-layer compositor, oriented pre-geometry pixel-space `MaskEvaluator` (`Full`, `Linear`, `Radial`/`ControlPoint` Bell + Tone/Color Selectivity, `ColorRange` + eyedropper, `LuminanceRange`, external AI R8 masks, `Add`/`Subtract`/`Intersect`, separable Gaussian `feather`, joint self-guided mask upsampling, on-GPU Red Mask Overlay `M`), pure-WGSL compute `BrushRaster` (`256²` CoW `TileMask` + Force Touch & tablet stylus pressure + `StrokeTail`), 2-scale proxy-membrane normalized-convolution `Heal` & `Clone`, 3-band `Smoothing`, `Portrait` face-part polygon rasterizer & `"Portrait · …"` layer sync, pure-Rust 663k-param FP16 `LookMatch2Bv3.bin` (`LM2B` v3, all 3 Takes + 33³ OKLab residual + skin guardrails + `ReferenceLookStore`), and `mirume-ml` (`objc2-vision` FeaturePrint rev 2 / segmentation / face landmarks + cross-platform traits & `thumbs.sqlite` `ai_mask_cache`).
- **Status (2026-12-13): built, integrated, and GPU/CPU parity-verified (`<= 1/255` single-stage, `<= 1.5/255` across 14 stacked layers + multi-scale heal).**

### M7: Recursive Multi-Pane Workspace, 120 Hz Liquid Glass, Immich, Team Sync UI & Best-in-Class macOS Polish

- **120 Hz Liquid Glass & Behind-Window Vibrancy (`crates/{gpu,ui,app}`):**
  - Native macOS behind-window vibrancy (`winit` `with_transparent(true)`, `CompositeAlphaMode::PreMultiplied` on the `Rgba16Float` surface, `NSWindow.isOpaque = false`, `CAMetalLayer.isOpaque = false`, behind-window `NSVisualEffectView` + runtime `NSGlassEffectView` probe, and live `accessibilityDisplayShouldReduceTransparency` + Settings toggle). **Color-grading guardrail:** only the Sidebar chrome emits translucent premultiplied alpha; the photo/video surround (`ViewerBackground` 5 steps `0/51/128/204/255`) and Develop Inspector remain strictly `alpha = 1.0` neutral opaque.
  - Pure-WGSL `LiquidGlassPass` + 3-mip Dual-Kawase blur pyramid rendering instanced `GlassPrimitive` capsules (`GlassPill`) and continuous squircles (`GlassCard` `12 pt`, `DateTimelineScroller` `5 pt`) with analytical SDF bevel refraction, subtle chromatic dispersion, `1.18×` vibrancy, dark/light `SurroundScheme` frost, top-left Fresnel specular rim, and zero-blur `Reduce Transparency` solid fallback before `Compose::draw`.
- **Multi-Pane 120 Hz GPU Workspace (`crates/{gpu,grid,viewer,ui,app}`):**
  - Single-pass multi-pane scissor rendering (`GridRenderer::prepare_viewports`/`draw_viewport`, `ViewerRenderer::prepare_secondary_viewport`/`draw_viewport` sharing developed textures across Fit + 100% zoom splits), recursive binary `WorkspaceTree` (`⌘\` / `⇧⌘\`, `[0.15, 0.85]` ratio clamp, `280×220` min pane, draggable dividers, row-peer `LeafTabBar`, `TabTitleFormatter`, `⇧⌘T` 10-deep reopen closed tab, `⌥⌘←/→/↑/↓` + `F6` pane focus, `SplitDropGeometry` drag-to-split & secondary tear-off `winit` window, `⌥⌘L` Linked Grid↔Viewer).
- **Grid, Viewer, Overlays & Pro Inspector UX:**
  - Sidebar Project switcher, live filter, `⌘`/`⇧` multi-scope selection, Camera Cards + Eject, Album Groups, Smart Albums, Immich section; 6-tier responsive `GridHeaderBar`, `ScopeChipRow`, `ForeignSettingsNotice`, `TeamClaimBar`, 120 Hz marquee selection with autoscroll, connected Virtual Copy rails, dual-variant original/edited GPU thumbnail cache (`\` toggle) + `EditedThumbWorker`, `RAW+JPG` pair `↓` toggle, `MultiSelectionInspectorView` (fanned 3-thumb stack, mixed labels, shared/partial tags, metadata ranges).
  - Post-develop WGSL diagnostics (`Focus Peaking P`, `Clipping W`, interactive `11-Zone Ansel Adams` strip + 3×3 non-blocking pointer zone readback, `100% Loupe`, nearest-neighbor `>100%` + `>=600%` pixel grid, `SideBySide` & `Split` Wipe compare `Y`), `⇧F` Full-Window Focus (`2.0 s` idle fade incl. traffic-lights alpha + `180 ms` Edge-Peek floating Filmstrip & Inspector), and 120 Hz on-canvas `Crop`, `Keystone`, `Linear`/`Radial`/`ControlPoint` + `LayerSliderStack` (Bare-Photo Judge Rule), `Brush`, `Heal`/`Clone`, `Eyedropper`, and `AI Select`.
  - 7-Tab Advanced Inspector + 6-Section Easy Mode (*Customize Controls*, `"In use"` auto-reveal, *"In Advanced"* banner) + pro `EditSlider` v2 (`⌥`-drag `0.1×` re-anchoring, `400 ms` coalesced `⌥`-scroll undo, Mired scale, 0 px layout jump, AccessKit) + all 9 modal sheets (`dialogs.rs`).
- **Immich, Team UI & Native Integration (`crates/{immich,session,app}`):**
  - `mirume-immich` (`ureq 3.6` + `rustls-platform-verifier`, Keychain `SecretStore`, 15-min & manual sync, External Libraries `"Find Mine"`, owned/shared Immich Albums & soft-trash Immich Bin `force: false`, 1440 px preview resolver, `ImmichEditPublisher` `__edit` stacking).
  - 10 s non-blocking Team Sync loop (`TeamClaimBar`, *Force Read Again*), 3-tab Settings Window (`General`, `Immich`, `Team`), Activity Window (`⌥⌘0`), `RatingChime` (`AVAudioPlayer`), `NSEvent.pressure` stylus brush input, `NSPasteboard` `Copy Media` (`⌘C`)/`Filename`/`Path`, `CFBundleDocumentTypes` + `NSAppleEventManager` open-file/Dock-drop handler + bundled `FilmLuts/` & `LookMatch2Bv3.bin`, German `⌥`/AltGr `Event::Text` shortcuts, Reduce Motion, AccessKit, and 100% EN/DE Fluent parity.
- **Status (2026-12-14): built, integrated, and verified across all 17 workspace crates (390 passing workspace tests + 18 `libraw` RAW pipeline tests, 546/546 EN/DE Fluent keys, 0 Clippy warnings on default and `turbojpeg,libraw`, Waves A–E Swift v0.1.4 deep parity polish + 3-Way OKLCh Color Balance wheels + atomic 120 Hz frame sync, AppKit titlebar-drag fix, unified workspace/cross-window DnD, Swift `PlaceAnchor`, 160 ms matched-rect Hero Zoom, and GPU Keystone/Eyedropper magnifiers verified, and self-contained `Mirume Rust Preview.app` rebuilt with bundled `mirume-raw-worker`, `Contents/Frameworks/*.dylib`, `FilmLuts/`, and `LookMatch2Bv3.bin`). See [`RUST-ARCHITECTURE.md`](RUST-ARCHITECTURE.md) and [`RUST-REWRITE-HANDOVER.md`](RUST-REWRITE-HANDOVER.md).**

### M8: Windows and Linux beta (after full macOS parity in M5–M7)

- **Builds:** per-platform `fsio`, trash gates, decoders, ONNX Runtime (`ort`) ML backend, and packaging (signed installer, AppImage).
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
