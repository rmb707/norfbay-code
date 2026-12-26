//! A chat keeps the kind of place it works in, also after its copy was merged or discarded, and no commit of its container
//! is lost on the way.
use super::*;
use crate::environments::Environment;
use crate::environments::history::{Exchange, Repository};
use crate::orchestrator::{resume_approved_lane, retry_subagent_lane};
use reqwest::Method;

/// Says whether it runs in a container or on another computer, and leaves a file where it runs.
const WHERE: &str = "[ -n \"$NB_CODE_RUN\" ] && echo elsewhere; echo x > new.txt";

impl Chat {
    fn thread(&self) -> nb_core::Thread {
        self.app.state.store.get_thread(&self.app.thread_id).unwrap().unwrap()
    }

    async fn after(&self, action: &str, body: Value) {
        let (status, done) = self.app.thread(&format!("worktree/{action}"), body).await;
        assert_eq!(status, StatusCode::OK, "{action}: {done}");
    }

    /// Its next message works in a new copy, and not here in the project folder.
    async fn goes_on_elsewhere(&self) {
        let said = self.ask(WHERE).await;
        assert!(said.ends_with("elsewhere"), "{said}");
        assert!(!self.app.workspace.join("new.txt").exists());
        let copy = PathBuf::from(self.thread().worktree_path.unwrap());
        assert!(copy.join("new.txt").exists() && copy.join("app.txt").exists());
    }

    /// What it does at the last moment before its container stops.
    fn does_last(&self, command: &str) {
        std::fs::write(self.container().with_extension("last"), command).unwrap();
    }
}

#[tokio::test]
async fn after_a_merge_or_discard_a_chat_goes_on_in_a_new_container() {
    for action in ["merge", "discard"] {
        let chat = Chat::in_container().await;
        chat.ask("echo done > done.txt; git add done.txt; git commit -qm done").await;
        chat.after(action, json!({})).await;
        assert!(!chat.container().exists() && chat.thread().worktree_path.is_none());
        assert_eq!(chat.app.workspace.join("done.txt").exists(), action == "merge");
        assert!(Environment::of(&chat.thread()).is_container());
        chat.goes_on_elsewhere().await;
        assert!(chat.container().exists());
    }
}

#[tokio::test]
async fn a_computer_of_ones_own_is_kept_as_well() {
    let chat = Chat::new().await;
    let host = chat.on_ssh().await;
    chat.ask("echo done > done.txt").await;
    chat.after("discard", json!({})).await;
    let said = chat.ask("pwd; [ -e done.txt ] || echo fresh; echo x > new.txt").await;
    assert!(said.contains(&format!("hosts/{host}/home")) && said.ends_with("fresh"), "{said}");
    let copy = PathBuf::from(chat.thread().worktree_path.unwrap());
    assert!(copy.join("new.txt").exists() && !chat.app.workspace.join("new.txt").exists());
}

#[tokio::test]
async fn a_discarded_copy_comes_back_into_its_container() {
    let mut chat = Chat::new().await;
    // Only copies that NB Code made itself come back.
    let new = json!({ "title": "Inside", "provider_id": "claude", "model": "m", "environment": { "kind": "container" } });
    let made = chat.app.post(&format!("/api/projects/{}/threads", chat.app.project_id), new).await.1["thread"].clone();
    chat.app.thread_id = made["id"].as_str().unwrap().into();
    chat.here = made["worktree_path"].as_str().unwrap().into();
    chat.ask("echo mine > mine.txt").await;
    let before = chat.thread();
    chat.after("discard", json!({})).await;
    let back = json!({ "worktree_path": before.worktree_path, "branch": before.branch, "base_branch": before.worktree_base_branch });
    chat.after("restore", back).await;
    assert!(Environment::of(&chat.thread()).is_container());
    assert!(chat.ask(&format!("cat mine.txt; {WHERE}")).await.ends_with("mine\nelsewhere"));
    assert!(!chat.app.workspace.join("new.txt").exists());
}

