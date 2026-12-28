#!/usr/bin/env bash
# Taps through the app on a simulator, and shuts it down at the end:  apps/ios/tests/ui.sh <udid> [where to build] [folder for pictures] [more for xcodebuild]
# For the approval cases start `node apps/mobile/tests/computer.mjs` first. See `ui/Tour.swift`.
set -euo pipefail
cd "$(dirname "$0")/.."
# A simulator left running holds a few gigabytes.
trap 'xcrun simctl shutdown "$1" 2>/dev/null || true' EXIT
build="${2:-$PWD/build}"
[ -z "${3:-}" ] || { mkdir -p "$3"; export TEST_RUNNER_NBCODE_SHOTS="$(cd "$3" && pwd)"; }
xcodebuild -project NBCode.xcodeproj -scheme NBCode -destination "id=$1" -derivedDataPath "$build" -parallel-testing-enabled NO "${@:4}" test
