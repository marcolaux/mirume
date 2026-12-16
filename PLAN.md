# Mirume — Project Plan

> **Status: in implementation.** This file is the authoritative design document; `CLAUDE.md` carries module ownership and conventions. Work milestone by milestone (M1→M6 at the bottom). The "Research findings" sections are not background reading — they contain the exact API names, option flags and gotchas to follow (never `FromImageAlways` on RAW, decode in an XPC service, never put a SQLite DB on a NAS). Where a findings section covers your subsystem, it wins over instinct.
>
> **Superseded by implementation decisions:** the identity matcher lives in `MirumeDB`, not `MirumeIngest` — ingest emits observed facts, persistence owns matching. Files are addressed by a minted opaque `FileID`, and located by `(rootID, relativePath)` rather than an absolute path.

## Context

Mirume is a new, native macOS app: "The image viewer for freelancers and couples." After a shoot or trip, media is scattered across many cameras, folders, and formats. The app lets the user drag folders (or files) onto an empty canvas, recursively ingests all images/videos, and presents them fast — sorted by capture date — with background thumbnailing, RAW+JPEG pairing, auto color-corrected LOG video previews, collections ("buckets"), a PureRef-style infinite canvas, tabs/split views, and savable projects. Speed is the top priority: 10,000+ files, possibly on a 100 Mbit NAS.

## Decisions (confirmed with user)

