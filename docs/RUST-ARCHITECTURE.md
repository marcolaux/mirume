# Mirume Rust Architecture (`rust-rewrite`)

This document describes the 17-crate Rust architecture of Mirume on the `rust-rewrite` branch, covering crate boundaries, non-destructive I/O enforcement, the 5-stage 16-bit float RAW & Develop pipeline, the 120 Hz multi-pane `wgpu` + `egui` compositor (`LiquidGlassPass` and macOS behind-window vibrancy), wire compatibility with the Swift app, and the platform seams prepared for Milestone 8 (Windows & Linux).

For milestone history, benchmark numbers, and next steps, see [`RUST-REWRITE-HANDOVER.md`](RUST-REWRITE-HANDOVER.md) and [`RUST-REWRITE-PLAN.md`](RUST-REWRITE-PLAN.md).

---

## 1. Non-Negotiable Invariants & Enforcement by Construction

1. **Source media is strictly read-only.**
   - Every read of a user photo, RAW file, video, or sidecar goes through `mirume_fsio::SourceFs` (`crates/fsio/src/lib.rs`), returning a `SourceFile` wrapper whose underlying file descriptor is opened read-only (`Read + Seek` only, zero write methods).
   - Every disk creation or mutation in production code goes through `mirume_fsio::write::WriteGate` (`crates/fsio/src/write.rs`) or `mirume_fsio::trash::TrashGate` (`crates/fsio/src/trash.rs`).
   - `WriteGate` maintains protected source roots (which always win over allowed roots), refuses symlink escapes, refuses overwrites on export (`RENAME_EXCL` / `create_new`), and restricts writes to:
     - Application Support (`library.sqlite`, `thumbs.sqlite`, upgrade backup/log, `ui_state.json`, reference looks, export presets);
     - `.mirume` project documents (`DELETE` rollback journal + `-journal` + advisory lock);
     - `.mirume-team` sync journals (`segments/`, `claims/c-*.json`, `editing/`);
     - `.mirumestyle` style exports;
     - `.xmp` sidecars (`WriteGate::write_xmp_sidecar` — strictly opt-in via `Settings::{write_xmp_ratings, write_xmp_tags, write_xmp_edits}` which all default to `false`; refused on camera cards and `.immich` roots; foreign `.xmp` sidecars are never mutated on detection or dismissal);
     - user-chosen export/import destinations (or registered `export_folder` subdirectories verified to contain no source media and excluded from all future Pass A scans) and Immich `edits_root` (`*__edit*.{heic,jpg}`).
   - `TrashGate` moves binned originals (and optional `<stem>.xmp` siblings) exclusively to the macOS Trash via `NSFileManager::trashItemAtURL` with reversible `TrashedMove` (`put_back`), refusing camera cards, protected roots, volume mismatches, and Immich roots, and never falling back to `unlink`.
   - Cooperative scan & thumbnail cancellation (`SessionCancelHandle` + `list_root_cancellable` + `VolumeQueue` `CancelToken`) aborts in-flight Pass A/B and thumbnail passes immediately without locking the `Session` mutex and strictly skips `mark_missing` / `mark_scanned` on partial or unmounted-volume runs.
   - `crates/cli/tests/read_only.rs` hashes an entire fixture tree (SHA-256, size, mode, symlink targets, nanosecond `mtime` and `ctime`) before and after full scan, thumbnail, rating, develop, export, upgrade, and team-sync sessions.
2. **LOG correction and live video grading are display-only.**
   - 8 vendor LOG profiles (`Apple Log`, `S-Log2`, `S-Log3`, `V-Log`, `C-Log3`, `D-Log`, `N-Log`, `F-Log2`) and custom `.cube` LUTs apply in `video.wgsl` / `DevelopEngine` on `Rgba16Float` textures during playback; edits are baked only when the user explicitly exports a new video clip (with HDR→SDR highlight rolloff + Rec.709 tagging).
3. **Capture/modification-date ordering & extension classification.**
   - Assets sort by capture date with modification-date fallback (`COALESCE(m.capture_date, f.modification_date)`), or explicitly by `mtime` / filename / rating / file size — never filesystem creation date (`birthtime`). Media kinds classify by extension without per-file OS Launch Services queries.

---

## 2. Workspace Crate Map (17 Crates)

Engine crates never depend on `mirume-ui`. `mirume-ingest` and `mirume-db` never depend on each other; they meet in `mirume-core` and are orchestrated by `mirume-session`.

