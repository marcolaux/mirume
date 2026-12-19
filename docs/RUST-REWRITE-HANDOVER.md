# Rust rewrite: handover (2026-12-14)

**Owner decision (2026-12-14): Swift development is frozen; Rust (`crates/*`) is the sole active codebase going forward.** The Swift app on `main` (`v0.1.4`) remains read-only as a reference only.

This is where the Rust rewrite stands and how to pick it up. **Milestones M0 through M7.5 (`M7.5a–M7.5e` + Swift-measured B&W preset parity)** (invariant/safety hardening, video/LOG/RAW/Develop fixes, B&W presets overhaul + strictly lazy preview architecture for B&W Styles, B&W Film Stocks, Darkroom Toning swatches & 3D LUTs, verified 0.0–0.1 MAE B&W preset parity against Swift across non-RAW & RAW, GPU/VRAM/120 Hz/DB optimizations, and Develop/Grid/Workspace UX polish) are built and verified across all 17 workspace crates (**Clippy clean** on default and `turbojpeg,libraw`, **428 workspace tests + 18 `libraw` tests passing**, **565/565 EN/DE Fluent keys**, `Mirume Rust Preview.app` v0.2.0 build 10 bundled with `AppIcon.icns`, `en.lproj`/`de.lproj`, and entitlements).

A full code-level review on 2026-12-14 (covering Swift `v0.1.4` vs Rust + Black & White presets) identified concrete P0–P3 gaps—invariant/safety holes, video export & LOG bugs, Develop stage-order & local-layer divergences, B&W preset stacking & thumbnail gaps, macOS release/Sparkle blockers, ~480+ hardcoded UI strings, VoiceOver/AccessKit absence, and GPU/120 Hz/NAS bottlenecks—followed by direct pixel-for-pixel B&W preset measurement against Swift `MirumeDevelop.DevelopEngine` (`crates/develop/tests/bw_swift_parity.rs`). All items in **Milestone M7.5 (`M7.5a–M7.5e` + B&W parity)** are now implemented and verified ahead of **M8 (Windows & Linux beta)**. **LightCraft was judged** (`docs/rust-research/10-lightcraft.md`): vendor named ideas cleanly, never depend on it.

- **Plan & Milestones (`M0–M8`):** [`docs/RUST-REWRITE-PLAN.md`](RUST-REWRITE-PLAN.md)
- **17-Crate Technical Architecture & Developer Guide:** [`docs/RUST-ARCHITECTURE.md`](RUST-ARCHITECTURE.md)
- **Research & Spikes:** [`docs/rust-research/README.md`](rust-research/README.md) (10 area reports), each spike's `README.md`, and [`crates/grid/README.md`](../crates/grid/README.md).

## Where things are

- **Branch:** `rust-rewrite`, checked out as its own worktree at
  `/Users/marco/Projects/mirume-rust`. The main checkout at
  `/Users/marco/Projects/mirume` stays on `main`, because other sessions share
  it. Work on the rewrite only in this worktree.
