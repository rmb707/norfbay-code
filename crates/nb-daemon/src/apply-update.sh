#!/bin/bash
# Puts a downloaded release in place, and brings the old one back if the new one does not start.
#
# NB Code starts this first, then saves its running chats, then writes "go" to its input. Without "go"
# nothing changes. Everything arrives in the environment, so no value can become part of a command:
#   NB_PID, NB_BIND, NB_HOME       the running nbd, its address and its folder
#   NB_VERSION, NB_OLD_VERSION     what must answer after the swap, or after going back
#   NB_SLOT                        the new nbd and dist
#   NB_OLD_BIN, NB_OLD_DIST        what runs now
#   NB_APP, NB_NEW_APP             the installed app and the new one next to it
set -u

rm_new() { rm -rf "$NB_SLOT" "$NB_NEW_APP"; }

read -r word
if [ "${word:-}" != go ]; then
  rm_new
  exit 0
fi

sleep 1 # The window still has to get the answer that the update has started.

current="$NB_HOME/releases/current"
previous="$NB_HOME/releases/previous"
lock="$NB_HOME/swap.lock"
log="$NB_HOME/logs/nbd.log"
mkdir -p "$NB_HOME/logs"
echo $$ > "$lock" # The desktop app starts nbd again when it is gone, but not while this exists.
trap 'rm -f "$lock"' EXIT

is_running() {
  case "$(ps -o stat= -p "$1" 2>/dev/null)" in '' | Z*) return 1 ;; esac
}

stop() {
  kill -TERM "$1" 2>/dev/null
  for _ in {1..100}; do
    is_running "$1" || return 0
    sleep 0.1
  done
  kill -KILL "$1" 2>/dev/null
  sleep 0.3
}

# macOS counts what this script starts as part of the app that the replaced nbd came from, and lets nothing of an app that is
# gone into the local network. So the new app starts nbd, when it knows how. It says which process that is.
start_from_app() {
  local note="$NB_HOME/started-daemon"
  case "$NB_BIND" in 127.0.0.1:*) ;; *) return 1 ;; esac
  [ "$(plutil -extract NBStartsDaemon raw -o - "$NB_APP/Contents/Info.plist" 2>/dev/null)" = true ] || return 1
  rm -f "$note"
  open -n -g --env NB_CODE_PORT="${NB_BIND##*:}" --env NB_CODE_HOME="$NB_HOME" "$NB_APP" --args --start-daemon || return 1
  for _ in {1..200}; do
    if [ -s "$note" ]; then
      started=$(cat "$note")
      rm -f "$note"
      return 0
    fi
    sleep 0.1
  done
  return 1
}

start() {
  start_from_app && return 0
  NB_CODE_BIND="$NB_BIND" NB_CODE_HOME="$NB_HOME" NB_CODE_WEB_DIST="$2" nohup "$1" >> "$log" 2>&1 < /dev/null &
  started=$!
}

# The first start of a new version may take a while, because it updates the database.
answers_as() {
  local tries=${NB_TRIES:-240}
  while [ "$tries" -gt 0 ]; do
    curl -sf --max-time 3 "http://$NB_BIND/api/health" 2>/dev/null | grep -qF "\"version\":\"$1\"" && return 0
    is_running "$started" || return 1
    sleep 0.25
    tries=$((tries - 1))
  done
  return 1
}

put_in() {
  if [ -d "$current" ]; then
    rm -rf "$previous"
    mv "$current" "$previous" || return 1
    moved_slot=1
  fi
  mv "$NB_SLOT" "$current" || return 1
  if [ -d "$NB_APP" ]; then
    rm -rf "$NB_APP.old"
    mv "$NB_APP" "$NB_APP.old" || return 1
    moved_app=1
  fi
  mv "$NB_NEW_APP" "$NB_APP"
}

put_back() {
  if [ "$moved_slot" = 1 ]; then
    rm -rf "$current"
    mv "$previous" "$current"
  elif [ ! -d "$NB_SLOT" ]; then
    rm -rf "$current"
  fi
  if [ "$moved_app" = 1 ]; then
    rm -rf "$NB_APP"
    mv "$NB_APP.old" "$NB_APP"
  elif [ ! -d "$NB_NEW_APP" ]; then
    rm -rf "$NB_APP"
  fi
}

report() {
  printf '{"ok":%s,"rolled_back":%s,"target_version":"%s","pid":%s,"message":"%s","updated_at":"%s"}\n' \
    "$1" "$2" "$NB_VERSION" "${started:-null}" "$3" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$NB_HOME/last-swap-result.json"
}

moved_slot=0
moved_app=0
stop "$NB_PID"
if put_in && start "$current/nbd" "$current/dist" && answers_as "$NB_VERSION"; then
  report true false "NB Code $NB_VERSION is installed."
  rm -rf "$NB_APP.old" "$NB_HOME/updates"
else
  [ -n "${started:-}" ] && stop "$started"
  put_back
  rm_new
  start "$NB_OLD_BIN" "$NB_OLD_DIST"
  if answers_as "$NB_OLD_VERSION"; then
    report false true "NB Code $NB_VERSION did not start, so version $NB_OLD_VERSION is back. Details are in logs/nbd.log."
  else
    report false false "NB Code $NB_VERSION did not start, and going back to $NB_OLD_VERSION failed. Details are in logs/nbd.log."
  fi
fi

if pkill -f "^$NB_APP/Contents/MacOS/nb-code-desktop" 2>/dev/null; then
  sleep 1
  open "$NB_APP"
fi
