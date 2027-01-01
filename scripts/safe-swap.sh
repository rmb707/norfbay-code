#!/usr/bin/env bash
# Replaces the NB Code in use with the build in this checkout, between two turns, and goes back if it doesn't work.
#
# What it does:
#  1. Doesn't interrupt a working agent (waits until active_runs == 0 && running_lanes == 0 for 3s).
#  2. Doesn't mix a frontend and a daemon of different commits (always promotes a SHA-matched nbd + dist pair).
#  3. Holds <NB Code folder>/swap.lock so nb-code-desktop's watchdog pauses instead of racing the swap,
#     and so that two swaps never run at once.
#  4. Snapshots Last-Known-Good (LKG) into ~/.nb-code/releases/previous BEFORE touching live.
#  5. Developer-ID signs & verifies the staged binary BEFORE stopping live nbd.
#  6. Waits deterministically for old PID exit AND port release so the port is free.
#  7. Runs a full post-swap landing gate (exact build_sha + web_dist_sha + 404 JSON + assets + WS + 2s stability).
#  8. Puts LKG back on :7337 if any check after the swap fails.
set -euo pipefail

# The build to install is the checkout this script is in. The live one is the repository it was made from.
STAGING_DIR="$(cd "$(dirname "$0")/.." && pwd -P)"
LIVE_DIR="${NB_LIVE_DIR:-$(git -C "$STAGING_DIR" worktree list --porcelain | sed -n '1s/^worktree //p')}"
LIVE_PORT="${NB_LIVE_PORT:-7337}"
LIVE_HOME="${NB_LIVE_HOME:-${NB_CODE_HOME:-$HOME/.nb-code}}"
RELEASES_DIR="${NB_RELEASES_DIR:-$LIVE_HOME/releases}"
APP_BUNDLE="${NB_APP_BUNDLE:-/Applications/NB Code.app}"
LOG_FILE="${NB_SWAP_LOG:-$LIVE_HOME/logs/safe-swap.log}"
PID_FILE="${NB_SWAP_PID_FILE:-$LIVE_HOME/safe-swap.pid}"
LOCK_FILE="${NB_SWAP_LOCK:-$LIVE_HOME/swap.lock}"
# Desktop apps up to 0.8.0 look for the lock here and would start the old nbd in the middle of a swap.
OLD_LOCK_FILE="${NB_OLD_SWAP_LOCK:-/tmp/nb-swap.lock}"
DAEMON_LOG="${NB_DAEMON_LOG:-$LIVE_HOME/logs/nbd.log}"
RESULT_FILE="${NB_SWAP_RESULT_FILE:-$LIVE_HOME/last-swap-result.json}"
ENTITLEMENTS_PLIST="$STAGING_DIR/apps/web/src-tauri/Entitlements.plist"
EXTRA_INFO_PLIST="$STAGING_DIR/apps/web/src-tauri/Info.plist"
# When a Linux user service owns nbd, run this watcher outside that unit (systemd-run --user).
SYSTEMD_UNIT="${NB_SYSTEMD_UNIT:-}"
SKIP_SIGN="${NB_SKIP_SIGN:-0}"
SKIP_GIT_FF="${NB_SKIP_GIT_FF:-0}"
SKIP_LIVE_MIRROR="${NB_SKIP_LIVE_MIRROR:-0}"
FAIL_POST_CHECK_FOR_TEST="${NB_FAIL_POST_CHECK_FOR_TEST:-0}"

export PATH="$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:$HOME/.bun/bin:/usr/bin:/bin:/usr/sbin:/sbin:${PATH:-}"

ts() { date "+%Y-%m-%d %H:%M:%S %Z"; }
iso_utc() { date -u "+%Y-%m-%dT%H:%M:%SZ"; }

# macOS ties keychain access and screen permissions to who signed a program, so a new build has to be
# signed like the one it replaces. "-" is the local signature that a build without a certificate gets.
sign_identity() {
  local signed name
  if [ -n "${NB_SIGN_IDENTITY:-}" ]; then
    echo "$NB_SIGN_IDENTITY"
    return
  fi
  for signed in "$RELEASES_DIR/current/nbd" "$APP_BUNDLE"; do
    name=$(codesign -dvv "$signed" 2>&1 | sed -n 's/^Authority=\(Developer ID Application: .*\)/\1/p' || true)
    if [ -n "$name" ]; then
      echo "$name"
      return
    fi
  done
  echo "-"
}

sign_and_verify() {
  local target="$1"
  if [ "$SKIP_SIGN" = "1" ]; then
    return 0
  fi
  if [ "$SIGN_ID" = "-" ]; then
    codesign --force --sign - "$target" && codesign --verify --strict "$target"
  else
    codesign --force --options runtime --timestamp=none --entitlements "$ENTITLEMENTS_PLIST" --sign "$SIGN_ID" "$target" \
      && codesign --verify --strict "$target"
  fi
}

merge_app_info_plist() {
  local app_plist="$1/Contents/Info.plist"
  local tauri_conf="$STAGING_DIR/apps/web/src-tauri/tauri.conf.json"
  if [ -f "$app_plist" ] && [ -f "$EXTRA_INFO_PLIST" ]; then
    python3 - "$app_plist" "$EXTRA_INFO_PLIST" "$tauri_conf" <<'PY'
import json, plistlib, sys
app_p, extra_p, conf_p = sys.argv[1], sys.argv[2], sys.argv[3]
with open(app_p, "rb") as f:
    dst = plistlib.load(f)
with open(extra_p, "rb") as f:
    src = plistlib.load(f)
dst.update(src)
ver = json.load(open(conf_p))["version"]
dst["CFBundleShortVersionString"] = ver
dst["CFBundleVersion"] = ver
dst["LSMinimumSystemVersion"] = "13.0"
for gone in ("LSRequiresCarbon", "NSCameraUsageDescription"):
    dst.pop(gone, None)
with open(app_p, "wb") as f:
    plistlib.dump(dst, f)
PY
  fi
}

