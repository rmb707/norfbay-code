#!/usr/bin/env bash
# Tests the drawing and the pictures of show and tell: places, crops, lines, colors. Needs no screen and no permission.
set -euo pipefail

SHOW="$(cd "$(dirname "$0")/.." && pwd -P)/crates/nb-core/native/show"
DIR="$(mktemp -d)"
trap 'rm -rf "$DIR"' EXIT

xcrun swiftc -Onone -wmo -target "$(uname -m)-apple-macos13.0" \
  "$SHOW"/{Contract,Capture,DrawOverlay,Cursors}.swift "$SHOW/tests/main.swift" -o "$DIR/show-test"
"$DIR/show-test"
