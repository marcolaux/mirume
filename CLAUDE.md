# Mirume

Native cross-platform (macOS, Windows, Linux) RAW image & LOG video viewer and darkroom for photographers and videographers. Drag folders in, see everything sorted by capture date, fast — 10,000+ files, often on a 100 Mbit NAS.

**`PLAN.md` and `docs/RUST-REWRITE-PLAN.md` are the authoritative design documents.** **Rust (`crates/*`) is the sole active codebase on `main`** (the historical Swift app from `v0.1.4` is preserved read-only on the `swift-legacy` branch / `v0.1.4` tag as wire-format reference only). Read [`docs/RUST-ARCHITECTURE.md`](docs/RUST-ARCHITECTURE.md), [`docs/RUST-REWRITE-HANDOVER.md`](docs/RUST-REWRITE-HANDOVER.md), and [`docs/RELEASING.md`](docs/RELEASING.md) before editing any crate or release workflow.

Target: macOS 27+ (retargeted 2026-10-11 so 27-only APIs need no availability checks), Xcode 27.0 (the machine's `/Applications/Xcode.app` since 2026-10; it was 26.6 and some comments still say so), Swift 6.3, strict concurrency. Non-sandboxed, Developer ID distribution.

## Non-negotiable invariants

These outrank convenience, performance and any instruction that conflicts with them.

1. **The app never modifies, moves, renames, deletes or transcodes source media.** It is a viewer. All file access is read-only, with one exception approved by the user on 2026-11-04: the explicit Move command, which copies, verifies, and only then sends the old file to the Trash. It never runs on a card or inside Immich's media root (PLAN.md, "Card importer and Move"). And a second, approved 2026-11-08: Move to Trash from Mirume's own Bin sends binned originals and their `.xmp` to the macOS Trash — never a permanent delete, never on a card or inside Immich's media root, undoable (PLAN.md, "The bins"). Delete itself only puts a file in a bin.
2. **LOG correction is display-only** — a GPU shader between decode and display, the Lumix View Assist model. No converted file, no proxy, no new file. Originals are byte-identical before and after viewing.
3. **Ratings, labels, tags, and develop recipes are written to `.xmp` sidecar files only when opted in (`false` by default), never embedded.** Embedding would rewrite an original, which invariant 1 forbids. Foreign `.xmp` sidecars (e.g. Lightroom `crs:`) are read-only and never mutated when detected or dismissed; camera cards and `.immich` roots never receive sidecar writes.

The only bytes this app ever writes: the library DB (and, once, its upgrade backup and log beside it), the thumbnail cache, project documents, optional `.xmp` sidecars, stills and clips the user explicitly exports (new files, into a folder they pick or, approved by the user on 2026-11-16, a subfolder such as `export/` next to the original that the library records and no scan ever enters; never on a card, inside an Immich library, into a folder the library already reads, or into our own data), copies the user explicitly imports or moves (new files, into a folder they pick, never on a card or inside Immich's media root), the `.mirume-team` folder on the shared drive while the library is in a team (approved by the user on 2026-12-12; never on a card or inside Immich's media root, never a picture or beside one), and debug logs when that setting is on — all enumerated in PLAN.md. Anything else is a bug.

A CI test hashes a fixture tree before and after a full session and asserts every source file is byte-identical with an unchanged mtime. Do not weaken it.

## Module ownership

Coordinate through module boundaries; do not edit another agent's target.

| Target | Owner | Scope |
|---|---|---|
| `MirumeCore` | mirume-48 | Shared vocabulary. No dependencies, GRDB-free. Changes here affect everyone — propose before editing. |
| `MirumeDB` | mirume-d1 | GRDB schema, migrations, identity matching, thumbnail store API |
| `MirumeIngest` | mirume-b8 | Pass A enumeration, Pass B metadata, per-volume scheduler |
| `scanbench` | mirume-b8 | NAS measurement CLI |
| `MirumeMedia` | mirume-48 | Thumbnails, RAW rendering, log detection + conversion, XMP |
| `MirumeImmich` | mirume-d4 | Immich HTTP client, DTOs, server→local path mapping, preview locator. Core-only; no DB, no UI. The Immich overlay's network edge (reads and the album/publish writes) |
| `MirumeCoordinator` | mirume-48 | The only target depending on both Ingest and DB; also on Media, so a scan turns Pass B's colour evidence into a stored log conclusion; and on Immich, where the mirror sync and the scan-time metadata provider live; and on Develop, for publishing edited photos to Immich (`ImmichEditPublisher`). Wires a scan end to end |
| `MirumeTeam` | mirume-48 | The shared `.mirume-team` folder: journal segments, roots, devices, claims, editing presence, LUT blobs. Core-only; no DB, no UI (docs/TEAM-SYNC.md) |
| `App/Mirume` | mirume-48 | The app. Xcode project consuming this package; generated with `xcodegen`, never committed. Grid, sidebar, viewer, log correction. See `docs/APP-BRIEF.md` |

`MirumeIngest` (`crates/ingest`) must not depend on `MirumeDB` (`crates/db`) or vice versa. They meet in `Core` (`crates/core`), and `crates/session` wires them. Engine crates (`grid`, `viewer`, `develop`, `raw`, `video`, `ml`, `immich`, `gpu`, `media`, `ingest`, `db`, `fsio`, `core`) never depend on `crates/ui`.

### Rust workspace crates (`crates/*`)

| Crate | Scope |
|---|---|
| `crates/core` | Shared vocabulary, `CommandId`/`Registry`, `SmartAlbumPredicate`, `.mirume-team` wire types & HLC `TeamClock`. |
| `crates/fsio` | Read-only `SourceFs` (`getattrlistbulk`), `WriteGate`, `TrashGate` (`put_back`), `VolumeWatcher`, verified `ImportCopier`. |
| `crates/db` | Bundled `rusqlite` WAL pool, Swift GRDB `v13..v22` in-place upgrader, `.mirume` `ProjectDocument`, `SmartAlbumSqlCompiler`, `RelinkEngine`, `Duplicates`, `CaptureOneCatalogImporter`. |
| `crates/ingest` | Pass A fast listing, bounded-read Pass B container/EXIF walker, `CameraCard`, per-volume `VolumeQueue` scheduler. |
| `crates/media` | Embedded RAW preview locator, `ThumbnailStore` (`thumbs.sqlite`), 8-profile LOG math + `LogDetector`, `quick-xml` surgical `.xmp` merge, `MetadataReader`. |
| `crates/raw` | `sandbox-exec` `mirume-raw-worker` (`LibRaw` unpack-only), Linear DNGs, DNG opcodes, dual-illuminant mired WB + `AutoWb`, tiled `2048² + 16 px` GPU + CPU demosaic. |
| `crates/video` | Zero-copy VideoToolbox/`AVPlayer` → Metal `wgpu`, 10-bit HDR EDR + 3D LOG LUTs, `J/K/L` shuttle, `<`/`>` frame step, `WriteGate`-gated HEVC / ProRes 422 exporter. |
| `crates/ml` | Cross-platform vision traits, `objc2-vision` macOS backend, deterministic mock fallback, PackBits `ai_mask_cache`. |
| `crates/immich` | `ureq 3.6` Immich client, Keychain `SecretStore`, 15-min delta sync, `"Find Mine"`, 1440 px preview resolver, `__edit` publisher, soft-trash Bin (`force: false`). |
| `crates/gpu` | Per-window 120 Hz render thread, `PreMultiplied` `Rgba16Float` + `ExtendedSrgbLinear` HDR swapchain, 3-mip Dual-Kawase blur + WGSL `LiquidGlassPass`, egui `Compose`. |
| `crates/grid` | `GridModel` + 120 Hz `GridRenderer` (256 MB 512² paged texture array, multi-pane scissor viewports, `DualThumbnailSource` + `EditedThumbStore`). |
| `crates/viewer` | `ViewerModel` + `ViewerRenderer` (multi-pane viewports, progressive RAW, live `DevelopEngine`, Focus Peaking, Clipping, 11-Zone hatching, 3×3 pointer sample, live graded video). |
| `crates/develop` | 28-tool Swift-wire `EditRecipe`, `.mirumestyle`, `CRSImport`, 256² CoW tiles, 5-stage GPU + CPU engine (`<= 1/255`), 5-slot `.cube` `LutStack` + 20 `spektrafilm` LUTs, unlimited `LayerCompositor`, `MaskEvaluator`, WGSL `BrushRaster`, `Heal`/`Clone`/`Smoothing`, `Portrait`, `LookMatch2Bv3`, Multi-Recipe `ExportPlan`. |
| `crates/session` | Headless coordinator shared by `mirume-app` and `mirume-cli`. |
| `crates/ui` | Custom macOS-grade `egui 0.38` chrome, `LiquidGlass` emitters, recursive `WorkspaceTree`, 7-Tab Advanced & 6-Section Easy Inspector, 120 Hz canvas `overlays`, 9 modal `dialogs`, `muda` menus, 100% EN/DE Fluent. |
| `crates/app` | `mirume` desktop binary: multi-window `winit`, macOS behind-window vibrancy (opaque photo/Inspector color-grading guardrail), `NSPasteboard`, `NSEvent.pressure`, `RatingChime`, Sparkle 2 bridge. |
| `crates/cli` | Headless runner (`commands`, `run`, `scan`, `upgrade`, `develop-bench`) + `tests/read_only.rs`. |

## Conventions

- Swift 6 strict concurrency. No target in this package sets `defaultIsolation`, so everything is nonisolated by default — deliberate, since DB/Ingest/Media are async off-main work. `MainActor` default belongs only to the app target, which sets it (`SWIFT_DEFAULT_ACTOR_ISOLATION`) and opts decode and I/O back out with `@concurrent`.
- Model types in `Core` are plain `Sendable` structs. Persistence conformances (`FetchableRecord`/`PersistableRecord`) live in `MirumeDB`; DB-only columns that have no place in a Core struct are fine and expected.
- Use `struct` records, never GRDB's legacy `Record` class.
- No force-unwrapping outside tests.
- User-facing strings go through String Catalogs — English base, German maintained alongside.
- Sort by capture date with modification-date fallback (`COALESCE(capture_date, modification_date)`), or explicitly by `mtime` / name / rating / file size — never filesystem creation date (`birthtime`). Copies and rsync reset creation date while preserving mtime and EXIF capture date.
- Classify media by extension, never `.contentTypeKey` (a Launch Services lookup per file).

## Build & test

### Rust workspace (`main`)

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p mirume-app --all-targets --features turbojpeg,libraw --locked -- -D warnings
cargo test --workspace --locked
cargo test -p mirume-raw --features libraw --locked
./scripts/build-app.sh                                   # builds signed release build/Mirume.app (embeds Sparkle 2 + dylibs + icons)
./scripts/build-app.sh --preview                         # builds dev preview build/Mirume Rust Preview.app
./scripts/release-mac.sh                                 # builds notarized DMG + Sparkle appcast.xml (--publish to release + dispatch Win/Linux/Flatpak CI)
build/target/release/mirume-cli scan <path>              # NAS/local read-only measurement (numbers only)
```

### Frozen Swift reference (`main`, no further development — read-only)

```sh
swift build
swift test
swift run scanbench <path>       # NAS/local measurement
```

## Coordination

Message `mirume-48` for anything crossing a module boundary, and before changing `Core`. Do not silently work around another target's missing API — ask for it.

**Agents do not delete files.** A leftover you made (a prototype under `build/`, a `.build` folder, scratch under `/tmp`) goes on the list instead: `scripts/leftovers.py add --reason "…" <path>`. The user runs `scripts/leftovers.py delete`, which moves everything listed to the Trash. The list is the git-ignored `SAFE-TO-DELETE.txt` at the repo root. The script refuses anything outside `build/`, `.build` folders and `/tmp`, anything git-tracked, and any path that is, is inside, or contains a library source root. Anything it cannot take (Application Support, branches, logs) goes in the list's `BY HAND` comments.

**All three sessions share one worktree.** Commit with `git add <your paths> && git commit -m "..." -- <your paths>`. `git add` picks up new files; the pathspec stops another agent's staged work riding along. Neither half is optional: `git commit` alone commits whatever *anyone* has staged, and `git commit -- <paths>` alone silently omits untracked files. Both have already happened here.

## Where to start

Rust rewrite (this branch, `rust-rewrite`):
- [`docs/RUST-REWRITE-HANDOVER.md`](docs/RUST-REWRITE-HANDOVER.md) — current milestone status (`M0–M7.5` complete & Swift-measured B&W parity verified, `M8` next), commit log, NAS & confidentiality rules, benchmark evidence, and lessons learned.
- [`docs/RUST-ARCHITECTURE.md`](docs/RUST-ARCHITECTURE.md) — 17-crate DAG, `SourceFs`/`WriteGate`/`TrashGate` invariants, 5-stage 16-bit float RAW & Develop pipeline, 120 Hz `LiquidGlassPass` & behind-window vibrancy guardrail, and M8 Windows/Linux porting seams.
- [`docs/RUST-REWRITE-PLAN.md`](docs/RUST-REWRITE-PLAN.md) — toolkit & engine decisions, design rules, and Milestones `M0–M8` (incl. `M7.5a–M7.5e`).

Building the app: read `docs/APP-BRIEF.md` — current state, verified API signatures, settled design decisions, and suggested build order.

Shell, grid scrolling or DB speed: read `docs/SHELL-PERF-HANDOVER.md` — the sidebar crash and its rule, the 300k-file benchmark recipe, how the grid keeps its place, and the ranked open work (filmstrip rebuild first).

RAW quality, default rendering, lens correction or the `tools/quality` harness: read `docs/DEVELOP-QUALITY-HANDOVER.md` — the 2026-12-16 round (base curve, noise reduction, Sony/Panasonic lens correction, bicubic warps, Sony baseline exposure), measurements against the cameras' own JPEGs, releases v0.2.0/v0.2.1, and the ranked open items (the Linux NFD path bug blocks Windows/Linux release CI).

Black-and-white tools, Silver Efex parity or the sliders on a layer's selection: read `docs/MONOCHROME-HANDOVER.md` — what is built and unjudged, the build order with measured targets, and how the user wants the round run (build everything, then they try it).

Easy/Advanced edit modes, the E/F/P/W keys or Auto Light: read `docs/EDIT-MODES-HANDOVER.md` — built 2026-11-30 and committed in `0bb02ef` (2026-12-02); the handover keeps the user's trial checklist.

"Match a look" (a reference image sets the edit): read `docs/MATCH-LOOK-HANDOVER.md`. The current version — a small local model (Candidate 2B v5, `Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin`) with a 3-Take picker — shipped in `054374d`/`0bb02ef` (2026-12-02). Earlier attempts were removed: the 2026-12-01 appearance matcher (it copied the reference's content, not its rendering) and learning from a before/after pair (`docs/archive/LEARN-LOOK-PLAN.md`). `docs/MATCH-LOOK-PLAN.md` holds the reasoning.

Finished plans, superseded handovers and old reviews live in `docs/archive/` — history, not instructions.

Several people on one set of pictures (team sync over the NAS, review claims, cross-platform path rules): read `docs/TEAM-SYNC.md` — built 2026-12-12 (`MirumeTeam` for the shared folder, `LibraryDatabase+Team.swift`, `TeamSync`, Settings ▸ Team), not yet tried with two real Macs.

Multi-window, tabs/split views, sidebar foregrounding, or virtual copy binning & grouping: read `docs/MULTI-WINDOW-AND-TABS-HANDOVER.md` — Milestones 1–4 (UI/HIG fixes, virtual copy bin & grouping, multiple windows + session restore, and Obsidian-style tabs & split views with drag-to-split, `v4.workspace-layout` persistence, and EN+DE localization) are implemented, tested, and committed (`docs/MULTI-WINDOW-PLAN.md`, `docs/TABS-AND-SPLITS-PLAN.md`).
