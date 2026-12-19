# Releasing Mirume

Mirume ships on four desktop channels from `main`:

| Platform | Artifact | Auto-update mechanism | Built where |
|---|---|---|---|
| **macOS** (Apple Silicon) | `Mirume-arm64.dmg` | **Sparkle 2** (`appcast.xml`, EdDSA + Developer ID) | Locally on Mac (`./scripts/release-mac.sh`) |
| **Windows** (x64) | `Mirume-<ver>-windows-x64-setup.exe` (+ portable `.zip`) | Built-in HTTPS + SHA-256 updater (`latest-windows.json` → silent NSIS `/S /LAUNCH`) | GitHub Actions (`.github/workflows/release.yml`) |
| **Linux AppImage** (x86_64) | `Mirume-<ver>-linux-x86_64.AppImage` (+ `.zsync`) | Built-in HTTPS + SHA-256 atomic in-place swap (`latest-linux.json`), plus `zsync` metadata | GitHub Actions (`.github/workflows/release.yml`) |
| **Linux Flatpak** (x86_64) | `https://mirume.miniml.net/flatpak/mirume.flatpakref` | **Flatpak** (`flatpak update wtf.laux.Mirume` from `https://mirume.miniml.net/flatpak/repo/`) | GitHub Actions (`.github/workflows/flatpak-publish.yml`) |

Just like Hypha, there is intentionally **no macOS leg in CI**: macOS builds must carry the Developer ID signature, Apple notarization ticket, and Sparkle EdDSA signature whose credentials live in the local Mac keychain.

## 1. Bump version

```sh
./scripts/bump-version.sh patch        # or minor / major / X.Y.Z
git add Cargo.toml Cargo.lock packaging/version.env website/index.html website/src/i18n.js
git commit -m "Release v$(./scripts/bump-version.sh --current | awk '{print $1}')"
```

`bump-version.sh` keeps `Cargo.toml`, `packaging/version.env` (`MIRUME_BUILD_NUMBER`), and the website version labels in sync.

## 2. Build & publish a release

> **Notarization credentials:** `package-dmg.sh` reads `APPLE_API_KEY`, `APPLE_API_KEY_ID` and `APPLE_API_ISSUER` (or `NOTARY_PROFILE`) from the environment or a git-ignored `.env` at the repo root, and **silently skips notarization** when none is set. The DMG is then signed but not notarized. Check the log for `"status":"Accepted"` before publishing. v0.2.0 and v0.2.1 took them from the Swift checkout's `.env` (2026-12-16).
>
> **Windows/Linux CI:** as of v0.2.1, `release.yml` stops in **Verify** because `crates/cli/tests/read_only.rs` fails on Linux (a file name with a combining accent; see `docs/DEVELOP-QUALITY-HANDOVER.md`). Until that is fixed, releases are macOS-only.

```sh
# Local build, sign, notarize, DMG, and Sparkle appcast.xml only:
./scripts/release-mac.sh

# Full release: tag + push main, publish macOS to GitHub Releases,
# and dispatch Windows + Linux + Flatpak CI:
./scripts/release-mac.sh --publish --flatpak
```

What happens automatically after `--publish`:
1. Local macOS build fetches pinned Sparkle 2 (`scripts/fetch-sparkle.sh`), embeds `Sparkle.framework` + bundled dylibs + icons + FilmLuts + `LookMatch2Bv3.bin`, signs inside-out with Developer ID, notarizes & staples `Mirume.app` and `Mirume-arm64.dmg`, signs the DMG with the Keychain Sparkle EdDSA key (`mirume`), and publishes `v<version>` with `Mirume-arm64.dmg`, `Mirume-arm64.dmg.sha256`, and `appcast.xml`.
2. `.github/workflows/release.yml` runs on GitHub Actions:
   - `verify`: validates `tag` ↔ `Cargo.toml` ↔ `packaging/version.env` and runs `cargo test --workspace --locked` (including `read_only.rs`).
   - `package-windows` + `package-linux`: build Windows NSIS installer + portable ZIP and Linux `tar.gz` + AppImage (with `.zsync`), stage them on draft `ci-v<version>`.
   - `publish`: verifies every SHA-256 against `latest-windows.json` / `latest-linux.json`, uploads binaries first and update feeds second to `v<version>`, updates combined `SHA256SUMS.txt`, deletes `ci-v<version>`, and dispatches `flatpak-publish.yml`.
3. `.github/workflows/flatpak-publish.yml` builds and GPG-signs the `extra-data` OSTree commit onto the orphan `flatpak-repo` branch and dispatches `.github/workflows/pages.yml`, which carries `flatpak/` into `https://mirume.miniml.net/flatpak/`.

## 3. One-time Flatpak GPG key setup

Flatpak requires GPG-signed OSTree repositories. Generate a dedicated signing key once and store it as the `FLATPAK_GPG_PRIVATE_KEY` repository secret:

```sh
TMP_GPG=$(mktemp -d)
chmod 700 "$TMP_GPG"
GNUPGHOME="$TMP_GPG" gpg --batch --passphrase '' --quick-generate-key \
  "Mirume Flatpak Release <release@mirume.miniml.net>" rsa4096 sign 0
GNUPGHOME="$TMP_GPG" gpg --armor --export-secret-keys | \
  gh secret set FLATPAK_GPG_PRIVATE_KEY --repo marcolaux/mirume
rm -rf "$TMP_GPG"
```

Users install and update via:

```sh
flatpak install https://mirume.miniml.net/flatpak/mirume.flatpakref
flatpak update wtf.laux.Mirume
```

## 4. Testing auto-updates locally

- **macOS Sparkle**: set `MIRUME_SPARKLE_FEED_URL=http://127.0.0.1:8000/appcast.xml` and trigger `Mirume ▸ Check for Updates…`.
- **Windows / Linux AppImage**: serve a local `latest-windows.json` or `latest-linux.json` on `http://127.0.0.1:8000/` and launch with `MIRUME_UPDATE_FEED_URL=http://127.0.0.1:8000/latest-linux.json`.
- **Linux Flatpak detection**: launch with `FLATPAK_ID=wtf.laux.Mirume` and verify Settings ▸ Updates displays the Flatpak-managed notice with no self-update download button.
