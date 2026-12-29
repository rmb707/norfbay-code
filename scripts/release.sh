#!/usr/bin/env bash
# Builds a release of NB Code from what is committed, never from the working folder.
#
#   scripts/release.sh 0.9.0 --prepare   sets the version everywhere, for you to commit and tag
#   scripts/release.sh 0.9.0             dry run: builds, tests and packs. Needs no certificate or account
#   scripts/release.sh 0.9.0 --sign      also signs and notarizes: files that are ready to upload
#   scripts/release.sh 0.9.0 --publish   also uploads them as a GitHub release
#
# Add "--channel beta" for a beta. The app itself can only be built on a Mac with an Apple chip; elsewhere
# the dry run checks everything else.
#
# --sign and --publish need:
#   NB_SIGN_IDENTITY    "Developer ID Application: Name (TEAM)", as `security find-identity -v` shows it
#   NB_NOTARY_PROFILE   the name given to `xcrun notarytool store-credentials`
# For the installers that run in one line (install.sh, install.ps1, Homebrew, Scoop, winget, npm):
#   NB_OTHER_FILES      folder with the Windows and Linux installers of this version, as
#                       scripts/build-installer.mjs names them. A stable release can't be published without them
# Optional:
#   NB_BROWSER_PROGRAM  the NB Browser for the app. NB Code's checks must have passed with exactly this file, see
#                       PASSED in crates/nb-providers/src/browser_engine.rs
#   NB_UPDATE_FEED      https address where feed.json will be. The app looks there for updates
#   NB_DOWNLOAD_BASE    https address of the folder with the files, if that is not the GitHub release
#   NB_TESTED_TREE      what the dry run printed on another computer after its tests. For exactly that source this
#                       one runs only the tests of code that has a part for macOS
set -euo pipefail
# An agent inside NB Code passes on the settings of the running app. Nothing here may use its folder or port.
unset NB_CODE_HOME NB_CODE_BIND NB_CODE_INTERNAL_URL NB_CODE_ROLE NB_CODE_WEB_DIST NB_CODE_THREAD_ID

fail() {
  echo "ERROR: $*" >&2
  exit 1
}

VERSION=""
CHANNEL="stable"
MODE="dry-run"
while [ $# -gt 0 ]; do
  case "$1" in
    --channel) CHANNEL="${2:-}"; shift ;;
    --prepare | --sign | --publish) MODE="${1#--}" ;;
    -*) fail "Unknown option: $1" ;;
    *) VERSION="${1#v}" ;;
  esac
  shift
done
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?$ ]] ||
  fail "Usage: $0 <version, like 0.9.0> [--prepare | --sign | --publish] [--channel stable|beta]"
[[ "$CHANNEL" == "stable" || "$CHANNEL" == "beta" ]] || fail "The channel is stable or beta, not '$CHANNEL'."

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$ROOT"

# Sets the version everywhere, or with "check" says where it is different.
version_files() {
  python3 - "$1" "$VERSION" "$CHANNEL" <<'PY'
import json, re, sys
mode, version, channel = sys.argv[1:]
OWN = r'(name = "nb-(?:attest|context|core|daemon|providers|training|code-desktop)"\nversion = ")[^"]+'
PLACES = {
    "Cargo.toml": r'(\[workspace\.package\]\nversion = ")[^"]+',
    "Cargo.lock": OWN,
    "apps/web/src-tauri/Cargo.toml": OWN,
    "apps/web/src-tauri/Cargo.lock": OWN,
    "apps/web/src-tauri/tauri.conf.json": r'(\n  "version": ")[^"]+',
    "apps/web/package.json": r'(\n  "version": ")[^"]+',
}
notes = "releases/manifest.json"
manifest = json.load(open(notes))
entry = next((r for r in manifest["releases"] if r["version"] == version), None)
if entry is None or not entry["highlights"]:
    sys.exit(f"ERROR: Describe version {version} in {notes} first. People see that text when they update.")

wrong = []
for path, pattern in PLACES.items():
    text = open(path).read()
    changed, count = re.subn(pattern, lambda m: m[1] + version, text)
    if not count:
        sys.exit(f"ERROR: {path} has no version where one is expected.")
    if changed != text:
        wrong.append(path)
        if mode == "set":
            open(path, "w").write(changed)

channels = ["stable", "beta"] if channel == "stable" else ["beta"]
if entry["channel"] != channel or any(manifest["latest"].get(c) != version for c in channels):
    wrong.append(notes)
    if mode == "set":
        entry["channel"] = channel
        manifest["latest"].update({c: version for c in channels})
        with open(notes, "w") as f:
            json.dump(manifest, f, indent=2, ensure_ascii=False)
            f.write("\n")
if mode == "check" and wrong:
    sys.exit(f"ERROR: These files do not say {version} ({channel}): {', '.join(wrong)}. "
             f"Run scripts/release.sh {version} --prepare --channel {channel}, then commit.")
PY
}

