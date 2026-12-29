#!/usr/bin/env bash
# Runs install.sh for real against a release served from this computer, in clean home folders: under sh, dash
# and bash, with everything that has to make it refuse. Then package-release.py --check against broken folders.
#
#   scripts/test-installers.sh [app or AppImage]
#
# On a Mac it needs an NB Code.app that NorfBay signed (default: the one in /Applications, which is only read):
# nothing else passes the installer's check. On Linux it makes its own stand-in, or takes a real AppImage.
# The stub programs are written with their $ kept, and ~ is only said to people.
# shellcheck disable=SC2016,SC2088
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
OS=$(uname -s)
WORK=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/nb-installer-test.XXXXXX")" && pwd -P)
SERVER=""
SLEEPER=""
clean_up() {
  # Waiting for it keeps bash from reporting the killed server after the result.
  [ -z "$SERVER" ] || { kill "$SERVER" 2>/dev/null && wait "$SERVER" 2>/dev/null; } || true
  [ -z "$SLEEPER" ] || kill "$SLEEPER" 2>/dev/null || true
  rm -rf "$WORK"
}
trap clean_up EXIT

failed() {
  echo "FAIL: $*" >&2
  echo "--- output of the last run:" >&2
  cat "$WORK/output" >&2 2>/dev/null || true
  exit 1
}

# --- A release, served from here ---
case "$OS" in
  Darwin)
    GIVEN="${1:-/Applications/NB Code.app}"
    VERSION=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$GIVEN/Contents/Info.plist")
    ;;
  Linux)
    GIVEN="${1:-}"
    VERSION=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["latest"]["stable"])' "$ROOT/releases/manifest.json")
    # A real AppImage belongs to the tester release, whatever main is at.
    VERSION="${NB_TEST_VERSION:-$VERSION}"
    ;;
  *) echo "There is no installer for $OS." >&2; exit 2 ;;
esac

WWW="$WORK/www"
RELEASE="$WWW/download/v$VERSION"
mkdir -p "$RELEASE" "$WORK/build" "$WORK/stubs"

# Files that say which version they are, as far as package-release.py asks.
python3 - "$RELEASE" "$VERSION" <<'PY'
import io, sys, tarfile
from pathlib import Path
folder, version = Path(sys.argv[1]), sys.argv[2]
(folder / "NB-Code-windows-x64-setup.exe").write_bytes(f"MZ ProductVersion\0{version}\0".encode("utf-16-le"))
control = io.BytesIO()
with tarfile.open(fileobj=control, mode="w:gz") as archive:
    text = f"Package: nb-code\nVersion: {version}\n".encode()
    info = tarfile.TarInfo("control")
    info.size = len(text)
    archive.addfile(info, io.BytesIO(text))
data = control.getvalue()
header = f"{'control.tar.gz':<16}{0:<12}{0:<6}{0:<6}{100644:<8}{len(data):<10}`\n".encode()
(folder / "NB-Code-linux-x64.deb").write_bytes(b"!<arch>\n" + header + data + b"\n" * (len(data) % 2))
(folder / "NB-Code-macos-arm64.dmg").write_bytes(b"disk image")
PY

# A stand-in for the Mac app, also what an older or a wrong one looks like.
stand_in_app() { # folder, version
  mkdir -p "$1/NB Code.app/Contents/MacOS"
  printf '<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleShortVersionString</key><string>%s</string></dict></plist>' "$2" \
    >"$1/NB Code.app/Contents/Info.plist"
  printf '#!/bin/sh\necho stand-in\n' >"$1/NB Code.app/Contents/MacOS/nbd"
  chmod +x "$1/NB Code.app/Contents/MacOS/nbd"
}
pack_app() { # folder that holds NB Code.app
  COPYFILE_DISABLE=1 tar -czf "$RELEASE/NB-Code-macos-arm64.tar.gz" -C "$1" "NB Code.app"
}
# A stand-in AppImage: it unpacks itself like one, its programs are real ones for `ldd`, and its AppRun looks
# for its own files beside the name it was started by, as the real one does.
stand_in_appimage() {
  cat >"$RELEASE/NB-Code-linux-x64.AppImage" <<'EOF'
#!/bin/sh
[ "$1" = --appimage-extract ] || exit 1
mkdir -p squashfs-root/usr/bin
cp /bin/true squashfs-root/usr/bin/nbd
cp /bin/true squashfs-root/usr/bin/blood-browser
printf '#!/bin/sh\n. "$(readlink -f "$(dirname "$0")")/hook"\necho started >>"$HOME/started"\n' >squashfs-root/AppRun
: >squashfs-root/hook
chmod +x squashfs-root/AppRun
echo icon >squashfs-root/.DirIcon
EOF
}