- **Committed on `rust-rewrite`:**
  - `00b6c8b`: research, spikes, plan, first handover
  - `ad24055`: milestone 0 (workspace, CI, read-only test, commands, egui shell)
  - `2780131`: milestone 1 part 1 (fast listing, Pass A/B ingest, library DB, session, CLI `scan`; LightCraft judged)
  - `de6f82a`: milestone 1 part 2 (`crates/grid` with paged 512² GPU cache, 38 tests, 301k-item benchmarks)
  - `c80cdb9`: milestone 1 grid concurrency fixes (wgpu 30 lazy-zero-fill deadlock fix + stress test)
  - `2917c48`: milestone 1 part 3 (`crates/media` thumbnail/preview extraction into `thumbs.sqlite`, `crates/viewer` `Rgba16Float` viewer, CLI/read-only integration)
  - `b70981e`: milestone 1 part 4 (full app integration: persisted `library.sqlite` + `thumbs.sqlite`, `GridLayer`/`ViewerLayer` wiring, rebuilt `Mirume Rust Preview.app`)
  - `1a13565`: milestone 2 part 1+2 (`crates/media` display-only LOG colour math/3D LUTs & surgical `.xmp` sidecars; `crates/raw` sandboxed LibRaw unpack-only worker + 2D-texture GPU RCD/X-Trans/Monochrome demosaic + CPU parity reference)
  - `b8ca638`: milestone 2 part 3+4 (`crates/video` macOS VideoToolbox/`AVPlayer` zero-copy `CVPixelBuffer`/`IOSurface` -> `wgpu` Metal import, 10-bit PQ/HLG HDR EDR + display-only 3D LOG LUT shader; progressive RAW + video/LOG in `crates/viewer`; `.xmp` sidecar ratings via `WriteGate::write_xmp_sidecar`; `Mirume Rust Preview.app` rebuilt with `turbojpeg` + `libraw` + `mirume-raw-worker`)
  - `7d987d0`: milestone 3 (Swift-era GRDB `v13`..`v22` in-place upgrade with backup/verification/`zz.rust-owned` sentinel, `.mirume-team` shared team journal + sync engine + per-tool edit merge, Sparkle 2 `objc2` runtime updater bridge)
  - M4 (`52171a1`): `crates/develop` non-destructive GPU/CPU edit engine — guided base + Fast Local Laplacian clarity (Aubry 2014, unit-strength delta cached so clarity drag runs 0 compute passes), two-stage moments cache with mip-level-1 white-balance drag preview & full-resolution release refinement, versioned `EditRecipe` (`ProcessVersion::V1`, Swift-compatible canonical JSON preserving unknown Swift groups), 256² copy-on-write `TileImage`/`TileMask`, local masks (linear, radial, luminance range), workgroup-privatised GPU histogram, `WriteGate`-gated tiled export (JPEG/PNG8/PNG16/TIFF16), GPU/CPU parity `<= 1/255` across all 11 tool suites, full `viewer`/`session`/`ui`/`app`/`cli` integration, `mirume-cli develop-bench`, and rebuilt `Mirume Rust Preview.app`
  - M4.5 (`a833e46`, `7440e24`, and Pass 3): full initial macOS UI/UX parity layout on synthetic EXIF JPEGs (`build/parity-photos`)
  - RAW Neutral Colour Parity (`11a8b9d`): fixed double black-level subtraction (`adjust_bl()`), DNG `ColorMatrix` neutral scaling, and LibRaw sensor orientation priority (median **CIEDE2000 0.53–1.66** vs Apple RAW across `.RW2`, `.ARW`, `.DNG`)
  - M5–M7 Full macOS Feature Parity & 120 Hz Liquid Glass (`fb75409`, `e15ac43`, `57ec13a`, `0df79ef`, `d066468`, `69f1004`, `1458692`):
    - **Wave 1 (`e15ac43`):** 28-tool Swift `EditRecipe` schema + `.mirumestyle` + Lightroom `CRSImport`; Linear DNG + dual-illuminant mired matrices + Gray-Edge `AutoWb` + DNG opcodes + 2-stage X-Trans + tiled `2048² + 16 px` GPU demosaic; 14-field/12-op `SmartAlbumSqlCompiler`, `.mirume` `ProjectDocument`, `TrashGate` (`Put Back`), `VolumeWatcher`, `CameraCard`, verified `ImportCopier`, `RelinkEngine`, `Duplicates`, `CaptureOneCatalogImporter`, `quick-xml` surgical `merge_xmp`, 48-LRU `MetadataReader`, 3-tier `LogDetector`; Video `preferredTransform` `1..=8`, `J/K/L` shuttle, `<`/`>` frame step, `Rgba16Float` grading target, and `WriteGate`-gated HEVC/ProRes 422 video export.
    - **Wave 2 (`57ec13a`, `0df79ef`):** Stages 1–3 `crates/develop` (Optics/Keystone/`AutoStraighten`, Clarity/Dehaze/`AdaptiveTone`/7-step `Monochrome` + 12 B&W Styles & 8 Tonings/Anscombe `NoiseReduction`/`Moire`/USM `Sharpening`/`PurpleFringe`, `BaseCharacteristics`, `ToneLut1024`, `ColorLut361` 8 bands + custom wedges + `SkinTone`, 4-wheel `ColorBalance`, `TonalityProtection`, 5-slot Tetrahedral 3D `LutStack` + 20 bundled `spektrafilm` LUTs + `#LUMIXPHOTOSTYLE` `.cube` export, `VignetteFull`, `BurnEdges`, 4-style `GrainFull`, `AutoLight` LM & `WhiteBalancePicker` Newton solvers); unlimited-layer `LayerCompositor`, `MaskEvaluator`, WGSL `BrushRaster`, 2-scale `Heal`/`Clone`, 3-band `Smoothing`, `Portrait` polygon rasterizer, pure-Rust 663k-param FP16 `LookMatch2Bv3.bin` (`LM2B` v3); `crates/ml` (`objc2-vision` + PackBits `ai_mask_cache`); `crates/immich` (`ureq 3.6` + Keychain + `"Find Mine"` + `__edit` publisher + soft-trash Bin `force: false`); and Capture One–style Multi-Recipe `ExportPlan`.
    - **Wave 3 (`d066468`, `69f1004`):** 120 Hz WGSL `LiquidGlassPass` + 3-mip Dual-Kawase blur pyramid + `PreMultiplied` `Rgba16Float` surface + native macOS behind-window vibrancy (`NSVisualEffectView` / `NSGlassEffectView` probe + strict opaque photo/Inspector color-grading guardrail + *Reduce Transparency*); multi-pane `GridRenderer` & `ViewerRenderer` + WGSL Focus Peaking (`P`), Clipping (`W`), 11-Zone hatching, 3×3 pointer readback, `SideBySide` compare & live graded video; recursive `WorkspaceTree` (`LeafTabBar`, `SplitDropGeometry`, tear-off secondary windows, Linked Grid↔Viewer `⌥⌘L`); multi-scope Sidebar, 6-tier `GridHeaderBar`, marquee selection, 9 modal sheets (`dialogs.rs`), 7-Tab Advanced & 6-Section Easy Inspector, unlimited `Layers & Masks` UI, 120 Hz on-canvas tools (`overlays.rs`), `EditSlider` v2, `Rgba16Float` `DevelopEngine` texture pooling & pure-GPU tonality reduction, Swift byte-for-byte `content_hash()` parity, `RatingChime`, `NSEvent.pressure`, rich `NSPasteboard`, German `Event::Text` shortcuts, 100% EN/DE Fluent parity, and bundled `FilmLuts/` + `LookMatch2Bv3.bin`.
    - **Live-runtime wiring audit & polish (`1458692`):** 28-tool `view_develop_hash` + live external AI R8 masks / custom `.cube` `LutResolver` / `M` Red Mask Overlay / DNG opcode forwarding in `ViewerRenderer`; `⌘E` / Export wired to Capture One–style Multi-Recipe Export Sheet dispatching full-res 16-bit sandboxed RAW (`ExportSource::RawFile`) & Video (`ExportSource::VideoFile`); and live `DualThumbnailSource` + background `EditedThumbStore` updates across every edit commit/undo/redo/sync (`\` instant original/edited grid toggle) (**312 workspace tests passing, Clippy clean**).
    - **Architecture documentation (`ac42284`):** Added 17-crate `docs/RUST-ARCHITECTURE.md` and synchronized `CLAUDE.md`, `README.md`, `RUST-REWRITE-HANDOVER.md`, and `RUST-REWRITE-PLAN.md`.
    - **Post-M7 Swift v0.1.4 Deep Parity Audit & Polish — Waves A–E (`ba65c29`, `1c35472`, `34d6827`, `f2b4346`):**
      - **Wave A (`ba65c29` — Engine, Grid, Develop, Viewer, Video, ML, Core, FSIO, DB & Session):** Tamed `liquid_glass.wgsl` (eliminated 4.25 px 3D lens warp, chromatic dispersion, and harsh Fresnel glare); added `GridModel` `LayoutOptions { top_inset, group_by_day }`, `day_spans`, non-strobing `select_marquee_doc_rect`, and cropped/90°-rotated `render_edited_thumbnail_jpeg_with_context`; fixed RAW vs non-RAW `effective_base_characteristics` & relative `as_shot_wb`, post-Stage-1..7 GPU `extended_cache` histogram, portrait RAW (`orientation 2..=8`) local mask alignment, lazy `ExportSource::{LazyRaw, LazyImage}` + `ExportDevelopContext`, TIFF/HEIC/ImageIO EXIF + strip-tag filtering; fixed `PreviewLoader` LRU eviction recovery, cropped/rotated viewer aspect & `crop_editing` unveil, `AsShotWbSlot`, live GPU 1:1 `100% Loupe`, `VideoLinearCache` reuse, paused video seek wakeup, HDR→SDR video export rolloff + Rec.709 tags, `.Accurate` `VNGeneratePersonInstanceMaskRequest` + OKLab bilateral saliency fallback; added `ColorLabel::Pink`, virtual copies in `Library::rich_grid_rows` + VC triage columns, binned/missing count exclusion, `update_smart_album_preserving_parent`, volume-UUID unmount & `export_folder` scan guards, read-only `.xmp` ingestion + `dismissed_foreign_xmp` + opt-in `write_develop_xmp_sidecar`, `{DD}` & `sample_hash_v2` card deduplication, `.mirume` project root scoping + lock heartbeat, Immich 2-way `ImmichAlbumWriter`, and Team Sync `spell_in_library` + `.cube` LUT blob sync.
      - **Wave B (`1c35472` — Full `crates/ui` Rewrite):** Flat `.bar` chrome (no 3D `GlassCard` on `GridHeaderBar` or timeline), flush **left-edge** `52 pt` `DateTimelineScroller`, pixel-exact shared `tiles_rect`, `"pink"` label, `SortMode::Size`, `[Sidebar][+]` menu, two-zone `FinderDropOverlay`, internal Grid drag-to-Album vs Finder drag-out; Capture One `Master | 3-Way | Shadows | Midtones | Highlights` OKLCh Color Balance (`+Y = UP`, peripheral Sat/Lightness arcs, `⌥` `0.1×` fine drag), `Basic | Advanced | Skin Tone` Color Editor + pie-wedge `HueRangeEditor`, negated `Highlights`, graphical `LevelsEditor`, unlocked `CurveEditor` endpoints, Burn Edges `All`, LUT search/categories/pinning/stock notes, LookMatch paste/selected, Portrait Find Faces & face selector, `sqrt` histogram + multi-zone strip + Focus Peaking strength popover, Navigator `edited_preview_tex`, non-duplicating quick-mask buttons + layer reorder, Multi-Selection Inspector (3 rotated cards, tag counts, EXIF ranges), `[0, 1]²` photo-space canvas overlays + Control Point `LayerSliderStack`, nested `Image ▸ Rate` & `Image ▸ Color Label` `muda` submenus (`MenuBar::resolve`), 28-tool `PasteEditsSheet`, LOG-domain `ExportLutSheet`, `SmartAlbumEditorSheet` (`Rejected`, `Pink`, live count), `CaptureOneImportSheet` root mappings, `DuplicatesSheet` keeper/remove, 3-tab `SettingsSheet` (opt-in `.xmp` defaults `false`), and 546/546 EN/DE Fluent keys.
      - **Wave C/D (`34d6827` — `crates/app` Wiring & Self-Contained `bundle-mac.sh`):** Wired all 38 new UI `Action`s, `⌘Z` triage batch undo/redo, VC/RAW+JPEG grid rails & companions, context-aware exports, and upgraded `scripts/rust/bundle-mac.sh` to bundle and rewrite all 5 Homebrew dylibs (`libraw_r.25`, `libturbojpeg.0`, `libomp`, `libjpeg.8`, `liblcms2.2`) into `Contents/Frameworks/` (`@executable_path/../Frameworks/...`) with inside-out signing and `otool -L` / `codesign --deep --strict` verification.
      - **Wave E (`f2b4346` — Final Cross-Crate Parity Audit & Polish):** Cooperative lock-free scan/thumbnail cancellation (`SessionCancelHandle` + `list_root_cancellable`, never marking unscanned files missing); `mac::window_mouse_position_pts` live external Finder drag cursor tracking (`FinderDropOverlay` left/right highlight at 30–60 fps); `MenuBar::resolve` submenu argument dispatch + dynamic menu command enabling + `Image ▸ Reset Edits`; live coalesced `LiveThumbJob` submission during Grid-mode slider drags (updating Grid tiles, Navigator, and CPU Histogram live); JPEG SOF dimension parsing in `EditedThumbStore::aspect` for 1:1 cropped/90°-rotated tile selection/badge alignment (and removal of duplicate VC top rail); `DateTimelineScroller` true document-fraction scrub math; multi-pane Split View per-pane ID isolation, unfocused click-to-focus, and non-overlapping `Link` pill vs `StatusStrip`; single-pass solid glass fallback under Reduce Transparency; continuous Stage 3 non-RAW `Black & White` OKLCh LUT + removal of spurious B&W Balance slider; local-layer 8-band `ColorEditor` asymmetric raised-cosine partition of unity (CPU + WGSL); `as_shot_wb`-relative RAW WB Eyedropper & Auto WB + `6500 K` local-layer WB baseline; and isotropic `long_edge`-projected Radial/Control-Point/Brush/Heal canvas overlays (**341 workspace tests + 18 `libraw` tests passing**).
      - **3-Way Color Balance Wheel & Color Tab Polish (2026-12-14):** Rebuilt `color_balance_wheel`, `show_hue_range_wheel`, and `show_tab_color` (`crates/ui/src/inspector_tabs.rs`) plus `SliderGradient::Hue` (`crates/ui/src/widgets.rs`) and `UiPrefs` (`crates/app/src/prefs.rs`) for 1:1 macOS Swift (`ColorControls.swift` / `EditColorTools.swift`) and Capture One / DaVinci Resolve grading fidelity:
        - **Symmetric 3-Way pyramid & responsive full-column sizing:** Fixed the `ui.vertical_centered` + `ui.set_width(diameter)` bug that slammed `Midtones` (and single-zone wheels) flush-left; removed the `106 pt` wheel clamp so all three 3-Way wheels scale symmetrically across the full column (`~126 pt` at default `292 pt` width, up to `168 pt` at `400 pt`; `220 pt` on single-zone tabs); and removed the spurious `Master Tint / Hue / Luma` sliders below the `3-Way` triad.
        - **Sub-pixel anti-aliased OKLCh rings & round-capped gradient arcs:** Replaced unfeathered raw `Mesh` rings, the muddy 48-triangle inner disc mesh, and 20 butt-capped `line_segment` arc chunks with `1 px / ppp` premultiplied-alpha feathered 120-step OKLCh hue rings, a crisp dark neutral grading disc (`white: 0.11`) with subtle crosshairs and translucent-at-rest puck, and seamless curved-capsule Saturation (`180° ± 60°`) & Lightness (`0° ± 60°`) gradient arcs with orthonormal semicircular round endcaps.
        - **Zero-jump Capture One / DaVinci Resolve wheel interaction:** Classifies drags at mouse-down `press_origin()` with priority arc-handle hit-testing (so inward drags on Saturation/Lightness handles never hijack the color puck), preserves puck grab offset on direct puck grabs, supports `⌥` (`0.1×`) fine relative trackball gearing with zero-snap mid-drag re-anchoring on `⌥` release, adds `400 ms`-coalesced `⌥`-scroll wheel nudging, and double-click zone resets preserving hue angle.
        - **Capsule segmented pill, perceptual OKLCh Hue slider, Easy→Advanced routing & prefs:** Upgraded `compact_segmented_row_marked` to a macOS capsule pill (`Master | 3-Way | Shadows | Midtones | Highlights` with full titles, smooth font scaling/ellipsis, and active-modification dots), switched `SliderGradient::Hue` from HSV to perceptual OKLCh (`L = 0.72, C = 0.14`) so Hue tracks match the OKLCh wheels, routed Easy mode's `"Show in Advanced"` directly to the active tool's tab (`AdvancedEditTab::Color` for Color Balance / Color Editor), and persisted `color_balance_tab` & `color_editor_tab` in `ui_state.json` (**342 workspace tests + 18 `libraw` tests passing**).
      - **Interactive Polish, Atomic Frame Sync, Workspace DnD & Full Swift Parity Sweep (2026-12-14):**
        - **AppKit titlebar-drag fix & top-bar drag hygiene (`crates/app/src/mac.rs`, `crates/ui/src/{grid_ui,workspace_ui,sidebar,inspector,chrome}.rs`):** Overrode both `-[WinitView mouseDownCanMoveWindow]` (`NO`) and `-[WinitView _opaqueRectForWindowMoveWhenInTitlebar]` (`view.bounds()`) with immediate WindowServer drag-region invalidation so top-band (`y = 0..32 pt`) interactions (Grid scale slider, tabs, search bar, header buttons) never hijack into window movement; fixed `Sense::click()`-over-`Sense::click_and_drag()` hijacking across all 5 header bands, fixed `render_tile_size_row` RTL icon inversion, and added smooth traffic-light / floating corner-chrome clearance to `LeafTabBar`.
        - **Zero-flicker live Grid editing & atomic 120 Hz frame sync (`crates/grid`, `crates/gpu`, `crates/app/src/{layer,main}.rs`):** Replaced destructive pre-decode `evict_id` with double-buffered stale-while-revalidate + per-ID generation counters & `last_aspect` retention in `GridRenderer`/`AtlasPool`; added `WindowRenderer::update_with_sync` + `LayerFrameCommit` + zero-lag two-pass `render_chrome` eliminating the 60 Hz title-vs-thumbnail desync during window/grid resize & sidebar animation and Mode A/B handoff races.
        - **Swift-parity `PlaceAnchor` scroll anchoring (`crates/grid/src/{model,layout,selection}.rs`, `crates/app/src/{workspace,prefs,main}.rs`):** Replaced fragile `(key, id)` binary search with exact `id_to_index` O(1) lookup, ported Swift's 4-state `PlaceAnchor` (`Top`, `Bottom`, `Item`, `ItemAtTop`) with visible-selection center priority, sparse-viewport search, height-only `adjustWithoutReflow`, and persisted per-tab/per-scope scroll anchors + Viewer `selected_key` + `GridFilter` via `PersistedWorkspace`.
        - **160 ms Matched-Rect Hero Zoom & RAW/JPG `RenditionKey` (`crates/viewer`, `crates/app/src/{layer,main}.rs`):** Keyed `PreviewLoader`, `RawLoader`, `ViewerRenderer::gpu_cache`, and `DevelopSourceKey` by `RenditionKey` (eliminating RAW↔JPEG companion cache collision), persisted `preferred_jpeg_companion` + companion EXIF orientation + secondary split viewer companion support, added instant `ContentThumbStandIn` Frame-0 thumbnail seeding (zero grey 3:2 flash), and implemented a 120 Hz matched-rect Hero Zoom + cubic ease-out backdrop crossfade (`Reduce Motion` aware).
        - **Unified Workspace Tabs, 5-Zone Split/Asset Drop Zones & Cross-Window DnD (`crates/ui/src/{workspace_ui,chrome,grid_ui,viewer_ui}.rs`, `crates/app/src/{workspace,main}.rs`):** Unified single- and multi-pane windows onto `LeafTabBar` + `SplitDropGeometry`, fixed rightward tab-reorder off-by-one, wired `DragKind::Asset` for Grid thumbnails and Filmstrip tiles, added process-wide cross-window tab & asset hover/transfer/tear-off at screen drop coordinates, isolated per-pane `PaneSnapshotUi` overlays for unfocused split panes, and fixed unfocused-pane tab-bar actions (`+`, Duplicate, Split, Close Other Tabs).
        - **Triage, Shortcuts, Viewer & Develop Parity + GPU Magnifier Reticles (`b637c58`):** Looped `↑` rating `0→1→2→3→4→5→0` with rejected clearing & active-Viewer targeting; fixed modal `Esc` hijacking, focused-pane split keyboard routing, Viewer `Tab` swallow, trackpad vs. discrete mouse-wheel Fit stepping, video `,`/`.` (±5 s) vs. `<`/`>` (±1 frame) + `J/K/L` HUD sync, `⌥↑/↓` day navigation, `⌘Y` Compare, `⇧⌘N` New Album, `⌘1–9` tabs, Grid `U`/`6–9` toggle, still-photo bottom viewer controls (Compare, Surround BG, Zoom, Focus Mode, Filmstrip Pin), Custom `.cube` LUT application, Portrait multi-face sliders & per-face masks, `H` Heal/Clone auto-retouch layer + single-click spot heal + HUD bar, AI Select `- Exclude`, `M` mask visibility gating, Linear/Radial mask auto-creation + arrow nudging, Team Claim persistence, Immich default `__edit` root, Sidebar Shift-click range, Multi-Selection `"pink"` label, Grid marquee autoscroll alignment, and live GPU-sampled 4× Keystone & 6× pixelated Eyedropper circular magnifiers (**390 workspace tests + 18 `libraw` tests passing, 0 Clippy warnings**).
      - **Milestone M7.5 (`M7.5a–M7.5e`) Production Hardening, Lazy Previews & Swift-Measured B&W Preset Parity (2026-12-14):**
        - **M7.5a–M7.5e:** Closed `WriteGate`/`TrashGate`/foreign-XMP holes, UUID temp files, Tier 2/3 scan identity & symlinked NAS path preservation, `⌘Q` clean shutdown, macOS release bundle v0.2.0 build 10 (`AppIcon.icns`, `en.lproj`/`de.lproj`, entitlements); full `DevelopEngine` + custom `.cube` + HLG OOTF + per-clip LOG + tolerant scrub video pipeline; LibRaw mirrored flip & `highlight_recovery`; `MonochromeStyle::applied_clean` + 6 classic B&W film stocks (`BwFilmStock`) + strictly lazy-on-activation preview engine (`crates/app/src/look_previews.rs`) for B&W Styles, B&W Film Stocks, Darkroom Toning swatches, and 3D LUTs with `<1 ms` hover-to-preview & zero background work/VRAM when collapsed; GPU/VRAM/120 Hz/DB/battery-saver optimizations (`crates/app/src/power.rs`, `SpatialGpuPass` scratch pooling, `LiquidGlassPass` idle target release, `Arc<[SessionItem]>` sharing, `update_hook` short-circuit, SQLite indexes); and Develop/Grid/Workspace UX polish (565/565 EN/DE Fluent keys).
        - **Swift-measured B&W Preset Parity (`crates/develop/tests/bw_swift_parity.rs`):** Measured all 12 built-in `MonochromeStyle` presets pixel-for-pixel against Swift's `MirumeDevelop.DevelopEngine` and fixed all 5 measured divergences: (1) Vignette Finish routing (`has_extended_finish` for any extended stage + Swift 1.5 EV radii/feather fast-path in `common.wgsl`/`cpu.rs`); (2) `AdaptiveTone` full-width `3σ` pyramid Gaussian (`768 px` proxy, half-pixel mirror, fixing 64 px truncation) & `MonochromeStructure` pre-`AdaptiveTone` `origin` packing in `structure_smooth`; (3) RAW stage order running `BaseToneCurve::Auto` before `AdaptiveTone`/`MonochromeStructure` + full pre-protection Stage 3 (incl. B&W 6-hue mixer) in CPU & pure-GPU `TonalityProtection` extremes; (4) mipmapped trilinear `extended_cache` sampling in `view.wgsl`/`gpu.rs` (eliminating Fit-view grain aliasing: `Pushed` 0.25× Fit StdDev `15.09 → 10.06` vs Swift `10.35`); and (5) true `render_scale` threading into `DevelopContext` and `look_previews.rs`. Result: all 12 styles dropped to **0.0–0.1 MAE / ≤ 1.0 P95** vs Swift across both non-RAW & RAW (`LowKey` non-RAW `25 → 1` P95, RAW `49 → 0` P95; `HighKey` RAW `26 → 0`; `Dramatic` RAW `15 → 0`), with **≤ 1/255 max** Rust CPU/GPU agreement (**428 workspace tests + 18 `libraw` tests passing, 0 Clippy warnings**).

  Commit with the CLAUDE.md form `git add <paths> && git commit -m "…" -- <paths>`.
  Nothing is pushed: the first CI run on GitHub needs a push, which the user
  must approve.
- **Quick commands** (run from `/Users/marco/Projects/mirume-rust`):
  - Workspace tests: `export PATH="$HOME/.cargo/bin:$PATH" && cargo test --workspace`
  - M0 preview app (already bundled): `open "build/Mirume Rust Preview.app"` (rebuild: `scripts/rust/bundle-mac.sh`)
  - M1 grid host (301k synthetic items, `turbojpeg`): `build/grid-results/grid_host-turbo --library build/grid-library --decoder turbo`
  - M1 read-only scan benchmark: `build/target/release/mirume-cli scan <folder> --library build/m1-test/library.sqlite --repeat 2`
- **Build output and results** all live under `build/`, which is git-ignored:
  - `build/target`: the workspace's Cargo target (`.cargo/config.toml`).
  - `build/m0-results`: the M0 benchmark logs.
  - `build/m0-library`: a synthetic 2,000-file library for screenshots and benches.
  - `build/spike-target`: the shared Cargo target. Each spike's `.cargo/config.toml` points there.
  - `build/spike-results/<spike>`: result files and screenshots.
  - `build/grid-library`: the 15 GB synthetic library.
  - `build/grid-results`: the M1 grid benchmark binary and logs.
  - `build/m1-tree`: a 300,000-file synthetic folder tree (1.8 GB) for the
    scan benchmark; `build/m1-*` holds its libraries and results.

  All of them are on the `SAFE-TO-DELETE.txt` list. Every number that matters is
  copied into the READMEs, so losing them costs only a rerun.
- **Cargo is not on PATH:** run `export PATH="$HOME/.cargo/bin:$PATH"` first.

## Rules that apply to this work

These come from the user, and the CLAUDE.md invariants apply unchanged.

- **The NAS is confidential and irreplaceable.** The pictures on it are client work.
  - Never open, decode, view, screenshot or upload any image or video from the NAS or from a library source folder.
  - Never print or pass on its file or folder names.
  - Do not hand any of it to subagents or external services.
  - Anything run against the NAS must be read-only by construction **and** run under `sandbox-exec -p '(version 1)(allow default)(deny file-write*)'`; `spikes/scanbench/run-readonly.sh` does this.
  - Print counts and timings only.
  - Touch only a path the user names.
- **Synthetic or debug images only** for spikes. The grid, edit and video spikes generate their own.
  - **One exception.** On 2026-12-12 the user approved the RAW files of the Swift debug build's library for the RAW spike. The NAS rules above were applied to them unchanged:
    - read-only and sandboxed;
    - pictures in memory only, over a pipe;
    - numbers only, never names or images.
  - Some of those files are on the NAS. The path list exists only in the session scratchpad.
- **Screenshots:** capture only our own test window, with `screencapture -x -o -l <window_number>`; the hosts print their window number. Never capture a whole display.
- **Testing is Mac-only for now.** Windows and Linux are built for, but they will be tested only once beta testers arrive. Do not plan work that waits on them and do not ask for a machine; label results as Mac-only evidence.
- **Mobile is out of scope for now**, but keep it possible: do not pick things that rule it out without saying so.
- **Shared formats stay platform-neutral.** This covers the team journal, sidecars and exports: JSON, `/` paths in NFC, specified hashes, versioned formats. No bookmarks or plists.
- **Agents do not delete files.** Put leftovers on the list with `python3 scripts/leftovers.py add --reason "…" <path>`. It accepts only `build/`, `.build` and `/tmp` paths. `rm -rf` is refused by permissions anyway.

## What was decided, and what is still the owner's call

- **Settled by measurement:**
  - The grid, the viewer and the edit canvas are our own wgpu renderers in crates that do not depend on the UI toolkit.
  - The display surface is `Rgba16Float` with `ExtendedSrgbLinear`. 8-bit is a no-go for a professional tool; the user said so.
  - The spikes use wgpu 31.0.1; **the app uses wgpu 30**, because egui-wgpu 0.38 is on 30 (settled in M0).
- **Decided by the owner on 2026-12-12: yes to every recommendation.** The
  reasons are in the plan, section 1.
  1. **UI toolkit:** the recommendation is now **egui, direct layout**, with
     GPUI as the fallback and Slint dropped. The reasons:
     - egui is as fast as GPUI and can drive 120 Hz;
     - it needs no platform-specific hosting;
     - its licence is the simplest.

     The milestone 0 gate still checks Mac feel and frame pacing. If the
     gate fails, GPUI takes over.
  2. **HEVC:** OS decoders first, then an LGPL FFmpeg build.
  3. **RAW:** one pipeline everywhere, with **LibRaw as the decoder**
     (confirmed after a four-engine comparison; relayed from the RAW
     side-chat session). LibRaw only decodes (`unpack()` and metadata) in the
     sandboxed worker; demosaic, colour, highlights and tone are our own GPU
     pipeline. rawler as a fallback decoder is an open option, not decided.
  4. **Swift-era libraries:** upgrade them in place.
  5. **Mobile:** not now, answered by the user.

## Milestone 0 (2026-12-12)

### What is built

The workspace root is this worktree (`Cargo.toml`, `members = ["crates/*"]`).
The spikes stay separate workspaces.

| Crate | State |
|---|---|
| `core` | `MediaKind` by extension; `NeutralPath` (NFC, `/`); the command registry: `CommandId`, `CommandSpec` with shortcut and scope, `Registry`, the catalogue of 25 commands, `parse_line`. |
| `fsio` | `SourceFs` with read-only `SourceFile` (Read + Seek only); `LocalFs`; `walk()`; `WriteGate`, the single write allow-list (protected roots win, no overwrite, symlink escape refused). |
| `session` | Library roots, scan (64 KiB head read per file, sorted by mtime), selection, viewing. Every Session-scope command has a handler. |
| `cli` | `mirume-cli commands` and `mirume-cli run (<script>\|-\|-e '<cmd>'…)`, printing JSON lines. Its `WriteGate` allows nothing. |
| `cli/tests/read_only.rs` | The fixture test: nested folders, NFD names, a 12 MB DNG, sidecars, hidden files, symlinks (file, folder, dangling), a 0444 file. Size, SHA-256, mode, link target, mtime and ctime in ns, before and after a full scripted session. A second test proves the snapshot catches a rewrite with restored mtime and an `xattr -w`. |
| `gpu` | `GpuContext` (made headless on a background thread at launch); `WindowRenderer`, one render thread per window with an `Rgba16Float` + `ExtendedSrgbLinear` swapchain; the `Layer` trait; the chrome compose pass; frame stats; the spike's test pattern. |
| `ui` | egui chrome: unified toolbar band, sidebar, inspector, item list, viewer strip, empty state, drop overlay, Settings and About; macOS palette and SF Pro; Fluent English and German; a `muda` menu bar built from the catalogue. |
| `app` | The `mirume` binary: windows, menus, drag in (folders) and out (copy-only `NSDraggingSession`), AccessKit, benchmarks. |
| `db`, `ingest`, `media`, `raw`, `video`, `grid`, `viewer`, `develop` | Empty shells. |

Also new:
- `.github/workflows/rust.yml`: build, test and clippy on macOS; build and
  compile tests on Windows and Linux. Not yet run on GitHub (nothing pushed).
- `scripts/rust/m0-bench.py`: the startup, idle and pacing measurements.
- `scripts/rust/bundle-mac.sh`: builds `build/Mirume Rust Preview.app`.
- `clippy.toml`: allows `unwrap` in tests.

**Checked here:** `cargo test --workspace` passes; clippy is clean; `cargo
check --all-targets` passes for `x86_64-pc-windows-msvc` and
`x86_64-unknown-linux-gnu` (compile only; Mac-only evidence otherwise).

### Running and debugging

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release -p mirume-app -p mirume-cli
build/target/release/mirume --open build/m0-library      # a window with a library
build/target/release/mirume-cli commands                  # the catalogue as JSON lines
build/target/release/mirume-cli run -e 'library.add-folder build/m0-library' -e library.scan -e library.status
```

App arguments:
- `--open <folder>` adds a folder and scans it.
- `--exec '<command line>'` runs a command at launch.
- `--sdr` forces an 8-bit surface; `--test-image` opens the viewer on the test pattern.
- `--screen hdr|sdr` picks the display with the most or least EDR headroom.
- `--bench startup|idle|pacing --seconds S --warmup W [--chrome anim]` prints
  one `RESULT {json}` line and quits.

Environment switches, all off by default:

| Switch | Does |
|---|---|
| `MIRUME_TRACE_STARTUP` | Startup stage timings from `main`. |
| `MIRUME_DEBUG_REPAINT` | Every chrome frame, the window event or egui cause behind it, and timed repaints. |
| `MIRUME_DEBUG_LAYOUT` | Chrome layout rectangles. |
| `MIRUME_PROBE_HITTEST` | Which AppKit view receives clicks in the toolbar band. |
| `MIRUME_NO_TOOLBAR` | Leave out the empty unified `NSToolbar`. |
| `MIRUME_DIAG_NO_CHROME_PASS` | Draw the photo without composing the chrome (pacing diagnosis). |

Screenshots: the app prints `window_number N` on stderr; capture only that
window with `screencapture -x -o -l N`.

### How the frame loop works

- The render thread sleeps on a condvar unless something changed or the layer
  animates. It draws the layer into the content rect, then composes the chrome
  texture over the window, and presents.
- The main thread runs egui only when the chrome is dirty. It renders into an
  `Rgba8Unorm` texture and hands it over with a ticket. It renders at most one
  chrome frame per presented frame: a present hook wakes the event loop when
  the ticket is shown.
- A resize draws the chrome at once and waits up to 40 ms for its present, so
  the window edge and its contents move together.
- The main thread never blocks on the first present. Metal reports `Occluded`
  until AppKit has updated the window's occlusion state on the main thread.

### Results (M2 Max, macOS 27.2, built-in XDR display at 120 Hz)

Run with `scripts/rust/m0-bench.py startup|idle|pacing` after
`cargo build --release -p mirume-app`. All numbers are Mac-only evidence.

- **Idle: pass.** 0 frames and 0.007–0.011 % CPU over 20 s, with an empty
  window and with the 2,000-item library listed.
- **Startup: pass.** The window appears 133–154 ms after spawn (median 137 ms
  of 8); the first frame is on screen 200–320 ms after `main`. The first
  launch of a freshly built binary takes about 0.55 s while macOS checks it.
- **Frame pacing against the GPUI host, interleaved, 18 rounds:**
  - **Quiet machine: pass.** With a still toolbar, 9–15 late frames in 20–30 s
    against GPUI's 11–15. With animated chrome, 1–19 against 5–11.
  - **Under background load (other processes at about 100 % CPU): mixed.**
    - Late-frame count: ours misses more single refreshes, 100–314 against
      59–148 with a still toolbar and 140–347 against 119–257 with animated
      chrome.
    - Worst gaps: our longest was 27 ms after the priority fix; GPUI stalled
      for 45–84 ms in 7 of 18 runs.
  - **Ruled out:** the chrome pass. Without it the counts were the same:
    154 and 169 against 100 and 227 with it.
  - **Fixed along the way:** the render thread now runs at user-interactive
    QoS.
  - **Not yet tested:** wgpu 30 (ours) against 31 (the GPUI host).
- **Chrome cost on the main thread:** p50 0.2–0.3 ms per frame quiet, about
  1.2 ms under load; animated chrome runs at 54–60 fps.

### Lessons from M0

- **`Surface::configure` fails if another thread submits meanwhile.** wgpu
  waits for the queue to drain; a chrome submission from the main thread
  during a resize made it fail ("Failed to wait for GPU to come idle") and
  panicked the render thread. `gpu::configure` catches it with an error scope
  and retries.
- **A frame-rate readout can keep itself alive.** Its own redraw is a
  presented frame, so at a low threshold it re-triggered every half second
  at idle. It now shows only at ≥10 fps.
- **AppKit menus take ⌘ keys before winit**: winit's view has no
  `performKeyEquivalent`. The Edit menu therefore injects egui's Copy, Cut,
  Paste and ⌘A/⌘Z events itself.
- **egui's `show_rows` adds the item spacing to the row height.** Set it to 0
  before the ScrollArea, or the list draws too few rows.
- **Cargo does not track `clippy.toml`.** After changing it, touch the sources
  or clippy reports stale results.
- **An empty unified `NSToolbar`** centres the window buttons in a 52 pt band;
  clicks in the band still reach winit's view (checked with
  `MIRUME_PROBE_HITTEST`).

