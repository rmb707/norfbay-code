#!/usr/bin/env bash
# Builds `NB Code Screen.app`, the small program that sees and controls the Mac for agents, and has the chat of show and
# tell. macOS gives Screen Recording and Accessibility to an app by its name and signature, so with its own the permission
# outlasts updates of `nbd` and doesn't depend on what started it. Whoever calls this signs it.
#
# Usage: scripts/build-screen-helper.sh <folder>/NB\ Code\ Screen.app
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
SRC="$ROOT/crates/nb-core/native"
OUT="${1:?Usage: build-screen-helper.sh <output app>}"

TMP_DIR="$(dirname "$OUT")/.nb-screen-build.$$"
TMP="$TMP_DIR/$(basename "$OUT")"
trap 'rm -rf "$TMP_DIR"' EXIT
rm -rf "$TMP_DIR"
mkdir -p "$TMP/Contents/MacOS"

xcrun swiftc -O -target "$(uname -m)-apple-macos13.0" \
  "$SRC/main.swift" "$SRC/screen_helper.swift" "$SRC"/show/*.swift \
  -framework AppKit -framework ApplicationServices -framework AVFoundation -framework Carbon -framework CoreGraphics \
  -framework Foundation -framework QuartzCore -framework ScreenCaptureKit \
  -o "$TMP/Contents/MacOS/nb-screen"

cat > "$TMP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>nb-screen</string>
  <key>CFBundleIdentifier</key>
  <string>com.norfbay.nbcode.screen</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>NB Code Screen</string>
  <key>CFBundleDisplayName</key>
  <string>NB Code Screen</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key>
    <true/>
  </dict>
  <key>NSMicrophoneUsageDescription</key>
  <string>NB Code writes down what you say while the microphone button is on.</string>
</dict>
</plist>
PLIST

rm -rf "$OUT"
mkdir -p "$(dirname "$OUT")"
mv "$TMP" "$OUT"
