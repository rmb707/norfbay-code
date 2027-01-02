//! Automatic compaction, kept-process compaction, and queued "Compact now" during a reply.
use super::*;
use nb_core::retries::{Retry, RetryReason, Whose};
use tokio::sync::Mutex as AsyncMutex;

/// Serializes tests that change app-wide `settings.json` so parallel tests never step on each other.
static SETTINGS_LOCK: std::sync::LazyLock<Arc<AsyncMutex<()>>> = std::sync::LazyLock::new(|| Arc::new(AsyncMutex::new(())));

struct RestoreSettings {
    _guard: tokio::sync::OwnedMutexGuard<()>,
    auto_compact: bool,
    auto_compact_percent: u8,
}

impl Drop for RestoreSettings {
    fn drop(&mut self) {
        // Restore only the fields we touched so parallel tests editing other settings (e.g. spending) are never clobbered.
        let mut settings = nb_core::edit_user_settings();
        settings.harness.auto_compact = self.auto_compact;
        settings.harness.auto_compact_percent = self.auto_compact_percent;
        let _ = nb_core::save_user_settings(&settings);
    }
}

async fn lock_settings() -> RestoreSettings {
    let guard = SETTINGS_LOCK.clone().lock_owned().await;
    let current = nb_core::load_user_settings().harness;
    RestoreSettings { _guard: guard, auto_compact: current.auto_compact, auto_compact_percent: current.auto_compact_percent }
}

async fn get_json(app: &App, path: &str) -> (StatusCode, Value) {
    let reply = own_client().get(format!("{}{path}", app.base)).send().await.unwrap();
    (reply.status(), reply.json().await.unwrap_or_default())
}

async fn put_json(app: &App, path: &str, body: Value) -> (StatusCode, Value) {
    let reply = own_client().put(format!("{}{path}", app.base)).json(&body).send().await.unwrap();
    (reply.status(), reply.json().await.unwrap_or_default())
}

async fn delete_json(app: &App, path: &str) -> (StatusCode, Value) {
    let reply = own_client().delete(format!("{}{path}", app.base)).send().await.unwrap();
    (reply.status(), reply.json().await.unwrap_or_default())
}

async fn set_auto_compact(app: &App, enabled: bool, percent: u8) {
    let (status, settings) = get_json(app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    let mut harness = settings["harness"].clone();
    harness["auto_compact"] = json!(enabled);
    harness["auto_compact_percent"] = json!(percent);
    let (status, saved) = put_json(app, "/api/settings/harness", harness).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
}

fn set_window(app: &App, thread_id: &str, window: usize) {
    app.state.store.set_thread_context_window(thread_id, Some(window)).unwrap();
}

fn last_context_tokens(app: &App) -> Option<i64> {
    app.timeline()
        .iter()
        .rev()
        .find(|item| item.role == "assistant")
        .and_then(|item| serde_json::from_str::<Value>(&item.metadata_json).ok())
        .and_then(|meta| meta["context"]["tokens"].as_i64())
}

async fn until_soon(app: &App, what: &str, done: impl Fn(&App) -> bool) {
    for _ in 0..400 {
        if done(app) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never happened within 8s: {what}; the thread says {:?}", app.said());
}

/// Interactive fake Claude Code that keeps running while a background task (`build`) is active,
/// supports `/compact` on the SAME kept process (with optional `slow_compact` gate or `fail_compact`),
/// records every event in `events.log`, and wakes up when `built` appears.
const CLAUDE_KEPT_COMPACT: &str = r#"node -e '
const fs = require("fs");
const rl = require("readline").createInterface({ input: process.stdin });
const runNum = process.env.RUN_NUM || "1";
const isChat = process.argv.includes("--permission-prompt-tool");
if (isChat) fs.appendFileSync("chat-starts.log", runNum + "\n");
const sid = "session-1";
const out = (v) => process.stdout.write(JSON.stringify(v) + "\n");
const log = (line) => fs.appendFileSync("events.log", line + "\n");
const state = (s) => out({ type: "system", subtype: "session_state_changed", state: s, session_id: sid });
const tasks = (list) => out({ type: "system", subtype: "background_tasks_changed", tasks: list, session_id: sid });
const readTokens = () => fs.existsSync("tokens") ? Number(fs.readFileSync("tokens", "utf8").trim()) : 170000;
const postTokens = () => fs.existsSync("post_tokens") ? Number(fs.readFileSync("post_tokens", "utf8").trim()) : 20000;
const waitFor = (file) => new Promise((resolve) => {
  if (fs.existsSync(file)) return resolve();
  const id = setInterval(() => { if (fs.existsSync(file)) { clearInterval(id); resolve(); } }, 20);
});
let bgActive = false;
let busy = false;
const queue = [];

async function handle(ev) {
  const text = typeof ev.message?.content === "string"
    ? ev.message.content
    : (ev.message?.content || []).map((p) => p.text || "").join("\n");
  out({ type: "system", subtype: "init", session_id: sid, model: "m" });
  state("running");
  out({ type: "user", uuid: ev.uuid || null, message: ev.message, isReplay: true, parent_tool_use_id: null, session_id: sid });

  if (text.trim() === "/compact") {
    log("compact-start:" + runNum);
    fs.writeFileSync("compacting." + runNum, "1");
    if (fs.existsSync("slow_compact")) await waitFor("finish_compact");
    if (fs.existsSync("fail_compact")) {
      log("compact-fail:" + runNum);
      out({ type: "result", is_error: false, result: "Too short", session_id: sid });
      state("idle");
      return;
    }
    log("compact:" + runNum);
    fs.appendFileSync("compacts." + runNum, "/compact\n");
    out({ type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "manual", post_tokens: postTokens() }, session_id: sid });
    out({ type: "result", is_error: false, result: "", session_id: sid });
    state("idle");
    return;
  }

  const lastLine = text.trim().split("\n").pop().trim();
  log("msg:" + lastLine);
  fs.appendFileSync("prompt." + runNum, text + "\n");
  if (text.includes("[[hold]]")) await waitFor("go." + runNum);
  if (text.includes("[[build]]") && !bgActive) {
    bgActive = true;
    tasks([{ task_id: "b1", task_type: "local_bash", description: "Build the app", start_time: Date.now() }]);
    void waitFor("built").then(async () => {
      while (busy) await new Promise((r) => setTimeout(r, 20));
      bgActive = false;
      tasks([]);
      state("running");
      log("bg-done:" + runNum);
      out({ type: "assistant", message: { id: "bg", content: [{ type: "text", text: "Build finished cleanly." }], usage: { input_tokens: 15000, output_tokens: 50 } }, parent_tool_use_id: null, session_id: sid });
      out({ type: "result", is_error: false, result: "Build finished cleanly.", session_id: sid });
      state("idle");
    });
  }
  const usage = { input_tokens: readTokens(), output_tokens: 50 };
  const reply = "reply:" + lastLine.replace(/\[\[.*?\]\]/g, "").trim();
  out({ type: "assistant", message: { id: "m-" + Date.now(), content: [{ type: "text", text: reply }], usage }, parent_tool_use_id: null, session_id: sid });
  out({ type: "result", is_error: false, result: reply, session_id: sid });
  state("idle");
}

async function drain() {
  if (busy) return;
  busy = true;
  while (queue.length) {
    await handle(queue.shift());
  }
  busy = false;
}

rl.on("line", (line) => {
  if (!line.trim()) return;
  const ev = JSON.parse(line);
  if (ev.type === "control_request" && ev.request?.subtype === "initialize") {
    out({ type: "control_response", response: { subtype: "success", request_id: ev.request_id, response: { models: [{ value: "m", resolvedModel: "m" }] } } });
    return;
  }
  if (ev.type === "control_request" && ev.request?.subtype === "get_context_usage") {
    out({ type: "control_response", response: { subtype: "success", request_id: ev.request_id, response: { totalTokens: readTokens(), rawMaxTokens: 200000, autoCompactThreshold: 0, isAutoCompactEnabled: false } } });
    return;
  }
  if (ev.type === "user") {
    queue.push(ev);
    void drain();
  }
});
rl.on("close", () => process.exit(0));
' -- "$@""#;

fn claude_kept_script() -> String {
    format!("RUN_NUM=$n {CLAUDE_KEPT_COMPACT}\n")
}

#[tokio::test]
async fn old_settings_file_loads_auto_compact_defaults() {
    let _lock = lock_settings().await;
    let mut old = serde_json::to_value(nb_core::PersistedUserSettings::default()).unwrap();
    let harness = old["harness"].as_object_mut().unwrap();
    harness.remove("auto_compact");
    harness.remove("auto_compact_percent");
    let path = nb_core::settings::user_settings_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&old).unwrap()).unwrap();

    let app = app().await;
    let (status, body) = get_json(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["harness"]["auto_compact"], json!(true), "default on for old settings: {body}");
    assert_eq!(body["harness"]["auto_compact_percent"], json!(80), "default 80% for old settings: {body}");

    // Out-of-range percents clamp to 50..=90.
    let mut h = body["harness"].clone();
    h["auto_compact_percent"] = json!(20);
    let (status, saved) = put_json(&app, "/api/settings/harness", h.clone()).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["harness"]["auto_compact_percent"], json!(50));

    h["auto_compact_percent"] = json!(99);
    let (status, saved) = put_json(&app, "/api/settings/harness", h.clone()).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["harness"]["auto_compact_percent"], json!(90));

    h["auto_compact"] = json!(false);
    h["auto_compact_percent"] = json!(65);
    let (status, saved) = put_json(&app, "/api/settings/harness", h).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (_, reloaded) = get_json(&app, "/api/settings").await;
    assert_eq!(reloaded["harness"]["auto_compact"], json!(false));
    assert_eq!(reloaded["harness"]["auto_compact_percent"], json!(65));
}

