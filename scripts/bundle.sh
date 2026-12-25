#!/bin/bash
# Build Hotline and assemble a self-contained macOS app bundle.
#   scripts/bundle.sh            release build -> dist/Hotline.app
#   scripts/bundle.sh debug      debug build   -> dist/Hotline.app
set -euo pipefail
cd "$(dirname "$0")/.."

profile="${1:-release}"
if [ "$profile" = "release" ]; then cargo build --release; else cargo build; fi

app="dist/Hotline.app"
version="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$profile/hotline" "$app/Contents/MacOS/Hotline"
# A resource name the retired art never used, so no cached icon path matches it.
cp assets/Hotline.icns "$app/Contents/Resources/HotlineGhost.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Hotline</string>
  <key>CFBundleDisplayName</key><string>Hotline</string>
  <key>CFBundleIdentifier</key><string>app.hotline.mac</string>
  <key>CFBundleExecutable</key><string>Hotline</string>
  <key>CFBundleIconFile</key><string>HotlineGhost</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.social-networking</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Hotline uses the microphone for calls and to record voice and video messages.</string>
  <key>NSCameraUsageDescription</key><string>Hotline uses the camera for video calls and to record video messages.</string>
  <key>NSLocationUsageDescription</key><string>Hotline uses your location only when you choose to send it or share it live in a chat.</string>
  <key>NSLocationWhenInUseUsageDescription</key><string>Hotline uses your location only when you choose to send it or share it live in a chat.</string>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key><string>app.hotline.mac.telegram-link</string>
      <key>CFBundleURLSchemes</key><array><string>tg</string></array>
      <key>CFBundleTypeRole</key><string>Viewer</string>
    </dict>
  </array>
</dict>
</plist>
PLIST

# Ad-hoc signature for local runs; scripts/package.sh re-signs for distribution.
codesign --force --sign - --entitlements scripts/entitlements.plist "$app" >/dev/null 2>&1 || true
echo "Built $app"
