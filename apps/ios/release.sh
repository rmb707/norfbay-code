#!/usr/bin/env bash
# The archive and the .ipa for App Store Connect. Nothing is uploaded.
#   apps/ios/release.sh [where to build]
# Xcode signs with the developer account it is signed in to, and may register the app's ids there for that.
set -euo pipefail
cd "$(dirname "$0")"
build="${1:-$PWD/build}"
mkdir -p "$build"
# The project says the version of this checkout, even when nobody wrote it again after a release.
python3 generate_xcodeproj.py

rm -rf "$build/NBCode.xcarchive" "$build/export"
xcodebuild -project NBCode.xcodeproj -scheme NBCode -configuration Release -destination 'generic/platform=iOS' \
  -derivedDataPath "$build/derived" -archivePath "$build/NBCode.xcarchive" -allowProvisioningUpdates archive

cat >"$build/export.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>method</key><string>app-store-connect</string>
  <key>destination</key><string>export</string>
  <key>teamID</key><string>D683KUBD34</string>
  <key>signingStyle</key><string>automatic</string>
  <key>manageAppVersionAndBuildNumber</key><false/>
</dict></plist>
PLIST
xcodebuild -exportArchive -archivePath "$build/NBCode.xcarchive" -exportOptionsPlist "$build/export.plist" \
  -exportPath "$build/export" -allowProvisioningUpdates
echo "App: $(ls "$build"/export/*.ipa)"
