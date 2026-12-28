#!/bin/sh
# Puts the demo into an app: NB Code's page as built (`apps/web/dist`), with a script in front of it that answers the page
# itself from recorded, made-up data. `pack.sh <folder>`; both apps run it while they are built.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dist="$here/../../web/dist"
out=$1
[ -f "$dist/index.html" ] || {
  echo "error: build the interface first: cd apps/web && bun install && bun run build" >&2
  exit 1
}
rm -rf "$out"
mkdir -p "$out"
cp -R "$dist/." "$out/"
{
  printf 'window.__nbDemoData = '
  cat "$here/data.json"
  printf ';\n'
  cat "$here/demo.js"
} > "$out/demo.js"
# Before every other script of the page.
awk '!done && sub(/<script/, "<script src=\"/demo.js\"></script>\n    <script") { done = 1 } { print } END { exit !done }' "$dist/index.html" > "$out/index.html"