write_result() {
  local ok="$1"
  local target_sha="$2"
  local prev_sha="$3"
  local new_pid="$4"
  local rolled_back="$5"
  local msg="$6"
  mkdir -p "$(dirname "$RESULT_FILE")"
  python3 - "$RESULT_FILE" "$ok" "$target_sha" "$prev_sha" "$new_pid" "$rolled_back" "$msg" "$(iso_utc)" <<'PY'
import json, sys
path, ok, sha, prev_sha, pid, rb, msg, ts = sys.argv[1:]
payload = {
    "ok": ok == "true",
    "target_sha": sha,
    "previous_sha": prev_sha,
    "pid": int(pid) if pid.isdigit() else None,
    "rolled_back": rb == "true",
    "message": msg,
    "updated_at": ts,
}
with open(path, "w") as f:
    json.dump(payload, f, indent=2)
    f.write("\n")
PY
}

MODE="checkpoint"
# A supervised service waits for idle unless the caller explicitly requests a checkpoint.
if [ -n "$SYSTEMD_UNIT" ]; then MODE="swap"; fi
DETACH=0
SWAP_DESKTOP=0
FRONTEND_ONLY=0
ALLOW_SKEW_UNSAFE=0
TIMEOUT_SECS=7200
POST_CMD=""

while [ $# -gt 0 ]; do
  case "$1" in
    --check) MODE="check"; shift ;;
    --wait-idle) MODE="swap"; shift ;;
    --checkpoint-resume) MODE="checkpoint"; shift ;;
    --frontend-only) FRONTEND_ONLY=1; shift ;;
    --allow-skew-unsafe) ALLOW_SKEW_UNSAFE=1; shift ;;
    --detach) DETACH=1; shift ;;
    --desktop) SWAP_DESKTOP=1; shift ;;
    --timeout) TIMEOUT_SECS="$2"; shift 2 ;;
    --post-cmd) POST_CMD="$2"; shift 2 ;;
    *) echo "Unknown arg: $1" >&2; exit 2 ;;
  esac
done

check_idle() {
  python3 - "$LIVE_PORT" "$LIVE_HOME" <<'PY'
import json, os, pathlib, sys, urllib.request

port = sys.argv[1]
home = pathlib.Path(sys.argv[2])
base = f"http://127.0.0.1:{port}"
headers = {}
try:
    key = json.loads((home / "access-key.json").read_text())
    if isinstance(key, str) and len(key) == 64:
        headers["X-NB-Key"] = key
except Exception:
    pass
def fetch_json(path, timeout):
    req = urllib.request.Request(f"{base}{path}", headers=headers)
    return json.loads(urllib.request.urlopen(req, timeout=timeout).read())
try:
    h = fetch_json("/api/health", 4)
except Exception as e:
    print(json.dumps({"reachable": False, "safe_to_swap": True, "reason": str(e)}))
    sys.exit(0)

if "safe_to_swap" in h:
    active_ids = h.get("active_thread_ids") or []
    running_lanes = int(h.get("running_lanes") or 0)
    safe = bool(h.get("safe_to_swap"))
    print(json.dumps({
        "reachable": True,
        "pid": h.get("pid"),
        "build_sha": h.get("build_sha"),
        "web_dist_sha": h.get("web_dist_sha"),
        "active_runs": h.get("active_runs", len(active_ids)),
        "running_lanes": running_lanes,
        "active_thread_ids": active_ids,
        "safe_to_swap": safe,
    }))
    sys.exit(0 if safe else 10)

busy = []
try:
    tree = fetch_json("/api/workspace/tree", 5)
    for n in tree.get("nodes") or []:
        for tn in n.get("threads") or []:
            if tn.get("live_status") in ("working", "approval"):
                t = tn.get("thread") or {}
                busy.append(f"{n['project']['title']} :: {t.get('title')} ({t.get('id')})")
except Exception:
    pass

safe = len(busy) == 0
print(json.dumps({
    "reachable": True,
    "active_runs": len(busy),
    "busy": busy,
    "safe_to_swap": safe,
}))
sys.exit(0 if safe else 10)
PY
}

if [ "$MODE" = "check" ]; then
  check_idle || true
  exit 0
fi

if [ "$FRONTEND_ONLY" -eq 1 ] && [ "$ALLOW_SKEW_UNSAFE" -ne 1 ]; then
  echo "ABORT: --frontend-only is disabled by default because frontend/backend skew can break live API calls." >&2
  echo "Always swap matched staging nbd + dist atomically via: safe-swap.sh --wait-idle [--detach] [--desktop]" >&2
  exit 2
fi

if [ -n "$SYSTEMD_UNIT" ] && { [ "$(uname -s)" != Linux ] || [ "$SWAP_DESKTOP" -eq 1 ]; }; then
  echo "A user service requires Linux and cannot update the desktop app." >&2
  exit 1
fi

# A detached child still belongs to its parent's service. Stopping that unit would kill the updater too.
if [ -n "$SYSTEMD_UNIT" ] && grep -Fq "/$SYSTEMD_UNIT" /proc/self/cgroup; then
  echo "Run the updater outside $SYSTEMD_UNIT with systemd-run --user." >&2
  exit 1
fi

# Isolation guardrail
REAL_STAGING=$(cd "$STAGING_DIR" 2>/dev/null && pwd -P || echo "$STAGING_DIR")
REAL_LIVE=$(cd "$LIVE_DIR" 2>/dev/null && pwd -P || echo "$LIVE_DIR")
if [ "$REAL_STAGING" = "$REAL_LIVE" ]; then
  echo "ABORT: $REAL_LIVE is the live checkout. Run this script from the staging worktree." >&2
  exit 1
fi

mkdir -p "$(dirname "$LOG_FILE")" "$(dirname "$DAEMON_LOG")"

