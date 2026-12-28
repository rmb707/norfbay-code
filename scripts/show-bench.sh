#!/usr/bin/env bash
# Measures what show and tell costs on this Mac: pictures, drawing, the agent's cursor, and what it takes while nobody
# uses it. The limits are in docs/show-and-tell.md. Nothing is installed, and no permission is asked for.
#
# Usage: scripts/show-bench.sh [all|capture|mark|draw|cursor|idle|shot]
set -euo pipefail

SHOW="$(cd "$(dirname "$0")/.." && pwd -P)/crates/nb-core/native/show"
DIR="$(mktemp -d)"
trap 'rm -rf "$DIR"' EXIT

echo 'MainActor.assumeIsolated { ShowBench.run(CommandLine.arguments.last ?? "all") }' > "$DIR/main.swift"
xcrun swiftc -O -wmo -target "$(uname -m)-apple-macos13.0" \
  "$SHOW"/{Contract,Capture,DrawOverlay,Cursors,Bench}.swift "$DIR/main.swift" -o "$DIR/show-bench"

echo "macOS $(sw_vers -productVersion), $(sysctl -n machdep.cpu.brand_string), load $(sysctl -n vm.loadavg)"
echo
echo "| What | Measured | At most |"
echo "|---|---|---|"
"$DIR/show-bench" --show-bench "${1:-all}"
echo
echo "Load after: $(sysctl -n vm.loadavg)"