```text
                       ┌───────────────────┐
                       │    mirume-core    │
                       └─────────┬─────────┘
          ┌──────────────┬───────┼───────┬──────────────┐
          ▼              ▼       ▼       ▼              ▼
     mirume-fsio     mirume-ml   │  mirume-immich   mirume-gpu
          │                      │                      │
    ┌─────┴─────┬────────┬───────┴───────┐        ┌─────┼──────┐
    ▼           ▼        ▼               ▼        ▼     ▼      ▼
mirume-db mirume-ingest mirume-media mirume-raw  grid video develop
    │           │        │               │        │     │      │
    └───────────┴────────┴───────┬───────┴────────┴─────┼──────┘
                                 ▼                      ▼
                          mirume-session          mirume-viewer
                                 │                      │
                                 ▼                      │
                            mirume-cli                  │
                                                        │
                     mirume-ui ◄────────────────────────┤
                         │                              │
                         └──────────────┬───────────────┘
                                        ▼
                                   mirume-app
```

| Crate | Path | Responsibility |
|---|---|---|
| `mirume-core` | `crates/core` | `MediaKind`, `NeutralPath` (NFC `/`), `ObservedFile` / `FileMetadata`, `CommandId` & `Registry`, `SmartAlbumPredicate` (14 fields, 12 operators, Swift `Codable` + Rust JSON), `.mirume-team` wire types & HLC `TeamClock`. |
| `mirume-fsio` | `crates/fsio` | Read-only `SourceFs` (`getattrlistbulk` fast macOS listing), `WriteGate`, `TrashGate` (`put_back`), `VolumeRegistry` & `VolumeWatcher`, and 4 MiB streaming verified `ImportCopier` (`F_FULLFSYNC` + `F_NOCACHE` `Sha256` + `RENAME_EXCL`). |
| `mirume-db` | `crates/db` | Bundled `rusqlite` WAL writer + 4-reader pool, post-commit change feed, Swift GRDB `v13..v22` in-place upgrader (`VACUUM INTO` backup + `zz.rust-owned` sentinel), `.mirume` `ProjectDocument` (`DELETE` journal), `SmartAlbumSqlCompiler`, `RelinkEngine`, `Duplicates`, `CaptureOneCatalogImporter`, albums/groups/tags/notes/snapshots/styles/virtual copies/team triggers. |
| `mirume-ingest` | `crates/ingest` | Parallel BFS Pass A listing (skipping hidden/package/excluded entries, never requesting costly NFS attributes), bounded-read Pass B container/EXIF walker, `CameraCard` scanner, and per-volume `VolumeQueue` scheduler. |
| `mirume-media` | `crates/media` | Embedded RAW preview locator (TIFF/ARW/CR2/CR3/NEF/DNG/RW2/ORF/PEF/RAF), SIMD/TurboJPEG thumbnail pipeline (`thumbs.sqlite`), stream-decoded and ICC-managed stills (`still.rs`: TIFF/PNG/WebP of any file size, 8-bit sRGB preview + full-precision `load_linear_still` for develop and export), macOS `ImageIO` HEIF & `AVAssetImageGenerator` posters, 8-profile LOG math + 3-tier `LogDetector`, `quick-xml` surgical `.xmp` merge, and 48-LRU on-demand `MetadataReader`. |
| `mirume-raw` | `crates/raw` | Crash-isolated `sandbox-exec` `mirume-raw-worker` (`LibRaw::open_buffer` + `unpack()` only), 3/4-channel integer & float Linear DNGs, DNG `WarpRectilinear` & `FixVignetteRadial` opcodes, dual-illuminant mired WB + Gray-Edge `AutoWb`, and tiled `2048² + 16 px` GPU + CPU RCD Bayer / 2-stage X-Trans / exact Monochrome demosaic. |
| `mirume-video` | `crates/video` | Zero-copy macOS VideoToolbox / `AVPlayer` -> `CVMetalTextureCache` -> `wgpu 30` Metal import, 8/10-bit YCbCr + BT.2020 PQ/HLG HDR EDR + 33³ 3D LOG LUT shader, `preferredTransform` `1..=8`, `J/K/L` shuttle, `<`/`>` frame step, and `WriteGate`-gated HEVC / ProRes 422 video exporter. |
| `mirume-ml` | `crates/ml` | Cross-platform vision provider traits (`SegmentationProvider`, `FaceLandmarkProvider`, `FeaturePrintProvider`, `HorizonProvider`), native macOS `objc2-vision` backend, deterministic mock fallback, and PackBits-RLE `thumbs.sqlite` `ai_mask_cache`. |
| `mirume-immich` | `crates/immich` | `ureq 3.6` + `rustls-platform-verifier` Immich client, macOS Keychain `SecretStore`, 15-min delta-sync mirror, NFC/NFD External Library `"Find Mine"` mapper, 1440 px preview resolver, `__edit` publisher, and soft-trash-only Bin (`force: false`). |
| `mirume-gpu` | `crates/gpu` | Headless/windowed `wgpu 30` setup, user-interactive QoS per-window render thread, atomic `update_with_sync` frame commits, `PreMultiplied` `Rgba16Float` + `ExtendedSrgbLinear` HDR swapchain, offscreen scene target + 3-mip Dual-Kawase blur pyramid + instanced WGSL `LiquidGlassPass`, and egui `Compose` pass. |
| `mirume-grid` | `crates/grid` | Pure `GridModel` (`LayoutOptions { top_inset, group_by_day }`, `day_spans`, Swift-parity 4-state `PlaceAnchor` with exact `id_to_index` & height-only `adjustWithoutReflow`, non-strobing `select_marquee_doc_rect`, filmstrip, connected virtual-copy rails, keyboard nav) + 120 Hz `GridRenderer` (256 MB 512² paged texture array with double-buffered stale-while-revalidate zero-flicker cache, multi-pane scissor viewports, `DualThumbnailSource` + `EditedThumbStore`). |
| `mirume-viewer` | `crates/viewer` | Pure `ViewerModel` (`RenditionKey` RAW/JPG cache separation, `canvas_image_rect`, `crop_editing` unveil) + LRU-eviction-resilient `PreviewLoader` + progressive `RawLoader` (`AsShotWbSlot`) + `ViewerRenderer` (instant Frame-0 `ThumbStandInProvider`, 120 Hz matched-rect Hero Zoom + backdrop crossfade, live GPU-sampled 4× Keystone & 6× pixelated Eyedropper circular magnifiers, multi-pane viewports sharing developed `Rgba16Float` textures, `Before`/`Split`/`SideBySide` compare, WGSL `Focus Peaking`, `Clipping`, `11-Zone` hatching, `100% Loupe`, 3×3 readback, live graded video). |
| `mirume-develop` | `crates/develop` | 28-tool Swift-wire `EditRecipe`, `.mirumestyle`, Lightroom `CRSImport`, 256² CoW `TileImage`/`TileMask`, 5-stage GPU + CPU engine (`<= 1/255` parity, RAW vs non-RAW `effective_base_characteristics` & `as_shot_wb`-relative WB), pooled `Rgba16Float` stage caches, post-Stage-1..7 GPU `extended_cache` histogram, 5-slot `.cube` `LutStack` + 20 bundled `spektrafilm` LUTs, unlimited `LayerCompositor` (asymmetric 8-band OKLCh `ColorEditor` partition), `MaskEvaluator` (oriented pre-crop RAW alignment), WGSL `BrushRaster`, 2-scale `Heal`/`Clone`, 3-band `Smoothing`, `Portrait` masks, FP16 `LookMatch2Bv3` neural transfer, and lazy-source Multi-Recipe `ExportPlan`. |
| `mirume-session` | `crates/session` | Headless application coordinator wiring `ingest` (`SessionCancelHandle` cooperative cancellation), `db`, `media`, `develop` (`as_shot_wb`-relative WB solvers), `ml`, `immich` (2-way `ImmichAlbumWriter` & 1440 px preview resolver), `.mirume` projects (scoped roots + 60 s lock heartbeat), `.mirume-team` sync (`spell_in_library` + `.cube` LUT blob sync), and the command runner. |
| `mirume-ui` | `crates/ui` | Custom macOS-grade `egui 0.38` widgets (`EditSlider` v2 with perceptual Mired & OKLCh Hue tracks, capsule segmented pills, vector icons), single-pass floating-only `LiquidGlass` emitters, unified single/multi-pane `WorkspaceTree` (per-pane `PaneSnapshotUi` isolation, focused-pane keyboard routing, traffic-light-cleared draggable `LeafTabBar`, 5-zone `SplitDropGeometry` for tabs + Grid/Filmstrip `DragKind::Asset` & cross-window hover overlays), flush left-edge `52 pt` `DateTimelineScroller`, flat `.bar` `GridHeaderBar`, still-photo & video floating viewer controls, sub-pixel anti-aliased Capture One `Master \| 3-Way \| Shadows \| Midtones \| Highlights` OKLCh Color Balance wheels (round-capped `±60°` Sat/Lightness arcs, `press_origin` handle priority, zero-snap `⌥` `0.1×` trackball & `⌥`-scroll nudge) & `Basic \| Advanced \| Skin Tone` Color Editor, `Layers & Masks`, isotropic `long_edge`-projected canvas `overlays` (incl. GPU Keystone/Eyedropper magnifier reticles & single-click Heal/Clone HUD), 9 modal sheets (`dialogs`), nested `muda` submenus (`MenuBar::resolve`), and 100% EN/DE Fluent localization (546/546 keys). |
| `mirume-app` | `crates/app` | `mirume` desktop binary: multi-window `winit` loop with zero-lag two-pass `render_chrome` + atomic `LayerFrameCommit` sync, AppKit `WinitView` titlebar-drag override (`mouseDownCanMoveWindow` + `_opaqueRectForWindowMoveWhenInTitlebar`), macOS behind-window vibrancy (`NSVisualEffectView` / `NSGlassEffectView` probe), process-wide cross-window tab & asset DnD coordinator, `PersistedWorkspace` (tabs, Viewer `selected_key`, filters & per-scope `PlaceAnchor`s), live `LiveThumbPreviewWorker` for Grid-mode slider drags + Navigator + Histogram, `NSWindow::mouseLocationOutsideOfEventStream` live external Finder drag zone tracking, `NSPasteboard` & `NSDraggingSession`, `NSEvent.pressure` tablet input, `RatingChime`, AppleEvent open-file/Dock-drop handler, Sparkle 2 runtime bridge, and benchmarks. |
| `mirume-cli` | `crates/cli` | Headless command runner (`commands`, `run`, `scan`, `upgrade`, `develop-bench`) printing counts and timings only (safe on confidential libraries) + `tests/read_only.rs`. Second binary `mirume-quality` (`suite`, `render`, `probe`): the Rust half of the develop quality review in `tools/quality` — it writes pictures, so only ever for files handed over for that purpose. |

