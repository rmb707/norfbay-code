#!/usr/bin/env bash
# Every check of this repository, on this computer and beside the running app: nothing here uses its port, its data
# or its keychain. One cargo runs at a time with few jobs, because two builds at once fill the memory.
#   scripts/audit-gate.sh [rust|web|e2e]     One part, or all of them. e2e needs the builds of the other two.
set -euo pipefail
cd "$(dirname "$0")/.."

part="${1:-all}"
case "$part" in all | rust | web | e2e) ;; *) echo "Unknown part: $part" >&2; exit 2 ;; esac

# An agent inside NB Code passes on the settings of the running app, with the addresses of real servers.
for name in $(compgen -e | grep '^NB_'); do unset "$name"; done
temporary=$(mktemp -d "${TMPDIR:-/tmp}/nb-audit-gate.XXXXXX")
trap 'rm -rf "$temporary"' EXIT
export NB_CODE_HOME="$temporary" CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=4
renice -n 10 $$ >/dev/null

step() { echo "==> $*"; }

rust() {
  step "Values from one person's computer"
  .github/check-private-values.sh
  step "Rust format"
  cargo fmt --all --check
  step "Clippy"
  cargo clippy --workspace --all-targets --locked -- -D warnings
  step "Rust tests"
  cargo test --workspace --locked
}

web() (
  step "Types, unit tests and build of the interface"
  cd apps/web
  bun install --frozen-lockfile
  npx tsc --noEmit --noUnusedLocals & types=$!
  bun test --timeout 60000 & tests=$!
  npx vite build & build=$!
  failed=0
  for check in "$types" "$tests" "$build"; do wait "$check" || failed=1; done
  exit "$failed"
)

e2e() {
  step "The app in a browser"
  (cd apps/web && NBD="$PWD/../../target/debug/nbd" E2E_PORT="${E2E_PORT:-7421}" npm run e2e -- \
    isolation narrow panels-agents narration navigation composer transcript providers security storage)
}

if [ "$part" = all ] || [ "$part" = rust ]; then rust; fi
if [ "$part" = all ] || [ "$part" = web ]; then web; fi
if [ "$part" = all ] || [ "$part" = e2e ]; then e2e; fi
echo "==> $part: every check passed"
