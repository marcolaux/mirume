#!/bin/sh
# End-to-end local macOS release helper (modeled on Hypha's release-publish):
#   1. Builds signed Mirume.app (Rust + Sparkle 2 + bundled dylibs)
#   2. Packages, signs, notarizes & staples build/Mirume-arm64.dmg
#   3. Signs the DMG with Sparkle EdDSA and writes build/appcast.xml
#   4. With --publish: creates/updates GitHub Release v<version> with the macOS
#      assets and dispatches .github/workflows/release.yml to build & publish
#      Windows (NSIS + portable), Linux (AppImage + tar.gz), and Flatpak.
#
# Usage:
#   ./scripts/release-mac.sh [--publish] [--flatpak] [--skip-build] [--notes path/to/notes.md]
set -eu
cd "$(dirname "$0")/.."

PUBLISH=0
FLATPAK=0
SKIP_BUILD=0
NOTES_FILE=""
REPO="${GITHUB_REPO:-marcolaux/mirume}"

while [ $# -gt 0 ]; do
    case "$1" in
        --publish) PUBLISH=1 ;;
        --flatpak) FLATPAK=1 ;;
        --skip-build) SKIP_BUILD=1 ;;
        --notes) shift; NOTES_FILE="$1" ;;
        -h|--help) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "Unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
TAG="v${VERSION}"

echo "==> Building Mirume ${VERSION} (${TAG}) for macOS"
if [ "$SKIP_BUILD" -eq 0 ]; then
    ./scripts/build-app.sh
fi
./scripts/package-dmg.sh

DMG="build/Mirume-arm64.dmg"
DMG_SHA="build/Mirume-arm64.dmg.sha256"
APPCAST="build/appcast.xml"

for f in "$DMG" "$DMG_SHA" "$APPCAST"; do
    if [ ! -f "$f" ]; then
        echo "Error: expected release artifact missing: $f" >&2
        exit 1
    fi
done

echo "==> macOS artifacts ready:"
ls -lh "$DMG" "$DMG_SHA" "$APPCAST"

if [ "$PUBLISH" -eq 0 ]; then
    echo "Run with --publish to publish ${TAG} on GitHub and dispatch Windows/Linux/Flatpak CI."
    exit 0
fi

if ! git diff --quiet || ! git diff --cached --quiet; then
    echo "Error: working tree has uncommitted changes — commit before publishing." >&2
    exit 1
fi

if ! git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null; then
    git tag -a "$TAG" -m "Release ${TAG}"
fi
git push origin main "$TAG"

if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
    echo "==> Updating existing GitHub Release ${TAG}"
    gh release upload "$TAG" "$DMG" "$DMG_SHA" "$APPCAST" --clobber --repo "$REPO"
else
    echo "==> Creating GitHub Release ${TAG}"
    if [ -n "$NOTES_FILE" ]; then
        gh release create "$TAG" "$DMG" "$DMG_SHA" "$APPCAST" \
            --repo "$REPO" --title "Mirume ${VERSION}" --notes-file "$NOTES_FILE" --latest
    else
        gh release create "$TAG" "$DMG" "$DMG_SHA" "$APPCAST" \
            --repo "$REPO" --title "Mirume ${VERSION}" --generate-notes --latest
    fi
fi

echo "==> Dispatching Windows & Linux CI build (release.yml) for ${TAG}"
FLATPAK_INPUT="false"
if [ "$FLATPAK" -eq 1 ]; then
    FLATPAK_INPUT="true"
fi
gh workflow run release.yml --repo "$REPO" --ref main \
    -f tag="$TAG" -f publish=true -f flatpak="$FLATPAK_INPUT"

echo "==> Done! macOS ${TAG} is live; Windows/Linux CI is building and will attach automatically."