#[tokio::test]
async fn claude_waiting_with_background_command_compacts_and_command_survives() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    set_window(&app, &app.thread_id, 200_000);
    claude.tell("tokens", "170000");
    crate::background::watch(app.state.clone());

    app.thread("send", json!({ "content": "start it [[build]]" })).await;
    until_soon(&app, "auto-compact ran on the kept process", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && claude.saw("compacts.1").contains("/compact")
    })
    .await;

    assert_eq!(claude.saw("chat-starts.log").lines().count(), 1, "must reuse the same kept process: {}", claude.saw("chat-starts.log"));
    let left: Vec<_> = nb_providers::left_running(&app.thread_id).into_iter().map(|t| t.what).collect();
    assert_eq!(left, ["Build the app"], "background command must survive compaction");
    assert_eq!(last_context_tokens(&app), Some(20_000), "context updated after compaction");

    // When the background command ends, Claude still goes on by itself in the same process.
    claude.go("built");
    app.until("background completion reply arrives", |a| {
        !a.state.is_busy(&a.thread_id) && a.said().iter().any(|s| s.contains("Build finished cleanly."))
    })
    .await;
    assert_eq!(claude.saw("chat-starts.log").lines().count(), 1, "continuation still uses the same kept process");
    assert!(nb_providers::left_running(&app.thread_id).is_empty());
}

#[tokio::test]
async fn below_threshold_does_not_compact_and_custom_threshold_triggers() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    set_window(&app, &app.thread_id, 200_000);
    claude.tell("tokens", "140000"); // 70% < 80%

    app.thread("send", json!({ "content": "first" })).await;
    app.until("first reply done", |a| !a.state.is_busy(&a.thread_id) && a.said().iter().any(|s| s == "reply:first")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        claude.saw("events.log").lines().all(|l| !l.starts_with("compact")),
        "70% must not compact at 80% threshold: {}",
        claude.saw("events.log")
    );

    // Lower threshold to 65%: next reply at 70% MUST compact.
    set_auto_compact(&app, true, 65).await;
    app.thread("send", json!({ "content": "second" })).await;
    until_soon(&app, "compacts at custom 65% threshold", |_| claude.saw("events.log").contains("compact:")).await;
    app.until("idle after compact", |a| !a.state.is_busy(&a.thread_id) && crate::going_on::what(&a.state, &a.thread_id).is_none()).await;
    assert_eq!(last_context_tokens(&app), Some(20_000));
}

#[tokio::test]
async fn setting_off_disables_auto_compact() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, false, 80).await;

    // 1. Even on a model NB Code runs itself (OpenAiCompat), auto_compact=false must prevent automatic summary compaction.
    set_window(&app, &app.thread_id, 4_096);
    for i in 0..4 {
        app.model.say(&format!("answer {i} {}", "word ".repeat(600)));
        app.thread("send", json!({ "content": format!("msg {i} {}", "text ".repeat(600)) })).await;
        app.until("api reply done", |a| !a.state.is_busy(&a.thread_id) && a.said().iter().any(|s| s.starts_with(&format!("answer {i}"))))
            .await;
    }
    // Queue a summary response in case the old code tries to summarize with own model.
    app.model.say(&format!("## Goal\n{}", "Summary text for testing. ".repeat(12)));
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(app.timeline().iter().all(|m| m.role != "summary"), "auto_compact=false must disable automatic compaction for API models too");

    // 2. And on a Claude CLI thread at 92.5%, nothing compacts either.
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    let made = app
        .post(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "OffClaude", "provider_id": "claude", "model": "m" }))
        .await
        .1;
    let ctid = made["thread"]["id"].as_str().unwrap().to_string();
    set_window(&app, &ctid, 200_000);
    claude.tell("tokens", "185000"); // 92.5%

    app.post(&format!("/api/threads/{ctid}/send"), json!({ "content": "big turn" })).await;
    until_soon(&app, "reply done", |a| {
        !a.state.is_busy(&ctid) && a.state.store.list_thread_timeline(&ctid, 50).unwrap().iter().any(|m| m.content == "reply:big turn")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!claude.saw("events.log").contains("compact"), "auto_compact=false must never compact: {}", claude.saw("events.log"));
}

