# Handoff: building the app target

Written at `c8b26ca` when there was no app; updated at `988782d`. **The app now exists and runs** — build order steps 1–6 below are done (step 4 was still marked next until 2026-11-10, long after it was built). The rest of this document still stands as the brief for what comes next.

`PLAN.md` remains the authoritative design document — read the section covering whatever you are building. `CLAUDE.md` carries invariants, module ownership and conventions. This file covers only what the app target needs.

---

## 1. Where things stand

| Layer | Target | State |
|---|---|---|
| Shared vocabulary | `MirumeCore` | Done. IDs, `ObservedFile`, `FileResolution`, `CaptureDate`, `MediaKind`, `Rating`, `LogProfile`/`LogConfidence`, `ColorInterpretationID`, `ContentKey` |
| Scanning | `MirumeIngest` | Done. Pass A walkers, Pass B header reads, per-volume scheduler, content hashing, `scanbench` CLI |
| Persistence | `MirumeDB` | Done. Identity matcher, grid read path, thumbnail store, project documents |
| Thumbnails | `MirumeMedia` | **Partial** — `ImageThumbnailer`, `VideoThumbnailer`, `CoreImageStillRenderer` (full-res RAW via `CIRAWFilter`), `XMPSidecar`; no XPC decode service |
| LOG | `MirumeMedia` | Done. Curves, gamuts, `.cube` loading, the correction object, tiered detection |
| Wiring | `MirumeCoordinator` | Done. `ScanCoordinator.ingest([URL])` end to end |
| **App / UI** | `App/Mirume` | **Partial.** Shell, drop + ingest with live progress, `NSCollectionView` grid, sidebar scoping (All Media / Cards / Sources / Albums / Immich Albums / Cameras / Bin and Immich Bin — §4), projects (New, Open, Open Recent, Save As, and the sidebar's project switcher), toolbar filters and the chip row, full-screen viewer, log correction in both grid and viewer, metadata/EXIF inspector in both. No canvas yet. The library window is AppKit since 2026-10-14 — split view, native toolbar, split-item accessories (§4a). Liquid Glass pass done 2026-10-14 (§4); app icon is the bit that remains |

### Not built anywhere yet
- Canvas, collections (the per-project buckets; the library-wide local Albums are built), tabs. (Projects UI was on this line until 2026-11-10: the File menu's project commands and the sidebar's switcher exist; a start window does not.)
- The app icon: an Icon Composer `.icon` (the shipped one is a legacy PNG `.appiconset`; only `.icon` gets the light/dark/tinted/clear glass variants). Needs the user's artwork — not code.
- The sidebar's Collections section.
- ~~RAW full-resolution rendering via `CIRAWFilter`~~ and ~~XMP sidecar reading and writing~~ are built (2026-11-10 check: `MirumeMedia/CoreImageStillRenderer.swift`, `MirumeDevelop/DevelopSource.swift`, `MirumeMedia/XMPSidecar.swift`).
- The crash-isolating XPC decode service (`PLAN.md` requires it; `ImageThumbnailer` currently runs in-process).
- A LUT-folder affordance. (The metadata inspector now names a clip's log profile and where the answer came from; the badge menu is still the only place to *change* it.)

---

## 2. How the app target is built

SwiftPM cannot produce a proper `.app` bundle, so the app is an **Xcode project consuming this package as a local SwiftPM dependency**. It lives in `App/`, outside `Sources/`, so `swift build` and `swift test` are untouched and neither peer ever sees it.

The `.xcodeproj` is **generated, not committed** — a pbxproj is the worst possible file to merge and three sessions share this worktree. The spec is `App/project.yml`:

```sh
scripts/build-app.sh                 # xcodegen + Release and Debug, both signed
```

**Always build both.** Release lands at `build/Mirume.app`, Debug at `build/Debug/Mirume.app`. Debug has its own bundle identifier (`wtf.laux.Mirume.debug`) and so its own preferences domain, and shows as "Mirume Debug" — the two never share a setting. They do share the library in Application Support unless Debug is given `MIRUME_LIBRARY_DIR`.

Settled there: macOS 27 deployment (was 26 until 2026-10-11), Swift 6 language mode, `SWIFT_STRICT_CONCURRENCY=complete`, and `SWIFT_DEFAULT_ACTOR_ISOLATION=MainActor` — which really does reach the compiler as `-default-isolation=MainActor`; check the compile command, not the build settings, if you ever doubt it. `SWIFT_APPROACHABLE_CONCURRENCY=YES` also turns on `NonisolatedNonsendingByDefault`, so a `nonisolated async` function runs on its *caller's* actor: decode and I/O must be marked **`@concurrent`** to actually leave the actor. Non-sandboxed, hardened runtime, EN + DE `Localizable.xcstrings`.

`MemberImportVisibility` is on, so a file using a type's members needs that type's *defining* module imported, not merely a re-exporting one. Expect `import GRDB` where you iterate `observeItems`, and `import MirumeCoordinator` where you read `Progress`.

`GridItem` collides with SwiftUI's layout type. The app aliases it once, in `Model/Asset.swift`, and calls it `Asset` throughout.

---

## 3. API surface to build against

Verified signatures as of `c8b26ca`.

### Opening the library
```swift
let location = DatabaseLocation(directory: …)   // .applicationSupport helper exists
try location.prepare()                           // refuses non-local volumes, loudly
let library = try LibraryDatabase(location: location)
```

### Ingesting dropped folders
```swift
let coordinator = ScanCoordinator(library: library, scheduler: sharedScheduler)
for await event in await coordinator.ingest(droppedURLs) {
    // .rootRegistered(RootID, URL) | .progress(Progress) | .issue(ScanIssue) | .finished(Progress)
}
```
`Progress` has `discovered, companions, new, existing, changed, moved, hashed, metadataRead, metadataFailed, issues`, plus `needsWork`. **Report `new`/`existing`, not `discovered`** — `discovered` includes sidecars.

**Root identity is handled — do not re-solve it.** `FolderScanner` mints a fresh `RootID` per scan, but `registerRoot` is idempotent on `(volumeID, path)` and returns the existing identity for a known location, with paths canonicalised first (`/Trip`, `/Trip/` and `…/CamA/../Trip` are one root). Passing an existing `id` with a new path *moves* that root instead of minting another, which is what makes relink work. `rootID(forPath:volumeID:)` exists if you want to check without registering.

`resolveRootID` is genuinely optional as of `e7fe708`, and was not before: the coordinator used to hand `registerRoot` the scanner's fresh ID and discard the answer, so on any *second* scan of a folder it wrote files against an ID that had no root row and every batch failed identity matching. It now takes the returned identity, and `.rootRegistered` yields that canonical ID — the one to scope a sidebar row with. The seam remains only for relink, where the point is to decide identity before registering.

### Driving the grid
```swift
library.observeItems(query)       // AsyncValueObservation<[GridItem]> — live
try await library.items(query)    // one-shot; this is the sub-500ms reopen path
try await library.itemCount(query)
try await library.counts(for: query)                  // ScopeCounts, for sidebar badges
try await library.folderTree(forRoot: id, filter:)    // FolderNode; no filesystem access
```

`GridQuery = (scope: GridScope, filter: GridFilter, sort: GridSort)`.
- `GridScope`: `roots`, `folders`, `cameraModels`, `includesUnknownCamera`, `projectMembership: Set<FileID>?`, `collectionMembers: Set<FileID>?`. `.all` is the default. **Union within a facet, intersect across facets.**
- `GridFilter`: `rating`, `kinds`, `filenameSearch`, `missing`. `.none` is the default. **An empty `kinds` set means no items, not "unfiltered"** — same rule as `collectionMembers`: empty is an answer, not the absence of one.
- `GridFilter.missing`: `.included` (default — a missing file stays in the grid, badged), `.excluded`, `.only`. `.only` is the sidebar's "Missing files" row and the relink flow; it composes with the rest of the scope, so "the missing files in this folder" is a real query.
- `GridSort`: `.captureDate(ascending:)` default, `.filename`, `.size`.

`GridItem` carries `id, url, filename, kind, size, captureDate, cameraMake, cameraModel, rating, pixelWidth/Height, orientation, durationSeconds, isMissing, thumbnailSource, pairKey`. It has everything a cell needs — no second trip.

- `captureDate.isProvisional == true` means Pass B has not landed and this is a filesystem-date fallback. Ordering refines as metadata arrives; **do not** re-sort in the view.
- `pairKey` groups RAW+JPEG (lowercased directory + basename). Grouping is a **view** concern; the query returns both members.
- Filter out `kind.isDisplayable == false` if the query does not already — sidecars have rows.

### The sidebar's Sources section
```swift
try await library.sources()             // [LibrarySource], oldest first
library.observeSources()                // AsyncValueObservation<[LibrarySource]> — live
try await library.markRootScanned(id)   // only for a scan that enumerated the whole root
```

`LibrarySource` carries `id: RootID, url, displayName, volume: SourceVolume, addedAt, lastScannedAt, fileCount, missingCount`; `SourceVolume` carries `id, mountPoint, name, isLocal`.

- **No mount state on the row**, for the same reason the `volume` table has no `is_mounted` column: it goes stale the moment the NAS is unplugged. `source.isOffline(mountedVolumes:)` joins the row against what the caller has just established.
- `missingCount` is **meaningless while the volume is unmounted** — badge `offline` there and show no count, or an unplugged NAS reads as data loss.
- `fileCount` is the root's unfiltered total (photo/RAW/video, missing included). The number that has to agree with the grid under an active filter is `counts(for:).byRoot`.
- `lastScannedAt` is stamped only by a *complete* scan of a *mounted* volume — `reconcile(_:volumeState:)` does it, or `markRootScanned` for a caller that scans without reconciling. Nil until then.
- Roots with no files yet are included: a dropped folder is a source before its first batch lands.

### Log gamma, stored once
```swift
try await library.logAssessments(for: ids)          // [FileID: LogAssessment] — bulk, for a grid page
try await library.logAssessment(for: id)
try await library.recordLogAssessment(_:for:)       // automatic detection; never beats a user choice
try await library.setLogAssessment(_:for:)          // the user's own choice; always wins
try await library.clearLogAssessment(for:)          // back to the camera override, else detection

try await library.cameraLogOverrides()              // [String: LogProfile?] — the display-path read
try await library.cameraLogOverride(forCameraModel:) // CameraLogOverride?, for an inspector
try await library.setCameraLogOverride(profile:cameraModel:cameraMake:)
try await library.clearCameraLogOverride(forCameraModel:)
```

`LogAssessment` is `.log(LogDetection)` or `.notLog(origin:confidence:)`.

- **An absent key means nobody has looked; `.notLog` means somebody has.** Read before detecting and ordinary footage is examined once in the life of the library rather than once per launch — which on a NAS is a sidecar read or a poster-frame decode per clip.
- **"Looked, could not tell" is deliberately not storable.** An inconclusive answer is not worth freezing: the poster frame may have failed because the volume was away, and a later tier deserves the chance to answer. Store conclusions, re-run non-answers.
- **A clip with its own `userPerClip` answer is immune to a later camera-wide choice** — correctly, since the clip is the more specific statement, but *invisibly*, which is the confusing half. Mark it in the UI from `assessment.origin` and offer `clearLogAssessment(for:)`. It has to be a delete, not an overwrite: writing a non-user assessment returns the clip to automatic only if detection has something storable to say, and an inconclusive pass would leave the stale user row in place.
- A nil `profile` on a camera override means "this body is **not** log" — an answer. No row at all is the absence, and `clearCameraLogOverride` is how you get back to it.
- **Metadata carries no gamma.** `storeMetadata` neither reads nor writes a detection: Pass B produces *evidence* (transfer function, primaries, bit depth, make/model) and every conclusion drawn from it is policy with one implementation, in `LogDetector`. Sony, Panasonic and Canon all tag log footage with a Rec.709 transfer, so a tag lookup concluding "not log" would mark real log footage as ordinary at high confidence and stop anything ever looking again. Conclusions reach the library through `recordLogAssessment(_:for:)` only.

### Thumbnails
```swift
let key = ThumbnailKey(fileID:tier:colorInterpretationID:)   // .none for stills
let request = ThumbnailRequest(key: key, source: item.thumbnailSource)
store.fetch([request])                     // [ThumbnailKey: ThumbnailEntry]; never returns superseded bytes
store.store(payload, for: key, source:pixelWidth:pixelHeight:format:schemaVersion:)
```
On a miss, generate with `ImageThumbnailer().thumbnail(for:kind:tier:)` or `VideoThumbnailer().thumbnail(for:tier:videoComposition:)`, then store.

**The app owns `store.flushAccessLog()`** — every ~30 s and on shutdown. Access times buffer in memory; without the flush the LRU has nothing to sort on and eviction cannot work.

`ThumbnailKey` includes `colorInterpretationID`, so changing a clip's or a camera's profile changes the key and the old tiles become unreachable on their own — they age out of the LRU with no action needed. `discardEntries(forFiles:supersededBy:)` reclaims them immediately instead, which is worth calling for a per-camera correction where one click supersedes hundreds of clips. It returns the file-backed paths to unlink, same contract as the eviction passes.

### Log correction
```swift
let outcome = await LogDetector().detect(clip: url)      // .log(LogDetection) | .notLog | .unknown
let refined = LogDetector().refine(outcome, with: LumaFlatness.measure(posterFrame))

let correction = LogCorrection.correction(for: profile, luts: LUTLibrary())   // LUT wins over analytic
let composition = try await correction?.videoComposition(for: asset)          // player and thumbnailer
let corrected = correction?.apply(to: ciImage)                                // stills, canvas
correction?.interpretation                                                    // the ThumbnailKey token
```

- **`notLog` is an answer.** A Sony XML saying `rec709` outranks every heuristic; correcting footage that was already 709 looks crushed and is worse than doing nothing.
- **Confidence decides the UI, not the maths.** High corrects silently (Apple's tag, Sony's XML, a vendor atom); medium corrects with a badge; low is offered, never imposed. `outcome.appliesAutomatically` is the one to branch on.
- **Two profiles have no analytic path and say so.** DJI never published D-Log M, and Apple Log 2's gamut is not pinned down by its white paper. `profile.analyticSupport` returns `.requiresLUT(reason)` for both, and `LogCorrection.correction` returns nil unless the user has dropped the vendor's `.cube` into `~/Library/Application Support/Mirume/LUTs`. Guessing the constants is the one thing PLAN.md rules out.
- **A LUT always beats the analytic path**, for every profile — it carries the vendor's display rendering, which an inverse curve does not have.
- Curve constants are vendor-published and pinned by `LogCurveTests` to independent reference values at black, 18% grey and 100% white. **Do not adjust them by eye.** The presentation parameters that *may* be tuned live in `LogToRec709.DisplayRendering` and nowhere else.
- The cube is 64³, chosen by measurement: worst interpolation error 0.035 at 33, 0.011 at 64, at the shoulder knee. The table is in `colorCubeData`'s doc comment.

### Projects
```swift
let doc = try ProjectDocument(contentsOf: url)          // opens or creates
doc.isReadOnly / doc.blockedBy / doc.isOnNetworkVolume  // advisory lock; another Mac may hold it
try await doc.refreshLock() / releaseLock()
let restored = try await library.restore(doc)           // RestoredProject: items, viewState, roots,
                                                        // collections, selectedCollectionMembers,
                                                        // workspace, blockedBy
try await library.materializeMembership(for: doc, sort:)   // after a scan
```
`Workspace` is `[Tab]` plus an active index; `Tab` is `.single(Pane)` or `.split(leading:trailing:ratio:)`; `Pane` has `kind` (`.scope` / `.item(FileID)`), its own `ProjectViewState`, and a `ViewMode` (one type for both collections and panes — canvas is a display mode of a scope). `Workspace.resolved(membership:)` already enforces the rules: a pane pinned to a non-member is dropped, a split losing one side collapses to the survivor, and a workspace that resolves to nothing falls back to a single All Media pane. Do not re-implement those in the UI.

Roots, membership, collections, canvas layout, view state and workspace all have methods on `ProjectDocument`. Canvas has both `setCanvasLayout` (wholesale) and `moveCanvasItems` (incremental) — **use the incremental one for drags, and coalesce on drag end**, not per frame; every write is a durable fsync and projects may live on a NAS.

---

## 4. Design decisions the app must honour

Full reasoning is in `PLAN.md`; these are the ones that constrain UI code directly.

- **Grid must be `NSCollectionView`**, not `LazyVGrid`. LazyVGrid does not recycle views and stutters in the thousands. Use `NSCollectionViewPrefetching` (and **cancel** on the cancel callback — a wasted 2 MB read costs ~170 ms of NAS budget). *(Changed since this was written: the grid applies new contents with a plain `reloadData` under a scroll anchor, not a diffable data source — a snapshot for a sectioned library cost time in the square of its size, and was never animated; see `AssetGridController.reloadItems` and `docs/SHELL-PERF-HANDOVER.md`, "How the grid keeps its place now". Cells are plain layer-backed AppKit, `AssetCell`, not `NSHostingConfiguration`, which macOS's `NSCollectionViewItem` does not have.)*
- **Sidebar:** All Media / Cards (while one is mounted) / Sources (expandable subfolder tree, plus Missing Files when there are any) / Albums (the library's own, always present) / Immich Albums (with an account) / Cameras / Bin, with the Immich Bin beside it when an account is set up (`UI/SidebarView.swift`, `Model/SidebarRow.swift`). Collections are not built. Projects are not rows: the project switcher sits above the filter field (§4a). Sidebar sets *scope*; toolbar sets *filter*. Source rows **reject drops** — this is a viewer, not a file manager. A scope+filter chip row above the grid names every constraint so nothing is hidden without explanation; since 2026-11-06 it collapses when there is none (`LibraryModel.showsChipRow`), and the item count is the window's subtitle.
- **Inspector:** one panel, one piece of state (`LibraryModel.showsInspector`), shown as a trailing column beside the grid (the split's inspector item since the AppKit shell, §4a; it was a SwiftUI `.inspector` before) and as a floating trailing panel over the viewer. `I` toggles it in both; ⌘I is the menu equivalent, because a bare letter as a menu shortcut would be swallowed by the filename search field. The summary comes from the library; the full property dump is read from the file, once per file, 250 ms after the selection settles — a held arrow key must not leave a trail of network reads. `MetadataReader` caches by file state.
- **Viewer:** `←`/`→` move between media **always, including during video playback**; `J`/`K`/`L` and `,`/`.` handle video. Autoplay **with sound**, but only once navigation settles — holding the arrow key must start nothing. `M` mutes, persisted. Rating does **not** auto-advance by default. `Esc` returns the grid to the item you ended on. Three-stage progressive display; direction-biased neighbour preloading.
- **Offline is not missing.** Check volume mount state before reconciling. An unmounted NAS badges as offline; it must never mark files missing or prompt to relink. The grid stays fully browsable from local data.
- **Liquid Glass:** done 2026-10-14, except the app icon. The grid window's titlebar stays opaque in grid mode — `titlebarAppearsTransparent` disables the scroll edge effect, and the grid wants the effect; the controller goes transparent and back with the viewer (`applyViewerChrome`), which is chrome's old job. The chip row has no fill. The grid's `NSScrollView` insets from the safe area, which is also what the edge-effect pocket is sized from — since the shell, the chip band's height *is* the pane's safe area (§4a), where `additionalSafeAreaInsets.top` used to fake it at a measured overlay height; `safeAreaBar` does not reach an embedded `NSScrollView`. The bottom bars keep `.bar`, because the bottom pocket does not draw for it. The toolbar is AppKit's own since the shell (§4a) — the `ToolbarSpacer` groupings were the SwiftUI bar's. Viewer: custom glass in `GlassEffectContainer(spacing: 0)` — corner pair, panel foot. The panel stays `.thickMaterial` on purpose: colour-neutral while judging a grade. ChromeButton stays hand-made glass — `.buttonStyle(.glass)` measured 50×30 minimum against our 32×28. `backgroundExtensionEffect` is deliberately not used for the grid: it would mirror thumbnails under the sidebar. Open: an Icon Composer `.icon` app icon (needs the user's artwork).
- **Invariants** (also in `CLAUDE.md`): never modify/move/rename/delete source media; log correction is display-only; ratings go to new `.xmp` sidecars only, never embedded. A CI test hashes a fixture tree before and after a scan — do not weaken it.

---

## 4a. The library window is AppKit (2026-10-14)

`docs/APPKIT-SHELL-PLAN.md` records why. In one sentence: every SwiftUI toolbar item is a hosted view, only native `NSToolbarItem`s have Finder's press-and-drag, and a native toolbar cannot ride a SwiftUI scene window — so AppKit owns the window the way Finder owns its, and the SwiftUI views stay, hosted in the panes.

- **The window.** `App/LibraryWindowController.swift`: one controller, built by `AppDelegate` at launch and on dock reopen. `.fullSizeContentView`, `toolbarStyle = .unified`, `contentMinSize` 880×560, `tabbingMode = .disallowed`, and `setFrameAutosaveName` in place of SwiftUI's frame restoration. Until `LaunchState.phase` is `.ready` it hosts the launch/unavailable view, then swaps the whole `contentViewController` to the split while the window is visible.
- **The split.** `LibrarySplitController` with sidebar (200/360 pt), content (non-collapsible, flexible) and inspector (240/460 pt, collapsible) items, each an `NSHostingController` with `sizingOptions = []`. Launch dividers are placed once by `placeInitialDividers`, one turn after the install. The inspector's collapsed state is bound both ways to `LibraryModel.showsInspector` — model→AppKit in the controller, AppKit→model on the split's resize notification, which carries the old rule that a collapse while the viewer is up is refused.
- **The window never refits to its panes — two levers, one per axis.** Measured with a call-stacking resize harness: the refit is `-[NSWindow _changeWindowFrameFromConstraintsIfNecessary]`, which re-solves on every layout invalidation (a pane toggle, a divider move) and drives the window to the split's fitting size — a 1100 pt window shrank by each hidden pane's width and never grew back, and neither `minSize` nor `contentMinSize` holds against it. `holdWindowFrame()` lowers the split view's edge constraints to `.dragThatCannotResizeWindow` (490: AppKit installs them at 749, which still refits — the `NSSplitViewController` header's own sentence names constraints as the grow/shrink lever); that is the width fix. Not `.defaultLow`: 250 ties with every item's default `holdingPriority`, and the tie went to the hold — the content pane kept its launch width while a resize left the rest of the window blank (2026-10-15). When the accessories gave the split an intrinsic height of its bands, that beat a below-stay-put fill and the split collapsed inside a full window — so the *vertical* fill constraints are re-raised to 999 while the horizontal half stays at 490. Two priorities, both harness-measured. **Third lever, both axes:** `contentViewController`'s setter resizes the window to the incoming view's frame — the launch host took a saved 1718×972 frame to the 880×560 minimum, the split view took it to 520×1 (the setter ignores the minimum) — so every content swap goes through `install(content:)`, which puts the frame back. **Fourth, the accessories' sizing:** an `NSHostingView`'s default `standardBounds` installs SwiftUI's *maximum* size as a constraint, and the chip row's is finite — the content pane was capped at the row's width, the split reached 840 of 1043 pt and sat at the trailing edge with both side panes at their maxima. `accessoryHost` makes every band's hosting view `.intrinsicContentSize` only (measured from the running Debug app with a layout dump, 2026-10-15). The initial 240/300 divider placement is `placeInitialDividers`, called from the install one turn later — gated in `viewDidLayout` it never ran, because the split's layouts all precede the install's wiring. The content pane absorbs every toggle; the user owns the window's size.
- **The toolbar is `LibraryToolbar`, stock AppKit items only.** The system's `.toggleSidebar`/`.toggleInspector` — AppKit substitutes its own items onto the bare identifiers, harness-verified: the actions reach `NSSplitViewController` down the responder chain and the panes collapse (sidebar toggle stays bare; it had no tooltip before). Two `NSTrackingSeparatorToolbarItem`s on the `init(identifier:splitView:dividerIndex:)` form — the split must be in the same window before the toolbar shows. A bordered Add Media. Rating/Type/Tags/Sort as `NSMenuToolbarItem`s, menus rebuilt in `menuNeedsUpdate` with checkmarks, actions indexing back into the same rule data via `tag`. Thumbnail size as an `NSSlider` writing `gridCellWidth`. Filename search as the system `NSSearchToolbarItem`, carrying the 200 ms debounce, the trim-then-nil apply and the model→field sync exactly as the SwiftUI field had them. **Every filter rule is one implementation, `UI/FilterBarRules.swift`, shared with the chip row** — the toolbar menus and the chips cannot disagree about any-tag semantics, "No tags yet", or the kinds. Seven tooltips, all from the catalog: Add Media, the four filter menus and the inspector toggle via `NSToolbarItem.toolTip` (the inspector's says Show or Hide, following the panel), and Thumbnail Size on the `NSSlider` itself; the sidebar toggle and the search field have none. The whole toolbar leaves with the viewer (`toolbar?.isVisible`, chrome's old job) and returns on close. **Icons only** (`displayMode = .iconOnly`; the window's default resolved to icon and label, a caption under every button). **Placement, harness-measured:** a flexible space before `.toggleSidebar` puts it at the sidebar's trailing edge (alone in its section it sat mid-sidebar; with the sidebar collapsed it still sits by the traffic lights), and `.toggleInspector` comes last, after `.inspectorTrackingSeparator` and a flexible space, so it holds the window's top-trailing corner in both inspector states — where the viewer's own toggle stands. **⌘F** is `FindCommand` (Edit ▸ Find…) → `LibraryToolbar.beginFilenameSearch()` → `NSSearchToolbarItem.beginSearchInteraction()`: SwiftUI's default menu has no Find item, so nothing answered ⌘F once `.searchable` was gone.
- **The chip row, the banner, the scan line and the sidebar's filter field are split-item accessories.** `UI/LibraryAccessoryBars.swift` carries the bottom roots. The chip row is the content item's top accessory; the result banner and the scan line are bottom accessories — banner added first, because the first-added bottom accessory stacks above — both with `automaticallyAppliesContentInsets = false` and their own `.bar`; the sidebar's "Filter folders" is an `NSSearchField` in a top accessory on the sidebar item (`SidebarSearchCoordinator` writes `model.sidebarSearch` per keystroke and tracks the model back). Above it, in the same accessory's vertical stack, sits the **project switcher** (`ProjectSwitcherCoordinator` in `UI/LibraryAccessoryBars.swift`, docs/PROJECTS-AND-ACCOUNT-PLAN.md Part 4): a pull-down `NSPopUpButton` titled with the open project and listing the remembered ones, rebuilt in `menuNeedsUpdate` without a `stat` per entry. Visibility moves through the accessory's own animatable `isHidden`, 0.2 s, not a SwiftUI transition. **Their heights are the pane's real safe area**, so the grid's insets come from `scrollView.safeAreaInsets` directly (`AssetGridController.applyContentInsets`) — the `titlebarOverlap` measurement and the `additionalSafeAreaInsets` lever from cf68633 are deleted.
- **The phantom scroller strip is fixed at the shell.** `App/OverlayScrollerFix.swift`: a hosted SwiftUI List or ScrollView self-configures a `.legacy` scroller — a permanent full-height track at the pane's trailing edge. `NSView.assertOverlayScrollers` descends a hosting root and flips `.legacy` → `.overlay`; it is scoped to the three pane roots, never the whole window, so the grid's own `NSScrollView` — one we configure and never set to `.legacy` — is out of reach by construction. Re-asserted at install, one turn after every split-layout pass (never inside it), on the inspector's info/edit content swap, and on a bounded post-install timer that stops after two clean passes or six. **A `List`'s scroll view is never touched** — its document view is a table, and the walk skips it: SwiftUI puts `.legacy` back on a `ListCoreScrollView` during its next graph update and re-tiles from inside it, the clip width moves by the scroller's, the rows' cell hosts re-lay out re-entrantly and AttributeGraph aborts (the 2026-10-15 crash, reproduced frame for frame in a harness; a plain `ScrollView` keeps `.overlay` and never crashed). The sidebar's list gets its overlay scroller from `.scrollIndicators(.never)` instead, the one visibility SwiftUI itself configures as `.overlay` — at the cost of no indicator while scrolling.
- **The commands read `CommandSource`, not `@FocusedValue`.** `App/CommandSource.swift` holds the library/viewer/develop/export models at app level, fed by `LaunchState` before `.ready` publishes anything, and gates every item on `libraryWindowIsKey`, recomputed from the live key window — a sheet over the library keeps the commands enabled through `sheetParent`; Settings or the Activity window grey them out. The commands attach to the `Settings` scene, the one scene always present, because no SwiftUI scene needs to exist for the AppKit window to be key. The export model moved out of `ExportHost`'s `@State` into the source for the same reason the rest did.
- **Window-scoped models.** `App/LibraryWindowRoots.swift`: `LibraryWindowModels` (viewport, layer edit state) is created with the controller and injected into every hosting root, so the grid pane, the inspector and the viewer overlay read the same instances; the window-scoped sheets and dialogs hang off `ContentPaneRoot`, where the `WindowGroup` root used to carry them. The viewer is an `NSHostingView` above the split view while `viewer.isOpen`, and the old `WindowChrome` type is gone, its job ported into the controller (toolbar hidden, titlebar transparent, title hidden, traffic lights faded on `pointerIdle`).

---

## 5. Build order

1. ~~Xcode project + app shell, EN/DE String Catalogs, hardened runtime, `library.sqlite` opening on launch.~~ **Done.**
2. ~~Empty-canvas window with a folder/file drop target wired to `ScanCoordinator.ingest`, with live progress from `.progress` events.~~ **Done** — also `open -a Mirume <folder>` and Finder "Open With", relayed through `OpenRequests` because `application(_:open:)` fires before the first scene exists.
3. ~~`NSCollectionView` grid bound to `observeItems`, thumbnails via store-then-generate.~~ **Done.** Prefetch with real cancellation, 100 ms coalesced applies, scroll anchoring, layer-backed cells. (Built on a diffable data source; since replaced by `reloadData` under the scroll anchor — §4.)
4. ~~Sidebar scoping + chip row + toolbar filters.~~ **Done** — the sidebar sections in §4, the chip row and the AppKit toolbar in §4a. Cameras come from `counts(for:).byCameraModel` — with an empty selection that is the full model list.
5. ~~Viewer and keyboard navigation.~~ **Done** — three display stages, a 150 ms settle gate, direction-biased preloading, and the key map including `J`/`K`/`L`, `,`/`.` and `<`/`>` (§6); slideshow, `B` and `⌘↩` are not built.
6. ~~LOG detection and display-only Rec.709 correction.~~ **Done**, in `MirumeMedia` and wired into both the grid and the viewer, with detections and per-camera overrides persisted.
7. ~~Then: canvas, projects UI, collections, tabs, the Liquid Glass pass.~~ The Liquid Glass pass is **done** (§4), and so is the projects UI (File menu and the sidebar's switcher; no start window); remaining: canvas, collections, tabs.

As of 2026-11-10 this list is historic: steps 1–6 are done, and the work since (Develop, the Immich overlay, cards, bins) was planned in its own documents. What remains of it is step 7's canvas, collections and tabs, plus slideshow; nothing here is marked next.

### What the app already does, and where it lives

- `App/MirumeApp.swift`, `LaunchState` — opens the library once, and only there can it fail; `DatabaseLocation.prepare()` refusing a network volume is a state a user can actually reach.
- `Services/AppServices` — one `LibraryDatabase`, one `ThumbnailStore`, and **one `ScanScheduler` shared between scanning and thumbnails**. The budget belongs to the volume, not the feature: two schedulers would silently double a NAS's bandwidth-bound cap of 3. Owns `flushAccessLog()` on a 30 s tick plus a blocking flush at `applicationWillTerminate`.
- `Services/ThumbnailPipeline` — store-fetch, then generate on the volume's bandwidth queue, then store. `Services/ThumbnailProvider` — main-actor memory cache plus **refcounted demand**: a visible cell and the prefetcher are two demands on one task, and the read is cancelled when the last withdraws.
- `Services/VolumeRegistry` — traits cached per mount point, longest match wins. Probing per file would put a `stat` in front of every read on the volume we are trying not to hammer.
- `UI/Grid/` — the collection view, its controller, and the cell.
- `UI/SidebarView`, `UI/FilterBarRules`, `UI/ScopeChipRow` — scope, the one implementation of the filter rules (the toolbar menus and the chip row share it), and the row that keeps neither of them a secret. The chip row is the content pane's top accessory now (§4a).
- `Model/ViewerModel`, `UI/Viewer/` — full-screen review. Two display stages (cached grid tile, then the 3200 px loupe render), a 150 ms settle before anything expensive starts, and direction-biased neighbour preloading. **The settle gate is load-bearing twice over**: it keeps a held arrow key off the network, and it is the only thing stopping autoplay-with-sound from firing twenty overlapping audio starts.
- `Services/LogCorrectionService`, `MirumeMedia/Log/` — three layers of answer, cheapest first: a per-camera override held in memory, then the stored assessment, then detection. A `userPerClip` answer outranks the camera-wide one (the clip is the more specific statement); everything else the camera override wins. **The cache-key path never detects** — `storedInterpretation` reads only what the library already concluded, because a sidecar read in front of a cache hit would cost a network round trip per video cell. The *miss* path detects while it has the file open and stores the tile under whatever it concluded, so the grid converges on corrected tiles by generating them. The viewer resolves its treatment behind the settle gate, and the player reloads its item when a composition lands after the first frame. **The service is not the only writer**: Pass B carries a detection on `FileMetadata` and `storeMetadata` stores it, so a scan that read metadata drops the known-absent set and the decoded-tile cache for videos (`refreshLogInterpretations`). The tile cache is keyed by file alone — a cell needs its image in the same run-loop turn it is configured in — so a re-keying has to be announced, not detected. **A clip carrying its own `userPerClip` answer ignores a later camera-wide choice** — correctly, and invisibly unless said out loud, so the badge always shows for such a clip and its menu offers "use the camera's setting", which goes through `clearLogAssessment` (a delete, not an overwrite — see that method's doc comment for why nothing else expresses it).
- `Services/PreviewFileStore` — loupe renders as sharded files. `ThumbnailStore` indexes them and names the coldest on eviction but never touches the files; unlinking is the app's job, and `AppServices.trimPreviewCache` does it once at launch against an 8 GB budget.
- `ScanCoordinator` reconciles each root at `.rootFinished` and emits `.reconciled(ReconciliationReport)`. Its `probeVolume` seam exists because the two answers that decide whether files get marked — a volume with no persistent IDs, and a volume that goes away — cannot be produced on a test machine. **`isComplete` is the field to be careful with**: a walk that ended is not a walk that reached everything. An unreadable directory, a depth limit, a package root, unplaceable entries, or any file that resolved `.needsContentHash` all make it false — that last one because an unidentified file is a hole in the search, and reconciliation would read the hole as an absence and mark a file that never moved.

**A broken scan says so.** `IdentityMatcherError.unregisteredVolume`/`unregisteredRoot` mean a whole batch or root resolved to nothing, and folding them into `progress.issues` made that indistinguishable from skipping one sidecar — an empty grid, no error, and a counter nobody can interpret. The coordinator now emits `.failed(Failure)` separately from `.issue`, and the status bar shows a red row that does **not** auto-dismiss, with the technical message behind a Details disclosure (it names an API and a UUID: the right thing to copy into a bug report, the wrong thing to put in front of someone who dragged in a folder). Both halves are tested — a mismatched volume reports failures, an ordinary scan reports none.

Two more, both found by review rather than by running it: reconciliation is seeded at `.rootStarted`, not on the first resolved file, or a folder emptied to zero produces no batches and never reconciles — the maximal case of the feature skipping itself. And mount state is probed at the *volume's mount point*, never at the root folder: `VolumeProbe.traits` hardcodes `isMounted: true` and returns nil only for an unreachable path, so probing the root asks "is this folder there" and reports an unplugged drive for a folder the user renamed. The probe's `VolumeID` is compared too, since an unmount can leave an empty directory behind that resolves happily to the boot volume.

**Missing is not offline, anywhere in the UI.** `isMissing` means observed gone while the volume was mounted; a file on an unmounted volume is never marked missing and badges `offline` on its source row with no count beside it. The cell badge says MISSING. Getting these two words the wrong way round undoes the reason `reconcile` takes a `volumeState` at all.

Two counting rules the UI has to get right, both learned the hard way:
`counts(for:).byRoot` for a source badge, never `LibrarySource.fileCount`, or the badge and the grid disagree under a filter. And `counts(for:).unscoped` for the All Media row — `counts.total` is the whole query, so with a subfolder selected the All Media row would otherwise show the subfolder's number. (A second `itemCount` with `scope: .all` gets the same answer today and a *wrong* one inside a project, where All Media must stay within the project's membership; `unscoped` keeps it.)

`counts.missing` is counted with the missing filter itself neutralised, so the "Missing files" row still shows its count — and still offers the way back — after the user has hidden missing files. `counts.unscoped` clears `missing: .only` along with the scope facets (selecting the missing files is a *selection*, and All Media is the row that undoes it) but honours `missing: .excluded` (hiding them is a *filter*, and All Media must not re-admit what the toolbar hides). No second query is needed in either state.

---

## 6. Open items

- **The AppKit shell still owes the user its interactive check.** It is harness-verified, but with synthetic panes: the toolbar's press-and-drag and every item, the window holding its size across sidebar/inspector toggles when the real panes' minimums are in play, sheets and dialogs from the hosted roots, full screen with the viewer up, and a relaunch restoring the frame. The per-step checklists in `docs/APPKIT-SHELL-PLAN.md` are the record to work through. Two review flags remain as built for that check: the toolbar's display mode, and the overflow-chevron behaviour at narrow widths.

- **Superseded thumbnails are left to age out.** The interpretation is in the key, so they are already unreachable and nothing renders wrong meanwhile. `ThumbnailStore.discardEntries(forFiles:supersededBy:)` exists for the camera-wide case, where one click can supersede four hundred clips — reach for it if the wait ever proves annoying, rather than pre-emptively.
- ~~Tier 0 in Pass B.~~ **Done.** Pass B fills `ClipColorEvidence`, the Coordinator runs `LogDetector.evaluate` over it after `storeMetadata`, and conclusions — including negatives — go to `recordLogAssessment`. Sony's sidecar is read from the batch's own companion listing rather than probed for. **The rule the design rests on: evidence crosses module boundaries, conclusions do not.** Sony, Panasonic and Canon all tag log footage with a Rec.709 transfer function, so the cheap negative a scanner could draw for itself — "the tag says 709, therefore not log" — is wrong in the worst direction: stored at high confidence, nothing looks again, and the symptom is footage that merely looks flat, which nobody reports. `FileMetadata` carries no gamma for exactly this reason.
- **Three layers existing is not three layers wired.** Pass B produced evidence, Media had the rules, the DB stored conclusions — and for a while nothing called the middle one, with the suite green throughout. Nobody notices a feature that silently does nothing; the only reason it was found is that `mirume-b8` checked the call sites instead of believing three sessions who had each verified their own half. `ScanLogAssessmentTests` is the assertion that was missing.
- **A rule with two implementations has already forked, and writing it down does not prevent that.** `VideoColorEvidence` carried the right boundary in its own doc comment — "deliberately evidence, not a verdict; classifying it is the media layer's job" — and shipped a `hasSuspiciousColorMismatch` two lines below it that broke the rule anyway. The comment was read, by the person who wrote it, in the same file. What actually caught the divergence was holding the two implementations side by side and finding they disagreed: Ingest's accepted a 709 transfer only, `LogDetector`'s also accepted Rec.2020, and **`LogDetector`'s was the drifted one** — it would have flagged coherent 2020/2020 tagging as probable log, the same over-correction the confidence policy exists to prevent. The lesson is the single implementation, not the comment.
- **Tier 2 is built, tested, and wired to nothing.** `LumaFlatness.measure` and `LogDetector.refine` exist; no caller does. Wiring it is not a one-liner: the flatness of a *corrected* tile says nothing, so the poster frame has to be measured before the correction is applied, which means the video thumbnail path extracting a frame, measuring it, deciding, and only then applying the cube to that same frame — rather than re-extracting through an `AVVideoComposition` as it does now. PLAN calls Tier 2 free because that is the order it assumed.
- **Real camera clips are the missing test fixtures.** Synthetic files prove the maths and that the evidence is read off a real file; they cannot exercise the Sony XML sidecar, the DJI `udta` atom, or real-world `colr` tagging, which is where the risk actually lives. A few seconds per body, **plus one Rec.709 clip per body as the false-positive guard**. The same folder unblocks the measurement below, so it is one ask, not two.
- **Pass B's metadata load is unpriced.** Tier 0 needs `make`, `model` and the vendor atom strings, which cost an `asset.load(.metadata)` beyond the format description. We justified it by reasoning — one load on an already-open asset beats a network reopen per clip later — and reasoning is not a number. The `scanbench` run that would settle it has not happened: the tree it ran against held 458 PNGs and no clips, and the volume was cache-warm (47,000 files/s on a network share, with no interface moving more than 64 KB). A warm run is worse than none here, because it hides exactly the per-file round trips being priced. Needs clips, `sudo purge`, an unmount/remount, and `--no-warmup --repeat 1`. If it comes back expensive, the fallback is to fill `make`/`model` only and skip the full string sweep, which costs DJI's `udta` detection and nothing else.
- **The key map as built (checked against the code 2026-11-10).** `B`, `⌘↩` and slideshow are not wired; everything below is. Bare keys are handled in the views, never as menu shortcuts (a menu key equivalent would take the letter from every text field), and none of them acts while a text field has the keyboard.

  | Where | Keys |
  |---|---|
  | Viewer (`UI/Viewer/ViewerView.swift`, `handle`) | `←`/`→` previous/next, always; `⌘←`/`⌘→` and `,`/`.` skim the clip; `<`/`>` one frame; `J`/`K`/`L` shuttle back/pause/forward; `Space` play/pause a clip, next frame on a still; `↑` raise the rating one star (wrapping), `↓` the other rendition (RAW ↔ JPEG, log ↔ Rec.709); `⌥↑`/`⌥↓` previous/next capture day; `0`–`5` rate (`0` unrated), `X` reject, `U` unrated; `M` mute, or Show Mask on a still with a layer open; `I` inspector; `T` note; `Z` 100 % ↔ fit; `\` before/after; `Y` compare off → split → wipe; `E` clipping warning and `F` focus peaking (developed stills); `C` crop; `[`/`]` brush size while masking; arrows nudge a gradient being edited (⇧ for ten); `Return` applies keystone guides or ends an on-picture tool; `Esc` ends that tool, else closes the viewer; `Delete` moves the frame to the Bin, as in the grid (confirmed first); `⌘C` copies the file; `Tab` is swallowed |
  | Grid (`UI/Grid/AssetGridController.swift`, `onKeyDown` and the delete actions) | `Return` or `Space` opens the first selected item; `0`–`5` rate the whole selection (one ⌘Z), `X` rejects it and `U` unrates it (2026-11-30); `I` inspector; `T` note on a single selected item; `\` before/after on the selected edited tiles; `Delete`/`⌦` move the selection to the Bin (an Immich file to the Immich Bin; inside the Bin, to the Trash), confirmed first, via `binCommands.delete()` → `LibraryModel.requestDelete`; `⌘C` copies the files |
  | Menus (`App/MirumeApp.swift`, `App/CopyCommands.swift`, `App/CompareCommands.swift`, `UI/Develop/AdjustmentCommands.swift`, `Develop/Export/ExportHost.swift`) | `⌘N` New Project, `⇧⌘O` Open Project, `⌘O` Add Media, `⇧⌘S` Save As, `⌘E` Export; `⌘Z`/`⇧⌘Z` Undo/Redo (the field's own while typing); `⌥⌘C` Copy Path, `⌃⌥⌘C` Copy Filename; `⇧⌘C` Copy Adjustments, `⇧⌘V` Paste Adjustments, `⌥⇧⌘V` Paste Adjustments Selectively; `⌘'` Create Virtual Copy; `⌘⌫` Remove from Library; `⌘F` Find (off while the viewer is up); `⌘I` Show/Hide Info; `⌘Y` Compare; `⌥⌘0` Activity |
- **The grid's thumbnail task keeps the priority it was created with.** A tile promoted from prefetch to visible is not re-admitted at `.visibleThumbnail`; `VolumeWorkQueue.reprioritize` needs the ticket, which would have to be threaded back out of the pipeline. Worth doing once a viewport is deep enough for the queue to hold a backlog — measure before building it.
- **Pinch-to-zoom and per-tier thumbnails are not wired.** The grid renders one tier (512) scaled; the toolbar slider changes column count only.
- ~~App lifecycle owes the project document a heartbeat.~~ **Done** — `ProjectSession` refreshes every 60 s and `AppServices.shutdown()` releases the lock and flushes the last view state at quit. `ProjectDocument` no longer writes in `deinit`.
- `ImageThumbnailer` runs in-process. `PLAN.md` requires an XPC service, because Image I/O throws uncatchable C++ exceptions on malformed files and a corrupt card dump should not kill the app. Do this before shipping, not before demoing.
- Per-resource-key cost at enumeration scale is measured on SMB (`.fileIdentifierKey` is 10.8× — keep the conservative key set). Local APFS is free.

### Review of 2026-09-02 — what changed, what is still open

Five reviewers went over every target with speed, memory and NAS behaviour as the brief. What landed:

- **Scan pipeline (`ScanCoordinator`).** Identity resolution stays on the event loop; content hashing and Pass B run in a background task per batch, so the walk and the grid no longer wait behind a 1.25 MiB read per file on a NAS first drop. `.ingested` fires as soon as tiers 1–2 settle a file, and again when its hash does. A root reconciles only after its own batches finish. Pass B writes land in runs of 64 (`storeMetadata(_ batch:)`, `recordLogAssessments`), files whose hash read failed are named in an `.issue(.fileUnidentified)`, and `prioritizeMetadata(for:)` promotes the rows the grid is about to show (wired from the collection view's prefetch).
- **Database.** `observeItems`/`observeSources` use `trackingConstantRegion` — fetched on a reader, coalesced — instead of re-running the grid query inside the writer after every commit. Tier-1 hits write only the columns that changed (`updateChanges`), so a rescan of an unchanged folder no longer touches the grid's region at all. Project membership binds as one JSON array through `json_each` rather than one variable per member. `v3` drops two indexes the planner never used and adds a partial index on `missing_since`. `ThumbnailStore` awaits the pool instead of blocking its actor, caches statements, and runs three readers with a 4 MB cache. `itemIDs(_:)` exists for callers that only need identities.
- **Blocking I/O.** `VolumeWorkQueue.runBlocking` runs directory reads, header reads and hashing on a dispatch queue; the cooperative pool is no longer parked in `read(2)` nineteen deep during a NAS scan.
- **Media.** One `AVURLAsset` per video tile carries detection, the composition and the poster frame (was three `moov` parses, outside the queue, uncapped). The composition renders at the tile's size for thumbnails. The cube is handed to Core Image as one `NSData`, not re-bridged per frame. Inconclusive detections are remembered per session and file state; the Sony sidecar is probed only for Sony clips, one spelling. **The composition inherits the source's colour tags again** — the 709 tags made AVFoundation convert 2020/709-tagged log frames before the handler saw them (measured: a (0.80, 0.20, 0.20) patch arrived as (0.975, −0.19, 0.18)). Re-validate on the 10-bit HEVC clip that motivated the tags; the black frame it showed was the unsized document view, fixed separately.
- **App.** Completed thumbnail tasks release their bookkeeping (they retained every decoded tile ever prefetched-then-shown, outside the cache budget). The viewer resets stage and image per item, cancels the full render and warmed neighbours on close, starts the whole-file render only after a 700 ms dwell and, for non-RAW, only at 100 %. The playback controller is owned by `ViewerModel` (a `@State` initialiser allocated a player and leaked observers per arrow press). Visible cells reconfigure when an item's content changes without its identity changing. The chip row and scan bar inset the grid instead of covering it. The search field debounces and no longer strips spaces as you type. Sort, filter, sidebar selection, grid selection (≤ 64) and scroll anchor persist to the project's view state and are applied on open. A scan is bound to the project it started in. Files handed to the app at launch are routed after the project has opened. A `Save As…` copy is writable to the process that made it. The thumbnail schema purge runs at launch. Fifty strings that never reached the catalog now do, with German.

Still open, in rough priority order:

- **Provisional identity on volumes without persistent IDs.** Every file on a NAS first drop still enters the grid only after its hash (~46 ms each, three at a time — about 2.5 min for 10k files on the measured share). PLAN's 1–5 s target needs rows inserted on tiers 1–2 with the hash filled in afterwards, which means a merge path for a hash that later matches a missing row.
- **Per-directory change detection** (PLAN, "Reconciliation must be cheap") is not implemented anywhere; every reopen walks every directory.
- **Pass B header reads share the latency gate with enumeration** and can starve visible thumbnails on the bandwidth side; a byte-aware gate or a separate class with a lower network limit is the fix.
- ~~`counts(for:)` is still six scans per refresh; one pass with conditional aggregates would do.~~ Done 2026-10-16: one grouped pass per kind of version (`tallyFacets` → `FacetTally`, `LibraryDatabase+Grid.swift`).
- `ThumbnailStore.fetch` does not check `schema_version`; correctness rests on the launch purge (which now records its version only on success).
- `.generationIdentifierKey` is not in the SMB key set although measured present; needs one `scanbench` run at enumeration scale before adding.
- Tier 2 (luma flatness) remains built, tested and unwired. `ImageThumbnailer` still runs in-process (PLAN wants XPC).
- The output-side colour of the inherited-tag composition (Core Image rendering the handler's 709-tagged result into the source's colour space) was reasoned, not measured. A saturated-patch test on a 2020-tagged clip would settle it.
- `UndoRemovalCommand` claims ⌘Z from text fields (fixed: `UndoRedoCommands` hands Undo/Redo to the field while typing, 2026-11-10 check); a second `ingest` while one runs resets the progress bar; `VolumeRegistry` never re-probes, so the pipeline's offline guard cannot fire.

---

## 6a. The Immich overlay (Stage A, 2026-10-10)

Built across three sessions in one day; see PLAN.md "Immich overlay" for what it is and why. Where it lives:

| Piece | File | Notes |
|---|---|---|
| HTTP client, DTOs, path mapper, preview locator, sync planner | `Sources/MirumeImmich/` | Core-only target. `ImmichClient` is an actor; `searchAssets` falls back to the legacy flat body on 4xx or when EXIF is missing and remembers the choice (`usesLegacySearch`). `me()` gives the account's user id. |
| Mirror schema (v5, v6) and API | `Sources/MirumeDB/LibrarySchema.swift`, `LibraryDatabase+Immich.swift`, `Records/ImmichRecords.swift` | `immich_account`, `immich_path_mapping`, `immich_library`, `immich_asset`, `immich_album`, `immich_album_asset`; `file_metadata.origin` (0 scanned, 1 immich). v6: `immich_path_mapping.kind` (`mediaRoot`/`external`, legacy `…/upload` rows become the root), `immich_asset.visibility`, `immich_source` (which roots are Immich's; drives the grid's visibility rule). `storeMetadata(_:origin:)` never overwrites a valid scanned row with an Immich one. Query-plan test guards the album lookups. |
| Sync loop | `Sources/MirumeCoordinator/Immich/ImmichMirror.swift` | Assets by cursor (initial: everything; delta: `updatedAt ≥ last − 60 s`, trashed included so an asset can *become* trashed), albums re-read only when `updatedAt`/`assetCount`/`lastModifiedAssetTimestamp` moved, then `linkImmichAssets()`. |
| Pass B skip | `ExternalMetadataProvider.swift`, `Immich/ImmichMetadataProvider.swift`, `ScanCoordinator.provideMetadata` | One indexed DB lookup per batch, before Pass B requests are built. `Progress.metadataProvided` counts the skips. |
| Preview source | `Immich/ImmichPreviewResolver.swift`, `App/…/Services/ThumbnailPipeline.swift` (`previewSource`) | Uses the `mediaRoot` mapping's `thumbs/<owner>/…`; discovers only the extension, once per account, and retries a miss after 2 min. Grid tier only, and only with no stored log interpretation. |
| Account, mappings, sync, albums for the UI | `App/…/Services/ImmichService.swift`, `KeychainStore.swift` | One account in the UI, several in the schema. `ImmichLayout` (Immich target) reads the media root and own folder off `originalPath`. "Add to Mirume" relays own folders through `OpenRequests`, and other users' visible files through `OpenRequests.receive(selection:in:)`; `classifyRoot` marks new roots in `immich_source`. |
| Settings | `App/…/UI/ImmichSettingsView.swift`, `SettingsView.swift` (takes `LaunchState`) | Test Connection → `about()` + `me()`. Then **Immich Media Folder** (required first; root or `upload/`) and **External Libraries** (own only: admin key lists `libraries()` filtered by owner, otherwise the common folder of each own library's paths). |
| Sidebar + chip | `SidebarRow.immichAlbum`, `SidebarView.albumRow`, `ScopeChipRow`, `LibraryModel.resolveAlbumMembership` | Membership resolved asynchronously; the grid is empty, not unscoped, while it loads. |
| Probe | `Sources/immichprobe/main.swift` | `IMMICH_API_KEY=… swift run immichprobe --server https://host --limit 5`. Read-only. Run it before trusting the guesses above on a real server. |

Open items from this stage:
- **Album selection is not persisted in the project view state** (`ProjectViewState` would need an additive `selectedImmichAlbum`; DB target). Reopening a project lands on All Media.
- `immich_library` has a table but no API; "Find My External Libraries" reads libraries live instead.
- A partner's *external*-library files are not added (no folder of ours to hang them off); only their media-root files are.
- Tags are mirrored nowhere yet (not in search results; per-tag queries). A Tags facet is a later stage.
- A sync re-maps every asset's `local_path` only on a from-scratch sync; `saveMappings` triggers one, so a changed mapping costs a full re-read.
- Not yet verified on the real server: the new-shape search body placement of `size`/`cursor`/`withExif`, the preview format (jpeg vs webp), and the server-side media root prefix. `immichprobe` answers all three.

## 7. Working with the other two sessions

`mirume-d1` owns `MirumeDB`. `mirume-b8` owns `MirumeIngest` and `scanbench`. Reach them with `SendMessage`; `ListAgents` if the names have changed. Both have deep context on their layers and have caught several real bugs in mine — ask rather than working around a missing API.

**All three of us share one worktree.** Commit with:
```sh
git add <your paths> && git commit -m "..." -- <your paths>
```
`git add` picks up new files; the pathspec stops another agent's staged work being swept in. `git commit` alone commits whatever *anyone* has staged, and `git commit -- <paths>` alone silently omits untracked files. Both failure modes have already happened.

Before editing `MirumeCore`, tell both peers — a conformance or a renamed constant there breaks their builds (this has happened once).
