#!/bin/bash
# Lets a Mac of yours keep the keys of the sign-ins for NB Code on this computer, which has no Secure Enclave.
#   scripts/keep-sign-ins-on-mac.sh NAME            sets up the Mac that `ssh NAME` reaches, or updates it
#   scripts/keep-sign-ins-on-mac.sh NAME --remove   takes it off again, with its keys. What they sealed stays closed for good.
# On the Mac itself, NAME is --here. It needs Xcode's command line tools there, and you logged in at its screen. Nothing runs as an
# administrator.
#
# Agents on this computer can use every SSH key that you can. So once this works, let the key do nothing else in that account of the
# Mac: put this before it in ~/.ssh/authorized_keys there, and update from the Mac itself after that.
#   restrict,command="'Library/Application Support/NB Code Sign-ins/NB Code Sign-ins.app/Contents/MacOS/nb-keeper' relay"
set -euo pipefail
cd "$(dirname "$0")/.."
mac=${1:?the name of the Mac, as ssh knows it}
case $mac in
  --here) reach=(env -C "$HOME" bash -c) ;;
  -*) echo "not a name: $mac" >&2; exit 64 ;;
  *) reach=(ssh -o BatchMode=yes -o ConnectTimeout=10 -- "$mac") ;;
esac
name=ai.norfbay.nb-code.sign-ins

if [ "${2:-}" = --remove ]; then
  "${reach[@]}" "launchctl bootout gui/\$(id -u)/$name 2>/dev/null; rm -rf ~/'Library/Application Support/NB Code Sign-ins' ~/Library/LaunchAgents/$name.plist"
  echo "Removed from $mac. Take NB_SIGN_IN_MAC out of NB Code's settings too."
  exit
fi

[ "$("${reach[@]}" uname)" = Darwin ] || { echo "$mac is not a Mac" >&2; exit 1; }
tar -C crates/nb-core/native -cf - touch.swift keeper.swift | "${reach[@]}" "set -eu
name=$name
folder=\"\$HOME/Library/Application Support/NB Code Sign-ins\"
app=\"\$folder/NB Code Sign-ins.app\"
plist=\"\$HOME/Library/LaunchAgents/\$name.plist\"
launchctl print gui/\$(id -u) > /dev/null 2>&1 || { echo 'Nobody is logged in at the screen of this Mac' >&2; exit 1; }
xcode-select -p > /dev/null || { echo 'Install the command line tools first: xcode-select --install' >&2; exit 1; }
work=\$(mktemp -d); trap 'rm -rf \"\$work\"' EXIT
tar -C \"\$work\" -xf - && mv \"\$work/keeper.swift\" \"\$work/main.swift\"
xcrun swiftc -O -module-name NBKeeper -target \"\$(uname -m)-apple-macos13.0\" \"\$work/main.swift\" \"\$work/touch.swift\" -o \"\$work/nb-keeper\"
mkdir -p \"\$folder\" \"\$HOME/Library/LaunchAgents\"; chmod 700 \"\$folder\"
rm -rf \"\$app\"; mkdir -p \"\$app/Contents/MacOS\"
mv \"\$work/nb-keeper\" \"\$app/Contents/MacOS/nb-keeper\"
cat > \"\$app/Contents/Info.plist\" <<PLIST
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\"><dict>
<key>CFBundleIdentifier</key><string>\$name</string>
<key>CFBundleName</key><string>NB Code</string>
<key>CFBundleExecutable</key><string>nb-keeper</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST
codesign --force --options runtime --sign - \"\$app\" 2> /dev/null
cat > \"\$plist\" <<PLIST
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\"><dict>
<key>Label</key><string>\$name</string>
<key>ProgramArguments</key><array><string>\$app/Contents/MacOS/nb-keeper</string><string>listen</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
<key>LimitLoadToSessionType</key><string>Aqua</string>
</dict></plist>
PLIST
launchctl bootout gui/\$(id -u)/\$name 2> /dev/null && sleep 1
launchctl bootstrap gui/\$(id -u) \"\$plist\"
for i in 1 2 3 4 5 6 7 8 9 10; do [ -S \"\$folder/keeper.sock\" ] && break; sleep 0.3; done"

# The way NB Code goes: over SSH to the part that runs in the login session.
answer=$( (echo '{"op":"available"}'; sleep 5) | "${reach[@]}" "'Library/Application Support/NB Code Sign-ins/NB Code Sign-ins.app/Contents/MacOS/nb-keeper' relay" || true)
case $answer in
  *'"status":0'*) echo "$mac keeps sign-ins now. Tell NB Code with NB_SIGN_IN_MAC=$mac, in \"env\" of fleet.json, and restart it." ;;
  *) echo "$mac was set up but does not answer as it should: ${answer:-nothing}" >&2; exit 1 ;;
esac
