//! User hooks: shell commands NB Code runs on this computer when agent events happen.

use crate::api::fail;
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use nb_core::new_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::sync::broadcast::error::RecvError;

const MAX_OUTPUT_BYTES: usize = 4_000;
const MAX_PARALLEL: usize = 4;
const REMEMBERED_LANES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    RunStarted,
    RunFinished,
    RunFailed,
    NeedsInput,
    LaneFinished,
}

impl HookEvent {
    fn name(self) -> &'static str {
        match self {
            HookEvent::RunStarted => "run_started",
            HookEvent::RunFinished => "run_finished",
            HookEvent::RunFailed => "run_failed",
            HookEvent::NeedsInput => "needs_input",
            HookEvent::LaneFinished => "lane_finished",
        }
    }
}

fn default_timeout() -> u64 {
    30
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hook {
    #[serde(default)]
    pub id: String,
    pub event: HookEvent,
    pub command: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub enabled: bool,
    #[serde(default = "default_timeout")]
    pub timeout_s: u64,
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/hooks", get(list).put(replace)).route("/api/hooks/{id}/test", post(test))
}

fn hooks_file() -> PathBuf {
    nb_core::nb_home_dir().join("hooks.json")
}

fn load() -> Result<Vec<Hook>> {
    match std::fs::read(hooks_file()) {
        Ok(raw) => serde_json::from_slice(&raw).context("hooks.json is not valid"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).context("could not read hooks.json"),
    }
}

async fn list() -> Response {
    match load() {
        Ok(hooks) => Json(json!({ "hooks": hooks })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct ReplaceReq {
    hooks: Vec<Hook>,
}

fn normalized(mut hooks: Vec<Hook>) -> Result<Vec<Hook>> {
    for hook in &mut hooks {
        hook.command = hook.command.trim().to_string();
        if hook.command.is_empty() {
            bail!("a hook needs a command");
        }
        hook.timeout_s = hook.timeout_s.clamp(1, 600);
        hook.project_id = hook.project_id.take().filter(|p| !p.is_empty());
        if hook.id.is_empty() {
            hook.id = new_id("hook");
        }
    }
    Ok(hooks)
}

async fn replace(Json(req): Json<ReplaceReq>) -> Response {
    match normalized(req.hooks).and_then(|hooks| nb_core::files::write(&hooks_file(), &hooks).map(|_| hooks)) {
        Ok(hooks) => Json(json!({ "hooks": hooks })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

async fn test(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let hook = match load() {
        Ok(hooks) => hooks.into_iter().find(|h| h.id == id),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let Some(hook) = hook else {
        return fail(StatusCode::NOT_FOUND, "hook not found");
    };
    let project_id = hook.project_id.clone().unwrap_or_default();
    let details = Details::new(&state, hook.event, "", &project_id, "Test run from Settings");
    match run(&hook, &details).await {
        Ok((code, output)) => Json(json!({ "ok": code == 0, "exit_code": code, "output": output })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Clone, Serialize)]
struct Details {
    event: &'static str,
    detail: String,
    thread_id: String,
    thread_title: String,
    project_id: String,
    project_name: String,
    project_path: String,
    outside_copy: bool,
}

impl Details {
    fn new(state: &AppState, event: HookEvent, thread_id: &str, project_id: &str, detail: &str) -> Self {
        let project = state.store.get_project(project_id).ok().flatten();
        let thread = state.store.get_thread(thread_id).ok().flatten();
        let folder = thread.as_ref().and_then(|t| t.worktree_path.clone());
        let folder = folder.or_else(|| project.as_ref().map(|p| p.workspace_root.clone())).unwrap_or_default();
        let outside_copy = nb_core::outside::is_strangers(std::path::Path::new(&folder));
        Self {
            event: event.name(),
            detail: detail.to_string(),
            thread_id: thread_id.to_string(),
            thread_title: thread.map(|t| t.title).unwrap_or_default(),
            project_id: project_id.to_string(),
            project_path: folder,
            outside_copy,
            project_name: project.map(|p| p.title).unwrap_or_default(),
        }
    }
}

/// Runs a hook in the project folder, but in an empty one for a copy with files from outside or where an agent works in the sandbox:
/// even a harmless command could start a program from there, also after the user allowed agents to run the files. For a stranger's
/// it is told that this is the project's folder: without any, `cd $NB_PROJECT_PATH && …` would go to the user's home folder.
/// Details arrive as `NB_*` variables and as JSON on stdin, never inside the command text, so a thread title can't become shell
/// syntax.
async fn run(hook: &Hook, details: &Details) -> Result<(i32, String)> {
    let is_apart = nb_core::outside::is_apart(details.project_path.as_ref());
    let empty = is_apart.then(|| nb_core::outside::empty_folder(&new_id("hook"))).transpose()?;
    let mut details = details.clone();
    if let Some(empty) = empty.as_ref().filter(|_| details.outside_copy) {
        details.project_path = empty.to_string_lossy().into_owned();
    }
    let mut command = crate::user_shell::command(&hook.command);
    command
        .env("NB_EVENT", details.event)
        .env("NB_DETAIL", &details.detail)
        .env("NB_THREAD_ID", &details.thread_id)
        .env("NB_THREAD_TITLE", &details.thread_title)
        .env("NB_PROJECT_ID", &details.project_id)
        .env("NB_PROJECT_NAME", &details.project_name)
        .env("NB_PROJECT_PATH", &details.project_path)
        .env("NB_OUTSIDE_COPY", if details.outside_copy { "1" } else { "" });
    let folder = empty.as_deref().unwrap_or(details.project_path.as_ref());
    if folder.is_dir() {
        command.current_dir(folder);
    }
    let limit = Duration::from_secs(hook.timeout_s);
    let done = crate::user_shell::run(command, serde_json::to_vec(&details)?, limit, MAX_OUTPUT_BYTES).await;
    if let Some(empty) = empty {
        let _ = std::fs::remove_dir_all(empty);
    }
    let done = done?;
    // The output goes to the log and to Settings, where a token the command printed does not belong.
    let output = nb_core::redact_text(format!("{}{}", done.stdout.text, done.stderr.text).trim());
    match done.exit_code {
        Some(code) => Ok((code, output)),
        None => bail!("the hook was stopped after {}s\n{output}", hook.timeout_s),
    }
}

/// Maps a UI event to hook events, with a short description.
fn hook_events(event: &Value) -> Vec<(HookEvent, String)> {
    let text = |key: &str| event[key].as_str().unwrap_or("").to_string();
    match event["type"].as_str() {
        // Providers send `meta` again once they know which machine answers.
        Some("meta") if event["started"].as_bool() == Some(true) => vec![(HookEvent::RunStarted, text("model"))],
        Some("user_input_required") => vec![(HookEvent::NeedsInput, text("question"))],
        Some("turn_complete") => {
            let ended = if event["ok"].as_bool() == Some(true) { HookEvent::RunFinished } else { HookEvent::RunFailed };
            let mut out = vec![(ended, text("detail"))];
            if event["awaiting_approval"].as_bool() == Some(true) || event["needs_input"].as_bool() == Some(true) {
                out.push((HookEvent::NeedsInput, text("detail")));
            }
            out
        }
        Some("lane_updated") if matches!(event["status"].as_str(), Some("completed" | "failed" | "cancelled" | "merged")) => {
            vec![(HookEvent::LaneFinished, format!("{}: {}", text("title"), text("status")))]
        }
        _ => Vec::new(),
    }
}

pub fn spawn_dispatcher(state: Arc<AppState>) {
    let mut events = state.events_tx.subscribe();
    tokio::spawn(async move {
        let slots = Arc::new(Semaphore::new(MAX_PARALLEL));
        let mut finished: HashSet<String> = HashSet::new();
        let mut order: VecDeque<String> = VecDeque::new();
        loop {
            let message = match events.recv().await {
                Ok(message) => message,
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!("hooks missed {missed} events");
                    continue;
                }
                Err(RecvError::Closed) => return,
            };
            let mut wanted = hook_events(&message["event"]);
            // A finished lane is announced more than once.
            if wanted.first().is_some_and(|(e, _)| *e == HookEvent::LaneFinished) {
                let lane = message["event"]["lane_id"].as_str().unwrap_or("").to_string();
                if !finished.insert(lane.clone()) {
                    wanted.clear();
                } else {
                    order.push_back(lane);
                    if order.len() > REMEMBERED_LANES
                        && let Some(oldest) = order.pop_front()
                    {
                        finished.remove(&oldest);
                    }
                }
            }
            if wanted.is_empty() {
                continue;
            }
            let hooks = load().unwrap_or_else(|e| {
                tracing::warn!("hooks are off: {e}");
                Vec::new()
            });
            let thread_id = message["thread_id"].as_str().unwrap_or("");
            let project_id = message["project_id"].as_str().unwrap_or("");
            for (event, detail) in wanted {
                for hook in
                    hooks.iter().filter(|h| h.enabled && h.event == event && h.project_id.as_deref().is_none_or(|p| p == project_id))
                {
                    let hook = hook.clone();
                    let details = Details::new(&state, event, thread_id, project_id, &detail);
                    let slots = slots.clone();
                    tokio::spawn(async move {
                        let _slot = slots.acquire_owned().await;
                        match run(&hook, &details).await {
                            Ok((0, _)) => {}
                            Ok((code, output)) => tracing::warn!("hook {} exited {code}: {output}", hook.id),
                            Err(e) => tracing::warn!("hook {}: {e}", hook.id),
                        }
                    });
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(event: Value) -> Vec<HookEvent> {
        hook_events(&event).into_iter().map(|(e, _)| e).collect()
    }

    #[test]
    fn events_map_to_hooks() {
        assert_eq!(kinds(json!({ "type": "turn_complete", "ok": true })), [HookEvent::RunFinished]);
        assert_eq!(kinds(json!({ "type": "turn_complete", "ok": false })), [HookEvent::RunFailed]);
        assert_eq!(
            kinds(json!({ "type": "turn_complete", "ok": true, "needs_input": true })),
            [HookEvent::RunFinished, HookEvent::NeedsInput]
        );
        assert_eq!(kinds(json!({ "type": "lane_updated", "status": "failed" })), [HookEvent::LaneFinished]);
        assert!(kinds(json!({ "type": "lane_updated", "status": "running" })).is_empty());
        assert!(kinds(json!({ "type": "text_delta" })).is_empty());
        assert_eq!(kinds(json!({ "type": "meta", "started": true, "model": "m" })), [HookEvent::RunStarted]);
        assert!(kinds(json!({ "type": "meta", "model": "m" })).is_empty());
    }

    #[tokio::test]
    async fn details_reach_the_command_as_data_not_shell() {
        let hook = Hook {
            id: "h".into(),
            event: HookEvent::RunFinished,
            command: "printf '%s\\n' \"$NB_THREAD_TITLE\"; cat; exit 3".into(),
            project_id: None,
            enabled: true,
            timeout_s: 20,
        };
        let details = Details {
            event: "run_finished",
            detail: String::new(),
            thread_id: "t".into(),
            thread_title: "$(touch /tmp/nb-hook-injected)`id`".into(),
            project_id: String::new(),
            project_name: String::new(),
            project_path: String::new(),
            outside_copy: false,
        };
        let (code, output) = run(&hook, &details).await.unwrap();
        assert_eq!(code, 3);
        assert!(output.starts_with("$(touch /tmp/nb-hook-injected)`id`"), "{output}");
        assert!(output.contains("\"event\":\"run_finished\""), "{output}");
        assert!(!std::path::Path::new("/tmp/nb-hook-injected").exists());
    }

    #[tokio::test]
    async fn a_hook_does_not_start_where_an_agent_works_in_the_sandbox() {
        let (state, project, chat) = crate::orchestrator::tests::make_test_state();
        let folder = std::env::temp_dir().canonicalize().unwrap().join(new_id("nb-hook"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("mine"), "").unwrap();
        let path = folder.display().to_string();
        state.store.promote_project_root(&project.id, &path).unwrap();
        // Git Bash writes the same folder in another way than Windows does.
        let command = "echo \"<$(ls)>\"; echo \"$NB_PROJECT_PATH\"";
        let hook = json!({ "id": "h", "event": "run_finished", "command": command, "enabled": true, "timeout_s": 20 });
        let hook: Hook = serde_json::from_value(hook).unwrap();
        use nb_core::SandboxMode;
        for (mode, there) in [(SandboxMode::Off, true), (SandboxMode::WorkspaceWrite, false)] {
            state.store.set_thread_sandbox_mode(&chat.id, Some(mode)).unwrap();
            let (_, output) = run(&hook, &Details::new(&state, hook.event, &chat.id, &project.id, "")).await.unwrap();
            let (files, told) = output.split_once('\n').unwrap();
            assert_eq!((files, told), (if there { "<mine>" } else { "<>" }, path.as_str()), "{mode}: {output}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn in_a_strangers_copy_a_hook_starts_in_an_empty_folder() {
        let (state, project, thread) = crate::orchestrator::tests::make_test_state();
        let copy = std::env::temp_dir().canonicalize().unwrap().join(new_id("nb-hook-copy"));
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(copy.join("theirs"), "").unwrap();
        let path = copy.to_string_lossy().into_owned();
        state.store.set_thread_worktree(&thread.id, Some(&path), None, None).unwrap();
        // Git Bash has names of its own for the folders of Windows.
        let where_it_is = if cfg!(windows) { "cygpath -w \"$(pwd -P)\"" } else { "pwd -P" };
        let hook = Hook {
            id: "h".into(),
            event: HookEvent::RunFinished,
            command: format!(
                "echo \"in $({where_it_is}) with $(ls -A | wc -l) at <$NB_PROJECT_PATH> <$NB_OUTSIDE_COPY>\"; cat; echo x > left"
            ),
            project_id: None,
            enabled: true,
            timeout_s: 20,
        };
        let says = async || {
            let details = Details::new(&state, HookEvent::RunFinished, &thread.id, &project.id, "Done");
            run(&hook, &details).await.unwrap().1
        };
        let own = says().await;
        assert!(copy.join("left").exists() && own.contains(&format!("at <{path}> <>")) && own.contains("\"outside_copy\":false"), "{own}");
        std::fs::remove_file(copy.join("left")).unwrap();
        state.store.mark_outside_copy(&project.id, &path).unwrap();
        for is_allowed in [false, true] {
            if is_allowed {
                let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&copy).status().unwrap();
                assert!(git(&["init", "-q"]).success());
                let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
                assert!(git(&[&who[..], &["commit", "-q", "--allow-empty", "-m", "theirs"]].concat()).success());
                let log = copy.join(".git/logs/HEAD");
                std::fs::write(&log, std::fs::read_to_string(&log).unwrap().replace("commit (initial)", "checkout")).unwrap();
                nb_core::outside::allow_commands(&copy, nb_core::outside::came_last(&copy)).unwrap();
                assert!(nb_core::outside::unallowed_copy(&copy).is_none());
            }
            for _ in 0..2 {
                let said = says().await;
                let words: Vec<_> = said.split_whitespace().take(7).collect();
                let told = words[5].trim_matches(['<', '>']);
                // Windows takes both slashes.
                assert_eq!((words[3], PathBuf::from(told), words[6]), ("0", PathBuf::from(words[1]), "<1>"), "{said}");
                assert!(
                    words[1].replace('\\', "/").contains("/empty/hook") && !said.contains(&path) && said.contains("\"outside_copy\":true"),
                    "{said}"
                );
                assert!(said.contains(&format!("\"project_path\":{}", json!(told))), "{said}");
                assert!(!PathBuf::from(words[1]).exists() && !copy.join("left").exists());
            }
        }
        std::fs::remove_dir_all(copy).unwrap();
    }

    #[tokio::test]
    async fn slow_hooks_are_stopped() {
        // Another run of the tests may be waiting for its own.
        let nap = format!("sleep 31.{:010}", std::process::id());
        let hook = Hook {
            id: "h".into(),
            event: HookEvent::RunFinished,
            command: format!("{nap} & {nap}; true"),
            project_id: None,
            enabled: true,
            timeout_s: 1,
        };
        let details = Details {
            event: "run_finished",
            detail: String::new(),
            thread_id: String::new(),
            thread_title: String::new(),
            project_id: String::new(),
            project_name: String::new(),
            project_path: String::new(),
            outside_copy: false,
        };
        assert!(run(&hook, &details).await.unwrap_err().to_string().contains("stopped after 1s"));
        assert!(!crate::user_shell::is_running(&nap), "the hook's processes are still running");
    }

    #[test]
    fn saved_hooks_get_ids_and_sane_limits() {
        let raw = json!([{ "event": "needs_input", "command": " say hi ", "enabled": true, "timeout_s": 9999, "project_id": "" }]);
        let hooks = normalized(serde_json::from_value(raw).unwrap()).unwrap();
        assert!(hooks[0].id.starts_with("hook"));
        assert_eq!((hooks[0].command.as_str(), hooks[0].timeout_s, &hooks[0].project_id), ("say hi", 600, &None));
        let blank = json!([{ "event": "needs_input", "command": " ", "enabled": true }]);
        assert!(normalized(serde_json::from_value(blank).unwrap()).is_err());
    }
}
