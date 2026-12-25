#!/usr/bin/env bash
# Puts a release build of vietmail-desktop into dist/VietMail.app and zips it.
# Usage (on macOS, after `cargo build --release -p vietmail-ui-egui`): scripts/package-macos.sh
#
# The app is signed ad hoc only (no Apple Developer ID, not notarised): a downloaded copy must be
# allowed once in System Settings > Privacy & Security.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
app=dist/VietMail.app
zip="dist/VietMail-v$version-macos-$arch.zip"

rm -rf "$app" "$zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/vietmail-desktop "$app/Contents/MacOS/"
cp THIRD-PARTY-NOTICES.md crates/ui-egui/assets/fonts/OFL-be-vietnam-pro.txt "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>VietMail</string>
    <key>CFBundleDisplayName</key><string>VietMail</string>
    <key>CFBundleIdentifier</key><string>vn.vietsoft.vietmail</string>
    <key>CFBundleExecutable</key><string>vietmail-desktop</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>CFBundleDevelopmentRegion</key><string>vi</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
    <key>LSMinimumSystemVersion</key><string>${MACOSX_DEPLOYMENT_TARGET:-11.0}</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" "$zip"
shasum -a 256 "$zip"
