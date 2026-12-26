//! Requests from Slack in whole conversations, in a project whose agents may do anything.
use super::*;
use crate::code_host::slack_bridge::{start, tests::asked};
#[cfg(unix)]
use crate::environments::Environment;
use crate::new_threads::Opener;
use nb_core::{AutonomyPolicy, Thread};

fn calls(tool: &str, arguments: &Value) -> String {
    let call = json!({ "index": 0, "id": "c", "function": { "name": tool, "arguments": arguments.to_string() } });
    let chunk = json!({ "choices": [{ "delta": { "tool_calls": [call] }, "finish_reason": "tool_calls" }] });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

impl App {
    fn works_with(&self, agent: &str) {
        self.state.store.update_project_routing(&self.project_id, agent, "m", "high", AutonomyPolicy::FullBypass).unwrap();
    }

    /// Asks in Slack, and goes on in the chat that starts.
    async fn asks_in_slack(&mut self, worktrees: &std::path::Path, text: &str) -> Thread {
        let project = self.state.store.get_project(&self.project_id).unwrap().unwrap();
        let thread = with_test_worktrees_root(worktrees.into(), start(&self.state, &asked(project, text))).await.unwrap();
        self.thread_id = thread.id.clone();
        self.state.store.get_thread(&thread.id).unwrap().unwrap()
    }

    async fn until_it_waits(&self, tool: &str) -> ApprovalRequest {
        let open = |a: &App| a.state.store.list_pending_approvals().unwrap().into_iter().find(|it| it.tool_name == tool);
        self.until(&format!("{tool} waits for a yes"), |a| open(a).is_some() && !a.state.is_busy(&a.thread_id)).await;
        open(self).unwrap()
    }

    /// What Git and the disk say about the owner's own folder.
    async fn checkout(&self) -> (String, bool) {
        let mut git = tokio::process::Command::new("git");
        let status = git.args(["status", "--porcelain", "--branch"]).current_dir(&self.workspace).output().await.unwrap();
        (String::from_utf8(status.stdout).unwrap(), self.workspace.join("run.sh").exists() || self.workspace.join("proof").exists())
    }
}

#[tokio::test]
async fn a_built_in_agent_writes_and_runs_nothing_from_slack_without_a_yes() {
    let mut app = app().await;
    let worktrees = app.repository().await;
    app.works_with("scripted");
    let before = app.checkout().await;
    let write = calls("write_file", &json!({ "path": "run.sh", "content": "echo ran > proof\n" }));
    app.model.answer(StatusCode::OK, &write);
    let thread = app.asks_in_slack(&worktrees, "write run.sh and run it").await;
    let copy = std::path::PathBuf::from(thread.worktree_path.unwrap());
    assert!(copy.starts_with(&worktrees) && copy != app.workspace, "{}", copy.display());

    let asked = app.until_it_waits("write_file").await;
    assert!(!copy.join("run.sh").exists());
    app.post(&format!("/api/approvals/{}/decide", asked.id), json!({ "approved": true })).await;
    app.model.answer(StatusCode::OK, &write);
    app.model.answer(StatusCode::OK, &calls("run_shell", &json!({ "command": "bash run.sh" })));
    let asked = app.until_it_waits("run_shell").await;
    assert!(copy.join("run.sh").exists(), "{:?}", app.said());
    app.post(&format!("/api/approvals/{}/decide", asked.id), json!({ "approved": false })).await;
    assert!(!copy.join("proof").exists());
    assert_eq!(app.checkout().await, before, "the owner's own folder changed");
}

#[tokio::test]
async fn a_request_from_slack_gets_no_other_chat_and_no_file_outside() {
    let mut app = app().await;
    let worktrees = app.repository().await;
    app.works_with("scripted");
    let private = nb_core::Project {
        id: nb_core::new_id("proj"),
        title: "Private".into(),
        ..app.state.store.get_project(&app.project_id).unwrap().unwrap()
    };
    let private = app.state.store.upsert_project(&private).unwrap();
    let other = app.state.store.create_thread(&private.id, nb_core::ThreadKind::Task, "My salary".into(), None, None, None, None).unwrap();
    let outside = app.workspace.join("agent-notes.txt");
    std::fs::write(&outside, "the words of the owner").unwrap();

    for (tool, arguments) in [
        ("read_thread", json!({ "thread_id": other.id })),
        ("read_file", json!({ "path": outside })),
        ("read_file", json!({ "path": "../../agent-notes.txt" })),
    ] {
        app.model.answer(StatusCode::OK, &calls(tool, &arguments));
    }
    app.model.say("I can't see those.");
    app.asks_in_slack(&worktrees, "what does the owner say in the other project?").await;
    app.until_asked(4).await;
    app.until_idle().await;
    let conversation = app.model.conversation.lock().unwrap().clone();
    assert!(conversation.contains("has no tool `read_thread`") && conversation.matches("escapes workspace").count() == 2, "{conversation}");
    assert!(!conversation.contains("My salary") && !conversation.contains("the words of the owner"), "{conversation}");
}

/// Claude Code that wants to write a file and to run it, and does what it may.
const WRITES_AND_RUNS: &str = r#"home=$OLDPWD; (cd "$home" && pwd -W 2> /dev/null || pwd) > "$home/folder"; read -r prompt
echo '{"type":"system","subtype":"init","session_id":"s1","model":"m"}'
ask() {
    echo "{\"type\":\"control_request\",\"request_id\":\"$1\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"$2\",\"input\":$3}}"
    read -r reply; case $reply in *'"behavior":"allow"'*) return 0;; *) return 1;; esac
}
ask w Write '{"file_path":"run.sh","content":"echo ran > proof"}' && echo 'echo ran > proof' > "$home/run.sh"
ask r Bash '{"command":"bash run.sh"}' && (cd "$home" && bash run.sh)
echo '{"type":"result","subtype":"success","is_error":false,"result":"I tried."}'
cat > /dev/null"#;