if [ "$OS" = Darwin ]; then
  mkdir "$WORK/signed"
  ditto "$GIVEN" "$WORK/signed/NB Code.app"
  pack_app "$WORK/signed"
  stand_in_appimage
else
  stand_in_app "$WORK/build" "$VERSION"
  pack_app "$WORK/build"
  if [ -n "$GIVEN" ]; then cp "$GIVEN" "$RELEASE/NB-Code-linux-x64.AppImage"; else stand_in_appimage; fi
fi

python3 -I "$ROOT/scripts/installer-test-server.py" "$WWW" "$WORK/port" "$WORK/requests" &
SERVER=$!
for _ in $(seq 100); do [ -s "$WORK/port" ] && break; sleep 0.1; done
BASE="http://127.0.0.1:$(cat "$WORK/port")"
: >"$WORK/requests"

fill() { python3 -I "$ROOT/scripts/package-release.py" "$VERSION" "$RELEASE" --releases "$BASE/download" "$@"; }
fill >/dev/null
if [ "$OS" = Linux ] && [ -z "$GIVEN" ]; then
  # Pin the stand-in instead of a release engine. A real AppImage always uses the release's checksum.
  browser_sum=$(sha256sum </bin/true)
  sed "s/^  sha_browser=.*/  sha_browser=\"${browser_sum%% *}\"/" "$RELEASE/install.sh" >"$WORK/fixture.sh"
  mv "$WORK/fixture.sh" "$RELEASE/install.sh"
fi
cp "$RELEASE/install.sh" "$WORK/install.sh"
cp "$RELEASE/NB-Code-macos-arm64.tar.gz" "$WORK/good.tar.gz"
cp "$RELEASE/NB-Code-linux-x64.AppImage" "$WORK/good.AppImage"
if [ "$OS" = Darwin ]; then APP_FILE="NB-Code-macos-arm64.tar.gz"; else APP_FILE="NB-Code-linux-x64.AppImage"; fi

# --- One run of the installer ---
# On a Mac it also may not write where the real NB Code is, whatever a mistake in a test would ask for.
GUARD=()
if [ "$OS" = Darwin ]; then
  GUARD=(sandbox-exec -p "(version 1)(allow default)(deny file-write* (subpath \"/Applications\") (subpath \"$HOME/.nb-code\"))(allow process-exec (literal \"/bin/ps\") (with no-sandbox))")
  printf '#!/bin/sh\necho "$@" >>"$HOME/started"\n' >"$WORK/stubs/open"
  chmod +x "$WORK/stubs/open"
fi

new_home() {
  H="$WORK/case-$1"
  rm -rf "$H"
  mkdir -p "$H/user/.nb-code" "$H/tmp"
  echo "a conversation" >"$H/user/.nb-code/nb-code.sqlite"
  # With a space and a quote, which the launcher has to keep whole.
  APPS="$H/Sam's apps"
}

