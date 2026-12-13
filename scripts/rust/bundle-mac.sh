#!/bin/sh
# Wraps the Rust rewrite's release binary (plus the sandboxed mirume-raw-worker)
# in a macOS .app:
#   scripts/rust/bundle-mac.sh                    → build/Mirume Rust Preview.app
#   scripts/rust/bundle-mac.sh --release-channel  → build/Mirume.app
#                                                   (wtf.laux.Mirume + Sparkle 2 feed/key)
#
# Preview builds use a separate bundle id so they never share preferences or a
# Dock entry with the Swift app. Release-channel builds match the Swift app's
# bundle id, Sparkle appcast URL, EdDSA public key, and document UTIs so Sparkle
# updates straight over the Swift app (optionally embedding SPARKLE_FRAMEWORK).
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
export PATH="$HOME/.cargo/bin:$PATH"

RELEASE_CHANNEL=0
SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
SPARKLE_FW="${SPARKLE_FRAMEWORK:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --release-channel) RELEASE_CHANNEL=1 ;;
    --sign) shift; SIGN_IDENTITY="$1" ;;
    --sparkle) shift; SPARKLE_FW="$1" ;;
    *) echo "usage: $0 [--release-channel] [--sign <identity>] [--sparkle <Sparkle.framework>]" >&2; exit 2 ;;
  esac
  shift
done

APP_FEATURES=""
RAW_FEATURES=""
if command -v pkg-config >/dev/null 2>&1 && pkg-config --exists libturbojpeg; then
  APP_FEATURES="turbojpeg"
fi
if command -v pkg-config >/dev/null 2>&1 && pkg-config --exists libraw_r; then
  RAW_FEATURES="--features libraw"
  if [ -n "$APP_FEATURES" ]; then
    APP_FEATURES="$APP_FEATURES,libraw"
  else
    APP_FEATURES="libraw"
  fi
fi

if [ -n "$APP_FEATURES" ]; then
  (cd "$ROOT" && cargo build --release -p mirume-app --features "$APP_FEATURES")
else
  (cd "$ROOT" && cargo build --release -p mirume-app)
fi
(cd "$ROOT" && cargo build --release -p mirume-raw --bin mirume-raw-worker $RAW_FEATURES)

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)

if [ "$RELEASE_CHANNEL" -eq 1 ]; then
  APP="$ROOT/build/Mirume.app"
  BUNDLE_ID="wtf.laux.Mirume"
  DISPLAY_NAME="Mirume"
  MIN_MACOS="14.0"
else
  APP="$ROOT/build/Mirume Rust Preview.app"
  BUNDLE_ID="wtf.laux.Mirume.rust-preview"
  DISPLAY_NAME="Mirume (Rust preview)"
  MIN_MACOS="13.0"
fi

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"
cp "$ROOT/build/target/release/mirume" "$APP/Contents/MacOS/mirume"
cp "$ROOT/build/target/release/mirume-raw-worker" "$APP/Contents/MacOS/mirume-raw-worker"

if [ -d "$ROOT/App/Mirume/Resources/FilmLuts" ]; then
  rm -rf "$APP/Contents/Resources/FilmLuts"
  cp -R "$ROOT/App/Mirume/Resources/FilmLuts" "$APP/Contents/Resources/FilmLuts"
fi
if [ -f "$ROOT/Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin" ]; then
  cp "$ROOT/Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin" "$APP/Contents/Resources/LookMatch2Bv3.bin"
fi
if [ -f "$ROOT/App/Mirume/Resources/AppIcon.icns" ]; then
  cp "$ROOT/App/Mirume/Resources/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
fi

if [ "$RELEASE_CHANNEL" -eq 1 ] && [ -n "$SPARKLE_FW" ] && [ -d "$SPARKLE_FW" ]; then
  ditto "$SPARKLE_FW" "$APP/Contents/Frameworks/Sparkle.framework"
