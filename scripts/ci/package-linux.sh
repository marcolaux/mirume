#!/usr/bin/env bash
# Package Linux x86_64 release artifacts in CI:
#   1. Mirume-<version>-linux-x86_64.tar.gz   (standalone + Flatpak extra-data)
#   2. Mirume-<version>-linux-x86_64.AppImage (+ .zsync for AppImageUpdate)
#   3. latest-linux.json + SHA256SUMS-linux.txt
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$ROOT"

VERSION="${1:?usage: $0 <version> <build_number> <tag> [out_dir]}"
BUILD_NUMBER="${2:?missing build_number}"
TAG="${3:?missing tag}"
OUT_DIR="${4:-$ROOT/build/stage-linux}"
REPO="${GITHUB_REPO:-marcolaux/mirume}"
DATE_UTC="$(date -u +%F)"

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/build/target}/release"
MIRUME_BIN="$TARGET_DIR/mirume"
WORKER_BIN="$TARGET_DIR/mirume-raw-worker"

test -x "$MIRUME_BIN" || { echo "error: missing $MIRUME_BIN" >&2; exit 1; }
test -x "$WORKER_BIN" || { echo "error: missing $WORKER_BIN" >&2; exit 1; }

rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR"

WORK_DIR="$(mktemp -d "${RUNNER_TEMP:-/tmp}/mirume-linux-pkg.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

# Bundle non-core shared libraries (libturbojpeg, libraw_r, libgomp, liblcms2, etc.)
# while keeping core glibc / X11 / Wayland / Vulkan / DBus system libraries external
# so binaries stay portable across Linux distributions and inside Flatpak's 24.08 runtime.
bundle_extra_libs() {
  local lib_dir="$1"
  shift
  mkdir -p "$lib_dir"
  for bin in "$@"; do
    ldd "$bin" | awk '/=> \// { print $3 }' | while IFS= read -r so; do
      local base
      base="$(basename "$so")"
      case "$base" in
        libturbojpeg.so*|libraw_r.so*|libraw.so*|liblcms2.so*|libjasper.so*|libgomp.so*)
          if [ ! -f "$lib_dir/$base" ]; then
            cp -L "$so" "$lib_dir/$base"
            chmod 755 "$lib_dir/$base"
          fi
          ;;
      esac
    done
  done
}

# ---- 1. Standalone tar.gz (also used by Flatpak extra-data) ----
TAR_ROOT="$WORK_DIR/Mirume-${VERSION}-linux-x86_64"
mkdir -p "$TAR_ROOT/lib" "$TAR_ROOT/resources"
cp -f "$MIRUME_BIN" "$TAR_ROOT/mirume"
cp -f "$WORKER_BIN" "$TAR_ROOT/mirume-raw-worker"
chmod 755 "$TAR_ROOT/mirume" "$TAR_ROOT/mirume-raw-worker"

