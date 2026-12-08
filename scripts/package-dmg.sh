#!/bin/sh
# Packages build/Mirume.app into a signed, compressed drag-to-Applications DMG
# at build/Mirume-arm64.dmg (and writes its SHA-256 checksum alongside).
#
# Optional environment variables:
#   NOTARY_PROFILE  Keychain profile name for `xcrun notarytool` (if set, the
#                   DMG is submitted for Apple notarization and stapled).
set -eu
cd "$(dirname "$0")/.."

APP_PATH="build/Mirume.app"
if [ ! -d "$APP_PATH" ]; then
    ./scripts/build-app.sh
fi

codesign --verify --deep --strict "$APP_PATH"

VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP_PATH/Contents/Info.plist")"
DMG_PATH="build/Mirume-arm64.dmg"
SHA_PATH="${DMG_PATH}.sha256"

STAGING="$(mktemp -d "${TMPDIR:-/tmp}/mirume-dmg.XXXXXX")"
trap 'rm -rf "$STAGING"' EXIT

ditto "$APP_PATH" "$STAGING/Mirume.app"
ln -s /Applications "$STAGING/Applications"

rm -f "$DMG_PATH" "$SHA_PATH"
hdiutil create \
    -volname "Mirume ${VERSION}" \
    -srcfolder "$STAGING" \
    -ov \
    -format UDZO \
    "$DMG_PATH"

if security find-identity -v -p codesigning | grep -q "Developer ID Application"; then
    codesign --force --sign "Developer ID Application" --timestamp "$DMG_PATH"
    codesign --verify --verbose "$DMG_PATH"
fi

if [ -n "${NOTARY_PROFILE:-}" ]; then
    xcrun notarytool submit "$DMG_PATH" --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple "$DMG_PATH"
fi

(cd build && shasum -a 256 "$(basename "$DMG_PATH")" > "$(basename "$SHA_PATH")")
ls -lh "$DMG_PATH"
cat "$SHA_PATH"
