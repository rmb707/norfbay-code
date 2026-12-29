#!/usr/bin/env bash
# Builds NB Code and tries it out next to the one in use.
# Builds, stamps, and smoke-tests ONLY inside the worktree this script is in, on isolated port :7338
# with an isolated home folder that is removed afterwards.
# Never touches live :7337, ~/.nb-code, the live checkout, or /Applications/NB Code.app.
set -euo pipefail
# An agent inside NB Code passes on the settings of the running app and of its fleet.json. Nothing here may use
# its folder, port or servers.
for name in $(compgen -e NB_); do
  case "$name" in
    NB_STAGING_PORT | NB_LIVE_DIR | NB_UPDATE_FEED | NB_BROWSER_PROGRAM) ;;
    *) unset "$name" ;;
  esac
done

STAGING_DIR="$(cd "$(dirname "$0")/.." && pwd -P)"
LIVE_DIR="${NB_LIVE_DIR:-$(git -C "$STAGING_DIR" worktree list --porcelain | sed -n '1s/^worktree //p')}"
STAGING_PORT="${NB_STAGING_PORT:-7338}"
BUILD_DESKTOP=0
SKIP_TESTS=0
KEEP_SERVING=0

export PATH="$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:$HOME/.bun/bin:/usr/bin:/bin:/usr/sbin:/sbin:${PATH:-}"

for arg in "$@"; do
  case "$arg" in
    --desktop) BUILD_DESKTOP=1 ;;
    --skip-tests) SKIP_TESTS=1 ;;
    --serve) KEEP_SERVING=1 ;;
    *) echo "Unknown arg: $arg" >&2; exit 2 ;;
  esac
done

# --- Keep away from the copy in use ---
REAL_STAGING=$(cd "$STAGING_DIR" && pwd -P)
REAL_LIVE=$(cd "$LIVE_DIR" 2>/dev/null && pwd -P || echo "$LIVE_DIR")
if [ "$REAL_STAGING" = "$REAL_LIVE" ]; then
  echo "ABORT: $REAL_LIVE is the live checkout. Run this script from the staging worktree." >&2
  echo "Create it once with: git -C \"$REAL_LIVE\" worktree add -B staging <folder> main" >&2
  exit 1
fi
if [ "$STAGING_PORT" = "7337" ]; then
  echo "ABORT: Refusing to run staging smoke server on live port 7337!" >&2
  exit 1
fi

STAGED_SHA=$(git -C "$STAGING_DIR" rev-parse --short HEAD)
# The time of the commit, so that a commit always gives the same build and a later one always counts as newer.
BUILD_TIME=$(TZ=UTC git -C "$STAGING_DIR" log -1 --format=%cd --date=format-local:%Y-%m-%dT%H:%M:%SZ)
echo "==> Isolated Staging Build: sha=${STAGED_SHA} dir=${STAGING_DIR} port=:${STAGING_PORT} (live :7337 untouched)"

echo "==> [1/4] Frontend typecheck + build + SHA stamp (staging)"
cd "$STAGING_DIR/apps/web"
if command -v bun >/dev/null; then
  # An earlier version of this script linked to the packages of the live checkout, which may be other versions.
  if [ -L node_modules ]; then rm node_modules; fi
  bun install --frozen-lockfile || { echo "ERROR: If bun can't read bun.lock, update it with: bun upgrade" >&2; exit 1; }
elif [ ! -e node_modules ] && [ -d "$LIVE_DIR/apps/web/node_modules" ]; then
  ln -s "$LIVE_DIR/apps/web/node_modules" node_modules
fi
npx tsc --noEmit
npm run build

# Stamp matched build SHA into dist/nb-build.json so that a frontend and a daemon from different commits are noticed
python3 - "$STAGING_DIR/apps/web/dist/nb-build.json" "$STAGED_SHA" "$BUILD_TIME" <<'PY'
import json, sys
out, sha, built_at = sys.argv[1], sys.argv[2], sys.argv[3]
with open(out, "w") as f:
    json.dump({"sha": sha, "built_at": built_at}, f, indent=2)
    f.write("\n")
PY