# install [PATH-of-stubs] -- arguments. Sets STATUS; what it said is in $WORK/output.
install() {
  local stubs="$WORK/stubs"
  if [ "${1:-}" = --stubs ]; then stubs="$2:$stubs"; shift 2; fi
  STATUS=0
  ${GUARD[@]+"${GUARD[@]}"} env -i LANG=en_US.UTF-8 HOME="$H/user" TMPDIR="$H/tmp" PATH="$stubs:/usr/bin:/bin:/usr/sbin:/sbin" \
    "$SHELL_UNDER_TEST" "$WORK/install.sh" "$@" >"$WORK/output" 2>&1 </dev/null || STATUS=$?
}

installed_version() {
  if [ "$OS" = Darwin ]; then
    /usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APPS/NB Code.app/Contents/Info.plist"
  else
    cat "$APPS/app/nb-code-version"
  fi
}

# Every file in the clean home and beside it, with its content: equal means nothing was left behind.
snapshot() {
  (cd "$H" && find . \( -type f -o -type l -o -type d \) | LC_ALL=C sort &&
    find . -type f -exec cksum {} + | LC_ALL=C sort -k3)
}

refuses() { # what it has to say, then the arguments of install
  local says=$1 before
  shift
  before=$(snapshot)
  install "$@"
  [ "$STATUS" != 0 ] || failed "it did not refuse ($says)"
  grep -qF -- "$says" "$WORK/output" || failed "the refusal does not say '$says'"
  [ "$(snapshot)" = "$before" ] || failed "the refusal left something behind: $(diff <(echo "$before") <(snapshot))"
}

data_untouched() {
  [ "$(cat "$H/user/.nb-code/nb-code.sqlite")" = "a conversation" ] && [ "$(ls -A "$H/user/.nb-code")" = nb-code.sqlite ] ||
    failed "~/.nb-code was touched"
}

no_leftovers() {
  [ -z "$(ls -A "$H/tmp")" ] || failed "temporary files are left: $(ls -A "$H/tmp")"
  [ -z "$(find "$APPS" -maxdepth 1 -name '.nb-code-*')" ] || failed "a half-made copy is left in $APPS"
}

older_install() {
  if [ "$OS" = Darwin ]; then
    stand_in_app "$APPS" 0.1.0
  else
    mkdir -p "$APPS/app/usr/bin"
    echo 0.1.0 >"$APPS/app/nb-code-version"
    echo old >"$APPS/app/AppRun"
  fi
}

# A program that runs from inside an installed NB Code, or from where an update inside the app puts it.
start_sleeper() { # path
  mkdir -p "$(dirname "$1")"
  if [ "$OS" = Darwin ]; then
    echo 'int main(void) { for (;;) sleep(60); }' | cc -x c -include unistd.h -o "$1" -
  else
    cp /bin/sleep "$1"
  fi
  "$1" 600 &
  SLEEPER=$!
  sleep 0.5
}
stop_sleeper() {
  kill "$SLEEPER"
  wait "$SLEEPER" 2>/dev/null || true
  SLEEPER=""
}

SHELLS=()
for shell in sh dash bash; do
  if command -v "$shell" >/dev/null; then SHELLS+=("$(command -v "$shell")"); else echo "NOT TESTED: $shell is not here"; fi
done