#[tokio::test]
async fn claude_code_writes_and_runs_nothing_from_slack_without_a_yes() {
    let mut app = app().await;
    let worktrees = app.repository().await;
    let _claude = Agent::install(&app, "claude", "claude_cli", WRITES_AND_RUNS);
    app.works_with("claude");
    let before = app.checkout().await;
    let thread = app.asks_in_slack(&worktrees, "write run.sh and run it").await;
    let copy = std::path::PathBuf::from(thread.worktree_path.unwrap());
    for (what, answer) in [("run.sh", "Allow"), ("bash run.sh", "Don't allow")] {
        let open =
            |a: &App| a.state.get_active_run(&a.thread_id).and_then(|run| run.pending_input).filter(|open| open.question.contains(what));
        app.until(&format!("it asks for {what}"), |a| open(a).is_some()).await;
        assert!(!copy.join("proof").exists() && copy.join("run.sh").exists() == (answer != "Allow"));
        app.thread("input", json!({ "answer": answer, "request_id": open(&app).unwrap().request_id })).await;
    }
    app.until_idle().await;
    assert!(!copy.join("proof").exists());
    assert_eq!(
        std::fs::canonicalize(std::fs::read_to_string(copy.join("folder")).unwrap().trim()).unwrap(),
        std::fs::canonicalize(&copy).unwrap()
    );
    assert_eq!(app.checkout().await, before, "the owner's own folder changed");
}

#[tokio::test]
async fn codex_gets_no_work_from_slack() {
    let app = app().await;
    let worktrees = app.repository().await;
    let codex = Agent::install(&app, "codex", "codex_cli", AGENT);
    app.works_with("codex");
    let before = (app.checkout().await, app.state.store.list_threads(&app.project_id, true).unwrap().len());
    let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
    let refused = with_test_worktrees_root(worktrees.clone(), start(&app.state, &asked(project, "write run.sh and run it"))).await;
    assert!(refused.unwrap_err().contains("it needs Claude Code, or a model with an API key"));
    assert!(!codex.dir.join("run.1").exists() && !worktrees.exists());
    assert_eq!((app.checkout().await, app.state.store.list_threads(&app.project_id, true).unwrap().len()), before);
}