# Prints the process in a pid file while it is still a swap. The number alone may belong to something else by now.
running_swap() {
  local pid
  pid=$(cat "$1" 2>/dev/null || true)
  case "$(ps -ww -o command= -p "${pid:-0}" 2>/dev/null || true)" in
    *safe-swap.sh* | *nb-code-update*) echo "$pid" ;;
  esac
}

SWAPPING=$(running_swap "$LOCK_FILE")
if [ -n "$SWAPPING" ]; then
  echo "ABORT: an update is being put in place right now (PID $SWAPPING). Try again in a minute." >&2
  exit 1
fi

if [ "$DETACH" -eq 1 ]; then
  # A swap that is still waiting for a quiet moment is replaced by this one.
  WAITING=$(running_swap "$PID_FILE")
  if [ -n "$WAITING" ]; then
    kill "$WAITING" 2>/dev/null || true
  fi
  if [ "$MODE" = "checkpoint" ]; then
    ARGS=("--checkpoint-resume" "--timeout" "$TIMEOUT_SECS")
  else
    ARGS=("--wait-idle" "--timeout" "$TIMEOUT_SECS")
  fi
  if [ "$SWAP_DESKTOP" -eq 1 ]; then ARGS+=("--desktop"); fi
  if [ -n "$POST_CMD" ]; then ARGS+=("--post-cmd" "$POST_CMD"); fi
  # Use python start_new_session=True so killing nbd can NEVER SIGHUP/SIGTERM the detached swapper!
  NEW_PID=$(python3 - "$0" "$LOG_FILE" "${ARGS[@]}" <<'PY'
import subprocess, sys
script, log_path, *args = sys.argv[1:]
with open(log_path, "ab") as log_f, open("/dev/null", "rb") as devnull:
    p = subprocess.Popen(
        [script, *args],
        stdin=devnull,
        stdout=log_f,
        stderr=subprocess.STDOUT,
        start_new_session=True,
        close_fds=True,
    )
print(p.pid)
PY
)
  echo "$NEW_PID" > "$PID_FILE"
  if [ "$MODE" = "checkpoint" ]; then
    echo "ARMED detached safe-swap (checkpoint-and-resume) PID=$NEW_PID -> $LOG_FILE (auto-resume + LKG rollback enabled)"
  else
    echo "ARMED detached safe-swap watcher PID=$NEW_PID -> $LOG_FILE (will swap on next quiet turn boundary, auto-rollback enabled)"
  fi
  exit 0
fi

# --- Verify staged bundle integrity BEFORE waiting or touching live ---
if [ ! -x "$STAGING_DIR/target/release/nbd" ]; then
  echo "[$(ts)] ERROR: Pre-built staging binary missing at $STAGING_DIR/target/release/nbd. Run scripts/staging-test.sh first." >&2
  exit 1
fi
if [ ! -f "$STAGING_DIR/apps/web/dist/index.html" ]; then
  echo "[$(ts)] ERROR: Pre-built staging frontend missing at $STAGING_DIR/apps/web/dist. Run scripts/staging-test.sh first." >&2
  exit 1
fi

TARGET_SHA=$(git -C "$STAGING_DIR" rev-parse --short HEAD)
if [ -n "$(git -C "$STAGING_DIR" status --porcelain)" ]; then
  echo "[$(ts)] ERROR: $STAGING_DIR has changes that are not committed, so nobody could tell what was installed. Commit them, then run scripts/staging-test.sh again." >&2
  exit 1
fi
DIST_SHA=$(python3 - "$STAGING_DIR/apps/web/dist/nb-build.json" <<'PY'
import json, sys
try:
    print(json.load(open(sys.argv[1])).get("sha", ""))
except Exception:
    print("")
PY
)
if [ "$DIST_SHA" != "$TARGET_SHA" ]; then
  echo "[$(ts)] ERROR: Staged dist SHA ($DIST_SHA) != staging git HEAD ($TARGET_SHA). Re-run scripts/staging-test.sh first." >&2
  exit 1
fi

echo "$$" > "$PID_FILE"
HOLDS_LOCK=0
cleanup_files() {
  if [ "$(cat "$PID_FILE" 2>/dev/null || true)" = "$$" ]; then rm -f "$PID_FILE"; fi
  if [ "$HOLDS_LOCK" -eq 1 ]; then rm -f "$LOCK_FILE" "$OLD_LOCK_FILE"; fi
}
trap cleanup_files EXIT

echo "[$(ts)] safe-swap armed (mode=$MODE target_sha=$TARGET_SHA staging=$STAGING_DIR -> releases=$RELEASES_DIR port=:$LIVE_PORT desktop=$SWAP_DESKTOP timeout=${TIMEOUT_SECS}s)"

TARGET_VER=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$STAGING_DIR/apps/web/src-tauri/tauri.conf.json")
if [ -z "$SYSTEMD_UNIT" ]; then SIGN_ID=$(sign_identity); fi

if [ "$MODE" = "checkpoint" ]; then
  # Give an in-flight API caller / assistant response a brief moment to flush; the actual
  # in-memory checkpoint happens right before stop_daemon_on_port (after staging & codesign succeed).
  sleep 2
  LAST_STATUS=$(check_idle 2>&1 || true)
  echo "[$(ts)] Checkpoint-and-resume mode active: $LAST_STATUS"
