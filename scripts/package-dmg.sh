#!/bin/sh
# Packages build/Mirume.app into a signed, notarized (when credentials are
# present), compressed drag-to-Applications DMG at build/Mirume-arm64.dmg, and
# writes its SHA-256 checksum alongside.
#
# Notarization credentials (read from the environment or a gitignored .env):
#   APPLE_API_KEY + APPLE_API_KEY_ID + APPLE_API_ISSUER  App Store Connect API key (.p8)
#   or NOTARY_PROFILE                                    Keychain profile for notarytool
set -eu
cd "$(dirname "$0")/.."

# Load local .env without overriding variables already set in the environment.
if [ -f .env ]; then
    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            ''|'#'*) continue ;;
            *=*)
                key="${line%%=*}"
                val="${line#*=}"
                # Strip optional surrounding single or double quotes.
                val="${val#\"}"
                val="${val%\"}"
                val="${val#\'}"
                val="${val%\'}"
                eval "existing=\${${key}:-}"
                if [ -z "$existing" ]; then
                    export "${key}=${val}"
                fi
                ;;
        esac
    done < .env
fi

APP_PATH="build/Mirume.app"
if [ ! -d "$APP_PATH" ]; then
    ./scripts/build-app.sh
fi

codesign --verify --deep --strict "$APP_PATH"

notary_mode=""
if [ -n "${APPLE_API_KEY:-}" ] && [ -n "${APPLE_API_KEY_ID:-}" ] && [ -n "${APPLE_API_ISSUER:-}" ]; then
    notary_mode="api-key"
elif [ -n "${NOTARY_PROFILE:-}" ]; then
    notary_mode="profile"
fi

notarize_file() {
    target="$1"
    log_file="$STAGING/notary-result.json"
    if [ "$notary_mode" = "api-key" ]; then
        xcrun notarytool submit "$target" \
            --key "$APPLE_API_KEY" \
            --key-id "$APPLE_API_KEY_ID" \
            --issuer "$APPLE_API_ISSUER" \
            --wait \
            --output-format json > "$log_file"
    elif [ "$notary_mode" = "profile" ]; then
        xcrun notarytool submit "$target" \
            --keychain-profile "$NOTARY_PROFILE" \
            --wait \
            --output-format json > "$log_file"
    fi
    cat "$log_file"
    if ! grep -q '"status":"Accepted"' "$log_file" && ! grep -q '"status": "Accepted"' "$log_file"; then
        echo "Notarization failed for $target" >&2
        exit 1
    fi
}

VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP_PATH/Contents/Info.plist")"
DMG_PATH="build/Mirume-arm64.dmg"
SHA_PATH="${DMG_PATH}.sha256"

STAGING="$(mktemp -d "${TMPDIR:-/tmp}/mirume-dmg.XXXXXX")"
trap 'rm -rf "$STAGING"' EXIT

# Notarize and staple the .app first so the bundle inside the DMG carries its
# own stapled ticket even after the user drags it to /Applications and ejects.
if [ -n "$notary_mode" ]; then
    if xcrun stapler validate "$APP_PATH" >/dev/null 2>&1; then
        echo "==> $APP_PATH already notarized and stapled"
    else
        echo "==> Notarizing $APP_PATH ($notary_mode)"
        APP_ZIP="$STAGING/Mirume.zip"
        ditto -c -k --keepParent "$APP_PATH" "$APP_ZIP"
        notarize_file "$APP_ZIP"
        rm -f "$APP_ZIP"
        xcrun stapler staple "$APP_PATH"
        xcrun stapler validate "$APP_PATH"
    fi
    spctl -a -vvv -t exec "$APP_PATH"
fi

ditto "$APP_PATH" "$STAGING/Mirume.app"
ln -s /Applications "$STAGING/Applications"

rm -f "$DMG_PATH" "$SHA_PATH"
# hdiutil create -srcfolder can transiently fail with "Resource busy" when
# Spotlight/mds indexes the temporary mount before detach; retry up to 3 times.
dmg_attempt=1
while true; do
    if hdiutil create \
        -volname "Mirume ${VERSION}" \
        -srcfolder "$STAGING" \
        -ov \
        -format UDZO \
        "$DMG_PATH"; then
        break
    fi
    if [ "$dmg_attempt" -ge 3 ]; then
        echo "hdiutil create failed after ${dmg_attempt} attempts" >&2
        exit 1
    fi
    echo "hdiutil create busy (attempt ${dmg_attempt}/3), retrying..." >&2
    rm -f "$DMG_PATH"
    sleep 3
    dmg_attempt=$((dmg_attempt + 1))
done

if security find-identity -v -p codesigning | grep -q "Developer ID Application"; then
    codesign --force --sign "Developer ID Application" --timestamp "$DMG_PATH"
    codesign --verify --verbose "$DMG_PATH"
fi

if [ -n "$notary_mode" ]; then
    echo "==> Notarizing $DMG_PATH ($notary_mode)"
    notarize_file "$DMG_PATH"
    xcrun stapler staple "$DMG_PATH"
    xcrun stapler validate "$DMG_PATH"
    spctl --assess --type open --context context:primary-signature -vv "$DMG_PATH"
fi

(cd build && shasum -a 256 "$(basename "$DMG_PATH")" > "$(basename "$SHA_PATH")")
ls -lh "$DMG_PATH"
cat "$SHA_PATH"

SPARKLE_ACCOUNT="${SPARKLE_ACCOUNT:-mirume}"
if [ -n "${SPARKLE_ED_KEY_FILE:-}" ] || security find-generic-password -s "https://sparkle-project.org" -a "$SPARKLE_ACCOUNT" >/dev/null 2>&1; then
    ./scripts/generate-appcast.sh
else
    echo "Skipping appcast.xml: no Sparkle EdDSA key found for account '$SPARKLE_ACCOUNT'." >&2
fi