bundle_extra_libs "$TAR_ROOT/lib" "$TAR_ROOT/mirume" "$TAR_ROOT/mirume-raw-worker"
if command -v patchelf >/dev/null 2>&1; then
  patchelf --set-rpath '$ORIGIN/lib' "$TAR_ROOT/mirume"
  patchelf --set-rpath '$ORIGIN/lib' "$TAR_ROOT/mirume-raw-worker"
  for so in "$TAR_ROOT/lib"/*.so*; do
    [ -f "$so" ] && patchelf --set-rpath '$ORIGIN' "$so" || true
  done
fi

cp -R "$ROOT/App/Mirume/Resources/FilmLuts" "$TAR_ROOT/resources/FilmLuts"
cp -f "$ROOT/Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin" "$TAR_ROOT/resources/LookMatch2Bv3.bin"

TAR_FILE="$OUT_DIR/Mirume-${VERSION}-linux-x86_64.tar.gz"
tar -C "$WORK_DIR" -czf "$TAR_FILE" "Mirume-${VERSION}-linux-x86_64"

# Verify the tarball holds the binaries & bundled assets (here-string avoids EPIPE under pipefail).
TAR_LIST="$(tar -tzf "$TAR_FILE")"
grep -qx "Mirume-${VERSION}-linux-x86_64/mirume" <<< "$TAR_LIST"
grep -qx "Mirume-${VERSION}-linux-x86_64/mirume-raw-worker" <<< "$TAR_LIST"
grep -qx "Mirume-${VERSION}-linux-x86_64/resources/FilmLuts/manifest.json" <<< "$TAR_LIST"
grep -qx "Mirume-${VERSION}-linux-x86_64/resources/LookMatch2Bv3.bin" <<< "$TAR_LIST"

# ---- 2. AppImage (with embedded AppImageUpdate zsync info + native in-app updater) ----
APPDIR="$WORK_DIR/Mirume.AppDir"
mkdir -p \
  "$APPDIR/usr/bin" \
  "$APPDIR/usr/lib" \
  "$APPDIR/usr/share/mirume" \
  "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/metainfo" \
  "$APPDIR/usr/share/mime/packages" \
  "$APPDIR/usr/share/icons/hicolor/512x512/apps" \
  "$APPDIR/usr/share/icons/hicolor/256x256/apps" \
  "$APPDIR/usr/share/icons/hicolor/128x128/apps"

cp -f "$MIRUME_BIN" "$APPDIR/usr/bin/mirume"
cp -f "$WORKER_BIN" "$APPDIR/usr/bin/mirume-raw-worker"
chmod 755 "$APPDIR/usr/bin/mirume" "$APPDIR/usr/bin/mirume-raw-worker"
cp -a "$TAR_ROOT/lib/." "$APPDIR/usr/lib/" 2>/dev/null || true
if command -v patchelf >/dev/null 2>&1; then
  patchelf --set-rpath '$ORIGIN/../lib' "$APPDIR/usr/bin/mirume"
  patchelf --set-rpath '$ORIGIN/../lib' "$APPDIR/usr/bin/mirume-raw-worker"
fi

cp -R "$ROOT/App/Mirume/Resources/FilmLuts" "$APPDIR/usr/share/mirume/FilmLuts"
cp -f "$ROOT/Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin" "$APPDIR/usr/share/mirume/LookMatch2Bv3.bin"

cp -f "$ROOT/packaging/linux/wtf.laux.Mirume.desktop" "$APPDIR/wtf.laux.Mirume.desktop"
cp -f "$ROOT/packaging/linux/wtf.laux.Mirume.desktop" "$APPDIR/usr/share/applications/wtf.laux.Mirume.desktop"
cp -f "$ROOT/packaging/linux/wtf.laux.Mirume.xml" "$APPDIR/usr/share/mime/packages/wtf.laux.Mirume.xml"
sed "s/@VERSION@/$VERSION/g; s/@DATE@/$DATE_UTC/g" \
  "$ROOT/packaging/linux/wtf.laux.Mirume.metainfo.xml" \
  > "$APPDIR/usr/share/metainfo/wtf.laux.Mirume.metainfo.xml"

cp -f "$ROOT/packaging/icons/mirume-256.png" "$APPDIR/wtf.laux.Mirume.png"
cp -f "$ROOT/packaging/icons/mirume-256.png" "$APPDIR/.DirIcon"
cp -f "$ROOT/packaging/icons/mirume-512.png" "$APPDIR/usr/share/icons/hicolor/512x512/apps/wtf.laux.Mirume.png"
cp -f "$ROOT/packaging/icons/mirume-256.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/wtf.laux.Mirume.png"
cp -f "$ROOT/packaging/icons/mirume-128.png" "$APPDIR/usr/share/icons/hicolor/128x128/apps/wtf.laux.Mirume.png"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
set -eu
HERE="$(dirname "$(readlink -f "$0")")"
export MIRUME_RESOURCES_DIR="$HERE/usr/share/mirume"
if [ -d "$HERE/usr/lib" ]; then
  export LD_LIBRARY_PATH="$HERE/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
exec "$HERE/usr/bin/mirume" "$@"
EOF
chmod 755 "$APPDIR/AppRun"

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$APPDIR/wtf.laux.Mirume.desktop"
fi

# Fetch appimagetool if not preinstalled.
APPIMAGETOOL="$(command -v appimagetool || true)"
if [ -z "$APPIMAGETOOL" ]; then
  APPIMAGETOOL="$WORK_DIR/appimagetool-x86_64.AppImage"
  curl -fsSL -o "$APPIMAGETOOL" \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
  chmod +x "$APPIMAGETOOL"
fi

APPIMAGE_FILE="$OUT_DIR/Mirume-${VERSION}-linux-x86_64.AppImage"
UPDATE_INFO="gh-releases-zsync|${REPO%/*}|${REPO#*/}|latest|Mirume-*-linux-x86_64.AppImage.zsync"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL" \
  --no-appstream \
  -u "$UPDATE_INFO" \
  "$APPDIR" \
  "$APPIMAGE_FILE"

chmod 755 "$APPIMAGE_FILE"
# Move generated .zsync beside the AppImage if appimagetool wrote it in CWD.
if [ -f "Mirume-${VERSION}-linux-x86_64.AppImage.zsync" ]; then
  mv -f "Mirume-${VERSION}-linux-x86_64.AppImage.zsync" "$OUT_DIR/"
fi

# ---- 3. Generate latest-linux.json + SHA256SUMS-linux.txt ----
python3 "$ROOT/scripts/ci/make-update-manifest.py" generate \
  --repo "$REPO" \
  --version "$VERSION" \
  --build "$BUILD_NUMBER" \
  --tag "$TAG" \
  --out-dir "$OUT_DIR" \
  --manifest "latest-linux.json" \
  --sums "SHA256SUMS-linux.txt" \
  --asset "appimage=$APPIMAGE_FILE" \
  --asset "tarball=$TAR_FILE"

ls -lh "$OUT_DIR"
