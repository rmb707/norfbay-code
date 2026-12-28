//! Whole replies on a machine that is really a folder of this computer.

use super::*;
use crate::away::tests::boat_script;
use std::path::PathBuf;

struct Boat {
    app: App,
    /// The chat's own copy of the project.
    here: PathBuf,
}

impl Boat {
    async fn new() -> Self {
        let app = app().await;
        let worktrees = app.repository().await;
        let made = with_test_worktrees_root(
            worktrees,
            crate::thread_worktrees::create_thread_worktree(&app.workspace, &app.thread_id, "On Boat", None),
        );
        let made = made.await.unwrap();
        let store = &app.state.store;
        store.set_thread_worktree(&app.thread_id, Some(&made.worktree_path), Some(&made.branch), Some(&made.base_branch)).unwrap();
        let provider = json!({
            // Its key can't be read here, and isn't needed.
            "id": "claude", "display_name": "Claude", "base_url": "http://127.0.0.1:9", "api_key_ref": "env:NB_NO_SUCH_KEY", "driver": "claude_cli", "enabled": true, "is_open_weight": false,
            "provider_tier": "frontier", "home_path": app.workspace.join("claude-home"), "default_model": "m", "allowed_models": ["m"],
        });
        app.state.providers.write().unwrap().push(serde_json::from_value(provider).unwrap());
        store.update_thread(&app.thread_id, None, None, Some("claude"), Some("m"), None, None).unwrap();
        Self { here: PathBuf::from(made.worktree_path), app }
    }

    async fn change(&self, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/threads/{}", self.app.base, self.app.thread_id);
        let reply = own_client().patch(url).json(&body).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    async fn ask(&self, command: &str) -> String {
        let before = self.app.said().len();
        let (status, sent) = self.app.thread("send", json!({ "content": format!("run: {command}") })).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{sent}");
        self.app.until("the reply is saved", |app| app.said().len() >= before + 2).await;
        self.app.until_idle().await;
        self.app.said().last().unwrap().clone()
    }

    fn machine(&self) -> String {
        self.app.state.away.machines.of(&self.app.project_id).unwrap_or_default().name
    }

    /// As if NB Code had closed before it could fetch what an agent did last.
    fn leave_open(&self) {
        std::fs::write(self.there().join("late.txt"), "late\n").unwrap();
        let known = crate::away::mirror::notes_file(&self.app.thread_id);
        let open = std::fs::read_to_string(&known).unwrap().replace("\"open\": false", "\"open\": true");
        assert!(open.contains("\"open\": true"), "{open}");
        std::fs::write(&known, open).unwrap();
    }

    fn there(&self) -> PathBuf {
        let folder = boat_script().parent().unwrap().join("machines").join(self.machine()).join("root");
        folder.join(self.here.strip_prefix("/").unwrap())
    }
}

impl Drop for Boat {
    fn drop(&mut self) {
        let name = self.machine();
        if !name.is_empty() {
            let _ = std::fs::remove_dir_all(boat_script().parent().unwrap().join("machines").join(name));
        }
        let known = crate::away::mirror::notes_file(&self.app.thread_id);
        let _ = std::fs::remove_file(known.with_extension("index"));
        let _ = std::fs::remove_file(known);
    }
}

#[tokio::test]
async fn a_reply_on_boat_changes_the_files_here() {
    let boat = Boat::new().await;
    std::fs::write(boat.here.join("mine.txt"), "mine\n").unwrap();
    let (status, changed) = boat.change(json!({ "runs_on": "boat" })).await;
    assert_eq!((status, &changed["thread"]["runs_on"]), (StatusCode::OK, &json!("boat")), "{changed}");

    let said = boat.ask("cat mine.txt; echo made > made.txt; git add -A; git commit -qm made; echo $ANTHROPIC_AUTH_TOKEN; pwd").await;
    assert!(said.starts_with("0 before. mine\ntheirs\n"), "{said}");
    assert!(said.contains("/machines/") && said.ends_with(&boat.here.to_string_lossy().into_owned()), "{said}");
    assert_eq!(std::fs::read_to_string(boat.here.join("made.txt")).unwrap(), "made\n");
    let log = std::process::Command::new("git").args(["log", "-1", "--format=%s %an"]).current_dir(&boat.here).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout), "made NB Test\n");

    // The conversation goes on there, with what changed here since.
    std::fs::write(boat.here.join("mine.txt"), "newer\n").unwrap();
    let machine = boat.machine();
    assert_eq!(boat.ask("cat mine.txt").await, "1 before. newer");
    assert_eq!(boat.machine(), machine);

    // Its machine is stopped while nobody uses it, and the next message gets another one with everything on it.
    std::fs::remove_dir_all(boat_script().parent().unwrap().join("machines").join(&machine)).unwrap();
    boat.app.state.away.machines.nobody_was_there_lately();
    assert_eq!(boat.ask("cat made.txt mine.txt").await, "2 before. made\nnewer");
    assert_ne!(boat.machine(), machine);
    assert!(boat.app.said().iter().all(|said| !said.contains('⚠')), "nobody had to notice");

    let place = boat.app.state.store.get_thread(&boat.app.thread_id).unwrap().unwrap();
    assert_eq!(place.runs_on, "boat");

    // After a discard it goes on there with a new copy, and not in the project folder.
    let (status, done) = boat.app.thread("worktree/discard", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let said = boat.ask("pwd; [ -e made.txt ] || echo fresh; echo new > new.txt").await;
    let copy = boat.app.state.store.get_thread(&boat.app.thread_id).unwrap().unwrap().worktree_path.unwrap();
    assert!(said.ends_with(&format!("/root{copy}\nfresh")), "{said}");
    assert!(std::path::Path::new(&copy).join("new.txt").exists() && !boat.app.workspace.join("new.txt").exists());
}