---

## 3. Five-Stage 16-Bit Linear Float RAW & Develop Pipeline

Every stage runs in unclipped scene-linear / working-linear float (`Rgba16Float` on GPU, `f32` tiles on CPU) with shared parameter structs and automated GPU/CPU parity tests (`<= 1/255` single-stage, `<= 1.5/255` across 14 stacked layers + multi-scale heal):

1. **Stage 0 — RAW Decode & Demosaic (`crates/raw`):**
   - `mirume-raw-worker` unpacks raw sensor Bayer / X-Trans / Monochrome mosaic or 3/4-channel Linear DNG planes inside `sandbox-exec`.
   - `RawGpuPipeline` tiles large sensors into `2048² + 16 px` apron tiles (bounding scratch VRAM to `<= 26 MB` even at 100 MP), applies per-channel black/white levels, pre-matrix WB, dual-illuminant mired-interpolated DNG colour matrices + Bradford D50→D65, and RCD Bayer / 2-stage edge-directed X-Trans / exact 1:1 Monochrome demosaic.
   - **Highlight reconstruction (`crates/raw/src/highlights.rs`, default `HighlightMode::Reconstruct`):** per channel and by value, in white-balanced camera space. A coarse `HighlightGuide` is measured once per frame on the CPU (each channel's real ceiling from the histogram's pile-up; the chromaticity of bright *unclipped* pixels per ~32 px cell, pull-push filled into clipped areas) and bound to the demosaic as a small texture. Per pixel, channels below 90 % of their ceiling are trusted and fix the brightness; clipped ones are raised to the surrounding chromaticity at that brightness, up to 4× the ceiling and never lowered. Where every channel clipped, the surrounding colour is carried inwards unchanged. Unclipped bright colours are untouched (the old mode desaturated anything near the smallest ceiling, which greyed sunsets). `reconstruct()` is mirrored operation for operation in `demosaic.wgsl`.
