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
SKIP_BUILD=0
SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
SPARKLE_FW="${SPARKLE_FRAMEWORK:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --release-channel) RELEASE_CHANNEL=1 ;;
    --skip-build) SKIP_BUILD=1 ;;
    --sign) shift; SIGN_IDENTITY="$1" ;;
    --sparkle) shift; SPARKLE_FW="$1" ;;
    *) echo "usage: $0 [--release-channel] [--skip-build] [--sign <identity>] [--sparkle <Sparkle.framework>]" >&2; exit 2 ;;
  esac
  shift
done

if [ "$SKIP_BUILD" -eq 0 ]; then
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
fi

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
# Read monotonic numeric CFBundleVersion from packaging/version.env (overridable via env).
if [ -z "${MIRUME_BUILD_NUMBER:-}" ] && [ -f "$ROOT/packaging/version.env" ]; then
  # shellcheck disable=SC1091
  . "$ROOT/packaging/version.env"
fi
BUILD_NUMBER="${MIRUME_BUILD_NUMBER:-10}"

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

list_linked_deps() {
  own_id=$(otool -D "$1" 2>/dev/null | sed -n '2p')
  otool -L "$1" | awk -v own_id="$own_id" '
    !/^\t/ { skipped_id = 0; next }
    {
      line = $0
      sub(/^\t+/, "", line)
      sub(/ \([^()]*\)$/, "", line)
      if (!skipped_id && own_id != "" && line == own_id) {
        skipped_id = 1
        next
      }
      print line
    }
  '
}

