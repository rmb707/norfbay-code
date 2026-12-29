#!/bin/sh
# Installs or updates NB Code on a Mac with an Apple chip, or on Linux (x86_64). It needs no sudo, and your
# conversations and settings in ~/.nb-code stay as they are.
#
#   curl -fsSL https://github.com/rmb707/norfbay-code/releases/latest/download/install.sh | sh
#   ... | sh -s -- --app-dir DIR    installs into another folder
#   ... | sh -s -- --start          opens NB Code afterwards
#
# scripts/package-release.py writes the version and checksums of a release into this file. All of it is in
# one function that the last line calls, between braces, so half a download runs nothing.
install_nb_code() {
  set -eu

  version="@VERSION@"
  files="@RELEASES@/v@VERSION@"
  sha_mac="@SHA256_MACOS_TARGZ@"
  sha_linux="@SHA256_LINUX_APPIMAGE@"
  sha_browser="@SHA256_BROWSER_LINUX@"
  # The Apple developer team that signs NB Code.
  team="D683KUBD34"
  source_help="https://github.com/rmb707/norfbay-code#build-it-yourself"

  say() { printf '%s\n' "$*"; }
  fail() {
    printf 'NB Code was not installed: %s\n' "$*" >&2
    exit 1
  }

  app_dir=""
  start=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --app-dir)
        [ -n "${2:-}" ] || fail "--app-dir needs a folder."
        app_dir=$2
        shift
        ;;
      --start) start=1 ;;
      *) fail "unknown option '$1'. There are --app-dir DIR and --start." ;;
    esac
    shift
  done
  case "$app_dir" in "" | /*) ;; *) app_dir="$PWD/$app_dir" ;; esac
  case "$version" in @*) fail "this is the template. Use the install.sh of a release." ;; esac
  [ -n "${HOME:-}" ] || fail "HOME is not set."

  os=$(uname -s)
  cpu=$(uname -m)
  case "$os" in
    Darwin)
      # A terminal under Rosetta says x86_64 on an Apple chip too.
      [ "$cpu" = arm64 ] || [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ] ||
        fail "this Mac has an Intel processor, and there is no download for it yet. Build it from source: $source_help"
      macos=$(sw_vers -productVersion)
      [ "${macos%%.*}" -ge 13 ] || fail "NB Code needs macOS 13 or newer. This Mac has $macos."
      file="NB-Code-macos-arm64.tar.gz"
      want=$sha_mac
      if [ -z "$app_dir" ]; then
        if [ -d "/Applications/NB Code.app" ]; then
          app_dir=/Applications
        elif [ ! -d "$HOME/Applications/NB Code.app" ] && [ -w /Applications ]; then
          app_dir=/Applications
        else
          app_dir="$HOME/Applications"
        fi
      fi
      target="$app_dir/NB Code.app"
      have=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$target/Contents/Info.plist" 2>/dev/null || true)
      ;;
    Linux)
      case "$cpu" in
        x86_64 | amd64) ;;
        *) fail "there is no download for Linux on $cpu yet. Build it from source: $source_help" ;;
      esac
      # A second copy beside the one from the package would be confusing, and only apt can update that one.
      if [ -z "$app_dir" ] && dpkg-query -W -f='${Status}' nb-code 2>/dev/null | grep -q 'ok installed'; then
        fail "it is installed from the .deb package here. Update it with that: $files/NB-Code-linux-x64.deb"
      fi
      file="NB-Code-linux-x64.AppImage"
      want=$sha_linux
      [ -n "$app_dir" ] || app_dir="${XDG_DATA_HOME:-$HOME/.local/share}/nb-code"
      target="$app_dir/app"
      # The folder `app` is replaced whole, so one that this script did not make stays.
      [ ! -e "$target" ] || [ -f "$target/nb-code-version" ] ||
        fail "$target is something else. Choose another folder with --app-dir."
      have=$(cat "$target/nb-code-version" 2>/dev/null || true)
      ;;
    MINGW* | MSYS* | CYGWIN*)
      fail "on Windows, run this in PowerShell: irm ${files%/download/*}/latest/download/install.ps1 | iex"
      ;;
    *) fail "there is no download for $os on $cpu. Build it from source: $source_help" ;;
  esac

  checksum() {
    if command -v sha256sum >/dev/null 2>&1; then
      sha256sum <"$1"
    else
      shasum -a 256 <"$1"
    fi
  }
  check_browser() {
    browser="$1/usr/bin/blood-browser"
    if [ -n "$sha_browser" ] || [ -e "$browser" ]; then
      [ -f "$browser" ] && [ -x "$browser" ] || fail "NB Browser is missing or cannot run."
      got=$(checksum "$browser")
      [ "${got%% *}" = "$sha_browser" ] || fail "NB Browser does not match the checksum of the release."
    fi
  }

  open_app() {
    [ "$start" = 1 ] || return 0
    if [ "$os" = Darwin ]; then
      open "$target"
    else
      nohup "$target/AppRun" >/dev/null 2>&1 &
    fi
  }

  # An app updated from inside can be newer than this script. It is not taken back. A beta makes way for the
  # release with the same number.
  if [ -n "$have" ] && awk -v a="$have" -v b="$version" 'BEGIN {
      split(a, x, /[.-]/); split(b, y, /[.-]/)
      for (i = 1; i <= 3; i++) if (x[i] + 0 != y[i] + 0) exit !(x[i] + 0 > y[i] + 0)
      exit !(a == b || index(a, "-") == 0)
    }'; then
    if [ "$os" = Linux ] && [ "$have" = "$version" ]; then check_browser "$target"; fi
    say "NB Code $have is installed already in $app_dir. Nothing was changed."
    open_app
    return 0
  fi

  # Replacing a running NB Code would leave the old server running on the new files.
  if [ -e "$target" ]; then
    real_target=$(cd "$target" && pwd -P)
    # The `(` before each pattern is for the bash of macOS, which otherwise ends the `$(...)` there.
    if [ "$os" = Darwin ]; then
      # After an update from inside the app, its server runs from NB Code's own folder.
      programs=$(ps -axo pid=,comm=) || fail "can't tell whether NB Code is running."
      running=$(printf '%s\n' "$programs" | while read -r pid program; do
        case "$program" in
          ("$target/Contents/"* | "$real_target/Contents/"* | "${NB_CODE_HOME:-$HOME/.nb-code}/releases/"*) printf '%s ' "$pid" ;;
        esac
      done)
    else
      running=$(for link in /proc/[0-9]*/exe; do
        case "$(readlink "$link" 2>/dev/null)" in
          ("$real_target/"*)
            pid=${link#/proc/}
            printf '%s ' "${pid%/exe}"
            ;;
        esac
      done)
    fi
    [ -z "$running" ] ||
      fail "it is running. Quit NB Code, end its server with 'kill ${running% }' (that stops agents at work), and run this again."
    [ -w "$app_dir" ] && [ -w "$target" ] || fail "you may not change $target. Choose another folder with --app-dir."
  elif [ -d "$app_dir" ] && [ ! -w "$app_dir" ]; then
    fail "you may not write to $app_dir. Choose another folder with --app-dir."
  fi

  tmp=$(mktemp -d "${TMPDIR:-/tmp}/nb-code-install.XXXXXX")
  staged=""
  old=""
  made=""
  clean_up() {
    # Stopped between moving the old app away and the new one in: the old one goes back.
    if [ -n "$old" ] && [ -e "$old" ] && [ ! -e "$target" ]; then mv "$old" "$target"; fi
    [ -z "$staged" ] || rm -rf "$staged"
    [ -z "$made" ] || rmdir "$app_dir" 2>/dev/null || true
    rm -rf "$tmp"
  }
  trap clean_up EXIT
  trap 'exit 130' INT TERM HUP

  # Plain http is only for tries on this computer; package-release.py refuses it anywhere else.
  case "$files" in https://*) only="=https" ;; *) only="=http" ;; esac
  say "Downloading NB Code $version..."
  curl -fL --proto "$only" --proto-redir "$only" --progress-bar -o "$tmp/$file" "$files/$file" ||
    fail "the download failed. Check your connection and run this again."
  got=$(checksum "$tmp/$file")
  [ "${got%% *}" = "$want" ] || fail "the download does not match the checksum of the release. Try again later."

  if [ "$os" = Darwin ]; then
    tar -xzf "$tmp/$file" -C "$tmp" || fail "the download could not be unpacked."
    new="$tmp/NB Code.app"
    /usr/bin/codesign --verify --deep --strict \
      -R "=anchor apple generic and certificate leaf[subject.OU] = \"$team\" and identifier \"com.norfbay.nbcode\"" \
      "$new" || fail "the app is not NB Code signed by NorfBay (team $team)."
    inside=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$new/Contents/Info.plist")
    [ "$inside" = "$version" ] || fail "the download is NB Code $inside, not $version."
  fi

  [ -d "$app_dir" ] || made=1
  mkdir -p "$app_dir"
  staged="$app_dir/.nb-code-new"
  rm -rf "$staged"
  if [ "$os" = Darwin ]; then
    /usr/bin/ditto "$new" "$staged" || fail "the app could not be copied to $app_dir."
    ready=$staged
  else
    # Unpacked once, so that it needs no FUSE, which many systems don't have.
    mkdir "$staged"
    mv "$tmp/$file" "$staged/$file"
    chmod +x "$staged/$file"
    (cd "$staged" && "./$file" --appimage-extract >/dev/null) || fail "the download could not be unpacked."
    ready="$staged/squashfs-root"
    check_browser "$ready"
    if ldd "$ready/usr/bin/nbd" 2>&1 | grep -q 'not found'; then
      fail "this Linux is older than NB Code needs (Ubuntu 24.04 or as new). Build it from source: $source_help"
    fi
    printf '%s\n' "$version" >"$ready/nb-code-version"
  fi

  old="$app_dir/.nb-code-old"
  rm -rf "$old"
  [ ! -e "$target" ] || mv "$target" "$old"
  mv "$ready" "$target" || fail "the new app could not be put into $app_dir."
  made=""
  rm -rf "$old" "$staged"

  # Only a link that is ours is replaced: another program may be called the same.
  link() {
    at="$HOME/.local/bin/$2"
    if [ -e "$at" ] || [ -L "$at" ]; then
      case "$(readlink "$at" 2>/dev/null || true)" in
        "$target/"*) ;;
        *)
          say "$at is something else, so it was left alone."
          return 0
          ;;
      esac
    fi
    { mkdir -p "$HOME/.local/bin" && ln -sfn "$1" "$at"; } || say "$at could not be written."
  }

  # The app is in place by now: what can't be written beside it is named, and the rest goes on.
  if [ "$os" = Darwin ]; then
    link "$target/Contents/MacOS/nbd" nb
    say "NB Code $version is in $app_dir. Open it there, or with Spotlight."
  else
    link "$target/usr/bin/nbd" nb
    # A script, not a link: AppRun looks for its files beside the name it was started by.
    launcher="$HOME/.local/bin/nb-code"
    if { [ ! -e "$launcher" ] && [ ! -L "$launcher" ]; } || grep -qF "# Starts NB Code." "$launcher" 2>/dev/null; then
      quoted=$(printf '%s' "$target/AppRun" | sed "s/'/'\\\\''/g")
      {
        mkdir -p "$HOME/.local/bin" &&
          printf "#!/bin/sh\n# Starts NB Code.\nexec '%s' \"\$@\"\n" "$quoted" >"$launcher" &&
          chmod +x "$launcher"
      } || say "$launcher could not be written."
    else
      say "$launcher is something else, so it was left alone."
    fi
    menu="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    { mkdir -p "$menu" && printf '[Desktop Entry]\nType=Application\nName=NB Code\nExec="%s"\nIcon=%s\nCategories=Development;\nTerminal=false\n' \
      "$target/AppRun" "$target/.DirIcon" >"$menu/nb-code.desktop"; } || say "The menu entry could not be written."
    say "NB Code $version is installed. Open it from your applications menu, or run nb-code."
  fi
  case ":${PATH:-}:" in
    *":$HOME/.local/bin:"*) ;;
    *) say "To use the nb command, add $HOME/.local/bin to your PATH." ;;
  esac
  open_app
}

{ install_nb_code "$@"; }