2. **Stage 1 — Optics & Geometry (`crates/develop/src/optics.rs`):**
   - DNG `WarpRectilinear` & `FixVignetteRadial` opcodes, manual radial distortion & chromatic aberration, `Keystone` perspective homography (`vertical`, `horizontal`, `aspect`, `scale` + `inscribed_crop_rect`), `Straighten` (with Scharr/Hough/MSAC `AutoStraighten`), `Crop`, `QuarterTurns`, and `Flips`.
   - **A warp reads bicubic (`optics::sample_rgba_cubic_cpu`, `sample_rgba_cubic` in `optics.wgsl`):** lens correction, straighten and keystone all read the picture between its texels, and both passes do it with cubic convolution (Keys 1981, `a = −0.5`, the "Catmull-Rom" cubic) over 4×4 texels, kept within the range of the four nearest. Bilinear reading, which this replaced on 2026-12-16, cost a lens-corrected picture up to 14 % of its edge sharpness at 100 % and a fifth to a quarter of its fine detail (`tools/quality`, three pictures); bicubic leaves 96–99 % and about 90 %. The limit is there because the pass works in scene-linear light, where an unlimited cubic undershoots beside a highlight by 7 % of the step and so goes below zero wherever the contrast across a pixel is above 15:1: a black rim. On three real frames the limited cubic kept within 0.7 % of the unlimited one's fine detail. A point on a texel's centre returns that texel as it is, so a plain turn, flip or whole-pixel crop stays exact. With no lateral colour correction the three colours are read once, not three times.