### The owner's Mac-feel trial (the go/no-go)

Build and open it:

```sh
cd /Users/marco/Projects/mirume-rust
scripts/rust/bundle-mac.sh
open "build/Mirume Rust Preview.app"
```

It reads only what it is given and writes nothing. Use a folder of test
pictures, not client work.

**Checked here:** startup, idle, pacing, the layout in English and German,
the toolbar hit test, AccessKit attached. **Not checked here** (it needs real
input on your desktop):
1. **Menus:** File, Edit, View, Go, Window, Help, with shortcuts shown. Switch
   the language in Settings (⌘,) and the menus follow.
2. **Folders:** ⌘O and drag a folder onto the window; the list fills, sorted
   oldest first.
3. **Keys:** ← → Home End select; Space opens the viewer; Esc returns;
   ⌃⌘S and ⌥⌘I toggle the sidebar and inspector.
4. **Drag out** a file from the list to Finder: it copies, never moves; the
   Trash refuses it.
5. **Text:** the search field and the inspector notes. Try copy, paste, undo,
   ⌘A, and an IME (Japanese or the ⌥ dead keys, e.g. ⌥U then u for ü).
6. **Look:** switch Dark and Light, and the accent colour, while it runs.
7. **Windows:** ⌘N for more windows, ⌃⌘F full screen, double-click the
   toolbar to zoom, resize by the edges.
