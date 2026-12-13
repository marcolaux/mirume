#!/bin/sh
# Wraps the Rust rewrite's release binary (plus the sandboxed mirume-raw-worker)
# in a macOS .app for trying it out:
#   scripts/rust/bundle-mac.sh            → build/Mirume Rust Preview.app
#   open "build/Mirume Rust Preview.app"
#
# Its own bundle id, so it never shares preferences, permissions or a Dock
# entry with the Swift app (wtf.laux.Mirume). Ad-hoc signed; not for
# distribution.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
export PATH="$HOME/.cargo/bin:$PATH"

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

APP="$ROOT/build/Mirume Rust Preview.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT/build/target/release/mirume" "$APP/Contents/MacOS/mirume"
cp "$ROOT/build/target/release/mirume-raw-worker" "$APP/Contents/MacOS/mirume-raw-worker"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>wtf.laux.Mirume.rust-preview</string>
  <key>CFBundleName</key><string>Mirume</string>
  <key>CFBundleDisplayName</key><string>Mirume (Rust preview)</string>
  <key>CFBundleExecutable</key><string>mirume</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>de</string></array>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.photography</string>
</dict>
</plist>
EOF

codesign --force --sign - "$APP" >/dev/null 2>&1
echo "$APP"