#[tokio::test]
async fn both_sides_of_a_comparison_stay_in_containers_after_it() {
    let chat = Chat::in_container().await;
    let app = &chat.app;
    let one = json!({ "provider_id": "claude", "model": "m" });
    let ask = json!({ "content": "run: echo mine > mine.txt", "targets": [one, one] });
    let (status, made) = chat.call(Method::POST, &format!("/api/threads/{}/compare", app.thread_id), ask, false).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let made: Value = serde_json::from_str(&made).unwrap();
    let ids: Vec<&str> = made["threads"].as_array().unwrap().iter().map(|it| it["thread_id"].as_str().unwrap()).collect();
    let [winner, loser] = ids[..] else { panic!("{made}") };
    let thread = |id: &str| app.state.store.get_thread(id).unwrap().unwrap();
    let is_done = |id: &str| {
        let copy = thread(id).worktree_path;
        !app.state.is_busy(id) && copy.is_some_and(|copy| PathBuf::from(copy).join("mine.txt").exists())
    };
    app.until("both are done", |_| ids.iter().all(|id| is_done(id))).await;
    let lost = thread(loser);
    let pick = format!("/api/arenas/{}/pick", made["arena_id"].as_str().unwrap());
    // It is the person's own work, so merging it needs no further yes.
    let (status, picked) = chat.call(Method::POST, &pick, json!({ "winner_thread_id": winner }), false).await;
    assert!(status == StatusCode::OK && ids.iter().all(|id| thread(id).worktree_path.is_none()), "{picked}");

    let back = json!({ "worktree_path": lost.worktree_path, "branch": lost.branch, "base_branch": lost.worktree_base_branch });
    chat.call(Method::PATCH, &format!("/api/threads/{loser}"), json!({ "status": "active" }), false).await;
    let (status, why) = chat.call(Method::POST, &format!("/api/threads/{loser}/worktree/restore"), back, false).await;
    assert_eq!(status, StatusCode::OK, "{why}");
    for id in ids {
        let send = json!({ "content": "run: echo \"in:$NB_CODE_RUN\" > where.txt" });
        assert_eq!(chat.call(Method::POST, &format!("/api/threads/{id}/send"), send, false).await.0, StatusCode::ACCEPTED);
        app.until("it answered", |a| {
            !a.state.is_busy(id)
                && a.state.store.list_thread_timeline(id, 50).unwrap().iter().filter(|it| it.role == "assistant").count() > 1
        })
        .await;
        let copy = PathBuf::from(thread(id).worktree_path.expect("it has a copy again"));
        assert!(std::fs::read_to_string(copy.join("where.txt")).unwrap().starts_with("in:run"));
        assert!(!app.workspace.join("where.txt").exists());
    }
}

