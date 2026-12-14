#!/bin/sh
# Signs build/Mirume-arm64.dmg with Sparkle's EdDSA key (Keychain account
# "mirume" by default) and writes build/appcast.xml for GitHub Releases.
#
# Usage:
#   ./scripts/generate-appcast.sh [--tag v0.1.1] [--notes path/to/notes.html]
#
# Environment overrides:
#   SPARKLE_ACCOUNT      Keychain account name for sign_update (default: mirume)
#   SPARKLE_ED_KEY_FILE  Optional private key file path (or '-' for stdin) instead of Keychain
#   GITHUB_REPO          GitHub owner/repo (default: marcolaux/mirume)
set -eu
cd "$(dirname "$0")/.."

APP_PATH="build/Mirume.app"
DMG_PATH="build/Mirume-arm64.dmg"
APPCAST_PATH="build/appcast.xml"
ACCOUNT="${SPARKLE_ACCOUNT:-mirume}"
REPO="${GITHUB_REPO:-marcolaux/mirume}"
TAG=""
NOTES_FILE=""

while [ $# -gt 0 ]; do
    case "$1" in
        --tag)
            TAG="$2"
            shift 2
            ;;
        --notes)
            NOTES_FILE="$2"
            shift 2
            ;;
        -h|--help)
            sed -n '2,12p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
    esac
done

if [ ! -d "$APP_PATH" ]; then
    echo "Missing $APP_PATH — run ./scripts/build-app.sh first." >&2
    exit 1
fi
if [ ! -f "$DMG_PATH" ]; then
    echo "Missing $DMG_PATH — run ./scripts/package-dmg.sh first." >&2
    exit 1
fi

# Locate Sparkle's sign_update CLI (vendored via fetch-sparkle.sh first, then legacy paths).
if [ ! -x "build/vendor/sparkle/bin/sign_update" ] && [ -x "./scripts/fetch-sparkle.sh" ]; then
    ./scripts/fetch-sparkle.sh >/dev/null
fi
SIGN_UPDATE=""
for candidate in \
    "build/vendor/sparkle/bin/sign_update" \
    "build/DerivedData/Release/SourcePackages/artifacts/sparkle/Sparkle/bin/sign_update" \
    "build/DerivedData/Debug/SourcePackages/artifacts/sparkle/Sparkle/bin/sign_update" \
    "$(command -v sign_update 2>/dev/null || true)"; do
    if [ -n "$candidate" ] && [ -x "$candidate" ]; then
        SIGN_UPDATE="$candidate"
        break
    fi
done

if [ -z "$SIGN_UPDATE" ]; then
    echo "Could not find Sparkle's sign_update tool. Run ./scripts/fetch-sparkle.sh first." >&2
    exit 1
fi

SHORT_VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP_PATH/Contents/Info.plist")"
BUILD_VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$APP_PATH/Contents/Info.plist")"
MIN_OS="$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$APP_PATH/Contents/Info.plist")"

if [ -z "$TAG" ]; then
    TAG="v${SHORT_VERSION}"
fi

DMG_NAME="$(basename "$DMG_PATH")"
DMG_LENGTH="$(stat -f%z "$DMG_PATH")"
DOWNLOAD_URL="https://github.com/${REPO}/releases/download/${TAG}/${DMG_NAME}"
RELEASE_URL="https://github.com/${REPO}/releases/tag/${TAG}"
PUB_DATE="$(LC_ALL=C date -u '+%a, %d %b %Y %H:%M:%S +0000')"

if [ -n "${SPARKLE_ED_KEY_FILE:-}" ]; then
    ED_SIGNATURE="$("$SIGN_UPDATE" --ed-key-file "$SPARKLE_ED_KEY_FILE" -p "$DMG_PATH")"
    "$SIGN_UPDATE" --ed-key-file "$SPARKLE_ED_KEY_FILE" --verify "$DMG_PATH" "$ED_SIGNATURE" >/dev/null
else
    ED_SIGNATURE="$("$SIGN_UPDATE" --account "$ACCOUNT" -p "$DMG_PATH")"
    "$SIGN_UPDATE" --account "$ACCOUNT" --verify "$DMG_PATH" "$ED_SIGNATURE" >/dev/null
fi

DESCRIPTION_XML=""
if [ -n "$NOTES_FILE" ]; then
    if [ ! -f "$NOTES_FILE" ]; then
        echo "Release notes file not found: $NOTES_FILE" >&2
        exit 1
    fi
    NOTES_CONTENT="$(cat "$NOTES_FILE")"
    DESCRIPTION_XML="      <description><![CDATA[${NOTES_CONTENT}]]></description>"
fi

cat > "$APPCAST_PATH" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <channel>
    <title>Mirume</title>
    <link>https://mirume.miniml.net/</link>
    <description>Most recent changes with links to updates.</description>
    <language>en</language>
    <item>
      <title>Version ${SHORT_VERSION}</title>
      <link>${RELEASE_URL}</link>
      <sparkle:version>${BUILD_VERSION}</sparkle:version>
      <sparkle:shortVersionString>${SHORT_VERSION}</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>${MIN_OS}</sparkle:minimumSystemVersion>
      <sparkle:fullReleaseNotesLink>${RELEASE_URL}</sparkle:fullReleaseNotesLink>
${DESCRIPTION_XML:+${DESCRIPTION_XML}
}      <pubDate>${PUB_DATE}</pubDate>
      <enclosure url="${DOWNLOAD_URL}" length="${DMG_LENGTH}" type="application/octet-stream" sparkle:edSignature="${ED_SIGNATURE}" />
    </item>
  </channel>
</rss>
EOF

xmllint --noout "$APPCAST_PATH"
echo "==> Wrote $APPCAST_PATH (Mirume ${SHORT_VERSION}, build ${BUILD_VERSION}, tag ${TAG})"