echo "==> [2/4] Rust workspace tests + release nb-daemon (staging, NB_BUILD_SHA=${STAGED_SHA})"
cd "$STAGING_DIR"
export NB_BUILD_SHA="$STAGED_SHA"
export NB_BUILD_TIME="$BUILD_TIME"
if [ "$SKIP_TESTS" -eq 0 ]; then
  cargo test --workspace
fi
cargo build --release -p nb-daemon

# NB Code opens pages with the NB Browser beside it, and safe-swap.sh installs that one too. Without NB_BROWSER_PROGRAM there
# is none, and Chrome opens them.
NB_BROWSER="$STAGING_DIR/target/release/blood-browser"
rm -f "$NB_BROWSER"
if [ -n "${NB_BROWSER_PROGRAM:-}" ]; then
  cp "$NB_BROWSER_PROGRAM" "$NB_BROWSER"
  TESTED=$(shasum -a 256 "$NB_BROWSER" | awk '{print $1}')
  if ! grep -qF "\"$TESTED\"" crates/nb-providers/src/browser_engine.rs; then
    rm -f "$NB_BROWSER"
    echo "ERROR: NB Code's checks have not passed with this NB Browser: $TESTED" >&2
    exit 1
  fi
  echo "==> With NB Browser $TESTED"
else
  echo "==> Without NB Browser: Chrome opens the pages of this build"
fi

if [ "$BUILD_DESKTOP" -eq 1 ]; then
  echo "==> [2b/4] Native Tauri desktop binary (staging)"
  cd "$STAGING_DIR/apps/web/src-tauri"
  cargo build --release
fi

echo "==> [3/4] Boot isolated staging daemon on 127.0.0.1:${STAGING_PORT}"
# A staging server that --serve left behind is replaced. Anything else on this port is not ours to stop.
OLD_STAGING_PID=$(curl -sf --max-time 3 "http://127.0.0.1:${STAGING_PORT}/api/health" 2>/dev/null \
  | python3 -c 'import json,sys; h=json.load(sys.stdin); print(h["pid"] if h.get("role") == "staging" else "")' 2>/dev/null || true)
if [ -n "$OLD_STAGING_PID" ]; then
  kill "$OLD_STAGING_PID" 2>/dev/null || true
  for _ in $(seq 1 50); do
    kill -0 "$OLD_STAGING_PID" 2>/dev/null || break
    sleep 0.1
  done
fi

STAGING_HOME=$(mktemp -d "${TMPDIR:-/tmp}/nb-code-staging.XXXXXX")
DAEMON_LOG="$STAGING_HOME/nbd.log"

NB_CODE_BIND="127.0.0.1:${STAGING_PORT}" \
NB_CODE_HOME="$STAGING_HOME" \
NB_CODE_ROLE="staging" \
NB_CODE_WEB_DIST="$STAGING_DIR/apps/web/dist" \
  "$STAGING_DIR/target/release/nbd" > "$DAEMON_LOG" 2>&1 &
STAGING_PID=$!

cleanup() {
  if [ "$KEEP_SERVING" -eq 0 ]; then
    kill "$STAGING_PID" 2>/dev/null || true
    wait "$STAGING_PID" 2>/dev/null || true
    rm -rf "$STAGING_HOME"
  fi
}
trap cleanup EXIT

READY=0
for _ in $(seq 1 48); do
  if curl -sf "http://127.0.0.1:${STAGING_PORT}/api/health" >/dev/null 2>&1; then
    READY=1
    break
  fi
  sleep 0.25
done

if [ "$READY" -ne 1 ]; then
  echo "ERROR: Staging nbd failed to come up on :${STAGING_PORT}" >&2
  tail -n 40 "$DAEMON_LOG" >&2 || true
  exit 1
fi

echo "==> [4/4] Run 8-point isolated smoke gate on :${STAGING_PORT}"
python3 - "$STAGING_PORT" "$STAGED_SHA" "$STAGING_HOME" <<'PY'
import base64, json, os, pathlib, re, socket, sys, urllib.error, urllib.request

port = int(sys.argv[1])
expected_sha = sys.argv[2]
home = pathlib.Path(sys.argv[3])
base = f"http://127.0.0.1:{port}"
access_key = json.loads((home / "access-key.json").read_text())
assert isinstance(access_key, str) and len(access_key) == 64, "missing access-key.json"