8. **VoiceOver** (⌘F5): the toolbar buttons, the list and the inspector
   should be read out.
9. **The viewer** shows the spike's test pattern, not your picture: nothing is
   decoded until M2. ⌥⌘T animates it under the chrome, and the readout shows
   the frame rate.

**Go:** M1 starts on egui. **No-go:** GPUI takes over with the same engine
crates (plan, section 1).

## Milestone 1 (2026-12-12, in progress)

The engine parts, each checked by tests and the CLI; nothing in the app's
window uses them yet except through the session (the app still keeps its
library in memory).

### What is built

| Crate | State |
|---|---|
| `core` | `facts`: `ObservedFile` (Pass A) and `FileMetadata` (Pass B). Ingest and db meet only in these types, as Swift's Ingest and DB met in Core. |
| `fsio` | macOS fast listing with `getattrlistbulk` (`mac.rs`; baseline keys only, checked against `std::fs` in a test, NFD names included). `volume::probe`: volume UUID (uppercase, as Swift stores it) or `mount:<path>`, local or network, file-system type. `WriteGate::create_allowed_root` for the library's own folder. Windows and Linux still list with `std::fs`. |
| `ingest` | **Pass A** (`pass_a.rs`): parallel breadth-first listing, NFC `/` paths, skips hidden entries, symlinks, package bundles and excluded folders; counts unreadable folders. **Pass B** (`meta.rs`): a bounded-read container walker — JPEG APP1 and SOF, TIFF RAWs (Panasonic and Olympus magic fixed up), RAF's embedded JPEG, CR3's CMT boxes, HEIF through kamadak-exif, QuickTime/MP4 `moov` by seeking box headers — with kamadak-exif for the EXIF. Reads 256 KiB, then 1 MiB only if the EXIF did not fit. **Scheduler** (`scheduler.rs`): one queue per volume, sized by `Volume::read_budget` (cores locally, 16 on a NAS), priorities and cancel tokens. `fixtures.rs` builds synthetic JPEG/TIFF/QuickTime headers byte by byte. `examples/make_tree.rs` writes a synthetic benchmark tree (only inside `build/`). |
| `db` | rusqlite 0.44 (bundled). Writer behind a mutex, four WAL reader connections; the update hook's rows are published to subscribers only after `COMMIT` succeeds. Schema `rust.v1.browse` mirrors the Swift library after `v13.integer-keys` column for column (`volume`, `root`, `file`, `file_metadata`), plus `rust_file_on_grid_order` (modification date, name, key; a test checks the plan has no sort step). Refuses a path the gate does not allow, a network volume, a Swift library (`grdb_migrations`; upgrading is M3) and a library with an unknown migration (newer build). |
| `media` | Bounded embedded-preview locator (`preview.rs`: TIFF-based RAWs including ARW/CR2/NEF/DNG/RW2/ORF/PEF, Fujifilm RAF, Canon CR3 `PRVW` + JPEG track; medium preview for grid, largest for viewer), EXIF orientation (`orient.rs`, 1–8), SIMD downscaling & JPEG encoding (`decode.rs`, `zune-jpeg` + `image` default, optional `turbojpeg` DCT scale/encode), macOS `ImageIO` in-memory HEIF decode & `AVAssetImageGenerator` video poster frames (`mac.rs`), `ThumbnailStore` (`store.rs`, `thumbs.sqlite` WAL gated by `WriteGate` and readable by `mirume-grid::SqliteThumbnails`), and `VolumeQueue`-scheduled batch generation (`pipeline.rs`). |
| `viewer` | Pure `ViewerModel` (`model.rs`: aspect-fit, cursor-anchored zoom, clamped pan, neighbour stepping, `ViewSlot`), `PreviewLoader` (`loader.rs`: directional neighbour prefetch + bounded RAM LRU + `settled` counter), and `ViewerRenderer` / `ViewerLayer` (`render.rs`, `viewer.wgsl`: `mirume_gpu::Layer` rendering `Rgba8UnormSrgb` previews onto the `Rgba16Float` surface with a 4-slot GPU cache and 0 idle frames). |
| `session` | The coordinator: a scan lists each root, diffs against the library (`known_files`), writes new and changed files in 2,048-row transactions, marks missing files (only after a complete listing), then runs Pass B on the volume's queue for new, changed and never-read files. `library.thumbnails` runs scheduled thumbnail generation into `thumbs.sqlite` (skipping unchanged files). Items come from the library's grid rows. A root inside another stays its own root (the outer listing skips it, nothing is deleted). A folder that holds the library, or lies inside its folder, is refused. |
| `cli` | `run --library <file>` (else in memory; opens `thumbs.sqlite` beside `library.sqlite`) and `scan <folder>… [--library] [--repeat N]`, which prints counts and timings only, so it can run against confidential folders. The library's folder is the only one the gate allows. |
| `ui` | Updated for M1: transparent GPU grid overlay (`grid_overlay` draws date header labels over `GridModel`'s visible header rects and routes click/double-click/drag-out/context-reveal/scroll-zoom/2D keyboard nav), viewer HUD strip (zoom badge, double-click Fit/100% toggle, scroll/pinch zoom, drag pan), live search filter, status-bar tile-size slider, and non-blocking scan/thumbnail progress indicator (EN + DE). |
| `app` | Persists `library.sqlite` and `thumbs.sqlite` under `~/Library/Application Support/Mirume Rust Preview` (gated by `WriteGate`; `--library` and `--memory` overrides, benchmarks default to `--memory`). Reads items non-blockingly via `Arc<Library>` WAL readers + debounced `Library::subscribe()` change feed; runs scans and thumbnail generation off the main thread streaming live progress and thumbnail refreshes (`GridRenderer::refresh_thumbnails`). Hosts `ContentLayer` (`GridLayer`, `ViewerLayer`, `TestPattern`, lazily initialized on first use so startup stays fast and empty windows allocate 0 MB of thumbnail cache). `scripts/rust/bundle-mac.sh` enables `--features turbojpeg` automatically when `libturbojpeg` is installed. |
| `cli/tests/read_only.rs` | Runs the full session twice: library in memory and library + `thumbs.sqlite` on disk beside the fixture. Fixture JPEG and RAWs carry real EXIF + decodable embedded JPEG previews (including the 12 MB DNG); asserts Pass B reads all metadata, `library.thumbnails` generates all 4 thumbnails using bounded reads (<2 MB total), skips unchanged files on rerun, produces blobs readable by `mirume-grid::SqliteThumbnails`, and leaves every source file byte-identical with unchanged mtime and ctime. |

**Checked here:** all 90 workspace tests pass (`--locked`), including `media`
(11 unit tests), `viewer` (6 unit + 1 headless `Rgba16Float` GPU test), `grid`
(37 unit + 2 GPU), and `cli/tests/read_only.rs`; `cargo clippy --workspace
--all-targets --locked -- -D warnings` and `mirume-app/turbojpeg` are clean;
Windows (`x86_64-pc-windows-msvc`) and Linux (`x86_64-unknown-linux-gnu`)
type-check clean across the entire workspace (`--workspace --all-targets`,
stubbing bundled SQLite's C build); `scripts/rust/bundle-mac.sh` builds the
release `Mirume Rust Preview.app` with `turbojpeg` enabled (idle/grid smoke on
`build/m0-library`: `render_cpu_ms` p50 0.30 ms, `chrome_ms` p50 0.41 ms,
0 late frames, `16-bit float · EDR`). Native CI builds verify Windows/Linux
linking once pushed.

### Decisions taken in M1 (reversible; say if you disagree)

- **Sort key:** modification date, then lowercased name, then key (CLAUDE.md:
  never creation date). Capture dates are stored but do not order the grid.
- **Names that are not UTF-8** (possible only on Linux) are counted as
  `unrepresentable` and not stored. Revisit with the Linux beta.
- **`last_seen_at` changes only when a file changes**, so an unchanged rescan
  writes nothing (0.52 s for 300,000 files). Swift updated it on every scan.
- **Missing files stay in the library** with `missing_since` set, as in
  Swift. An unreachable root marks nothing missing.
- **Capture date without an EXIF offset is read as UTC**, as Swift's
  `EXIFDateParsing` does; container dates are source 1, EXIF source 2.

### Results (M2 Max, internal SSD, warm cache; Mac-only evidence)

`build/target/release/mirume-cli scan build/m1-tree --library <new file> --repeat 2`,
300,000 files (72 % JPEG, 20 % ARW, 8 % MOV) plus 6,093 sidecars in 1,255 folders:

| | Time |
|---|---|
| First scan: listing and 300,000 inserts | 3.0–3.1 s |
| First scan: Pass B (300,000 files read, written) | 5.0–5.7 s |
| First scan, total | 8.2–9.0 s |
| Rescan, nothing changed | 0.76–0.81 s (listing and diff 0.52–0.56 s) |
| Reopen the library and show all 300,000 items | 0.23 s |
| Grid rows query, 300,000 rows with paths | 0.18–0.20 s |
| Same first scan with the library in memory | 6.3 s (listing 1.2 s, Pass B 4.9 s) |

`wal_autocheckpoint = 10000` took the first-scan listing and inserts from
5.3–6.8 s to 3.0–3.4 s; Pass B varied between 5 and 10 s across runs either
way, so more runs are needed before tuning it.

### Not done yet in M1

- **The NAS run.** The pass criterion is listing within 2× of the spike
  (0.45 s for 8,072 files cold). It needs the folder the owner names; then
  `sandbox-exec -p '(version 1)(allow default)(deny file-write*)(allow file-write* (subpath "<repo>/build/m1-nas"))' build/target/release/mirume-cli scan <folder> --library build/m1-nas/library.sqlite`
  (numbers only). Not run in this session because no folder was named.
- **Pass B tuning:** the 5–10 s spread; read priority for what is on screen.
- **Windows and Linux listing fast paths** (M5).

### The grid

Built and tested in `crates/grid` (wgpu 30; details and full tables in
`crates/grid/README.md`):
- **`GridModel`** (pure Rust, no GPU): day sections, filmstrip mode, sticky
  centre anchor, hit-testing, single/range/toggle `Selection` (remaps across
  scan re-deliveries), keyboard `Nav`, and immutable `View` publishing.
- **`GridRenderer` / `GridLayer`** (`mirume_gpu::Layer`): one instanced draw
  into the `Rgba16Float` surface, `ThumbnailSource` trait (`SqliteThumbnails`
  read-only + `MemoryThumbnails`), and a single 256 MB texture array of
  512 × 512 pages cut per size class (512 / 256 / 128 px) with 0.8× hysteresis
  so crossing size classes never reallocates the texture array and keeps old
  thumbnails drawable while sharp ones load.
- **Checked here:** 37 unit tests + 2 headless GPU render integration tests
  (`tests/render.rs`), `clippy --all-targets -D warnings` clean under both
  default (`zune-jpeg`) and `--features turbojpeg`, and Windows/Linux
  type-checks clean via `crates/grid/tools/check-cross.sh` (stubs bundled
  SQLite's C build for `cargo check`).
- **Two concurrency bugs fixed after the first commit:**
  - **wgpu 30 deadlock:** `Queue::submit`'s lazy texture zero-fill deadlocked
    with loader-thread `Queue::write_texture` uploads. Fixed by clearing every
    page once in a render pass inside `Cache::new`. A new 4 s watchdog stress
    test (`uploads_while_submitting_never_deadlock`) hangs 5/5 without the fix
    and passes with it.
  - **Lost final frame:** `Loader` now bumps a `settled` counter after every
    upload or final failure, and `prepare` snapshots it *before* reading the
    cache so an arrival mid-prepare or a newly-failed hole never drops the
    final redraw.
- **Benchmarks (M2 Max, 120 Hz 2×, 301,000 items, load avg 5.4–18.4; Mac-only;
  these runs predate both concurrency fixes):**
  - **Scroll 30 screens/s:** 119.7–120.0 fps, 0.0% placeholders, 0–1 late frames.
  - **12 random jumps:** median screen full **16.6–17.0 ms** with `turbojpeg`
    (passes the ≤17 ms bar; `zune` is 24.1 ms, so shipping builds should enable
    `turbojpeg`).
  - **Main-thread work (`model` p99):** ≤0.031 ms across every interactive
    phase (bar: ≤0.1 ms). `set_items` on 300k items: 0.30–0.79 ms.
  - **Sticky anchor:** 0.00 pt middle-item drift across zoom, class crossings,
    size drag, width resize, scan ticks and filmstrip drag.
  - **Slot-size hitch fix (`pages` vs spike's `rebuild`):** zoom across 96–320 pt
    drops from 1 late frame (17.0–17.3 ms) and 34–35% placeholders to **0 late
    frames** (9.1–10.7 ms) and 7–9% placeholders; continuous 50 ↔ 150 pt drag
    drops placeholders from 5.7–6.0% to **0.0%** and worst present gap from
    46.7 ms to 17.6–21.7 ms.
  - **Still open:** light-load 2–8 screens/s scrolls and drags saw 16–42 single
    missed refreshes (~15.5 ms) in both cache modes (`prepare` p99 ≤0.60 ms).
    An A/B rerun against `spikes/grid` on mains power with Low Power Mode off
    is still needed (the 01:11 attempt ran on battery/60 Hz and was discarded).
    Also open for app integration: date header text labels (UI draws from
    `visible_headers`), video badges, and embedding `GridLayer` on the render
    thread through `WindowRenderer`.

## Spikes done (M2 Max, macOS 27.2)

| Spike | Question | Answer | Open |
|---|---|---|---|
| `spikes/surface-host` | Can our float surface sit under GPUI or Slint chrome? | Yes, at 120 fps under both. GPUI uses a public API (`NativeView`); Slint needs a layer-order workaround. | The toolkits' chrome ran at 60 fps on the 120 Hz panel, but a plain AppKit test did too, so the cause is unknown. EDR headroom read 1.0 throughout, so HDR on glass is unconfirmed. Retest both with the external Dell unplugged. |
| `spikes/scanbench` | Rust listing speed on the NAS | 0.03–0.45 s against 26.6 s in Swift, for 8,072 files over NFS | Finder info, access rights, total size and resource fork length cost 250–315× on NFS. Never request them on a network volume. |
| `spikes/grid` | 300,000 thumbnails in wgpu | 120 fps; main-thread work ≤0.08 ms per frame (p99); no placeholders at 30 screens/s; full 17 ms after a jump (median) | Slot-size change hitch of 17–26 ms; text; running inside a toolkit; a cold-disk number |
| `spikes/edit` | Local contrast on 100 MP inside one frame | Guided base on a 728×546 proxy with full-resolution moments: halo 0.03 stops (blur: 2.4), p99 error 0.003 stops. Pointwise sliders cost 0.2–0.4 ms; radius 0.7 ms; white balance about 6 ms. Export apply 4.1 ms GPU. 1.45 GB. | See "Next steps" |
| `spikes/video` | Hardware-decoded 4K 10-bit into wgpu with no CPU copy | Yes, through public wgpu API (`texture_from_raw`): 0.02–0.04 ms per frame against 3–5 ms copied. HEVC 4:2:0 and 4:2:2 and ProRes 422 HQ decode at 110–270 fps, play 4K60 with 1 drop in 1,201, exact to 1 LSB on the bars. 180 MB. | A real PQ clip (the test clip is only tagged PQ); camera footage; seeking; an LGPL FFmpeg build (Homebrew's is GPL) |
| `spikes/surface-host` (round 2) | GPUI vs Slint vs egui under the same chrome, over the same surface | Idle free in all three. Per frame, GPUI and egui spend 0.3 / 0.7–1.1 ms (light / worst case) and Slint 1.9–3.0 ms worst case. Only egui ran its chrome at 120 Hz. GPUI is leanest (77 MB, 0.17 s to window). The surface held 115–120 fps under all. | Frame pacing in the direct layout (photo on a render thread); Mac-feel prototype; wgpu 30 vs 31 |
| `spikes/raw` | LibRaw against Apple's engine | On the debug library's 7 reachable RAWs, LibRaw with the camera matrix is within ΔE 1 (median) of Apple's bare decode on a Sony ARW and one S9 RW2. Other files differ by 2.6–7.9 because of highlight clipping, DNG profiles LibRaw ignores, and tone on mono DNGs. LibRaw takes 0.44–0.71 s, Apple 0.51–1.43 s. | The 762 card files; our own look; lens corrections. **The ΔE numbers were too high** (margins not cropped before aligning); see the correction in its README and the four-engine comparison below |
| LightCraft (`docs/rust-research/10-lightcraft.md`; clone in `build/lightcraft`) | Depend on its develop pipeline, vendor parts, or ignore it? | **Vendor named parts, do not depend.** It is a Lightroom clone (its look and process versions are Lightroom's), keeps whole frames in f32 with no tiles, draws an 8-bit display texture, and peaks at 5.1 GB at 100 MP (our bar 3 GB). Worth taking: noise reduction (joint colour NR, BM3D), heal/remove (PatchMatch), blur and median kernels, film grain, the warp coverage mask; its CPU fast local Laplacian as an oracle. Its CPU/GPU agreement suite (452 comparisons, max 1 LSB) is the method to copy. Halo at clarity +100: −0.25/+0.36 stops against our ±0.04. Full-size per-pixel pass ~19 ms at 100 MP against our 4.1 ms. Licence MIT OR Apache-2.0. | The owner's decision |
| `spikes/raw-engines` (worktree `mirume-rawcmp`, branch `raw-engine-compare`, uncommitted) | Apple, LibRaw, rawler and LightCraft's craft-raw side by side | Aligned to the full-resolution pixel, LibRaw against Apple's neutral decode: ΔE 0.46 (A7 III), 0.82–1.19 (S9), 1.48 (GR III DNG); the GR IV Monochrome is pixel-identical. At 100 %: equal edge sharpness; Apple keeps 35–45 % less fine noise (it smooths grain); AHD (LibRaw, craft-raw) has the least false colour, rawler's PPG 10–20 % more, Apple most; LibRaw's clipped highlights are neutral, the others tinted. LibRaw and rawler decode about equally fast, craft-raw fastest. Apple cannot open the K-3 III Monochrome PEF. | The S9 card; LightCraft's GPU develop pipeline (judge before M1) |

Run commands are in each spike's README.

## Lessons that cost time

- **Moments for a proxy guided filter must come from full resolution.** Taking
  them from a mip makes the filter treat fine texture as flat; the zone plate
  went 8 stops wrong. Moments from mip level 1 are acceptable during a drag
  (≤0.33 stops); level 2 is not.
- **The GPU clocks down under light per-frame load.** Timestamps inside an
  interactive run overstate cost by about 1.5–2×. For "what does this pass
  cost", encode n copies in one command buffer and divide the wall time by n
  (`view_throughput` and `base_throughput` in `edit-engine`).
- **Metal render-pass timestamps are broken here.** The end-of-pass timestamp
  resolves to the previous frame's value, even from a later submission.
  Compute-pass timestamps are fine. The edit bench's "view GPU" column reads 0
  for this reason.
- **Upload from the loader threads, not the main thread.** Main-thread
  `write_texture` cost 3–7 ms a frame in the grid; on the loader threads it is
  about 0.05 ms.
- **Keep the anchor until the user scrolls.** A sticky anchor across relayouts
  (Swift's `placeAnchor` rule) took width-drag drift from 164 pt to 0.
- **wgpu 31 API changes:**
  - `TextureDescriptor.texture_binding_view_dimension`
  - `VertexState.buffers` takes `&[Option<…>]`
  - `get_mapped_range()` returns a `Result`
  - `PollType::wait_indefinitely()`
- **wgpu 31 limits:** `max_texture_array_layers` defaults to 256 (request the adapter's limit), and large readbacks need `max_buffer_size` raised.
- **Shaders:**
  - `target` is a reserved word in WGSL.
  - A naga test that validates every shader (`spikes/edit/edit-engine/tests/shaders.rs`) catches such errors before run time.
  - Auto-derived bind-group layouts drop bindings a shader never reads, so the bind group must leave them out too.
- **Building the Swift package in this worktree rewrites `Package.resolved`**
  and drops the Sparkle pin. Restore it with `git checkout -- Package.resolved`.
- **A full Swift scanbench run on the NAS takes over 13 minutes.** Bound it
  with `--no-warmup --repeat 1`.
- **LibRaw's memory manager owns the processed image.** Deleting the `LibRaw`
  instance frees `dcraw_make_mem_image`'s buffer, which caused a segfault. Free
  the image, then the instance. Monochrome DNGs come back with one channel.
  `libraw_r.pc` asks for `-lstdc++`, which macOS lacks, so emit the link lines
  yourself.
- **LibRaw's OpenMP needs one write.** Under the no-write sandbox, libomp
  aborts unless `/private/tmp/__KMP_REGISTERED_LIB_<pid>` may be created. Allow
  exactly that regex.
- **Compare RAW engines with Apple's looks off.** `CIRAWFilter` keeps shadow
  bias, shadow boost, highlight recovery, contrast, detail and noise reduction
  on even with `boostAmount = 0`. Leaving them on doubled the apparent
  difference.
- **Measure toolkits side by side, interleaved, with repeats.** Late-frame
  counts swing from 0 to over 100 between identical runs, so single runs
  mislead. `run-matrix.py` interleaves the hosts. Its third round was cut
  short when the previous session's usage quota ran out; an extra run filled
  the gap (`build/spike-results/toolkit/combined.jsonl`).
- **The 60 fps chrome cap is the toolkits', not macOS's.** egui reached 120 fps
  on the same panel, with the same external monitor attached.
- **A tagged clip is not an encoded clip.** ffmpeg's `-color_trc smpte2084`
  only labels the stream. A real PQ test needs `zscale`.
- **wgpu 30 deadlocks on concurrent lazy zero-fill + `Queue::write_texture`.**
  When `Queue::submit` lazily zero-fills an untouched texture array while
  loader threads upload with `Queue::write_texture`, the two lock in opposite
  orders (`initialize_texture_memory` vs `write_texture`) and freeze at 0% CPU.
  Clear every layer once in a render pass at creation (`Cache::new`) so lazy
  zero-fill never runs against worker uploads.
- **Run 120 Hz GPU benchmarks on mains power with Low Power Mode off.** Low
  Power Mode or a dimmed display drops the built-in panel to 60 Hz, turning
  every frame into a late frame (>12.5 ms) and invalidating the run.
- **Keep RAW GPU intermediates in 2D textures (`R16Uint` + `R32Float`), not
  storage buffers.** WebGPU's default `max_storage_buffer_binding_size` is
  128 MiB, which a 24 MP `vec2<f32>` buffer (192 MB) overflows immediately.
  Uploading raw `u16` directly to `R16Uint` (zero CPU repacking) and storing
  signed WB-normalised values in `R32Float` (negative sign = sensor clip) works
  up to 100 MP+ and runs a 24 MP Bayer GPU demosaic (including upload) in
  **56–60 ms** even in debug builds.

## Milestone 2 — View (2026-12-13)

- **`crates/media` LOG & XMP (`1a13565`):**
  - `log_color.rs`: display-only EOTF + 3×3 D65 gamut matrices for all 8 vendor
    LOG curves (Apple Log, S-Log2/3, V-Log, C-Log3, D-Log, N-Log, F-Log2),
    3D LUT generator, and `.cube` LUT parser (invariant 2: display-only).
  - `xmp.rs`: pure-Rust `.xmp` sidecar reader and surgical atomic rating/label
    writer that preserves foreign properties (`crs:`, `dc:subject`, `lr:`) and
    never touches media originals (invariant 3).
- **`crates/raw` (unpack-only worker + GPU/CPU demosaic, `1a13565`):**
  - `libraw_shim.cpp` + `build.rs` (optional `--features libraw`): calls **only**
    `LibRaw::open_buffer()` + `LibRaw::unpack()` + metadata extraction — never
    `dcraw_process()` or `open_file()`. Tested against Homebrew LibRaw 0.22.3.
  - `worker.rs` + `src/bin/worker.rs` (`mirume-raw-worker`): reads raw bytes
    strictly through `SourceFs` in the host and pipes them over `stdin` to a
    persistent child wrapped in macOS `sandbox-exec` (`deny network*`,
    `deny file-write*`, single `libomp` `/private/tmp/__KMP_REGISTERED_LIB_*`
    exception), with automatic crash/respawn recovery and a built-in zero-C-dep
    uncompressed 16-bit TIFF/DNG reader for default CI builds.
  - `demosaic.wgsl`, `gpu_pipe.rs`, `color.rs`, `cpu.rs`: 2-pass compute
    pipeline (`R16Uint` -> `R32Float` -> unclipped scene-linear `Rgba16Float`)
    supporting clean-room Bayer RCD edge-directed demosaic, 6×6 X-Trans,
    Monochrome exact 1:1 passthrough (zero smoothing), pre-matrix WB, DNG
    colour matrices + Bradford D50→D65, and neutral highlight reconstruction
    (zero magenta cast).
- **`crates/video` & M2 integration (this commit):**
  - `crates/gpu`: requests `TEXTURE_FORMAT_16BIT_NORM` when supported by the
    adapter so 10-bit video planes (`R16Unorm` / `Rg16Unorm`) import natively.
  - `crates/video`: zero-copy macOS `AVPlayer` + `AVPlayerItemVideoOutput` +
    `CVMetalTextureCache` -> `wgpu 30` Metal HAL import (`metal_import.rs`,
    `mac_player.rs`, zero `CVPixelBufferLockBaseAddress`), cross-platform CPU
    frame upload (`upload.rs`), and `video.wgsl` supporting 8/10-bit YCbCr,
    BT.2020 PQ/HLG HDR into unclipped `Rgba16Float` EDR (> 1.0), and hardware
    trilinear 33³ `Rgba16Float` display-only 3D LOG LUTs.
  - `crates/viewer`: progressive RAW upgrade (`RawLoader` + `RawGpuPipeline`
    upgrading instant embedded preview to full-res `Rgba16Float` with GPU EXIF
    orientation), live zero-copy video rendering with zoom/pan parity, and
    display-only LOG LUT switching.
  - `crates/fsio`, `crates/db`, `crates/session`, `crates/ui`, `crates/app`,
    `crates/cli`: dedicated audited `WriteGate::write_xmp_sidecar`, `item.rate`
    (`0`–`5` keys + clickable stars in viewer HUD), `view.cycle-log` (`L` key +
    LOG button), `video.toggle-play` (`K` key + play/pause + scrub slider),
    `cli/tests/read_only.rs` extended with a dedicated invariant-3 rating test
    verifying all original files remain byte/mtime/ctime identical, and
    `scripts/rust/bundle-mac.sh` updated to bundle `mirume-raw-worker` with
    `turbojpeg` + `libraw`.
  - Verified: **111 workspace tests** (`--locked`, 112 with `mirume-raw/libraw`),
    GPU/CPU RAW parity `< 1/255`, 24 MP GPU demosaic **56–60 ms** (vs. 800 ms
    M2 bar), 10-bit PQ HDR EDR > 1.0 + LOG 3D LUT + macOS `IOSurface` zero-copy
    tests passing, Clippy clean (`-D warnings`) on default and `turbojpeg,libraw`,
    and full-workspace Windows + Linux `cargo check --all-targets` clean.

## Milestone 3 — Library compatibility (2026-12-13)

- **Swift-era GRDB library in-place upgrade (`crates/db/src/schema.rs`, `crates/db/src/upgrade.rs`, `crates/db/src/lib.rs`, `crates/cli/src/main.rs`):**
  - Detects Swift `grdb_migrations`, enforces the `v13.integer-keys` floor (`SwiftLibraryTooOld`) and rejects unknown future GRDB migrations (`Newer`), runs pre-upgrade `PRAGMA quick_check`, takes a mandatory `WriteGate`-validated self-contained backup (`VACUUM INTO library-pre-rust-YYYY-MM-DD.sqlite`) verified read-only before any mutation, runs the additive `rust.v2.compat` upgrade in one atomic transaction, inserts `zz.rust-owned` into `grdb_migrations` (cutover guard so older Swift builds refuse with `libraryIsNewer`), runs post-upgrade `PRAGMA integrity_check` + per-table row-count equality check against the backup, and writes `library-rust-upgrade.log`.
  - Preserves every rating (`rating` table + `COALESCE(r.stars, m.external_rating)` in `grid_rows`), album, album group, album member, smart album, edit (`file_edit` canonical JSON + verbatim opaque Swift `recipe_hash`), virtual copy, edit snapshot, edit style, note, user tag, bin entry, log override, and export folder.
  - Added `mirume-cli upgrade <library.sqlite>` printing JSON counts and timings only (safe on confidential libraries).
- **`.mirume-team` shared team journal (`crates/core/src/team.rs`, `crates/fsio/src/hash.rs`, `crates/fsio/src/write.rs`, `crates/db/src/team.rs`, `crates/session/src/team_folder.rs`, `crates/session/src/team_sync.rs`, `crates/session/src/lib.rs`):**
  - Byte-for-byte wire compatibility with Swift `MirumeCore/Team` and `MirumeTeam/TeamFolder`: UTF-8 JSON with recursively sorted keys and unescaped `/`, Unicode NFC + SFM private-use unmapping (`TeamPath`), fixed-width HLC timestamps (`TeamStamp`/`TeamClock`), `v2:<hex>` partial content hash (`SHA-256(u64_le(size) || head 1 MiB || tail 256 KiB)` via read-only `SourceFs`), `"v": 1` versioning (skipping and counting newer lines), immutable 2000-op segments (`0000000001.jsonl`), advisory review claims (`claims/c-*.json`), editing presence (`editing/<device>.json`), and relative root anchors.
  - Audited `WriteGate` `.mirume-team` allow-list (`allow_team_folder`, `create_team_dir`, `write_team_file`, `remove_team_claim`) — never modifies source media, never overwrites existing immutable segments, and only allows removing `claims/c-*.json`.
  - Full DB trigger + publisher + LWW applier + per-tool non-destructive recipe merge + parked-op retry + v2 content-hash rename matching, exposed via `team.create`, `team.join`, `team.add-root`, `team.sync`, `team.status`, and `team.leave` commands.
- **Sparkle 2 update channel over the Swift app (`crates/app/src/updater.rs`, `crates/ui/src/menu.rs`, `crates/ui/src/chrome.rs`, `crates/ui/locales/{en,de}.ftl`, `scripts/rust/bundle-mac.sh`):**
  - Runtime `objc2` bridge dynamically loading `Contents/Frameworks/Sparkle.framework` (`SPUStandardUpdaterController`) with zero link-time dependency, sharing the Swift app's `wtf.laux.Mirume` bundle ID, `SUFeedURL`, and `SUPublicEDKey`.
  - Wired `app.check-updates` into the macOS `Mirume` menu bar and Settings (EN + DE), and extended `scripts/rust/bundle-mac.sh` with `--release-channel` + optional `--sparkle <Sparkle.framework>` embedding and inside-out code signing.
- **Verified:** **124 workspace tests** (`--locked`), including Swift `v21` & `v13` in-place upgrades with backup verification, two-device `.mirume-team` sync with per-tool merge + Swift segment interop + parked ops + v2 content-hash rename matching, and two new read-only CLI integration tests (`team_sync_writes_only_inside_dot_mirume_team_leaving_sources_untouched`, `cli_upgrade_upgrades_swift_library_and_prints_numbers_only`); Clippy clean (`-D warnings`) on default and `turbojpeg,libraw`; Windows + Linux full-workspace `cargo check --all-targets --locked` clean; `build/Mirume Rust Preview.app` rebuilt.

## Milestone 4 — Develop (2026-12-13)

- **`crates/develop` (`recipe.rs`, `params.rs`, `tiles.rs`, `cpu.rs`, `gpu.rs`, `export.rs`, `shaders/*.wgsl`):**
  - **Versioned processing (Design Rule 6):** `EditRecipe` records `processVersion: "v1"` (`ProcessVersion::V1`, frozen look) with Swift-compatible camelCase canonical JSON (`whiteBalance`, `exposure`, `highDynamicRange`, `clarity`, `levels`, `curves`, `blackAndWhite`, `dehaze`, `vignette`, `grain`, `layers`), `extra` pass-through so unknown Swift tool groups survive round-trips, SHA-256 `content_hash`, and bounded `EditHistory` undo/redo.
  - **Copy-on-write 256² tiles (Design Rule 4):** `TileImage` and `TileMask` back arbitrary resolutions with `Arc<RgbaTile>` / `Arc<MaskTile>` blocks so cloning for undo/snapshots is O(tiles) pointer bumps and mutating one tile clones only that tile.
  - **Guided base + Fast Local Laplacian clarity:** self-guided filter (`box_h`/`box_v` in workgroup memory) plus Aubry et al. 2014 Fast Local Laplacian on the proxy (9 reference intensities, 4-level pyramid). Because the remapping delta is linear in clarity gain, the unit-strength delta field is cached by `(wb, sigma_r)` so dragging the Local Laplacian clarity slider reruns **0 compute passes** (view pass only), while holding step-edge halos `< 0.08` stops (vs `> 1.5` stops for plain blur).
  - **Moments cache with mip-level-1 WB drag preview:** two-stage moments reduction caches `(mean I, mean I²)` by WB, reading mip level 1 (`MomentsQuality::Drag`) during WB drags and refining once from full resolution (`MomentsQuality::Full`) on release and export (never downgrading an already-exact full cache).
  - **Shared GPU/CPU parameters & parity (Design Rule 5):** `DevelopUniforms`, `GpuLayer` (up to 8 local linear/radial/luminance-range masks), Kelvin/tint WB multipliers, and 256-entry Fritsch-Carlson monotone curve LUT are baked once in `DevelopPlan` and executed identically by WGSL (`common.wgsl`, reading `var<uniform> u` from module scope to avoid register/stack spills) and `cpu::develop_pixel`.
  - **Live GPU histogram & gated tiled export:** workgroup-privatised 256-bin R/G/B/Luma GPU histogram (4 KiB readback), plus `export_tiled_image` writing JPEG, PNG8, PNG16, and TIFF16 strictly through `WriteGate::create_new` (refusing protected source roots and overwrites, with CPU tiled fallback).
- **Workspace integration (`core`, `db`, `viewer`, `session`, `ui`, `app`, `cli`):**
  - Added 8 session commands (`develop.status`, `develop.set`, `develop.reset`, `develop.undo`, `develop.redo`, `develop.mask-add`, `develop.mask-clear`, `develop.export`) and `Library::delete_file_edit`.
  - `crates/viewer`: `ViewerRenderer` runs `DevelopEngine` live on the `Rgba16Float` swapchain (zero-CPU-copy `load_from_rgba16f_texture` for demosaiced RAWs, mip-1 WB drag vs full settle, 0 overhead on neutral images).
  - `crates/ui` & `crates/app`: full Inspector Develop panel (WB Temp/Tint with drag-vs-release tracking, Exposure/Contrast/Saturation, HDR Highlights/Shadows/Whites/Blacks, Clarity + Local Laplacian/Guided toggle + Structure/Compress/Dehaze, B&W, Vignette, Grain, Local Masks quick-add/clear, Undo/Redo/Reset, EN + DE) persisted live to `library.sqlite`.
  - `crates/cli`: added `--export-dir` to `run`, `mirume-cli develop-bench [--size 100mp|24mp] [--frames N]`, and extended `crates/cli/tests/read_only.rs` (`develop_edits_and_export_leave_all_sources_untouched`).
- **Results (M2 Max, 101.8 MP `11648×8736` synthetic target, `2800×1736` `Rgba16Float`, Mac-only evidence; `mirume-cli develop-bench --size 100mp --frames 60`):**
  - **Local Laplacian clarity + exposure drag:** p50 **1.21 ms**, p95 **1.40 ms**, max **1.50 ms** (pass bar `<= 8.3 ms`)
  - **Guided radius drag (rebuilds guided base):** p50 **1.27 ms**, p95 **3.65 ms**, max **4.07 ms** (pass bar `<= 8.3 ms`)
  - **White-balance drag (mip-1 moments + guided + Local Laplacian):** p50 **3.89 ms**, p95 **7.75 ms** (pass bar `<= 8.3 ms`)
  - **White-balance release refinement (full-res moments):** **7.89 ms**
  - **Full 101.8 MP tiled apply (30 × 2048² tiles):** **14.79 ms** wall
  - **Memory:** **56.5 MB** process RSS + **~1.15 GB** GPU textures (~1.21 GB total; pass bar `<= 3 GB`)
  - **Parity:** **140 workspace tests** (`--locked`), including `gpu_and_cpu_agree_within_one_255th_across_all_tools` (`<= 1/255` across all 11 tool suites at 320×270 and 1280×960), `tiled_cpu_matches_untiled_cpu_bit_for_bit`, `guided_and_local_laplacian_prevent_halos_unlike_blur`, `gpu_two_stage_moments_and_wb_drag_refinement_cache_behave_correctly`, `gpu_histogram_matches_cpu_histogram`, `tiled_export_enforces_write_gate_and_formats`, and `develop_edits_and_export_leave_all_sources_untouched`; Clippy clean (`-D warnings`) on default and `turbojpeg,libraw`; Windows + Linux full-workspace `cargo check --all-targets --locked` clean; `build/Mirume Rust Preview.app` rebuilt.

## macOS UI/UX parity with the Swift app (2026-12-13, before M5)

The owner asked to finish the macOS app before Windows/Linux: the M0–M4 shell
was functional but nothing like the Swift app. Decisions (owner, via questions):
stay on the egui direct shell with custom macOS-grade widgets and vector icons;
all four pillars in scope.

- **Data (`core`, `db`, `grid`, `session`):** `GridRow`/`Item` carry rejected,
  colour label, camera make/model, has-edit, has-note, binned and duration via
  PK-indexed `LEFT JOIN`s (no sort step: `grid_query_walks_the_index`); 14 new
  `Library` CRUD helpers (albums, tags, snapshots, styles, virtual copies);
  13 session + 7 window commands (`item.reject/label/bin/note/tag-*`,
  `album.*`, `develop.snapshot-create`, `develop.style-save`, `copy.create`,
  `view.toggle-focus/compare/filmstrip`, `tab.new/close/split`,
  `develop.export-sheet`); `GridModel::visible_tiles` / scroll fraction.
- **`crates/ui` (new `state`, `icons`, `widgets`, `sidebar`, `grid_ui`,
  `inspector`, `viewer_ui`; `chrome` is now a thin orchestrator):** 50 vector
  icons; precision sliders (centre tick, ⌥ fine drag, double-click reset);
  Swift sidebar (filter, All Media, expandable Sources folder tree, Albums with
  inline create/delete, Cameras + Unknown, Bin); 34 pt grid header bar
  (rating/type/label+tag/sort popovers, size slider, count, search) with scope
  chip row, day headers, `AssetCell` badges/stars/captions hugging the
  aspect-fit image, culling keys (`0–5`, `6–9`, `X`, `⌫`), context menu and
  date-timeline scrubber; inspector with floating `Info | Edit` and
  `Easy | Advanced` pills, multi-selection summary, EXIF, persisted notes and
  tags, virtual copies, live GPU histogram, 5 Advanced tabs, layers/masks,
  levels, B&W mixer, snapshots and styles; viewer with resizable left/bottom
  filmstrip, Before/After split divider, focus mode `⇧F`, surround backgrounds,
  video transport/mute/LOG HUD, export sheet `⌘⇧E`, selective paste sheet;
  workspace tab strip. All layouts have responsive tiers (icon-only pills,
  compact HUD) so narrow Split panes never overlap. 264 EN/DE Fluent IDs.
- **`crates/viewer`:** single-pass scissor Before/After split compare,
  surround backgrounds, settled-only GPU histogram into a shared
  `HistogramSlot` (cached by item/full-res/recipe hash).
- **`crates/app`:** `layer.rs` adds `ActiveMode::Split` (grid left + viewer
  right in one `Rgba16Float` pass); new `workspace.rs` (library snapshot with
  albums/tags/styles, sidebar folder tree, `WorkspaceTab`, scope → filter →
  sort pipeline, selective recipe paste, XMP rating helper, gated export job);
  `main.rs` handles every new `Action`: per-window tabs (`⌘T`/`⌘W`/`⌘D`),
  batch triage on the whole selection (ratings via `.xmp` sidecars through
  `WriteGate`, invariant 3), notes/tags/albums, virtual-copy edit targets,
  snapshots/styles, copy + selective paste (`⌘C`/`⌘V` outside text fields),
  develop undo/redo on `⌘Z`, and background export through a fresh
  `WriteGate` that protects every library root and allows only the picked
  folder. Chrome redraws when a viewport relayout or a new GPU histogram lands;
  a browser at the top stays at the top while scans stream in.
- **Verified (side-by-side pass against isolated Debug Swift app on synthetic `build/parity-photos`, 16 EXIF JPEGs):**
  - Captured and compared window-only screenshots of the isolated Debug Swift app (`MIRUME_LIBRARY_DIR=/tmp/mirume-swift-parity-lib`) vs the Rust app across Grid, Viewer + real thumbnail Filmstrip + Edit Inspector, Split + Info Inspector, Export Sheet, Keyboard Shortcuts sheet, and General/Team Settings.
  - Closed every high-impact visual and functional gap found in the audit: removed the 52 pt `NSToolbar` mismatch & permanent global top/bottom bars, put traffic lights + `+` + sidebar toggle in the 34 pt sidebar header, switched the date timeline scrubber to a 52 pt left-edge column with proportional day-density bands & month labels, moved tile captions cleanly below the image for both landscape & portrait frames (with transparent day headers showing full localized dates + counts), decoded real thumbnails from `ThumbnailStore` into a bounded egui texture cache for the filmstrip (with auto-scroll, bottom wheel conversion, and context menus), fixed right-click grid context menu targeting, added contextual Empty Bin / Nothing Matches views, upgraded precision sliders (inline numeric typing, Option+scroll, Kelvin/Tint gradient tracks, per-section Reset), added interactive RGB/R/G/B Tone Curves + full Mask geometry/range sliders + 11-zone strip + clickable Edit History + multi-selection summary & Edit Sync, added batch & resized export, Quick Note popover (`T`), Keyboard Shortcuts sheet (`⌘/`), General + Team Settings, aligned shortcuts (`Space` next/play, `⌘W` close tab, `⇧⌘T` reopen tab, `⌘E` export, `I`/`E`/`Z`/`Y`/`T`), and localized every string in EN + DE (`Aussortiert` for Bin in DE).
  - **Pass 3 (direct hands-on UX polish):** pinned `Snapshots` & `History` outside the Edit tool scroll directly above the floating bottom pills (exact height-matched layout, default collapsed); eliminated Tone Curve layout jump by painting `(in, out)` overlaid in the curve canvas corner; rebuilt the Viewer filmstrip to match Swift `FilmstripBar` (default unpinned, smooth 16 pt edge-peek overlay without resizing the photo, Pin/Unpin + `Left ↔ Bottom` edge switcher preserving separate `70..336` left width & `64..260` bottom height, uniform 4:3 tiles, `Open in New Tab/Split` context menu); added pinned side-by-side foldable `Histogram` + `Navigator` (`EditNavigator` parity with real thumbnail, dimmed exterior scrim, `1.5 px` white viewport frame, click/drag-to-pan, `Fit`/`100%`); rebuilt Advanced `Layers & Masks` pinned above tool scroll (Linear/Radial/Luma palette, Show Mask, `+`/`-` outline with `Image Layer`, eye toggle, double-click inline rename, Opacity & Feather, active-layer editing across tabs); added smooth 120 Hz UI animations (`animate_bool_with_time` / `animate_value_with_time` with zero idle CPU: sliding segmented capsules, rotating disclosure chevrons, hover/slider transitions, filmstrip slide, viewer HUD auto-hide fade); persisted all UI & grid state (`ui_state.json` via `WriteGate::replace_own`); decluttered Grid header, Edit toolbar, and Viewer bottom HUD (serene auto-hiding floating translucent pill).
  - **178 workspace tests** (`--locked`), Clippy clean (`-D warnings`) on default and `turbojpeg,libraw`, `build/Mirume Rust Preview.app` rebuilt and visually verified on synthetic `build/parity-photos`.

## Milestones 5–7 — Full macOS Feature Parity & 120 Hz Liquid Glass (2026-12-13)

The owner prioritized **100% macOS Swift app feature parity (`M5–M7`) plus 120 Hz macOS 27 Liquid Glass & behind-window vibrancy** before Windows and Linux (`M8`). Following a RAW neutral colour parity fix (`11a8b9d`) and five specialist architecture reviews (`581228a`), implementation completed across three parallel waves and a final live-runtime audit (`fb75409` → `1458692`).

- **RAW Neutral Colour Parity & Stage 0 (`crates/raw`, `11a8b9d`, `e15ac43`):**
  - Fixed double black-level subtraction (`adjust_bl()`), DNG `ColorMatrix` neutral scaling, LibRaw sensor orientation priority, and `LIBRAW_DNGFM_BASELINEEXPOSURE` bit validation, achieving median **CIEDE2000 0.53–1.66** vs Apple RAW.
  - Added 3/4-channel integer & float Linear DNGs, DNG `OpcodeList1/2/3` (`WarpRectilinear`, `FixVignetteRadial`), dual-illuminant mired CCT matrix interpolation, Gray-Edge `AutoWb`, 2-stage edge-directed X-Trans demosaic (`+24.19 dB` sharp-edge PSNR), and tiled `2048² + 16 px` GPU demosaic (`<= 26 MB` scratch VRAM on 100 MP).
- **28-Tool Swift `EditRecipe` Wire Parity & Stages 1–4 `DevelopEngine` (`crates/develop`, `e15ac43`, `0df79ef`, `69f1004`):**
  - Byte-for-byte Swift `EditRecipe` JSON wire compatibility across all 28 tool groups + `lookMatchProvenance`, SE-0295 `MaskShape` JSON, uppercase UUIDs, `\/` slash & `f32` `LookMatch` formatting, 2-digit scientific exponents, Swift-identical `content_hash()`, `.mirumestyle` import/export, and `quick-xml` Lightroom `CRSImport`.
  - Stages 1–3 GPU + CPU (`<= 1/255` parity) with pooled `Rgba16Float` intermediate textures and pure-GPU 2-pass `TonalityProtection` reduction: Optics/Keystone/`AutoStraighten`, `BaseCharacteristics`, `ToneLut1024` (4-ch `Levels` + 5-ch `Curves`), `AdaptiveTone`, `ColorLut361` (8 OKLCh bands + custom wedges + `SkinTone`), 4-wheel OKLab `ColorBalance`, 5-band à-trous `Monochrome` + 8 Darkroom Tonings + 12 B&W Styles, Anscombe `NoiseReduction`, RAW `Moire`, USM `Sharpening`, `PurpleFringe`, 5-slot Tetrahedral 3D `LutStack` + 20 bundled `spektrafilm` LUTs + `#LUMIXPHOTOSTYLE` `.cube` export, 6-field `VignetteFull`, `BurnEdges`, 4-style `GrainFull`, `AutoLight` LM solver, and `WhiteBalancePicker` Newton solver.
  - Stage 4 unlimited-layer `LayerCompositor` (`<= 1.5/255` GPU/CPU parity across 14 stacked layers + multi-scale heal): pre-geometry `MaskEvaluator` (`Full`, `Linear`, `Radial`/`ControlPoint` Bell + Tone/Color Selectivity, `ColorRange` + eyedropper, `LuminanceRange`, external AI R8 masks, `Add`/`Subtract`/`Intersect`, FIR Gaussian `feather`, joint self-guided mask upsampling, `M` Red Mask Overlay), WGSL `BrushRaster` over `256²` CoW `TileMask` with `NSEvent.pressure` tablet input & `StrokeTail`, 2-scale normalized-convolution `Heal` & `Clone`, 3-band `Smoothing`, `Portrait` face-part polygon masks, and pure-Rust 663k-param FP16 `LookMatch2Bv3.bin` (`LM2B` v3, 3 Takes + skin guardrails + `ReferenceLookStore`).
- **Library, Storage, Ingest, Media, Video, ML, Immich & Multi-Recipe Export (`e15ac43`, `0df79ef`, `1458692`):**
  - `SmartAlbumSqlCompiler` (14 fields, 12 operators, dual Swift `Codable` & Rust JSON), `.mirume` `ProjectDocument` (`DELETE` rollback journal for NAS safety + advisory lock), `TrashGate` (`NSFileManager::trashItemAtURL` + `put_back`), `VolumeWatcher`, `CameraCard` & 4 MiB verified `ImportCopier` (`F_FULLFSYNC` + `F_NOCACHE` `Sha256` + `RENAME_EXCL`), `RelinkEngine`, `Duplicates`, `CaptureOneCatalogImporter`, `quick-xml` surgical `merge_xmp`, 48-LRU `MetadataReader`, and 3-tier `LogDetector`.
  - Video `preferredTransform` `1..=8`, `J/K/L` (`±1×..8×`) shuttle, `<`/`>` single-frame step, live Video → `Rgba16Float` → `DevelopEngine` grading, and `WriteGate`-gated `AVAssetReader`/Metal/`AVAssetWriter` HEVC & ProRes 422 video export.
  - `crates/ml` (`objc2-vision` segmentation / face landmarks / FeaturePrint rev 2 + PackBits `ai_mask_cache` in `thumbs.sqlite`), `crates/immich` (`ureq 3.6` + `rustls-platform-verifier`, Keychain `SecretStore`, 15-min delta sync, External Library `"Find Mine"`, 1440 px preview resolver, `__edit` publisher, soft-trash Bin `force: false`), and Capture One–style Multi-Recipe `ExportPlan` (`moxcms` sRGB / Display P3 / Adobe RGB / Rec.2020 Linear ICC, macOS ImageIO HEIC 8/10/10-bit HDR, `img-parts` EXIF/GPS-strip preservation, full-res 16-bit sandboxed RAW & Video dispatch).
- **120 Hz Liquid Glass, Behind-Window Vibrancy, Multi-Pane `WorkspaceTree` & Pro UI (`d066468`, `69f1004`, `1458692`):**
  - `crates/gpu`: `CompositeAlphaMode::PreMultiplied` `Rgba16Float` surface + reusable offscreen scene target + 3-mip Dual-Kawase blur pyramid + instanced WGSL `LiquidGlassPass` (analytical Capsule & continuous Squircle SDF bevel refraction, `<= 0.55 px` chromatic dispersion, `1.18×` vibrancy, dark/light `SurroundScheme` frost, top-left Fresnel specular rim, zero-blur *Reduce Transparency* fallback).
  - `crates/app` & `crates/ui`: behind-window `NSVisualEffectView` (+ runtime `NSGlassEffectView` probe) enforcing the **Color-Grading Guardrail** (translucent premultiplied Sidebar only; strictly `alpha = 1.0` neutral opaque photo/video surrounds & Develop Inspector).
  - Multi-pane single-pass scissor `GridRenderer` & `ViewerRenderer` (sharing developed textures across Fit + 100% splits, connected virtual-copy rails, `DualThumbnailSource` + background `EditedThumbStore` live updates across every edit commit/undo/redo/sync with instant `\` toggle, WGSL Focus Peaking `P`, Clipping `W`, 11-Zone hatching & 3×3 pointer sample, `SideBySide` compare, `view_develop_hash` full 28-tool invalidation).
  - Recursive `WorkspaceTree` (`LeafTabBar`, `TabTitleFormatter`, `SplitDropGeometry`, tear-off secondary windows, `⌥⌘L` Linked Grid↔Viewer), multi-scope Sidebar, 6-tier `GridHeaderBar`, 120 Hz marquee selection, 7-Tab Advanced & 6-Section Easy Inspector, `EditSlider` v2, 120 Hz canvas `overlays.rs`, 9 modal sheets (`dialogs.rs`), `RatingChime`, rich `NSPasteboard`, AppleEvent open-file/Dock-drop handler, German `Event::Text` shortcuts, and 100% EN/DE Fluent parity.
- **Verified:** **342 passing workspace tests + 18 `libraw` RAW pipeline tests** (`cargo test --workspace --locked` + `cargo test -p mirume-raw --features libraw --locked`), zero Clippy warnings (`--workspace` and `-p mirume-app --features turbojpeg,libraw`), zero `TODO`/`FIXME`/`unimplemented!` stubs, and self-contained `build/Mirume Rust Preview.app` rebuilt, `codesign --verify --deep --strict` + `otool -L` verified (`0` `/opt/homebrew` links), and live-smoke-tested on Metal (`first_present_ms: 285.4 ms`, `16-bit float · EDR`, `chrome_ms.p50: 1.10 ms`, `render_cpu_ms.p50: 0.41 ms`, `0` late frames, `0` source writes). Ready for **M8 (Windows & Linux beta)**.

## Next steps, in order

### Completed — Milestone M7.5 (`M7.5a–M7.5e` + Swift-Measured B&W Preset Parity, 2026-12-14)
All 5 sub-milestones in [`docs/RUST-REWRITE-PLAN.md`](RUST-REWRITE-PLAN.md#m75-production-hardening-cutover-blockers-bw-presets--performance-rust-only-before-m8) plus the direct Swift-measured B&W preset parity sweep (`crates/develop/tests/bw_swift_parity.rs`, all 12 presets at 0.0–0.1 MAE / ≤ 1.0 P95 vs Swift across non-RAW & RAW) are implemented and verified (**428 workspace tests + 18 `libraw` tests, 565/565 EN/DE Fluent keys, 0 Clippy warnings, `Mirume Rust Preview.app` v0.2.0 build 10 rebuilt**).

### Waiting on the owner
1. **Desktop hands-on trial** (`open "build/Mirume Rust Preview.app"` on a test folder — never client work without a backup) & real-photo B&W preset visual check.
2. **NAS folder name** for the M1 NAS listing check (read-only, sandboxed, numbers-only; pass bar ≤2× the 0.45 s spike for 8,072 files cold).
3. ~~Push approval for the first GitHub Actions CI run~~ — done 2026-12-16: the Rust code is on GitHub `main` and released as v0.2.0 and v0.2.1 (macOS). The Windows/Linux release CI stops on a Linux path bug; see [`DEVELOP-QUALITY-HANDOVER.md`](DEVELOP-QUALITY-HANDOVER.md), which also covers that day's develop-quality round.

### Next milestone — M8: Windows and Linux beta & optional hardware checks
4. **Optional hardware / debug-library checks:**
   - Run `build/target/release/mirume-cli upgrade <copy-of-debug-library.sqlite>` on a copy of the Swift debug library (counts & timings only).
   - Mains-power 120 Hz grid rerun (`crates/grid` vs `spikes/grid` with Low Power Mode off).
   - HDR on glass check with only the built-in XDR display attached (real PQ/HLG clip).
   - Optional 762-file card RAW comparison rerun when the card is mounted.
5. **M8 (Windows and Linux beta):**
   - Per-platform fast listing (`FindFirstFileExW` on Windows, `getdents64` + `statx` on Linux), real `VolumeRegistry`, OS Trash gates, and Windows `preserve_mtime` in `crates/fsio`.
   - Platform video/HEIF decoders, ONNX Runtime (`ort`) cross-platform `mirume-ml` backend, sandboxed `mirume-raw-worker`, fallback menu bar / OS clipboard / drag / reveal integrations, and CI/packaging (signed Windows installer, Linux AppImage) + beta-tester benchmark hand-off via `mirume-cli` (see [`docs/RUST-ARCHITECTURE.md`](RUST-ARCHITECTURE.md#6-milestone-8-porting-seams-windows--linux)).

### Later / conditional
6. **Frame pacing under heavy background load:** try wgpu 31 once `egui-wgpu` upgrades, and compare with `m0-bench.py pacing --diag` on the same loaded machine if needed.

## Leftovers

`SAFE-TO-DELETE.txt` at the worktree root lists 41 paths, about 47.4 GB in all:
- `build/spike-target`, `build/spike-results` (plus five superseded edit quality folders), `build/grid-library`, `build/video-clips` (spikes)
- `build/target`, `build/target-grid`, `build/m0-library`, `build/m0-results`, `build/Mirume Rust Preview.app` (M0 / grid)
- `build/lightcraft`, `build/lightcraft-target`, `build/lightcraft-results`, `build/lightcraft-*.log` (LightCraft evaluation)
- `build/grid-results` (keep until the mains-power rerun), `build/m1-tree`, `build/m1-bench`, `build/m1-results`, `build/m1-exp*`, `build/m1-final*` (M1 benchmarks)
- scratchpad files under `/private/tmp` (RAW path list, synthetic trees, LightCraft helper scripts, grid delegate scratch)

Homebrew's `libraw` (0.22.3) was installed for the RAW spike. Remove it with `brew uninstall libraw` if it is no longer wanted.

The user empties it with `scripts/leftovers.py delete`.