3. **Stage 2 — Spatial Filtering (`crates/develop/src/spatial.rs`):**
   - Two-stage moments cache (`MomentsQuality::Drag` from mip 1 during WB drags, `MomentsQuality::Full` on release/export), self-guided base filter, Aubry 2014 Fast Local Laplacian `Clarity` (unit-strength delta cached so dragging clarity runs 0 compute passes), `Dehaze`, `AdaptiveTone`, 5-band à-trous `Monochrome` Tonal Structure, wavelet luminance / opponent-colour `NoiseReduction`, RAW `Moire`, USM `Sharpening` with threshold & `tanh` halo clamp, and `PurpleFringe`.
   - **Luminance noise reduction is relative to the picture's own noise (`spatial::NoiseModel`):** the denoiser works in `sqrt(y + NR_FLOOR)`, where photon noise is about equally strong at every brightness, on a three-level à-trous pyramid. Before thresholding it measures the noise in that pyramid: mean square of each band per 32 px cell (`noise_stats_cpu`, `nr_noise_stats` on the GPU, read back), the quietest cells of each half stop of brightness taken for flat ones, and a photon-plus-dark-noise line laid through them per band (`fit_noise_model`). Each band's threshold is then the slider (100 = `NR_SIGMAS_AT_100` standard deviations) times the measured strength at the pixel's brightness. Measuring where the denoiser runs puts demosaic, white balance, the colour matrix and a preview's reduced size into the measurement, so one setting means the same at ISO 100 and ISO 6400. A picture too small or too uniform to measure falls back to the fixed strength the denoiser assumed before (`NoiseModel::ASSUMED`).
   - **Colour noise reduction is measured the same way and keeps an area's colour (`spatial::ChromaNoiseModel`):** it works on the scene-linear picture as `[R − G, B − G, luminance]`, linear so that smoothing cannot shift an area's mean colour (a square-root or Lab domain leaves a cast in dark, noisy shadows). A five-level à-trous pyramid (`CNR_LEVELS`, bands at 1 to 16 px; colour noise is coarse and the blotches of a high ISO are the last two) is measured band by band and channel by channel like the luminance one (`chroma_noise_stats_cpu` / `cnr_stats`, `fit_chroma_noise_model`: variance `a · y + b`; the two coarsest bands pool cells 2 × 2 and 4 × 4 so a cell still holds a fair sample; a band that cannot be read follows the finer one). Each band is then kept or dropped per pixel by its energy in both colour channels over the pixel and its eight neighbours at the band's spacing, in units of the measured noise, against the slider (`cnr_band_gain_cpu` / `cnr_shrink`: 100 = `CNR_SIGMAS_AT_100`); a pixel on its own is never judged, which is what leaves no speckle. Luminance is split and kept by the same measure, so the kept bands add up to a smoothed picture whose colour is right for its own brightness, and the result is that colour scaled to the pixel's own untouched luminance (`cnr_reconstruct`): a flat area keeps one saturation however its brightness flickers. Past twice the smoothed brightness (a star, a glint) the rest is added without colour, so a white point on dark blue stays white. On the GPU the pyramid is built once to measure and once more to use, two levels alive at a time, rather than held whole. It replaced a Gaussian blur of OKLab a/b, which at the RAW default left two to thirteen times the v0.1.4 engine's colour noise in flat areas and still blurred fine colour detail more.
   - **Dehaze works at display brightness and keeps outlines:** its dark-channel prior, airlight limits and transmission floor are tuned for a picture as bright as it will be shown. A RAW reaches it before the base curve, about a stop darker, where the same formula pushed midtones under black channel by channel (a hue shift of 13° where the v0.1.4 engine had 2°). `params::dehaze_scene_gain` lifts a RAW by the curve's midtone gain for Dehaze's own purposes and takes the lift out afterwards; it is part of the stage's cache key. The dark channel is the smallest value over a patch and then the largest over the same patch of that, so a dark object keeps its own outline instead of growing a band of "clear" sky that showed as a bright fringe.