def get(path, use_key=True):
    headers = {"X-NB-Key": access_key} if use_key else {}
    req = urllib.request.Request(f"{base}{path}", headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=6) as r:
            return r.status, r.headers.get("Content-Type", ""), r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.headers.get("Content-Type", ""), e.read()

# 0. Without a key, API endpoints are refused (401)
c_no_key, _, _ = get("/api/workspace/tree", use_key=False)
assert c_no_key == 401, f"unauthenticated /api/workspace/tree returned {c_no_key}, expected 401"

# 1. /api/health + exact SHA + matched frontend/backend
code, _, raw = get("/api/health")
assert code == 200, f"/api/health returned {code}"
h = json.loads(raw)
assert h.get("ok") is True, f"health not ok: {h}"
assert h.get("role") == "staging", f"expected role=staging: {h}"
assert h.get("build_sha") == expected_sha, f"build_sha mismatch: {h.get('build_sha')} != {expected_sha}"
assert h.get("web_dist_sha") == expected_sha, f"web_dist_sha mismatch: {h.get('web_dist_sha')} != {expected_sha}"
assert h.get("frontend_backend_matched") is True, f"frontend/backend skew: {h}"
assert h.get("safe_to_swap") is True and h.get("active_runs") == 0, f"unexpected active state: {h}"

# 2. Core API routes return valid JSON
for api_path in ("/api/workspace/tree", "/api/providers", "/api/updates/swap-status"):
    c, _, body = get(api_path)
    assert c == 200, f"{api_path} returned {c}"
    json.loads(body)

# 3. Unknown /api/* MUST return 404 JSON (never 200 SPA HTML!)
c404, _, body404 = get("/api/__nb_staging_smoke_nonexistent__")
assert c404 == 404, f"unknown /api/* returned {c404}, expected 404"
j404 = json.loads(body404)
assert j404.get("ok") is False, f"unexpected 404 body: {j404}"

# 4. index.html + ALL referenced JS/CSS bundle assets return 200 OK
c_root, _, html_raw = get("/")
assert c_root == 200, f"/ returned {c_root}"
html = html_raw.decode("utf-8", "replace")
assert '<div id="root">' in html or "NB Code" in html, "index.html missing root"
assets = set(re.findall(r'''(?:src|href)=["'](/[^"']+\.(?:js|css|svg|png|woff2?))["']''', html))
assert assets, "no built assets referenced in index.html"
for asset in sorted(assets):
    ac, _, abody = get(asset)
    assert ac == 200 and len(abody) > 0, f"asset {asset} failed: HTTP {ac} ({len(abody)}B)"

# 5. /favicon.ico returns 200
cfav, _, _ = get("/favicon.ico")
assert cfav == 200, f"/favicon.ico returned {cfav}"

# 6. /api/events/ws WebSocket upgrade returns 101 Switching Protocols
ws_key = base64.b64encode(os.urandom(16)).decode("ascii")
with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
    req = (
        f"GET /api/events/ws HTTP/1.1\r\n"
        f"Host: 127.0.0.1:{port}\r\n"
        f"Upgrade: websocket\r\n"
        f"Connection: Upgrade\r\n"
        f"Sec-WebSocket-Protocol: nb-code, nb-key.{access_key}\r\n"
        f"Sec-WebSocket-Key: {ws_key}\r\n"
        f"Sec-WebSocket-Version: 13\r\n\r\n"
    ).encode("ascii")
    sock.sendall(req)
    status_line = sock.recv(256).decode("utf-8", "replace").splitlines()[0]
    assert "101" in status_line, f"WS upgrade failed: {status_line}"

print(f"STAGING_SMOKE_8OF8_OK sha={expected_sha} assets={len(assets)} pid={h.get('pid')}")
PY

if [ "$KEEP_SERVING" -eq 1 ]; then
  echo "Staging test build is LIVE at http://127.0.0.1:${STAGING_PORT} (PID=$STAGING_PID, live :7337 untouched)."
  echo "Stop it anytime with: kill $STAGING_PID && rm -rf \"$STAGING_HOME\""
else
  echo "Secondary test build verified cleanly on :${STAGING_PORT} (live :7337 untouched)."
fi