#[tokio::test]
async fn stopped_chat_does_not_auto_compact() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    set_window(&app, &app.thread_id, 200_000);
    claude.tell("tokens", "185000");

    app.thread("send", json!({ "content": "work [[hold]]" })).await;
    app.until("running", |a| a.state.is_busy(&a.thread_id) && claude.dir.join("prompt.1").exists()).await;

    // Request compact during the reply, then Stop the chat.
    let (status, body) = app.thread("compact", json!({})).await;
    assert!(status.is_success(), "compact during reply should succeed/queue: {status} {body}");
    let (stop_status, _) = app.thread("stop", json!({})).await;
    assert_eq!(stop_status, StatusCode::OK);
    claude.go("go.1");
    tokio::time::sleep(Duration::from_millis(500)).await;

    let (_, state) = get_json(&app, &format!("/api/threads/{}/state", app.thread_id)).await;
    assert_eq!(state["compact_pending"], json!(false), "Stop must clear pending compact");
    assert!(!claude.saw("events.log").contains("compact"), "stopped chat must not compact: {}", claude.saw("events.log"));
}

#[tokio::test]
async fn message_during_compaction_is_not_lost() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    set_window(&app, &app.thread_id, 200_000);
    claude.tell("tokens", "170000");
    claude.go("slow_compact");
    crate::background::watch(app.state.clone());

    app.thread("send", json!({ "content": "start [[build]]" })).await;
    until_soon(&app, "compaction started on kept process", |_| claude.dir.join("compacting.1").exists()).await;

    // Send a user message right in the middle of compaction.
    let (status, sent) = app.thread("send", json!({ "content": "also check the logs" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{sent}");

    // Let compaction finish.
    claude.tell("tokens", "25000");
    claude.go("finish_compact");

    app.until("queued user message answered after compaction", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && a.said().iter().any(|s| s == "reply:also check the logs")
    })
    .await;

    let log = claude.saw("events.log");
    let compact_at = log.find("compact:1").expect("compact happened");
    let msg_at = log.find("msg:also check the logs").expect("user message delivered");
    assert!(compact_at < msg_at, "message must go out right after compaction: {log}");
    assert_eq!(claude.saw("chat-starts.log").lines().count(), 1, "same kept process throughout: {}", claude.saw("chat-starts.log"));
    assert_eq!(nb_providers::left_running(&app.thread_id).len(), 1, "background command still alive");
    nb_providers::end_background_work(&app.thread_id).await;
}

#[tokio::test]
async fn compact_now_during_reply_remembered_cancellable_and_before_queue() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, false, 80).await; // Manual only, to prove D specifically.
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    set_window(&app, &app.thread_id, 200_000);
    claude.tell("tokens", "50000");

    app.thread("send", json!({ "content": "first [[hold]]" })).await;
    app.until("reply running", |a| a.state.is_busy(&a.thread_id) && claude.dir.join("prompt.1").exists()).await;

    // Ask to compact during the reply -> remembered, not 409!
    let (status, body) = app.thread("compact", json!({})).await;
    assert!(status.is_success(), "expected 200/202, got {status}: {body}");
    assert_eq!(body["queued"], json!(true), "{body}");

    let (_, st) = get_json(&app, &format!("/api/threads/{}/state", app.thread_id)).await;
    assert_eq!(st["compact_pending"], json!(true), "state must expose compact_pending");

    // Take it back.
    let (del_status, del_body) = delete_json(&app, &format!("/api/threads/{}/compact", app.thread_id)).await;
    assert_eq!(del_status, StatusCode::OK, "{del_body}");
    let (_, st) = get_json(&app, &format!("/api/threads/{}/state", app.thread_id)).await;
    assert_eq!(st["compact_pending"], json!(false));

    // Request again, and also queue a follow-up message.
    let (status, _) = app.thread("compact", json!({})).await;
    assert!(status.is_success());
    let (q_status, _) = app
        .post(&format!("/api/projects/{}/thoughts", app.project_id), json!({ "thread_id": app.thread_id, "content": "next step" }))
        .await;
    assert!(q_status.is_success());

    // Finish reply 1: compaction MUST run BEFORE "next step" goes out.
    claude.go("go.1");
    app.until("queued message answered after manual compact", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && a.said().iter().any(|s| s == "reply:next step")
    })
    .await;

    let log = claude.saw("events.log");
    let compact_at = log.find("compact:").unwrap_or_else(|| panic!("no compact in log: {log}"));
    let next_at = log.find("msg:next step").unwrap_or_else(|| panic!("no next step in log: {log}"));
    assert!(compact_at < next_at, "manual compact must run before queued messages: {log}");
    let (_, st) = get_json(&app, &format!("/api/threads/{}/state", app.thread_id)).await;
    assert_eq!(st["compact_pending"], json!(false));
}

#[tokio::test]
async fn no_compaction_loop_and_quiet_failure() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    set_window(&app, &app.thread_id, 200_000);
    // Even after compacting, tokens stay high (170k = 85%).
    claude.tell("tokens", "170000");
    claude.tell("post_tokens", "170000");

    app.thread("send", json!({ "content": "one" })).await;
    until_soon(&app, "first auto-compact done", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && claude.saw("events.log").contains("compact:")
    })
    .await;
    let compacts_after_first = claude.saw("events.log").matches("compact:").count();
    assert_eq!(compacts_after_first, 1);

    // Small follow-up reply (< WORK_BETWEEN steps): must NOT compact again.
    app.thread("send", json!({ "content": "two" })).await;
    app.until("second reply done", |a| !a.state.is_busy(&a.thread_id) && a.said().iter().any(|s| s == "reply:two")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        claude.saw("events.log").matches("compact:").count(),
        1,
        "must not compact twice without WORK_BETWEEN: {}",
        claude.saw("events.log")
    );

    // Failed automatic compaction: quiet line, no error activity, no endless retry.
    let made = app
        .post(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "FailQuiet", "provider_id": "claude", "model": "m" }))
        .await
        .1;
    let fail_tid = made["thread"]["id"].as_str().unwrap().to_string();
    set_window(&app, &fail_tid, 200_000);
    claude.go("fail_compact");

    app.post(&format!("/api/threads/{fail_tid}/send"), json!({ "content": "try one" })).await;
    until_soon(&app, "failed compact recorded quietly", |a| {
        !a.state.is_busy(&fail_tid)
            && crate::going_on::what(&a.state, &fail_tid).is_none()
            && claude.saw("events.log").contains("compact-fail:")
    })
    .await;

    let fail_tl = app.state.store.list_thread_timeline(&fail_tid, 50).unwrap();
    let quiet_lines: Vec<_> =
        fail_tl.iter().filter(|m| m.role == "epoch_divider" && m.metadata_json.contains("auto_compact_failed")).collect();
    assert_eq!(
        quiet_lines.len(),
        1,
        "expected one quiet line on failed auto-compact: {:?}",
        fail_tl.iter().map(|m| (&m.role, &m.content, &m.metadata_json)).collect::<Vec<_>>()
    );
    let live = app.state.live_threads.read().unwrap().get(&fail_tid).cloned();
    assert_ne!(live.as_ref().map(|(s, _)| s.as_str()), Some("error"), "failed auto-compact must not set error activity: {live:?}");

    // Follow-up reply must NOT retry failed auto-compact immediately.
    app.post(&format!("/api/threads/{fail_tid}/send"), json!({ "content": "try two" })).await;
    app.until("second reply on failed thread done", |a| {
        !a.state.is_busy(&fail_tid)
            && a.state.store.list_thread_timeline(&fail_tid, 50).unwrap().iter().any(|m| m.content == "reply:try two")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(claude.saw("events.log").matches("compact-fail:").count(), 1, "must not repeat failed auto-compact endlessly");
}

#[tokio::test]
async fn quota_waiting_chat_does_not_auto_compact() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    set_window(&app, &app.thread_id, 200_000);
    claude.tell("tokens", "180000");

    // Another thread on the same provider is waiting for a quota reset.
    let other = app
        .post(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "QuotaWait", "provider_id": "claude", "model": "m" }))
        .await
        .1;
    let other_id = other["thread"]["id"].as_str().unwrap().to_string();
    app.state
        .store
        .save_retry(&Retry {
            whose: Whose::Thread(other_id.clone()),
            at: Some(chrono::Utc::now() + chrono::TimeDelta::hours(1)),
            why: RetryReason {
                cause: "usage_limit".into(),
                reason: "Claude usage limit reached. Wait until it resets.".into(),
                refused: 1,
                in_a_row: 1,
                cut_off: 0,
                task: "work".into(),
                max_output_tokens: None,
                goal: None,
            },
        })
        .unwrap();

    app.thread("send", json!({ "content": "during quota wait" })).await;
    app.until("reply done", |a| !a.state.is_busy(&a.thread_id) && a.said().iter().any(|s| s == "reply:during quota wait")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!claude.saw("events.log").contains("compact"), "must not auto-compact while provider waits for quota");

    // Once the quota wait is over, the next reply above the threshold DOES auto-compact.
    app.state.store.forget_retry(&other_id).unwrap();
    app.thread("send", json!({ "content": "after quota wait" })).await;
    until_soon(&app, "auto-compacts once quota wait clears", |_| claude.saw("events.log").contains("compact:")).await;
}

