#!/usr/bin/env bash
# The parts without a window, on the Mac itself: addresses, codes, links, the list of computers.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
xcrun swiftc -swift-version 6 -o "$out/tests" NBCode/HostAddress.swift NBCode/HostStore.swift NBCode/Tailscale.swift Shared/SharedInbox.swift tests/main.swift
"$out/tests"
