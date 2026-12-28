#!/bin/bash
# Builds the signed bundle for Google Play. Nothing is uploaded.
#   apps/android/release.sh [where to build]
# The upload key lives in the Mac's Keychain as `nbcode-android-upload`; it is on disk only while this runs.
set -euo pipefail
cd "$(dirname "$0")"
build="${1:-$PWD/build}"

# Only this user can look into it.
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
secret() { security find-generic-password -s nbcode-android-upload -a "$1" -w; }
if ! first=$(secret keystore-1 2>/dev/null); then
  echo "error: the upload key isn't in the Keychain (nbcode-android-upload)" >&2
  exit 1
fi
{ printf '%s' "$first"; secret keystore-2 2>/dev/null || true; } | base64 -d >"$temp/upload.p12"

NBCODE_UPLOAD_KEYSTORE="$temp/upload.p12" NBCODE_UPLOAD_PASSWORD="$(secret password)" \
  ./gradlew --no-daemon -PbuildIn="$build" bundleRelease
echo "Bundle: $build/app/outputs/bundle/release/app-release.aab"
