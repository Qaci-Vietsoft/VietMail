#!/usr/bin/env bash
# Joins the Apple silicon and Intel release builds into dist/VietMail.app and zips it, with the CLI
# and the MCP gateway beside the desktop app as in the Windows package.
# Usage, on macOS:
#   cargo build --release --locked --target aarch64-apple-darwin --target x86_64-apple-darwin \
#     -p vietmail-ui-egui -p vietmail-cli -p vietmail-mcp
#   scripts/package-macos.sh
#
# The app is signed ad hoc only (no Apple Developer ID, not notarised): a downloaded copy must be
# allowed once in System Settings > Privacy & Security. Without the hardened runtime the microphone
# needs only its usage text in Info.plist; with it (`codesign --options runtime`, for notarisation)
# also the entitlement com.apple.security.device.audio-input.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
app=dist/VietMail.app
# The package name VietSoft uses for every app; this one also runs on Intel.
zip="vietmail-$version-macos-arm64.zip"

rm -rf "$app" "dist/$zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
for name in vietmail-desktop vietmail-cli vietmail-mcp; do
    program="$app/Contents/MacOS/$name"
    lipo -create -output "$program" "target/aarch64-apple-darwin/release/$name" "target/x86_64-apple-darwin/release/$name"
    lipo "$program" -verify_arch arm64 x86_64
done
# The icon is the logo that `icons::logo` draws, on Apple's icon grid.
cp crates/ui-egui/assets/vietmail.icns "$app/Contents/Resources/"
cp crates/ui-egui/assets/fonts/OFL-be-vietnam-pro.txt THIRD-PARTY-NOTICES.md "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>VietMail</string>
    <key>CFBundleDisplayName</key><string>VietMail</string>
    <key>CFBundleIdentifier</key><string>vn.vietsoft.vietmail</string>
    <key>CFBundleExecutable</key><string>vietmail-desktop</string>
    <key>CFBundleIconFile</key><string>vietmail</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>CFBundleDevelopmentRegion</key><string>vi</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
    <key>LSMinimumSystemVersion</key><string>${MACOSX_DEPLOYMENT_TARGET:-11.0}</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>VietMail dùng micrô khi bạn bật Đọc chính tả để viết thư bằng giọng nói.</string>
    <key>NSSpeechRecognitionUsageDescription</key><string>VietMail chuyển lời bạn đọc thành chữ trong thư. Nếu máy Mac không tự nhận dạng được, giọng nói của bạn được gửi đến máy chủ của Apple.</string>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app/Contents/MacOS/vietmail-cli" "$app/Contents/MacOS/vietmail-mcp"
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app"
cd dist
ditto -c -k --keepParent VietMail.app "$zip"
shasum -a 256 "$zip" | tee SHA256SUMS-macos.txt
