#!/bin/bash
# Build a stand-alone, remote-only macOS client. The destination is part of
# the signature and is available before even the first window opens.
set -euo pipefail
if [[ ( $# != 2 && $# != 3 ) || $2 != /*.app || -e $2 || -L $2 ]]; then
    echo 'Usage: build.sh https://computer.tailnet.ts.net:7337 "/absolute/new/path/NB Code.app"' >&2
    exit 2
fi
server=$1
local_app=${3:-}
if [[ $server == --choose ]]; then
    [[ $local_app == /*.app && -x "$local_app/Contents/MacOS/nbd" &&
       -x "$local_app/Contents/MacOS/nb-code-desktop" && -f "$local_app/Contents/Resources/dist/index.html" ]] ||
       { echo "Choose mode requires a complete local NB Code app." >&2; exit 2; }
    codesign --verify --deep --strict "$local_app"
elif [[ $# != 2 ]]; then
    echo "Pinned clients cannot bundle a server." >&2
    exit 2
fi
out=$2
cd "$(dirname "$0")"
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
app="$temp/NB Code.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
exe="$app/Contents/MacOS/NBCodeRemote"
if [[ $server == --choose ]]; then
    swiftc -parse-as-library -O -D CHOOSER Server.swift Startup.swift main.swift -o "$exe"
    mkdir -p "$app/Contents/Helpers"
    ditto "$local_app" "$app/Contents/Helpers/NB Code Local.app"
else
    swiftc -parse-as-library -O Server.swift main.swift -o "$exe"
fi
cp ../icons/icon.icns "$app/Contents/Resources/icon.icns"
version=$(plutil -extract version raw -o - ../tauri.conf.json)
plist="$app/Contents/Info.plist"
plutil -create xml1 "$plist"
put() { plutil -insert "$1" -string "$2" "$plist"; }
put CFBundleExecutable NBCodeRemote
put CFBundleIdentifier com.norfbay.nbcode.remote
put CFBundleName "NB Code"
put CFBundleDisplayName "NB Code"
put CFBundleIconFile icon.icns
put CFBundlePackageType APPL
put CFBundleShortVersionString "$version"
put CFBundleVersion "$version"
put NSPrincipalClass NSApplication
put NSMicrophoneUsageDescription "Use the microphone for dictation in NB Code."
if [[ $server != --choose ]]; then put NBServerOrigin "$server"; fi
plutil -insert NSHighResolutionCapable -bool true "$plist"
plutil -lint "$plist"
# Signing locally requires no distribution identity.
codesign --force --sign - --options runtime --timestamp=none "$app"
codesign --verify --strict "$app"
if [[ $server != --choose ]]; then "$exe" --check-server >/dev/null; fi
ditto "$app" "$out"
codesign --verify --strict "$out"