is_bundlable_dep() {
  case "$1" in
    /System/*|/usr/lib/*|@executable_path/*|@loader_path/*)
      return 1
      ;;
    @rpath/*.framework/*)
      return 1
      ;;
    /opt/homebrew/*|/usr/local/*|@rpath/*)
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

resolve_non_system_dep() {
  dep_path="$1"
  ref_bin="$2"
  macos_dir="$3"
  case "$dep_path" in
    /opt/homebrew/*|/usr/local/*)
      if [ -f "$dep_path" ]; then
        printf '%s\n' "$dep_path"
        return 0
      fi
      ;;
    @rpath/*)
      rel="${dep_path#@rpath/}"
      dep_base=$(basename "$rel")
      ref_own_id=$(otool -D "$ref_bin" 2>/dev/null | sed -n '2p')
      case "$ref_own_id" in
        /*)
          orig_dir=$(dirname "$ref_own_id")
          if [ -f "$orig_dir/$rel" ]; then
            printf '%s\n' "$orig_dir/$rel"
            return 0
          fi
          if [ -f "$orig_dir/$dep_base" ]; then
            printf '%s\n' "$orig_dir/$dep_base"
            return 0
          fi
          ;;
      esac
      rpaths=$(otool -l "$ref_bin" 2>/dev/null | awk '
        $1 == "cmd" && $2 == "LC_RPATH" { in_rp = 1; next }
        in_rp && $1 == "path" {
          line = $0
          sub(/^[[:space:]]*path[[:space:]]+/, "", line)
          sub(/[[:space:]]*\(offset [0-9]+\)$/, "", line)
          print line
          in_rp = 0
        }
      ')
      found_rp=""
      while IFS= read -r rp; do
        [ -n "$rp" ] || continue
        case "$rp" in
          @executable_path*) rp="$macos_dir${rp#@executable_path}" ;;
          @loader_path*) rp="$(dirname "$ref_bin")${rp#@loader_path}" ;;
        esac
        if [ -f "$rp/$rel" ]; then
          found_rp="$rp/$rel"
          break
        fi
        if [ -f "$rp/$dep_base" ]; then
          found_rp="$rp/$dep_base"
          break
        fi
      done <<EOF
$rpaths
EOF
      if [ -n "$found_rp" ]; then
        printf '%s\n' "$found_rp"
        return 0
      fi
      for candidate in \
        "/opt/homebrew/lib/$rel" \
        "/opt/homebrew/lib/$dep_base" \
        /opt/homebrew/opt/*/lib/"$rel" \
        /opt/homebrew/opt/*/lib/"$dep_base" \
        "/usr/local/lib/$rel" \
        "/usr/local/lib/$dep_base" \
        /usr/local/opt/*/lib/"$rel" \
        /usr/local/opt/*/lib/"$dep_base"
      do
        if [ -f "$candidate" ]; then
          printf '%s\n' "$candidate"
          return 0
        fi
      done
      ;;
  esac
  return 1
}

run_install_name_tool() {
  if ! int_err=$(install_name_tool "$@" 2>&1); then
    printf '%s\n' "$int_err" >&2
    exit 1
  fi
}

bundle_non_system_dylibs() {
  app_dir="$1"
  macos_dir="$app_dir/Contents/MacOS"
  fw_dir="$app_dir/Contents/Frameworks"
  mkdir -p "$fw_dir"

  copied_list=" "
  changed=1
  while [ "$changed" -eq 1 ]; do
    changed=0
    for target in \
      "$macos_dir/mirume" \
      "$macos_dir/mirume-raw-worker" \
      "$fw_dir"/*.dylib
    do
      [ -f "$target" ] || continue
      deps=$(list_linked_deps "$target")
      while IFS= read -r dep; do
        [ -n "$dep" ] || continue
        if ! is_bundlable_dep "$dep"; then
          continue
        fi
        dep_base=$(basename "$dep")
        case "$copied_list" in
          *" $dep_base "*) continue ;;
        esac
        if ! src_dylib=$(resolve_non_system_dep "$dep" "$target" "$macos_dir"); then
          echo "bundle-mac.sh: failed to resolve non-system dylib '$dep' referenced by '$target'" >&2
          exit 1
        fi
        dst_dylib="$fw_dir/$dep_base"
        if [ -e "$dst_dylib" ]; then
          chmod u+w "$dst_dylib" 2>/dev/null || true
        fi
        cp -fL "$src_dylib" "$dst_dylib"
        chmod 755 "$dst_dylib"
        copied_list="$copied_list$dep_base "
        changed=1
      done <<EOF
$deps
EOF
    done
  done

  for dylib in "$fw_dir"/*.dylib; do
    [ -f "$dylib" ] || continue
    chmod 755 "$dylib"
    own_base=$(basename "$dylib")
    run_install_name_tool -id "@executable_path/../Frameworks/$own_base" "$dylib"
    deps=$(list_linked_deps "$dylib")
    while IFS= read -r old_dep; do
      [ -n "$old_dep" ] || continue
      if ! is_bundlable_dep "$old_dep"; then
        continue
      fi
      dep_base=$(basename "$old_dep")
      run_install_name_tool -change "$old_dep" "@executable_path/../Frameworks/$dep_base" "$dylib"
    done <<EOF
$deps
EOF
  done

  for bin in "$macos_dir/mirume" "$macos_dir/mirume-raw-worker"; do
    [ -f "$bin" ] || continue
    chmod 755 "$bin"
    deps=$(list_linked_deps "$bin")
    while IFS= read -r old_dep; do
      [ -n "$old_dep" ] || continue
      if ! is_bundlable_dep "$old_dep"; then
        continue
      fi
      dep_base=$(basename "$old_dep")
      run_install_name_tool -change "$old_dep" "@executable_path/../Frameworks/$dep_base" "$bin"
    done <<EOF
$deps
EOF
  done
}

verify_self_contained_bundle() {
  app_dir="$1"
  leaked=0
  for check_bin in \
    "$app_dir/Contents/MacOS/mirume" \
    "$app_dir/Contents/MacOS/mirume-raw-worker" \
    "$app_dir/Contents/Frameworks"/*.dylib
  do
    [ -f "$check_bin" ] || continue
    entries=$(otool -L "$check_bin" | awk '
      /^\t/ {
        line = $0
        sub(/^\t+/, "", line)
        sub(/ \([^()]*\)$/, "", line)
        print line
      }
    ')
    while IFS= read -r entry; do
      [ -n "$entry" ] || continue
      case "$entry" in
        /opt/homebrew/*|/usr/local/*)
          echo "bundle-mac.sh: leaked non-system install name '$entry' in '$check_bin'" >&2
          leaked=1
          ;;
        @rpath/*.dylib)
          echo "bundle-mac.sh: unrewritten @rpath dylib '$entry' in '$check_bin'" >&2
          leaked=1
          ;;
      esac
    done <<EOF
$entries
EOF
  done
  if [ "$leaked" -ne 0 ]; then
    echo "bundle-mac.sh: self-contained dylib verification failed" >&2
    exit 1
  fi
  codesign --verify --deep --strict "$app_dir"
}

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources/en.lproj" "$APP/Contents/Resources/de.lproj"
cp -f "$ROOT/build/target/release/mirume" "$APP/Contents/MacOS/mirume"
cp -f "$ROOT/build/target/release/mirume-raw-worker" "$APP/Contents/MacOS/mirume-raw-worker"
chmod 755 "$APP/Contents/MacOS/mirume" "$APP/Contents/MacOS/mirume-raw-worker"
bundle_non_system_dylibs "$APP"

if [ -d "$ROOT/App/Mirume/Resources/FilmLuts" ]; then
  mkdir -p "$APP/Contents/Resources/FilmLuts"
  ditto "$ROOT/App/Mirume/Resources/FilmLuts" "$APP/Contents/Resources/FilmLuts"
fi
if [ -f "$ROOT/Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin" ]; then
  cp -f "$ROOT/Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin" "$APP/Contents/Resources/LookMatch2Bv3.bin"
fi
if [ -f "$ROOT/packaging/icons/mirume.icns" ]; then
  cp -f "$ROOT/packaging/icons/mirume.icns" "$APP/Contents/Resources/AppIcon.icns"
elif [ -f "$ROOT/App/Mirume/Resources/AppIcon.icns" ]; then
  cp -f "$ROOT/App/Mirume/Resources/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
elif [ -f "$ROOT/docs/icon-1024.png" ] && command -v iconutil >/dev/null 2>&1 && command -v sips >/dev/null 2>&1; then
  ICONSET_DIR=$(mktemp -d "${TMPDIR:-/tmp}/mirume-icon.XXXXXX")/AppIcon.iconset
  mkdir -p "$ICONSET_DIR"
  for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$ROOT/docs/icon-1024.png" --out "$ICONSET_DIR/icon_${sz}x${sz}.png" >/dev/null 2>&1
    sz2=$((sz * 2))
    sips -z "$sz2" "$sz2" "$ROOT/docs/icon-1024.png" --out "$ICONSET_DIR/icon_${sz}x${sz}@2x.png" >/dev/null 2>&1
  done
  iconutil -c icns "$ICONSET_DIR" -o "$APP/Contents/Resources/AppIcon.icns" >/dev/null 2>&1 || true
  rm -rf "$(dirname "$ICONSET_DIR")"
fi

if [ "$RELEASE_CHANNEL" -eq 1 ]; then
  if [ -z "$SPARKLE_FW" ] && [ -x "$ROOT/scripts/fetch-sparkle.sh" ]; then
    SPARKLE_FW=$("$ROOT/scripts/fetch-sparkle.sh")
  fi
  if [ -n "$SPARKLE_FW" ] && [ -d "$SPARKLE_FW" ]; then
    rm -rf "$APP/Contents/Frameworks/Sparkle.framework"
    ditto "$SPARKLE_FW" "$APP/Contents/Frameworks/Sparkle.framework"
  fi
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
      <key>LSItemContentTypes</key><array><string>wtf.laux.mirume.project</string><string>wtf.laux.imagelancer.project</string></array>
      <key>CFBundleTypeExtensions</key><array><string>mirume</string><string>imagelancer</string></array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Mirume Style</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Owner</string>
      <key>LSItemContentTypes</key><array><string>wtf.laux.mirume.style</string><string>wtf.laux.imagelancer.style</string></array>
      <key>CFBundleTypeExtensions</key><array><string>mirumestyle</string><string>imagelancerstyle</string></array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Folder</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key><array><string>public.folder</string></array>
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
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleName</key><string>Mirume</string>
  <key>CFBundleDisplayName</key><string>$DISPLAY_NAME</string>
  <key>CFBundleExecutable</key><string>mirume</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$BUILD_NUMBER</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>de</string></array>
  <key>LSMinimumSystemVersion</key><string>$MIN_MACOS</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
  <key>NSSupportsAutomaticTermination</key><true/>
  <key>NSSupportsSuddenTermination</key><false/>
  <key>NSHumanReadableCopyright</key><string>Copyright © 2026 Marco Laux</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.photography</string>
$ICON_KEY
$DOC_TYPES
$SPARKLE_KEYS
</dict>
</plist>
EOF

# Inside-out code signing (bundled dylibs first, then Sparkle's nested XPC services & helpers, worker, and app).
SIGN_FLAGS="--force"
if [ "$SIGN_IDENTITY" != "-" ]; then
  SIGN_FLAGS="--force --options runtime --timestamp"
fi
for dylib in "$APP/Contents/Frameworks"/*.dylib; do
  if [ -f "$dylib" ]; then
    codesign $SIGN_FLAGS --sign "$SIGN_IDENTITY" "$dylib" >/dev/null 2>&1
  fi
done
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
ENTITLEMENTS_FLAGS=""
if [ "$SIGN_IDENTITY" != "-" ] && [ -f "$ROOT/App/Mirume/Mirume.entitlements" ]; then
  ENTITLEMENTS_FLAGS="--entitlements $ROOT/App/Mirume/Mirume.entitlements"
fi
codesign $SIGN_FLAGS --sign "$SIGN_IDENTITY" "$APP/Contents/MacOS/mirume-raw-worker" >/dev/null 2>&1
codesign $SIGN_FLAGS $ENTITLEMENTS_FLAGS --sign "$SIGN_IDENTITY" "$APP" >/dev/null 2>&1
verify_self_contained_bundle "$APP"
echo "$APP"
