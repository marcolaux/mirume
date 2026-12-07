# Develop — non-destructive editing

> **Next agent:** `docs/DEVELOP-HANDOVER.md` is the 2026-10-11 hand-off and largely history now; this file and the newer handovers named in `CLAUDE.md` are current. Design and research for the edit engine. Moved from the planning session on 2026-10-11; PLAN.md "Develop" points here. Owner: the develop session.

**Settled with the user, 2026-10-11 (after the plan):** macOS 27 deployment for the whole app; Edit mode uses Capture One–style **icon tabs**; editing works **in the viewer and in the grid** (the inspected tile updates on settle); **⇧⌘C / ⇧⌘V copy/paste adjustments**, and Copy Filenames moves to ⌃⌥⌘C.


## Context

Mirume is a fast viewer. The user now wants Capture One–class non-destructive editing for stills **and video**, built on Apple's stack, with multi-core / GPU utilisation and responsiveness as the top requirements. Reference: 18 Capture One 16 screenshots in `inspiration-for-edit/` (tool tabs: Crop/Rotate/Keystone/Lens/Grid · Base characteristics/Styles/Saved adjustments · Histogram/Layers & Masks · WB/Exposure/HDR/Levels/Curve/Color Editor (basic, advanced, skin tone)/Color Balance (master, 3-way, shadows/mid/highlights)/B&W/Clarity/Dehaze/Vignette · Portrait retouch (face, skin, blemishes, teeth, eyes) · Navigator/Focus/Sharpening/Noise/Grain/Dust/Purple fringe/Moiré · mask tools: draw, magic brush, AI select, linear/radial gradient, heal, clone).

