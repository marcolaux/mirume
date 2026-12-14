#!/bin/sh
# Builds the production macOS Mirume.app bundle from the Rust workspace
# (wtf.laux.Mirume, embedded Sparkle 2 framework, bundled dylibs, FilmLuts,
# LookMatch2Bv3.bin, multi-res AppIcon.icns, Developer ID signed when available).
#
# Usage:
#   ./scripts/build-app.sh [--preview] [--skip-build] [--sign <identity>]
set -eu
cd "$(dirname "$0")/.."

PREVIEW=0
EXTRA_ARGS=""
SIGN_IDENTITY="${CODESIGN_IDENTITY:-}"

while [ $# -gt 0 ]; do
    case "$1" in
        --preview)
            PREVIEW=1
            shift
            ;;
        --sign)
            SIGN_IDENTITY="$2"
            shift 2
            ;;
        --skip-build)
            EXTRA_ARGS="$EXTRA_ARGS --skip-build"
            shift
            ;;
        *)
            echo "usage: $0 [--preview] [--skip-build] [--sign <identity>]" >&2
            exit 2
            ;;
    esac
done

if [ "$PREVIEW" -eq 1 ]; then
    # shellcheck disable=SC2086
    exec ./scripts/rust/bundle-mac.sh $EXTRA_ARGS
fi

if [ -z "$SIGN_IDENTITY" ]; then
    if security find-identity -v -p codesigning 2>/dev/null | grep -q "Developer ID Application"; then
        SIGN_IDENTITY="Developer ID Application"
    else
        SIGN_IDENTITY="-"
    fi
fi

# shellcheck disable=SC2086
APP=$(./scripts/rust/bundle-mac.sh --release-channel --sign "$SIGN_IDENTITY" $EXTRA_ARGS)
printf '%s  %s\n' "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")" "$APP"
