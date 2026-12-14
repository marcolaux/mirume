#!/bin/sh
# Fetch and cache stock Sparkle 2 (Sparkle.framework + bin/sign_update, etc.)
# with pinned SHA-256 verification, mirroring hypha's scripts/fetch-sparkle.mjs.
#
# Output:
#   build/vendor/sparkle/Sparkle.framework
#   build/vendor/sparkle/bin/sign_update
#
# Usage:
#   ./scripts/fetch-sparkle.sh [--force]
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SPARKLE_VERSION="2.10.0"
SPARKLE_SHA256="c2bf58aa8387266ac179357b1415d6f2635f044da8be41042af32425dae6da0c"
ASSET="Sparkle-${SPARKLE_VERSION}.tar.xz"
URL="https://github.com/sparkle-project/Sparkle/releases/download/${SPARKLE_VERSION}/${ASSET}"

CACHE_DIR="$ROOT/build/vendor/cache"
TAR_PATH="$CACHE_DIR/$ASSET"
VENDOR_DIR="$ROOT/build/vendor/sparkle"
FW_PATH="$VENDOR_DIR/Sparkle.framework"
PLIST_PATH="$FW_PATH/Versions/B/Resources/Info.plist"

FORCE=0
if [ "${1:-}" = "--force" ]; then
    FORCE=1
fi

if [ "$(uname -s)" != "Darwin" ]; then
    echo "Sparkle is macOS-only — skipping." >&2
    exit 0
fi

current_version() {
    if [ -f "$PLIST_PATH" ]; then
        plutil -extract CFBundleShortVersionString raw -o - "$PLIST_PATH" 2>/dev/null || true
    fi
}

if [ "$FORCE" -eq 0 ] && [ -x "$VENDOR_DIR/bin/sign_update" ] && [ "$(current_version)" = "$SPARKLE_VERSION" ]; then
    echo "$FW_PATH"
    exit 0
fi

mkdir -p "$CACHE_DIR"

verify_sha() {
    got=$(shasum -a 256 "$1" | awk '{print $1}')
    [ "$got" = "$SPARKLE_SHA256" ]
}

if [ -f "$TAR_PATH" ] && ! verify_sha "$TAR_PATH"; then
    echo "Cached $ASSET failed checksum — re-downloading..." >&2
    rm -f "$TAR_PATH"
fi

if [ ! -f "$TAR_PATH" ]; then
    echo "Downloading Sparkle ${SPARKLE_VERSION}..." >&2
    curl -fL --retry 3 -o "$TAR_PATH" "$URL"
    if ! verify_sha "$TAR_PATH"; then
        got=$(shasum -a 256 "$TAR_PATH" | awk '{print $1}')
        rm -f "$TAR_PATH"
        echo "Checksum mismatch for $ASSET: expected $SPARKLE_SHA256, got $got" >&2
        exit 1
    fi
fi

TMP_DIR="$CACHE_DIR/extract-$$"
rm -rf "$TMP_DIR"
mkdir -p "$TMP_DIR"
# Always extract via tar to preserve Sparkle.framework symlinks required by codesign.
tar -xJf "$TAR_PATH" -C "$TMP_DIR" ./Sparkle.framework ./bin ./LICENSE ./CHANGELOG

rm -rf "$VENDOR_DIR"
mkdir -p "$(dirname "$VENDOR_DIR")"
mv "$TMP_DIR" "$VENDOR_DIR"

GOT_VER=$(current_version)
if [ "$GOT_VER" != "$SPARKLE_VERSION" ]; then
    echo "Extracted Sparkle.framework version '$GOT_VER' != expected '$SPARKLE_VERSION'" >&2
    exit 1
fi

echo "$FW_PATH"