for SHELL_UNDER_TEST in "${SHELLS[@]}"; do
  echo "=== $OS, $SHELL_UNDER_TEST, NB Code $VERSION"

  new_home fresh
  # A real AppImage would start NB Code and leave its server running, so only stand-ins are started.
  start=--start
  if [ "$OS" = Linux ] && [ -n "$GIVEN" ]; then start=""; fi
  install --app-dir "$APPS" ${start:+"$start"}
  [ "$STATUS" = 0 ] || failed "the fresh install"
  [ "$(installed_version)" = "$VERSION" ] || failed "the installed version"
  data_untouched
  no_leftovers
  [ -x "$H/user/.local/bin/nb" ] || failed "there is no nb command"
  if [ "$OS" = Darwin ]; then
    codesign --verify --deep --strict "$APPS/NB Code.app" || failed "the signature of the installed app"
    grep -qF "NB Code.app" "$H/user/started" || failed "--start did not open the app"
  else
    [ -x "$H/user/.local/bin/nb-code" ] || failed "there is no nb-code command"
    if [ -z "$GIVEN" ]; then
      cmp /bin/true "$APPS/app/usr/bin/blood-browser" || failed "NB Browser is not beside nbd"
      sleep 1
      rm -f "$H/user/started"
      env HOME="$H/user" "$H/user/.local/bin/nb-code" >"$WORK/output" 2>&1 && [ -s "$H/user/started" ] || failed "nb-code does not start the app"
    fi
    grep -qF "Exec=\"$APPS/app/AppRun\"" "$H/user/.local/share/applications/nb-code.desktop" || failed "the menu entry"
    if [ -n "$start" ]; then sleep 1; [ -s "$H/user/started" ] || failed "--start did not start the app"; fi
  fi
  echo "ok   fresh install"

  asked=$(wc -l <"$WORK/requests")
  before=$(snapshot)
  install --app-dir "$APPS"
  [ "$STATUS" = 0 ] && grep -qF "installed already" "$WORK/output" && [ "$(snapshot)" = "$before" ] || failed "running it again"
  [ "$(wc -l <"$WORK/requests")" = "$asked" ] || failed "it downloaded what it had"
  echo "ok   again: nothing downloaded, nothing changed"
  if [ "$OS" = Linux ] && [ -z "$GIVEN" ]; then
    rm "$APPS/app/usr/bin/blood-browser"
    refuses "NB Browser is missing" --app-dir "$APPS" --start
    echo "ok   an incomplete installation is not started"
  fi

  new_home update
  older_install
  # Someone else's programs of the same names stay.
  mkdir -p "$H/user/.local/bin"
  echo "mine" >"$H/user/.local/bin/nb"
  if [ "$OS" = Linux ]; then echo "mine" >"$H/user/.local/bin/nb-code"; fi
  install --app-dir "$APPS"
  [ "$STATUS" = 0 ] && [ "$(installed_version)" = "$VERSION" ] || failed "the update"
  data_untouched
  no_leftovers
  [ "$(cat "$H/user/.local/bin/nb")" = mine ] || failed "another program called nb was replaced"
  if [ "$OS" = Linux ]; then
    [ "$(cat "$H/user/.local/bin/nb-code")" = mine ] || failed "another program called nb-code was replaced"
  fi
  echo "ok   update from 0.1.0, ~/.nb-code untouched"

  new_home newer
  older_install
  if [ "$OS" = Darwin ]; then stand_in_app "$APPS" 999.0.0; else echo 999.0.0 >"$APPS/app/nb-code-version"; fi
  before=$(snapshot)
  install --app-dir "$APPS"
  [ "$STATUS" = 0 ] && [ "$(snapshot)" = "$before" ] || failed "a newer install was changed"
  echo "ok   a newer install stays"

  new_home beta
  older_install
  if [ "$OS" = Darwin ]; then stand_in_app "$APPS" "$VERSION-beta.1"; else echo "$VERSION-beta.1" >"$APPS/app/nb-code-version"; fi
  install --app-dir "$APPS"
  [ "$STATUS" = 0 ] && [ "$(installed_version)" = "$VERSION" ] || failed "the beta of this version stayed"
  echo "ok   a beta makes way for its release"

  new_home gone
  install --app-dir "$APPS"
  rm -rf "$APPS/NB Code.app" "$APPS/app"
  install --app-dir "$APPS"
  [ "$STATUS" = 0 ] && [ "$(installed_version)" = "$VERSION" ] || failed "a removed app was not installed again"
  echo "ok   a removed app is installed again"

  new_home unwritable
  mkdir -p "$H/user/.local"
  echo "a file where the folder for commands goes" >"$H/user/.local/bin"
  install --app-dir "$APPS"
  [ "$STATUS" = 0 ] && [ "$(installed_version)" = "$VERSION" ] && grep -qF "could not be written" "$WORK/output" ||
    failed "a command that can't be written"
  echo "ok   installs although the command can't be written"

  if [ "$OS" = Linux ]; then
    new_home other
    mkdir -p "$APPS/app"
    echo mine >"$APPS/app/notes"
    echo mine >"$APPS/version"
    refuses "is something else" --app-dir "$APPS"
    echo "ok   a folder called app that is not NB Code stays"
  fi

  new_home running
  older_install
  if [ "$OS" = Darwin ]; then start_sleeper "$APPS/NB Code.app/Contents/MacOS/sleeper"; else start_sleeper "$APPS/app/usr/bin/sleeper"; fi
  refuses "it is running" --app-dir "$APPS"
  grep -qF "kill $SLEEPER" "$WORK/output" || failed "it does not name the process"
  stop_sleeper
  if [ "$OS" = Darwin ]; then
    start_sleeper "$H/user/.nb-code/releases/current/nbd"
    refuses "it is running" --app-dir "$APPS"
    stop_sleeper
    mkdir -p "$WORK/blind"
    printf '#!/bin/sh\nexit 1\n' >"$WORK/blind/ps"
    chmod +x "$WORK/blind/ps"
    refuses "can't tell whether NB Code is running" --stubs "$WORK/blind" --app-dir "$APPS"
  fi
  echo "ok   refuses while NB Code runs"

  for state in fresh update; do
    new_home "bad-$state"
    [ "$state" = fresh ] || older_install

    echo "tampered" >>"$RELEASE/$APP_FILE"
    refuses "does not match the checksum" --app-dir "$APPS"
    cp "$WORK/good.${APP_FILE#NB-Code-*.}" "$RELEASE/$APP_FILE"

    : >"$RELEASE/$APP_FILE.cut"
    refuses "the download failed" --app-dir "$APPS"
    rm "$RELEASE/$APP_FILE.cut"

    mv "$RELEASE/$APP_FILE" "$WORK/away"
    refuses "the download failed" --app-dir "$APPS"
    mv "$WORK/away" "$RELEASE/$APP_FILE"

    sed "s|$BASE|http://127.0.0.1:9|" "$RELEASE/install.sh" >"$WORK/install.sh"
    refuses "the download failed" --app-dir "$APPS"
    cp "$RELEASE/install.sh" "$WORK/install.sh"
  done
  echo "ok   wrong checksum, cut-off download, missing file, no network: nothing left, old app kept"

  asked=$(wc -l <"$WORK/requests")
  for system in "FreeBSD amd64 no download for FreeBSD" "Linux aarch64 no download for Linux on aarch64" \
    "Darwin x86_64 Intel processor" "MINGW64_NT-10.0 x86_64 irm"; do
    read -r name cpu says <<<"$system"
    mkdir -p "$WORK/system"
    printf '#!/bin/sh\ncase "$1" in -m) echo %s ;; *) echo %s ;; esac\n' "$cpu" "$name" >"$WORK/system/uname"
    printf '#!/bin/sh\necho 0\n' >"$WORK/system/sysctl"
    chmod +x "$WORK/system/uname" "$WORK/system/sysctl"
    new_home "system"
    refuses "$says" --stubs "$WORK/system" --app-dir "$APPS"
  done
  [ "$(wc -l <"$WORK/requests")" = "$asked" ] || failed "it downloaded for a system it can't install on"
  echo "ok   unknown systems and Intel Macs are told what to do"

  if [ "$OS" = Linux ]; then
    if [ -z "$GIVEN" ]; then
      new_home wrong-browser
      older_install
      wrong=$(sha256sum </bin/false)
      sed "s/^  sha_browser=.*/  sha_browser=\"${wrong%% *}\"/" "$RELEASE/install.sh" >"$WORK/install.sh"
      refuses "NB Browser does not match" --app-dir "$APPS"
      cp "$RELEASE/install.sh" "$WORK/install.sh"
      echo "ok   a different NB Browser leaves the old app in place"
    fi
    mkdir -p "$WORK/deb"
    printf '#!/bin/sh\necho "install ok installed"\n' >"$WORK/deb/dpkg-query"
    chmod +x "$WORK/deb/dpkg-query"
    new_home deb
    refuses ".deb package" --stubs "$WORK/deb"
    new_home default
    install
    [ "$STATUS" = 0 ] && [ -x "$H/user/.local/share/nb-code/app/AppRun" ] || failed "the install into the usual folder"
    echo "ok   the .deb is left to apt, and the usual folder is in the home"
  else
    # Right checksum, wrong app: the signature and the version inside decide.
    for wrong in unsigned tampered other-version; do
      new_home "$wrong"
      older_install
      rm -rf "$WORK/wrong" && mkdir "$WORK/wrong"
      case "$wrong" in
        unsigned)
          stand_in_app "$WORK/wrong" "$VERSION"
          codesign --force --deep --sign - --identifier com.norfbay.nbcode "$WORK/wrong/NB Code.app" 2>"$WORK/output" || failed "signing the stand-in"
          pack_app "$WORK/wrong"
          says="signed by NorfBay"
          ;;
        tampered)
          ditto "$WORK/signed/NB Code.app" "$WORK/wrong/NB Code.app"
          echo "added later" >"$WORK/wrong/NB Code.app/Contents/Resources/added"
          pack_app "$WORK/wrong"
          says="signed by NorfBay"
          ;;
        other-version) says="not 999.0.0" ;;
      esac
      if [ "$wrong" = other-version ]; then
        sed "s|^  version=\".*\"|  version=\"999.0.0\"|; s|/v$VERSION\"|/v$VERSION\"|" "$RELEASE/install.sh" >"$WORK/install.sh"
      else
        fill >/dev/null
        cp "$RELEASE/install.sh" "$WORK/install.sh"
      fi
      refuses "$says" --app-dir "$APPS"
      cp "$WORK/good.tar.gz" "$RELEASE/$APP_FILE"
      fill >/dev/null
      cp "$RELEASE/install.sh" "$WORK/install.sh"
    done
    echo "ok   refuses an unsigned app, a changed app and another version, although the checksum fits"
  fi

  new_home cut
  asked=$(wc -l <"$WORK/requests")
  before=$(snapshot)
  size=$(wc -c <"$RELEASE/install.sh")
  # Where the download of the script itself can break off: all over it, and at every byte of the last line.
  call=$((size - $(tail -n 1 "$RELEASE/install.sh" | wc -c)))
  step=${NB_CUT_STEP:-7}
  for length in $(seq 1 "$step" "$call") $(seq "$call" $((size - 2))); do
    head -c "$length" "$RELEASE/install.sh" |
      env -i LANG=en_US.UTF-8 HOME="$H/user" TMPDIR="$H/tmp" PATH=/usr/bin:/bin "$SHELL_UNDER_TEST" >/dev/null 2>&1 || true
  done
  [ "$(snapshot)" = "$before" ] && [ "$(wc -l <"$WORK/requests")" = "$asked" ] || failed "half a script did something"
  echo "ok   half a download of the script runs nothing"

  # The way the README gives it: from the web into the shell.
  new_home pipe
  curl -fsSL "$BASE/download/v$VERSION/install.sh" |
    ${GUARD[@]+"${GUARD[@]}"} env -i LANG=en_US.UTF-8 HOME="$H/user" TMPDIR="$H/tmp" PATH="$WORK/stubs:/usr/bin:/bin:/usr/sbin:/sbin" \
      "$SHELL_UNDER_TEST" -s -- --app-dir "$APPS" >"$WORK/output" 2>&1 || failed "curl | sh"
  [ "$(installed_version)" = "$VERSION" ] || failed "curl | sh did not install"
  echo "ok   curl | sh"