# The tests of every source file with a part for macOS, as names for `cargo test`.
mac_tests() {
  git grep -lE 'target_os = "macos"|target_vendor = "apple"|consts::OS' -- 'crates/*/src/*.rs' 'apps/web/src-tauri/src/*.rs' |
    sed -E 's|.*/src/||; s|\.rs$||; s|/mod$||; s|_tests$||; s|/|::|g; s|$|::|' | sort -u
}

# Later versions are tested against the database of this one: people can go back to it.
record_database() {
  NB_RECORD_DATABASE=1 cargo test --quiet --locked -p nb-core --lib the_database_of_this_version_is_recorded
}

if [ "$MODE" = "prepare" ]; then
  version_files set
  record_database
  # So that the new file shows below and `commit -a` takes it along.
  git add --intent-to-add crates/nb-core/src/testdata
  git --no-pager diff --stat
  echo "Look at the changes, then: git commit -am 'Release $VERSION' && git tag 'v$VERSION'"
  exit 0
fi

# --- Everything that can be wrong is checked before the long build ---
[ -z "$(git status --porcelain)" ] || fail "There are changes that are not committed. A release is built from a commit only."
version_files check
SHA=$(git rev-parse --short=9 HEAD)
TREE=$(git rev-parse 'HEAD^{tree}')
[ -z "${NB_TESTED_TREE:-}" ] || [ "$NB_TESTED_TREE" = "$TREE" ] ||
  fail "NB_TESTED_TREE is the source of another commit. This one is $TREE."