#[tokio::test]
async fn an_automation_that_goes_on_in_its_thread_stays_in_the_container() {
    let chat = Chat::new().await;
    let app = &chat.app;
    let place = Some(r#"{"kind":"container"}"#);
    app.state.store.set_project_default_execution_env(&app.project_id, place).unwrap();
    let it = json!({
        "project_id": app.project_id, "title": "Nightly", "prompt": format!("run: {WHERE}"), "provider_id": "claude", "model": "m",
        "thread_mode": "continue", "schedule": { "kind": "daily", "time": "03:00" },
    });
    let (status, made) = chat.call(Method::POST, "/api/automations", it, false).await;
    assert!(status.is_success(), "{made}");
    let id = serde_json::from_str::<Value>(&made).unwrap()["automation"]["id"].as_str().unwrap().to_string();
    let now = || app.state.store.list_automations().unwrap().into_iter().find(|it| it.id == id).unwrap();
    let run = async |times: usize| {
        chat.call(Method::POST, &format!("/api/automations/{id}/run"), json!({}), false).await;
        let is_over = || now().last_thread_id.is_some_and(|id| !app.state.is_busy(&id)) && now().runs.len() == times;
        app.until("it ran", |_| is_over()).await;
        crate::automations::tick(&app.state, &mut Default::default()).await.unwrap();
        assert!(now().runs.iter().all(|run| run.ended_at.is_some()), "{:?}", now().runs);
        app.state.store.get_thread(&now().last_thread_id.unwrap()).unwrap().unwrap()
    };
    let first = run(1).await;
    let discard = async || {
        let (status, why) = chat.call(Method::POST, &format!("/api/threads/{}/worktree/discard", first.id), json!({}), false).await;
        assert_eq!(status, StatusCode::OK, "{why}");
    };
    discard().await;
    let second = run(2).await;
    assert_eq!(second.id, first.id);
    assert!(PathBuf::from(second.worktree_path.expect("it has a new copy")).join("new.txt").exists());

    // Without one it says why, and nothing runs.
    discard().await;
    std::fs::rename(app.workspace.join(".git"), app.workspace.join("git-away")).unwrap();
    assert_eq!(run(3).await.worktree_path, None);
    let told = serde_json::to_string(&now().runs).unwrap();
    assert!(told.contains("needs a new copy of the project"), "{told}");
    assert!(!app.workspace.join("new.txt").exists());
}

#[tokio::test]
async fn a_helper_from_before_does_not_go_on_beside_a_container() {
    let chat = Chat::new().await;
    let app = &chat.app;
    let lane = app.helper("Help").await.unwrap();
    app.until_asked(1).await;
    app.model.say("Done.");
    app.until_lane(&lane.id, "completed").await;
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    let (state, project) = (&app.state, &app.project_id);
    let tries = [
        send_lane_message(state.clone(), project, &lane.id, "Go on".into(), None, None, None).await,
        retry_subagent_lane(state.clone(), project, &lane.id, false).await,
        resume_approved_lane(state.clone(), project, &lane.id, "run_shell", "it asked").await,
    ];
    for tried in tries {
        assert!(tried.is_err_and(|e| e.to_string().contains("Helpers work on this computer")));
    }
    assert_eq!(app.lane(&lane.id).status, "completed");
}

#[tokio::test]
async fn a_container_that_outlived_nb_code_counts_as_open() {
    let chat = Chat::in_container().await;
    chat.ask("true").await;
    let ends_suddenly = || nb_core::outside::set_open(&chat.here, false);
    let allow = async || {
        let allow = format!("/api/projects/{}/git/allow-programs", chat.app.project_id);
        chat.app.post(&allow, json!({ "thread_id": chat.app.thread_id })).await.0
    };
    ends_suddenly();
    chat.ask("true").await;
    assert_eq!((chat.is_open(), allow().await), (true, StatusCode::CONFLICT));

    // Nothing holds before it is looked at either.
    ends_suddenly();
    crate::environments::watch(chat.app.state.clone());
    assert_eq!((chat.is_open(), allow().await), (true, StatusCode::CONFLICT));
    chat.app.until("it has stopped", |_| !chat.is_open()).await;

    // As after a restart of the computer.
    chat.ask("true").await;
    let stopped = std::fs::read_to_string(chat.container()).unwrap().replace(r#""runs": true"#, r#""runs": false"#);
    std::fs::write(chat.container(), stopped).unwrap();
    ends_suddenly();
    crate::environments::watch(chat.app.state.clone());
    assert!(chat.is_open());
    chat.app.until("it doesn't run", |_| !chat.is_open()).await;
    assert_eq!(allow().await, StatusCode::OK);
}

#[tokio::test]
async fn what_a_container_commits_between_two_messages_is_not_moved_back() {
    let chat = Chat::in_container().await;
    git(&chat.here, &["branch", "side"]);
    chat.ask("true").await;
    let (program, name) = (crate::environments::container::program(), crate::environments::container::name_of(&chat.app.thread_id));
    let repository = Repository::of(&chat.here).await.unwrap();
    let exchange = Exchange { program: &program, container: &name, chat: &chat.app.thread_id, repository: &repository };
    let there = |command: &str| {
        let done = Command::new(&program).args(["exec", "-w"]).arg(&chat.here).args([&name, "sh", "-c", command]).output().unwrap();
        assert!(done.status.success(), "{command}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).trim().to_string()
    };
    let new_commit = |name: &str| format!("git commit-tree HEAD^{{tree}} -p HEAD -m {name}");
    let subjects = |of: &str| git(&chat.here, &["log", "--format=%s", of]);

    // The branch it is on, another one and a new one, while the person commits as well.
    exchange.take().await.unwrap();
    there(&format!("git update-ref refs/heads/side $({}); git branch late side", new_commit("side")));
    there("echo a > a.txt; git add a.txt; git commit -qm there; echo b > a.txt; git stash -q");
    git(&chat.here, &["commit", "-q", "--allow-empty", "-m", "here"]);
    exchange.give().await.unwrap();
    assert_eq!(there("git log -1 --format=%s"), "there");
    exchange.take().await.unwrap();
    assert!(subjects("side").starts_with("side\n") && subjects("late").starts_with("side\n"));
    let all = subjects("--branches");
    assert!(all.lines().any(|it| it == "there") && all.lines().any(|it| it == "here"), "{all}");
    assert_eq!(git(&chat.here, &["stash", "list"]).lines().count(), 1);

    // On no branch at all.
    exchange.give().await.unwrap();
    there("git checkout -q --detach");
    exchange.take().await.unwrap();
    there("git commit -q --allow-empty -m loose");
    git(&chat.here, &["commit", "-q", "--allow-empty", "-m", "here again"]);
    exchange.give().await.unwrap();
    assert_eq!(there("git log -1 --format=%s"), "loose");
    exchange.take().await.unwrap();
    assert!(subjects("--branches").lines().any(|it| it == "loose"));

    // Both go on from the same state once nobody commits in between.
    exchange.give().await.unwrap();
    assert_eq!(there("git rev-parse HEAD"), git(&chat.here, &["rev-parse", "HEAD"]));
}

#[tokio::test]
async fn the_last_commit_before_a_container_stops_comes_along() {
    let commit = |name: &str| format!("git commit -q --allow-empty -m {name}");
    let last = |chat: &Chat| git(&chat.here, &["log", "-1", "--format=%s"]);
    let chat = Chat::in_container().await;
    chat.ask("true").await;
    chat.does_last(&commit("stopped"));
    assert_eq!(chat.stop_it().await, StatusCode::OK);
    assert_eq!(last(&chat), "stopped");

    // Another one takes its place.
    chat.ask("true").await;
    chat.does_last(&commit("replaced"));
    let offline = Environment::Container { image: None, offline: true };
    offline.save(&chat.app.state, &chat.app.thread_id).unwrap();
    chat.ask("true").await;
    assert_eq!(last(&chat), "replaced");
    assert!(std::fs::read_to_string(chat.container()).unwrap().contains(r#""none""#));

    chat.does_last(&commit("left"));
    assert_eq!(chat.move_to(json!({ "kind": "worktree" })).await.0, StatusCode::OK);
    assert_eq!(last(&chat), "left");
}

#[tokio::test]
async fn a_thread_whose_place_is_unknown_is_not_opened() {
    let app = app_on_disk().await;
    app.repository().await;
    let threads = format!("/api/projects/{}/threads", app.project_id);
    let new = |body: Value| app.post(&threads, body);
    let count = || app.state.store.list_threads(&app.project_id, true).unwrap().len();
    let before = count();
    let database = rusqlite::Connection::open(app.workspace.join("nb.sqlite")).unwrap();
    // Then nothing can be taken back either.
    let full = "SELECT RAISE(ABORT, 'the disk is full'); END;";
    let on = |what: &str| format!("CREATE TRIGGER {what} ON threads WHEN NEW.execution_env IS NOT NULL BEGIN {full}");
    let (updating, adding) = (on("updating BEFORE UPDATE OF execution_env"), on("adding BEFORE INSERT"));
    database.execute_batch(&format!("{updating} {adding} CREATE TRIGGER removing BEFORE DELETE ON threads BEGIN {full}")).unwrap();
    let (status, why) = new(json!({ "title": "Inside", "environment": { "kind": "container" } })).await;
    assert!(!status.is_success() && why.to_string().contains("could not be saved: the disk is full"), "{status} {why}");
    assert_eq!(count(), before);
    let copies = std::process::Command::new("git").args(["worktree", "list"]).current_dir(&app.workspace).output().unwrap();
    assert_eq!(String::from_utf8(copies.stdout).unwrap().lines().count(), 1, "its copy is gone too");

    database.execute_batch("DROP TRIGGER updating; DROP TRIGGER adding; DROP TRIGGER removing").unwrap();

    // What the person chose for the project was written by a newer version.
    app.state.store.set_project_default_execution_env(&app.project_id, Some(r#"{"kind":"moon"}"#)).unwrap();
    let (status, why) = new(json!({ "title": "Where?" })).await;
    assert!(status == StatusCode::CONFLICT && why.to_string().contains("can't be read"), "{status} {why}");
    assert_eq!(count(), before);
    app.state.store.set_thread_execution_env(&app.thread_id, "moon", Some(r#"{"kind":"moon"}"#)).unwrap();
    assert!(Environment::of(&app.state.store.get_thread(&app.thread_id).unwrap().unwrap()).is_elsewhere());
}

#[tokio::test]
async fn a_chat_that_moves_while_its_message_is_looked_at_works_in_its_new_place() {
    let chat = Chat::with(app_on_disk().await).await;
    let store = &chat.app.state.store;
    store.update_thread(&chat.app.thread_id, None, Some("completed"), None, None, None, None).unwrap();
    // The person moves it right after the message was accepted and the chat was read for it.
    let moves = r#"CREATE TRIGGER moves AFTER UPDATE OF status ON threads WHEN NEW.status = 'active'
        BEGIN UPDATE threads SET runs_on = 'container', execution_env = '{"kind":"container"}' WHERE id = NEW.id; END"#;
    rusqlite::Connection::open(chat.app.workspace.join("nb.sqlite")).unwrap().execute_batch(moves).unwrap();
    let said = chat.ask(WHERE).await;
    assert!(said.ends_with("elsewhere"), "{said}");
}

#[tokio::test]
async fn nothing_runs_in_the_project_folder_for_a_chat_that_has_no_copy_at_the_moment() {
    let boat = json!({ "kind": "boat" });
    for place in [json!({ "kind": "container" }), json!({ "kind": "ssh", "host": "dev" }), boat] {
        let chat = Chat::with(app_on_disk().await).await;
        let file = json!({ "actions": { "check": "touch ran.txt" } });
        std::fs::write(chat.app.workspace.join("nb.json"), file.to_string()).unwrap();
        let project = format!("/api/projects/{}", chat.app.project_id);
        let run = async |thread: Option<&str>| {
            let shown = own_client().get(format!("{}{project}/actions", chat.app.base)).send().await.unwrap();
            let shown: Value = shown.json().await.unwrap();
            let digest = shown["actions"][0]["digest"].clone();
            chat.app.post(&format!("{project}/actions/run"), json!({ "action": "check", "digest": digest, "thread_id": thread })).await
        };
        let place: Environment = serde_json::from_value(place).unwrap();
        place.save(&chat.app.state, &chat.app.thread_id).unwrap();
        chat.app.state.store.set_thread_worktree(&chat.app.thread_id, None, None, None).unwrap();
        let ran = || chat.app.workspace.join("ran.txt").exists();
        let (status, why) = run(Some(&chat.app.thread_id)).await;
        assert!(status == StatusCode::CONFLICT && why.to_string().contains("doesn't work in the project folder"), "{status} {why}");
        let terminal = crate::environments::terminal(&chat.thread()).await.unwrap().expect("it is not one of the project folder");
        assert!(format!("{:?}", terminal.get_argv()).contains("doesn't work in the project folder"));
        assert!(!ran());

        // Without a chat it is about the project folder.
        let (status, started) = run(None).await;
        assert_eq!(status, StatusCode::OK, "{started}");
        chat.app.until("the action ran", |_| ran()).await;
    }
}

#[tokio::test]
async fn nothing_counts_as_allowed_for_a_chat_that_cannot_be_read() {
    let chat = Chat::with(app_on_disk().await).await;
    let state = &chat.app.state;
    std::fs::write(chat.here.join("nb.json"), r#"{ "actions": { "check": "true" } }"#).unwrap();
    let place = crate::project_actions::Place::of(state, &chat.app.project_id, Some(&chat.app.thread_id)).unwrap();
    let file = place.file();
    let action = file.action("check").unwrap();
    crate::project_actions::agree(state, &place, action).unwrap();
    assert!(crate::project_actions::agreed(state, &place, action));
    let database = rusqlite::Connection::open(chat.app.workspace.join("nb.sqlite")).unwrap();
    database.execute("UPDATE threads SET title = x'00' WHERE id = ?1", [&chat.app.thread_id]).unwrap();
    assert!(state.store.get_thread(&chat.app.thread_id).is_err());
    assert!(!crate::project_actions::agreed(state, &place, action));
}

#[tokio::test]
async fn a_container_that_cannot_be_removed_keeps_the_chat_from_going_on() {
    for action in ["merge", "discard"] {
        let chat = Chat::in_container().await;
        chat.ask("echo done > done.txt").await;
        let stuck = chat.container().with_extension("stuck");
        std::fs::write(&stuck, "").unwrap();
        chat.after(action, json!({})).await;
        assert!(chat.container().exists() && chat.thread().worktree_path.is_none());
        // It still sees where the copy was, so it must not get another one there, and its agent must not work here.
        let (status, why) = chat.app.thread("send", json!({ "content": format!("run: {WHERE}") })).await;
        assert!(status == StatusCode::BAD_REQUEST && why.to_string().contains("could not be removed"), "{status} {why}");
        assert!(chat.thread().worktree_path.is_none() && !chat.app.workspace.join("new.txt").exists());

        std::fs::remove_file(stuck).unwrap();
        chat.goes_on_elsewhere().await;
        assert!(chat.container().exists());
    }
}

#[tokio::test]
async fn on_a_computer_of_ones_own_a_merge_and_an_undo_keep_the_place() {
    let mut chat = Chat::new().await;
    let host = format!("dev-{}", chat.app.thread_id.replace('_', "-"));
    let new = json!({ "title": "Far", "provider_id": "claude", "model": "m", "environment": { "kind": "ssh", "host": host } });
    let made = chat.app.post(&format!("/api/projects/{}/threads", chat.app.project_id), new).await.1["thread"].clone();
    chat.app.thread_id = made["id"].as_str().unwrap().into();
    chat.here = made["worktree_path"].as_str().unwrap().into();
    let is_there = |said: &str| said.contains(&format!("hosts/{host}/home"));
    chat.ask("echo mine > mine.txt").await;
    let before = chat.thread();
    chat.after("discard", json!({})).await;
    let back = json!({ "worktree_path": before.worktree_path, "branch": before.branch, "base_branch": before.worktree_base_branch });
    chat.after("restore", back).await;
    let said = chat.ask("pwd; cat mine.txt").await;
    assert!(is_there(&said) && said.ends_with("mine"), "{said}");

    chat.after("merge", json!({ "commit_message": "mine" })).await;
    assert!(chat.thread().worktree_path.is_none() && chat.app.workspace.join("mine.txt").exists());
    let said = chat.ask("pwd; cat mine.txt; echo x > new.txt").await;
    assert!(is_there(&said) && said.ends_with("mine"), "{said}");
    assert!(PathBuf::from(chat.thread().worktree_path.unwrap()).join("new.txt").exists());
    assert!(!chat.app.workspace.join("new.txt").exists());
}