#[tokio::test]
async fn acp_background_work_defers_compaction_until_ended() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    crate::background::watch(app.state.clone());

    // Fake Muse ACP agent: leaves "Workflow build" running on reply 1 with 85% context,
    // and answers single-question summaries when invoked without session/load.
    let muse_script = r###"node -e '
const fs = require("fs");
const rl = require("readline").createInterface({ input: process.stdin });
const out = (v) => process.stdout.write(JSON.stringify(v) + "\n");
const waitFor = (file) => new Promise((resolve) => {
  if (fs.existsSync(file)) return resolve();
  const id = setInterval(() => { if (fs.existsSync(file)) { clearInterval(id); resolve(); } }, 20);
});
// Single-question ask_once uses one_question.rs (`muse exec --json ...`).
if (!process.argv.includes("acp")) {
  const summary = "## Goal\nFinish the build workflow and keep all progress.\n\n## State right now\nThe build workflow completed cleanly with all outputs preserved for the next turn.";
  out({ payload_type: "run.output.delta", payload: { text: summary } });
  out({ payload_type: "run.terminal.completed", payload: { text: "" } });
  process.exit(0);
}
rl.on("line", async (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const ok = (result) => out({ jsonrpc: "2.0", id: req.id, result });
  if (req.method === "initialize") return ok({ protocolVersion: 1, agentCapabilities: {} });
  if (req.method === "session/new") return ok({ sessionId: "muse-s1" });
  if (req.method === "session/load") return ok({});
  if (req.method === "session/prompt") {
    const prompt = JSON.stringify(req.params);
    if (prompt.includes("[[workflow]]")) {
      out({ jsonrpc: "2.0", method: "session/update", params: { update: { sessionUpdate: "tool_call", toolCallId: "wf1", title: "Workflow build", status: "in_progress" } } });
      out({ jsonrpc: "2.0", method: "session/update", params: { update: { sessionUpdate: "usage_update", used: 85000, size: 100000 } } });
      out({ jsonrpc: "2.0", method: "session/update", params: { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Started the workflow." } } } });
      void waitFor("wf_done").then(() => {
        out({ jsonrpc: "2.0", method: "session/update", params: { update: { sessionUpdate: "tool_call_update", toolCallId: "wf1", title: "Workflow build", status: "completed" } } });
        out({ jsonrpc: "2.0", method: "session/update", params: { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Workflow finished." } } } });
        setTimeout(() => process.exit(0), 100);
      });
      return ok({ stopReason: "end_turn" });
    }
    out({ jsonrpc: "2.0", method: "session/update", params: { update: { sessionUpdate: "usage_update", used: 88000, size: 100000 } } });
    out({ jsonrpc: "2.0", method: "session/update", params: { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "All done." } } } });
    return ok({ stopReason: "end_turn" });
  }
  ok({});
});
' -- "$@""###;
    let muse = Agent::install(&app, "muse", "muse_cli", muse_script);

    app.thread("send", json!({ "content": "run it [[workflow]]" })).await;
    app.until("workflow is left running", |a| !a.state.is_busy(&a.thread_id) && !nb_providers::left_running(&a.thread_id).is_empty()).await;

    // While the workflow runs: NO summary yet, and manual compact queues instead of failing!
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(app.timeline().iter().all(|m| m.role != "summary"), "must not replace session while workflow runs");
    assert_eq!(nb_providers::left_running(&app.thread_id).len(), 1, "workflow must survive");
    let (status, body) = app.thread("compact", json!({})).await;
    assert!(status.is_success(), "manual compact during ACP workflow must defer instead of failing: {status} {body}");
    assert_eq!(body["queued"], json!(true), "{body}");

    // End the workflow: Muse goes on, finishes, and then compaction runs by itself!
    muse.go("wf_done");
    until_soon(&app, "compacted by itself once workflow ended", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && a.timeline().iter().any(|m| m.role == "summary")
    })
    .await;
    assert!(nb_providers::left_running(&app.thread_id).is_empty());
}

#[tokio::test]
async fn sums_up_at_is_used_as_auto_compact_window() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    let script = CLAUDE_KEPT_COMPACT.replace(
        "rawMaxTokens: 200000, autoCompactThreshold: 0, isAutoCompactEnabled: false",
        "rawMaxTokens: 1000000, autoCompactThreshold: 367000, isAutoCompactEnabled: true",
    );
    let claude = Agent::install(&app, "claude", "claude_cli", &format!("RUN_NUM=$n {script}\n"));
    claude.tell("tokens", "293000");

    // 293,000 of 367,000 (79.8%) at 80% threshold -> must NOT compact yet.
    app.thread("send", json!({ "content": "under" })).await;
    until_soon(&app, "first reply done", |a| !a.state.is_busy(&a.thread_id) && a.said().iter().any(|s| s == "reply:under")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!claude.saw("events.log").contains("compact:"), "293,000 of 367,000 must not compact at 80%: {}", claude.saw("events.log"));

    // 294,000 of 367,000 (80.1%) at 80% threshold -> MUST compact.
    claude.tell("tokens", "294000");
    app.thread("send", json!({ "content": "over" })).await;
    until_soon(&app, "294,000 of 367,000 triggers auto-compact", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && claude.saw("events.log").contains("compact:")
    })
    .await;
    assert_eq!(last_context_tokens(&app), Some(20_000));
}