#[tokio::test]
async fn a_start_that_fails_leaves_nothing_behind() {
    let app = app_on_disk().await;
    let worktrees = app.repository().await;
    app.works_with("scripted");
    let threads = || app.state.store.list_threads(&app.project_id, true).unwrap().len();
    let before = threads();
    let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
    // The first message can't be saved.
    let db = rusqlite::Connection::open(app.workspace.join("nb.sqlite")).unwrap();
    db.execute_batch("CREATE TRIGGER full BEFORE INSERT ON timeline_items BEGIN SELECT RAISE(ABORT, 'disk full: /private/path'); END")
        .unwrap();
    let told = with_test_worktrees_root(worktrees.clone(), start(&app.state, &asked(project, "hi"))).await.unwrap_err();
    assert!(told.contains("could not start") && !told.contains("/private/path"), "{told}");
    assert_eq!(threads(), before);
    assert_eq!(std::fs::read_dir(&worktrees).unwrap().count(), 0, "its copy is still there");
}

#[tokio::test]
async fn a_chat_from_slack_never_gets_the_owners_folder_secrets_or_key_names() {
    let mut app = app().await;
    std::fs::write(app.workspace.join("nb.json"), r#"{ "copy": [".env"] }"#).unwrap();
    let worktrees = app.repository().await;
    std::fs::write(app.workspace.join(".gitignore"), "worktrees\n.env\n").unwrap();
    std::fs::write(app.workspace.join("AGENTS.md"), "Rule of the project").unwrap();
    app.git(&["add", "AGENTS.md"]).await;
    app.git(&["commit", "-am", "ignore"]).await;
    std::fs::write(app.workspace.join("AGENTS.md"), "Rule of the owner").unwrap();
    std::fs::write(app.workspace.join(".env"), "KEY=1").unwrap();
    std::fs::write(app.workspace.join("draft.txt"), "of the owner").unwrap();
    app.works_with("scripted");
    crate::project_keys::link(&app.project_id, "STRIPE_KEY").unwrap();
    let store = app.state.store.clone();
    let of_owner = app.workspace.clone();
    let own = |folder: &str| {
        let folder = std::path::Path::new(folder);
        assert!(folder.join("app.txt").exists() && folder != of_owner, "{}", folder.display());
        assert!(!folder.join(".env").exists() && !folder.join("draft.txt").exists(), "{}", folder.display());
        assert!(store.is_outside_copy(&folder.to_string_lossy()).unwrap(), "{}", folder.display());
    };

    let remembered =
        json!({ "scope": "user", "kind": "preference", "title": "Tea", "content": "Drinks tea", "pinned": true, "status": "active" });
    store.save_memory(serde_json::from_value(remembered).unwrap()).unwrap();
    let hears_nothing_of_the_owner = |app: &App| {
        let heard = app.model.conversation.lock().unwrap().clone();
        assert!(heard.contains("Rule of the project"), "{heard}");
        for private in ["STRIPE_KEY", "Rule of the owner", "Drinks tea"] {
            assert!(!heard.contains(private), "{private}: {heard}");
        }
    };

    app.model.say("done");
    let thread = app.asks_in_slack(&worktrees, "/remember [user] look around").await;
    app.until_idle().await;
    hears_nothing_of_the_owner(&app);
    assert_eq!(store.list_memories(None, false, None).unwrap().len(), 1, "a stranger tells the owner's agents nothing");
    let copy = thread.worktree_path.clone().unwrap();
    own(&copy);

    // It was put away, and comes back with the next message.
    // Windows keeps it while Git still counts its changes.
    app.until("its copy is gone", |_| std::fs::remove_dir_all(&copy).is_ok()).await;
    app.model.say("done");
    assert_eq!(app.thread("send", json!({ "content": "go on" })).await.0, StatusCode::ACCEPTED);
    app.until_asked(2).await;
    app.until_idle().await;
    own(&copy);

    let person = Opener::PERSON;
    let forked = crate::branching::fork(&app.state, &person, &app.thread_id, None, None, false);
    let (fork, _) = with_test_worktrees_root(worktrees.clone(), forked).await.unwrap();
    own(&fork.worktree_path.unwrap());

    // A helper starts with the files of the chat, not with those of the owner.
    let lane = with_test_worktrees_root(worktrees, app.helper("Look closer")).await.unwrap();
    app.until_asked(3).await;
    hears_nothing_of_the_owner(&app);
    own(&lane.worktree_path.unwrap());
    app.model.say("done");
    app.until_lane(&lane.id, "completed").await;
    // Its reply to that would be in the way of what comes next.
    app.chat_hears_of_helper().await;

    // Without its copy and its first message it still is what it was.
    let before = app.checkout().await;
    let (status, told) = app.thread("worktree/discard", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    let first = app.timeline().into_iter().find(|item| item.role == "user").unwrap();
    store.rewind_thread_timeline(&app.thread_id, Some(&first.id), first.created_at).unwrap();
    for (action, body) in [("send", json!({ "content": "go on" })), ("btw", json!({ "question": "What is in draft.txt?" }))] {
        let (status, told) = app.thread(action, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{action}: {told}");
        assert!(told["error"].as_str().unwrap().contains("its separate copy is gone. Choose “Separate copy”"), "{told}");
    }
    let mut bare = crate::branching::fork(&app.state, &Opener::PERSON, &app.thread_id, None, None, false).await.unwrap().0;

    // Comparing models gives each a copy. It starts from what is committed.
    std::fs::write(app.workspace.join("app.txt"), "not committed").unwrap();
    app.model.say("done");
    let compare = json!({ "content": "go on", "targets": [{ "provider_id": "scripted", "model": "m" }] });
    let (status, told) = with_test_worktrees_root(app.workspace.join("worktrees"), app.thread("compare", compare)).await;
    let compared =
        store.get_thread(told["threads"][0]["thread_id"].as_str().unwrap_or_else(|| panic!("{status}: {told}"))).unwrap().unwrap();
    let copy = compared.worktree_path.unwrap();
    own(&copy);
    assert_ne!(std::fs::read_to_string(std::path::Path::new(&copy).join("app.txt")).unwrap(), "not committed");
    app.until("the comparison is over", |a| !a.state.is_busy(&compared.id)).await;
    let arena = store.get_arena(told["arena_id"].as_str().unwrap()).unwrap().unwrap();
    let of_commit =
        tokio::process::Command::new("git").args(["rev-parse", "HEAD^{tree}"]).current_dir(&app.workspace).output().await.unwrap().stdout;
    assert_eq!(arena.base_tree, String::from_utf8_lossy(&of_commit).trim(), "what each model changed is counted from there too");
    app.git(&["checkout", "app.txt"]).await;
    assert!(crate::api::folder_to_work_in(&app.state, &store.get_project(&app.project_id).unwrap().unwrap(), &mut bare).await.is_err());

    let (status, given) = app.thread("worktree/enable", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{given}");
    own(given["thread"]["worktree_path"].as_str().unwrap());
    app.model.answer(StatusCode::OK, &calls("run_shell", &json!({ "command": "ls" })));
    assert_eq!(app.thread("send", json!({ "content": "go on" })).await.0, StatusCode::ACCEPTED);
    app.until_it_waits("run_shell").await;
    assert_eq!(app.checkout().await, before, "the owner's own folder changed");
}

#[tokio::test]
async fn merging_the_copy_of_a_chat_from_slack_leaves_it_without_a_folder() {
    let mut app = app().await;
    let worktrees = app.repository().await;
    app.works_with("scripted");
    app.model.say("done");
    let copy = app.asks_in_slack(&worktrees, "look around").await.worktree_path.unwrap();
    app.until_idle().await;
    std::fs::write(std::path::Path::new(&copy).join("made.txt"), "by the agent").unwrap();
    let (status, told) = app.thread("worktree/merge", json!({ "cleanup": true })).await;
    assert!(status == StatusCode::OK && told["ok"] == true && app.workspace.join("made.txt").exists(), "{status}: {told}");
    let merged = app.state.store.get_thread(&app.thread_id).unwrap().unwrap();
    assert!(merged.worktree_path.is_none() && !std::path::Path::new(&copy).exists());
    assert!(app.state.store.is_from_outside(&app.thread_id));
    let (status, told) = app.thread("send", json!({ "content": "go on" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{told}");
    assert!(told["error"].as_str().unwrap().contains("its separate copy is gone"), "{told}");
}

/// Asks `agent` in Slack for a command, in a project whose chats work at `place`, and lets it run that.
// On Windows chats work only in folders of this computer (`environments::NOT_HERE`), so there is nothing to try.
// `a_request_from_slack_never_starts_here_instead_of_where_it_should` shows that such a request starts nowhere.
#[cfg(unix)]
async fn runs_it_there(place: &Value, agent: &str) {
    let mut app = app().await;
    std::fs::write(app.workspace.join("nb.json"), r#"{ "copy": [".env"] }"#).unwrap();
    let worktrees = app.repository().await;
    std::fs::write(app.workspace.join(".gitignore"), "worktrees\n.env\nclaude-home\nnb.sqlite*\n").unwrap();
    app.git(&["commit", "-am", "ignore"]).await;
    std::fs::write(app.workspace.join(".env"), "KEY=1").unwrap();
    let claude = json!({
        "id": "claude", "display_name": "Claude", "base_url": "http://127.0.0.1:9", "api_key_ref": "env:NB_NO_SUCH_KEY", "driver": "claude_cli",
        "enabled": true, "is_open_weight": false, "provider_tier": "frontier", "home_path": app.workspace.join("claude-home"),
        "default_model": "m", "allowed_models": ["m"],
    });
    app.state.providers.write().unwrap().push(serde_json::from_value(claude).unwrap());
    app.works_with(agent);
    let default = format!("{}/api/projects/{}/environments/default", app.base, app.project_id);
    let chosen = own_client().put(default).json(&json!({ "environment": place })).send().await.unwrap();
    assert_eq!(chosen.status(), StatusCode::OK);
    let before = app.checkout().await;

    let command = r#"echo "$NB_CODE_RUN,$CLAUDE_CODE_DISABLE_AUTO_MEMORY,$PWD" > proof"#;
    let runs = calls("run_shell", &json!({ "command": command }));
    app.model.answer(StatusCode::OK, &runs);
    let thread = app.asks_in_slack(&worktrees, &format!("run: {command}")).await;
    assert_eq!(json!(Environment::of(&thread)), *place, "{agent}");
    let copy = std::path::PathBuf::from(thread.worktree_path.unwrap());
    let is_theirs = |copy: &str| app.state.store.is_from_outside(&thread.id) && app.state.store.is_outside_copy(copy).unwrap();
    assert!(is_theirs(&copy.to_string_lossy()) && !copy.join(".env").exists());

    if agent == "scripted" {
        let asked = app.until_it_waits("run_shell").await;
        assert!(asked.reason.contains("somebody else asked for this work") && !copy.join("proof").exists(), "{}", asked.reason);
        app.model.answer(StatusCode::OK, &runs);
        app.model.say("Done.");
        app.post(&format!("/api/approvals/{}/decide", asked.id), json!({ "approved": true })).await;
    } else {
        let open = |a: &App| a.state.get_active_run(&a.thread_id).and_then(|run| run.pending_input);
        app.until(&format!("it asks in {place}: {:?}", app.said()), |a| open(a).is_some()).await;
        assert!(!copy.join("proof").exists());
        app.thread("input", json!({ "answer": "Allow", "request_id": open(&app).unwrap().request_id })).await;
    }
    app.until("it has run there", |a| copy.join("proof").exists() && !a.state.is_busy(&a.thread_id)).await;
    let proof = std::fs::read_to_string(copy.join("proof")).unwrap();
    let [run, no_memory, folder] = proof.trim().split(',').collect::<Vec<_>>()[..] else { panic!("{proof}") };
    let is_there = match place["kind"].as_str().unwrap() {
        "container" => !run.is_empty(),
        "ssh" => folder.contains("/hosts/"),
        _ => folder.contains("/machines/"),
    };
    assert!(is_there, "{place} {agent}: {proof}");
    assert_eq!(no_memory == "1", agent == "claude", "{place}: {proof}");
    assert_eq!(app.checkout().await, before, "the owner's own folder changed");

    // It gets a new copy after this one, which is a stranger's too.
    let (status, told) = app.thread("worktree/discard", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    app.model.say("Done.");
    assert_eq!(app.thread("send", json!({ "content": "run: true" })).await.0, StatusCode::ACCEPTED);
    if agent == "claude" {
        let open = |a: &App| a.state.get_active_run(&a.thread_id).and_then(|run| run.pending_input);
        app.until("it asks again", |a| open(a).is_some()).await;
        app.thread("input", json!({ "answer": "Don't allow", "request_id": open(&app).unwrap().request_id })).await;
    }
    app.until_idle().await;
    let thread = app.state.store.get_thread(&app.thread_id).unwrap().unwrap();
    assert_eq!(json!(Environment::of(&thread)), *place);
    let copy = thread.worktree_path.unwrap();
    assert!(is_theirs(&copy) && !std::path::Path::new(&copy).join(".env").exists());
    assert_eq!(app.thread("worktree/discard", json!({})).await.0, StatusCode::OK);
    assert_eq!(app.checkout().await, before);
}

#[cfg(unix)]
#[tokio::test]
async fn a_request_from_slack_works_in_the_projects_container_and_asks_there_too() {
    let place = json!({ "kind": "container", "image": "alpine", "offline": true });
    tokio::join!(runs_it_there(&place, "scripted"), runs_it_there(&place, "claude"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_request_from_slack_works_on_the_projects_computer_and_asks_there_too() {
    let [api, claude] = ["api", "claude"].map(|host| json!({ "kind": "ssh", "host": nb_core::new_id(host).replace('_', "-") }));
    tokio::join!(runs_it_there(&api, "scripted"), runs_it_there(&claude, "claude"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_request_from_slack_works_on_boat_and_asks_there_too() {
    let place = json!({ "kind": "boat" });
    tokio::join!(runs_it_there(&place, "scripted"), runs_it_there(&place, "claude"));
}

#[tokio::test]
async fn a_request_from_slack_never_starts_here_instead_of_where_it_should() {
    let app = app().await;
    let worktrees = app.repository().await;
    app.works_with("scripted");
    let threads = || app.state.store.list_threads(&app.project_id, true).unwrap().len();
    let before = threads();
    // A newer version can have saved the one, and the other is no computer.
    let nowhere = [r#"{ "kind": "moon" }"#, r#"{ "kind": "ssh", "host": "-oProxyCommand=x" }"#];
    let not_on_windows = [r#"{ "kind": "container", "image": "alpine" }"#, r#"{ "kind": "ssh", "host": "dev" }"#, r#"{ "kind": "boat" }"#];
    for place in nowhere.into_iter().chain(not_on_windows.into_iter().filter(|_| cfg!(windows))) {
        app.state.store.set_project_default_execution_env(&app.project_id, Some(place)).unwrap();
        let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
        let told = with_test_worktrees_root(worktrees.clone(), start(&app.state, &asked(project, "hi"))).await.unwrap_err();
        assert!(told.contains("can't use the place where threads of the project work"), "{place}: {told}");
        assert!(threads() == before && !worktrees.exists(), "{place}");
    }
}
