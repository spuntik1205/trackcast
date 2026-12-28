#!/usr/bin/env bash
# Builds dist/Trackcast-macos-universal.tar.gz with Trackcast.app, which install.sh
# downloads. Needs both Apple Rust targets.
#
# Set MACOS_SIGN_IDENTITY to a "Developer ID Application" certificate to sign the app
# properly. Without it the app is only signed ad hoc.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

VERSION="$(sed -nE 's/^version *= *"([^"]+)"/\1/p' Cargo.toml | head -n1)"
export MACOSX_DEPLOYMENT_TARGET=11.0
TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
PROGRAMS=()
for target in "${TARGETS[@]}"; do
    cargo build --release --locked -p trackcast --target "$target"
    PROGRAMS+=("target/$target/release/trackcast")
done

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
APP="$STAGE/files/Trackcast.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" dist
lipo -create -output "$APP/Contents/MacOS/trackcast" "${PROGRAMS[@]}"
cp LICENSE "$APP/Contents/Resources/LICENSE"

if [[ -f assets/icon-macos.png ]]; then
    ICONS="$STAGE/Trackcast.iconset"
    mkdir "$ICONS"
    for size in 16 32 128 256 512; do
        sips -z "$size" "$size" assets/icon-macos.png --out "$ICONS/icon_${size}x${size}.png" >/dev/null
        sips -z $((size * 2)) $((size * 2)) assets/icon-macos.png --out "$ICONS/icon_${size}x${size}@2x.png" >/dev/null
    done
    iconutil -c icns "$ICONS" -o "$APP/Contents/Resources/Trackcast.icns"
fi

cat >"$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Trackcast</string>
    <key>CFBundleDisplayName</key><string>Trackcast</string>
    <key>CFBundleIdentifier</key><string>io.github.spuntik1205.trackcast</string>
    <key>CFBundleExecutable</key><string>trackcast</string>
    <key>CFBundleIconFile</key><string>Trackcast</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${VERSION}</string>
    <key>CFBundleVersion</key><string>${VERSION}</string>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleLocalizations</key><array><string>en</string><string>cs</string></array>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
    <key>NSMicrophoneUsageDescription</key><string>Trackcast records your voice for the lines you dub.</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

if [[ -n "${MACOS_SIGN_IDENTITY:-}" ]]; then
    codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$APP"
else
    # Apple silicon refuses to run apps without any signature.
    codesign --force --sign - "$APP"
fi
tar -czf dist/Trackcast-macos-universal.tar.gz -C "$STAGE/files" Trackcast.app