fi

ICON_KEY=""
if [ -f "$APP/Contents/Resources/AppIcon.icns" ]; then
  ICON_KEY='  <key>CFBundleIconFile</key><string>AppIcon</string>'
fi

DOC_TYPES='  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Mirume Project</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Owner</string>
      <key>LSItemContentTypes</key><array><string>wtf.laux.mirume.project</string></array>
      <key>CFBundleTypeExtensions</key><array><string>mirume</string></array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Mirume Style</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Owner</string>
      <key>LSItemContentTypes</key><array><string>wtf.laux.mirume.style</string></array>
      <key>CFBundleTypeExtensions</key><array><string>mirumestyle</string></array>
    </dict>
  </array>'

SPARKLE_KEYS=""
if [ "$RELEASE_CHANNEL" -eq 1 ]; then
  SPARKLE_KEYS='  <key>SUFeedURL</key><string>https://github.com/marcolaux/mirume/releases/latest/download/appcast.xml</string>
  <key>SUPublicEDKey</key><string>bzTDpZkT98/YeAzK3/HTLWqr3sekC9MTvV7SnuavsAM=</string>
  <key>SUEnableAutomaticChecks</key><true/>
  <key>UTExportedTypeDeclarations</key>
  <array>
    <dict>
      <key>UTTypeIdentifier</key><string>wtf.laux.mirume.project</string>
      <key>UTTypeDescription</key><string>Mirume Project</string>
      <key>UTTypeConformsTo</key><array><string>public.data</string><string>public.database</string></array>
      <key>UTTypeTagSpecification</key><dict><key>public.filename-extension</key><array><string>mirume</string></array></dict>
    </dict>
    <dict>
      <key>UTTypeIdentifier</key><string>wtf.laux.mirume.style</string>
      <key>UTTypeDescription</key><string>Mirume Style</string>
      <key>UTTypeConformsTo</key><array><string>public.json</string></array>
      <key>UTTypeTagSpecification</key><dict><key>public.filename-extension</key><array><string>mirumestyle</string></array></dict>
    </dict>
  </array>'
fi

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleName</key><string>Mirume</string>
  <key>CFBundleDisplayName</key><string>$DISPLAY_NAME</string>
  <key>CFBundleExecutable</key><string>mirume</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>de</string></array>
  <key>LSMinimumSystemVersion</key><string>$MIN_MACOS</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.photography</string>
$ICON_KEY
$DOC_TYPES
$SPARKLE_KEYS
</dict>
</plist>
EOF

# Inside-out code signing (including Sparkle's nested XPC services & helpers when bundled).
SIGN_FLAGS="--force"
if [ "$SIGN_IDENTITY" != "-" ]; then
  SIGN_FLAGS="--force --options runtime --timestamp"
fi
if [ -d "$APP/Contents/Frameworks/Sparkle.framework" ]; then
  for nested in \
    "$APP/Contents/Frameworks/Sparkle.framework/Versions/B/XPCServices/Installer.xpc" \
    "$APP/Contents/Frameworks/Sparkle.framework/Versions/B/XPCServices/Downloader.xpc" \
    "$APP/Contents/Frameworks/Sparkle.framework/Versions/B/Autoupdate" \
    "$APP/Contents/Frameworks/Sparkle.framework/Versions/B/Updater.app" \
    "$APP/Contents/Frameworks/Sparkle.framework"
  do
    if [ -e "$nested" ]; then
      codesign $SIGN_FLAGS --sign "$SIGN_IDENTITY" "$nested" >/dev/null 2>&1
    fi
  done
fi
codesign $SIGN_FLAGS --sign "$SIGN_IDENTITY" "$APP/Contents/MacOS/mirume-raw-worker" >/dev/null 2>&1
codesign $SIGN_FLAGS --sign "$SIGN_IDENTITY" "$APP" >/dev/null 2>&1
echo "$APP"