else
  # --- Wait for 3 consecutive quiet seconds (NEVER interrupts active turns or subagent lanes) ---
  DEADLINE=$(( $(date +%s) + TIMEOUT_SECS ))
  QUIET_STREAK=0
  LAST_STATUS=""
  while true; do
    if STATUS_JSON=$(check_idle 2>&1); then
      LAST_STATUS="$STATUS_JSON"
      QUIET_STREAK=$((QUIET_STREAK + 1))
      if [ "$QUIET_STREAK" -ge 3 ]; then
        echo "[$(ts)] Quiet turn boundary confirmed (3s idle): $STATUS_JSON"
        break
      fi
    else
      if [ "$QUIET_STREAK" -gt 0 ]; then
        echo "[$(ts)] Activity resumed before boundary: $STATUS_JSON"
      fi
      QUIET_STREAK=0
    fi
    if [ "$(date +%s)" -ge "$DEADLINE" ]; then
      echo "[$(ts)] TIMEOUT waiting for idle turn boundary — aborting swap safely (live untouched)." >&2
      write_result "false" "$TARGET_SHA" "" "" "false" "NB Code was busy the whole time, so the update was not installed."
      exit 1
    fi
    sleep 1
  done
fi

# Capture live PID & SHA before swap
OLD_PID=$(python3 -c 'import json,sys; d=json.loads(sys.argv[1]); print(d.get("pid") or "")' "$LAST_STATUS" 2>/dev/null || true)
OLD_SHA=$(python3 -c 'import json,sys; d=json.loads(sys.argv[1]); print(d.get("build_sha") or "")' "$LAST_STATUS" 2>/dev/null || true)

# --- Acquire swap lock so nb-code-desktop watchdog pauses cleanly during swap ---
SWAPPING=$(running_swap "$LOCK_FILE")
if [ -n "$SWAPPING" ]; then
  echo "[$(ts)] ERROR: another update is being put in place (PID $SWAPPING); live untouched." >&2
  exit 1
fi
HOLDS_LOCK=1
echo "$$" > "$LOCK_FILE"
# Everyone can write to /tmp, so this must not follow a link that someone put there.
if rm -f "$OLD_LOCK_FILE" 2>/dev/null; then
  (set -o noclobber && echo "$$" > "$OLD_LOCK_FILE") 2>/dev/null || true
fi

mkdir -p "$RELEASES_DIR"
STAGE_SLOT="$RELEASES_DIR/staging-${TARGET_SHA}-$$"
CURRENT_SLOT="$RELEASES_DIR/current"
PREV_SLOT="$RELEASES_DIR/previous"

# --- Assemble & Developer-ID sign release bundle BEFORE touching live! ---
rm -rf "$STAGE_SLOT"
mkdir -p "$STAGE_SLOT"
cp "$STAGING_DIR/target/release/nbd" "$STAGE_SLOT/nbd"
chmod +x "$STAGE_SLOT/nbd"
cp -R "$STAGING_DIR/apps/web/dist" "$STAGE_SLOT/dist"
cp "$STAGE_SLOT/dist/nb-build.json" "$STAGE_SLOT/nb-build.json"
# As it is, because NB Code opens only the very file that was checked, and signing would change it.
if [ -f "$STAGING_DIR/target/release/blood-browser" ]; then
  cp -p "$STAGING_DIR/target/release/blood-browser" "$STAGE_SLOT/blood-browser"
fi

# Beside `nbd`, so that going back to the previous version takes its own along.
SCREEN_APP="NB Code Screen.app"
if [ -n "$SYSTEMD_UNIT" ]; then
  if ! cmp -s "$STAGING_DIR/target/release/nbd" "$STAGE_SLOT/nbd" || [ -z "$OLD_PID" ] ||
      [ "$OLD_PID" != "$(systemctl --user show "$SYSTEMD_UNIT" -p MainPID --value)" ]; then
    echo "The staged program changed or the service does not own the running daemon." >&2
    rm -rf "$STAGE_SLOT"
    exit 1
  fi
elif ! "$STAGING_DIR/scripts/build-screen-helper.sh" "$STAGE_SLOT/$SCREEN_APP"; then
  echo "[$(ts)] ERROR: $SCREEN_APP could not be built! Aborting BEFORE touching live." >&2
  rm -rf "$STAGE_SLOT"
  write_result "false" "$TARGET_SHA" "$OLD_SHA" "$OLD_PID" "false" "The part that sees the screen could not be built, so nothing was changed."
  exit 1
fi

if [ -z "$SYSTEMD_UNIT" ] && ! { sign_and_verify "$STAGE_SLOT/nbd" && sign_and_verify "$STAGE_SLOT/$SCREEN_APP"; }; then
  echo "[$(ts)] ERROR: Code signing/verification failed on staged nbd! Aborting BEFORE touching live." >&2
  rm -rf "$STAGE_SLOT"
  write_result "false" "$TARGET_SHA" "$OLD_SHA" "$OLD_PID" "false" "The new version could not be signed, so nothing was changed."
  exit 1
fi
echo "[$(ts)] Staged & verified release bundle at $STAGE_SLOT"

# The desktop app is prepared and signed as a copy, so a failure leaves the installed one as it was.
prepare_desktop_app() {
  local next="$APP_BUNDLE.next"
  rm -rf "$next"
  cp -Rp "$APP_BUNDLE" "$next" \
    && cp "$STAGING_DIR/apps/web/src-tauri/target/release/nb-code-desktop" "$next/Contents/MacOS/nb-code-desktop" \
    && cp "$STAGE_SLOT/nbd" "$next/Contents/MacOS/nbd" \
    && rm -f "$next/Contents/MacOS/blood-browser" \
    && { [ ! -f "$STAGE_SLOT/blood-browser" ] || cp -p "$STAGE_SLOT/blood-browser" "$next/Contents/MacOS/blood-browser"; } \
    && rm -rf "$next/Contents/Resources/dist" \
    && mkdir -p "$next/Contents/Resources" \
    && cp -R "$STAGE_SLOT/dist" "$next/Contents/Resources/dist" \
    && merge_app_info_plist "$next" \
    && rm -rf "$next/Contents/Helpers" \
    && mkdir -p "$next/Contents/Helpers" \
    && cp -Rp "$STAGE_SLOT/$SCREEN_APP" "$next/Contents/Helpers/$SCREEN_APP" \
    && sign_and_verify "$next/Contents/MacOS/nbd" \
    && sign_and_verify "$next/Contents/MacOS/nb-code-desktop" \
    && sign_and_verify "$next" \
    || { rm -rf "$next"; return 1; }
}