The right inspector gets two modes, **Info** (today's `MetadataInspectorView`) and **Edit**, switched by a pill like the left sidebar's.

Decided with the user (2026-10-11): edits are **exportable** (and visible in Immich, see §Immich); develop settings are **also written as Lightroom `crs:` XMP** into the opt-in sidecar; scope is **stills + video**.

## What the codebase gives us today (research)

- **No live render path exists.** Stills are decoded once, encoded to JPEG/HEIC tiers (grid 512 / loupe 3200 / full 4096), cached, decoded back to `CGImage` and shown as `CALayer.contents` in a magnifying `NSScrollView` (`App/Mirume/UI/Viewer/ZoomableMediaView.swift`). No Metal view, no interactive `CIContext`.
- One `CIContext` in the process: `CoreImageStillRenderer.context` (`Sources/MirumeMedia/CoreImageStillRenderer.swift:53`), set up for one-shot export (`cacheIntermediates: false`). `CIRAWFilter` usage sets only decoder v9, scaleFactor, highlight recovery, lens correction.
- Grid/loupe RAW tiles are the **embedded JPEG** (Image I/O), so they can't show edits without a new render path.
- LOG correction is video-only, via `AVMutableVideoComposition` + `CIColorCube` (`Sources/MirumeMedia/Log/LogCorrection.swift`). Its handler is the hook video edits will share.
- Thumbnail cache key `ThumbnailKey(fileID, tier, colorInterpretationID)` (`Sources/MirumeDB/ThumbnailStore.swift:31`): the precedent for "render variant in the key".
- **`virtual_copy.edit_recipe BLOB` already exists** (`LibrarySchema.swift:521`) and is copied on duplicate. Originals have no recipe slot. `AssetID = FileID + VirtualCopyID?` routes per-version data (`VirtualCopies.swift:130-164` pattern for rating/note).
- Sidebar pill: `App/Mirume/UI/SidebarModePill.swift` (glass capsule, `matchedGeometryEffect`), hard-wired to `LibraryModel.sidebarMode`. Inspector hosted twice: grid `.inspector` (`LibraryDetailView.swift:135`) and viewer pinned/peek column (`ViewerView.swift:571`). `NoteEditor` has the debounce/flush/`ValueObservation` autosave pattern to copy.
- No XMP sidecar **writer** exists yet (planned M6). PLAN demands foreign properties be preserved.

## What Apple's SDK gives us (verified against MacOSX27.0.sdk)

**Built in, and used as is:**
- `CIRAWFilter`: decoder v9; `exposure`, `baselineExposure`, `shadowBias`, `boostAmount` (0 = linear, i.e. C1's "Linear response" curve), `boostShadowAmount`, `neutralTemperature/Tint/Chromaticity/Location`, `highlightRecoveryEnabled` (26), `localToneMapAmount`, `extendedDynamicRangeAmount`, `luminance/colorNoiseReductionAmount`, `sharpnessAmount`, `contrastAmount`, `detailAmount`, `moireReductionAmount`, `despeckleAmount` (each gated by `is…Supported`), `lensCorrectionEnabled` (on/off only, vendor data), `linearSpaceFilter` (our hook inside the RAW pipeline, before the tone curve), `scaleFactor`, `isDraftModeEnabled`. New in 27: `supportedCameraModels(version:)` and `downloadResources(timeout:)`, which must be called before decoding.
- Kernels: `CIKernel.kernels(withMetalString:)` (macOS 15) compiles Metal CI kernels at runtime, so **no metallib build step in SwiftPM**. `CIColorKernel`/`CIWarpKernel`/`CIBlendKernel`; `CIImageProcessorKernel` (26: multi-output; 27: tiled extents and reusable scratch surfaces).
- Rendering: `CIRenderDestination(width:height:pixelFormat:commandBuffer:mtlTextureProvider:)` + `CIContext.startTask`; 27 adds `estimateRender` / `plannedPeakMemory`. `CIImage.insertingTiledIntermediate()` (26) caches the decoded RAW stage. Context options `workingFormat RGBAh`, `cacheIntermediates`, `kCIContextMemoryLimit` (spelled `.memoryTarget` in Swift).
- EDR: `CAMetalLayer.wantsExtendedDynamicRangeContent`, `NSScreen.maximumExtendedDynamicRangeColorComponentValue`, `CISystemToneMap` (26) and `CIToneMapHeadroom` (15).
- Filters: `CIColorCurves` (1-D LUT curves), `CIColorCubeWithColorSpace`, `CIHighlightShadowAdjust`, `CIUnsharpMask`/`CISharpenLuminance`, `CINoiseReduction`, gradients (linear/smooth/radial/gaussian), `CIBlendWithMask`, `CIEdgePreserveUpsample` (guided upsampling for low-res masks and local tone), `distanceGradientFromRedMask` (26, mask feathering), `CIPerspectiveCorrection`/`CIKeystoneCorrection*`/`CIStraighten`, `CIAreaHistogram`, `CIAreaMinMax`, `CIPersonSegmentation`.
- Vision: `GenerateForegroundInstanceMaskRequest` / `GeneratePersonInstanceMaskRequest` (`instanceAtPoint` for click-to-select), `GeneratePersonSegmentationRequest`, `DetectHorizonRequest` (auto-straighten), face landmarks (portrait retouch). **New in macOS 27:** `GenerateIterativeSegmentationRequest(seedPoint:/seedBox:/seedScribbleBuffer:)` with include/exclude points, which matches C1's "AI select" and "magic brush" one-to-one (needs `downloadAssets()`, and now unconditional — the app targets macOS 27).
- Export: `CIContext.writeHEIF10/HEIF/JPEG/TIFF/PNG…`, ISO gain-map HDR encode options in ImageIO (15/26).

**Not in the SDK, so we write our own kernels:**
- per-hue HSL / colour editor
- 3-way colour balance
- clarity / structure, dehaze
- manual lens distortion / chromatic aberration / falloff (no lens profile database; vendor-embedded correction only)
- purple fringing
- grain
- levels
- luma curve (`CIToneCurve` is 5 points; `CIColorCurves` is RGB only)
- heal / clone
- skin smoothing

Apple has no public content-aware removal; healing is ours (frequency-separation patch blend).

## Architecture

### Targets
- **`MirumeCore`**: `EditRecipe` and its parts, plain `Sendable, Codable, Hashable` structs. Every tool is an optional group (nil = untouched), so copy/paste by group, styles and sync all fall out of it. The recipe carries `schemaVersion` + `engineVersion` (bumping the engine re-renders caches without changing looks silently). `recipeHash` (stable SHA-256 of the canonical encoding) feeds cache keys.
- **New `MirumeDevelop`** (Core + Media): the engine. It is GRDB-free and UI-free, so it can be unit-tested and benchmarked from a CLI.
  - `DevelopEngine` compiles `(source, recipe, renderIntent)` into a `CIImage` graph.
  - `KernelLibrary` holds the runtime-compiled Metal strings, compiled once and off-main at launch.
  - It also holds the `EditRenderContext`s, `HistogramProbe`, `MaskEngine` (Vision + rasterised strokes), `ExportRenderer`, and `CRSMapping` (recipe ↔ `crs:`).
- **`MirumeDB`**:
  - Migration v8: `file_edit(file_id PK, recipe BLOB, recipe_hash, engine_version, updated_at)`; `virtual_copy` gains `edit_recipe_hash`; `edit_style(id, name, kind style|preset, recipe, sort)`.
  - `setRecipe(_:for: AssetID)` / `recipe(for:)` / `recipeChanges(for:)` follow the rating/note routing.
  - `ThumbnailKey` gains a `recipeHash` component, with `thumbs.sqlite` migrated.
- **`MirumeCoordinator`**: export jobs, sidecar crs writing, Immich delivery.
- **`developbench`** executable: measures the engine on fixture files (see Verification).

### Render graph (stills)
Stages are separated by cached intermediates, so a slider drag re-runs only what follows its stage:

1. **Source**
   - RAW: `CIRAWFilter` at a `scaleFactor` snapped to powers of two of what the view needs. It carries decoder, highlight recovery, vendor lens correction, NR and moiré, plus WB/exposure *if* Spike 1 shows in-RAW re-render is fast enough; otherwise `boostAmount = 0` (scene-linear) and WB/exposure move to stage 2.
   - Non-RAW: `CIImage` linearised.
   - Video: the frame after LOG correction.
   - → `insertingTiledIntermediate()`.
2. **Optics & geometry**: manual distortion / CA (`CIWarpKernel`, per-channel scale), falloff, keystone (homography from guide lines, or auto via Vision horizon + line fit), rotation. → intermediate. Masks and crop are expressed in this corrected, uncropped, normalised space.
3. **Scene-linear tone**: WB (if not in RAW), exposure, HDR highlights/shadows/whites/blacks. The local tone uses a low-res blurred luminance plus `CIEdgePreserveUpsample` (no halos, and cheap at any zoom). Dehaze (dark-channel at low res, guided upsample), clarity / structure (multi-scale local contrast on luminance, low-res pyramid).
4. **Fused pointwise colour kernel**: one pass doing contrast, brightness, saturation, levels, RGB+luma curves (1-D LUT samplers built on CPU), colour balance master + 3-way (lift/gamma/gain in a log-ish space), colour editor (smooth hue-sector weights in OKLCh; basic 8 bands, advanced user sectors, skin tone with uniformity), B&W mixer, vignette. One kernel means one texture read/write per frame at any slider count.
5. **Layers**: for each layer, its adjustment subset is applied via stages 3–4 kernels, then `blendWithMask` (opacity × mask). Heal/clone layers are patch composites with feathered masks (frequency-separated for heal).
6. **Detail**: sharpening (luminance unsharp, threshold, halo suppression), grain (procedural, seeded in image space), purple fringe.
7. **Crop**, then the output transform: view transform + EDR headroom for display, or colour space / size for export.

Radii are defined in source pixels and scaled by the render scale, so fit and 100% look the same. Below 50% zoom, detail-stage effects are approximated, as in C1.

### Live canvas & responsiveness (the main engineering risk)
- **`EditCanvasView`**: an `NSView` hosting a `CAMetalLayer` (RGBA16Float, extended linear Display P3, `wantsExtendedDynamicRangeContent`), layered *above* the existing `MediaScrollView` and sized to the visible clip rect. The scroll view keeps handling zoom/pan/gestures; the canvas renders only the visible rect at backing resolution (Core Image's region-of-interest pulls only the needed source tiles). Display swaps from `CALayer.contents` to the canvas only when the item has a recipe or Edit mode is active, so pure viewing keeps today's fast path.
- **Threading.** The main actor only mutates the recipe and posts it to a `RenderScheduler` actor through a latest-wins mailbox. Frames are paced by the view's `CADisplayLink`: at most one in flight plus one pending, and stale frames are never queued. Graph building, LUT building and Vision run off-main (`@concurrent`). `CIContext`/`CIRenderTask` handle the GPU side. Nothing renders on main.
- **Two qualities.** *Interactive* (during a drag): visible rect at screen resolution, detail stage and AI refresh skipped. *Settled* (~120 ms after the last change): full quality, histogram refresh, edited-thumbnail write.
- **Contexts.** One interactive context: Metal device, `cacheIntermediates: true`, `workingFormat RGBAh`, memory limit sized to RAM. A separate export/thumbnail context with `cacheIntermediates: false`. Never per-render contexts.
- **Histogram & clipping.** `CIAreaHistogram` (256 bins × RGB+L) on a ≤512 px proxy of the output, GPU-side, read back as about 4 KB, at most every 3rd frame during drags. Clipping warnings come from a tiny overlay kernel.
- **Multi-core** use is the export/thumbnail queue: a `TaskGroup` sized to performance cores for decode/encode and file I/O, at most 2 concurrent GPU renders, NAS reads through the existing volume bandwidth gate. Vision runs on the ANE. Mask stroke rasterisation and curve LUT building go through `DispatchQueue.concurrentPerform`.
- **Memory** (the OOM history): every intermediate size is bounded by view and scale, `kCIContextMemoryLimit` applies, the edit session's base image is released on navigation, and `estimateRender.plannedPeakMemory` (27) guards exports.

### Edited thumbnails & grid
- When a recipe settles in the viewer, grid + loupe tiers are rendered from the in-memory base image (no NAS re-read) and stored under the `recipeHash` key. The provider asks for the recipe-keyed tile first and falls back to the unedited tile plus a small "pending" mark.
- Paste/sync to N items queues background renders through the pipeline's volume gate.
- The grid tile shows an "edited" badge. Virtual copies finally become meaningful: each copy has its own recipe.
- RAW+JPEG pairs: the recipe attaches to the side it was made on — the **RAW** unless the viewer was showing the JPEG — even though the tile identity is the JPEG. **One rule decides "the" edit** (`LibraryModel.editedSide`, 2026-11-08): the RAW's, else the JPEG's. The tile draws it, the viewer opens on it whatever side is remembered, and the grid's Edit panel edits it; the remembered side applies only to unedited pairs. The viewer's RAW/JPG choice marks an edited side with a dot.

### Video
- Same recipe subset: global tools only (WB, exposure, HDR, levels, curves, colour editor, colour balance, B&W, clarity, vignette, grain, crop/rotate). No masks or retouch in v1.
- Applied in the existing composition handler after `LogCorrection.apply`.
- The handler reads the recipe from a `Mutex`-guarded box, so slider changes show on the next frame **without rebuilding the composition**. This removes PLAN's "apply + seek nudge" limitation. When paused, the frame is re-requested by assigning the item's composition again: a zero-distance seek to the same time does **not** re-run the composition (measured, Phase 6a; `VideoDevelopTests.pausedRefresh`).
- Degrades render size before dropping frames (existing policy).
- Video export: `AVAssetWriter` + the composition → HEVC / ProRes 422 into the export folder (new file, original untouched).

### Persistence, undo, styles, copy/paste
- Recipes live in `library.sqlite` (originals: `file_edit`; copies: `virtual_copy.edit_recipe`), autosaved with NoteEditor's debounce/flush pattern and observed with `ValueObservation`.
- Undo/redo through the window's own history (`LibraryModel.undo`/`redo`, not an `UndoManager`), one step per slider drag / tool action; 100 edit steps deep, removals kept at 3.
- **History and snapshots** (the user, 2026-11-29). Pinned at the foot of the Edit face, in every tab, above the floating mode pill (first under the histogram; the user found the top too busy); each folds on its own. A slider step is named for its control and value ("Contrast +12", `EditSlider.endStep` → `DevelopModel.nameStep`), with the tool section as the row's detail; other controls (curve, wheels, levels) keep their tool's name.
  - *History* is session-only, per version (`EditHistory` / `EditHistoryBook` in MirumeDevelop: 100 steps a version, the 30 most recently edited versions). It is fed where undo entries are made (`registerEdit`) and follows ⌘Z/⇧⌘Z by the recipe they put back, so list and menu never disagree. A click goes to that step and is itself undoable ("History Step"); later steps stay, dimmed, until a new step is made from there, which drops them. Cleared on project switch, gone on quit.
  - *Snapshots* are named recipes in `edit_snapshot` (v17), routed like recipes (an original's by file, a copy's by copy), carried by removal and its undo, virtual-copy removal and card carry-over. A click applies one as an ordinary step; context menu: update with current settings, rename, delete. "Create Snapshot from This Step" on any history row.
- Before/after on `\`. Reset per tool / all.
- **Styles** (partial recipes, stackable) and **presets** (one tool) live in `edit_style`. A user can import/export them as `.mirumestyle` JSON.
- "Saved adjustments" is the copy/paste clipboard. Paste opens a group picker (like C1's "copy/apply" dialog).
- Sync applies to the whole selection.

### UI
- **Inspector mode pill**: extract `SidebarModePill` into a generic `ModePill<Mode: CaseIterable & Hashable>` with a `Binding`. The sidebar keeps using it. The inspector gets `InspectorMode { info, edit }` (persisted in `AppSettings`), placed at the top of both inspector hosts.
- **Edit mode layout**: a compact icon tab row like C1's (Base & Styles · Geometry · Exposure · Color · Detail · Layers & Masks · Portrait), a pinned histogram on top, and collapsible tool sections with reset / enable / auto (wand) / copy actions. Each tool's state is its own `@Observable` slice, so dragging one slider re-renders only that section.
- **Easy and Advanced** (2026-11-30, docs/EDIT-MODES-PLAN.md): a second floating pill beside Info/Edit, on the Edit face only (`DevelopModel.editMode`, default Easy, remembered). Advanced is the tabbed panel above, unchanged. Easy is one list (Looks, Light, Color, Effects, Crop & Straighten, Portrait once a face is found) writing the base recipe only. Its controls are data (`EasyEdit.Control`): any control in use that the layout lacks appears in its section, marked, with Keep in Easy and its own reset; only what has no Easy-sized control (curve, colour wheels and editor, levels, burn edges, layers, looks after the first) is named in a pinned row with Show in Advanced and Reset. Both modes' layouts can be edited (Customize Controls; Advanced by tool, `AdvancedTools`). The rules are in MirumeDevelop (`EasyEdit.swift`, `EasyControls.swift`), tested there.
- **Controls** (all custom):
  - `EditSlider`: label, gradient track for K/tint, editable value field, double-click to reset, ⌥ for fine, scroll wheel, arrow keys.
  - Curve editor and levels editor over the histogram.
  - Colour wheels with lightness arcs (SwiftUI `Canvas`).
  - Hue-sector editor.
  - Mask tool palette with on-canvas overlays (brush cursor, gradient handles, red mask overlay).
- **Where edits apply**: in the viewer, to the current item. In the grid, to the inspected item, with the tile updating at settle; an "Apply to N selected" sync acts on the rest.
- **Keyboard** (audited 2026-10-11; "viewer" = keys the viewer handles while it has focus):

  | Key | Where | Does | Notes |
  |---|---|---|---|
  | ⌘E | menu, anywhere | Export… | Standard "Use Selection for Find" is ⌘E in text fields; a menu key wins there. |
  | ⇧⌘C | menu | Copy Adjustments | One photo. Not ⌘⌥C (Copy Files). |
  | ⇧⌘V | menu | Paste Adjustments | The last-used tools. |
  | ⌥⇧⌘V | menu | Paste Adjustments Selectively… | The system's "Paste and Match Style" is the same chord; in a note editor the menu item wins. Decision for the project owner. |
  | ⌘Z / ⇧⌘Z | menu | Undo / Redo (library undo stack, edits included) | Not the text field's. |
  | C | viewer | Crop on the picture, toggles | Stills only; ignored without a decoded source. |
  | E | viewer, grid | The Edit face; the second E puts back exactly what the first found (the Info face, the panel closed again if E opened it) | Since 2026-11-30 (docs/EDIT-MODES-PLAN.md, `EditFaceKey`). Works with nothing selected in the grid: the panel's "Select a photo to edit". |
  | F | viewer, grid | Full screen on / off | Since 2026-11-30: the window's own toggle, as View ▸ Enter Full Screen (⌃⌘F, which still works). Not a menu key: a bare letter there would take the key from text fields. Escape keeps its viewer meaning. |
  | P | viewer | Focus peaking on / off | F until 2026-11-30. Also the scope button on the histogram, with a strength popover (chevron); remembered. On screen only. |
  | W | viewer | Exposure warning (clipped highlights and shadows) on / off | E until 2026-11-30. Also the triangle button on the histogram; remembered. |
  | M | viewer | Show Mask on a still with a layer open; **Mute** on a clip, or with no layer open | One key, two jobs, by context. |
  | [ / ] | viewer | Brush smaller / larger | Only while the mask tool is active. |
  | \ | viewer | Before / after | Only while the canvas has the frame. |
  | Return | viewer | Apply keystone guides (keystone tool); end crop / mask / eyedropper tool | |
  | Escape | viewer | End the active on-picture tool first; otherwise close the viewer | A tool never closes the viewer. |
  | ⌥ | mask overlay | Erase for one stroke / exclude point (AI select) | Also ⌥ on a slider: fine adjust. |
  | ⇧ | crop, radial angle | Keep aspect; snap the angle to 15° | |
  | I, T, Z, X, U, 0–5, J/K/L, `,` `.` `<` `>`, arrows, Space, Tab | viewer | Existing: inspector, note, zoom, reject, unrate, rating, shuttle, skim, step, navigate | None reused by Develop. |
  | I, T, Return, Space | grid | Existing: inspector, note, open | Develop adds E and F (above). |

  Collisions found: none inside the viewer (every case is unique; `M` is the only context-split key). The two chords that overlap a system text command are noted above. E and F, like every bare letter, stand down while a text field has the keyboard: the field takes the key first, `isEditingText` covers the notes, and both check for a field editor as first responder.
- All strings go through `Localizable.xcstrings` (EN + DE). German terms follow C1's own (screenshots).

### crs: XMP write (opt-in, extends invariant 3)
- Build the missing sidecar writer: read → merge → write a new/updated `.xmp` beside the file, preserving all foreign properties.
- Map our recipe to `crs:`:
  - Exposure2012 / Contrast2012 / Highlights2012 / Shadows2012 / Whites2012 / Blacks2012
  - Temperature / Tint (RAW) or IncrementalTemperature (non-RAW)
  - Vibrance / Saturation / Clarity2012 / Texture / Dehaze
  - HSL 8-band, ColorGrade*, ToneCurvePV2012 (+R/G/B), ConvertToGrayscale + GrayMixer*
  - Sharpen*, LuminanceSmoothing / ColorNoiseReduction, Grain*, PostCropVignette*, Crop*, Perspective*, DefringePurple*
  - Masks only as far as gradients map
  - Approximate by nature, and documented as such.
- **Guard (decided)**: if a sidecar already holds develop settings we didn't write (no matching `mirume:recipeHash` marker), its `crs:` is never touched. The file gets an "edited in Lightroom" badge.
  - Starting to edit such a file prompts "This file has develop settings from another app. Edit a virtual copy instead?"
  - The copy is DB-only, since copies never reach `.xmp`, so no conflict is possible.
  - The prompt can seed the copy from the parsed `crs:` values.
- Immich's own `SidecarWrite` merges fields and keeps ours, but it does rewrite the file. We treat a changed mtime as an external change (re-read, keep our `crs:` if the marker still matches).
- Only originals (copies never reach `.xmp`, existing rule). Also read `crs:` on scan → "Start from Lightroom settings" (later).

### Immich (decided: render + stack, automatic)

**What Immich v3.3.1 offers (research):**
- Its own edit API (`PUT /assets/{id}/edits`, v2.5+) stores only crop, rotate and mirror. It cannot carry tone or colour.
- Immich never reads `crs:`.
- `PUT /assets/{id}/original` is gone in v3.
- Stacks (`POST /stacks`, `assetIds[0]` = primary) can mix sources if both assets have the same owner.
- An external-library file overwritten in place is re-extracted on scan. It keeps its asset id, albums and stack.

**Flow:**
1. **Settings.** The user picks an **edits root** on the NAS (e.g. `NAS/Photo-Edits`). It is registered in Immich as an external library owned by the same user. We add it as an `external` path mapping (existing `immich_path_mapping`).
2. **Trigger.** When a file Immich knows (mirror row exists) has a settled recipe (no change for ~30 s, or the user leaves the image), the `ImmichEditPublisher` (Coordinator) queues a job.
3. **Render.** The job renders full-res HEIC or JPEG (a setting) through the export renderer, with EXIF/GPS/date copied. It writes `<editsRoot>/<original's subpath>/<stem>__edit.<ext>` atomically (temp + rename, same folder).
4. **Scan and stack.** `POST /libraries/{id}/scan` (admin key; without one, rely on Immich's periodic scan), then poll the mirror for the new asset by path, then `POST /stacks [renderID, originalID]`. The render becomes the primary, so the timeline shows the edit.
5. **Re-edit.** The same path is overwritten and the stack survives.
6. **Reset to no recipe.** The render file is removed (our own output, tracked in a `published_render` table). Immich then offlines and trashes it.
7. **Virtual copies** publish as `__edit-2`, `__edit-3` and so on, in the same stack.

**Guards:**
- Our scanner **excludes the edits root**, and `published_render` marks those files as derived, so renders never come back in as source media.
- We never write into a folder that holds originals. We only ever overwrite or delete files that `published_render` says we wrote.
- The user should mount Immich's view of the NAS `:ro` for originals (documented in Settings). Immich can otherwise delete trashed external files.

### Invariants & PLAN.md updates
- Invariant 2 generalises: **all edits are display-time GPU work**; originals are byte-identical. Add a PLAN.md "Develop" section.
- Inventory rows:
  - Exports: a user-chosen folder, always new files, never over a library file or an existing file.
  - Video exports: same.
  - XMP sidecars now carry `crs:` develop settings (still opt-in).
  - Immich renders: `<editsRoot>/…/<stem>__edit.<ext>`, only under the configured edits root. We overwrite or delete only files listed in `published_render`.
- Extend the CI byte-identity test: a session that edits, exports and writes sidecars still leaves every fixture source byte-identical with an unchanged mtime.
- Update `CLAUDE.md`'s module table (new `MirumeDevelop`, `developbench`) and the stale lines in `docs/APP-BRIEF.md`.

## Phasing (each phase shippable)
0. **Spikes** (`developbench`):
   - in-RAW vs post-demosaic WB / exposure re-render latency at viewport scale
   - Metal-string kernel compile time
   - 5K viewport render fps with the full graph
   - RAW decode time per scale
   - peak memory
   - `GenerateIterativeSegmentationRequest` latency

   Decide where WB/exposure live.
1. **Foundation**: Core recipe, DB v8, engine stages 1/3/4 (WB, exposure, HDR, levels, curves), `EditCanvasView`, Info/Edit pill, histogram, crop/rotate/flip, undo, autosave, edited thumbnails, before/after.
2. **Colour**: colour balance (master / 3-way / ranges), colour editor (basic / advanced / skin tone), B&W, base characteristics (decoder, curve), styles/presets, copy/paste/sync.
3. **Detail & optics**: clarity/structure, dehaze, vignette, sharpening, NR, grain, purple fringe, moiré, lens (vendor toggle + manual), keystone (guides + auto), focus/navigator panes.
4. **Output**: export (JPEG / HEIF 8/10-bit with HDR gain map / TIFF 8/16, size, colour space, metadata, naming, process recipes, batch), `crs:` sidecar writer, Immich delivery.
5. **Layers & masks**: brush/eraser, linear/radial gradient, magic brush + AI select (iterative segmentation on 27, foreground/person instance masks as one-click presets), subject/background/people one-click, colour/luma range refine, combine, feather, per-layer adjustments, heal & clone.
6. **Video**: live recipe in composition, video export.
7. **Portrait**: face detection, skin smoothing/blemish/dark circles, teeth, eyes.

## Phase 5 design: layers and masks (settled 2026-10-11)

**Recipe.** `EditRecipe.layers: [Layer]`, applied in order over the base edit. A layer has:
- an id, a name, an on/off switch, an opacity (0…100);
- a `Mask`;
- its own adjustments, as an `EditRecipe` of which only the **layer tools** count:
  - white balance (as a relative temperature/tint shift)
  - exposure, HDR, levels, curves
  - colour balance, colour editor
  - clarity, dehaze

  Decoder-level tools, geometry, detail and nested layers are ignored inside a layer. `copyGroup` gains `.layers` as one tool, so styles and paste can carry layers.

**Mask.** An ordered list of components, each with a mode (add, subtract, intersect), an invert switch and a shape:
- brush strokes (points, radius, hardness, flow, eraser)
- linear gradient (start, end)
- radial gradient (centre, radii, angle, feather)
- AI subject, AI person, AI select (Vision include/exclude seed points)
- colour range, luminance range (refine against the picture)

A mask-wide feather (0…100) softens the combined result.

**Coordinates.** Every mask point is normalised (0…1, origin top-left) in the **source's oriented, lens-corrected frame, before any recipe geometry**: quarter turns, flips, keystone, straighten and crop. None of them moves a mask; a brush stroke stays on the thing it was painted on. The overlay maps viewer document points with `GeometryMath.sourcePoint` (output → mask space) and draws with `outputPoint`. Both are tested against the actual render. Radii are fractions of the frame's long edge.

**Engine.** Layers run after the base `develop` pass and before the detail stage:
1. Each layer's mask is built at render scale as a single-channel `CIImage`.
   - Gradients: built-in gradient filters.
   - Brush: strokes rasterised on the CPU into a bitmap at most 2048 px on the long edge, cached by stroke hash, then upsampled.
   - AI masks: the Vision mask, cached per (file, component, seeds) in memory and the thumbnail store.
   - Ranges: a colour kernel on the picture.
   - Components are combined with a colour kernel per mode.
2. The layer's adjustments run through the same stages as the base: the HDR and local stages on the shared twin, then the fused `develop` kernel with the layer's parameters.
3. The result is blended with `CIBlendWithMask` (mask × opacity).

The **same `develop` kernel used twice in one graph** must join the pairwise hazard sweep (base + layer, two layers) before anything ships.

**Vision.** On macOS 27:
- `GenerateIterativeSegmentationRequest` with include/exclude seed points backs AI select and the magic brush.
- `GenerateForegroundInstanceMaskRequest` and `GeneratePersonInstanceMaskRequest` back one-click subject and people.

Requests run off-main on the source's proxy (≤ 1024 px). The results are refined to full size with `CIEdgePreserveUpsample` guided by the picture.

**UI.** A Layers & Masks tab:
- A layer list: add, delete, rename, on/off, opacity, reorder.
- Mask tools on the canvas overlay: brush (with `[`/`]` for size and ⌥ to erase), linear and radial gradient handles, click-to-select for AI.
- Show Mask (`M`): a red overlay.
- The layer's adjustments reuse the existing tool sections, bound to the selected layer's recipe.

**Split.**
- Core types and Vision: the develop session.
- Mask engine and layer graph: the engine session, after its cost pass.
- Tab, overlay tools and mask display: the UI session, after video.

## Phase 7 design: portrait retouching (settled 2026-10-11)

**Portrait tools are layers.** Each tool is an ordinary layer with a face-part mask and ordinary adjustments, named "Portrait · Eyes" and so on. So everything is visible, adjustable, maskable further, copyable and undoable in the Layers tab, and the engine needs one new operation, not a parallel pipeline.

- **Masks:** `MaskShape.face(FaceRegion(part:, face:))`, with parts skin, eyes, irises, teeth and lips, one face or every face. `FaceMaskStore` runs Vision's `DetectFaceLandmarksRequest` once per picture on the same ≤ 1024 px render as the AI masks, draws each part as filled landmark outlines on the CPU, and softens them in proportion to the face. Skin is the face oval, grown up for the forehead, minus the eyes, brows and mouth (each grown slightly).
- **Smoothing:** the new layer-only tool `EditRecipe.smoothing` (amount, texture). It is frequency separation: blur the low frequencies and keep a share of the fine texture. This is the engine session's one Phase 7 operation; it joins `Tool.layerTools`.
- **The Portrait tab** (UI session):
  - "Find Faces", and a face picker (all or one).
  - Sliders that create or update their layer:
    - Skin: Smoothing and Texture, plus Even Tone (the colour editor's skin uniformity).
    - Eyes: Brighten (exposure), Whiten (saturation down, exposure up).
    - Irises: Enhance (clarity, saturation).
    - Teeth: Whiten.
    - Lips: Saturation.
  - Removing the last non-zero slider of a part removes its layer.
- **Blemish removal** is heal, which is the rest of Phase 5 (heal/clone), not built yet.

## Status (2026-10-11)

**Phase 1 built, awaiting the user's visual check** (commits 135ed92…e04f00c):
- Recipe (Core), migration v8 (`file_edit`, copy recipes, `edit_style`), engine stages 1/3/4 and geometry, histogram.
- Inspector Info/Edit pill. Edit tabs: Base Characteristics, Crop & Rotation, Exposure & Tone (WB, Exposure, HDR, Levels, Curve).
- Live Metal canvas in the viewer, undo per gesture, autosave, `\` before/after, edited grid tiles with badge, German strings.

**Phase 1 gaps, still to do:**
- Interactive crop overlay. Only aspect presets exist today.
- WB eyedropper and auto WB.
- Grid editing works on the inspected item, but its tile updates only after the viewer (or a background tile render) has drawn it. The fast path needs the viewer.
- Before/after is viewer-only.

**Phase 2 built, awaiting the user's visual check:**
- **Colour tools:** Color Balance (master, 3-way, single zones), Color Editor (basic 8 bands, advanced ranges, skin tone with uniformity), Black & White (sensitivity, split tone). They run in OKLab, fused with tone into one `develop` kernel, with a hue-indexed LUT baked on the CPU.
- **Copy/paste adjustments:** ⇧⌘C / ⇧⌘V, plus ⌥⇧⌘V for "selectively" with a tool chooser, remembered across launches. Copy Filenames is now ⌃⌥⌘C.
- **Sync** to the grid selection, and **styles** (save, apply on top, delete).
- **One undo history per window**, removals and edits together, now with **redo**. This fixes a Phase 1 bug: edit undo had been registered with an `UndoManager` that ⌘Z never reached.
- **Histogram from a 512 px proxy.** It used to re-evaluate the full graph per frame (~85 ms, in Phase 1 too). Now it takes 3.3 ms p50 / ~5 ms p95. The proxy is rebuilt off the render path once decoder settings rest for 150 ms.
- **Frame cost:** the colour tools add about 1–2 ms per frame (synthetic `developbench --synthetic`). Absolute frame times on 2026-10-11 afternoon were inflated by other GPU load (~35% device utilisation): the Phase 1 commit measured 22–24 ms p95 then vs 13–14 ms in the morning. Re-measure on a quiet machine.

**Phase 3 built, awaiting the user's visual check** (2026-10-11, `a065209` … `6849755`):
- Recipe groups: clarity/structure, dehaze, vignette, sharpening, noise reduction (RAW in the decoder; nil = decoder default, sliders start there), grain, purple fringe, moiré (decoder), lens (distortion, CA, falloff), keystone.
- Engine graph: still NR → lens → HDR → dehaze → clarity → `develop` → sharpen → fringe → geometry with keystone → finish (vignette + grain on the output frame). The local stages share one 768 px twin. 25 tests incl. the pairwise hazard sweep.
- UI: Detail tab; clarity/dehaze/vignetting under Exposure & Tone; keystone and lens under Crop & Rotation.
- **Frame cost not yet within budget with everything on:** ~9–12 ms over passthrough at 100% (busy GPU). A per-drag cost pass (cached intermediates at stage boundaries) is in progress.

**Phase 1–2 gaps closed:**
- Interactive crop frame in the viewer (C; handles, move, draw fresh, aspect lock, Return/Esc).
- White-balance eyedropper (`WhiteBalancePicker`, Newton against the decoder) and Auto White Balance (gray world through the same solver).
- Auto Straighten (Vision `DetectHorizonRequest`) and keystone guide lines (`KeystoneSolver`).
- Grid editing is live: with Edit open over the grid, the inspected photo is decoded and a tile worker pushes previews and the histogram per change.

**Phase 4a built:** export of edited stills (File ▸ Export… ⌘E), see PLAN.md's write inventory.

**Multi-preset export built (2026-11-16):** File ▸ Export… is Capture One's process recipes. The sheet lists groups and presets with checkboxes (a group's is tri-state over its members, by reference) and edits the selected one; every ticked preset is written for every photo and clip. Six built-ins, editable and restorable: Instagram (fit 1080 × 1350), Web (2048), Full HD (1920), 720 (1280), Full 100% and Full 85% (original size), all JPEG sRGB, `{name}-{preset}` into `export/` next to the original. A preset holds format, size (with Fit in Box and Don't enlarge), colour, metadata, what clips become (HEVC, ProRes 422, or left out; clips take the size rule, never enlarged), a location (next to the original, the folder chosen when exporting, or a fixed folder) with a subfolder template (`{date}` `{year}` `{month}` `{today}` `{preset}`), a file-name template and a file tag. Package: `ExportPreset`, `ExportPresetLibrary`, `ExportSettingsStore` (one blob, migrating the old sheet's keys), `ExportTemplate`, `ExportPlan` (draft → facts → finish), `ExportFileWriter`; app: `ExportModel`, `ExportSheet`. Each original is read once for all its presets (`DevelopSource(stillData:)`, `ExportMetadata`), presets rendered largest first. Export folders inside sources are recorded in `export_folder` (v16) through `ScanCoordinator.registerExportFolders` before the first byte and skipped by every scan, including one already running.

**Per-drag cost, first measurements** (2026-10-11, `developbench --drag`, synthetic 6000×4000 still, full Phase 3 recipe, one slider varied per frame; GPU 28–37% busy from other apps, so pessimistic; memory target 2048):

| slider | p50 / p95 ms at fit (0.54) |
|---|---|
| WB, noise reduction, HDR, dehaze | 44–48 / 47–78 |
| lens distortion | 56–66 / 95–101 |
| keystone | 54–63 / 131–137 |
| clarity, contrast, colour balance | 9–11 / 11–17 |
| sharpening | 7–8 / 9–11 |
| fringe, vignette, grain | 3–4 / 4–5 |

**Findings:**
- Anything upstream moving re-runs every dependent local base's `CIEdgePreserveUpsample` at full render size, ~10–14 ms each (HDR slider: 0.8 ms alone, 25.7 ms with dehaze + clarity on).
- Lens with CA costs ~15 ms: 3 warps + merge + falloff.
- A keystone drag recomputes everything upstream; probably `CIPerspectiveCorrection`'s changing ROI defeats the cache. Straighten and crop drags are likely the same (unmeasured).
- **Correctness bug: at 100% with the full recipe on 24 MP, the app's 512 MB context fails to render** ("memory requirement 575634432 too big" = three full-frame RGBAh buffers). Likely the whole-frame ROI of the perspective filter and of the small-twin lanczos.
- Explicit cached intermediates: only one **after optics** is a clear win (WB 46→37, HDR 45→27, dehaze 48→28, lens 66→41). Cuts after the local stages or before geometry thrash the cache.

**Plan, in order:**
1. Keystone as a `CIWarpKernel` on `GeometryMath`'s `Homography`, with an exact ROI. This fixes the keystone drag and probably the 100% memory failure; fix that first. Keep 100% inside the 512 MB target unless a measurement says otherwise.
2. One shared, cached, half-resolution guide from the pre-HDR image for all three guided upsamples, upsampling at ~1536 px with the kernel bilinear-sampling the rest (~¼ the cost each).
3. Lens: skip the green warp without distortion; fuse falloff into the merge.
4. Keep the after-optics intermediate; re-test the other cuts at 512.
5. Fuse sharpen + fringe.
6. Re-run `--drag` at fit and 100%, memory 512, on a quiet GPU, plus the pairwise test.

**Cost pass result** (2026-10-11, `127e7e7`). Real Panasonic RW2 (24 MP, decoder v8), memory 512, full Phase 3 recipe; GPU 40–45% busy from other apps, so pessimistic. p95 ms, fit / 100%, no auto-cache:
- WB 124 / 238, NR 161 / 1798, lens 160 / 1842
- HDR 31 / 55, dehaze 81 / 50, clarity 34 / 46
- contrast 16 / 31, colour balance 14 / 71, sharpening 15 / 484
- keystone 6 / 17, vignette 5 / 8, grain 5 / 9

The Phase 1 gate recipe (WB, HDR, tone, curve) went from 19.1 to 8.7 ms p95 at fit.

What remains slow:
- **Decoder sliders (WB, NR) and lens re-run the whole local chain at full frame.** With nothing else on, WB alone is 4–6 ms; adding dehaze or clarity makes it 83–100 ms.
- **Memory at 100%:** the decoder baseline is 4–5 GB, and peaks reach 8.7–9 GB at fit and 11.2 GB at 100% with everything on. The peaks are transient whole-frame IOSurfaces from the local stages, not bounded by `memoryTarget`, and they relax when idle; `cacheIntermediates` doesn't change them.

**100% fix, done (`5be5f3a`):** the local stages' bases come from the half-scale decode; at most 2 decoder scales. Same file and recipe, at 100%:
- Peak footprint: 4.1 GB at fit and 5.4 GB at 100% for HDR and exposure (3.1 and 3.4 GB with exposure alone); 5.3 and 6.2 GB with every tool on (6.2 GB on record at 100%). Dropping the engine's cut right after the decoder is what brought this down (see `cutIsInDecoder`): it was a whole-frame buffer rewritten each tick.
- p95: WB 254 → 94 ms, NR 2111 → 133, lens 1867 → 429 (95 without auto-cache), HDR/dehaze/clarity 50–165 ms, later sliders 5–43 ms.

The floor for decoder sliders at 100% is ~75–100 ms: the half-scale reference re-decodes with the new WB. Going lower would mean bases from the 512 px proxy, which lag and snap during a drag. Declined.

The interactive context keeps automatic caching on: without it, the 100% peak is 8.1 GB.

**Open small items:** export `{counter}` in grid order (`library.contents.index(of:)`, pairs via their representative); HDR HEIF export is built but hidden until `DevelopSource` asks the decoder for extended range (`extendedDynamicRangeAmount`).

**Phase 4b built (2026-10-11):**
- `XMPSidecar` (Media): merge, atomic replace, `crsHash` guard.
- `CRSMapping` (Develop).
- `DevelopSidecars` (app): opt-in setting, originals only, two seconds after an edit rests.
- The Edit panel's "edited in another app" notice, with "Edit a Virtual Copy".
- Develop invariant test.
- Still to do: "start from Lightroom settings" on scan.

**Phase 6a built:** live edits on video playback (`VideoDevelop`, `VideoDevelopDriver`). Grain is held back from video until the engine seeds it per frame. Video export (6b) is not built.

**Navigator built.**

**Phase 5 in progress:**
- Done: Core types, `AIMaskStore` (Vision), `BrushRaster`, `MaskBuilder`, `GeometryMath.outputPoint/sourcePoint`, and DevelopModel's layer API (`activeLayerID`, `toolRecipe`, `editTools`/`applyTools`, `masksChanged`).
- Next: the layer graph in `DevelopEngine` (engine session, after the cost pass), and the Layers & Masks tab (UI session).

**Next:** the per-drag cost plan above, then Phase 5 to completion, then 4c (Immich render + stack) and 6b (video export).

**Compare & LUT round in progress** (2026-10-13, plan in `docs/COMPARE-LUT-PLAN.md`; phases here are that round's own numbering, not the section's):
- Done, package-side: the recipe's LUT group in Core (`EditRecipe.LUT`, digest = content identity; paste and video included, layers excluded), `CubeLUTWriter` (.cube output with the Lumix photo-style header), `CompareCompositor` (split/wipe before/after as pure geometry), `LUTAdapter` (the once-per-digest bake that pre-adapts a cube into the working space; DJI D-Log M throws, never guesses), `LUTStore` (the user's managed `Develop LUTs` library — see PLAN.md's write inventory), and the engine's LUT stage (one `CIColorCube` + an intensity blend, first of the final stages, no new kernel). The look stage joins the stale-frame matrices.
- Done, app-side: the viewer's compare (Y) — `DevelopModel` state, the canvas's materialized-original snapshot and two-region wipe, `DevelopCompareOverlayView`'s divider chrome, `\` mutual exclusion, EN+DE labels. Pending the user's visual pass.
- Done: `LUTCatalog` (the app's `LUTResolving` — bakes serialized on an actor, synchronous answers from a lock, tombstones retried by warm).
- Done 2026-11-08, **the stack**: `EditRecipe.luts` is an ordered list of up to `LUT.maxStack` (4) entries, each with its own digest, domain, intensity and switch; `normalized` drops nameless entries and caps the list, and a pre-stack recipe's single `lut` key decodes as a one-entry stack (re-encoded as `luts`, so such a recipe re-renders its tiles once). The engine runs the entries in order, each `CIColorCube` + blend over the previous one's result — the plain loop, measured before any pre-composition: four 33-point identity resamples drift ~0.011 on a channel (`LUTStageTests.stackCap`), the precision cost the cap bounds. The panel (`EditLUTTools`) shows the stack as numbered slots (open slot carries the controls; up/down/remove per slot; a pick replaces the open slot, "Add LUT" arms an append; cells badge their slot number). Removing a LUT from the library *retires* it (`LUTStore.retire`): out of the picker, table kept, so recipes keep rendering it, and a slot naming a retired LUT offers "Restore to Library". The film simulations ship since the same day: the user asked for the upstream spektrafilm 0.3.4 run and it went through — 16 stocks at 33³ (every negative film upstream 0.3.4 has, the five cine negatives on Kodak 2383) in `App/Mirume/Resources/FilmLuts/`, with a note per stock where it matters (tungsten balance, pushes; `FilmSimNotes.swift`, keyed by the manifest’s `film` slug) (`docs/FILM-SIM-BAKE.md`), each cube's header and Settings ▸ General carrying spektrafilm's attribution, the license text beside the manifest. The first ship (20 stocks) was wrong twice over and re-baked the same evening after the user saw every stock overexpose a well-exposed RAW: upstream's default input gain for sRGB (`stops_above_midgray = 4`, gain 2.88) lifts mid-grey ~1.5 stops — the tables now bake at 2.47 (gain 1, mid-grey 0.466 → 0.46) — and the four slide films, printed on paper by a LUT creator that cannot scan a positive, were inverted; the ship bake refuses both (`FilmBakeError.exposureGain`, `.invertedTable`). The engine's LUT stage was checked along the way and is right: `LUTAdapter.bake` indexes by working-linear, encodes to sRGB for the lookup, and the stage matches the table's sRGB output back to linear. Note for anyone renaming a stock: the display name sits in the cube's TITLE line and so in its digest, so renaming after shipping orphans recipes that reference the old digest; the first bake's lowercase "400h"/"100f"/"Xtra" names were corrected *before* anything shipped. **2026-11-09, the darkroom bake:** the user found the identity-gain tables contrasty with mushy darks; measured, that is the print paper's Dmax shoulder meeting a RAW render that keeps a quarter of its pixels 5–8 stops under mid-grey. The fix is the scanner's job done ahead of the film — `scripts/film-sims/bake_bundles.py` lifts the deep shadows in log space before spektrafilm sees the scene (per-stock knee/slope, mid-grey untouched) and sets the scanner's white point from the picture after it (the paper's curve kept to +1 stop, then an even slope to display white instead of the paper's 0.85, which the user saw as muted highlights — the screen is the reference, not the print, printing being a later workflow of its own; on luminance, so highlight colour stays the film's; a plain gain above a knee was tried first and boosted the upper midtones while leaving the peaks flat), and the same in the lows: the film's curve kept to −1 stop, below it the digital render's shadow shape scaled to meet it, so black is the base's black and no LUT makes more pixels black than the render without it (a review FAIL), scans the four slides instead of printing them, and moved UltraMax to Ektacolor Edge after Ultra Endura twisted its hues. **20 stocks ship**, each passing `scripts/film-sims/review_luts.py` (metrics plus synthetic proof sheets an agent may look at) on both Debug fixtures; `docs/FILM-SIM-BAKE.md` has the measurements and the lift table.
- Done 2026-11-09, **the Looks tab** (the user: "optimize the UI and UX of the lut panel… a new sidebar section besides color"; four choices put to them, all taken as recommended): `EditTab.looks` between Color and Portrait (icon `film.stack`), Color's LUT section gone. Two sections. *Applied Looks*: each slot a row — thumbnail in the photo's aspect with the slot number, name (+ Custom badge), intensity slider inline with its percentage, the enable checkbox, a ⋯ menu (Move Up/Down, Input Domain…, Remove from Stack); the open row adds status, the stock's note and the domain row; "Add Look" arms an append; a pick with no row open swaps the *last* slot, so a single look behaves like a picker. *Library*: an All/Film/Custom segmented filter when both groups exist, a search field past eight entries, a 3-column grid (2 with "Large Previews", an `@AppStorage` preference in the ⋯ menu) whose cells take the open photo's aspect ratio (`DevelopSource.orientedSize`, clamped 0.6…2.2), "None" first. Select mode is gone: ⌘-click toggles, ⇧-click ranges, the checked set shows a "n selected · Remove… · Clear" bar, and the context menu and hover minus remove. `LUTThumbnail` is the one preview view the rows and cells share. Drag-to-reorder was left out (a `List` inside the panel's `ScrollView`); the menu moves slots.
- Done 2026-11-09, **the LUT's input domain is detected, not asked** (the user: "ideally we don't need to select the color space in the LUTs — overridable nice, but otherwise preferably hidden"): `LUTDomainDetector` (Media) decides once per LUT at import, in order of certainty — this app's own `# Input domain:` header line (an exported look re-imports exactly), the `#LUMIXPHOTOSTYLE` marker (V-Log), a log profile named in the filename or TITLE (the `LUTLibrary` token rule, mapped to the recipe's domains), and last the table's own shape, which tells a display look from a log conversion (grey axis: code 0.75 at display white, mid-grey code mid, code 0.2 dark) but never one log curve from another, so a log-shaped table with nothing named is marked `logUnknown` and asks. `StoredLUT` carries `inputDomain` + `domainEvidence` (index fields `domain`/`domainEvidence`; older entries are detected on the next `list()`); a slot picking a LUT starts from it; the slot shows the domain as a fact with a "Change…" link and a caption naming the evidence, and opens the picker unasked only for `logUnknown`. A change is remembered for the LUT in the library (`setInputDomain`, evidence `user`). Bundled film simulations are display input. `CubeLUT` now keeps header comments (`comments`) for the header rules; tests in `LUTDomainDetectorTests`.
- Done 2026-11-09, **removing custom LUTs**: a hover minus button on each custom cell, a Select mode in the footer (check cells, "Remove n LUTs…"), and one rule decided per LUT before the dialog asks: `LibraryDatabase.lutUsage(digest:)` finds every version and saved style whose recipe names the digest (JSON substring narrows, decode confirms); a LUT no *other* photo or style uses is retired and marked for purge (`LUTCatalog.markForPurge`, changed 2026-11-09 so ⌘Z after the removal still finds its bytes), the open photo falls back to no LUT, and the file is deleted at a later launch once `lutUsage` says no version or style names it (`LUTCatalog.purgeRemoved`; Restore to Library unmarks it); one others use is retired as before and every photo, this one included, keeps the look. The dialog names which LUTs meet which fate. Bundled film simulations have no remove.
- Done 2026-11-08, **Export Look as LUT…** (`ExportLUTSheet.swift`, COMPARE-LUT-PLAN C4): File ▸ Export and the LUT panel's footer open a sheet that bakes the edit's colour stages through `ExportLUT.bake` into a `.cube`. "Include the LUT stack" (default on) is C4's entire-look/colour-tools-only choice made concrete: off nils `luts` before the bake so the result can later sit on top of a film simulation. Targets: standard display (sRGB→sRGB), Lumix camera (V-Log in, `#LUMIXPHOTOSTYLE`, ≤33³), or any published camera log (in) → Rec.709 (out); resolutions 17/33/65. The sheet names what `bakeableRecipe` stripped (in the panel's tool names) and states the 0–1 clamp. "Also add to the LUT library" imports the written file through `LUTCatalog.store` and bumps `DevelopModel.lutLibraryVersion` so the panel's grid reloads. `CubeLUT.load`'s ceiling went from 64 to 65 so a wide export re-imports (`CubeLUTTests.loadsWideStandardSize`); `ExportLUTTests.stackIncludedOrNot` guards the toggle's semantics.
- Done 2026-11-08, **the preview stall**: with 20 film sims the LUT panel rendered 20 previews of the full RAW per edit tick on the canvas's own interactive `CIContext` and Metal queue; the Release trace showed the canvas's gen-21 frame placed but never blitted (`waitUntilCompleted` never returned), every preview blocked behind it, the cooperative pool (12 threads) exhausted, so the next `DevelopModel.open` never ran — no RAW, no full-res, blank cells. Fixes: previews render the un-LUTed base **once** at 512 px into a `DevelopSource(stillImage:)` proxy in extended linear sRGB (`LUTGridState.proxySource`), then each LUT over the proxy; renders go through `RenderGate(limit: 2)`; previews use their own `CIContext` (`previewContext`, own command queue, no intermediate cache). And a watchdog: `DevelopCanvas.onPresented` is the heartbeat, `DevelopModel.armCanvasWatchdog` (8 s, armed on `show()` and on a new canvas source) sets `canvasStalled`, under which `ownsFrame` is false and the viewer is told to render its own full picture (`canvasLetGo`); the next presented frame or a new source clears it. Unverified root cause for the stuck buffer — if it recurs, `sample Mirume 3` before quitting.
- Next: injecting the catalog into every `DevelopEngine()` site (tiles, canvas, video, export; developbench stays nil), the Color-tab LUT panel, the export sheet (its bake — `ExportLUT` — landed; Core Image's `CIColorCube` clamps to the unit cube at the runtime stage, so out-of-range exported looks re-import clamped, and the sheet must say so), developbench `--bake-film-luts`.


## Phase 0 results (2026-10-11, M2 Max, 3456×2160 viewport, `developbench --debug-library`)

| | Ricoh mono DNG (v9.dng) | Panasonic RW2 (only v8 offered) |
|---|---|---|
| NAS read | 0.8–1.3 s (35–42 MB) | 0.26–0.39 s (22–27 MB) |
| first fit render, cold (from memory) | 290–380 ms | 370–410 ms |
| WB drag **inside CIRAWFilter** @fit | p95 6–7.5 ms | p95 4–4.5 ms |
| WB drag as own kernel on cached linear base @fit | p95 1.6–1.8 ms | p95 1.7–3.6 ms |
| same @100% crop | p95 1.5–1.8 ms | p95 2.2–3.4 ms |
| footprint after file | 0.85–0.9 GB | **1.8–2.1 GB** |

- **Decision: WB/exposure stay inside `CIRAWFilter`.** Core Image caches the demosaic between parameter changes, so in-RAW WB costs ≤ 7.5 ms p95, well inside a frame. That keeps the more correct pre-matrix white balance.
- Time to first edited frame is NAS read + ~400 ms decode. The progressive display (embedded preview → loupe → live) stays essential, and the edit session should start decoding on landing, not on the first slider touch.
- Runtime kernel compile is **534 ms** for one kernel. Compile at launch, off-main. If the count grows, measure again and switch to a build-time metallib.
- Memory is the open issue: 2 GB with `memoryTarget 2048` + `cacheIntermediates`. Phase 1 must size the intermediate cache, and release per-image state on navigation.

## Phase 1 engine measurements (2026-10-11, M2 Max, 32 GB, 3456×2160 viewport)

The real graph: WB in the decoder, highlights + shadows (local base), contrast, an RGB curve; every frame changes temperature and shadows.

| | p95 per frame (build + GPU) | cold |
|---|---|---|
| fit (scale ≈ 0.52) | 11–15 ms | 430–870 ms |
| 100% viewport crop | 11–15 ms | 30–460 ms |
| histogram (512 px proxy, 4 KB readback) | 0.3–0.5 ms | |

- **Memory: one RAW decoder per picture is the budget.** A 24 MP RW2 (Apple decoder v8) holds about 1.4 GB whatever its scale factor and whatever the CIContext memory target, so the HDR proxy is the rendered image scaled down, not a second decode. That also cut the cold render from ~760 to ~450 ms.
- The CIContext `memoryTarget` of **512 MB** is the sweet spot: 2048 doubled the footprint for no speed; 256 thrashed at 100% (71 ms p95).
- The footprint plateaus at **2.2–2.7 GB** across 12 consecutive opens: bounded per picture, no growth. `clearCaches()` does not return it, so it is Metal/IOSurface pooling, not a leak. The app must still drop a `DevelopSource` the moment the user moves on.

## Highlights and shadows on a RAW (2026-11-05)

The user's complaint: the sliders dim highlights to grey and don't bring back shadows, where other apps reconstruct. Measured on two Ricoh GR IV Mono DNGs and two Lumix S9 RW2s from the Debug library, numbers only:

- **The data is lost before the HDR stage.** The decoder's default output stops at about 1.0, while the same RAWs hold up to 3.3 with `extendedDynamicRangeAmount` on. Near-white pixels pulled 2 stops keep 3–24 8-bit levels after the decoder, and 35–103 when pulled inside it.
- **`shadowBias` runs before `linearSpaceFilter` and clips.** 12–16% of the Ricoh frames came out exact black, and no later lift restores that. The S9 frames are not crushed this way.

**What ships:** on a RAW, highlights and shadows run in the decoder as its `linearSpaceFilter` (`RAWLinearTone`), through the same `hdrTone` kernel everything else uses. White and Black stay after the decoder, as do stills, video and layers. A layer cannot use the filter, so a layer's highlights still see the limited decode.

Facts the design rests on, each measured:

- A −2 EV pull in the filter matches the decoder's own exposure −2 to within 0.4 of a level.
- The filter's input is in the decoder's orientation: a portrait frame arrives landscape. The local base has to be made inside the filter.
- The decoder's exposure and bias are already in the filter's input.
- The bias is `(x − c) / (1 − c)` with `c = bias · 2^(baseline + exposure) / 1024`: within 1% of `c` on both cameras from −2 to +1 EV, and the same with Linear response and with the HDR flag. Against the decoder's own, in the final picture, at most 0.5 of a level at normal exposure and about 2 at +2 EV. So the decoder's bias is set to 0 before the first decode and the filter subtracts `c` itself, fading it out by Shadows +100. Changing the decoder's bias is a full re-decode: on every tick it cost a p95 of 546–1062 ms with every tool on; on crossing zero it was a 400 ms hitch. Neither happens now, at the price that slider 0 is the decoder's picture to within half a level rather than exactly.
- One filter object per decoder scale, re-assigned when its amounts change: the decoder uses the new amounts (13 ticks, 13 different frames), and reuse lets Core Image keep the caches downstream. A new object per tick had every-tool p95 at 107 / 81 ms (shadows / highlights) at fit and 81 / 92 at 100%; reuse: 39 / 78 and 42 / 43.

**Slider shape.** Both zones stop short of mid-grey, and a brighter base never ends up darker. Highlights: up to 2 stops, base from 0.25 to 3.75 stops over 18%. Shadows: up to 2.5 stops, base from 0.25 to 4.25 stops under 18%. White at full recovery lands near 0.38 linear (65% display), not the old 54%; a near-black 0.01 at full lift comes up to 26% display. Judged on a Lumix S9 frame by the user on 2026-11-05: "it's all good".

**Recovered highlights give up some colour (2026-11-05).** The user saw recovered highlights come out more saturated than the capture. Measured on the two S9 frames: a −1.4 EV pull in linear light keeps each pixel's chromaticity, but a pixel pulled *out* of Apple's shoulder escapes the desaturation the shoulder gives the tones around it. Coloured bright pixels (chroma ≥ 0.15, untouched max channel 0.5–1.1) went ×1.4–1.8 in visible chroma and landed at 0.40–0.54 beside native tones of 0.19–0.32 at the same brightness. Physically that is the colour a lower exposure would have shown; the trouble is consistency within the picture, and every vendor rendering (and our `LogToRec709`) desaturates towards white for the same reason. So `hdrTone` takes a desaturation parameter: a blend towards luminance of 0.4 per 1.4 stops of highlight pull, capped at 0.55, only when darkening. `RAWLinearTone` passes 0.4; everything after the decoder passes 0 (a JPEG has no shoulder to escape, and desaturating it would only grey what is there). Re-measured with the rule: the same pixels land at 0.24–0.29, between their untouched chroma and the native tones. lookVersion 3. Judged by the user on a Lumix S9 frame, 2026-11-05: "works great regarding the saturation".

**Option 4, measured and parked (2026-11-05).** With Apple's recovery off, the one colour fixture with sensor clipping (S9, 0.19% of pixels, red channel only) shows the clipped value is already the best estimate — the neighbourhood predicts a *lower* red, so inpaint-opposed changes nothing. What does change colour is Apple's recovery itself: those pixels come out neutral (chroma 0.000) at the white ceiling (luminance 1.30 → 2.45), a red highlight turned into a white blob; left alone they sit 9.5° from the surrounding hue. The change that would keep such highlights coloured is recovery off plus a neutral fill only where all three channels clip (otherwise magenta, ceilings R 3.44 / G 1.22 / B 2.46 on that frame). Not built: ceilings move with white balance, so detection needs a per-decode whole-frame reduction, and the evidence is one frame nobody has looked at. Needs a fixture with clipped colour highlights in the Debug library first. **Measured on one (P1019862.RW2, 2026-11-05): 0.27% of pixels clipped, blue channel only, none in all three; the probe called the recovery-off result "6° off the surrounding hue" on average, and the user saw it turn pink — inside a blue-clipped area red and green keep rising while blue is capped, which the mean hid. The neighbourhood-ratio estimate raised nothing there. So Apple's recovery stays the default and the toggle keeps its meaning (off = what the sensor saw, often magenta); a colour-preserving mode would need darktable's segmentation approach, a fixture, and an eye on the result before it is attempted.

**Cost** (`developbench --drag --memory-mb 512`, 24 MP RW2, 3456×2160, p95 ms; bench recipes, not a real edit):

| Recipe | fit: highlights / shadows | 100%: highlights / shadows |
|---|---|---|
| HDR and exposure | 6.6 / 6.7 | 5.8 / 5.3 |
| Every tool on | 60 / 62 | 74 / 45 |

Peak footprint: 4.1 GB at fit and 5.4 GB at 100% for HDR and exposure (3.1 and 3.4 GB with exposure alone); 5.5 and 6.4 GB with every tool on (6.2 GB on record at 100%). Dropping the engine's cut right after the decoder is what brought this down (see `cutIsInDecoder`): it was a whole-frame buffer rewritten each tick, and footprint grew through a drag.

**Known limits.**
- The histogram follows these two sliders with the proxy's lag, as white balance does: it catches up when the drag rests (`proxySettle`).
- JPEG, HEIC and video have nothing above white to recover, so they only get the new shape.
- Pixels clipped at the sensor stay flat. Apple's `isHighlightRecoveryEnabled` (on by default) evens out the channels there: in one S9 frame the linear stage went from R 3.44 / G 1.22 / B 2.46 with it off to 2.45 on all three, so they go neutral. Rebuilding their colour from neighbours is the possible next step ("option 4"); `CIRAWFilter` exposes no sensor data, so it would work after demosaicing, in this same filter with recovery off.
- `localToneMapAmount`, the obvious candidate, is unsupported on both cameras tested. `boostShadowAmount` is weak: median brightness moved by 0.002 at most.

## Kernel cache hazard (found 2026-10-11)

With two general (sampler) kernels compiled via `kernels(withMetalString:)`, Core Image returned the *previous render's output* for the second kernel on the same context, for every new input. This showed through bitmap and Metal-texture renders alike. `clearCaches()` or a new context cleared it; separately compiled libraries did not. A trivial two-kernel repro did not reproduce it.

**Rule:** all sampler-based pointwise work lives in the one fused `develop` kernel (tone + colour), which is also one full-frame pass instead of two. `ColorGradeTests.noStaleFrames` alternates tone-only and colour-only renders on one context and must stay green.

**Update (Phase 3, 2026-10-11): the hazard is wider.** With Phase 3's kernels all in one Metal string, plain `CIColorKernel`s and `CIWarpKernel`s returned each other's previous frames too (light falloff → finish, sharpen → purple fringe, …): 14 of the pairs in a sweep over 15 operations, with `cacheIntermediates` on or off. Compiling **every kernel from its own Metal string** (the shared helpers plus that one function, split at runtime by `KernelLibrary.splitKernels`, compiled concurrently, ~160 ms warm, ~1.4 s cold, off-main at launch) brought the sweep to zero. Verified independently: putting the single-string compile back makes `DetailOpticsTests.pairwise` fail. So:
- Keep the library split; never compile kernels together again.
- `DetailOpticsTests.pairwise` (every tool after every other on one context) must stay green; a new kernel joins it.
- The fused `develop` kernel stays: one full-frame pass is the budget anyway.

## Housekeeping before code
- Memory: update `never-read-image-files.md`. Reference screenshots the user places in the repo for agents (like `inspiration-for-edit/`) may be read; the user's media and app screenshots stay forbidden.
- Fixtures: benchmarks use **only files in the Debug app's library** (`~/Library/Application Support/Mirume Debug/library.sqlite`, opened read-only to get paths). The user is adding colour RAWs; today it holds 6 Ricoh GR IV Monochrome DNGs (monochrome path only). Unit tests use synthetic `CIImage`s.

## Verification
- `swift test`: recipe codable/hash stability; crs mapping round-trips; DB v8 migration; kernel unit tests on synthetic `CIImage`s (gray ramps / colour patches → known output, tolerance); sidecar merge preserves foreign XMP byte-for-byte except our fields; byte-identity test extended.
- `swift run developbench <fixture-dir>`: per-stage latency, slider-to-photon p50/p95 (target ≤ 16 ms interactive at 5K viewport on Apple Silicon; settled ≤ 150 ms), memory peak, export throughput (files/s, cores busy).
- App: `scripts/build-app.sh` (Release + Debug into `build/`); the user verifies UI visually (no screenshots by agents). Debug trace log (`Trace.swift`) gains a `develop` channel with frame timings for text-only diagnosis.

## Monochrome toolset (first build 2026-11-29, awaiting the user's eye)

For files from sensors without a colour filter array (Ricoh GR IV Monochrome, Leica Monochrom) and for black-and-white work generally. Research and sources: `reports/Monochrome sensor develop toolset.md`, notes in `research_notes/`.

**What the files are** (eleven GR IV Monochrome DNGs, tags read 2026-11-29): the raw image is `LinearRaw` (34892), one sample per pixel, 14-bit, no CFA tags, no colour matrix, no white balance, no opcode lists, no embedded curve. `BaselineExposure` differs by a full stop between files of one camera (−0.51 in four, +0.49 in seven) and one file has another black/white level, so both are per file, never per model. Apple's decoder (8.dng) renders them neutral (R, G, B within 0.003) and offers **no** noise reduction, sharpening, detail, moiré or lens correction for them: every `is…Supported` flag is false.

**Rule (the user, 2026-11-29): a monochrome file gets no noise reduction and no sharpening by default.** Measured: an untouched recipe renders the decoder's output to within half-float precision (max |Δ| 0.0005) at fit and at 100%.

**Built**
- `MonochromeSensor.isMonochrome(dng:)`: LinearRaw + one sample + no CFA pattern, from the TIFF directories of the bytes already read. `DevelopSource.isMonochromeSensor`; `DevelopModel.isMonochromeSensor` hides White Balance, Color Balance, Color Editor, Black & White, the colour-noise slider, Moiré and Purple Fringing for such a file and shows the monochrome tools in the Color tab.
- `EditRecipe.Monochrome` (group `monochrome`, tool `.monochrome`, base edit only, stills only):
  - **Structure** (rebuilt 2026-11-30, look version 4; corrected the same day against Silver Efex's own renders, look version 6, see "Corrections of 2026-11-30" below, which overrides the thresholds, the Fine Structure sizes and the differences listed here): a master slider, shadows, midtones, highlights, and Fine Structure, each −100…100. One stage, `DevelopEngine.structure`, after Clarity and before the pointwise develop; also inside a layer (`.monochrome` is a layer tool, its toning is not).
    - Works on display-encoded luminance, on a copy of the picture 1400 px on its long edge ("frame units", so fit and 100% see the same scales; a render already near that size is its own copy). The bases are **edge-avoiding**: an à-trous cascade of five-tap passes (`edgeAwarePass`, a colour kernel fed with translated copies, not a sampler kernel) in which a tap counts in full while it differs from the centre by less than a threshold and not at all beyond a second one. Texture is averaged, an edge is not crossed. A tap counts only as much as its mirror tap: without that, a pixel in the slope of a soft edge was averaged with its near side alone and the edge came out softer (gradient reversal, +40 levels on the dark flank of a two-pixel 20|235 edge at +100).
    - What is added is the detail of the picture **as it left the optics** (`Chain.origin`), not as HDR, dehaze or clarity made it, so the copy can come from the half-scale reference a render above fit already holds (sources of 4200 px or more) and nothing reduces the full frame at 100%. Smaller pictures are reduced themselves, with a blur and a plain scale: Lanczos ringing beside a hard edge is small differences, and those are amplified (±10 levels of ripple, measured). Inside a layer the origin goes through the base's pointwise develop first.
    - On a frame bigger than the copy, a hard edge is a frame unit wide in the copy. Structure then overshoots beside a 20|235 edge by up to about 20 levels within 4 units (Silver Efex: 9 to 17 within 10 px) and nothing further out; Fine Structure treats a soft low-contrast edge (under about 55 levels) as texture, ±13 levels at +100. Both are held by `StructureTests.frameRelative`.
    - Structure: everything between the picture and the base after steps 1, 2, 4, 8, 16, 32, 48 (thresholds 45 and 85 of 255). Gain 1.5 per unit up, 0.5 down. The part finer than the copy (picture minus enlarged copy, only on renders above 1400 px) is a plain difference with the old limiter (0.08), at most 15 levels at an edge and within a frame unit of it.
    - Tonal ranges: bells read from the base, fitted to Silver Efex's reach (own range in full, about a quarter of the next); they add to the master.
    - Fine Structure: the band between the first and last base of steps 1, 2, 4, 8 with thresholds 14 and 28 of 255, gain 1.3 up, 0.3 down. A step of 30 levels or more is left exactly as it was.
    - Measured on our chart against Silver Efex (`StructureTests`, levels of 255): Structure +100 ×2.5 at 6, 14, 54 px and ×2.17 at 216 px (theirs 2.5, 2.5, 2.43, 2.13), texture ×2.5 (2.44 to 2.63); +50 ×1.75 and ×1.59 (1.75, 1.56); −100 ×0.50 and ×0.61 (0.50, 0.62). Zones at 40 / 128 / 220: shadows 2.05 1.16 1.01 (2.06 1.09 1.00), midtones 1.30 2.50 1.27 (1.30 2.56 1.24), highlights 1.00 1.12 2.07 (1.00 1.10 2.10). Fine Structure +100: ×1.91 at 6 px, ×2.19 at 14, ×1.48 at 54, ×1.05 at 216 (1.65 at 7, 2.07, 1.64, 1.13), noise texture ×1.32 (1.51), every test edge unchanged (as theirs); −100 ×0.73 at 14 px (0.75).
    - Where it differs from Silver Efex, knowingly: a 20|235 edge has no overshoot at all at chart size (theirs about 9 levels within 10 px); a weak 100|140 edge is treated as texture as theirs is, with the same ±30 at the edge but a slower fade (ours +23 at 19 px, theirs +10); Fine Structure does not reach noise finer than a frame unit, so its texture gain is lower.
    - Cost (`developbench --synthetic`, 3456×2160, M-series, 2026-11-30): Structure 9.8 ms p50, Fine Structure 11.1 ms, both 12.3 ms; Clarity is 12.2 ms on the same run. The copy and its bases are cached intermediates; a slider drag re-runs one full-frame kernel.
    - The first build (2026-11-29, one plain 8 px base, look version 3) is gone; its three sliders keep their fields and render differently.
  - **Tonality Protection** (2026-11-30; group `protection`, tool `.protection`, base edit only, stills only in the panel): shadows and highlights, 0…100. A toe and a shoulder on display luminance, after the layers and before the look (`DevelopEngine.protect`, kernel `tonalityProtection`).
    - The shoulder bends the range from its knee k (1 − 0.4 × slider) to the picture's brightest tone M into k…1 by 1 − (1 − t)^a, a = (M − k)/(1 − k): slope 1 at the knee, M on white, and the identity when nothing lies above white. The toe is its mirror at black. This is the "highlight shoulder" of the first report: a RAW's tones above white and whatever Exposure pushed there come back as tone.
    - M and the darkest tone are 1 × 1 pictures (`extremes`): area maximum and minimum of the 768 px twin through the base's HDR and pointwise develop, softened by 0.4% of its long edge. Never a reduction of the full frame. Dehaze, clarity, structure and layers are not in the measurement; what they push further out clips as before.
    - Levels and curves clip inside their lookup table, so by themselves nothing ever lies below black. With a protection slider above zero, `ToneLUT` lets that end carry on with slope 1 past a levels point or a curve's end point (`beyond`), and the toe or shoulder rolls it off: a black point then compresses the shadows instead of cutting them. Old recipes, and the other end, are untouched.
    - Not Silver Efex's behaviour: theirs scales other tools' pushes back by rules that differ per tool (measured weights 0.1 to 0.9, no single curve fits). Ours is one curve at each end. A look-LUT export leaves it out (it depends on the picture).
    - Tests: `ProtectionTests`.
  - **Film grain** (2026-11-30; `Grain.Kind.film` beside fine, soft and harsh, which are unchanged, and `Grain.hardness`): three octaves of smooth lattice noise in the `finish` kernel, scaled to one strength whatever the mix. Amplitude follows tone as (4y(1−y))^0.62 and is exactly zero in pure black and white. Size was a fraction of the output frame; since look version 6 it is pixels of the file (see the corrections below). Hardness moves the weight between the finest and the coarsest octave. Measured (`FilmGrainTests`, 1400 px frame, Impact 100): standard deviation 33 levels at 128 (Silver Efex 32 at its second-strongest), 58% of that at 32 and 224 (58%), neighbour correlation 0.58 soft, 0.45 default, 0.26 hard (0.60 and 0.27). No scanned grain: that would need scans we own.
  - **Adaptive Tone** (2026-11-30; group `adaptiveTone`, tool `.adaptiveTone`, a layer tool, stills only in the panel; Exposure tab between the HDR sliders and Levels): Dynamic Brightness (−100…100), Amplify Whites and Amplify Blacks (0…100), Soft Contrast (−100…100). Tone by surroundings, in one kernel (`adaptiveTone`) after clarity and before structure (`DevelopEngine.adaptiveTone`).
    - Model, fitted to Silver Efex's renders of the measuring chart: `y' = y + a·(shift(y) + local(y)·(y − B))` on display luminance, B a plain Gaussian of 18.3% of the long edge (Soft Contrast: 4.6%), `shift` and `local` curves of nine knots per slider and sign (`AdaptiveCurves`), amounts linear in the slider and summed over the sliders. Neither a multiplicative base model, nor local max/min envelopes, nor edge-avoiding bases fitted better. The local gains fall to zero at black and white, which keeps a wide halo off a hard edge.
    - Fine texture: Dynamic Brightness and the Amplify sliders read their curves at the pixel's tone without its fine texture (a blur of 0.3% of the long edge), and at the pixel's own tone where the two differ by more than 0.05 to 0.10 (an edge, not texture). Read at the pixel itself, a falling stretch of a curve flattened texture to ×0.55 in the highlights where Silver Efex gives ×1.17. Soft Contrast reads at the pixel: its S is meant to steepen texture.
    - The bases: the picture reduced to 768 px (its own reduction, extended past the border first; `makeSmall` and `coarseBlur` reduce the bare picture with Lanczos and leave a part-transparent outer pixel, which a blur this wide carried far into the frame), blurred with the picture mirrored at its border (`mirroredBlur`, warp kernel `mirrorBorder`) as the fit's were. Three blurs at most, all cached intermediates of the small copy; a slider drag re-runs one full-frame colour kernel.
    - Against Silver Efex's own files of the 1400 × 1200 chart, levels RMS at full strength: Dynamic Brightness 4.7 (+100) and 4.9 (−100), Amplify Whites 10.5 (5.2 at 50), Amplify Blacks 11.4, Soft Contrast 9.2 and 9.9. Fine-texture gain at means 40/80/128/180/220, ours against theirs: Dynamic Brightness +100 1.27 1.34 1.22 1.28 1.05 against 1.99 1.55 1.38 1.24 1.17; Amplify Whites 1.83 2.05 1.84 2.16 1.19 against 2.47 1.64 1.89 1.60 1.07; Amplify Blacks 1.25 1.74 2.13 2.83 2.20 against 1.05 1.29 1.51 1.49 2.62; Soft Contrast +100 0.58 1.06 1.63 1.59 0.37 against 0.28 1.07 2.07 1.24 0.23.
    - Where it differs, knowingly: Amplify Blacks shares the 18.3% base (it fitted 27% a little better); Silver Efex leaves a 1 to 3 px dark rim on the dark side of a hard edge, ours a rim of under 5 levels about 10 px out; Soft Contrast's spatial behaviour is only partly explained by the model (worst block of the chart 80 levels off at ±100). A look-LUT export leaves the group out.
    - Same picture, other size: tones agree within 3 levels between a 1400 px and a 2800 px render (`AdaptiveToneTests.scaleFree`); before the border work they differed by up to 25.
    - Tests: `AdaptiveToneTests`; stale-frame entries "adaptive tone", "soft contrast", "layer adaptive tone".
  - **Finishing** (2026-11-30):
    - **Burn Edges** (group `burnEdges`, tool `.burnEdges`, base edit only, also a clip tool; Exposure tab below Vignetting): left, right, top and bottom, each with strength, size and transition, 0…100. In the `finish` kernel after the vignette, on the output frame. Each border's gain is `1 − strength × (1 − smoothstep(low, high, distance))` on the display scale, the four multiplied; the half-way line lies 0.54 × size into the frame, the ramp reaches that distance × transition to either side (`DevelopEngine.burnRamp`). Fitted to the one Silver Efex render there is (left, 100/50/50: 0.00, 0.00, 0.02, 0.40, 1.00 at 0.6%, 7%, 14%, 25%, 50% of the width; ours within 0.04). Other sizes and transitions are our own reading of the sliders, not measured. The panel shows one border at a time or sets all four.
    - **Vignette centre** (`Vignette.centerX`, `centerY`, −100…100, in shares of half the output frame, Y up): the same vignette, moved. Two sliders under "More"; no handle on the picture yet.
    - **Toning swatches**: each preset as a strip of its own grey scale under the preset menu, rendered once by the toning kernel (`DevelopEngine.toningSwatch`), so a swatch is what the print will be.
    - **Frame on export** (`ExportOptions.frame`: width 0.5…25% of the picture's long edge per side, white or black; stills only): the sized picture laid on a sheet, so "long edge 2048" with a 4% frame is 2212 px. `ExportRenderer.outputSize` includes it. Composed before the alpha is set (`settingAlphaOne` leaves everything outside the picture opaque black). Rough borders and film rebates are not built.
    - Tests: `BurnEdgesTests`, `FinishingTests`; stale-frame entries "burn edges", "vignette centre".
  - **Control points** (2026-11-30): not a new mask kind but three fields on the gradients, so every handle on the picture, every combination (add, subtract, intersect, invert) and the on-picture sliders work as they do for a gradient.
    - `RadialGradient.falloff = .bell`: weight `1 / (1 + (u / 1.068)^2.95)` with u the distance in radii on the ellipse's own axes (kernel `bellMask`). Fitted to Silver Efex's ten measured rings, all within 0.02: 0.65 at the radius, half at 1.1 ×, 0.10 at 2.2 ×, 0.03 at 3.5 ×. `feather` steepens it (exponent 2.95 / feather) down to a hard disc at the radius at 0, as theirs. An ellipse and a turn are ours; theirs is a circle.
    - `tone` and `color` (0…100) on `RadialGradient` and `LinearGradient`: the shape × how like the reference each pixel is (kernel `similarityMask`). The reference is the average of 0.4% of the long edge around the centre (the start point of a linear gradient), a 1 × 1 `CIAreaAverage` that never leaves the GPU, so it moves with the point. Tone compares the plain mean of the display-encoded channels (what theirs fits: blue 70/90/220 counts as 127): weight `1 / (1 + (Δ / h)^q)`, h = e^(6.36 − 3.79 s) levels, q = 1.17 + 1.13 s. At 50: 0.96, 0.89, 0.72, 0.55, 0.43 at 13, 26, 51, 77, 102 levels (theirs 0.95, 0.89, 0.74, 0.57, 0.43, the mean of their dark and light side, which differ by up to 0.2); at 100: 0.50, 0.17, 0.04 at 13, 26, 51 (theirs 0.47, 0.17, 0.04). Colour compares the channels' offsets from their mean, so brightness does not count: half weight at a distance of 0.16 at 50, 0.01 at 100. Below 10 either fades in, so 0 is exactly off.
    - Both compare the picture **as it left the optics** (`MaskBuilder.image(original:)`, `Chain.origin`), not the edited one: a selection does not move while the picture is toned, and a colour is still found after Black & White (`ControlPointTests.survivesBlackAndWhite`), as theirs compares "the original colours". Colour and luminance *range* masks still read the edited picture; on a picture turned black and white a colour range selects nothing, and a control point with colour selectivity is the tool for that.
    - In the app: a "Control Point" button in the mask palette (a round bell, radius 12% of the long edge, tone and colour 50), and for any radial or linear gradient a Falloff picker and the two selectivity sliders in the Mask section. The colour slider is hidden on a monochrome sensor's file. `LayersOutline.kindKey` is "controlPoint" for a bell.
    - Not built: their S-shaped line ramp (ours stays straight), a separate reference point for a line (ours is its start), several points sharing one adjustment (a layer with several components does that), a tone-selectivity row on the picture.
    - Tests: `ControlPointTests`; stale-frame entries "control point", "control line".
  - **Colour filters** (2026-11-30, colour files only): six swatches at the top of Black & White's Color Sensitivity tab (none, red, orange, yellow, green, blue). A filter is a setting of the six sensitivities, nothing of its own in a recipe: each colour by the cosine of its distance from the filter's hue, × strength (`ColorFilter.sensitivities`), and Black & White turned on. Default strength 50: a red filter takes saturated red from grey 122 to 195, cyan from 177 to 111, blue from 87 to 68, neutral greys untouched; at 100 our mixer runs far past white. Silver Efex's red filter at 100 is harder in the darks (cyan and blue to black). Tests: `ColorFilterTests`.
  - **Seeing and choosing** (2026-11-30):
    - **Zone display**: eleven equal bands of display luminance, 0 to X (`DevelopEngine.zone(forDisplayLuminance:)`). A strip under the histogram has a chip per zone, each under the part of the histogram that is its zone (since 2026-11-30, at the user's wish; before that a popover behind a toggle). Beside the Navigator a chip is 11 pt wide and bare, with the histogram alone 24 pt with its numeral. A toggle among the picture toggles is there only while a zone is shown and puts them all away. A chosen zone is hatched on the canvas in its own hue (kernel `zoneMark`, `DevelopEngine.zoneDisplay`), composed last like the exposure warning and never in a tile or an export. Not remembered between sessions. The chosen set travels as a sum of 2^zone; the bit test adds a half first, because `exp2` is not exact on the GPU and a hair under a whole number read the neighbouring bit (found by `ZoneDisplayTests`).
    - **Zone readout**: "Zone V" in the histogram's corner for the tone under the pointer, from the sample the histogram's marker already takes.
    - **Black & White Styles** (Base tab, stills, base edit): twelve shipped looks (`MonochromeStyle`: neutral, fine grain, classic, pushed, soft portrait, dramatic, low key, high key, red filter, selenium, sepia, cyanotype), each a partial recipe of the toolset's own controls, written by description and not taken from any product's presets or film tables. Applied like a saved style, so tools it does not mention are kept; inside the group that structure and toning share, only the half the style sets is replaced (`applied(to:monochromeSensor:)`). On a monochrome sensor's file the Black & White group is left out. The grid shows each as a 240 px render of the picture being edited with the style on top of the current edit (own Core Image context, one render at a time, 350 ms after the edit last changed). The user's saved styles are still a list without previews.
    - **Loupe**: a toggle beside the others; while on, the panel shows the developed picture at 100% around the pointer (`DevelopModel.renderLoupe`: a full-scale graph of which Core Image renders only that piece, coalesced to one render in flight). Off by default. Its cost on a 24 MP RAW with local stages has not been measured; the trace line `develop loupe … ms` is there for that.
    - Tests: `ZoneDisplayTests`, `MonochromeStyleTests`.
  - **Toning**: silver hue and strength, paper hue and strength, balance, and eight presets (neutral, selenium, sepia, gold, cyanotype, platinum, coffee, copper). Kernel `toning`, after the LUT stack and before sharpening, in OKLab with lightness kept (luminance within 3%); the silver's colour fades out towards black, a tinted paper white gives up tone instead of clipping its tint. A toned colour picture becomes a toned monochrome. The presets are set by description, not measured from prints.
- Noise reduction on a RAW whose decoder has none now runs the engine's own (`CINoiseReduction`), opt-in, with its sharpening off unless Details is raised (left on, luminance 50 raised mid and highlight texture ×1.2–1.6).
- A look-LUT export carries the toning and names the structure it leaves out.

- **Corrections of 2026-11-30** (look version 6), after every tool was rendered on Silver Efex's charts and compared (`reports/Monochrome tools against Silver Efex.md`; harness in `research_notes/Silver Efex hands-on/compare/`):
  - **Structure, what counts as an edge:** texture below 13 levels of 255, an edge from 42 (was 45 and 85). Silver Efex moves a flat area 40 px from a step by 11, 10, 7 and 0 levels for steps of 20, 30, 40 and 60; ours now 9, 12, 9 and 1 (was 9, 13, 17 and 25). The 100 | 140 edge reads 83 and 164 at 4 px (theirs 86 and 157; was 76 and 173). The price: fine noise of 24 levels and more gains ×2.0 where it gained ×2.5.
  - **Structure, no lines:** the cascade's wide levels have taps far apart, so beside a step that counts partly as an edge its base changed in stairs, one at each tap's distance: lines of up to 19 levels inside a flat area at +100. The base is now smoothed where the picture is smooth and left to follow the picture's edges elsewhere (`smoothedBase`: a guided filter in three kernels, `structureMoments`, `structureCoefficients`, `structureSmooth`, with a 6-unit window, on differences from a 32-unit blur so half floats hold the moments). Largest jump between neighbouring rows now 0.6 levels (Silver Efex 0.8).
  - **Structure, whole-pixel copy:** a 3:2 frame's copy is 933⅓ px high; cut to 934 rows its last row was mostly nothing, and structure lifted the top 200 rows of a 3000 × 2000 render by up to 20 levels. The copy is reduced to a whole number of pixels each way.
  - **Against Silver Efex after these three** (levels RMS on the chart): Structure +100 9.6 (was 17.7), +50 4.8 (9.1), −100 3.2 (6.1), Midtones +100 8.5 (14.5), Highlights +100 2.7 (3.9), Shadows +100 2.3 (4.6).
  - **Fine Structure in pixels of the file** (the user's decision, 2026-11-30): Silver Efex's Fine Structure and grain are the same, pixel for pixel, on a 1.7 MP and a 27 MP file. `fineSteps` are now file pixels: the cascade runs on the picture at the size being drawn (so a render at fit keeps of the band what a reduction would, and a grid tile nothing), or on the half-scale copy for a picture above 3200 px at full size. On a 5600 × 4800 chart: ×1.9, 2.15, 1.98, 1.50 at 10, 19, 27, 54 px (theirs 1.87, 2.14, 2.03, 1.65; ours before 1.00, 1.56, 1.82, 2.12). On a 1400 px picture nothing changed. Structure itself stays in frame units; below 8 px on a large file it gives ×1.8 where theirs gives ×2.5 (the limited finest part), not corrected.
  - **Film grain in pixels of the file:** the middle octave is 0.4 to 2.0 px of the file over Granularity (was 0.4 to 2.0 frame units). A render smaller than the file keeps of each octave what a reduction would (`FilmGrainTests.reducedRender`, within 25%); at 100% every setting has the same strength (was 61% at the finest on a 1400 px render).
  - **Adaptive Tone, no outline:** whether a pixel sits beside an edge is read from how much the small copy differs from its own blur around there (`adaptiveSpread`, blurred twice as wide as `near`), not from the pixel's own difference. The line 8 px inside a 20 | 235 edge (13 levels at Dynamic Brightness +100, 14 at Amplify Whites 100) is gone; tones and texture gains are as before. Not corrected: after HDR, Dehaze or inside a layer the group still compares the current picture with a blur of the picture as it left the optics, which moves its effect by up to 16 levels.
  - **Tonality Protection** measures the brightest and darkest tone, not the channels' extremes (a colour picture with one channel past white no longer has its white darkened). **Burn Edges** clamps negative channels only where it burns.
  - **Styles:** a style replaces only the half of the `monochrome` group it sets (`MonochromeStyle.applied(to:monochromeSensor:)`): Sepia keeps the Structure that was set, Dramatic keeps a toning; Black & White's split toning is kept too.

**Not built, in the report's order:** sensor-referred clipping display; a selectable starting curve including the camera's looks; dither and greyscale on export; a better opt-in denoiser and capture sharpening; halation, borders, stock presets, a GR IV lens profile.

**Open:** by eye, the fade beside a medium edge (50 to 80 levels, between "texture" and "edge") at high Structure, and whether the thresholds suit real frames. The Ricoh maker notes are not decoded (red-filter state, Image Control mode). No Leica Monochrom file has been measured.

## Layer sliders on the picture (built 2026-11-30, awaiting the user's eye)

The active layer's sliders sit beside its selection on the canvas, as Silver Efex's control points carry theirs. Decided with the user: Exposure, Contrast, Highlights, Shadows and a fifth by the kind of picture (Structure without colour, Saturation with) are always there, the layer's opacity is last, any other slider the layer has been given joins them, and the list is changed by pinning. Rules, placement and sizes are pure functions in `LayerSliders.swift` (MirumeDevelop) with tests; the view is `LayerSliderStackView` in the app. State, limits and what is not built: `docs/MONOCHROME-HANDOVER.md`.