done

echo "=== package-release.py --check"
rm "$RELEASE/NB-Code-macos-arm64.tar.gz.sha256"
fill >/dev/null
fill --check >/dev/null || failed "a folder it just filled"
# `nb` is a name other programs have. Homebrew then installs nothing, and Scoop takes theirs away on uninstall.
grep -q 'command_wrapper "nb-code"' "$RELEASE/packages/homebrew-tap/Casks/nb-code.rb" &&
  python3 -I -c 'import json, sys; sys.exit(json.load(open(sys.argv[1]))["bin"] != [["nbd.exe", "nb-code", "cli"]])' \
    "$RELEASE/packages/scoop-bucket/bucket/nb-code.json" || failed "a package takes another command name than nb-code"
echo "ok   the packages call their command nb-code"
# The Python that comes with a Mac is older than most, and a release must not fail on it after the long build.
if [ -x /usr/bin/python3 ]; then
  /usr/bin/python3 -I "$ROOT/scripts/package-release.py" "$VERSION" "$RELEASE" --releases "$BASE/download" --check >/dev/null ||
    failed "package-release.py with the system's Python"
  echo "ok   package-release.py runs on the system's Python"
fi
cp -R "$RELEASE" "$WORK/filled"
broken() { # what it must name, then a command that breaks the folder
  local says=$1
  shift
  rm -rf "$RELEASE" && cp -R "$WORK/filled" "$RELEASE"
  "$@"
  if fill --check >"$WORK/output" 2>&1; then failed "--check passed although: $*"; fi
  grep -qF -- "$says" "$WORK/output" || failed "--check does not name $says"
}
add() { echo "${2:-x}" >>"$RELEASE/$1"; }
broken SHA256SUMS add NB-Code-linux-x64.AppImage
broken install.ps1 add NB-Code-windows-x64-setup.exe
broken packages/homebrew-tap/Casks/nb-code.rb add NB-Code-macos-arm64.dmg
for file in SHA256SUMS install.sh packages/scoop-bucket/bucket/nb-code.json packages/npm/install.sh \
  "packages/winget/manifests/n/NorfBay/NBCode/$VERSION/NorfBay.NBCode.installer.yaml"; do
  broken "$file" add "$file"
