# Mirume

**Mirume** is a fast, non-destructive RAW/video viewer, culler, and developer for photographers and videographers.

> **Active codebase (`rust-rewrite`):** As of 2026-12-14, the Swift app on `main` (`v0.1.4`) is frozen and **Rust (`crates/*`, `wgpu 30` + `egui 0.38`) is the sole active codebase**. Milestones `M0–M7.5` (full macOS feature parity, `M7.5a–M7.5e` production hardening, strictly lazy look/B&W previews, Swift-measured B&W preset parity, 120 Hz Liquid Glass + behind-window vibrancy, and self-contained `.app` bundling) are built and verified across all 17 crates (**428 workspace tests + 18 `libraw` tests**, **565/565 EN/DE Fluent keys**, 0 Clippy warnings) ahead of `M8` (Windows & Linux beta). See [`docs/RUST-ARCHITECTURE.md`](docs/RUST-ARCHITECTURE.md), [`docs/RUST-REWRITE-HANDOVER.md`](docs/RUST-REWRITE-HANDOVER.md), and [`docs/RUST-REWRITE-PLAN.md`](docs/RUST-REWRITE-PLAN.md).

Website: [mirume.miniml.net](https://mirume.miniml.net)

## Highlights

- **Non-destructive by design** — originals stay byte-identical; edits live in recipes and `.xmp` sidecars.
- **Fast culling & review** — grid, loupe, compare, filmstrip, ratings, tags, and multi-window/split-tab workspaces for stills and video side by side.
- **Develop & color grading** — RAW and video develop pipeline, LOG view-assist, built-in film simulations, custom `.cube` LUTs, layers/masks, monochrome tools, and look matching.
- **Card import & Immich integration** — direct camera card ingest and optional Immich library sync/publishing.
- **English & German** — localized in both languages via String Catalogs.

## Download

**[Download Mirume for macOS (Apple Silicon)](https://github.com/marcolaux/mirume/releases/latest/download/Mirume-arm64.dmg)** · [All Releases](https://github.com/marcolaux/mirume/releases)

- **Requirements:** macOS 27.0+ on Apple Silicon (`arm64`)
- **Install:** Open `Mirume-arm64.dmg` and drag **Mirume.app** into **Applications**. Builds are Developer ID–signed and Apple-notarized.

## Building from Source (Rust Rewrite — `rust-rewrite`)

Prerequisites on macOS (Apple Silicon, macOS 27+):
- Rust stable toolchain (`~/.cargo/bin` on `PATH`)
- Optional system libraries enabled automatically by `scripts/rust/bundle-mac.sh` when installed via Homebrew: `jpeg-turbo` (`turbojpeg` fast DCT thumbnails) and `libraw` (`libraw` unpack-only sandboxed RAW worker).

```sh
export PATH="$HOME/.cargo/bin:$PATH"

# Build & sign self-contained Mirume Rust Preview.app (bundles mirume-raw-worker,
# Contents/Frameworks/*.dylib rewritten to @executable_path/../Frameworks, FilmLuts/, LookMatch2Bv3.bin)
./scripts/rust/bundle-mac.sh
open "build/Mirume Rust Preview.app"

# Run lints & the full 342-test workspace suite (+ 18 libraw tests)
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p mirume-app --all-targets --features turbojpeg,libraw --locked -- -D warnings
cargo test --workspace --locked
cargo test -p mirume-raw --features libraw --locked

# Headless CLI & 100 MP develop benchmark
cargo build --release -p mirume-cli
build/target/release/mirume-cli commands
build/target/release/mirume-cli develop-bench --size 100mp --frames 60
```

### Rust Workspace Structure (`crates/*`)

- `crates/core/` — shared vocabulary, command registry, smart-album predicates, `.mirume-team` wire format
- `crates/fsio/` — read-only `SourceFs` (`getattrlistbulk`), `WriteGate`, `TrashGate`, `VolumeWatcher`, verified `ImportCopier`
- `crates/db/` — bundled `rusqlite` WAL pool, Swift GRDB `v13..v22` in-place upgrader, `.mirume` `ProjectDocument`, `SmartAlbumSqlCompiler`, `RelinkEngine`, `Duplicates`, `CaptureOneCatalogImporter`
- `crates/ingest/` — Pass A parallel listing, bounded-read Pass B EXIF/container walker, `CameraCard`, per-volume scheduler
- `crates/media/` — embedded RAW previews, `thumbs.sqlite` pipeline, 8-profile LOG math & `LogDetector`, `quick-xml` surgical `.xmp` merge, `MetadataReader`
- `crates/raw/` — `sandbox-exec` `mirume-raw-worker` (`LibRaw` unpack-only), Linear DNGs & opcodes, dual-illuminant mired WB, tiled `2048² + 16 px` GPU + CPU demosaic
- `crates/video/` — zero-copy VideoToolbox/`AVPlayer` → Metal `wgpu`, 10-bit PQ/HLG HDR EDR + 3D LOG LUTs, `J/K/L` shuttle, HEVC / ProRes 422 exporter
- `crates/ml/` — vision provider traits, `objc2-vision` macOS backend, PackBits `ai_mask_cache`
- `crates/immich/` — `ureq 3.6` Immich client, Keychain store, delta sync, `"Find Mine"`, `__edit` publisher, soft-trash Bin
- `crates/gpu/` — per-window 120 Hz render thread, `PreMultiplied` `Rgba16Float` HDR swapchain, 3-mip Dual-Kawase blur + WGSL `LiquidGlassPass`
- `crates/grid/` — 300k-item 120 Hz GPU grid, multi-pane scissor viewports, connected virtual-copy rails, `DualThumbnailSource` + `EditedThumbStore`
- `crates/viewer/` — multi-pane `Rgba16Float` viewer, progressive RAW, Focus Peaking, Clipping, 11-Zone hatching, 3×3 pointer sample, live graded video
- `crates/develop/` — 28-tool Swift-wire `EditRecipe`, 5-stage GPU + CPU develop engine (`<= 1/255`), 5-slot `.cube` `LutStack` + 20 `spektrafilm` LUTs, unlimited `LayerCompositor`, `MaskEvaluator`, WGSL `BrushRaster`, `Heal`/`Clone`/`Smoothing`, `Portrait`, `LookMatch2Bv3`, Multi-Recipe `ExportPlan`
- `crates/session/` — headless coordinator shared by `mirume-app` and `mirume-cli`
- `crates/ui/` — custom `egui 0.38` chrome, `LiquidGlass` emitters, recursive `WorkspaceTree`, 7-Tab Advanced & 6-Section Easy Inspector, 120 Hz canvas `overlays`, 9 modal `dialogs`, `muda` menus, 100% EN/DE Fluent
- `crates/app/` — `mirume` desktop app binary (macOS behind-window vibrancy with opaque photo/Inspector color-grading guardrail, Sparkle 2 runtime bridge)
- `crates/cli/` — headless command runner, benchmarks, and `read_only.rs` invariant suite

---

## Frozen Swift Reference (`main` — no further development)

If you prefer to build Mirume locally, you need Xcode (Swift 6.2 toolchain) and [XcodeGen](https://github.com/yonaskolb/XcodeGen) (`brew install xcodegen`).

### Build the macOS app

For signed builds, create a local (gitignored) `App/Local.xcconfig` with your Apple Developer Team ID:

```xcconfig
DEVELOPMENT_TEAM = YOUR_TEAM_ID
```

Then generate the Xcode project and build both Release (`build/Mirume.app`) and Debug (`build/Debug/Mirume.app`):

```sh
./scripts/build-app.sh
```

To package a signed disk image (`build/Mirume-arm64.dmg`) and Sparkle update feed (`build/appcast.xml`) for distribution:

```sh
./scripts/package-dmg.sh
```

Upload `build/Mirume-arm64.dmg`, `build/Mirume-arm64.dmg.sha256`, and `build/appcast.xml` to the GitHub Release. Before each release, bump the version and build number with:

```sh
./scripts/bump-version.sh patch   # or: minor, major, build, or X.Y.Z
```

Or open the generated project in Xcode:

```sh
cd App && xcodegen generate && open Mirume.xcodeproj
```

### Run the SwiftPM test suite

```sh
swift test
```

## Project Structure

- `App/Mirume/` — macOS app target (AppKit shell, SwiftUI views, localization, resources)
- `App/project.yml` — XcodeGen spec for `App/Mirume.xcodeproj`
- `Sources/MirumeCore/` — shared models and types
- `Sources/MirumeDB/` — SQLite persistence (via [GRDB.swift](https://github.com/groue/GRDB.swift))
- `Sources/MirumeIngest/` — folder scanning, camera cards, EXIF/header reading
- `Sources/MirumeMedia/` — thumbnails, LUTs, LOG conversion, XMP sidecars
- `Sources/MirumeDevelop/` — non-destructive Core Image develop engine
- `Sources/MirumeImmich/` — Immich API client and path mapping
- `Sources/MirumeCoordinator/` — scan coordination, card import, and sync
- `Tests/` — unit and integration test suites

## License

Mirume is licensed under the [MIT License](LICENSE).

Third-party film simulation LUTs in `App/Mirume/Resources/FilmLuts/` are governed by their own license (`App/Mirume/Resources/FilmLuts/SPEKTRAFILM_LICENSE.txt`).
