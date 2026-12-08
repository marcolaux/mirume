# Mirume

**Mirume** (*見る目* — "the eye for judging quality") is a fast, native macOS RAW/video viewer, culler, and non-destructive developer built with Swift, AppKit, SwiftUI, and Core Image.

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
- **Install:** Open `Mirume-arm64.dmg` and drag **Mirume.app** into **Applications**.
- **First launch:** Builds are signed with a Developer ID Application certificate (Hardened Runtime) and are not yet Apple-notarized. If macOS Gatekeeper blocks the first launch, open **System Settings → Privacy & Security** and click **Open Anyway**, or run:

```sh
xattr -dr com.apple.quarantine /Applications/Mirume.app
```

## Building from Source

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

To package a signed disk image (`build/Mirume-arm64.dmg`) for distribution:

```sh
./scripts/package-dmg.sh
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