4. **Stage 3 — Pointwise Tone, Colour & Film Looks (`crates/develop/src/pointwise.rs`, `lut.rs`):**
   - `BaseCharacteristics` (`Auto`, the DNG default tone curve, SDR/HDR vs `Linear`), Exposure/Contrast, Highlights/Shadows/Whites/Blacks (the zone shape the v0.1.4 engine settled on: both stop short of mid-grey and cannot invert tones; Highlights and Shadows pick their zone from a dedicated *tone base* in the guided coefficients' `zw`, `v²/(v²+eps²)`, smooth across texture and following only large steps, so a lift keeps local contrast; on a RAW the zones sit `RAW_ZONE_OFFSET_STOPS` higher), 2-pass pure-GPU `TonalityProtection`, `ToneLut1024` (4-channel `Levels` + 5-channel `Curves`), `ColorLut361` (8 Basic OKLCh bands + custom hue wedges + `SkinTone`), 4-wheel OKLab `ColorBalance`, B&W 6-hue mixer + Darkroom `Toning`, 5-slot Tetrahedral 3D `LutStack` (1 film base from 20 bundled `spektrafilm` LUTs + up to 4 custom `.cube` LUTs via `LutResolver`, plus `.cube` / `#LUMIXPHOTOSTYLE` export), `LookMatch` (60 coefficients + 33³ OKLab residual), 6-field `VignetteFull`, `BurnEdges`, and 4-style `GrainFull`.
   - **The base curve is the DNG rendering model's (`base_curve.rs`):** the DNG SDK's default tone curve (`dng_tone_curve_acr3_default`, its table under Adobe's DNG SDK licence, notice in the file), applied the SDK's way (`RefBaselineRGBTone`: the curve on the largest and smallest channel, the middle one kept in its place between them), so it changes tone and saturation and leaves hue alone. It is a 1025-entry table bound to the pointwise pass (`base_lut`, binding 6) and carried by `Stage3Plan::base_lut`. **A DNG's own `ProfileToneCurve` takes the default's place:** the RAW stage reads it with the other profile tags (`worker::scan_dng_tags` → `RawMeta::profile_tone_curve`, with `BaselineExposureOffset` added to the baseline exposure), `base_curve::from_profile_points` joins its points the way the SDK does (`dng_spline_solver`) into the same kind of table, and it reaches the engines beside the lens opcodes (`DevelopContext::base_curve`, `DevelopEngine::set_base_curve`, `ExportDevelopContext::base_curve`; the viewer keeps it with the decoded RAW, an export takes it from the unpacked frame). Checked against the cameras' own embedded JPEGs on two public samples (a Sigma fp and a DJI Osmo Action): the tone now matches theirs. Not used: a curve that comes with a `ProfileGainTableMap` (Apple ProRAW), which is made for a picture the gain map has brightened area by area and on its own renders far too dark; such a file keeps the default curve until the gain map is read. Not read yet either: the profile's `ProfileHueSatMap` and `ProfileLookTable`, which is why a saturated red of the Sigma sample comes out pinker than the camera's. Mirume's own additions, because this pipeline does not clip at sensor white: in SDR the input is bent above `BASE_KNEE` (0.75 of sensor white) so reconstructed highlights fit under display white; in HDR the table is followed to `HDR_PIVOT` and a shoulder continues at its slope up to four times display white. Not applied: the SDK's default black subtraction (`Shadows = 5`), which crushed the shadows of the example pictures; Blacks is the user's.
   - **Contrast and Brightness hold both ends (`cpu::contrast_delta`, `cpu::brightness_delta`):** exposure first, then contrast as an S in stops around mid-grey that fades to nothing at display white (2.47 stops up) and near-black (7 down), then brightness as a midtone gamma on the distance below white. Applied one after the other, never summed (their slopes could cancel). The straight slope they replace put a sixth of a finished picture at pure white at Contrast +50. `eval_recipe_pointwise_rgb` (LUT export) and the uniform layers use the same curve.
   - **What a RAW gets when its recipe says nothing (`params::normalized_for_source`):** colour noise reduction `RAW_DEFAULT_COLOR_NR`, luminance noise reduction `RAW_DEFAULT_LUMA_NR` (an explicit `0` is off; the Inspector shows the defaults) and `RAW_CAPTURE_SHARPENING`, to which the Sharpening tool adds. A monochrome sensor's RAW (`CfaPattern::Monochrome`, carried as `monochrome_sensor` by `DevelopContext`, `DevelopEngine` and `ExportDevelopContext`) gets no noise reduction default at all, colour or luminance (owner's decision, 2026-12-16): only what the recipe sets runs. It keeps capture sharpening. The Inspector hides its colour tools by the same kind of evidence, not by the camera's name: `ViewerRenderer` reports through `MonochromeSlot` what the picture's own data says (a RAW's sensor layout once it is unpacked, a finished picture's pixels via `DecodedImage::is_monochrome`), and the name is only the hint until that arrives. A RAW's embedded preview is never asked: a camera may render a colour RAW in black and white. For the same reason the slot keeps the kind of file it read and `MonochromeSlot::for_item` answers only about that kind: a RAW shown through its companion JPEG is a finished picture under the RAW's id, and its pixels say nothing about the sensor. The v0.1.4 engine had both from the system decoder; here they are the pipeline's own. Every stage reads the recipe through `normalized_for_source`, so flags, cache keys and passes agree. Sharpening and the detail bands raise an edge's bright side up to white and no further.
   - **Structure and Clarity's fine band (`spatial::apply_detail_band_cpu`, `sharpen_apply`'s detail branch):** both run in the detail stage, after the pointwise one and before Sharpening. Structure is luminance detail against a plain 3 px blur, midtone-weighted (the guided base it used to read keeps texture as if it were an edge, so the slider did next to nothing). Clarity's Local Laplacian runs on a proxy of at most 1024 px and cannot raise anything finer than a couple of proxy pixels; `params::clarity_fine_band` covers what lies below with a band one proxy pixel wide and the pyramid's range limiter at `CLARITY_FINE_RANGE` of its sigma. A recipe with Local Laplacian clarity therefore always runs the extended pipeline.
