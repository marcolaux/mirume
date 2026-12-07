#!/bin/sh
# Builds both apps, every time: build/Mirume.app (Release) and
# build/Debug/Mirume.app (Debug, bundle id wtf.laux.Mirume.debug,
# its own preferences). The scheme's post-action copies each signed .app out
# of DerivedData; see App/project.yml.
set -eu
cd "$(dirname "$0")/.."

(cd App && xcodegen generate --quiet)

XCCONFIG_ARGS=""
if [ -f App/Local.xcconfig ]; then
    XCCONFIG_ARGS="-xcconfig App/Local.xcconfig"
fi

for config in Release Debug; do
    echo "==> $config"
    # A DerivedData of its own per configuration. In a shared one the two
    # write the same GeneratedModuleMaps folder, so each build made the other
    # stale: Release recompiled every module from scratch on every run, 50 s
    # with nothing changed (measured 2026-11-09; 5 s apart).
    # ARCHS here as well as in project.yml: that one covers the app, this one
    # the package targets, and GRDB was still being compiled for Intel.
    # shellcheck disable=SC2086
    xcodebuild -project App/Mirume.xcodeproj -scheme Mirume \
        -configuration "$config" -derivedDataPath "build/DerivedData/$config" $XCCONFIG_ARGS -quiet build ARCHS=arm64
done

for app in build/Mirume.app build/Debug/Mirume.app; do
    codesign --verify --deep --strict "$app"
    printf '%s  %s\n' "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Contents/Info.plist")" "$app"
done