# The new app comes first, because it starts the new nbd.
put_desktop_app_in() {
  # Mark the window app's running note as asked-to-end before pkill so the next start does not report this update as a crash.
  if [ -f "$LIVE_HOME/desktop-running.json" ]; then
    python3 - "$LIVE_HOME/desktop-running.json" <<'PY' 2>/dev/null || true
import json, os, sys
p = sys.argv[1]
d = json.load(open(p))
d["was_asked_to_end"] = True
tmp = p + f".{os.getpid()}.tmp"
with open(tmp, "w") as f:
    json.dump(d, f, indent=2)
os.replace(tmp, p)
PY
  fi
  pkill -f "^$APP_BUNDLE/Contents/MacOS/nb-code-desktop" 2>/dev/null || true
  sleep 0.5
  rm -rf "$PREV_SLOT/NB Code.app"
  mkdir -p "$PREV_SLOT"
  mv "$APP_BUNDLE" "$PREV_SLOT/NB Code.app" || return 1
  if ! mv "$APP_BUNDLE.next" "$APP_BUNDLE"; then
    mv "$PREV_SLOT/NB Code.app" "$APP_BUNDLE"
    return 1
  fi
  NEW_APP=1
}

put_desktop_app_back() {
  [ "$NEW_APP" -eq 1 ] || return 0
  rm -rf "$APP_BUNDLE"
  mv "$PREV_SLOT/NB Code.app" "$APP_BUNDLE"
}

NEW_APP=0
if [ "$SWAP_DESKTOP" -eq 1 ] && ! prepare_desktop_app; then
  echo "[$(ts)] ERROR: the desktop app was not updated; the installed one is unchanged." >&2
  SWAP_DESKTOP=0
fi

# --- Snapshot Last-Known-Good (LKG) BEFORE stopping old daemon ---
HAVE_LKG=0
LKG_TMP="$RELEASES_DIR/previous.tmp.$$"
rm -rf "$LKG_TMP"
if [ -x "$CURRENT_SLOT/nbd" ] && [ -f "$CURRENT_SLOT/dist/index.html" ]; then
  cp -R "$CURRENT_SLOT" "$LKG_TMP"
  HAVE_LKG=1
elif [ -x "$LIVE_DIR/target/release/nbd" ] && [ -f "$LIVE_DIR/apps/web/dist/index.html" ]; then
  mkdir -p "$LKG_TMP"
  cp "$LIVE_DIR/target/release/nbd" "$LKG_TMP/nbd"
  chmod +x "$LKG_TMP/nbd"
  cp -R "$LIVE_DIR/apps/web/dist" "$LKG_TMP/dist"
  HAVE_LKG=1
fi
if [ "$HAVE_LKG" -eq 1 ]; then
  rm -rf "$PREV_SLOT"
  mv "$LKG_TMP" "$PREV_SLOT"
  echo "[$(ts)] Saved Last-Known-Good (LKG) snapshot -> $PREV_SLOT"
fi

# An nbd that the desktop app started stays listed as a zombie after it has ended.
is_running() {
  case "$(ps -o stat= -p "$1" 2>/dev/null || true)" in '' | Z*) return 1 ;; esac
}