5. **Stage 4 — Unlimited Local Layers, Masks, Retouch & Portrait (`crates/develop/src/{compositor,masks,brush,retouch,portrait,look_match}.rs`):**
   - Pre-geometry `MaskEvaluator` (`Full`, `Linear`, `Radial`/`ControlPoint` Bell + Tone/Color Selectivity, `ColorRange`, `LuminanceRange`, WGSL `BrushRaster` over 256² CoW `TileMask`, external `mirume-ml` R8 `Subject`/`People`/`Select`/`Face` masks, boolean `Add`/`Subtract`/`Intersect`, separable FIR Gaussian `feather`, joint self-guided mask upsampling).
   - 2-scale proxy-membrane normalized-convolution `Heal` & `Clone`, 3-band frequency-separation `Smoothing`, `Portrait` face-part layer sync, `below_active_cache` fast interactive active-layer dragging, and on-GPU `M` Red Mask Overlay.
   - `ViewerRenderer` caches developed output by `view_develop_hash` (incorporating the full 28-tool `EditRecipe::content_hash()`, `DevelopPlan` uniforms, `mask_overlay_layer`, `external_masks_serial`, and `lut_resolver_serial`).

---

## 4. 120 Hz Render Thread, Liquid Glass & Color-Grading Guardrail