done
broken packages/winget/manifests/n/NorfBay/NBCode/0.0.1 cp -R "$WORK/filled/packages/winget/manifests/n/NorfBay/NBCode/$VERSION" \
  "$RELEASE/packages/winget/manifests/n/NorfBay/NBCode/0.0.1"
broken "lacks NB-Code-linux-x64.deb" rm "$RELEASE/NB-Code-linux-x64.deb"
other_exe() { python3 -c 'import sys; open(sys.argv[1], "wb").write("MZ ProductVersion\x000.0.1\0".encode("utf-16-le"))' "$RELEASE/NB-Code-windows-x64-setup.exe"; }
broken "is NB Code 0.0.1" other_exe
printf '{"releases":[{"version":"%s","sha256":"%064d"}]}' "$VERSION" 0 >"$WORK/feed.json"
broken feed.json cp "$WORK/feed.json" "$RELEASE/feed.json"
rm -rf "$RELEASE" && cp -R "$WORK/filled" "$RELEASE"
if python3 -I "$ROOT/scripts/package-release.py" "$VERSION" "$RELEASE" --releases http://example.com >"$WORK/output" 2>&1; then
  failed "plain http was accepted"
fi
echo "ok   --check finds changed files, another version, a missing file, an old manifest and a wrong feed"

if command -v shellcheck >/dev/null; then
  # SC2015: older versions warn about every `a && b || fail`, which is meant as written.
  shellcheck --exclude=SC2015 "$ROOT/scripts/install.sh" "$RELEASE/install.sh" "$ROOT/scripts/test-installers.sh"
  echo "ok   shellcheck"
else
  echo "NOT TESTED: shellcheck is not here"
fi
if [ "$OS" = Darwin ]; then ruby -c "$RELEASE/packages/homebrew-tap/Casks/nb-code.rb" >/dev/null && echo "ok   the cask is valid Ruby"; fi
echo "All installer checks passed."