stop_daemon_on_port() {
  local target_pid="$1"
  if [ -n "$SYSTEMD_UNIT" ]; then
    # Killing the process directly would make its supervisor restart the old build.
    systemctl --user stop "$SYSTEMD_UNIT"
    return $?
  fi
  local pids=()
  if [ -n "$target_pid" ] && kill -0 "$target_pid" 2>/dev/null; then
    pids+=("$target_pid")
  fi
  local listen_pids
  listen_pids=$(lsof -tiTCP:"${LIVE_PORT}" -sTCP:LISTEN 2>/dev/null || true)
  for lp in $listen_pids; do
    pids+=("$lp")
  done
  if [ "${#pids[@]}" -gt 0 ]; then
    kill -TERM "${pids[@]}" 2>/dev/null || true
  fi

  # Wait up to 30s for graceful exit & port release, then SIGKILL fallback
  for i in $(seq 1 300); do
    local still_listening
    still_listening=$(lsof -tiTCP:"${LIVE_PORT}" -sTCP:LISTEN 2>/dev/null || true)
    local pid_alive=0
    if [ -n "$target_pid" ] && is_running "$target_pid"; then
      pid_alive=1
    fi
    if [ -z "$still_listening" ] && [ "$pid_alive" -eq 0 ]; then
      return 0
    fi
    sleep 0.1
  done

  echo "[$(ts)] Graceful shutdown timed out on :${LIVE_PORT}; sending SIGKILL..."
  listen_pids=$(lsof -tiTCP:"${LIVE_PORT}" -sTCP:LISTEN 2>/dev/null || true)
  if [ -n "$target_pid" ]; then kill -KILL "$target_pid" 2>/dev/null || true; fi
  if [ -n "$listen_pids" ]; then kill -KILL $listen_pids 2>/dev/null || true; fi
  for _ in $(seq 1 30); do
    if [ -z "$(lsof -tiTCP:"${LIVE_PORT}" -sTCP:LISTEN 2>/dev/null || true)" ]; then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

# macOS counts what this script starts as part of the app that the replaced nbd came from, and lets nothing of an app that is
# gone into the local network. So the installed app starts nbd, when it knows how. It says which process that is.
launch_from_app() {
  local note="$LIVE_HOME/started-daemon"
  [ "$1" = "$CURRENT_SLOT" ] || return 1
  [ "$(plutil -extract NBStartsDaemon raw -o - "$APP_BUNDLE/Contents/Info.plist" 2>/dev/null)" = true ] || return 1
  rm -f "$note"
  open -n -g --env NB_CODE_PORT="$LIVE_PORT" --env NB_CODE_HOME="$LIVE_HOME" "$APP_BUNDLE" --args --start-daemon >&2 || return 1
  for _ in $(seq 1 200); do
    if [ -s "$note" ]; then
      cat "$note"
      rm -f "$note"
      return 0
    fi
    sleep 0.1
  done
  return 1
}

launch_slot_daemon() {
  local slot="$1"
  if [ -n "$SYSTEMD_UNIT" ]; then
    systemctl --user start "$SYSTEMD_UNIT" || return 1
    systemctl --user show "$SYSTEMD_UNIT" -p MainPID --value | grep -Ex '[1-9][0-9]*'
    return $?
  fi
  launch_from_app "$slot" && return 0
  python3 - "$slot/nbd" "$slot/dist" "$LIVE_PORT" "$DAEMON_LOG" "$LIVE_HOME" <<'PY'
import os, subprocess, sys
bin_path, dist_path, port, log_path, live_home = sys.argv[1:]
env = os.environ.copy()
env["NB_CODE_BIND"] = f"127.0.0.1:{port}"
env["NB_CODE_WEB_DIST"] = dist_path
env["NB_CODE_ROLE"] = "live"
env["NB_CODE_HOME"] = live_home
try:
    ws = subprocess.run(["/usr/bin/pgrep", "-x", "WindowServer"], capture_output=True, text=True).stdout.splitlines()
    for line in ws:
        if line.strip().isdigit():
            env["NB_CODE_WINDOWSERVER_PID"] = line.strip()
            break
except Exception:
    pass
with open(log_path, "ab") as log_f, open("/dev/null", "rb") as devnull:
    p = subprocess.Popen(
        [bin_path],
        stdin=devnull,
        stdout=log_f,
        stderr=subprocess.STDOUT,
        env=env,
        start_new_session=True,
        close_fds=True,
    )
print(p.pid)
PY
}

mirror_to_live_repo() {
  local slot="$1"
  if [ "$SKIP_LIVE_MIRROR" = "1" ]; then
    return 0
  fi
  if [ "$SKIP_GIT_FF" != "1" ] && [ -d "$LIVE_DIR/.git" ] && [ -z "$(git -C "$LIVE_DIR" status --porcelain)" ]; then
    git -C "$LIVE_DIR" fetch origin >/dev/null 2>&1 || true
    git -C "$LIVE_DIR" merge --ff-only origin/main >/dev/null 2>&1 || true
  fi
  mkdir -p "$LIVE_DIR/apps/web" "$LIVE_DIR/target/release"
  rm -rf "$LIVE_DIR/apps/web/dist.next" "$LIVE_DIR/apps/web/dist.prev"
  cp -R "$slot/dist" "$LIVE_DIR/apps/web/dist.next"
  if [ -d "$LIVE_DIR/apps/web/dist" ]; then
    mv "$LIVE_DIR/apps/web/dist" "$LIVE_DIR/apps/web/dist.prev"
  fi
  mv "$LIVE_DIR/apps/web/dist.next" "$LIVE_DIR/apps/web/dist"
  rm -rf "$LIVE_DIR/apps/web/dist.prev"

  cp "$slot/nbd" "$LIVE_DIR/target/release/nbd.next"
  chmod +x "$LIVE_DIR/target/release/nbd.next"
  mv -f "$LIVE_DIR/target/release/nbd.next" "$LIVE_DIR/target/release/nbd"
}

verify_landing() {
  local expected_sha="$1"
  local old_pid="$2"
  local candidate_pid="$3"

  if [ "$FAIL_POST_CHECK_FOR_TEST" = "1" ]; then
    echo "INJECTED_POST_SWAP_FAILURE_FOR_ROLLBACK_TEST" >&2
    return 1
  fi

  local ready=0
  # A busy computer takes a while, and going back would interrupt every agent once more.
  for _ in $(seq 1 360); do
    if curl -sf "http://127.0.0.1:${LIVE_PORT}/api/health" >/dev/null 2>&1; then
      ready=1
      break
    fi
    if ! kill -0 "$candidate_pid" 2>/dev/null; then
      echo "Candidate nbd PID=$candidate_pid exited before becoming healthy!" >&2
      return 1
    fi
    sleep 0.25
  done
  if [ "$ready" -ne 1 ]; then
    echo "Timed out waiting for candidate nbd on :${LIVE_PORT}" >&2
    return 1
  fi

  python3 - "$LIVE_PORT" "$expected_sha" "$old_pid" "$LIVE_HOME" <<'PY' || return 1
import base64, json, os, pathlib, re, socket, sys, urllib.error, urllib.request

port = int(sys.argv[1])
expected_sha = sys.argv[2]
old_pid = sys.argv[3]
home = pathlib.Path(sys.argv[4])
base = f"http://127.0.0.1:{port}"
access_key = ""
try:
    raw_key = json.loads((home / "access-key.json").read_text())
    if isinstance(raw_key, str) and len(raw_key) == 64:
        access_key = raw_key
except Exception:
    pass

def get(path, use_key=True):
    headers = {"X-NB-Key": access_key} if use_key and access_key else {}
    req = urllib.request.Request(f"{base}{path}", headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()

c, raw = get("/api/health")
assert c == 200, f"health HTTP {c}"
h = json.loads(raw)
assert h.get("ok") is True, f"health not ok: {h}"
if old_pid and str(h.get("pid", "")) == old_pid:
    raise AssertionError(f"stale PID {old_pid} still serving on :{port}!")
if expected_sha and expected_sha != "unknown":
    assert h.get("build_sha") == expected_sha, f"build_sha mismatch: got {h.get('build_sha')} expected {expected_sha}"
    assert h.get("web_dist_sha") == expected_sha, f"web_dist_sha mismatch: got {h.get('web_dist_sha')} expected {expected_sha}"
    assert h.get("frontend_backend_matched") is True, f"frontend/backend skew: {h}"

c_tree, raw_tree = get("/api/workspace/tree")
assert c_tree == 200, f"/api/workspace/tree HTTP {c_tree}"
json.loads(raw_tree)

c404, raw404 = get("/api/__nb_landing_probe_404__")
assert c404 == 404, f"unknown /api/* returned HTTP {c404}, expected 404 JSON"
assert json.loads(raw404).get("ok") is False

c_root, html_raw = get("/")
assert c_root == 200, f"/ returned HTTP {c_root}"
html = html_raw.decode("utf-8", "replace")
assets = set(re.findall(r'''(?:src|href)=["'](/[^"']+\.(?:js|css|svg|png|woff2?))["']''', html))
assert assets, "no built assets found in index.html"
for a in sorted(assets):
    ac, ab = get(a)
    assert ac == 200 and len(ab) > 0, f"asset {a} failed HTTP {ac}"

ws_key = base64.b64encode(os.urandom(16)).decode("ascii")
ws_proto = f"Sec-WebSocket-Protocol: nb-code, nb-key.{access_key}\r\n" if access_key else ""
with socket.create_connection(("127.0.0.1", port), timeout=30) as sock:
    sock.sendall((
        f"GET /api/events/ws HTTP/1.1\r\n"
        f"Host: 127.0.0.1:{port}\r\n"
        f"Upgrade: websocket\r\n"
        f"Connection: Upgrade\r\n"
        f"{ws_proto}"
        f"Sec-WebSocket-Key: {ws_key}\r\n"
        f"Sec-WebSocket-Version: 13\r\n\r\n"
    ).encode("ascii"))
    line = sock.recv(256).decode("utf-8", "replace").splitlines()[0]
    assert "101" in line, f"WS upgrade failed: {line}"

print(f"LANDING_GATE_OK pid={h.get('pid')} sha={h.get('build_sha')} assets={len(assets)}")
PY

  # 2-second stability dwell check (catches immediate post-boot crash-loops)
  sleep 2
  if ! kill -0 "$candidate_pid" 2>/dev/null; then
    echo "Candidate nbd PID=$candidate_pid crashed within 2s after startup!" >&2
    return 1
  fi
  curl -sf "http://127.0.0.1:${LIVE_PORT}/api/health" >/dev/null 2>&1
}

# From version 0.14 on, the addresses that Tailscale shares lead to a secret path. An older nbd doesn't know it, so with
# one of those running, phones get the plain address back.
plain_addresses() {
  curl -sf --max-time 5 "http://127.0.0.1:${LIVE_PORT}/api/health" | grep -q '"allowed"' && return 0
  python3 - "$LIVE_PORT" <<'PY' || true
import json, re, shutil, subprocess, sys
here = f"http://127.0.0.1:{sys.argv[1]}"
tailscale = shutil.which("tailscale") or "/Applications/Tailscale.app/Contents/MacOS/Tailscale"
def run(*args):
    return subprocess.run([tailscale, "serve", *args], capture_output=True, text=True, timeout=12, stdin=subprocess.DEVNULL).stdout
try:
    for address, served in (json.loads(run("status", "--json")).get("Web") or {}).items():
        to = ((served.get("Handlers") or {}).get("/") or {}).get("Proxy") or ""
        if re.fullmatch(re.escape(here) + "/[0-9a-f]{32}/?", to):
            run("--bg", f"--https={address.rsplit(':', 1)[1]}", here)
            print(f"https://{address} leads to the earlier version again", file=sys.stderr)
except (OSError, ValueError, subprocess.SubprocessError) as e:
    print(f"The addresses for phones were not looked at: {e}", file=sys.stderr)
PY
}

rollback_to_lkg() {
  local reason="$1"
  echo "[$(ts)] !!! LANDING FAILED ($reason) — INITIATING AUTOMATIC LKG ROLLBACK !!!" >&2
  stop_daemon_on_port "${NEW_PID:-}" || true

  if [ "$HAVE_LKG" -ne 1 ] || [ ! -x "$PREV_SLOT/nbd" ]; then
    echo "[$(ts)] CRITICAL: No LKG snapshot available to restore!" >&2
    write_result "false" "$TARGET_SHA" "$OLD_SHA" "" "false" "Version $TARGET_VER did not start and there was no earlier version to go back to. Details are in $LOG_FILE."
    return 1
  fi

  put_desktop_app_back || echo "[$(ts)] ERROR: the earlier desktop app is still in $PREV_SLOT" >&2
  rm -rf "$CURRENT_SLOT"
  cp -R "$PREV_SLOT" "$CURRENT_SLOT"
  local lkg_pid
  lkg_pid=$(launch_slot_daemon "$CURRENT_SLOT")

  local lkg_ok=0
  for _ in $(seq 1 360); do
    if curl -sf "http://127.0.0.1:${LIVE_PORT}/api/health" >/dev/null 2>&1; then
      lkg_ok=1
      break
    fi
    sleep 0.25
  done

  if [ "$lkg_ok" -eq 1 ]; then
    plain_addresses
    echo "[$(ts)] AUTO-ROLLBACK SUCCEEDED: LKG restored cleanly on :${LIVE_PORT} (PID=$lkg_pid, sha=${OLD_SHA:-lkg})" >&2
    write_result "false" "$TARGET_SHA" "$OLD_SHA" "$lkg_pid" "true" "Version $TARGET_VER did not start, so the earlier one is back. Details are in $LOG_FILE."
  else
    echo "[$(ts)] CRITICAL: LKG rollback also failed to bind :${LIVE_PORT}!" >&2
    write_result "false" "$TARGET_SHA" "$OLD_SHA" "" "false" "Version $TARGET_VER did not start, and going back to the earlier one failed. Details are in $LOG_FILE."
  fi
  if [ "$NEW_APP" -eq 1 ]; then open "$APP_BUNDLE"; fi
  return 1
}

# --- Execute deterministic checkpoint -> stop -> atomic promote -> launch -> full landing gate ---
if [ -n "$SYSTEMD_UNIT" ]; then
  # Recheck the service and rollback copy before pausing any work.
  NOW="$LAST_STATUS"
  if [ "$MODE" = swap ] && ! NOW=$(check_idle); then NOW='{}'; fi
  if [ "$HAVE_LKG" -ne 1 ] ||
      [ "$OLD_PID" != "$(python3 -c 'import json,sys; print(json.loads(sys.argv[1]).get("pid"))' "$NOW")" ] ||
      [ "$OLD_PID" != "$(systemctl --user show "$SYSTEMD_UNIT" -p MainPID --value)" ]; then
    rm -rf "$STAGE_SLOT"
    write_result "false" "$TARGET_SHA" "$OLD_SHA" "$OLD_PID" "false" "The service changed, became busy or could not be backed up."
    exit 1
  fi
fi
if [ "$MODE" = "checkpoint" ]; then
  PREP_RES=$(python3 - "$LIVE_PORT" "$TARGET_VER" "$LIVE_HOME" "$SYSTEMD_UNIT" <<'PY'
import json, pathlib, sys, urllib.error, urllib.request
port, ver, home, service = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3]), sys.argv[4]
headers = {"Content-Type": "application/json"}
try:
    key = json.loads((home / "access-key.json").read_text())
    if isinstance(key, str) and len(key) == 64:
        headers["X-NB-Key"] = key
except Exception:
    pass
def post(path, payload):
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=json.dumps(payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    # It saves the reply of every agent at work. Without its answer they would not go on by themselves.
    with urllib.request.urlopen(req, timeout=180) as r:
        return r.read().decode("utf-8", "replace").strip()
try:
    manifest = home / "pending-update-resume.json"
    def saved():
        return manifest.stat().st_ino if manifest.exists() and manifest.stat().st_size else None
    before = saved() if service else None
    reply = post("/api/system/prepare-update-restart", {"target_version": ver})
    if service:
        result = json.loads(reply)
        if result.get("ok") is not True:
            raise ValueError("The daemon did not confirm the checkpoint.")
        if result["checkpointed_threads"] or result["checkpointed_lanes"]:
            # The daemon atomically replaces this file. Never print or read the chat contents.
            after = saved()
            if not after or before == after:
                raise ValueError("The restart checkpoint was not saved.")
    print(f"OK:{reply}")
except urllib.error.HTTPError as e:
    if e.code == 404 and not service:
        try:
            print(f"OK_FALLBACK:{post('/api/system/prepare-aqua-respawn', {'reason': f'upgrade_to_v{ver}'})}")
        except Exception as e2:
            print(f"ERR_FALLBACK:{e2}")
    else:
        print(f"HTTP_{e.code}")
except Exception as e:
    print(f"ERR:{e}")
PY
)
  echo "[$(ts)] prepare-update-restart -> $PREP_RES"
  if [ -n "$SYSTEMD_UNIT" ] && { [[ "$PREP_RES" != OK:* ]] ||
      [ "$OLD_PID" != "$(systemctl --user show "$SYSTEMD_UNIT" -p MainPID --value)" ]; }; then
    rm -rf "$STAGE_SLOT"
    write_result "false" "$TARGET_SHA" "$OLD_SHA" "$OLD_PID" "false" "The checkpoint failed or the service changed. The daemon was not restarted."
    exit 1
  fi
fi
echo "[$(ts)] Stopping previous nbd (PID=${OLD_PID:-none}) cleanly on :${LIVE_PORT}..."
if ! stop_daemon_on_port "$OLD_PID"; then
  echo "[$(ts)] ERROR: Port :${LIVE_PORT} refused to free up; aborting swap safely." >&2
  rm -rf "$STAGE_SLOT" "$APP_BUNDLE.next"
  write_result "false" "$TARGET_SHA" "$OLD_SHA" "$OLD_PID" "false" "The running NB Code did not stop, so nothing was changed."
  exit 1
fi

# The old nbd is gone from here on, so whatever goes wrong has to end in going back to it.
if [ "$SWAP_DESKTOP" -eq 1 ] && ! put_desktop_app_in; then
  echo "[$(ts)] ERROR: the desktop app was not updated; the installed one is unchanged." >&2
fi
promote() {
  rm -rf "$CURRENT_SLOT" && mv "$STAGE_SLOT" "$CURRENT_SLOT" && NEW_PID=$(launch_slot_daemon "$CURRENT_SLOT")
}

if ! promote; then
  rollback_to_lkg "could not start the new build"
  exit 1
fi
echo "[$(ts)] Launched new nbd PID=$NEW_PID from $CURRENT_SLOT (sha=$TARGET_SHA)"

if ! verify_landing "$TARGET_SHA" "$OLD_PID" "$NEW_PID"; then
  rollback_to_lkg "post-swap landing verification failed"
  exit 1
fi

if ! mirror_to_live_repo "$CURRENT_SLOT"; then
  echo "[$(ts)] Warning: $LIVE_DIR was not updated; NB Code itself runs the new version." >&2
fi

if [ "$NEW_APP" -eq 1 ]; then
  open "$APP_BUNDLE"
  echo "[$(ts)] Signed, verified & relaunched $APP_BUNDLE"
fi

write_result "true" "$TARGET_SHA" "$OLD_SHA" "$NEW_PID" "false" "NB Code $TARGET_VER is installed."

if [ -n "$POST_CMD" ]; then
  echo "[$(ts)] Running post-swap command..."
  bash -c "$POST_CMD" || echo "[$(ts)] Warning: post-cmd exited non-zero"
fi

echo "[$(ts)] SAFE_SWAP_COMPLETE sha=$TARGET_SHA pid=$NEW_PID"