#[tokio::test]
async fn claude_speaking_before_compact_replay_is_not_dropped() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    crate::background::watch(app.state.clone());

    // Stand-in leaves a background command running; when /compact arrives, BEFORE repeating /compact,
    // it finishes the command and speaks a real answer, then honors cancel_async_message or runs /compact.
    let script = r#"RUN_NUM=$n node -e '
const fs = require("fs");
const rl = require("readline").createInterface({ input: process.stdin });
const sid = "session-1";
const out = (v) => process.stdout.write(JSON.stringify(v) + "\n");
const state = (s) => out({ type: "system", subtype: "session_state_changed", state: s, session_id: sid });
const tasks = (list) => out({ type: "system", subtype: "background_tasks_changed", tasks: list, session_id: sid });
rl.on("line", (line) => {
  if (!line.trim()) return;
  const ev = JSON.parse(line);
  if (ev.type === "control_request" && ev.request?.subtype === "initialize") {
    out({ type: "control_response", response: { subtype: "success", request_id: ev.request_id, response: { models: [{ value: "m", resolvedModel: "m" }] } } });
    return;
  }
  if (ev.type === "control_request" && ev.request?.subtype === "get_context_usage") {
    out({ type: "control_response", response: { subtype: "success", request_id: ev.request_id, response: { totalTokens: 170000, rawMaxTokens: 200000, autoCompactThreshold: 0, isAutoCompactEnabled: false } } });
    return;
  }
  if (ev.type === "control_request" && ev.request?.subtype === "cancel_async_message") {
    out({ type: "control_response", response: { subtype: "success", request_id: ev.request_id, response: { cancelled: true } } });
    return;
  }
  if (ev.type !== "user") return;
  const text = typeof ev.message?.content === "string"
    ? ev.message.content
    : (ev.message?.content || []).map((p) => p.text || "").join("\n");
  if (text.trim() === "/compact") {
    if (!fs.existsSync("spoke")) {
      fs.writeFileSync("spoke", "1");
      // Background task ends and Claude speaks BEFORE repeating /compact!
      tasks([]);
      state("running");
      out({ type: "assistant", message: { id: "bg-msg", content: [{ type: "text", text: "Important build result: 42 warnings fixed." }], usage: { input_tokens: 175000, output_tokens: 40 } }, parent_tool_use_id: null, session_id: sid });
      out({ type: "result", is_error: false, result: "Important build result: 42 warnings fixed.", session_id: sid });
      state("idle");
      return;
    }
    out({ type: "system", subtype: "init", session_id: sid, model: "m" });
    state("running");
    out({ type: "user", uuid: ev.uuid || null, message: ev.message, isReplay: true, parent_tool_use_id: null, session_id: sid });
    fs.appendFileSync("events.log", "compact\n");
    out({ type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "manual", post_tokens: 18000 }, session_id: sid });
    out({ type: "result", is_error: false, result: "", session_id: sid });
    state("idle");
    return;
  }
  out({ type: "system", subtype: "init", session_id: sid, model: "m" });
  state("running");
  out({ type: "user", uuid: ev.uuid || null, message: ev.message, isReplay: true, parent_tool_use_id: null, session_id: sid });
  tasks([{ task_id: "b1", task_type: "local_bash", description: "Build the app", start_time: Date.now() }]);
  out({ type: "assistant", message: { id: "m1", content: [{ type: "text", text: "Started build." }], usage: { input_tokens: 170000, output_tokens: 20 } }, parent_tool_use_id: null, session_id: sid });
  out({ type: "result", is_error: false, result: "Started build.", session_id: sid });
  state("idle");
});
' -- "$@""#;
    let claude = Agent::install(&app, "claude", "claude_cli", script);
    set_window(&app, &app.thread_id, 200_000);

    app.thread("send", json!({ "content": "build now" })).await;
    until_soon(&app, "autonomous reply reached the chat and compaction finished", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && a.said().iter().any(|s| s.contains("Important build result: 42 warnings fixed."))
            && claude.saw("events.log").contains("compact")
    })
    .await;
    assert_eq!(last_context_tokens(&app), Some(18_000));
}

#[tokio::test]
async fn at_any_cost_ends_kept_claude_on_failed_compact_and_resumes_in_new_session() {
    let _lock = lock_settings().await;
    let app = app().await;
    crate::background::watch(app.state.clone());

    // Reply 1 leaves a build running; reply 2 fails with "Prompt is too long" (AtAnyCost);
    // /compact fails; single-question ask_once writes a summary; new session finishes the resumed work.
    let script = r###"RUN_NUM=$n node -e '
const fs = require("fs");
const rl = require("readline").createInterface({ input: process.stdin });
const hasTools = !process.argv.includes("--tools") || process.argv[process.argv.indexOf("--tools") + 1] !== "";
const sid = "session-" + (process.env.RUN_NUM || "1");
const out = (v) => process.stdout.write(JSON.stringify(v) + "\n");
const state = (s) => out({ type: "system", subtype: "session_state_changed", state: s, session_id: sid });
const tasks = (list) => out({ type: "system", subtype: "background_tasks_changed", tasks: list, session_id: sid });
rl.on("line", (line) => {
  if (!line.trim()) return;
  const ev = JSON.parse(line);
  if (ev.type === "control_request" && ev.request?.subtype === "initialize") {
    out({ type: "control_response", response: { subtype: "success", request_id: ev.request_id, response: { models: [{ value: "m", resolvedModel: "m" }] } } });
    return;
  }
  if (ev.type !== "user") return;
  const text = typeof ev.message?.content === "string"
    ? ev.message.content
    : (ev.message?.content || []).map((p) => p.text || "").join("\n");
  out({ type: "system", subtype: "init", session_id: sid, model: "m" });
  state("running");
  out({ type: "user", uuid: ev.uuid || null, message: ev.message, isReplay: true, parent_tool_use_id: null, session_id: sid });
  if (!hasTools) {
    const summary = "## Goal\nKeep the work going in a fresh session.\n\n## State right now\nThe prior session hit the context limit while Build the app was running and could not compact in place.";
    out({ type: "assistant", message: { id: "sum", content: [{ type: "text", text: summary }], usage: { input_tokens: 100, output_tokens: 80 } }, parent_tool_use_id: null, session_id: sid });
    out({ type: "result", is_error: false, result: summary, session_id: sid });
    state("idle");
    process.exit(0);
  }
  if (text.trim() === "/compact") {
    // Refuse to compact in place.
    out({ type: "result", is_error: false, result: "Could not compact", session_id: sid });
    state("idle");
    return;
  }
  if (text.includes("[[build]]")) {
    tasks([{ task_id: "b1", task_type: "local_bash", description: "Build the app", start_time: Date.now() }]);
    out({ type: "assistant", message: { id: "m1", content: [{ type: "text", text: "Started build." }], usage: { input_tokens: 20000, output_tokens: 20 } }, parent_tool_use_id: null, session_id: sid });
    out({ type: "result", is_error: false, result: "Started build.", session_id: sid });
    state("idle");
    return;
  }
  if (text.includes("[[too long]]") && !text.includes("older part was summed up")) {
    out({ type: "result", subtype: "error_during_execution", is_error: true, result: "Prompt is too long", session_id: sid });
    state("idle");
    return;
  }
  out({ type: "assistant", message: { id: "m2", content: [{ type: "text", text: "Continued in fresh session." }], usage: { input_tokens: 5000, output_tokens: 20 } }, parent_tool_use_id: null, session_id: sid });
  out({ type: "result", is_error: false, result: "Continued in fresh session.", session_id: sid });
  state("idle");
});
' -- "$@""###;
    let _claude = Agent::install(&app, "claude", "claude_cli", script);
    set_window(&app, &app.thread_id, 200_000);

    app.thread("send", json!({ "content": "start [[build]]" })).await;
    until_soon(&app, "build left running", |a| !a.state.is_busy(&a.thread_id) && !nb_providers::left_running(&a.thread_id).is_empty())
        .await;

    // Second turn hits context_full while the build is kept -> AtAnyCost must end the build, note it, summarize, and resume.
    app.thread("send", json!({ "content": "finish [[too long]]" })).await;
    until_soon(&app, "resumed in new session after ending background work", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && a.said().iter().any(|s| s.contains("Continued in fresh session."))
    })
    .await;

    let tl = app.timeline();
    assert!(tl.iter().any(|m| m.role == "summary"), "expected summary for new session");
    assert!(
        tl.iter().any(|m| m.role == "epoch_divider" && m.content.contains("Build the app")),
        "chat must say what background work was ended: {:?}",
        tl.iter().map(|m| (&m.role, &m.content)).collect::<Vec<_>>()
    );
    assert!(nb_providers::left_running(&app.thread_id).is_empty());
}

