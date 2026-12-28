#!/bin/sh
# Builds a release binary and wraps it in Rustymatter.app. `--install` copies it to /Applications.
set -e
cd "$(dirname "$0")"
# A fresh rustup install only puts cargo on PATH in new shells.
command -v cargo >/dev/null 2>&1 || { [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"; }
if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found: building Rustymatter needs the Rust toolchain." >&2
  echo "Install it with:" >&2
  echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
  echo "then run ./bundle.sh again. Or grab a ready-made build:" >&2
  echo "  https://github.com/AVMG20/rustymatter/releases" >&2
  exit 1
fi
if ! xcode-select -p >/dev/null 2>&1; then
  echo "Xcode command line tools not found. Install them with: xcode-select --install" >&2
  exit 1
fi
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release
APP=target/Rustymatter.app
[ -n "$CARGO_TARGET_DIR" ] && BIN="$CARGO_TARGET_DIR/release/rustymatter" || BIN=target/release/rustymatter
rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/rustymatter"
cp assets/icon/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
[ -d assets/sounds ] && cp -R assets/sounds "$APP/Contents/Resources/sounds"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Rustymatter</string>
  <key>CFBundleDisplayName</key><string>Rustymatter</string>
  <key>CFBundleIdentifier</key><string>dev.rustymatter.app</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleExecutable</key><string>rustymatter</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.social-networking</string>
  <key>NSHumanReadableCopyright</key><string>Rustymatter is not affiliated with Mattermost, Inc.</string>
  <key>NSUserNotificationAlertStyle</key><string>banner</string>
  <key>NSMicrophoneUsageDescription</key><string>Rustymatter uses the microphone in voice calls.</string>
  <key>NSAppTransportSecurity</key><dict><key>NSAllowsLocalNetworking</key><true/></dict>
  <key>CFBundleURLTypes</key><array>
    <dict><key>CFBundleURLName</key><string>Mattermost SSO callback</string><key>CFBundleURLSchemes</key><array><string>mmauth</string></array></dict>
    <dict><key>CFBundleURLName</key><string>Rustymatter link</string><key>CFBundleURLSchemes</key><array><string>rustymatter</string></array></dict>
  </array>
</dict></plist>
PLIST
codesign --force --deep -s - "$APP" >/dev/null 2>&1
echo "Built $APP"
if [ "$1" = "--install" ]; then
  rm -rf /Applications/Rustymatter.app && cp -R "$APP" /Applications/
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f /Applications/Rustymatter.app
  echo "Installed to /Applications"
fi
