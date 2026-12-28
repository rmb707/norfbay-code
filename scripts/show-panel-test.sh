#!/usr/bin/env bash
# Tests the chat of show and tell against a stand-in for the daemon. Its window can't be seen meanwhile, takes no keyboard
# and draws nothing, so it can run on a Mac that somebody uses.
#
# Usage: scripts/show-panel-test.sh                      all tests
#        scripts/show-panel-test.sh --pictures <folder>  draws the chat in light and dark
#        scripts/show-panel-test.sh --measure            processor time, memory and time to open, in about 70 seconds
set -euo pipefail

SHOW="$(cd "$(dirname "$0")/.." && pwd -P)/crates/nb-core/native/show"
DIR="$(mktemp -d)"
# macOS leaves an empty file for the settings of a test.
trap 'rm -rf "$DIR" "$HOME"/Library/Preferences/nb-show-{logic,measure}-*.plist' EXIT

OPTIMIZE=-Onone
if [ "${1:-}" = "--measure" ]; then OPTIMIZE=-O; fi
xcrun swiftc "$OPTIMIZE" -target "$(uname -m)-apple-macos13.0" \
  "$SHOW"/{Contract,Client,Hotkey,Voice,Markdown,Placement,Handover,PanelMessages,PanelComposer,Panel,ShowApp}.swift \
  "$SHOW"/tests/panel/*.swift -o "$DIR/show-panel-test"

case "${1:-}" in
  --pictures)
    mkdir -p "${2:?Usage: show-panel-test.sh --pictures <folder>}"
    "$DIR/show-panel-test" pictures "$2"
    ;;
  --measure) python3 "$SHOW/tests/panel/client_test.py" "$DIR/show-panel-test" measure ;;
  "")
    "$DIR/show-panel-test" logic
    python3 "$SHOW/tests/panel/client_test.py" "$DIR/show-panel-test"
    ;;
  *) echo "Unknown: $1" >&2; exit 2 ;;
esac