#[tokio::test]
async fn network_retry_mentioning_rate_or_reset_does_not_block_auto_compact() {
    let _lock = lock_settings().await;
    let app = app().await;
    set_auto_compact(&app, true, 80).await;
    let claude = Agent::install(&app, "claude", "claude_cli", &claude_kept_script());
    set_window(&app, &app.thread_id, 200_000);
    claude.tell("tokens", "180000");

    // Another thread on the same provider waits on a network error whose text contains "reset" and "generate" ("rate").
    let other = app
        .post(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "NetRetry", "provider_id": "claude", "model": "m" }))
        .await
        .1;
    let other_id = other["thread"]["id"].as_str().unwrap().to_string();
    app.state
        .store
        .save_retry(&Retry {
            whose: Whose::Thread(other_id),
            at: Some(chrono::Utc::now() + chrono::TimeDelta::hours(1)),
            why: RetryReason {
                cause: "network".into(),
                reason: "Connection reset while trying to generate reply.".into(),
                refused: 1,
                in_a_row: 1,
                cut_off: 0,
                task: "work".into(),
                max_output_tokens: None,
                goal: None,
            },
        })
        .unwrap();

    app.thread("send", json!({ "content": "should still compact" })).await;
    until_soon(&app, "network retry must not block auto-compact", |_| claude.saw("events.log").contains("compact:")).await;
}

