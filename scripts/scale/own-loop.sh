#!/bin/bash
# Memory, CPU, allocations, first word and connections of many turns at once in NB Code's own loop.
#   scripts/scale/own-loop.sh [agents…]        KIND=openai|anthropic  PLAIN=1 for http instead of https
#   PROGRAM=<a test program that was built before> to compare with, instead of building this one
# The model is a stand-in on this computer. With 8 cores the turns get 4 of them and the model the other 4.
set -euo pipefail
cd "$(dirname "$0")/../.."
for name in $(compgen -e NB_ || true); do unset "$name"; done
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
export NB_CODE_HOME="$folder/home" MANY_FOLDER="$folder/project" MANY_KIND="${KIND:-openai}"
mkdir -p "$NB_CODE_HOME" "$MANY_FOLDER"
if [ -z "${PLAIN:-}" ]; then
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 -subj /CN=localhost \
    -addext subjectAltName=DNS:localhost -addext basicConstraints=critical,CA:FALSE \
    -keyout "$folder/model.key" -out "$folder/model.pem" 2>/dev/null
  export MANY_CERTIFICATE="$folder/model.pem"
fi
program=${PROGRAM:-$(CARGO_PROFILE_RELEASE_INCREMENTAL=true cargo test --release -p nb-providers --lib --no-run --message-format=json |
  python3 -c 'import json,sys; print([m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable")][-1])')}
on=()
if command -v taskset >/dev/null && [ "$(nproc)" -ge 8 ]; then on=(taskset -c 0-3); export MANY_MODEL_ON=taskset; fi
ulimit -n 20000 2>/dev/null || true
for agents in "${@:-200}"; do
  MANY_AGENTS=$agents ${on[@]+"${on[@]}"} "$program" --ignored --exact many_turns::many_turns --nocapture | sed -n 's/^RESULT //p'
done