- **Distribution:** Direct / Developer ID, notarized. **No App Sandbox** → unrestricted folder/NAS access, external DaVinci Resolve scripting feasible.
- **Target:** macOS 27+ (retargeted 2026-10-11 from 26: the develop engine leans on 27-only APIs — iterative segmentation, `CIRAWFilter.downloadResources`, tiled processor kernels — and one floor beats availability branches), Xcode 27.0, Swift 6.3.
- **Localization:** English base + German, both from day one (String Catalogs).
- **Ratings:** stored in global DB **and** written as XMP **sidecars only, never embedded** — originals are never rewritten (see invariants). Accepted cost: no Adobe interop for JPEG/DNG/HEIC ratings.
- **Sidebar:** All Media / Sources (expandable subfolder tree) / Albums (the library's own, always present) / Immich Albums / Cameras / Collections / Bin; union within a section, intersect across sections; rating, type and tag filters live in the toolbar, not the sidebar.
- **LOG previews:** medium-confidence detections **auto-correct and carry a badge** naming the assumed profile (one click to change). All four profile families are in scope for v1 — the user shoots Apple Log, Sony S-Log3/S-Log2, Canon C-Log3, DJI D-Log, Panasonic V-Log, Nikon N-Log and Fuji F-Log2 — so none can be deprioritised.

## Non-negotiable invariants

**1. The app never modifies, moves, renames, deletes or transcodes source media.** It is a viewer. **One exception, approved by the user 2026-11-04: the explicit Move command** (see "Card importer and Move"), which copies, verifies, and only then sends the old file to the Trash. It runs only on the user's command, and never on a card or inside Immich's media root. **A second exception, approved by the user 2026-11-08: Move to Trash, from Mirume's own Bin** (see "The bins"), which sends binned originals and their `.xmp` to the macOS Trash — never a permanent delete, never on a card or inside Immich's media root, and undoable with ⌘Z. Delete itself moves nothing: it puts a file in a bin. No other exceptions, no "helpful" features that quietly break this. The sidebar rejects drops onto source rows for this reason; removal commands read `Remove from Project` / `Remove from Collection` and only ever affect our own records.

**2. LOG correction is display-only — the Lumix View Assist model.** The camera records V-Log and shows Rec.709 on the monitor; the recorded file stays V-Log. We do exactly that: `AVMutableVideoComposition` applies a GPU shader per frame between decode and display. No converted file, no proxy, no new file, no in-place change. The original is byte-identical before and after viewing, and drag-out to Resolve or Finder hands over that untouched original so Resolve applies its own colour management.

**Complete inventory of bytes this app ever writes.** If an implementation writes anything not on this list, it is a bug:

| What | Where | Notes |
|---|---|---|
| Global library DB | `~/Library/Application Support/Mirume/library.sqlite` | Metadata, identity, ratings, log profiles |
| One-time library upgrade: backup and log | Beside the library: `library-v12-backup-<date>.sqlite`, `library-v13-migration.log` | Written once, when `v13.integer-keys` rewrites the library (docs/DB-INTEGER-KEYS-PLAN.md). The backup is a complete copy of the app's own database, kept until the user deletes it. |
| Thumbnail + preview cache | `~/Library/Application Support/Mirume/` (`thumbs.sqlite` + sharded preview files) | Derived, regenerable, user-purgeable. **Colour-corrected thumbnails live only here — never beside the footage.** |
| Develop LUT library | `~/Library/Application Support/Mirume/Develop LUTs/` (`{digest}.cube` + `index.json`) | Copies of `.cube` files the user imported, keyed by content (SHA-256 of the bytes): swapping a LUT under one name re-renders, tidying the folder does not. A cube dropped in via Finder is folded into the index by `list()`; a corrupt one is left untouched. Import copies, never moves — the user's original is never touched. Removing a LUT in the panel only marks it `retired` in the index (2026-11-08): the table stays, so every photo whose recipe names the digest keeps its look, and a re-import or Restore lists it again. Nothing in the folder is deleted by the UI. |
| Project documents | Wherever the user saves them | Arrangement only |
| Exported styles (`.mirumestyle`) | Wherever the user saves them (save panel) | One develop style as JSON, on Export Style… only. |
| Exported LUTs (`.cube`) | Wherever the user saves them (save panel) | A recipe's colour stages baked to a 3D table, on Export as LUT… only. May carry the `#LUMIXPHOTOSTYLE` header so the file loads as a camera photo style. Always a new file the user names; never beside the media. |
| XMP sidecars (ratings; develop settings as Lightroom `crs:`; keywords as `dc:subject`) | Beside the media file, **only if the user enables writing** (separate settings, all off by default) | The single thing we ever place in the user's folders. Always a sidecar — never a rewrite of the media file itself. An existing sidecar is merged (foreign properties kept) and replaced atomically. Develop settings are written only for originals, and never over another app's develop settings (`XMPSidecar`'s `crsHash` guard). Keywords carry no such guard — `dc:subject` is a shared bag Lightroom, Bridge and Immich all write, so last-writer-wins on that property only. **No sidecar writer ever writes inside an Immich media root** (`SidecarGate`, on the develop and keyword writers 2026-10-12 — the rating writer, when it is built, takes the same gate): the mirror owns what lies beside those originals, and a foreign write would race its bookkeeping. External libraries — the user's own layout — are not gated; that is where the settings are meant to interoperate. |
| *(optional, opt-in)* local playback copy | Our cache | Byte-identical copy of a clip too large to stream from a slow NAS. A copy, never a replacement, never a transcode. |
| *(optional, opt-in, later)* container remux | Our cache | For unplayable containers (MKV) only: `-c copy`, no re-encode. Derived file in our cache; original untouched. |
| Develop recipes and edited tiles | `library.sqlite` and the thumbnail cache above | Non-destructive edits (docs/DEVELOP.md). Never beside the media. |
| Imported copies | A folder the user picks per import: a library folder, a new folder, any disk or the NAS. **Never on a card, never inside Immich's media root, never inside a folder the import session reads from** | Only on the user's explicit Import command, from a card or the import session. Always *new* files (temp file, then an exclusive rename), never over any existing file, verified against the card. Naming presets apply to the copy; the card is only ever read. |
| Moved files | A library folder or other folder the user picks per move. **Never on a card, never inside Immich's media root** | Only on the user's explicit Move command. Written like an imported copy; the old file then goes to the Trash, never a permanent delete. The one case where the app removes source media (invariant 1). |
| Team folder (`.mirume-team/`) | A folder on the shared drive the user picks when creating or joining a team (docs/TEAM-SYNC.md). **Never on a card, never inside Immich's media root, never a picture or beside one** | Approved by the user 2026-12-12. Only while the library is in a team: this device's own journal segments (immutable, written once), its device file, its editing file (what it has open in Develop), claims it holds (removed when it ends a review), roots and `team.json` written once, and copies of `.cube` files an edit names (`luts/`). No file there is written by two devices. Hidden, so a scan never enters it. |
| Debug logs | `~/Library/Logs/` (`Mirume-trace.log`, and `-trace-old` at most one previous file of 50 MB) | Only with Settings ▸ General ▸ Write Debug Logs on, off by default. Text about what the app is doing; can include file names. Never beside the media. |
| Exported stills and clips | Where each ticked export preset says: a folder the user picks per export, a folder the preset keeps, or a subfolder next to the original (`<shoot>/export/`, approved by the user 2026-11-16), each with an optional subfolder template. **Never on a card, inside an Immich library (media root, external library path, Immich-owned source), or in our own data.** Inside a library source only into a folder the export creates — or an existing one holding nothing the library or a scan reads — which is recorded first (`export_folder`, v16) and never scanned, so exports never come back in as photos; card import and Move refuse those folders | Only on the user's explicit Export command. Always *new* files (temp file, then an exclusive rename: `name-2`, `name-3`…), never over any existing file (`ExportFileWriter`). A clip carries its edit and its log interpretation baked in (invariant 2's one exception, decided 2026-10-11). |

**3. Ratings are written as sidecars only — never embedded, for any format** (decided). Embedding into JPEG/DNG/HEIC would rewrite the original file, which invariant 1 forbids. Accepted cost: Lightroom and Bridge will not see Mirume ratings on JPEG/DNG/HEIC, since Adobe only honours sidecars for RAW. RAW interop is unaffected and works normally. Reading is unrestricted — we always read embedded XMP *and* sidecars on scan, so existing Lightroom ratings appear on import regardless of format.

---

## Research findings — Persistence & Integration (complete)

### Database: GRDB 7 (SQLite), two-file design
- **GRDB.swift 7.11.x** (Swift 6 strict-concurrency ready; `DatabasePool` + WAL). NOT SwiftData (documented UI freezes >100k rows, ~20x slower bulk inserts), not Core Data, not Realm (maintenance mode). Optional ergonomic layer: Point-Free **SQLiteData 1.11.x** (`@Table`, `@FetchAll`) — 1.12+ needs Swift 6.4, we have 6.3.3.
- **Global library DB**: `~/Library/Application Support/Mirume/library.sqlite` (DatabasePool, WAL, `synchronous=NORMAL`, `busy_timeout=5000`). Tables: volume, file (identity), file_metadata (EXIF/capture date), rating, thumbnail refs, content_hash.
- **Project files**: user-visible `.mirume` documents, each its own SQLite (DatabaseQueue): root folders (+plain bookmarks), sort/filter, collections, canvas layouts, last view. References to global files by **stable identity key, never rowid**.
- **Never place a DB on the NAS** (WAL cannot work over SMB → corruption). Media on NAS fine; DBs local only.
- Drive the grid with GRDB `ValueObservation` (main-actor by default in v7).

### File identity (tiered match, powers cross-project reuse + relink)
Stored per file: volume UUID, inode (`NSURLFileIdentifierKey`), doc ID (`NSURLDocumentIdentifierKey`, persistent but nil on some volumes), path, filename, size, mtime, `NSURLGenerationIdentifierKey` (cheap content-change check), lazy partial content hash.
1. Path + size + mtime unchanged → hit (covers >99% steady-state, one stat).
2. (volumeUUID, docID) then (volumeUUID, inode) + size check → catches renames/moves.
3. Partial content hash: SHA-256 over `size ‖ first 64KiB ‖ last 64KiB (‖ mid 64KiB if >4MiB)` (~192KiB read/file, computed lazily in background) → catches copies/re-mounts. **On SMB, volumeUUID/docID likely nil → hash is the cross-session identity; verify on real NAS early.**
4. Miss → new file.
Missing-file relink UI: automatic silent relink via 2–3; plus Lightroom-style "locate folder → bulk-relink subtree by relative path + filename + size" (better than LR: they only do path+filename manually).
Bookmarks: plain (non-security-scoped) bookmarks **per root folder only** for move tracking; handle `isStale`.

### Distribution consequences (non-sandboxed, confirmed)
Hardened runtime + notarization + Sparkle for updates. TCC prompts still apply for Desktop/Documents/network volumes (that's TCC, not sandbox). Keep file access behind a `FileAccessProvider` protocol to preserve a future MAS option.

### DaVinci Resolve integration
- **External scripting is Resolve STUDIO-only** (free edition rejects external `scriptapp("Resolve")`).
- **Primary (works everywhere): drag & drop** — publish `.fileURL` drag items from grid; Resolve media pool accepts Finder-style drops. Ship this first.
- **Secondary (Studio, opt-in): "Send to Resolve"** — spawn bundled Python (or Resolve's Lua) via `Process` with `RESOLVE_SCRIPT_API`/`RESOLVE_SCRIPT_LIB` env; `MediaPool.ImportMedia([paths])`, `AddSubFolder`→`SetCurrentFolder`→`ImportMedia` pattern; capability-detect (Studio installed + running + pref set to Local) with clear fallback messaging. Do NOT link fusionscript.so in-process.
- AppleScript: not viable (Resolve has no sdef). Watch folders: not viable.

### "Open With" menu
`NSWorkspace.shared.urlsForApplications(toOpen: url)` (sorted best-first; first = default handler, bold) + `open(_:withApplicationAt:configuration:)`. For multi-selection: intersect per-UTType results. Icons via `NSWorkspace.icon(forFile:)` at 16×16. "Other…" via NSOpenPanel limited to apps. Cache per UTType (Launch Services calls aren't free); invalidate on volume mount/timer.

### Thumbnail cache (two tiers)
- **Grid thumbs**: 512px long edge, HEIC q≈0.6 (~25KB) → **BLOBs in separate `thumbs.sqlite`** (100k tiny files murders APFS/Time Machine; SQLite reads small blobs faster than file opens). ~2.5GB for 100k files.
- **Loupe previews**: 2048–3200px, HEIC/JPEG → individual sharded files (`Thumbnails/<ab>/<cd>/<hash>.heic`), generated **lazily on view only**, never during scan.
- Location: **Application Support, NOT Caches** (system purges Caches under disk pressure; hours of RAW rework is not "discardable"). Exclude directory from backup via `isExcludedFromBackup`.
- Eviction (`ThumbnailCachePolicy`): previews = size-budgeted LRU, 8 GB, trimmed at launch and during a session; below 10 GB free on the disk no new preview is saved and the oldest go (a fixed amount: 10% of a 1 TB disk is 100 GB, which a disk can be below for years); grid = age-based, not viewed for 180 days, applied at launch, with the freed space given back by VACUUM once it is worth it. Settings shows the size and has Clear Cache. The limits are not user-configurable yet. Buffer `last_access` updates in memory, flush every ~30s (avoid WAL churn while scrolling).
- Invalidation: stored `gen_id` if supported, else (size, mtime); global `thumbnail_schema_version` for forced rebuilds.
- One user-facing "preview size" setting + cache cap (Capture One model).

### XMP ratings (DB + sidecars, confirmed)
- **DB is source of truth; always READ sidecars + embedded XMP on scan** (Lightroom stars just appear). Accept both `IMG_1234.xmp` (Adobe) and `IMG_1234.CR3.xmp` naming. Parse `xmp:Rating` (−1..5), `xmp:Label`, `dc:subject`.
- **Writing**: user preference Off / Write-on-change / Write-on-demand (default Off for v1, Write-on-demand shipped early). **Sidecar `.xmp` only, for every format — never embed, never rewrite an original** (invariant 3). This overrides the Capture One–style embed-for-JPEG convention deliberately; the cost is no Adobe interop for JPEG/DNG/HEIC ratings, which the user accepted.
- Preserve unknown XMP properties (read-mutate-write, never regenerate) — dropping Lightroom develop settings is unacceptable. `CGImageMetadataCreateXMPData` for serialization; bundled exiftool as fallback if fidelity issues.
- Conflicts: store sidecar mtime; if external change disagrees, show non-modal "external metadata changed" badge.

## Research findings — UI / Liquid Glass / Canvas (complete)

### SDK decision
Xcode 26.6 ships the **macOS 26 SDK** — can deploy to 27 but not compile against 27-only APIs (`.reorderable()`, `ToolbarOverflowMenu`, `@State`-as-macro…). **Build against macOS 26 SDK now**; adopt 27 APIs when moving to Xcode 27 (note: `@State` macro is source-breaking there).

### Liquid Glass (macOS 26+)
- Standard controls/toolbars/sidebar get Liquid Glass **automatically** when built with Xcode 26.
- Sidebar "content blurred behind it" is native `NavigationSplitView` behavior; make it shine by letting grid/hero content extend under the sidebar + `.backgroundExtensionEffect()`; `.scrollEdgeEffectStyle(.hard, for: .top)` for dense grids.
- Custom glass: `.glassEffect()` variants (+`.tint`, `.interactive()`), always inside a single `GlassEffectContainer` (glass can't sample glass), `.glassEffectID` for morphs, `ToolbarSpacer` to split toolbar into capsules, `.buttonStyle(.glass)`.
- macOS 27 refines (opacity/shadows) + adds a user transparency slider — don't rely on translucency for legibility.

### Grid: NSCollectionView, not LazyVGrid
LazyVGrid doesn't recycle views → stutters at thousands of items. Stack:
`NSScrollView → NSCollectionView + CompositionalLayout + NSCollectionViewDiffableDataSource<Section, ItemID> (stable IDs) + NSCollectionViewPrefetching (decode on prefetch, CANCEL on cancel callback) + layer-backed AppKit cells`. Consider `flocked/AdvancedCollectionTableView` SPM package to cut boilerplate.
- **CORRECTED (built, M2):** cells are **not** `NSHostingConfiguration`. That API is UIKit-only and macOS's `NSCollectionViewItem` has no `contentConfiguration` at all — verified against the macOS 26 SDK headers. Cells are a layer-backed `NSView` with a `CALayer` for the tile, which is also what you want at 200 live cells: no SwiftUI host per cell, and implicit layer animations can be switched off (leave them on and every recycled cell cross-fades, which reads as smear during a flick scroll).
- Decode off the main thread (`kCGImageSourceShouldCacheImmediately`), never at draw time — `CGImage` decodes lazily, which otherwise lands the whole grid's decode on the main thread exactly while it is scrolling.
- `NSCollectionLayoutGroup.horizontal(layoutSize:subitem:count:)` on macOS; the `repeatingSubitem:` spelling is UIKit's.
- Scroll preservation on incremental inserts: diffable apply + capture/restore visibleRect anchor for prepends.
- Pinch grid zoom: `NSMagnificationGestureRecognizer` → discrete column-count snapping; scale nearest thumbnail tier (128/256/512/1024), upgrade async after gesture ends — never re-decode during gesture.

### Infinite canvas (PureRef-like): NSScrollView + CALayer
`NSScrollView.allowsMagnification` (free pinch/momentum/rubber-band) + huge (~2^20pt) layer-backed document view, recentered when panning near edges; `NSClipView.constrainBoundsRect` override for centering. One CALayer per item (GPU-composited, thousands OK). Spatial index (grid buckets/quadtree) for culling + layer recycling. LOD: pick tier from `itemPixelWidth × magnification`; **freeze LOD/decode during active gestures**, flush after (biggest smoothness win). Videos: poster-frame layer; AVPlayerLayer only for playing/hovered items, cap ~2–4 players. Avoid CATiledLayer (broken on macOS), Canvas/GraphicsContext (no hit-testing; use only for marquee/guides), Metal (overkill).

### Tabs & split view
- **Native NSWindow tabs** for documents/views: `tabbingIdentifier`, `tabbingMode`, `newWindowForTab(_:)` for ⌘T. Free Spaces/Mission Control integration; don't build custom window tabs.
- Layout: `NavigationSplitView` (sidebar/detail) + bucket pane as `.inspector(isPresented:)` or `HSplitView`/NSSplitViewController for grid‖bucket split with drag&drop between panes.
- Known bug: AppKit sidebar clipped at top in fullscreen with `.fullSizeContentView` — test early.

### Linked full view (decided 2026-12-12)
- With a grid pane and a full-view pane in one window, the full view has a chain button at its **top-left** (View ▸ Link Full View to Grid, **⌥⌘L**). Linked, a click, double-click or arrow key in the grid shows that photo in the full view; arrows in the full view move the grid's selection. The grid keeps its own viewer closed.
- **No filmstrip** in a linked full view, pinned or peeked: the grid is the navigation. Focus Mode (⇧F) keeps its filmstrip.
- One full view per grid. With several grids the link goes to the one focused last; the button's right-click menu picks another. Both tabs show a chain icon; the button stays visible while linked.
- The link ends with the button, Esc/closing the full view, closing or switching away from either tab, the grid opening a viewer of its own, or a tab leaving the window. Unlinking keeps the photo; if the full view's own tab doesn't contain it, the tab takes the grid's scope, filter and sort.
- Not saved: a relaunch restores the panes unlinked. `WorkspaceController.viewerLinks` owns the state; `ViewerModel.link(to:)` makes the viewer walk the grid tab's contents.

### Drag & drop
- In from Finder: `.dropDestination(for: URL.self)`; bracket with start/stopAccessingSecurityScopedResource (harmless when redundant; non-sandboxed mostly moot but keep it).
- Multi-select out: macOS 26 `.dragContainer(for:selection:)` + `.draggable(containerItemID:)` (items materialized lazily at drop), `.onDragSessionUpdated` for session awareness.
- Drag out to other apps (Resolve/Finder): export the original `URL` as Transferable; if using FileRepresentation, MUST also add `ProxyRepresentation(exporting: \.url)` (FileRepresentation-only fails on macOS).

### Concurrency
Swift 6 strict; `defaultIsolation: MainActor` module-wide (SE-0466); decode/IO as `@concurrent`/nonisolated actors with bounded TaskGroups.

## Research findings — Media pipeline (complete)

### The governing number: 100 Mbit NAS ≈ 12 MB/s + 1–10ms per-open latency
→ **Three-pass ingest**, latency (not bandwidth) dominates, so 8–24 concurrent readers is the biggest win:
1. **Pass A (instant)**: `FileManager.enumerator` with prefetched keys (backed by `getattrlistbulk` — one round trip per directory, not per file). Keys: isRegularFile/isDirectory, name, creationDate, contentModificationDate, fileSize, fileIdentifier, volumeIdentifier. Classify type by **extension set** (NOT `.contentTypeKey` — Launch Services lookup per item). `.skipsHiddenFiles`, `.producesRelativePathURLs`, always supply errorHandler returning true. Grid usable in ~1s with FS dates.
2. **Pass B (background, parallel, cancellable)**: capture dates. Images: read bounded **256KB prefix** via FileHandle → `CGImageSourceCreateWithData` → `CopyPropertiesAtIndex` (`kCGImagePropertyExifDateTimeOriginal` + **OffsetTime keys for timezone** — multi-camera merges drift hours without them; also TIFFMake/Model, orientation, pixel size). Grow prefix 64KB→1MB via `CGImageSourceCreateIncremental` if needed; full-URL fallback for stragglers (CR3 moov can be at end). Videos: `AVURLAsset(preferPreciseDurationAndTiming: false).load(.creationDate, .duration, .tracks)` — often nil (fallback to FS date). Re-sort grid as results stream. Persist keyed on (identity, size, mtime).
3. **Pass C (lazy, viewport-driven)**: thumbnails only for visible + look-ahead cells; cancel on scroll-away. NEVER bulk-generate previews over NAS (10–30GB of embedded-preview reads).
- Bounded `withTaskGroup` (one-in-one-out); throttle to 2–4 concurrent on network volumes (`volumeIsLocalKey`).
- FSEvents doesn't work on SMB → poll directory mtime/entry-count cheaply or manual refresh; FSEvents for local volumes, match paths via `.fileIdentifierKey`.

### Thumbnail generation strategy (per type)
```
RAW:        ImageIO CreateThumbnailAtIndex + IfAbsent (embedded JPEG preview; NEVER FromImageAlways → full demosaic 100–1000× slower)
JPEG/HEIC/PNG/TIFF: FromImageAlways (EXIF thumb is 160×120; full decode ~26ms is fine)
Video:      AVAssetImageGenerator, infinite time tolerances, maximumSize set, appliesPreferredTrackTransform, dynamicRangePolicy .forceSDR, poster at ~1s/10% (not t=0)
Fallback:   QLThumbnailGenerator (PSD/PDF/exotic/MKV-with-QL-plugin) → generic icon
```
Always `kCGImageSourceCreateThumbnailWithTransform: true` (EXIF orientation) + `ShouldCache: false`. `kCGImageSourceDecodeToSDR` for grid thumbs (HDR tiles look blown out in grid). **Run decoding in an XPC service** — ImageIO throws uncatchable C++ exceptions on malformed files; XPC contains crashes + isolates memory. `CGImageSourceSetAllowableTypes` for hardening. Encode: JPEG q0.8 for small tier, HEIC q0.75 for large tier (hw-accelerated on Apple Silicon). Memory: NSCache with totalCostLimit ~200–400MB.

### RAW support
- macOS RAW decode is **camera-model-based**: runtime-queryable via `CIRAWFilter.supportedCameraModels` — check against TIFFModel from Pass B and show "showing embedded preview only" instead of failing silently. Apple list: support.apple.com/en-us/122870. DNG has generic basic support.
- Full-screen fast path: embedded preview via `CIRAWFilter.previewImage` or `CreateThumbnailAtIndex` with maxPixelSize 4096 (no FromImageAlways). Show instantly; optional true `CIRAWFilter` render (isDraftModeEnabled for interactive) cross-fades in later.

### LOG video: detect → convert ourselves (system does NOT auto-tone-map log)
- **Apple Log: reliably tagged**: `kCMFormatDescriptionExtension_LogTransferFunction == …_AppleLog`; Apple Log 2 via CV constant (macOS 26). 
- **S-Log3/V-Log/C-Log/D-Log: NOT tagged.** Layered heuristics: (1) colr mismatch — TransferFunction 709 + primaries Rec2020/P3 ≈ log; (2) **Sony XML sidecar** `XDROOT/Clip/*M01.XML` `CaptureGammaEquation=s-log3` — highest-value non-Apple detection, tiny file already enumerated; (3) QuickTime make/model + vendor atoms (DJI `D-Log` in udta, Canon CNCV); (4) luma histogram classifier (log = no values <5% or >85%); (5) **per-clip and per-camera user override, remembered** — pro tools do this because detection can't be complete.
- **Conversion**: `AVMutableVideoComposition.videoComposition(with:applyingCIFiltersWithHandler:completionHandler:)` (async variant — sync one deprecated), set composition colorPrimaries/TransferFunction/YCbCrMatrix to 709 (this triggers correct tagging), assign to `playerItem.videoComposition`; SAME composition object plugs into AVAssetImageGenerator → thumbnails match playback.
- **Primary conversion path: analytic Metal CIColorKernel** (log→linear + gamut matrix + 709 OETF; all curves published closed-form: Apple Log white paper, S-Log3/V-Log/C-Log tech notes) — exact, fast, zero LUT licensing. Secondary: user-droppable `.cube` LUT folder (`CIColorCubeWithColorSpace`, 33³, `extrapolate: true` on macOS 26, build filter once; beware working-colorspace linearization — the #1 "my LUT looks wrong" bug: don't let CI linearize log values before the cube).
- Gotchas: parameter changes need a NEW composition + seek nudge (design UI around "apply"); AVPlayerLooper broken with compositions (manual seek-to-zero loop); renderSize at half res for scrubbing.

### Playback coverage
- Native: H.264, HEVC 8/10-bit (incl 4:2:2 on M3+), ProRes all flavors (not RAW), AV1 (M3+ hw). NOT: MKV/WebM, VP9, WMV, 10-bit H.264, ProRes RAW / R3D / BRAW / CRM (vendor SDKs only — detect codec and badge "preview not available").
- Check `asset.load(.isPlayable)` before showing play button; `VTIsHardwareDecodeSupported` to warn on sw decode.
- Unsupported fallbacks: badge at scan time → QL thumbnail → "Open in IINA/VLC" via Open-With → (later, optional) ffmpeg remux-to-MOV `-c copy` pref.
- **100Mbit NAS cannot stream ProRes** (422HQ=110MB/s): surface honest "network too slow" state via `isPlaybackLikelyToKeepUp`, offer copy-to-local-cache-then-play, and filmstrip scrub (pre-extracted stills via `generateCGImagesAsynchronously`) for network items.

---

## MEASURED: real NAS characteristics (2026-09-01)

Measured against `//krst@NAS._smb._tcp.local/share` (smbfs), single 4.4 GB file, cold reads at previously untouched offsets. **These supersede the estimates in the sections below.**

### Identity keys — spike #2 answered, and the pessimistic branch is the real one

| Key | On this SMB share |
|---|---|
| `volumeUUIDString` | **nil** |
| `volumeSupportsPersistentIDs` | **false** |
| `documentIdentifier` | **nil** |
| `fileIdentifier` (inode) | present |
| `generationIdentifier` | **present** |

Consequences, all load-bearing:
- **`VolumeID`'s mount-path fallback is required, not a nicety** — there is no volume UUID to key on. Every SMB file's identity flows through it.
- **The partial content hash is the only cross-session identity on NAS.** Tier 2 cannot work: `documentIdentifier` is nil, and while the inode is present, the volume reports IDs are *not* persistent, so it is usable within a session only and must never be trusted across remounts.
- **`generationIdentifier` is present**, which is better than the research predicted — thumbnail validity can prefer it over size+mtime even on the NAS.

### Throughput — latency dominates, but bandwidth is 3–4× better than assumed

| Operation | Cold median |
|---|---|
| open + seek + 4 KiB + close (**per-file overhead**) | **8.0 ms** (min 3.7, max 21.6) |
| 64 KiB contiguous read | 30.8 ms → ~2 MB/s effective |
| 256 KiB contiguous read | 15.5 ms → ~16 MB/s |
| 1 MiB contiguous read | 23.0 ms → ~43 MB/s |

- **The 100 Mbit / 12 MB/s assumption is wrong for this setup.** Single-stream throughput is ~40 MB/s, i.e. gigabit-class. Bandwidth-bound work is roughly 3–4× cheaper than the plan assumed; the concurrency budgets can be revisited upward once measured under parallel load.
- **Per-file overhead of ~8 ms is the dominant cost and vindicates the central design.** 10,000 files is ~80 s of pure open overhead if done serially, and ~5 s at 16-way concurrency. Latency, not bandwidth, is what parallelism has to defeat.
- **Small reads are badly inefficient**: 64 KiB gets ~2 MB/s effective because per-operation overhead swamps transfer, while 1 MiB gets ~43 MB/s. Prefer fewer, larger contiguous reads. Pass B's single 256 KiB prefix is the right shape; the content hash's three scattered 64 KiB windows pay three round trips (~50–90 ms/file), which is acceptable only because it is lazy background work.
- Pass B extrapolation: ~178 s serial for 10k files, so roughly **11–22 s at 8–16 way concurrency**.

### Still unmeasured
Per-resource-key cost *at enumeration scale*. Answering it needs a directory of many files; only a single file was in scope for this measurement. All keys returned without error, and none proved unavailable beyond the nils above, but whether requesting `.fileIdentifierKey` adds a per-file round trip during bulk enumeration is still open. Keep the SMB key set conservative until `scanbench` runs against a real shoot folder.

---

## Speed architecture (multi-folder NAS drops)

The dominant case is "drop 5 folders from the NAS at once." The passes are a *priority model*, not a strict sequence — A completes first, but B and C then interleave under one scheduler.

**One scheduler per volume, not per dropped folder.** Concurrency is a property of the volume, so five dropped folders feed a single work queue keyed by volume identity. Spawning an independent scanner per folder multiplies the concurrency cap and thrashes the SMB session. Two separate budgets, because the two kinds of work have opposite optima:
- **Latency-bound queue** (directory enumeration, `stat`, header prefix reads): high concurrency, ~8–24 in flight. Each op is tiny and mostly waiting on round-trip time, so parallelism converts RTT into throughput.
- **Bandwidth-bound queue** (thumbnail source reads, 1–3 MB each): low concurrency, 2–4. The pipe saturates at ~12 MB/s regardless; more in flight only splits the pipe and delays every individual result. Local volumes (`volumeIsLocalKey`) get core-count concurrency on both queues.

**Drop handling.** The drop handler returns immediately; scanning is a cancellable background job. Before scanning, canonicalize the dropped URLs and **discard roots nested inside other dropped roots** (dropping both `/Trip` and `/Trip/CamA` must not scan or display anything twice); identity-level dedup then catches the same file reached by two paths. Enumerate roots **round-robin**, not sequentially, so the grid fills evenly rather than leaving the last folder empty.

**Sort without waiting for EXIF.** Sorting by capture date appears to require Pass B, which is the slow pass — ~2.5 GB of prefix reads for 10k files, several minutes over 100 Mbit. It doesn't: cameras write `mtime` at capture and Finder/rsync copies preserve it, so **filesystem mtime is a close proxy for capture date and comes free with Pass A's bulk directory read**. Sort on mtime immediately, let EXIF confirm or correct progressively. Most items never move, so the progressive re-sort is not visually disruptive. EXIF for *visible* rows is prioritized (the date badge must be right on screen); EXIF for offscreen items runs at background priority, below thumbnails — pictures matter more to the user than exact dates on rows they cannot see.

**Coalesce UI updates.** Pass A can discover thousands of files per second. Applying a diffable snapshot per file would spend the entire budget in layout. Batch inserts into snapshot applies every ~100 ms or 500 items, whichever comes first, and wrap DB writes in one transaction per batch rather than autocommitting per row.

**Cancellation is a bandwidth feature, not just hygiene.** On a 12 MB/s link, one wasted 2 MB read costs ~170 ms of the machine's entire I/O budget. Fast scrolling must cancel in-flight thumbnail work (prefetch cancel callback → `Task` cancellation → close the `FileHandle`), or the queue fills with results nobody will see.

**Never re-do work.** The global DB makes B and C one-time costs per file, ever — the second drop of the same folder, a parent folder, or the same files in another project skips straight to cached dates and thumbnails. For **saved projects, display from the DB first** (grid appears instantly, zero network) and reconcile against the filesystem in the background, flagging additions/removals. This is the case the user hits most: the same trip folders opened many times.

**The honest bottleneck: first-view thumbnails over NAS.** One screen of ~200 RAW files pulling ~2 MB embedded previews each is ~400 MB — roughly 35 s at 12 MB/s. Two mitigations, in order:
1. **Targeted range reads (measurement-gated, M2).** If `CGImageSourceCreateThumbnailAtIndex` on a URL pulls the whole RAW rather than demand-paging just the preview (verify with `fs_usage`/`nettop` per format — extend spike #3), parse the preview offset/length from a small header prefix and issue one range read of exactly the preview bytes. This is the FastRawViewer trick and is worth ~10x on NAS. Do not build it before measuring.
2. **Background sweep** after the viewport is satisfied: low-priority fill outward from the visible range, always preempted by viewport demand. Default on for local volumes, off or "when idle" for network volumes, user-toggleable.

**Expected timeline, 5 NAS folders / 10k files, first ever view:** drop accepted and UI responsive immediately; complete mtime-sorted grid with filenames, counts and placeholders in ~1–5 s (bulk directory reads are ~one round trip per directory, so a few hundred round trips total); visible thumbnails filling within seconds and a full screen settled in tens of seconds for RAW; dates settled and the rest cached in the background over minutes. **Second view of the same folders: near-instant, no network reads.**

**Prefetch key list must be tuned per volume type.** The cheap-keys list in the research section is measured against local APFS. On SMB, the SMB2 directory query returns names, timestamps, size and attributes in bulk, but `.fileIdentifierKey` may force a per-file round trip — which would wreck Pass A. Measure which keys are free on the real NAS (part of spike #2) and use a per-volume key set.

---

## Project save & instant restore

**Saving is a bookmarking action, never a data-safety action.** Everything expensive — file identity, capture dates, camera metadata, thumbnails, ratings — is written to the *global* DB the moment it is computed, before any project exists. Quitting, crashing, or never saving at all loses none of it. The project file holds only the cheap, user-specific arrangement: root folders, materialized membership, sort/filter state, collections, canvas layouts, tab/split state, last scroll position and selection. This is why the empty-canvas-first flow is safe: a user can drag in five NAS folders, browse for an hour, quit without saving, and the next drop of those folders is still instant.

**Continuous save, not document-style save.** The project DB is written transactionally as the user works — rating a shot, adding to a bucket, moving a canvas item. There is no dirty state and no "unsaved changes" dialog. An untitled session autosaves to an app-managed location and is offered on next launch as "Reopen last session"; `Save As…` only gives it a name and location. This matches how Lightroom/Capture One behave, and makes crash safety free rather than a feature to build.

**Materialized membership is what makes reopening instant.** The project stores the *resolved, ordered set of file identities*, not merely the root folder paths. Opening a project therefore reads N rows from a local SQLite file and renders — zero network access, no directory enumeration anywhere on the critical path. The roots are stored as well, but only to drive background reconciliation and watching. Storing only roots would make every reopen wait on the NAS, which is exactly what we are trying to avoid.

**Reopen sequence and targets (10k items):**
1. Read membership + view state from the project DB, join capture dates/ratings/thumbnail keys from the global DB, apply the stored sort, paint the grid. Local SQLite, indexed — target **under 500 ms**.
2. Fill visible thumbnails from `thumbs.sqlite` (~200 visible × ~25 KB ≈ 5 MB of local reads). First full screen of imagery well inside a second.
3. *Then* start background reconciliation. It never blocks the grid.

**Reconciliation must be cheap.** Per-directory change detection first: if a directory's mtime and entry count are unchanged since the last scan, skip descending into it entirely. After a trip, most folders never change again, so a typical reopen touches only a handful of directories. Only genuinely new or changed files (identity/size/mtime mismatch) enter Pass B and Pass C; everything else is served from the DB.

**An offline volume is not a set of missing files.** Check volume mount state *before* reconciling. If the volume is not mounted, skip reconciliation entirely and badge the source "offline" — never mark its files missing. This is the classic Lightroom failure mode, where a disconnected NAS produces thousands of false missing-file alarms and a destructive-feeling relink prompt. The grid must stay fully browsable offline: thumbnails, dates, ratings, collections and canvas layouts all come from local data and keep working. Only full-resolution preview and video playback are unavailable, and they show an explicit "on an offline volume" state rather than an error cascade. Deletions detected while the volume *is* online mark the row missing and keep it; membership is never silently dropped.

**Launch:** standard macOS state restoration reopens the last project(s) or the autosaved session, each following the sequence above.

---

---

## Sidebar & information architecture

**Governing principle: the sidebar sets *scope* (where am I looking), the toolbar sets *filter* (which subset of that scope).** Rating and type filters compose with whatever scope is selected, so they must not be sidebar rows — that would wrongly imply they are mutually exclusive locations. Keeping this line clean is what stops the sidebar drifting into a Lightroom-style catalog.

**One window = one project.** Projects are documents, reached through `File ▸ Open Recent` and a start window — **not** rows in the sidebar. The sidebar is always scoped to the current project. *(Code differs, 2026-11-10: no start window is built. Projects are reached through `File ▸ New Project…` / `Open Project…` / `Open Recent` and the project switcher, a pull-down above the sidebar's filter field — not a row of the list.)*

```
🔍 Filter folders…                              ← sidebar search, filters the trees
  ▦ All Media                2,372        ← default selection; merged, capture-date sorted
▾ SOURCES
    ▸ 📁 A7IV – Cards         1,204        ← expandable to subfolder tree, collapsed by default
    ▾ 📁 R5 – Trip              856   ⚠ offline
         📁 100CANON            412
         📁 101CANON            444
    ▸ 📁 Drone                  312   ⟳ scanning… 312 found
      ⚠ Missing files            17        ← conditional row, only when > 0
▾ ALBUMS
    ▭ Selects 2026             12        ← the library's own; always present, no account needed
    ▭ Trip — best               7
    + New Album
▾ IMMICH ALBUMS
    ▭ Shared 2025               34        ← the mirror's, below the local ones
▾ CAMERAS
    📷 Sony A7 IV             1,204
    📷 Canon R5                 856
    📷 DJI Mini 4 Pro           295
    📷 Unknown                   17        ← hidden when 0
▾ COLLECTIONS
    ★ Selects                    42
    🎬 Video Edit                18
    + New Collection
```

- **All Media** is the default and the primary experience — the merged, date-sorted view of everything dropped in. Selecting nothing returns here.
- **Sources** are the dropped roots, **expandable to their subfolder tree** (disclosure triangle, collapsed by default so the merged view stays the default experience). The tree is read from the local DB, so expansion costs no network even on an offline volume. Only folders that recursively contain media are listed — no `MISC`/`_CTMP` noise — and counts are recursive. Selecting a subfolder scopes to that subtree. Per-row badges carry states the rest of the plan already produces: live ingest progress during Pass A, `offline` when the volume is unmounted, a missing count after reconciliation.
- **Cameras** lists detected bodies from the Make/Model captured in Pass B, labelled by model (`A7 IV`, not `Sony`), with Make shown only to disambiguate collisions. The section **populates progressively as Pass B streams in**, so counts settle over the first minutes of a first-ever ingest — render it with a subdued "still counting" affordance rather than letting numbers visibly churn. An `Unknown` row collects files with no Make/Model (exports, screenshots, and many cinema-camera video files, which frequently carry no QuickTime make/model — so expect this section to under-cover video and do not present it as authoritative for clips).
- **Collections** are the buckets. Each remembers its own view mode (grid or infinite canvas) and canvas layout — canvas is a *display mode of a scope*, not a separate object, so it needs no sidebar section of its own.

**One sidebar, one selection (merged 2026-10-12, with the user's approval).** There is no mode pill: the Sources section *is* the folder tree, opening one disclosure level at a time the way Finder's sidebar does, so an Immich-style user / year / day library costs one click per level instead of flooding the sidebar (the flatten the first cut shipped was the very thing the second face existed to fix). Sources sharing a parent folder sit under it in a group row — a click selects all members — and a loaded leaf is a plain row, because a triangle that opens onto nothing is a promise the row cannot keep. Expansion is a bounded set in app defaults, so the tree you left open is the tree you come back to, pruned when a root dies. The sidebar carries the **standard search field** (`.sidebar` placement): typing a name filters the folder trees across every source, forces the matches' ancestors open, and narrows sources, cameras and albums the same way — the fastest route to a known folder in a deep library, and all local, since trees are read from the DB. Trees come from the DB, never the disk; no row is a drop target.

**Local albums (built 2026-10-12, with the user's approval).** The library's own `Albums` section — always present, with or without an Immich account, above `Immich Albums` — holds albums that are rows in `library.sqlite` and nothing else: a name, a member list, a created date. They are **library-wide**, not per-project (the unsurfaced per-project collections remain a separate future feature), and membership is **file-level** like Immich's: a virtual copy is never a member (it rides its file's scope), and missing files stay members so a remount restores the album. The section carries the full command set — `+`/`New Album…` to create, context-menu `Rename…` and `Delete Album…`, and the grid's `Add to Album` / `Remove from Album` / `New Album…` — all plain DB writes, so there is no permission model to grey anything out. Local albums own the **unqualified** titles; the overlay's menu items carry the Immich qualifier (`Add to Immich Album`). A local album is a scope like a folder, and intersects with every other section: an album × camera selection shows the album's shots from that body, and an album × Immich album selection their shared files. Deleting an album deletes only the container — the photos are not affected, and the confirmation says so.

**Tags (flat, `dc:subject`; built 2026-10-12, with the user's approval).** Tags are a single flat set per file — no hierarchy (`lr:HierarchicalSubject` deliberately out), stored in `library.sqlite` (`tag` / `file_tag`, with a `source` column separating sidecar-sourced rows from user ones) and read from the `.xmp` beside each file on scan: `dc:subject` from sidecars a first scan or a metadata-needing change reads anyway, plus a sibling lane that re-reads a sidecar Lightroom rewrote without touching the media beside it. **The DB is the source of truth; the sidecar is the interchange copy.** The scan reconciles: a user-sourced row keeps its source and is never deleted by the scan (Lightroom removing a keyword the user also set here keeps the tag; the optional write-back re-adds it), orphaned `tag` rows are cleaned per batch. The UI is two places, per the scope/filter principle: a **toolbar filter** (any-of-selected semantics, per-tag counts against the current scope with the tags filter itself neutralized — the facet rule) and the **inspector's chip editor** with prefix-filtered suggestions from the library's existing tags. The opt-in write-back (`Write Tags to Sidecars`, off by default) fires on user edits only — never on scan reconciliation, which would ping-pong with Lightroom rewriting the same bag — and a RAW+JPEG pair shares one `IMG_1234.xmp`, so the write is the **union** of the pair's sets and the next scan converges both rows to what one sidecar says. Server-side Immich tag entities are not mirrored; interop is sidecars only, which matches the external-library + scan direction. Known accepted gaps: an externally deleted sidecar leaves its sidecar-sourced rows stale (deletion triggers no read), and a saved tag filter referencing a deleted tag matches nothing (decode drops only the tag filter, never the tabs).

**Selection model: union within a section, intersect across sections.** Selecting two sources shows both; selecting two cameras shows both; selecting one source *and* one camera shows their intersection ("the R5 shots inside the Trip folder"). This is ordinary faceted browsing and it makes the Cameras section genuinely useful rather than a second, competing way to say the same thing. Because intersections can legitimately produce zero results, the active scope is spelled out in a **chip row above the grid** (`Trip ∩ Canon R5`) with one-click clearing, and the empty state names which facets are responsible. The item count (`412 items`) is the window's subtitle, Mail's convention. Since 2026-11-06 the row collapses when nothing narrows the grid — its empty state was one "All Media" chip and the count, and the user judged that not worth a band of the grid; it appears exactly when it has a constraint to name.

**Filters live in the toolbar, not the sidebar** — rating (≥ n stars, rejected, unrated), media type (photo / video / RAW / RAW+JPEG pairs), **tags (any of the selected, with per-tag counts against the current scope)**, and filename search. They compose with the selected scope and **persist across scope changes**, which is exactly why an active filter must be visible in the same chip row for as long as it is active. Silently hidden items are the single most common source of "where did my photos go" confusion in tools like this; there must never be a hidden reason the grid is short.

**Drag & drop semantics, and one hard guard:**
- Dropping grid items onto a **collection** row adds them to that collection.
- **Source rows reject drops entirely.** This app is a viewer, not a file manager; a sidebar that accepts drops onto folders trains users to expect file moves, and one accidental move on a NAS is an unrecoverable support incident. No drop target, no ambiguity.
- Dropping a Finder folder anywhere in the sidebar (or on the canvas) adds a new source.

**Interaction details:** context menu offers `Open in New Tab` and `Open in Split View` on any scope row (this is how the spec's grid‖bucket side-by-side is invoked). Collections can be renamed and reordered. Removal copy must be unambiguous — `Remove from Project` and `Remove from Collection`, never "Delete", and neither ever touches a file on disk. **Sources that are Immich's offer no removal at all** — see the Immich overlay section.

**Appearance:** the sidebar is the native `NavigationSplitView` floating Liquid Glass surface with the grid extending underneath it (`.backgroundExtensionEffect()`). Research notes this material reads poorly over dense data UI but well over imagery — our detail pane is imagery, so this works in our favour. *(Superseded, 2026-11-10: the library window is AppKit since 2026-10-14 — an `NSSplitViewController` in `LibraryWindowController`, see `docs/APPKIT-SHELL-PLAN.md` — and `backgroundExtensionEffect` is deliberately not used, because it would mirror thumbnails under the sidebar; `docs/APP-BRIEF.md` §4.)*

**Deliberately excluded from v1:** no global "everything the app has ever seen" library browsing (that is the library-manager product we are explicitly not building); no folder creation, renaming or moving; smart collections, faces and map deferred. (Keywords were on this line until 2026-10-12 — flat tags shipped; see *Tags (flat, `dc:subject`)* above.)

---

## LOG video: detection and on-the-fly Rec.709 preview

API specifics are in the media-pipeline research section above; this is the design layer around them.

**Tiered detection, priced by what it costs.**
- **Tier 0 — free, during Pass B.** Format-description extensions. Apple Log and Apple Log 2 are explicitly tagged and are a certainty. Everything else gets circumstantial evidence from the same already-loaded format description: `colr` mismatch (709 transfer function paired with Rec.2020 or P3 primaries is nearly always log or a mis-tag), bit depth, QuickTime make/model, and vendor atoms (DJI writes `D-Log`/`D-Log M` in `udta`, Canon writes `CNCV`). We are loading format descriptions for duration and creation date anyway, so this tier is genuinely free.
- **Tier 1 — one small read, only for candidates.** Sony XAVC writes `CaptureGammaEquation` (`s-log3`, `s-log3-cine`, `s-log2`, `hlg`, `rec709`) into `XDROOT/Clip/*M01.XML` beside the clip. This is *definitive*, not heuristic, and Pass A already told us the sidecar exists. Highest-value non-Apple detection in the whole feature.
- **Tier 2 — free, at thumbnail time.** The luma-flatness classifier (log has essentially no values below ~5% or above ~85%) runs on the poster frame we are decoding anyway for the grid thumbnail. Zero extra I/O. It confirms or downgrades a Tier-0 guess rather than initiating one.

**Confidence policy — never silently "correct" a clip that was already Rec.709.** Wrongly applying a log conversion to normal footage looks crushed and contrasty, and is worse than doing nothing.
- **High** (Apple Log tag, Sony XML, DJI atom): apply silently, no UI noise.
- **Medium** (colr mismatch + 10-bit + flat histogram): apply, but badge the clip with the assumed profile and make it one click to change or turn off.
- **Low**: leave it flat, offer an unobtrusive "Interpret as Log…" affordance.

Every manual choice is remembered **per camera model** and persisted in the global DB — fixing one clip fixes the other 400 from that body, across every project, forever. Detection results are stored per file so they are computed once ever.

**Conversion correctness — two things a naive implementation gets wrong:**
1. **A profile is a transfer curve *and* a source gamut.** The conversion is log → scene-linear → 3×3 gamut matrix (S-Gamut3.Cine, V-Gamut, Cinema Gamut → Rec.709 primaries) → 709 OETF. Inverting the curve without the matrix yields oversaturated, hue-shifted images that look "nearly right", which is the worst failure mode because it survives casual review.
2. **A pure inverse curve clips highlights and looks worse than the vendor LUT.** Official LUTs bake in a display rendering — a tone shoulder and a look — not merely a mathematical inverse. The analytic path must therefore include a per-profile highlight shoulder and exposure offset, and we present it honestly as a *neutral technical conversion*. Users wanting the vendor look drop the official `.cube` into the LUT folder, which overrides the analytic path for that profile.

**⚠ Implementation guard — do not invent curve constants.** Take every coefficient from the vendor's published specification (Apple Log white paper, Sony S-Log3 technical note, Panasonic V-Log spec, Canon C-Log3 spec, Nikon N-Log, Fujifilm F-Log2, DJI D-Log). Plausible-looking but wrong constants produce subtly wrong colour that is extremely hard to catch by eye. Verify each profile numerically against its **published anchor points — the documented code values for 18% mid-grey and 90% diffuse white** — as unit tests. This is non-negotiable and is the single most likely place for an implementing model to hallucinate.

**v1 profile set (all required — the user shoots all of these, so none may be deferred):** Apple Log, Apple Log 2, Sony S-Log3 (S-Gamut3 and S-Gamut3.Cine), Sony S-Log2, Panasonic V-Log, Canon C-Log3, DJI D-Log and D-Log M, Nikon N-Log, Fujifilm F-Log2 — plus user-supplied `.cube` for anything else.

**Test fixtures, two kinds, because they prove different things:**
- **Synthetic clips** — a known ramp/patch pattern encoded through each log curve — prove the *maths*. They can be generated in-repo, cost nothing to store, and are what the anchor-point unit tests run against.
- **Real camera clips**, a short one per body, prove the *detection*. Synthetic files cannot exercise the Sony XML sidecar, the DJI `udta` atom, the Canon `CNCV` atom, or real-world `colr` tagging — which is where the actual risk lives. These must come from the user's own cameras; ask for a few seconds of footage per body, plus **one Rec.709 clip per body** as the false-positive guard.

**One composition object drives grid thumbnails, canvas previews and playback**, so a clip looks identical everywhere it appears. Consequence, and a real gap if missed: **the thumbnail cache key must include the applied colour interpretation.** Changing a clip's or a camera's profile has to invalidate and regenerate the affected thumbnails, or the grid will visibly disagree with the player.

**Performance:** a Core Image composition is materially heavier than plain playback. Use a reduced `renderSize` for scrubbing and grid previews, keep the canvas player cap at 2–4, and expect that 4K log with a filter chain will not sustain full frame rate on lower-end Macs — degrade resolution before dropping frames.

**Correction never leaves the app** — see invariant 2 at the top of this plan. Display-only, per-frame on the GPU, exactly like Lumix View Assist. Drag-out to Resolve or Finder hands over the **original, uncorrected file**; Resolve applies its own colour management, and exporting "helpfully corrected" media would corrupt the downstream grade. The only corrected pixels ever persisted automatically are cached grid thumbnails inside our own cache directory, which exist so the grid matches the player and are regenerable at any time. **Do not add an "export corrected proxy" feature.** The one exception, decided by the user on 2026-10-11: File ▸ Export of an *edited* clip bakes in its edit and its log interpretation (corrected, or log as recorded, as the clip's recipe says). It writes a new file into the folder the user chooses, on that explicit command only, and never replaces anything; drag-out still hands over the untouched original.

**Deferred:** log → HLG/PQ for HDR displays. v1 targets Rec.709 SDR; log holds the range to do better later.

---

## Full-screen viewer, slideshow & keyboard navigation

The viewer is where culling happens, so it is a first-class mode, not a lightbox afterthought. `Return` or double-click opens the current item full-screen in place (grid state preserved behind it); `⌘Return` opens it in a new tab instead. `Esc` returns to the grid **scrolled to whichever item you ended on** — arrowing 200 items forward and escaping must not dump you back at the original scroll position.

**Navigation follows the current scope, sort and filter** — the same set the chip row describes. Arrows never reveal items the active filter is hiding, and never leave the selected source/camera/collection.

**Key map.** `←`/`→` move between media *always*, including mid-playback, so video scrubbing moves to the standard editorial keys:

| Key | Action |
|---|---|
| `←` / `→` | Previous / next media — **always**, including while a video plays |
| `↑` | Raise the rating by one star, wrapping from five back to zero and clearing a reject. `0`–`5`, `X` and `U` still set one directly |
| `↓` | Toggle the frame's other rendition — RAW ↔ the camera's JPEG for a pair, log ↔ Rec.709 for a clip. The side chosen is what unedited pairs open on; an edited pair always opens on its edit (2026-11-08) |
| `⌥↑` / `⌥↓` | Jump to previous / next capture day (fast traversal of a long shoot) |
| `Space` | Video: play/pause · Stills: advance |
| `J` / `K` / `L` | Shuttle reverse / pause / forward; repeat `J`/`L` for 2×, 4×, 8× |
| `,` / `.` | Skim back / forward through a clip — five seconds, or a tenth of a short one. `⌘←` / `⌘→` do the same |
| `<` / `>` | Step one frame back / forward |
| `0`–`5` | Set rating · `X` reject · `U` unrated |
| `M` | Mute / unmute (volume and mute state persist across clips and sessions) |
| `B` | Add to the active collection *(not built, 2026-11-10)* |
| `Z` | Toggle 100% ↔ fit |
| `I` | Toggle metadata overlay (configurable, same fields as grid badges) |
| `F` | Toggle macOS full screen · `Esc` exit viewer. *(Code differs, 2026-11-10: `F` toggles focus peaking on a developed still; `Esc` ends an on-picture tool first, then closes the viewer.)* |
| `⌘↩` | Open current item in a new tab *(not built, 2026-11-10: there are no tabs)* |

**Progressive display — never show a blank frame.** Each item paints in up to three stages: the cached grid thumbnail upscaled (instant, always available), then the loupe-tier preview (2048–3200 px), then a full-resolution or `CIRAWFilter` render only when the user zooms to 100%. For RAW this means the embedded preview appears immediately while the true render cross-fades in behind it.

**Preloading is what makes arrow keys feel instant**, and it matters most on the NAS. Keep a sliding window around the current item: neighbours ±1 decoded in memory, ±2–3 fetched into the loupe cache **biased in the direction of travel**, with prefetch cancelled and re-aimed the moment direction reverses. Without this, every arrow press waits on a 1–3 MB network read.

**Hold-to-repeat must not thrash.** While key repeats arrive faster than ~150 ms apart, render only the thumbnail tier and start no video. Load the full preview and begin playback only once navigation settles. This is the same debounce-and-cancel discipline as grid scrolling, and for the same reason: on a 12 MB/s link, work for frames the user already skipped past is pure loss.

**Video autoplay: on, with sound** (decided). Landing on a clip starts playback with audio — this is a review tool and hearing the take matters. Two consequences that make the debounce above load-bearing rather than merely nice:
- **Audio must never start until navigation settles.** Holding `→` through twenty clips with sound enabled would otherwise fire twenty overlapping audio starts. Nothing begins playing — video or audio — while key repeats are still arriving.
- **Arrowing away stops audio instantly**, before the next item begins. Two clips must never be audible at once, including during the cross-fade of the visual.

`M` toggles mute and both mute state and volume persist across clips and sessions, so a user who wants silent review sets it once. Slideshow auto-advance respects the same setting.

**Video specifics.** Arrowing away stops playback and releases the item; recycle 2–3 `AVPlayer` instances rather than allocating per clip. Log correction uses the same composition object as the grid, so a clip looks identical in thumbnail, viewer and canvas. Unplayable codecs (ProRes RAW, R3D, BRAW) show the poster frame plus an explicit "preview not available" state with `Open With…` offered.

**Slideshow mode** is the same viewer with auto-advance: configurable interval for stills, and for video either "advance after N seconds" or "play the clip to the end, then advance". `Space` pauses the slideshow. Ken Burns and transitions are explicitly out of scope — this is a review tool, not a presentation tool.

**Rating does not auto-advance by default** (decided). Rating stays on the current item; the user moves with arrows. A preference enables rate-and-advance for fast culling passes — the Photo Mechanic / FastRawViewer workflow — but the conservative default avoids surprising anyone who expects the frame to stay put after pressing a number.

**The grid takes the same `0`–`5`, on the whole selection** (2026-11-05), written in one transaction, with the tile answering at once ahead of the fetch that confirms it. Tiles show the rating in the marks pill: a star and its count, or the reject mark. There is no undo yet. *(Changed 2026-11-10: a grid rating key is one ⌘Z step, `LibraryModel.setRating(_:forSelection:)`; a rating set in the viewer still has none.)*

**Performance targets:** any item shows *something* within 50 ms (thumbnail tier is always cached); a preloaded neighbour reaches loupe quality within 100 ms; sustained arrow-key holding never blocks the UI or queues stale work.

---

## Immich overlay (Stage A, built 2026-10-10)

The user's long-term home for files, ratings, tags and albums is a self-hosted **Immich** (v3.x, a mixed library: phone uploads under `<mediaRoot>/upload/`, plus external libraries on NAS folders). Mirume stays the fast review tool and gains a **read-only overlay**; nothing in this stage writes to the server, and the write inventory above is unchanged — the mirror lives in `library.sqlite`. *(Amended 2026-10-12, with the user's approval: album management, below, now writes album rows and membership on the server — on explicit commands only. The overlay itself still never writes, and the local byte-write inventory is unchanged.)*

**What it does.** The user configures a server, an API key (Keychain), **Immich's media folder** and any **external libraries** (each a *path mapping* with a `kind`: one `mediaRoot` per account, e.g. `/data` ↔ `/Volumes/NAS/immich`, then `external` rows for import paths). The app never mounts anything itself. A sync (launch, every 15 min, or on demand) mirrors assets, EXIF, ratings and albums into `immich_*` tables and joins them to scanned files by path. Three things then happen for every file Immich knows:
1. **Pass B is skipped.** The scan asks an `ExternalMetadataProvider` before opening a file; a hit is stored as an ordinary `file_metadata` row (`origin = immich`) and `filesNeedingMetadata` no longer lists the file. No flag, no second code path. Cost: Tier-0 log detection at scan time is skipped for those clips too; the viewer's on-demand detection still runs.
2. **Grid thumbnails come from Immich's 1440 px preview** (`<mediaRoot>/thumbs/<owner>/xx/yy/<assetId>_preview.jpeg`, under the `mediaRoot` mapping; only the extension is discovered, once per account), ~150 KB instead of a RAW's embedded preview or a clip's `moov` parse. Only when no log interpretation is stored for the file; loupe and full tiers always read the original.
3. **Albums are a sidebar scope** (own, then shared with a role badge), resolved from the mirror to the member files on this Mac through the existing `collectionMembers` predicate. The list and counts survive the server and the mount being away.

**Immich's folders, and whose files are shown (2026-10-10).** Verified against Immich's docs and `storage.core.ts`/`search.service.ts`: the media root (`UPLOAD_LOCATION`) holds `upload/<userID>/xx/yy/` (storage template off, the default) or `library/<storageLabel‖userID>/` (template on), and `thumbs/<ownerID>/` for every asset, external ones included; an external library is owned by exactly one user and indexed in place. The app reads the server's media root and the account's own folder(s) off its own internal assets' `originalPath`, and the user may pick the local root or its `upload/` folder. **"Add to Mirume" adds only the account's own folder(s)**, never all of `upload/`; other users' photos the account can see — partners in its timeline (the default search scope) and albums shared with it (mirrored from `albumIds` searches, the one way to reach them) — are added **file by file**, one source per owner (`ScanCoordinator.ingest(selection:in:)`), nothing else of theirs read. Roots that are Immich's are recorded in `immich_source`; a file under one of the **media folder's** roots is shown only if the mirror knows it as `timeline` or `archive` and not trashed (external libraries are exempt: everything in one of the account's is its own, and a wrong mapping must not hide an archive). That is what keeps **Locked Folder** files out: the server never reports them, so "unknown" must mean "hidden". Archived files are shown, badged, with an "Immich" row in the inspector. External libraries are proposed only when the account owns them.

**Verified against Immich source (`main` @ 2685234, 3.3.0-rc.0)** and to be re-checked on the real server with `swift run immichprobe`: search uses `POST /api/search/metadata` (new filter shape, `size ≤ 1000`, offset cursor; legacy flat body as fallback), `rating` is on `exifInfo`, tags are not in search results, album contents come from `albumIds.any`, originals under `upload/` are UUID-named (so `originalPath` from the API is the only way to locate them), previews are derivable from the asset id. Admin-only: the storage template and `GET /api/libraries`.

**Settled for later stages (not built):** ratings/tags/description write-back via `PATCH /api/assets/{id}` with an outbox keyed by content hash; the card importer and Move (designed 2026-11-04, see "Card importer and Move"; this replaces the earlier card→SSD→NAS staging and its cleanup). New files still reach Immich by **SMB copy into an external-library folder plus `POST /libraries/{id}/scan`**, not API upload. Collections stay local working sets.

**Album management (built 2026-10-12, amends the "albums are Immich's; one-way publish is the only bridge" line above).** Mirume creates, renames and deletes albums, and adds or removes the grid selection, through five endpoints: `POST /api/albums`, `PATCH /api/albums/{id}`, `DELETE /api/albums/{id}` (owner only; the container is deleted, never a member) and `PUT`/`DELETE /api/albums/{id}/assets` — both with body `{"ids": […]}` (v3 renamed `assetIds`→`ids`) and both answering 200 with per-asset rows (`duplicate`/`not_found` → "nothing to do", `no_permission` → reported). Key permissions: `album.create`, `album.update`, `album.delete`, `albumAsset.create`, `albumAsset.delete`, plus `asset.share` for photos that are not the account's. These five plus the publish scan/stack requests are, until the bin below is built, the only things this app writes on the server — never a photo's bytes. A successful write converges the mirror through an albums-only delta sync (`ImmichMirror.syncAlbums()`: the write bumped exactly what the changed-album check compares). The endpoints carry the same *not verified against a server* flag as `scanLibrary`/`createStack`; `immichprobe --album-write-probe` is the real-server check. *(Amended 2026-10-12, with the user's approval: the sidebar now carries two album sections — the library's own `Albums`, always present, above `Immich Albums` — and the grid's menu items carry the Immich qualifier (`Add to Immich Album`), the unqualified titles belonging to the local ones.)*

**Immich's folders are Immich's (2026-10-12, with the user's approval).** A configured account is reflected, not curated: every root recorded in `immich_source` — the media folder and its per-user subfolders, and external libraries — is always in the sidebar and offers **no removal there**. Both `Remove from Project` and `Remove from Library…` are absent from its context menu, not greyed (the same rule as a viewer's album row); `Show in Finder` and `Relink Folder…` stay, because a mount that moved is a local fact, not an Immich setting. Taking an Immich folder out of the library is Immich-settings territory, full stop. The same line splits the folder-*write* side: any folder-level write affordance — the delivery importer's naming presets and layout being the eventual one — applies to **external libraries only**, where the user's own layout decisions live; subfolders there may be renamed and reorganized. The media root's tree (`upload/<user>/…`, UUID-named by the server) is laid out by Immich and is never written into, renamed or restructured by this app in any way.

**The bin, and the only delete there is (settled 2026-10-12, built 2026-10-12 — still carrying the *not verified against a server* flag until the probe runs).** Mirume never hard-deletes on the server: `force: true` is never sent, and `POST /api/trash/empty` is never sent. The one delete this app performs is `DELETE /api/assets` with body `{"ids": […]}` and **no `force`** — a soft-delete to the server's bin — and `POST /api/trash/restore/assets` with the same body (answering `{"count": N}`) undoes it. Both are explicit commands, like album management, and carry the same *not verified against a server* flag until an `immichprobe` probe checks them on a real server. One server setting can break the promise: with trash disabled in the admin settings, `DELETE /assets` is **permanent**, so the command reads the server's trash setting first and is absent when trash is off. The sidebar gains a **Bin** scope at its foot — its own section, below the albums, so it cannot be read as one of them — listing trashed assets from the mirror (`is_trashed` is already mirrored), with `Restore` on its selection. Open verification point: whether trashing an asset bumps the field the asset delta sync cursors on — if it does not, the bin needs its own delta, the way album writes converge through `syncAlbums()`. The grid's menu offers `Move to Bin` beside the album commands for files the mirror knows are the account's own; local `Remove from Library` on an Immich-managed file is still available but self-heals away (the next scan re-adds the file). A command's own convergence is local write-through (`setImmichAssetsTrashed`), so it costs no extra round trip — the periodic delta is the safety net for whatever it missed, and the bin's count and scope answer immediately after each command.

**The bin's UI (settled 2026-10-12, built 2026-10-12; moved to the sidebar's foot 2026-10-12, with the user's approval).** The `Bin` row is the sidebar's last row, in its own section below Immich Albums and Cameras rather than inside the albums section — inside, it read as one more album. It is shown whenever an account is configured, **even at count 0** — a photo moved to the bin vanishes from every other scope, so the row is the one thing that explains where it went; a bin that appears only when full is a hidden reason the grid is short. Selecting it scopes the grid to trashed assets the mirror knows, the only scope in which trashed files appear. Their cells carry no trash badge, deliberately: a badge that appears only inside the one scope where everything has it says nothing, and the bin's scope is what carries the meaning. `Move to Bin…` lives in the grid's Immich menu beside the album commands, on explicit command, with a confirmation that names the count ("Move 3 photos to the Immich bin?") and notes that the server empties its bin after its retention period. It is offered only for files the account may delete — its own photos, the `asset.delete`/`asset.share` line the album commands already walk — and absent otherwise, never greyed. Trash and restore are server commands, not local undo: they work like album membership changes (banner, then mirror convergence), and `Restore` in the bin is the explicit inverse. There is no `Empty Bin` in this app, ever — emptying is the hard delete and belongs to Immich's own UI alone.

## Virtual copies (built 2026-10-11)

A **virtual copy** is a second version of a file that exists only in `library.sqlite`, following the Lightroom model: no bytes are duplicated and nothing is written beside the media (invariant 1). It is the unit future editing attaches to, so one file can carry several independent versions. Decided with the user:

- **Global, not per project.** One `virtual_copy` row per copy, cascading from `file`. A copy appears wherever its original does, in every project, because it is user work and that belongs in the library (see *Project save*).
- **What a copy owns:** its own rating, note, collection membership and LOG interpretation, plus an `edit_recipe` column reserved for editing (NULL = unedited). Everything about the bytes (location, metadata, thumbnails, identity, relink) is the file's.
- **Identity:** `AssetID` in Core = `FileID` + optional `VirtualCopyID`. The grid, selection, viewer, notes and ratings speak `AssetID`; anything file-level reads `.fileID`. An original encodes exactly as a `FileID`, so saved selections, scroll anchors and pinned panes from older documents still decode.
- **Grid:** each copy is its own tile directly after its original (`UNION ALL` of originals and copies, ordered as one with `copy_number` last), badged with its number. Each half is filtered on its own terms: a starred copy of an unrated original matches "≥ 3 stars". Measured on a 100k-file library: no change in fetch time (0.27 s). Copies never join a RAW+JPEG pair; copying a pair copies its RAW.
- **Ratings stay in the DB.** A sidecar can describe only one version, and it describes the original's. Copies never reach `.xmp`, and invariant 3 is unaffected.
- **LOG:** a copy made from a version with a hand-chosen interpretation takes a snapshot of it and is independent from then on. Otherwise it follows its file (detection and camera overrides included) until the user gives it its own answer. "Use the Original's Setting" goes back.
- **Collections** (project document v3): `collection_member` gains `copy_id` (`''` for the original), so a collection can hold a copy without its original. Immich albums stay file-level and include a file's copies.
- **Removal:** `Remove from Library` on a copy deletes only the copy row. On an original it removes the file and its copies. Both are undoable in one step.

## Develop: non-destructive editing (designed 2026-10-11)

Capture One–class editing for stills and video, as display-time GPU work: a recipe in `library.sqlite` (originals: `file_edit`; copies: `virtual_copy.edit_recipe`) compiled by `MirumeDevelop` into a Core Image graph, rendered live into a Metal view over the viewer. Originals stay byte-identical. The inspector gains an Info / Edit pill. Exports, `crs:` develop settings in the opt-in sidecar, and Immich renders stacked with their original extend the write inventory when they are built. **Full design, SDK research, decisions and the Phase 0 measurements: `docs/DEVELOP.md`.**

## The bins (designed and built 2026-11-08, with the user; not yet tried in the app)

**Delete or Backspace, in the grid on the selection and in the viewer on the frame, sends photos to a bin after one confirmation** ("Move 3 photos to the Bin?"). Nothing moves on disk at that point.
- **The Immich bin** takes what the account owns in Immich, as `Move to Immich Bin…` always did: the server's soft-delete, emptied by the server after its retention period, never by this app.
- **Mirume's bin** takes everything else from a library folder: a row in `file_bin` (v15), and the file stays where it is. A binned file leaves every scope but the bin's, and every badge. `Put Back` and ⌘Z bring it back with all its data.
- **Refused:** files on a card (nothing is deleted from a card, ever) and files in Immich's media folder that are not the account's. A virtual copy goes on its own, as `Remove from Library` takes it; a RAW+JPEG pair goes as one photo, both files.
- **The sidebar's foot** carries `Bin` (always) and `Immich Bin` (with an account). In `Bin`, Delete and the context menu's `Move to Trash…`, and the row's `Empty Bin…`, are the one way a file leaves its folder: to the macOS Trash, with its `IMG_1.RW2.xmp`, and `IMG_1.xmp` once nothing left in the folder shares the name. The library forgets the files; ⌘Z moves them back from the Trash and into the Bin. A disk without a Trash (many SMB shares) or one not connected keeps the file in the Bin and says so; there is no fallback to deleting. Each file is checked against the disk right before it goes (`BinTrash`, 2026-11-09), since a binned row is only a remembered path: it stays in the Bin if the disk now mounted there is not the one it was binned on, if that disk is a camera card, if the path is under a known card or one of Immich's media roots, or if a folder above it holds Immich's `.immich` marker — which still names the server's files after the account is removed here, or when a broader source was added around the media root. The Trash's undo entries have their own allowance of three, apart from edits, so slider drags cannot push one out.
- `Remove from Library…` (⌘⌫ and the context menu) is unchanged: rows only, files untouched.

## Card importer and Move (designed 2026-11-04; step 1, card detection and the sidebar row, built and confirmed by the user on a real card; reworked 2026-11-08 to browse-only cards with eject and read-on-mount, built, not yet tried on a real card; step 2, import with verify and carry-over, built and covered by tests but not yet tried with a real card; steps 3 and 4 not built)

Settled with the user. Built next, ahead of Immich ratings write-back, which it does not depend on.

**The flow.** Insert a card → it appears in the sidebar and is read at once → clicking it shows its files in the grid, and the grid becomes the importer. There is no import window and nothing opens by itself. Rate and edit there as anywhere else, eject, re-insert and carry on, then import some or all of it to any folder. The model is Apple Photos' and Lightroom's import: **a card is browsed, and only an import's copies join the library** (the user, 2026-11-08).

**Cards.**
- A card is anything that mounts as a volume with a camera layout (`DCIM` at the root, plus known video layouts): a card reader, or a camera in mass-storage mode.
- **Every mount reads the card**, including the cards in the slot at launch and a card that comes back after being ejected, because a card that returns has usually been shooting. The read runs beside any NAS scan, not behind it, and is never remembered to resume at launch. Clicking the row reads it again. (Before 2026-11-08 a card was read only when its row's selection changed, so clicking a row that was still selected from before the eject read nothing, and new shots stayed invisible.)
- A card's files live in `library.sqlite` under a root of their own with a card marker, so ratings, edits, thumbnails and identity need no second path. **That root is never part of a project**: the card's grid lifts project membership, while the sidebar's badges keep counting the project. All Media and the camera rows leave cards out. Card roots that joined a project before 2026-11-08 are taken out of it when it opens; their library rows stay.
- **The sidebar lists the cards in the slot, one flat row each**, with the number of files not yet imported and an eject button (also in the context menu). Ejecting is never forced and waits for an import from that card; a card another app holds open stays put and says which app. **An ejected or pulled card leaves no row**, and if it was on screen the grid goes back to All Media.
- **Nothing is ever written to a card.** Ratings and edits live in `library.sqlite`. Both sidecar writers need a card gate like `SidecarGate`. There is no delete-from-card option, ever.
- Check on real cards: identity across re-insert on exFAT and FAT32, whether a reformatted card reusing `IMG_0001` is treated as new, and mtime round-trips on FAT.
- *Perhaps later:* cameras over PTP through `ImageCaptureCore`. They do not mount as a volume, so this is a second source behind the same grid.

**Import.**
- Destination: a library folder, a new folder, or any folder on any disk or the NAS. Refused: a card, and Immich's media root. Working away from the NAS is just importing to a local folder; there is no staging stage.
- Capture One–class options: folder and naming presets, applied to the copy only. The folder scheme is one of four fixed choices (none, by day, by year and day, by year, month and day) or the user's own pattern (`/` starts a folder; `{year}` `2026`, `{month}` `11`, and `{day}`, which is always the whole date, `2026-11-05`; other text is kept). A pattern can never leave the chosen folder: `..`, a leading `/` and leading dots come off, and characters exFAT and SMB refuse are replaced. The bar states the scheme as an example path.
- A finished run posts a system notification, and a clean one leaves no bar behind. A run with problems also keeps its bar until it is closed. A run the user stopped or one refused on the spot only uses the bar. With notifications off, a clean run's bar hides itself after ten seconds.
- On a card, already imported tiles are dimmed and keep their checkmark, so what is left to import can be seen at a glance.
- *Eject after import* (a checkbox in the bar, remembered) ejects the card after a clean run only.
- Each file is written to a temp file, renamed exclusively, keeps its mtime (sorting depends on it), and is read back and compared in full before it counts as imported. An interrupted import resumes. A destination outside the library becomes a source.
- Companion files travel with their photo: an existing `.xmp`, RAW+JPG pairs, and a clip's sidecar files.
- Everything the library says about the card file carries over to the copy: ratings, edits, virtual copies, tags, notes. The card row stays, and already-imported files are marked by fingerprint before anything is copied.
- Copying into an external Immich library then asks the server to scan it.

**Move (the one exception to invariant 1).** An explicit command with a confirmation naming the count and destination. The sidebar still rejects drops onto source rows, so a stray drag cannot move anything.
- Allowed from any library folder, including non-Immich folders and Immich external libraries. **Never from or into Immich's media root** (`immich_source.kind = 'mediaRoot'`: uploads and per-user folders), and **never from a card**, where it would amount to delete-from-card. Those files do not offer the command.
- Order: copy, verify in full as above, re-point the same `file` row in one transaction so all its data stays with it, then send the old file and its companions to the Trash. **Never a permanent delete.** A failure before the re-point changes nothing.
- **To check:** many SMB shares have no Trash. If trashing fails, the old file stays and the user is told the copy is safe and the old file needs deleting by hand. The app does not fall back to deleting it. The leftover must not come back as a second library entry unnoticed.
- **Immich external libraries:** Immich identifies these by path, so a moved photo probably becomes a new asset there, losing its albums and other server-side data. Not verified against a server. The confirmation says so, and the move ends with a library scan. Also check how the local row's link to its Immich asset survives a move.

**Moves made in Finder.** Best effort, noticed at the next scan of a library folder. Today only a move within one disk is recognised, plus whole folders through Relink; a move to another disk or the NAS arrives as a new file without its data, because local rows usually have no fingerprint and copies are deliberately kept apart. Three changes:
1. **Fingerprint on import**, reusing the read made for verification.
2. **Fingerprint local files in the background** at opportunistic priority. A moved file's old row cannot be fingerprinted afterwards, so it has to happen beforehand. Measure the cost first.
3. **Two matching changes in the identity matcher and reconciliation.** An unknown file on a volume with persistent IDs goes to the hash when its name and size match a row that is gone (`copyToASecondVolumeIsANewFile` still holds while the original is present). And when a row is marked missing and exactly one present file shares its fingerprint, the data moves to that file unless it has its own ratings or edits. Two present copies stay two files.

A disk that is unplugged is offline, not gone, so its handover waits until the disk returns.

**Build order.** Card detection and the sidebar row; import with verify and carry-over; fingerprints and the matcher changes; Move.

**Tests.** The invariant test is not weakened. Add: an import leaves the card fixture byte-identical with unchanged mtimes; a move changes only the named files; Move and Import refuse a card and the media root as appropriate; sidecar writers refuse a card; the Finder cases above, in both orders of copy and delete.

## Import sessions and the two ways to add (built 2026-12-04, not yet tried in the app)

**Every way in offers both.** Photos and folders come in one of two ways, named the same everywhere (`AddMode`, `UI/AddMedia.swift`):
- **Import Session** (`tray.and.arrow.down`): browsed like a card in the slot, then copied into the library by an import.
- **Add in Place** (`folder.badge.plus`): joins the library where it is, as a source of the project — what dropping a folder always did. Folders and single files alike: a dropped file registers its folder as a root that walks only the names dropped (`DroppedRoot.selection`).

Where: a Finder drag over a window's panes shows two large zones over the whole content column, Import Session on the left and Add in Place on the right; the half under the pointer lights up and letting go there is the choice (`FinderDropOverlay`; tab and image drags of our own are routed first and never see it). File ▸ Add to Import Session… (⇧⌘I) and Add in Place… (⌘O); the sidebar's + is a menu of the same two; the empty grid has both buttons; the Open panel carries the two as a segmented switch. The sidebar list as a whole still adds in place (Sources live there), and the import session's own row takes drops into the session. A project or style file in a drop opens the way Open With sends it. Dock drops and Open With stay Add in Place: there is no moment to ask.

**The session is a card in all but the slot.** One per app, shared by every window (`ImportSessionService`). Its row sits with the cards in the sidebar's Import section, with the count not yet imported and a clear button where a card has its eject. Clicking it shows its files in the grid with the card's importer underneath — destination, folder and naming presets, already-imported tiles dimmed, the window's progress bar, copy and verify, carry-over — the same `CardImporter`, reading from every folder of the session (`CardImporter.Request(session:)`).
- **What it is:** a list of what was dropped (`ImportSessionEntry`, kept in the app's preferences so a relaunch keeps it), plus the library rows a scan registered for it. Outside every project like a card: its files join a project only as an import's copies. Delete and the bins refuse it, as on a card.
- **Adding appends.** Nothing is held twice: a file or folder inside a folder already in the session is already in it, and is not scanned as a root of its own (that would make each file a second row); a folder holding entries already in the session takes their place; a folder dropped again is read again for new shots (`ImportSessionPlan`).
- **Imported** means the bytes are in the library *outside* the session — two copies of a shot dropped from two folders both still wait (`filesAlreadyImported`). Fingerprints are read after each drop, about 192 KiB a file, as for a card.
- **Import** groups frames per folder, so `IMG_0001` from two folders is two photos (`IMG_0001`, `IMG_0001-2` at the destination), each copied from its own folder. A folder whose disk is not connected is skipped and named; with none reachable nothing starts.
- **Refused destinations:** everything a card import refuses, plus any folder the session reads from — copies landing there would join the session and turn its folder into a project source. A card import is refused there too.
- **Clearing** forgets the list. No file is touched and nothing is ejected; the library rows stay, as an ejected card's do, and the copies an import made stay in the library and the project.
- **Writes nothing new:** library rows and fingerprints in `library.sqlite`, the list in preferences, and an import's copies under the existing "Imported copies" rule.

Not built: a session per window or several named sessions; Open With asking which way.

### Adding single files in place (decided with the user 2026-12-16)

Add in Place never copies. A dropped file joins the library where it is, the same as a dropped folder. Until 2026-12-16 the Rust app instead opened the Copy & Import sheet for any dropped file outside the library's roots; that was a gap in the port, not a design.

- **The root is the file's own folder, never a shared ancestor.** `/bla/blu/image1.jpg` and `/bla/blublu/image2.jpg` make two roots, `/bla/blu` and `/bla/blublu`, not one at `/bla`. A shared ancestor can be the home folder or `/`, or not exist at all when the files are on two disks. Later drops would move it, which rewrites every stored `(root, relative path)` under it. It would also fence a wide area off from export and Move targets (they refuse folders the library reads) for a handful of files. Location identity needs the root to be a folder: a root that *was* the file would rebuild its path as `image1.jpg/image1.jpg`.
- **A partial root reads only the names it was given.** The root keeps a list of paths relative to it (`root_selection` in `library.sqlite`). No rows means the whole folder, which is every root that existed before. Every scan of a partial root, including Rescan Folder, lists only the folders that hold its names and keeps only those names. A selected path that is a folder is walked whole. Three clips dragged off a 4,000-file card make one root naming three files, and the card is never walked.
- **Later drops add names, never move the root.** A file dropped from a folder that is already a partial root adds its name to that root's list. One dropped from a subfolder of it adds the relative path (`sub/x.jpg`). A file inside a whole-folder root is already in the library: that root is rescanned and the file selected.
- **Dropping the folder itself makes it whole.** Its list is cleared and the folder is read in full. A folder dropped from inside a partial root joins that root's list as a folder entry.
- **Dropping a parent folder makes the partial roots inside it whole.** They stay roots of their own, as whole-folder roots inside an added folder already do (the parent's listing skips them), so no file changes root and no relative path is rewritten. Each child is cleared so its siblings, now meant to be in the library, are read.
- **Sidebar:** two or more roots in the same parent folder are shown together under that folder's name, as a heading only: it is not a root, cannot be selected, and its row reads nothing. A partial root's hover text says it holds only the files added from that folder. Its menu offers **Include Whole Folder**, which clears the list and rescans.
- **Missing:** a named file that is gone is marked missing like any other, but only after a complete listing of its folder, so an unreachable folder never marks anything missing.
- **Not carried yet:** the list lives in `library.sqlite` only. A `.mirume` project document and the team folder record the root's path, so a library rebuilt from either reads that folder whole. Carrying the list in both is open work.

## Team sync: several people, one set of pictures (designed and built 2026-12-12, with the user; not yet tried with two Macs on the NAS)

Several people work on the same pictures on the NAS — never the same review at the same time. **Every Mac keeps its own `library.sqlite`**; ratings, colour labels, notes, user tags, edits (and the LUTs they name), virtual copies, snapshots, the bin, albums, groups, smart albums, styles, log answers and export folders travel through a per-device journal in a `.mirume-team` folder on the share. A shared library file was ruled out (SQLite's WAL cannot work across hosts; see "Never place a DB on the NAS"), and so was a JSON sidecar per picture (a new file type beside originals, a stat per file to notice changes, whole-file last-writer-wins).

- **No file is written by two devices.** Each device appends immutable segments to its own journal directory and reads the others' past a cursor; no locks, nothing SMB can corrupt.
- **No absolute path in the journal.** A file is a team root plus an NFC, `/`-separated path inside it, with SMB's private-use characters mapped back; where a root lives is each device's own fact (placed by anchor beside the team folder, by the Immich path mapping, or by asking once). The partial content hash finds renamed files. A cross-platform client reads and writes the same format.
- **Last writer wins per field**, ordered by a hybrid logical clock; rating and label are separate fields, each tag is its own, and **an edit merges per tool**, so two people in Develop on one picture keep both their work. A value is stamped with its own `updated_at` when it has one, never "now" for an old decision.
- **Reviews are advisory claims** with a heartbeat: Start Review on a folder, a badge and a band for colleagues, Take Over on purpose.
- **SQLite triggers mark every change** to a shared table in the same transaction, whoever makes it; a converter turns the marks into operations each pass. Colleagues' changes are applied without echo; operations for files not here wait in `team_parked`.
- **One writer per develop sidecar**: the Mac with the newest change to that picture's edit. A colleague with the same picture open in Develop is shown in the edit panel — a hint, not a lock.

**Full design, wire format and what is not built: `docs/TEAM-SYNC.md`.**

---

# Implementation Plan

## Project structure

```
mirume/
├── Mirume.xcodeproj            (macOS app target + ThumbnailXPC target)
├── Mirume/
│   ├── App/                         MirumeApp.swift, AppDelegate (window tabs), Settings scenes
│   ├── Model/                       Asset, AssetIdentity, Project, Collection, CanvasItem (@Observable + GRDB records)
│   ├── Database/                    LibraryDatabase (global, DatabasePool), ProjectDocument (.mirume, DatabaseQueue), ThumbStore (thumbs.sqlite), migrations
│   ├── Ingest/                      FolderScanner (Pass A), MetadataReader (Pass B: EXIF prefix reader, AVAsset dates), per-volume scheduler  [identity matcher + relink live in Database/]
│   ├── Thumbnails/                  ThumbnailService (tiering, queue, cancellation), XPC client, cache eviction
│   ├── Media/                       LogDetector, LogConversion (CIColorKernel + LUT loader), PlayerFactory (composition wiring), RAW renderer
│   ├── UI/
│   │   ├── Grid/                    NSCollectionView representable, cells (NSHostingConfiguration), pinch zoom, prefetch
│   │   ├── Canvas/                  NSScrollView+CALayer infinite canvas, spatial index, LOD engine
│   │   ├── Viewer/                  single image/video viewer (tab-openable), loupe
│   │   ├── Sidebar/                 All Media / sources / collections scope list (projects are documents, not sidebar rows)
│   │   └── Components/              glass chrome, inspector bucket pane, Open-With menu
│   ├── Integration/                 ResolveBridge (Studio scripting), drag-out providers
│   └── Resources/                   Localizable.xcstrings (en base + de), LUTs/
├── ThumbnailXPC/                    crash-isolated ImageIO/QL decoding service
└── MirumeTests/
```

SPM dependencies: **GRDB.swift 7.11.x**, optionally **flocked/AdvancedCollectionTableView**, **Sparkle** (later, for updates).

## Milestones (each independently runnable/testable)

### M1 — Skeleton + ingest core (the foundation everything rests on)
- Xcode project (macOS 26 SDK, Swift 6 strict concurrency, `defaultIsolation: MainActor`), en+de String Catalogs, no sandbox, hardened runtime.
- Global library DB + schema (GRDB, DatabasePool/WAL) + identity model; thumbs.sqlite.
- FolderScanner Pass A (AsyncStream over enumerator, batched), Pass B (bounded-prefix EXIF + AV dates, bounded TaskGroup, network throttling), identity matcher.
- Empty-canvas window with drop target ("drag folders here"), files/folders accepted, subfolders recursive.
- CLI-style debug harness or unit tests against a fixture folder to validate scan ordering + dates.

### M2 — Grid + thumbnails (the app becomes usable)
- NSCollectionView grid (diffable, prefetching, NSHostingConfiguration cells), sorted by capture date (FS fallback), streaming re-sort as Pass B lands.
- ThumbnailXPC service + ThumbnailService with per-type strategy, two-tier cache (blobs + sharded loupe files), viewport-driven Pass C, cancellation.
- Configurable cell badges (filename, EXIF date, rating), pinch zoom tiers, scroll-position preservation.
- RAW+JPEG pairing: group by basename+directory, JPEG as display proxy, badge "R+J", toggle to treat separately.
- Rating keys (0–5, reject), stored in DB; XMP sidecar READ on scan.

### M3 — Viewer + video + LOG
- Full-screen viewer + slideshow per **Full-screen viewer, slideshow & keyboard navigation** above: three-stage progressive display, direction-biased neighbour preloading, hold-to-repeat debounce, full key map (←/→ navigate media even during playback; J/K/L and ,/. for video), rating and bucket keys, Esc returns the grid to the current item.
- AVPlayer playback with LogDetector + analytic log→709 composition per **LOG video** section above: tiered detection (Tier 0 in Pass B, Tier 1 Sony XML, Tier 2 histogram on the poster frame), confidence-gated auto-apply, per-clip and per-camera overrides persisted in the global DB, `.cube` override folder. Curve constants from vendor specs with anchor-point unit tests. Thumbnail cache key includes colour interpretation. HDR handled by the system.
- Video thumbnails + hover filmstrip scrub; unsupported-codec badges; network-too-slow state.

### M4 — Projects, collections, tabs
- `.mirume` project documents per **Project save & instant restore** above: continuous transactional save (no dirty state), autosaved untitled sessions, **materialized membership** (resolved ordered file identities, not just roots) so reopen renders from local data with zero network; state restoration on launch.
- Background reconciliation with per-directory mtime/entry-count skip; **volume-mount check before reconciling** so an offline NAS badges as offline instead of producing false missing-file alarms; full offline browsability (thumbnails, dates, ratings, collections, canvas).
- Missing-file detection + relink flow (auto silent relink via identity, then "locate folder" bulk relink by relative path + filename + size).
- Sidebar per **Sidebar & information architecture** above: All Media / Sources (expandable subfolder tree from DB, per-level disclosure with expansion persisted across launches, grouped shared parents, the sidebar search field) / Cameras (progressive from Pass B) / Collections; union-within-section, intersect-across-section scoping; scope+filter chip row above the grid; source rows are not drop targets.
- Toolbar filter bar (rating, media type, filename search) persisting across scope changes, always reflected in the chip row.
- Collections (buckets); grid‖bucket split view (inspector or NSSplitView) with drag&drop between panes; native window tabs (⌘T) for viewers/buckets.
- "Open With" menu; drag-out to Finder/Resolve (URL Transferable + ProxyRepresentation).

### M5 — Infinite canvas
- NSScrollView magnification canvas, CALayer items, spatial index + culling + LOD, gesture-frozen decode.
- Arrange images/videos freely; poster frames + max 2–4 live players; canvas state persisted per project/collection.

### M6 — Polish + integrations
- Liquid Glass pass (GlassEffectContainer chrome, backgroundExtensionEffect under sidebar, scrollEdgeEffectStyle, ToolbarSpacers).
- XMP sidecar WRITE (off/on-change/on-demand preference); cache-eviction settings UI ("thumbnails older than / not viewed since").
- Resolve "Send to Resolve" (Studio detection + bundled script); Sparkle; notarized Developer ID build.

## Early prototypes / risk burn-down (do during M1)
1. **NAS stat/enumeration throughput** measurement on the real NAS (`fs_usage`/`nettop`) — if slow, cache directory listings keyed on dir mtime.
2. **Verify volumeUUID/docID on SMB mounts** — headers suggest nil → partial content hash becomes sole cross-session identity on NAS.
3. **ImageIO prefix-read size** per camera format (how many KB until EXIF parses) — calibrates Pass B.
4. One **Apple Log + one S-Log3 clip** through detection + analytic kernel to validate the color path end-to-end.

## Verification
- Unit tests: identity matcher (rename/move/copy scenarios), EXIF date+timezone parsing fixtures per camera format, RAW+JPEG pairing, XMP read/write round-trip preserving foreign properties.
- **Invariant test (must exist from M1 and run in CI):** hash every file in the fixture tree, run a full session against it — scan, generate thumbnails, rate, view and play log clips, drag out, save and reopen a project — then re-hash. **Every source file must be byte-identical with an unchanged mtime.** With sidecar writing enabled, the only permitted difference is the appearance of new `.xmp` files. This is the mechanical guard on invariants 1–3.
- **Log colour tests (per supported profile):** curve math against the vendor's published 18% mid-grey and 90% diffuse-white code values; full analytic conversion compared against the official vendor `.cube` on a reference frame within a stated ΔE tolerance; a Rec.709 clip must be classified as *not* log (false-positive guard); changing a camera's profile invalidates and regenerates that camera's cached thumbnails.
- Integration: fixture media folder (small samples of CR3/ARW/NEF/RAF/DNG/HEIC/JPEG/MOV/MP4 incl. one log clip) scanned end-to-end; assert ordering, dates, pair grouping.
- Manual: drop a real 10k-file NAS folder → grid populated <5s, dates correct, UI never blocks; scroll fast (no stutter, decode cancellation works); kill ThumbnailXPC mid-run (app survives); open project after moving a folder (relink flow).
- Performance gates: Pass A <5s for 10k local / <30s NAS; **project reopen paints a 10k-item grid in <500 ms with zero network reads** (assert via a network-activity check, not just wall clock); scrolling 60fps+; memory flat during full-library scroll.
- Offline test (must pass before M4 ships): open a 10k-item project with the NAS unmounted — grid fully renders, thumbnails/dates/ratings/collections/canvas all work, source badged offline, **zero files marked missing**, no relink prompt; full-res preview and playback show an explicit offline state.
- Reconciliation test: reopen after (a) no changes — touches only directory mtimes, no file reads; (b) 50 files added to one subfolder — only those 50 enter Pass B/C; (c) a folder renamed — silent identity relink, no user prompt.

## Risks
- ImageIO crash-on-malformed → mitigated by XPC isolation (non-negotiable).
- SMB identity keys nil → content-hash path must be solid before projects ship (M4 depends on it).
- Log detection is heuristic → the per-camera override is a feature, not an apology; ship it in M3.
- Xcode 27 `@State` macro is source-breaking → keep views idiomatic (no init-assigned @State).