#[tokio::test]
async fn make_room_and_go_on_clears_pending_manual_compact() {
    let _lock = lock_settings().await;
    let app = app().await;

    // Reply 1 holds on go.1, then fails with "Prompt is too long" -> triggers make_room_and_go_on.
    // While it holds, the person asks for "Compact now". make_room_and_go_on must clear that pending
    // request so /compact runs ONCE, not twice.
    let script = r#"RUN_NUM=$n node -e '
const fs = require("fs");
const rl = require("readline").createInterface({ input: process.stdin });
const sid = "session-1";
const out = (v) => process.stdout.write(JSON.stringify(v) + "\n");
const state = (s) => out({ type: "system", subtype: "session_state_changed", state: s, session_id: sid });
const waitFor = (file) => new Promise((resolve) => {
  if (fs.existsSync(file)) return resolve();
  const id = setInterval(() => { if (fs.existsSync(file)) { clearInterval(id); resolve(); } }, 20);
});
rl.on("line", async (line) => {
  if (!line.trim()) return;
  const ev = JSON.parse(line);
  if (ev.type === "control_request" && ev.request?.subtype === "initialize") {
    out({ type: "control_response", response: { subtype: "success", request_id: ev.request_id, response: { models: [{ value: "m", resolvedModel: "m" }] } } });
    return;
  }
  if (ev.type !== "user") return;
  const text = typeof ev.message?.content === "string"
    ? ev.message.content
    : (ev.message?.content || []).map((p) => p.text || "").join("\n");
  out({ type: "system", subtype: "init", session_id: sid, model: "m" });
  state("running");
  out({ type: "user", uuid: ev.uuid || null, message: ev.message, isReplay: true, parent_tool_use_id: null, session_id: sid });
  if (text.trim() === "/compact") {
    fs.appendFileSync("compacts.log", "/compact\n");
    out({ type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "manual", post_tokens: 15000 }, session_id: sid });
    out({ type: "result", is_error: false, result: "", session_id: sid });
    state("idle");
    return;
  }
  if (text.includes("[[seed]]")) {
    out({ type: "assistant", message: { id: "m0", content: [{ type: "text", text: "Seeded." }], usage: { input_tokens: 1000, output_tokens: 10 } }, parent_tool_use_id: null, session_id: sid });
    out({ type: "result", is_error: false, result: "Seeded.", session_id: sid });
    state("idle");
    return;
  }
  if (text.includes("[[too long]]") && !fs.existsSync("compacts.log")) {
    fs.writeFileSync("holding", "1");
    await waitFor("go");
    out({ type: "result", subtype: "error_during_execution", is_error: true, result: "Prompt is too long", session_id: sid });
    state("idle");
    return;
  }
  out({ type: "assistant", message: { id: "m2", content: [{ type: "text", text: "Done after room." }], usage: { input_tokens: 16000, output_tokens: 10 } }, parent_tool_use_id: null, session_id: sid });
  out({ type: "result", is_error: false, result: "Done after room.", session_id: sid });
  state("idle");
});
' -- "$@""#;
    let claude = Agent::install(&app, "claude", "claude_cli", script);
    set_window(&app, &app.thread_id, 200_000);

    app.thread("send", json!({ "content": "init [[seed]]" })).await;
    until_soon(&app, "seeded", |a| !a.state.is_busy(&a.thread_id) && a.said().iter().any(|s| s == "Seeded.")).await;

    app.thread("send", json!({ "content": "big [[too long]]" })).await;
    until_soon(&app, "holding", |_| claude.dir.join("holding").exists()).await;

    let (st, body) = app.thread("compact", json!({})).await;
    assert!(st.is_success() && body["queued"] == json!(true), "{st} {body}");

    claude.go("go");
    until_soon(&app, "resumed and finished", |a| {
        !a.state.is_busy(&a.thread_id)
            && crate::going_on::what(&a.state, &a.thread_id).is_none()
            && a.said().iter().any(|s| s == "Done after room.")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(claude.saw("compacts.log").lines().count(), 1, "must compact once, not twice: {}", claude.saw("compacts.log"));
    let (_, state) = get_json(&app, &format!("/api/threads/{}/state", app.thread_id)).await;
    assert_eq!(state["compact_pending"], json!(false));
}

async fn project_chat() -> App {
    let app = app().await;
    app.state.store.set_project_master(&app.project_id, Some(&app.thread_id)).unwrap();
    app.state
        .store
        .set_mission(
            &app.project_id,
            &json!({
                "action":"start","vision":"Two strangers play together","milestone":"First arrival",
                "acceptance":"Players must start in different towns","revision":0,"capacity":2
            }),
        )
        .unwrap()
        .unwrap();
    app
}

#[tokio::test]
async fn project_chat_changes_context_and_the_goal_goes_on_in_the_same_thread() {
    let _lock = lock_settings().await;
    let app = project_chat().await;
    set_auto_compact(&app, true, 70).await;
    let epoch = app.state.store.get_active_epoch(&app.project_id).unwrap();
    let old: Vec<_> = (0..crate::compaction::AUTO_ROWS)
        .map(|n| TimelineItem {
            id: nb_core::new_id("msg"),
            project_id: app.project_id.clone(),
            thread_id: Some(app.thread_id.clone()),
            epoch_id: epoch.id.clone(),
            lane_id: None,
            role: "assistant".into(),
            content: format!("old-worker-payload-{n}"),
            metadata_json: "{}".into(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: chrono::Utc::now(),
        })
        .collect();
    app.state.store.append_together(&old).unwrap();
    app.state.store.set_thread_provider_session(&app.thread_id, "prior", Some("scripted")).unwrap();
    app.model.say("First arrival needs a second account.");
    app.model.say(r#"{"result":"not_met","reason":"Check the second account"}"#);
    let (status, _) = app.thread("send", json!({"content":"/goal Verify both arrivals"})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    app.until_asked(3).await;
    let model = app.model.conversation.lock().unwrap().clone();
    assert!(!model.contains("old-worker-payload-"));
    assert!(model.contains("different towns") && model.contains("Verify both arrivals") && model.contains("second account"));
    let thread = app.state.store.get_thread(&app.thread_id).unwrap().unwrap();
    assert!(thread.provider_session_id.is_none());
    assert_eq!(app.state.store.mission_master(&app.project_id).as_deref(), Some(app.thread_id.as_str()));
    let context = app.state.store.list_thread_context(&app.thread_id, 400).unwrap();
    assert_eq!(context[0].role, "summary");
    assert_eq!(context.iter().filter(|i| i.role == "summary").count(), 1);
    assert!(app.state.store.list_thread_timeline(&app.thread_id, 400).unwrap().iter().any(|i| i.id == old[0].id));
    app.model.say("Both arrivals checked.");
    app.model.say(r#"{"result":"met","reason":"Both arrived"}"#);
    app.until("same goal completed", |a| {
        a.state.store.goal(&a.thread_id).unwrap().is_some_and(|g| g.status == nb_core::goals::GoalStatus::Met && g.turns == 2)
    })
    .await;
    app.until_idle().await;
}

#[tokio::test]
async fn project_chat_rolls_back_a_stale_handoff_without_losing_the_session() {
    let app = project_chat().await;
    app.state.store.set_thread_provider_session(&app.thread_id, "prior", Some("scripted")).unwrap();
    let thread = app.state.store.get_thread(&app.thread_id).unwrap().unwrap();
    app.state.say(&app.thread_id, "Keep the second town", json!({}));
    let mut item = app.state.store.list_thread_timeline(&app.thread_id, 1).unwrap().pop().unwrap();
    item.id = nb_core::new_id("msg");
    item.role = "summary".into();
    item.created_at = chrono::Utc::now();
    assert!(app.state.store.checkpoint_project_chat(&thread, "stale", 1, &item).is_err());
    assert_eq!(app.state.store.get_thread(&app.thread_id).unwrap().unwrap().provider_session_id.as_deref(), Some("prior"));
    assert_eq!(app.state.store.list_thread_timeline(&app.thread_id, 1).unwrap()[0].content, "Keep the second town");
}

#[tokio::test]
async fn project_chat_recovers_the_queue_and_keeps_earlier_directions_across_two_handoffs() {
    let app = project_chat().await;
    app.model.say("Got it.");
    app.thread("send", json!({"content":"Keep the existing sign-in flow."})).await;
    app.until_asked(1).await;
    app.until_idle().await;
    for turn in 0..2 {
        let queued = format!("Continue with pairing {turn}");
        app.state.store.enqueue_thought(&app.project_id, &app.thread_id, &queued).unwrap();
        let interrupted = crate::orchestrator::PendingResumeThread {
            thread_id: app.thread_id.clone(),
            project_id: app.project_id.clone(),
            provider_id: "scripted".into(),
            model: "m".into(),
            effort: "high".into(),
            max_output_tokens: None,
            original_prompt: "Verify the town pairing".into(),
            progress_summary: "First player signed in".into(),
            completed_tools: 1,
        };
        crate::compaction::make_room_and_go_on(app.state.clone(), interrupted, None);
        app.until_asked(2 + turn * 2).await;
        assert!(app.model.conversation.lock().unwrap().contains("Keep the existing sign-in flow."));
        app.model.say("Recovered the interrupted work.");
        app.until_asked(3 + turn * 2).await;
        assert!(app.prompt(2 + turn * 2).contains(&queued));
        app.model.say("Pairing checked.");
        app.until_idle().await;
    }
    assert_eq!(app.timeline().iter().filter(|i| i.role == "summary").count(), 2);
    assert!(app.state.store.list_queued_thoughts_for_thread(&app.project_id, &app.thread_id).unwrap().is_empty());
}

#[tokio::test]
async fn project_chat_retains_mid_reply_direction_and_can_read_the_omitted_middle() {
    let app = project_chat().await;
    let send = |words: &str, meta: Value| {
        let id = nb_core::new_id("msg");
        app.state
            .store
            .append_timeline(&TimelineItem {
                id: id.clone(),
                project_id: app.project_id.clone(),
                thread_id: Some(app.thread_id.clone()),
                epoch_id: app.state.store.get_active_epoch(&app.project_id).unwrap().id,
                lane_id: None,
                role: "user".into(),
                content: words.into(),
                metadata_json: meta.to_string(),
                tokens_in: 0,
                tokens_out: 0,
                cached_tokens: 0,
                provider_id: None,
                model: None,
                node: None,
                latency_ms: None,
                created_at: chrono::Utc::now(),
            })
            .unwrap();
        id
    };
    send("Keep both routes.", json!({}));
    let long = format!("Begin here. {}The bridge stays open. {}End at the dock.", "a ".repeat(800), "b ".repeat(800));
    let original = send(&long, json!({"kind":"steer","mode":"live_inject"}));
    let agent = send("Worker message must stay out.", json!({"kind":"steer","by_agent":true}));
    send("[From Worker] Report only.", json!({"kind":"steer"}));
    send("Keep the original gate.", json!({"kind":"steer","mode":"checkpoint_handoff"}));
    send("Okay thanks.", json!({"kind":"steer"}));
    for _ in 0..10 {
        send("Continue please.", json!({}));
    }
    for n in 0..9 {
        send(&format!("Next request {n}"), json!({}));
    }
    for _ in 0..9 {
        send("Keep going.", json!({}));
    }
    for turn in 0..2 {
        crate::compaction::make_room_and_go_on(
            app.state.clone(),
            crate::orchestrator::PendingResumeThread {
                thread_id: app.thread_id.clone(),
                project_id: app.project_id.clone(),
                provider_id: "scripted".into(),
                model: "m".into(),
                effort: "high".into(),
                max_output_tokens: None,
                original_prompt: "Continue".into(),
                progress_summary: String::new(),
                completed_tools: 1,
            },
            None,
        );
        app.until_asked(turn + 1).await;
        let context = app.state.store.list_thread_context(&app.thread_id, 50).unwrap();
        let msg = &context[0];
        let details: Value = serde_json::from_str(&msg.metadata_json).unwrap();
        assert_eq!(details["requests"].as_array().unwrap().len(), 6);
        assert!(msg.content.contains("Keep both routes.") && msg.content.contains("End at the dock."));
        assert!(msg.content.contains(&original) && msg.content.contains("Next request 8"));
        assert!(msg.content.contains("Keep the original gate.") && msg.content.contains("Okay thanks."));
        assert_eq!(msg.content.matches("Keep going.").count(), 1);
        assert!(
            !msg.content.contains("bridge stays open") && !msg.content.contains("Worker message") && !msg.content.contains("Report only.")
        );
        app.model.say("Continued.");
        app.until_idle().await;
    }
    let read = |id: &str| own_client().get(format!("{}/api/threads/{}/messages?message_id={}", app.base, app.thread_id, id)).send();
    assert_eq!(read(&original).await.unwrap().json::<Value>().await.unwrap()["content"], long);
    assert_eq!(read(&agent).await.unwrap().status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn project_chat_keeps_the_person_separate_from_an_idle_agent_and_a_mixed_queue() {
    let app = project_chat().await;
    let req = crate::api::MasterMessageReq { content: "Unmarked agent note".into(), ..Default::default() };
    let _reply = crate::api::send_by_steer(&app.state, &app.thread_id, req, crate::access::ByAgent(true), crate::in_sandbox::Asker::FREE)
        .await
        .unwrap();
    app.until_asked(1).await;
    let note = app.timeline().into_iter().find(|item| item.content == "Unmarked agent note").unwrap();
    assert!(crate::sent_messages::project_request(&note).is_none());
    for (body, agent) in [("Agent report", true), ("Keep the tunnel ✨", false), ("Extra report", true), ("And the river", false)] {
        app.thread("send", json!({"content":body,"by_agent":agent})).await;
    }
    app.model.say("First reply.");
    app.until_asked(2).await;
    let queued = app.timeline().into_iter().find(|item| item.content.contains("Keep the tunnel")).unwrap();
    assert!(queued.content.contains("Agent report") && queued.content.contains("Extra report"));
    assert_eq!(crate::sent_messages::project_request(&queued).as_deref(), Some("Keep the tunnel ✨\n\nAnd the river"));
    app.model.say("Second reply.");
    app.until_idle().await;
}

#[tokio::test]
async fn project_chat_send_now_preserves_authorship_when_a_steer_is_requeued() {
    let app = project_chat().await;
    app.thread("send", json!({"content":"Start work."})).await;
    app.until_asked(1).await;
    let store = &app.state.store;
    for (n, agent_first) in [false, true].into_iter().enumerate() {
        let own = format!("Keep the tunnel ✨ {n}");
        let report = format!("[From Scout]: Report {n}");
        for agent in [agent_first, !agent_first] {
            store.enqueue_from(&app.project_id, &app.thread_id, if agent { &report } else { &own }, agent).unwrap();
        }
        assert_eq!(app.thread("queue/send", json!({})).await.1["mode"], "live_inject");
        let item = app.timeline().into_iter().find(|i| i.content.contains(&own)).unwrap();
        assert!(item.content.contains(&report));
        assert_eq!(store.owner_source(&app.project_id, &item.id).unwrap().unwrap().1, own);
        let saved = store.save_direction(&app.project_id, &format!("Rule {n}"), Some(&item.id), None, None).unwrap();
        assert_eq!(store.direction(&app.project_id, &saved, false).unwrap().unwrap().body, own);
    }
    app.thread("stop", json!({})).await;
    app.until_idle().await;
    let waiting = store.list_queued_thoughts_for_thread(&app.project_id, &app.thread_id).unwrap();
    assert_eq!(waiting.len(), 4);
    for item in waiting {
        assert_eq!(item.by_agent, item.content.starts_with("[From Scout]"));
    }
}

#[tokio::test]
async fn project_chat_replacement_wins_even_when_the_old_request_is_in_the_checkpoint() {
    let app = project_chat().await;
    let old = "Close the crossing before dark.";
    let new = "The crossing stays open all night.";
    app.model.say("Understood.");
    app.thread("send", json!({"content":old})).await;
    app.until_asked(1).await;
    app.until_idle().await;
    let store = &app.state.store;
    let source = app.timeline().into_iter().find(|i| i.content == old).unwrap();
    let saved = store.save_direction(&app.project_id, "Hours", Some(&source.id), None, None).unwrap();
    let resume = || {
        crate::compaction::make_room_and_go_on(
            app.state.clone(),
            crate::orchestrator::PendingResumeThread {
                thread_id: app.thread_id.clone(),
                project_id: app.project_id.clone(),
                provider_id: "scripted".into(),
                model: "m".into(),
                effort: "high".into(),
                max_output_tokens: None,
                original_prompt: "Continue".into(),
                progress_summary: String::new(),
                completed_tools: 1,
            },
            None,
        )
    };
    app.model.say("Checked.");
    resume();
    app.until_asked(2).await;
    app.until_idle().await;
    assert!(app.timeline().iter().any(|i| i.role == "summary" && i.content.contains(old)));
    store.save_direction(&app.project_id, "Hours", None, Some(new), Some(&saved)).unwrap();
    app.model.say("Checked again.");
    app.thread("send", json!({"content":"Check the crossing hours."})).await;
    app.until_asked(3).await;
    app.until_idle().await;
    let heard = app.model.conversation.lock().unwrap().clone();
    assert!(heard.contains(new) && !heard.contains(old), "{heard}");
    app.model.say("Done.");
    resume();
    app.until_asked(4).await;
    app.until_idle().await;
    let last = app.timeline().into_iter().filter(|i| i.role == "summary").next_back().unwrap();
    assert!(!last.content.contains(old) && !last.metadata_json.contains(&source.id));
    assert_eq!(store.owner_source(&app.project_id, &source.id).unwrap().unwrap().1, old);
}
