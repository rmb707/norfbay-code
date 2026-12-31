#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
swiftc -parse-as-library -D TESTING Server.swift Startup.swift main.swift Tests.swift -o "$temp/RemoteTests"
"$temp/RemoteTests" "$@"