#[tokio::test]
async fn a_stopped_reply_ends_there_and_leaves_its_files() {
    let boat = Boat::new().await;
    boat.change(json!({ "runs_on": "boat" })).await;
    let (status, _) = boat.app.thread("send", json!({ "content": "run: echo half > half.txt; echo $$ > build.pid; exec sleep 300" })).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    boat.app.until("it works there", |_| !boat.machine().is_empty() && boat.there().join("build.pid").exists()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let pid: i32 = std::fs::read_to_string(boat.there().join("build.pid")).unwrap().trim().parse().unwrap();
    assert_eq!(boat.app.thread("stop", json!({})).await.0, StatusCode::OK);
    boat.app.until("its file is here", |_| boat.here.join("half.txt").exists()).await;
    // SAFETY: signal 0 only asks whether the process is there.
    boat.app.until("the build has ended", |_| unsafe { libc::kill(pid, 0) } != 0).await;
}

/// What an agent leaves running belongs to the helper there. Once it has ended, nobody may think that it still runs.
#[tokio::test]
async fn what_an_agent_left_running_is_gone_when_it_ends() {
    let boat = Boat::new().await;
    boat.change(json!({ "runs_on": "boat" })).await;
    let left = "(sleep 0.2 & echo $! > left.pid); for i in $(seq 50); do kill -0 $(cat left.pid) 2>/dev/null || { echo gone; exit; }; sleep 0.1; done; echo still there";
    let said = boat.ask(left).await;
    assert!(said.ends_with("gone"), "{said}");
}

#[tokio::test]
async fn a_reply_goes_on_after_a_lost_connection() {
    let boat = Boat::new().await;
    boat.change(json!({ "runs_on": "boat" })).await;
    // The agent hears this again when it goes on.
    let cut = "run: if [ -e half.txt ]; then echo went on; else echo half > half.txt; touch $NB_AWAY_ROOT/cut; sleep 300; fi";
    assert_eq!(boat.app.thread("send", json!({ "content": cut })).await.0, StatusCode::ACCEPTED);
    boat.app.until("the work went on", |app| app.said().iter().any(|said| said == "1 before. went on")).await;
    boat.app.until_idle().await;
    let said = boat.app.said().join("\n");
    assert!(said.contains("⚠ The connection to Boat was lost."), "{said}");
    assert!(said.contains("The connection is back. The work goes on."), "{said}");
    assert_eq!(std::fs::read_to_string(boat.here.join("half.txt")).unwrap(), "half\n");
}

#[tokio::test]
async fn a_reply_goes_on_elsewhere_when_its_machine_is_stopped() {
    let boat = Boat::new().await;
    boat.change(json!({ "runs_on": "boat" })).await;
    boat.ask("echo one > work.txt").await;
    let (first, machines) = (boat.machine(), boat_script().parent().unwrap().join("machines"));
    let about = json!({ "task": first, "parent": boat.app.project_id, "phase": "stopping" });
    std::fs::write(machines.join(&first).join("about.json"), about.to_string()).unwrap();
    // It still answers, but its agent gets nothing done any more.
    boat.ask(&format!("case $HOME in *{first}*) sleep 300;; *) cat work.txt;; esac")).await;
    boat.app.until("the work went on", |app| app.said().iter().skip(2).any(|said| said.ends_with(" before. one"))).await;
    boat.app.until_idle().await;
    assert_ne!(boat.machine(), first);
    std::fs::remove_dir_all(machines.join(first)).unwrap();
}

#[tokio::test]
async fn a_refused_reply_goes_on_there_even_when_its_machine_was_stopped_meanwhile() {
    let boat = Boat::new().await;
    let id = &boat.app.thread_id;
    boat.change(json!({ "runs_on": "boat" })).await;
    let said = boat.ask("if [ -e half.txt ]; then echo went on; else echo half > half.txt; exit 75; fi").await;
    assert!(said.contains("usage limit is reached"), "{said}");
    assert_eq!(std::fs::read_to_string(boat.here.join("half.txt")).unwrap(), "half\n", "what it did is here");
    let retry = boat.app.state.store.retry(id).unwrap().expect("it waits for the reset");
    let at = retry.at.unwrap();
    let resets = at.format("%H:%M").to_string();
    // Right after half past three, there is room by now, and it tries again within two minutes.
    let now = chrono::Utc::now();
    let just_reset = ("15:30".."15:41").contains(&now.format("%H:%M").to_string().as_str()) && at - now < chrono::TimeDelta::minutes(2);
    assert!(("15:30".."15:35").contains(&resets.as_str()) || just_reset, "in the time of that machine: {resets}");

    let first = boat.machine();
    std::fs::remove_dir_all(boat_script().parent().unwrap().join("machines").join(&first)).unwrap();
    boat.app.state.away.machines.nobody_was_there_lately();
    // As the app does, until nothing of the refused reply is still being put away.
    while boat.app.said().len() < 3 {
        crate::retries::tick(&boat.app.state, chrono::Utc::now() + chrono::TimeDelta::days(2)).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    boat.app.until("the same conversation goes on", |app| app.said().last().unwrap() == "1 before. went on").await;
    boat.app.until_idle().await;
    assert_ne!(boat.machine(), first);
    assert!(boat.app.state.store.retry(id).unwrap().is_none());
}

#[tokio::test]
async fn what_boat_still_has_comes_along_when_a_chat_moves_back() {
    let boat = Boat::new().await;
    boat.change(json!({ "runs_on": "boat" })).await;
    boat.ask("echo one > work.txt").await;
    boat.leave_open();
    let (status, moved) = boat.change(json!({ "runs_on": "" })).await;
    assert_eq!((status, &moved["thread"]["runs_on"]), (StatusCode::OK, &Value::Null), "{moved}");
    assert_eq!(std::fs::read_to_string(boat.here.join("late.txt")).unwrap(), "late\n");
}

#[tokio::test]
async fn what_boat_still_has_comes_by_itself_and_before_a_chat_is_deleted() {
    let boat = Boat::new().await;
    let late = boat.here.join("late.txt");
    boat.change(json!({ "runs_on": "boat" })).await;
    boat.ask("echo one > work.txt").await;
    boat.leave_open();
    // Even when the agent that worked there isn't set up any more.
    let agents = std::mem::take(&mut *boat.app.state.providers.write().unwrap());
    crate::away::fetch_what_is_left(&boat.app.state).await;
    assert_eq!(std::fs::read_to_string(&late).unwrap(), "late\n");
    *boat.app.state.providers.write().unwrap() = agents;

    std::fs::remove_file(&late).unwrap();
    boat.ask("true").await;
    boat.leave_open();
    let unreachable = boat_script().parent().unwrap().join("machines").join(boat.machine()).join("unreachable");
    std::fs::write(&unreachable, "").unwrap();
    let delete = async || {
        let url = format!("{}/api/threads/{}", boat.app.base, boat.app.thread_id);
        let reply = own_client().delete(url).send().await.unwrap();
        (reply.status(), reply.text().await.unwrap())
    };
    let (status, refused) = delete().await;
    assert!(status == StatusCode::CONFLICT && refused.contains("still on Boat"), "{refused}");
    std::fs::remove_file(unreachable).unwrap();
    assert_eq!(delete().await.0, StatusCode::OK);
    assert_eq!(std::fs::read_to_string(&late).unwrap(), "late\n");
}

#[tokio::test]
async fn stop_ends_the_wait_for_a_lost_connection() {
    let boat = Boat::new().await;
    boat.change(json!({ "runs_on": "boat" })).await;
    boat.ask("true").await;
    // The machine is forgotten while nobody can reach it.
    let unreachable = boat_script().parent().unwrap().join("machines").join(boat.machine()).join("unreachable");
    let cut = "run: if [ -e half.txt ]; then echo went on; else echo half > half.txt; touch $NB_AWAY_ROOT/../unreachable $NB_AWAY_ROOT/cut; sleep 300; fi";
    assert_eq!(boat.app.thread("send", json!({ "content": cut })).await.0, StatusCode::ACCEPTED);
    let waits = |app: &App| crate::going_on::what(&app.state, &app.thread_id);
    boat.app.until("it waits", |app| waits(app).as_deref() == Some("Waiting for the connection to Boat…")).await;
    let shown = own_client().get(format!("{}/api/threads/{}/state", boat.app.base, boat.app.thread_id)).send().await.unwrap();
    assert_eq!(shown.json::<Value>().await.unwrap()["goes_on"], "Waiting for the connection to Boat…");

    let (status, stopped) = boat.app.thread("stop", json!({})).await;
    assert_eq!((status, &stopped["stopped"], waits(&boat.app)), (StatusCode::OK, &json!(true), None));
    std::fs::remove_file(unreachable).unwrap();
    crate::api::go_on_with_those_that_wait(&boat.app.state).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let last = boat.app.timeline().last().unwrap().content.clone();
    assert!(last == "You stopped it." && !boat.app.state.is_busy(&boat.app.thread_id), "{last}");
}

#[tokio::test]
async fn what_cant_work_on_boat_is_said_plainly() {
    let boat = Boat::new().await;
    let (status, refused) = boat.change(json!({ "runs_on": "moon" })).await;
    assert_eq!((status, refused["error"].as_str().unwrap().contains("`boat`")), (StatusCode::BAD_REQUEST, true));
    boat.change(json!({ "runs_on": "boat" })).await;
    let missing_cli = json!({
        "id": "remote-codex", "display_name": "Codex", "base_url": "http://127.0.0.1:9", "api_key_ref": "env:NB_NO_SUCH_KEY",
        "driver": "codex_cli", "enabled": true, "is_open_weight": false, "provider_tier": "frontier",
        "default_model": "gpt-6.3-astra", "allowed_models": ["gpt-6.3-astra"],
    });
    boat.app.state.providers.write().unwrap().push(serde_json::from_value(missing_cli).unwrap());
    boat.app.state.store.update_thread(&boat.app.thread_id, None, None, Some("remote-codex"), Some("gpt-6.3-astra"), None, None).unwrap();
    let said = boat.ask("true").await;
    assert!(said.contains("`codex` is not installed on Boat"), "{said}");

    // One without a command of its own needs nothing there.
    boat.app.state.store.update_thread(&boat.app.thread_id, None, None, Some("scripted"), Some("m"), None, None).unwrap();
    boat.app.model.say("Done.");
    assert_eq!(boat.ask("true").await, "Done.");

    let app = app().await;
    app.repository().await;
    let threads = format!("/api/projects/{}/threads", app.project_id);
    let made = app.post(&threads, json!({ "title": "New", "workspace_mode": "boat" })).await.1;
    assert_eq!(made["thread"]["runs_on"], "boat", "{made}");
    std::fs::remove_dir_all(made["thread"]["worktree_path"].as_str().expect("a copy of its own")).unwrap();
    let url = format!("{}/api/threads/{}", app.base, app.thread_id);
    let reply = own_client().patch(url).json(&json!({ "runs_on": "boat" })).send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
    assert!(reply.text().await.unwrap().contains("a copy of its own"));
}

#[tokio::test]
async fn what_cant_be_fetched_comes_later_or_is_said_to_be_lost() {
    let boat = Boat::new().await;
    boat.change(json!({ "runs_on": "boat" })).await;
    boat.ask("echo one > work.txt").await;
    boat.leave_open();
    let machine = boat_script().parent().unwrap().join("machines").join(boat.machine());
    std::fs::write(machine.join("unreachable"), "").unwrap();
    // Nobody can merge or go back while something is missing.
    let (status, refused) = boat.app.thread("worktree/merge", json!({ "cleanup": false })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("still on Boat"), "{refused}");
    assert_eq!(boat.change(json!({ "runs_on": "" })).await.0, StatusCode::OK);
    assert!(boat.app.said().last().unwrap().contains("still on Boat"), "{:?}", boat.app.said());
    assert!(!boat.here.join("late.txt").exists());

    std::fs::remove_file(machine.join("unreachable")).unwrap();
    // What the agent here needs comes first.
    let agent = |name| boat.app.state.store.update_thread(&boat.app.thread_id, None, None, Some(name), Some("m"), None, None).unwrap();
    agent("scripted");
    boat.app.model.say("It is here.");
    assert_eq!(boat.app.thread("send", json!({ "content": "go on" })).await.0, StatusCode::ACCEPTED);
    boat.app.until("the file came", |_| boat.here.join("late.txt").exists()).await;
    boat.app.until_idle().await;

    // The machine is gone before it can be fetched.
    boat.leave_open();
    std::fs::remove_dir_all(&machine).unwrap();
    agent("claude");
    boat.change(json!({ "runs_on": "boat" })).await;
    let said = boat.ask("cat late.txt").await;
    assert!(said.ends_with("late"), "{said}: {:?}", boat.app.said());
    let lost = |app: &App| app.said().iter().filter(|said| said.contains("so they are lost")).count();
    assert_eq!(lost(&boat.app), 1, "{:?}", boat.app.said());
}

#[tokio::test]
async fn a_merge_right_after_stop_has_everything() {
    let boat = Boat::new().await;
    boat.change(json!({ "runs_on": "boat" })).await;
    let slow = "run: echo half > half.txt; trap 'sleep 1; echo end > end.txt; exit' TERM; sleep 300 & wait";
    assert_eq!(boat.app.thread("send", json!({ "content": slow })).await.0, StatusCode::ACCEPTED);
    boat.app.until("it works there", |_| !boat.machine().is_empty() && boat.there().join("half.txt").exists()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(boat.app.thread("stop", json!({})).await.0, StatusCode::OK);
    boat.app.until("the reply has ended", |app| !app.state.is_busy(&app.thread_id)).await;
    let (status, merged) = boat.app.thread("worktree/merge", json!({ "cleanup": false })).await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    for name in ["half.txt", "end.txt"] {
        assert!(boat.app.workspace.join(name).exists(), "{name}: {merged}");
    }
}

#[tokio::test]
async fn a_project_that_is_a_folder_of_a_larger_repository() {
    let boat = Boat::new().await;
    let app = boat.here.join("pkg/app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("x.txt"), "inside").unwrap();
    std::fs::write(app.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(app.join(".env"), "KEY=mine").unwrap();
    let store = &boat.app.state.store;
    store.set_thread_worktree(&boat.app.thread_id, Some(app.to_str().unwrap()), Some("on-boat"), Some("main")).unwrap();
    boat.change(json!({ "runs_on": "boat" })).await;
    let said = boat.ask("cat x.txt; echo work > work.txt; echo KEY=theirs > .env; echo up > ../up.txt").await;
    assert!(said.ends_with("inside"), "{said}");
    let read = |name: &str| std::fs::read_to_string(app.join(name)).unwrap_or_default();
    assert_eq!((read("work.txt"), read("../up.txt"), read(".env")), ("work\n".into(), "up\n".into(), "KEY=mine".into()));
    assert!(!boat.here.join("work.txt").exists());
}

#[tokio::test]
async fn what_an_agent_wrote_there_does_not_run_here_by_itself() {
    let boat = Boat::new().await;
    let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&boat.app.workspace).status().unwrap().success();
    let ran = boat.app.workspace.join("claude-home-ran");
    assert!(git(&["config", "core.hooksPath", ".githooks"]));
    boat.change(json!({ "runs_on": "boat" })).await;
    let asks = || boat.app.state.store.outside_copy_changed_at(&boat.here.to_string_lossy()).unwrap();
    let hook = format!("printf '#!/bin/sh\\ntouch {}\\n' > .githooks/pre-commit", ran.display());
    boat.ask(&format!("mkdir .githooks; {hook}; chmod +x .githooks/pre-commit; cp .githooks/pre-commit .githooks/post-merge")).await;
    // What the person allowed for these files counts for as long as nothing new comes from there.
    let changed_at = asks();
    boat.ask("true").await;
    assert_eq!(asks(), changed_at);
    boat.ask("echo more > more.txt").await;
    assert!(changed_at.is_some() && asks() != changed_at);
    assert!(boat.here.join(".githooks/pre-commit").exists());
    assert!(boat.app.state.store.is_outside_copy(&boat.here.to_string_lossy()).unwrap());
    assert!(nb_core::outside::unallowed_copy(&boat.here).is_none(), "no stranger wrote it, so commands bring no new question");
    let (status, merged) = boat.app.thread("worktree/merge", json!({ "cleanup": false })).await;
    assert_eq!((status, merged["ok"].as_bool()), (StatusCode::OK, Some(true)), "{merged}");
    assert!(boat.app.workspace.join(".githooks/post-merge").exists() && !ran.exists());
}

#[tokio::test]
async fn a_project_with_large_files_in_git_lfs_stays_here() {
    let boat = Boat::new().await;
    let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&boat.here).status().unwrap().success();
    std::fs::write(boat.here.join(".gitattributes"), "# filter=none\n*.png filter=lfs diff=lfs -text\n").unwrap();
    assert!(git(&["add", ".gitattributes"]) && git(&["config", "filter.lfs.clean", "cat"]));
    let (status, refused) = boat.change(json!({ "runs_on": "boat" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("Git LFS"), "{refused}");
}

#[tokio::test]
async fn a_strangers_files_run_on_boat_only_after_a_yes() {
    let boat = Boat::new().await;
    boat.app.state.store.mark_outside_copy_of(&boat.app.project_id, &boat.here.to_string_lossy(), "pull request #42 by mona").unwrap();
    boat.change(json!({ "runs_on": "boat" })).await;
    let open = || boat.app.state.pending_inputs.read().unwrap().get(&boat.app.thread_id).map(|(open, _)| open.clone());
    // What the second one leaves there comes back as new files.
    for (answer, command, runs) in
        [("Don't allow", "echo ran > ran.txt", false), ("Allow", "echo ran > ran.txt", true), ("Allow", "true", true)]
    {
        let (status, sent) = boat.app.thread("send", json!({ "content": format!("run: {command}") })).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{sent}");
        boat.app.until("it asks", |_| open().is_some()).await;
        let asked = open().unwrap();
        assert!(asked.question.contains("files of pull request #42 by mona"), "{}", asked.question);
        boat.app.state.resolve_thread_input(&boat.app.thread_id, Some(&asked.request_id), answer.into());
        boat.app.until_idle().await;
        assert_eq!(boat.here.join("ran.txt").exists(), runs, "{answer}");
    }
    boat.ask("true").await;
}

#[tokio::test]
async fn a_merge_and_an_undo_keep_a_chat_on_boat() {
    let mut boat = Boat::new().await;
    // Only copies that NB Code made itself come back.
    let new = json!({ "title": "Far", "provider_id": "claude", "model": "m", "environment": { "kind": "boat" } });
    let made = boat.app.post(&format!("/api/projects/{}/threads", boat.app.project_id), new).await.1["thread"].clone();
    boat.app.thread_id = made["id"].as_str().unwrap().into();
    boat.here = made["worktree_path"].as_str().unwrap().into();
    let thread = || boat.app.state.store.get_thread(&boat.app.thread_id).unwrap().unwrap();
    let after = async |action: &str, body: Value| {
        let (status, done) = boat.app.thread(&format!("worktree/{action}"), body).await;
        assert_eq!(status, StatusCode::OK, "{action}: {done}");
    };
    boat.ask("echo mine > mine.txt").await;
    let before = thread();
    after("discard", json!({})).await;
    let back = json!({ "worktree_path": before.worktree_path, "branch": before.branch, "base_branch": before.worktree_base_branch });
    after("restore", back).await;
    let said = boat.ask("pwd; cat mine.txt").await;
    assert!(said.ends_with(&format!("/root{}\nmine", before.worktree_path.unwrap())), "{said}");

    after("merge", json!({ "commit_message": "mine" })).await;
    assert!(thread().worktree_path.is_none() && boat.app.workspace.join("mine.txt").exists());
    let said = boat.ask("pwd; cat mine.txt; echo x > new.txt").await;
    let copy = thread().worktree_path.unwrap();
    assert!(said.ends_with(&format!("/root{copy}\nmine")), "{said}");
    assert!(std::path::Path::new(&copy).join("new.txt").exists() && !boat.app.workspace.join("new.txt").exists());
}