# The time of the commit, so that a commit always gives the same build.
BUILT_AT=$(TZ=UTC git log -1 --format=%cd --date=format-local:%Y-%m-%dT%H:%M:%SZ)
REPO=$(python3 -c 'import json; print(json.load(open("releases/manifest.json"))["repo"])')
HEADLINE=$(python3 -c 'import json,sys; print(next(r["headline"] for r in json.load(open("releases/manifest.json"))["releases"] if r["version"] == sys.argv[1]))' "$VERSION")
FEED="${NB_UPDATE_FEED:-}"
DOWNLOAD_BASE="${NB_DOWNLOAD_BASE:-https://github.com/$REPO/releases/download/v$VERSION}"
for address in "${FEED:-https://}" "$DOWNLOAD_BASE"; do
  [[ "$address" == https://* ]] || fail "$address has to start with https://, or NB Code will refuse the update."
done

checksum() { shasum -a 256 "$1" | awk '{print $1}'; }

CAN_BUILD_APP=0
if [ "$(uname -sm)" = "Darwin arm64" ]; then CAN_BUILD_APP=1; fi
IDENTITY="-"
OUT="$ROOT/dist-releases/v$VERSION-unsigned"
if [ "$MODE" != "dry-run" ]; then
  [ "$CAN_BUILD_APP" -eq 1 ] || fail "Signing needs a Mac with an Apple chip."
  [ "$(git rev-parse -q --verify "refs/tags/v$VERSION^{commit}" || true)" = "$(git rev-parse HEAD)" ] ||
    fail "The tag v$VERSION is missing or points to another commit. Run: git tag 'v$VERSION'"
  IDENTITY="${NB_SIGN_IDENTITY:-}"
  [ -n "$IDENTITY" ] || fail "Set NB_SIGN_IDENTITY to your Developer ID Application certificate."
  [ -n "${NB_NOTARY_PROFILE:-}" ] || fail "Set NB_NOTARY_PROFILE. Without notarization macOS will not open the app."
  security find-identity -v -p codesigning | grep -F "\"$IDENTITY\"" >/dev/null ||
    fail "The certificate '$IDENTITY' is not in the keychain of this Mac."
  xcrun notarytool history --keychain-profile "$NB_NOTARY_PROFILE" >/dev/null ||
    fail "Apple does not accept the notarization profile '$NB_NOTARY_PROFILE'."
  OUT="$ROOT/dist-releases/v$VERSION"
fi
if [ "$MODE" = "publish" ]; then
  [ -n "$(git ls-remote origin "refs/tags/v$VERSION")" ] || fail "Push the tag first: git push origin 'v$VERSION'"
  if gh release view "v$VERSION" --repo "$REPO" >/dev/null 2>&1; then fail "v$VERSION is already published."; fi
fi
OTHERS="${NB_OTHER_FILES:-}"
if [ -n "$OTHERS" ]; then
  OTHERS=$(cd "$OTHERS" && pwd -P) || fail "There is no folder NB_OTHER_FILES=$NB_OTHER_FILES."
  python3 scripts/package-release.py "$VERSION" "$OTHERS" --others
elif [ "$MODE" = "publish" ] && [ "$CHANNEL" = "stable" ]; then
  # The one-line installers come from the newest release, so it has to have all of them.
  fail "Set NB_OTHER_FILES to the folder with the Windows and Linux installers of $VERSION."
fi

if [ -n "${NB_BROWSER_PROGRAM:-}" ]; then
  [ "$CAN_BUILD_APP" -eq 1 ] || fail "NB_BROWSER_PROGRAM is only for the app, which can't be built here."
  TESTED=$(checksum "$NB_BROWSER_PROGRAM")
  grep -qF "\"$TESTED\"" crates/nb-providers/src/browser_engine.rs ||
    fail "NB Code's checks have not passed with this NB Browser: $TESTED"
fi

echo "=== NB Code $VERSION ($CHANNEL), commit $SHA, $MODE ==="

# --- Build in a fresh checkout, where no ignored file such as .env can get into the app ---
CHECKOUT="$ROOT/target/release-checkout"
SMOKE_HOME=$(mktemp -d "${TMPDIR:-/tmp}/nb-release.XXXXXX")
SMOKE_PID=""
clean_up() {
  if [ -n "$SMOKE_PID" ]; then kill "$SMOKE_PID" 2>/dev/null || true; fi
  rm -rf "$SMOKE_HOME"
  git -C "$ROOT" worktree remove --force "$CHECKOUT" 2>/dev/null || true
}
trap clean_up EXIT
git worktree remove --force "$CHECKOUT" 2>/dev/null || true
git worktree add --quiet --detach "$CHECKOUT" HEAD

export NB_BUILD_SHA="$SHA" NB_BUILD_TIME="$BUILT_AT" NB_UPDATE_FEED="$FEED"
export CARGO_TARGET_DIR="$ROOT/target/release-build"
# Error messages in the binaries name source files. Without this they would show the builder's home folder.
CARGO_ENCODED_RUSTFLAGS=$(printf -- '--remap-path-prefix=%s=nb-code\x1f--remap-path-prefix=%s=cargo' "$CHECKOUT" "${CARGO_HOME:-$HOME/.cargo}")
export CARGO_ENCODED_RUSTFLAGS

cd "$CHECKOUT/apps/web"
bun install --frozen-lockfile
bun run build
python3 - dist/nb-build.json "$SHA" "$BUILT_AT" "$VERSION" <<'PY'
import json, sys
out, sha, built_at, version = sys.argv[1:]
with open(out, "w") as f:
    json.dump({"sha": sha, "built_at": built_at, "version": version}, f, indent=2)
    f.write("\n")
PY
cd "$CHECKOUT"
if [ -n "${NB_TESTED_TREE:-}" ]; then
  MAC_TESTS=()
  while read -r name; do MAC_TESTS+=("$name"); done < <(mac_tests)
  [ "${#MAC_TESTS[@]}" -gt 0 ] || fail "No tests for macOS were found."
  cargo test --workspace --locked -- "${MAC_TESTS[@]}"
  cargo test --locked -p nb-daemon --test attacks
else
  cargo test --workspace --locked
  echo "The tests passed for NB_TESTED_TREE=$TREE"
fi
record_database
git diff --quiet -- crates/nb-core/src/testdata ||
  fail "The database changed after --prepare. Run scripts/release.sh $VERSION --prepare --channel $CHANNEL again, then commit."

STAMP=()
if [ "$IDENTITY" != "-" ]; then STAMP=(--timestamp --options runtime); fi
# Signs $1 so that macOS allows it what is in $2.
sign() {
  # ${STAMP[@]+…}: the bash of macOS calls an empty list an unset variable.
  codesign --force ${STAMP[@]+"${STAMP[@]}"} --entitlements "apps/web/src-tauri/$2" --sign "$IDENTITY" "$1"
}
# Signing changes the file, and NB Code opens only the very program whose checksum it was built with.
NB_BROWSER="$CARGO_TARGET_DIR/blood-browser"
if [ -n "${NB_BROWSER_PROGRAM:-}" ]; then
  mkdir -p "$CARGO_TARGET_DIR"
  cp "$NB_BROWSER_PROGRAM" "$NB_BROWSER"
  [ "$(checksum "$NB_BROWSER")" = "$TESTED" ] || fail "NB_BROWSER_PROGRAM changed since it was looked at."
  sign "$NB_BROWSER" NbBrowser.plist
  NB_BROWSER_SIGNED=$(checksum "$NB_BROWSER")
  export NB_BROWSER_SIGNED
fi
cargo build --release --locked --bin nbd

rm -rf "$OUT"
mkdir -p "$OUT"
scripts/third-party-licenses.py "$OUT/licenses.txt"
NBD="$CARGO_TARGET_DIR/release/nbd"
DIST="$CHECKOUT/apps/web/dist"
if [ "$CAN_BUILD_APP" -eq 1 ]; then
  (cd apps/web && bun run tauri build --ci --no-sign --bundles app -- --locked)
  APP="$OUT/NB Code.app"
  ditto "$CARGO_TARGET_DIR/release/bundle/macos/NB Code.app" "$APP"
  cp "$NBD" "$APP/Contents/MacOS/nbd"
  ditto "$DIST" "$APP/Contents/Resources/dist"
  cp "$OUT/licenses.txt" "$APP/Contents/Resources/licenses.txt"
  SCREEN="$APP/Contents/Helpers/NB Code Screen.app"
  scripts/build-screen-helper.sh "$SCREEN"
  NBD="$APP/Contents/MacOS/nbd"
  DIST="$APP/Contents/Resources/dist"
  [ -z "${NB_BROWSER_PROGRAM:-}" ] || cp "$NB_BROWSER" "$APP/Contents/MacOS/blood-browser"

  for part in "$SCREEN" "$NBD" "$APP/Contents/MacOS/nb-code-desktop" "$APP"; do
    sign "$part" Entitlements.plist
  done
  codesign --verify --deep --strict "$APP"
fi

# --- What was built has to start and be this version ---
PORT="${NB_STAGING_PORT:-7338}"
NB_CODE_BIND="127.0.0.1:$PORT" NB_CODE_HOME="$SMOKE_HOME" NB_CODE_ROLE="staging" NB_CODE_WEB_DIST="$DIST" \
  "$NBD" > "$SMOKE_HOME/nbd.log" 2>&1 &
SMOKE_PID=$!
HEALTH=""
for _ in $(seq 1 60); do
  kill -0 "$SMOKE_PID" 2>/dev/null || break
  HEALTH=$(curl -sf --max-time 3 "http://127.0.0.1:$PORT/api/health" || true)
  [ -z "$HEALTH" ] || break
  sleep 0.25
done
python3 - "$HEALTH" "$VERSION" "$SHA" "$SMOKE_PID" <<'PY' || { tail -n 40 "$SMOKE_HOME/nbd.log" >&2; exit 1; }
import json, sys
answer, version, sha, pid = sys.argv[1:]
health = json.loads(answer) if answer else {}
found = [str(health.get(key)) for key in ("version", "build_sha", "web_dist_sha", "pid")]
if found != [version, sha, sha, pid]:
    sys.exit(f"ERROR: The build does not start, or is not {version} ({sha}). It answered: {found}")
print(f"The build starts and is {version} ({sha}).")
PY
kill "$SMOKE_PID"
wait "$SMOKE_PID" 2>/dev/null || true
SMOKE_PID=""

# Sends a file to Apple and staples the answer to $2, or to the file itself.
notarize() {
  local answer status
  # notarytool also ends without an error when Apple says no.
  answer=$(xcrun notarytool submit "$1" --keychain-profile "$NB_NOTARY_PROFILE" --wait --output-format json)
  status=$(python3 -c 'import json,sys; a=json.loads(sys.argv[1]); print(a.get("status"), a.get("id"))' "$answer")
  if [ "${status% *}" != "Accepted" ]; then
    xcrun notarytool log "${status##* }" --keychain-profile "$NB_NOTARY_PROFILE" >&2 || true
    fail "Apple did not accept $(basename "$1"): $status"
  fi
  xcrun stapler staple "${2:-$1}"
}

if [ "$MODE" != "dry-run" ]; then
  ditto -c -k --keepParent "$APP" "$OUT/notarize.zip"
  notarize "$OUT/notarize.zip" "$APP"
  rm "$OUT/notarize.zip"
  spctl --assess --type execute "$APP"
fi

NAME="NB-Code-macos-arm64.tar.gz"
if [ "$CAN_BUILD_APP" -eq 1 ]; then
  [ -z "${NB_BROWSER_PROGRAM:-}" ] || [ "$(checksum "$APP/Contents/MacOS/blood-browser")" = "$NB_BROWSER_SIGNED" ] ||
    fail "NB Browser in the finished app is not the one that NB Code was built with. NB Code would open Chrome instead."
  # Without this, tar adds a "._" file for every file.
  COPYFILE_DISABLE=1 tar -czf "$OUT/$NAME" -C "$OUT" "NB Code.app"
  checksum "$OUT/$NAME" > "$OUT/$NAME.sha256"

  # What people download for the first time. No file of a release has the version in its name, so that one link
  # always gives the newest.
  DMG="$OUT/NB-Code-macos-arm64.dmg"
  mkdir "$OUT/disk"
  ditto "$APP" "$OUT/disk/NB Code.app"
  ln -s /Applications "$OUT/disk/Applications"
  hdiutil create -quiet -volname "NB Code" -srcfolder "$OUT/disk" -fs HFS+ -format UDZO "$DMG"
  rm -rf "$OUT/disk"
  if [ "$MODE" != "dry-run" ]; then
    codesign --timestamp --sign "$IDENTITY" "$DMG"
    notarize "$DMG"
    spctl --assess --type open --context context:primary-signature "$DMG"
  fi
fi

# --- Release notes, and the feed that tells installed apps about this version ---
python3 - "$VERSION" "$OUT" "$DOWNLOAD_BASE" "$NAME" <<'PY'
import json, os, sys
version, out, base, name = sys.argv[1:]
manifest = json.load(open("releases/manifest.json"))
entry = next(r for r in manifest["releases"] if r["version"] == version)
notes = [entry["summary"], "", *(f"- **{h['title']}**: {h['summary']}" for h in entry["highlights"]), "",
         f"<!-- nb-code-highlights: {json.dumps(entry['highlights'])} -->", ""]
open(os.path.join(out, "release-notes.md"), "w").write("\n".join(notes))
checksum = os.path.join(out, name + ".sha256")
if os.path.exists(checksum):
    entry["download_url"] = f"{base}/{name}"
    entry["sha256"] = open(checksum).read().strip()
    # A release on GitHub also has a page to read. Another host may only have the files.
    if base.startswith("https://github.com/"):
        entry["html_url"] = base.replace("/releases/download/", "/releases/tag/")
with open(os.path.join(out, "feed.json"), "w") as f:
    json.dump(manifest, f, indent=2, ensure_ascii=False)
    f.write("\n")
PY

# --- The installers that run in one line, and the packages for Homebrew, Scoop, winget and npm ---
UPLOADS=()
if [ "$CAN_BUILD_APP" -eq 1 ]; then
  UPLOADS=("$DMG" "$OUT/$NAME" "$OUT/$NAME.sha256")
  if [ -n "$OTHERS" ]; then
    for file in NB-Code-windows-x64-setup.exe NB-Code-linux-x64.AppImage NB-Code-linux-x64.deb; do
      cp "$OTHERS/$file" "$OUT/$file"
      UPLOADS+=("$OUT/$file")
    done
    python3 scripts/package-release.py "$VERSION" "$OUT"
    UPLOADS+=("$OUT/SHA256SUMS" "$OUT/install.sh" "$OUT/install.ps1")
  fi
fi

if [ "$MODE" = "publish" ]; then
  FLAGS=(--repo "$REPO" --verify-tag --title "NB Code $VERSION: $HEADLINE" --notes-file "$OUT/release-notes.md")
  if [ "$CHANNEL" = "beta" ]; then FLAGS+=(--prerelease); fi
  gh release create "v$VERSION" "${UPLOADS[@]}" "$OUT/feed.json" "${FLAGS[@]}"
  echo "Published NB Code $VERSION."
  [ -z "$OTHERS" ] || echo "Homebrew, Scoop, winget and npm come next: $OUT/packages, see CONTRIBUTING.md."
elif [ "$MODE" = "sign" ]; then
  echo "Ready in $OUT. Upload feed.json last, so that nobody is sent to a file that is not there yet."
elif [ "$CAN_BUILD_APP" -eq 1 ]; then
  echo "Dry run finished. The app in $OUT is not signed, so only this Mac will open it."
else
  echo "Dry run finished. Everything passed except the app itself, which needs a Mac."
fi