- **Per-window render thread (`crates/gpu`):**
  - Sleeps at **0 fps / ~0.01% CPU** on a condvar when idle.
  - Swapchain is `Rgba16Float` with `ExtendedSrgbLinear` HDR headroom and `CompositeAlphaMode::PreMultiplied`.
  - When `GlassPrimitive` instances are present (and *Reduce Transparency* is off), the render loop draws `ContentLayer` (multi-pane `GridRenderer` and/or `ViewerRenderer`) into a reusable `Rgba16Float` offscreen scene texture, builds a 3-mip (`1/2`, `1/4`, `1/8`) Dual-Kawase blur pyramid, renders `LiquidGlassPass` (tamed macOS 27 Capsule & continuous Squircle SDF frost with zero 3D lens warp or chromatic dispersion, `1.10×` linear vibrancy, dark/light `SurroundScheme` frost, subtle top-left specular rim, and tight contact shadow — strictly restricted to floating viewer/overlay pills while `GridHeaderBar`, `DateTimelineScroller`, `Sidebar`, `Inspector`, `TabBar`, and modal sheets use flat `.bar` chrome), and composites the `egui` chrome texture over the scene.
  - When zero glass primitives are visible (or when Liquid Glass is disabled / *Reduce Transparency* is active, where `mirume-ui` paints a single solid fallback rect and emits `0` `GlassPrimitive`s), it renders directly to the swapchain with zero extra passes and zero double-painted strokes.
- **Native macOS behind-window vibrancy & Color-Grading Guardrail (`crates/app/src/mac.rs`, `crates/ui/src/theme.rs`):**
  - `mac::configure_window` attaches a behind-window `NSVisualEffectView` (and probes `NSGlassEffectView` on macOS 27+) under `winit`'s Metal view (`NSWindow.isOpaque = false`, `CAMetalLayer.isOpaque = false`).
  - **Strict Color-Grading Guardrail:** Only the **Sidebar** background (`theme::sidebar_surface_fill`) emits translucent premultiplied `alpha < 1.0` so desktop wallpaper vibrancy shines subtly behind navigation. The **Photo/Video Surround** (`ViewerBackground` 5 neutral steps `0 / 51 / 128 / 204 / 255`) and the **Develop / Info Inspector** (`Palette::panel`, `alpha = 255`) remain strictly `alpha = 1.0` neutral opaque so desktop wallpaper hues never bias human chromatic adaptation while grading.

---

## 5. Build, Test, Bundle & Benchmark Commands

Run from `/Users/marco/Projects/mirume-rust` with Cargo on `PATH`:

```sh
export PATH="$HOME/.cargo/bin:$PATH"

# Lint (default workspace + full macOS app features)
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p mirume-app --all-targets --features turbojpeg,libraw --locked -- -D warnings

# Run all 390 workspace unit & headless-GPU integration tests (+ 18 libraw tests)
cargo test --workspace --locked
cargo test -p mirume-raw --features libraw --locked

# Build & sign the self-contained macOS app bundle (bundles mirume-raw-worker,
# 5 Homebrew dylibs into Contents/Frameworks/ with @executable_path/../Frameworks,
# FilmLuts/, LookMatch2Bv3.bin, and verifies otool -L + codesign --deep --strict)
./scripts/rust/bundle-mac.sh
open "build/Mirume Rust Preview.app"

# Headless CLI & benchmarks (prints counts and timings only)
cargo build --release -p mirume-cli
build/target/release/mirume-cli commands
build/target/release/mirume-cli develop-bench --size 100mp --frames 60
"build/Mirume Rust Preview.app/Contents/MacOS/mirume" --bench startup --seconds 1 --warmup 0

# Develop quality review: every edit tool on the pictures in examples/, Rust
# engine beside the frozen v0.1.4 Swift engine, measured (tools/quality/README.md)
tools/quality/quality.py run
tools/quality/quality.py rerun build/quality/runs/<run>   # Rust half again after an engine change
```

---

## 6. Milestone 8 Porting Seams (Windows & Linux)

All engine, database, develop, UI, and workspace crates are already cross-platform Rust + `wgpu 30` + `egui 0.38`. Milestone 8 fills the OS-specific adapter traits:

1. **`crates/fsio`:** Add Windows `FindFirstFileExW` (`FindExInfoBasic`) and Linux `getdents64` + `statx` directory listers alongside `mac.rs` (`getattrlistbulk`), plus Windows `IFileOperation` Recycle Bin and Linux FreeDesktop Trash spec implementations in `trash.rs`.
2. **`crates/video` & `crates/media`:** Add Windows Media Foundation / D3D11 and Linux VA-API / Vulkan hardware decode + LGPL FFmpeg software fallback, and non-macOS HEIF decode/encode backends.
3. **`crates/ml`:** Add an ONNX Runtime (`ort`) implementation of `SegmentationProvider`, `FaceLandmarkProvider`, and `FeaturePrintProvider` alongside `objc2-vision`.
4. **Packaging & Auto-Update:** Signed Windows `.msi`/`.exe` installer, Linux AppImage / `.deb`, and cross-platform release-feed updater check in `crates/app/src/updater.rs`.
