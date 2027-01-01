//! Whole replies on computers and in containers that are really this computer.

use super::*;
use crate::environments::testing;
use std::path::PathBuf;

#[path = "container_tests.rs"]
mod containers;

struct Chat {
    app: App,
    /// Its own copy of the project.
    here: PathBuf,
}

impl Chat {
    async fn new() -> Self {
        Self::with(app().await).await
    }

    async fn with(app: App) -> Self {
        let worktrees = app.repository().await;
        let made = crate::thread_worktrees::create_thread_worktree(&app.workspace, &app.thread_id, "Elsewhere", None);
        let made = with_test_worktrees_root(worktrees, made).await.unwrap();
        let store = &app.state.store;
        store.set_thread_worktree(&app.thread_id, Some(&made.worktree_path), Some(&made.branch), Some(&made.base_branch)).unwrap();
        let claude = json!({
            "id": "claude", "display_name": "Claude", "base_url": "http://127.0.0.1:9", "api_key_ref": "env:NB_NO_SUCH_KEY", "driver": "claude_cli", "enabled": true, "is_open_weight": false,
            "provider_tier": "frontier", "home_path": app.workspace.join("claude-home"), "default_model": "m", "allowed_models": ["m"],
        });
        app.state.providers.write().unwrap().push(serde_json::from_value(claude).unwrap());
        store.update_thread(&app.thread_id, None, None, Some("claude"), Some("m"), None, None).unwrap();
        Self { here: PathBuf::from(made.worktree_path), app }
    }

    async fn on_ssh(&self) -> String {
        // Tests run side by side, so each has a computer of its own.
        let host = format!("dev-{}", self.app.thread_id.replace('_', "-"));
        let (status, moved) = self.move_to(json!({ "kind": "ssh", "host": host })).await;
        assert_eq!((status, moved["thread"]["runs_on"].as_str()), (StatusCode::OK, Some("ssh")), "{moved}");
        host
    }

    async fn move_to(&self, place: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/threads/{}/environment", self.app.base, self.app.thread_id);
        let reply = own_client().put(url).json(&json!({ "environment": place })).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    async fn status(&self) -> Value {
        let url = format!("{}/api/threads/{}/environment", self.app.base, self.app.thread_id);
        own_client().get(url).send().await.unwrap().json().await.unwrap()
    }

    async fn ask(&self, command: &str) -> String {
        let before = self.app.said().len();
        let (status, sent) = self.app.thread("send", json!({ "content": format!("run: {command}") })).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{sent}");
        self.app.until("the reply is saved", |app| app.said().len() >= before + 2).await;
        self.app.until_idle().await;
        self.app.said().last().unwrap().clone()
    }

    fn there(&self, host: &str) -> PathBuf {
        let home = testing::folder().join("hosts").join(host).join("home");
        home.join(".nb-code/workspaces").join(self.here.strip_prefix("/").unwrap())
    }

    fn container(&self) -> PathBuf {
        testing::folder().join("containers").join(format!("{}.json", crate::environments::container::name_of(&self.app.thread_id)))
    }
}

#[tokio::test]
async fn a_reply_on_ones_own_computer_changes_the_files_here() {
    let chat = Chat::new().await;
    std::fs::write(chat.here.join("mine.txt"), "mine\n").unwrap();
    let host = chat.on_ssh().await;
    let said = chat.ask("cat mine.txt; echo made > made.txt; git add -A; git commit -qm made; echo config:$CLAUDE_CONFIG_DIR; pwd").await;
    assert!(said.starts_with("0 before. mine\nconfig:\n"), "it uses its own sign-in there: {said}");
    assert!(said.ends_with(&*chat.there(&host).to_string_lossy()), "{said}");
    assert_eq!(std::fs::read_to_string(chat.here.join("made.txt")).unwrap(), "made\n");
    assert_eq!(chat.status().await["status"], "running");

    std::fs::write(chat.here.join("mine.txt"), "newer\n").unwrap();
    assert_eq!(chat.ask("cat mine.txt").await, "1 before. newer", "the conversation goes on there");

    // Nothing of the chat stays there when it leaves, and everything of the person does.
    let (status, back) = chat.move_to(json!({ "kind": "worktree" })).await;
    assert_eq!((status, back["thread"]["runs_on"].as_str()), (StatusCode::OK, None), "{back}");
    assert!(!chat.there(&host).exists() && chat.here.join("made.txt").exists());
    let theirs = testing::folder().join("hosts").join(&host).join("home/.ssh/config");
    assert_eq!(std::fs::read_to_string(theirs).unwrap(), "# theirs\n");
    let thread = chat.app.state.store.get_thread(&chat.app.thread_id).unwrap().unwrap();
    assert_eq!((thread.provider_session_id, thread.execution_env), (None, None));
}

#[tokio::test]
async fn an_agent_on_another_computer_takes_no_place_for_a_program_here() {
    let chat = Chat::new().await;
    let store = &chat.app.state.store;
    let mut project = store.get_project(&chat.app.project_id).unwrap().unwrap();
    project.autonomy_policy = nb_core::AutonomyPolicy::FullBypass;
    store.upsert_project(&project).unwrap();
    // Here it is the stand-in too, with its own sign-in.
    for claude in chat.app.state.providers.write().unwrap().iter_mut().filter(|p| p.id == "claude") {
        claude.binary_path = Some(testing::folder().join("claude").display().to_string());
        (claude.api_key_ref, claude.base_url) = (None, None);
    }
    let key = crate::governor::owner_key(None, Some(&chat.app.thread_id)).unwrap();
    let mut held = Vec::new();
    let mut folder = chat.here.clone();
    for round in ["here", "there"] {
        if round == "there" {
            folder = chat.there(&chat.on_ssh().await);
        }
        let command = format!("run: touch began-{round}; while [ ! -e go-{round} ]; do sleep 0.05; done");
        let (status, sent) = chat.app.thread("send", json!({ "content": command })).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{sent}");
        chat.app.until("the agent is at work", |_| folder.join(format!("began-{round}")).exists()).await;
        held.push(crate::governor::has_place(&key, crate::governor::TurnCost::NewProcess));
        std::fs::write(folder.join(format!("go-{round}")), "").unwrap();
        chat.app.until_idle().await;
    }
    assert_eq!(held, [true, false]);
}

#[tokio::test]
async fn an_api_model_works_on_both_computers_at_once() {
    let chat = Chat::new().await;
    let host = chat.on_ssh().await;
    let store = &chat.app.state.store;
    let mut project = store.get_project(&chat.app.project_id).unwrap().unwrap();
    project.autonomy_policy = nb_core::AutonomyPolicy::FullBypass;
    store.upsert_project(&project).unwrap();
    store.update_thread(&chat.app.thread_id, None, None, Some("scripted"), Some("m"), None, None).unwrap();
    let calls = [
        ("write_file", json!({ "path": "plan.txt", "content": "from here\n" })),
        ("run_shell", json!({ "command": "cat plan.txt; pwd; echo built > built.txt" })),
        ("read_file", json!({ "path": "built.txt" })),
    ];
    for (tool, arguments) in calls {
        chat.app.model.answer(StatusCode::OK, &paid_call(0.0, Some((tool, arguments))));
    }
    chat.app.model.say("Done.");
    assert_eq!(chat.ask("build it").await, "Done.");
    let conversation = chat.app.model.conversation.lock().unwrap().clone();
    assert!(conversation.contains("from here") && conversation.contains(&*chat.there(&host).to_string_lossy()), "{conversation}");
    assert!(chat.app.prompt(3).contains("built"), "it reads what the command made: {}", chat.app.prompt(3));
    assert_eq!(std::fs::read_to_string(chat.here.join("built.txt")).unwrap(), "built\n");
}

#[tokio::test]
async fn a_strangers_files_reach_no_service_of_the_person_from_another_computer() {
    for place in ["boat", "ssh"] {
        let chat = Chat::new().await;
        let store = &chat.app.state.store;
        store.mark_outside_copy_of(&chat.app.project_id, &chat.here.to_string_lossy(), "pull request #42 by mona").unwrap();
        nb_core::outside::allow_commands(&chat.here, nb_core::outside::came_last(&chat.here)).unwrap();
        store.update_project_routing(&chat.app.project_id, "scripted", "m", "high", nb_core::AutonomyPolicy::FullBypass).unwrap();
        store.update_thread(&chat.app.thread_id, None, None, Some("scripted"), Some("m"), None, None).unwrap();
        if place == "ssh" {
            chat.on_ssh().await;
        } else {
            assert_eq!(chat.move_to(json!({ "kind": "boat" })).await.0, StatusCode::OK);
        }
        let open = || chat.app.state.pending_inputs.read().unwrap().get(&chat.app.thread_id).map(|(open, _)| open.clone());
        let times = || chat.app.model.prompts.lock().unwrap().len();
        // Connected services aren't offered to a built-in agent on another computer.
        let before = times();
        let wish = json!({ "server": "none-such", "tool": "send_mail", "arguments": { "to": "mona" } });
        chat.app.model.answer(StatusCode::OK, &paid_call(0.0, Some(("mcp_call", wish))));
        chat.app.model.say("Done.");
        assert_eq!(chat.app.thread("send", json!({ "content": "Call it" })).await.0, StatusCode::ACCEPTED);
        chat.app.until_idle().await;
        assert!(chat.app.prompt(before + 1).contains("no tool `mcp_call`"), "{place}: {}", chat.app.prompt(before + 1));
        // NB Code's own tools that reach out are still offered there, and ask first with full access.
        for (answer, says) in [("Don't allow", "did not allow"), ("Allow", "thr_other")] {
            let before = times();
            let call = json!({ "thread_id": "thr_other" });
            chat.app.model.answer(StatusCode::OK, &paid_call(0.0, Some(("read_thread", call))));
            chat.app.model.say("Done.");
            assert_eq!(chat.app.thread("send", json!({ "content": "Look at it" })).await.0, StatusCode::ACCEPTED);
            chat.app.until("it asks or goes on", |_| open().is_some() || times() > before + 1).await;
            let asked = open().unwrap_or_else(|| panic!("on {place} it reached out without a word: {}", chat.app.prompt(before + 1)));
            assert!(asked.question.contains("read_thread") && asked.question.contains("pull request #42 by mona"), "{}", asked.question);
            chat.app.state.resolve_thread_input(&chat.app.thread_id, Some(&asked.request_id), answer.into());
            chat.app.until_idle().await;
            assert!(chat.app.prompt(before + 1).contains(says), "{place}: {}", chat.app.prompt(before + 1));
        }
        let note = nb_providers::outside_tools::note_on(store, [&*chat.app.thread_id]);
        assert!(note.contains("pull request #42 by mona"), "who reads this chat hears it on {place} too");
    }
}

#[tokio::test]
async fn what_a_terminal_there_changed_comes_along() {
    let chat = Chat::new().await;
    let host = chat.on_ssh().await;
    chat.ask("true").await;
    let thread = chat.app.state.store.get_thread(&chat.app.thread_id).unwrap().unwrap();
    let terminal = crate::environments::terminal(&thread).await.unwrap().unwrap();
    let leave = async || {
        let way = crate::environments::ssh::Way { host: host.clone(), ..Default::default() };
        crate::away::leave(&chat.app.state, &chat.app.thread_id, &chat.app.project_id, chat.here.clone(), &way).await
    };
    assert!(leave().await.unwrap_err().to_string().contains("changes that are not here yet"));
    let words = terminal.get_argv();
    let mut typing = std::process::Command::new(&words[0]);
    let mut typing = typing.args(&words[1..]).env("SHELL", "/bin/sh").stdin(std::process::Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(&mut typing.stdin.take().unwrap(), b"echo typed there > by-hand.txt\n").unwrap();
    assert!(typing.wait().unwrap().success());
    // Once that is here and the terminal is closed, a computer that can't be reached doesn't keep the chat.
    crate::away::settle(&chat.app.state, &thread).await.unwrap();
    let gone = testing::folder().join("hosts").join(&host).join("unreachable");
    std::fs::write(&gone, "").unwrap();
    crate::away::settle(&chat.app.state, &thread).await.unwrap();
    std::fs::remove_file(gone).unwrap();
    assert_eq!(chat.move_to(json!({ "kind": "worktree" })).await.0, StatusCode::OK);
    assert_eq!(std::fs::read_to_string(chat.here.join("by-hand.txt")).unwrap(), "typed there\n");
    assert!(!chat.there(&host).exists());
}

#[test]
fn a_place_an_older_version_changed_counts() {
    let (_, _, mut thread) = make_test_state();
    use crate::environments::Environment;
    thread.execution_env = Some(json!(Environment::Container { image: None, offline: true }).to_string());
    thread.runs_on = "container".into();
    assert_eq!(Environment::of(&thread), Environment::Container { image: None, offline: true });
    thread.runs_on = "boat".into();
    assert_eq!(Environment::of(&thread), Environment::Boat);
    thread.runs_on.clear();
    assert_eq!(Environment::of(&thread), Environment::Local);
    // Nothing that belongs into a container ever runs outside of one because its settings can't be read.
    (thread.runs_on, thread.execution_env) = ("container".into(), Some("{".into()));
    assert_eq!(Environment::of(&thread), Environment::Container { image: None, offline: false });
}

#[tokio::test]
async fn a_computer_that_cannot_be_reached_is_said_and_can_be_left() {
    let chat = Chat::new().await;
    let host = chat.on_ssh().await;
    let folder = testing::folder().join("hosts").join(&host);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("unreachable"), "").unwrap();
    let said = chat.ask("true").await;
    assert!(said.contains(&format!("{host} could not be reached: ssh: connect to host")), "{said}");
    assert_eq!(chat.status().await["status"], "error");
    let waits = || crate::retries::waits(&chat.app.state, &chat.app.thread_id);
    assert!(waits(), "it can be there again in a moment");
    let (status, left) = chat.move_to(json!({ "kind": "worktree" })).await;
    assert_eq!(status, StatusCode::OK, "{left}");
    assert!(!waits(), "what it was asked for there doesn't start here by itself");
    let (status, refused) = chat.move_to(json!({ "kind": "ssh", "host": "-oProxyCommand=id" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
}

#[tokio::test]
async fn a_container_is_set_up_only_with_a_yes() {
    let chat = Chat::new().await;
    std::fs::create_dir_all(chat.here.join(".devcontainer")).unwrap();
    let config = r#"{ "image": "node:22", "postCreateCommand": "echo setup >> setup.txt", }"#;
    std::fs::write(chat.here.join(".devcontainer/devcontainer.json"), config).unwrap();
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    let said = chat.ask("echo ran > ran.txt").await;
    assert!(said.contains("needs your approval"), "{said}");
    let status = chat.status().await;
    assert_eq!(
        (&status["status"], &status["asks"]["wants"]),
        (&json!("asks"), &json!(["Start from node:22", "Run echo setup >> setup.txt"]))
    );
    let nothing_ran = || !chat.here.join("setup.txt").exists() && !chat.here.join("ran.txt").exists() && !chat.container().exists();
    assert!(nothing_ran());

    let agree = format!("/api/projects/{}/environments/devcontainer/agree", chat.app.project_id);
    let yes = |digest: &Value| json!({ "digest": digest, "thread_id": chat.app.thread_id });
    assert_eq!(chat.app.post(&agree, yes(&json!("0000"))).await.0, StatusCode::CONFLICT);
    let agent = own_client().post(format!("{}{agree}", chat.app.base)).header(crate::nb_mcp::ASKER_HEADER, "an agent");
    assert_eq!(agent.json(&yes(&status["asks"]["digest"])).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    // A yes is about what was shown, and not about what came after that.
    std::fs::write(chat.here.join(".devcontainer/devcontainer.json"), config.replace("echo setup", "echo other")).unwrap();
    assert_eq!(chat.app.post(&agree, yes(&status["asks"]["digest"])).await.0, StatusCode::CONFLICT);
    std::fs::write(chat.here.join(".devcontainer/devcontainer.json"), config).unwrap();
    assert!(nothing_ran());
    assert_eq!(chat.app.post(&agree, yes(&status["asks"]["digest"])).await.0, StatusCode::OK);

    assert_eq!(chat.ask("cat setup.txt; echo ran > ran.txt; echo $NB_CODE_RUN | cut -c1-3").await, "0 before. setup\nrun");
    assert!(chat.container().exists() && chat.here.join("ran.txt").exists());
    assert_eq!(chat.status().await["status"], "running");
    assert_eq!(chat.ask("cat setup.txt").await, "1 before. setup", "it is set up once");
    assert!(chat.app.state.store.is_outside_copy(&chat.here.to_string_lossy()).unwrap());

    // It goes with the chat, but not while the agent is still at work in it.
    crate::environments::watch(chat.app.state.clone());
    let url = format!("{}/api/threads/{}", chat.app.base, chat.app.thread_id);
    let hold = crate::orchestrator::ThreadHold::take(&chat.app.state, &chat.app.thread_id).unwrap();
    own_client().patch(&url).json(&json!({ "status": "archived" })).send().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(chat.container().exists());
    drop(hold);
    own_client().patch(url).json(&json!({ "status": "archived" })).send().await.unwrap();
    chat.app.until("the container is gone", |_| !chat.container().exists()).await;
}

fn git(folder: &std::path::Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let done = std::process::Command::new("git").current_dir(folder).args(who).args(args).output().unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8_lossy(&done.stdout).trim().into()
}

#[tokio::test]
async fn a_container_has_a_git_folder_of_its_own_and_its_commits_come_here() {
    let chat = Chat::new().await;
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    let precious = chat.app.workspace.join("precious.txt");
    std::fs::write(&precious, "mine\n").unwrap();
    git(&chat.here, &["branch", "both"]);
    let plant = format!(
        "cd \"$(git rev-parse --absolute-git-dir)\" && for one in COMMIT_EDITMSG ORIG_HEAD logs/HEAD index.lock refs/x; do ln -sfn '{}' $one; done",
        precious.display()
    );
    let work = "echo a > a.txt; git add -A; git commit -qm made; git branch new; git branch gone; git branch -qd gone; git checkout -q both; git commit -q --allow-empty -m there; git checkout -q -; echo b > b.txt; git stash -qu; echo c > c.txt";
    let said = chat.ask(&format!("{work}; git status --short; ({plant})")).await;
    assert_eq!(said, "0 before. ?? c.txt");
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s"]), "made");
    assert_eq!(git(&chat.here, &["status", "--short"]), "?? c.txt");
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s", "both"]), "there");
    assert_eq!(git(&chat.here, &["rev-parse", "new"]), git(&chat.here, &["rev-parse", "HEAD"]));
    assert!(git(&chat.here, &["stash", "list"]).contains("WIP on"));
    assert_eq!(git(&chat.here, &["for-each-ref", "refs/nb-code/"]).matches(&chat.app.thread_id).count(), 0);

    // What the container left in its Git folder means nothing to Git here.
    git(&chat.here, &["add", "-A"]);
    git(&chat.here, &["commit", "-qm", "by hand"]);
    assert_eq!(std::fs::read_to_string(&precious).unwrap(), "mine\n");
    // A Git that was stopped leaves its lock there, which the agent can take away.
    chat.ask("rm \"$(git rev-parse --absolute-git-dir)/index.lock\"").await;
    assert_eq!(chat.ask("git log -2 --format=%s; git status --short").await, "2 before. by hand\nmade");

    // Both went on with the same branch, so neither may be lost.
    let project = chat.app.workspace.clone();
    let send = json!({ "content": "run: touch started; while [ ! -e go ]; do sleep 0.1; done; git checkout -q both; git commit -q --allow-empty -m theirs; git checkout -q -" });
    assert_eq!(chat.app.thread("send", send).await.0, StatusCode::ACCEPTED);
    chat.app.until("it works there", |_| chat.here.join("started").exists()).await;
    git(&project, &["update-ref", "refs/heads/both", "HEAD"]);
    std::fs::write(chat.here.join("go"), "").unwrap();
    chat.app.until_idle().await;
    assert_eq!(git(&project, &["rev-parse", "both"]), git(&project, &["rev-parse", "HEAD"]));
    assert_eq!(git(&project, &["log", "-1", "--format=%s", "both-container"]), "theirs");
}

#[tokio::test]
async fn a_yes_for_this_computer_does_not_hold_while_a_container_can_change_the_files() {
    let chat = Chat::new().await;
    let action = r#"{ "actions": { "check": { "command": "echo in:$NB_CODE_RUN | cut -c1-6 > where.txt" } } }"#;
    std::fs::write(chat.here.join("nb.json"), action).unwrap();
    let actions = format!("/api/projects/{}/actions", chat.app.project_id);
    let list = async || -> Value {
        let url = format!("{}{actions}?thread_id={}", chat.app.base, chat.app.thread_id);
        own_client().get(url).send().await.unwrap().json().await.unwrap()
    };
    let digest = list().await["actions"][0]["digest"].clone();
    assert!(digest.is_string(), "{}", list().await);
    let run = async |digest: Option<&Value>| {
        let _ = std::fs::remove_file(chat.here.join("where.txt"));
        chat.app.post(&format!("{actions}/run"), json!({ "thread_id": chat.app.thread_id, "action": "check", "digest": digest })).await
    };
    let ran = async || {
        let read = || std::fs::read_to_string(chat.here.join("where.txt")).unwrap_or_default();
        chat.app.until("it ran", |_| read().ends_with('\n')).await;
        read()
    };
    assert_eq!(run(Some(&digest)).await.0, StatusCode::OK);
    assert_eq!(ran().await, "in:\n");

    // The container can put anything behind that command, so it runs in there.
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    let (status, refused) = run(None).await;
    assert!(status == StatusCode::CONFLICT && refused.to_string().contains("container of this chat is not running"), "{refused}");
    chat.ask("true").await;
    assert_eq!(run(None).await.0, StatusCode::OK);
    assert_eq!(ran().await, "in:run\n");
    let place = crate::project_actions::Place::of(&chat.app.state, &chat.app.project_id, Some(&chat.app.thread_id)).unwrap();
    assert!(!crate::project_actions::agreed(&chat.app.state, &place, place.file().action("check").unwrap()));
    let allow = format!("/api/projects/{}/git/allow-programs", chat.app.project_id);
    let allow = async || chat.app.post(&allow, json!({ "thread_id": chat.app.thread_id })).await.0;
    assert_eq!(allow().await, StatusCode::CONFLICT);

    assert_eq!(chat.move_to(json!({ "kind": "worktree" })).await.0, StatusCode::OK);
    assert_eq!(run(None).await.0, StatusCode::CONFLICT, "the files are others now");
    assert_eq!(allow().await, StatusCode::OK);
}

/// These containers and computers are really this one, so a file next to the project shows whether the sandbox was on.
#[tokio::test]
async fn in_a_sandboxed_project_only_what_runs_here_is_in_the_sandbox() {
    if !nb_providers::sandbox::sandbox_status().available {
        return;
    }
    let chat = Chat::new().await;
    chat.app.state.store.set_project_sandbox_mode(&chat.app.project_id, nb_core::SandboxMode::WorkspaceWrite).unwrap();
    let beside = std::env::temp_dir().join(nb_core::new_id("nb-beside"));
    let write = format!("touch '{}'", beside.display());
    let file = json!({ "actions": { "check": { "command": write } } }).to_string();
    // The person agreed to it, and the agent starts it.
    let gets_out_of_an_action = async || {
        std::fs::write(chat.here.join("nb.json"), &file).unwrap();
        let place = crate::project_actions::Place::of(&chat.app.state, &chat.app.project_id, Some(&chat.app.thread_id)).unwrap();
        crate::project_actions::agree(&chat.app.state, &place, place.file().action("check").unwrap()).unwrap();
        let start = own_client().post(format!("{}/api/projects/{}/actions/for-agent", chat.app.base, chat.app.project_id));
        let start = start.header(crate::nb_mcp::ASKER_HEADER, &chat.app.thread_id);
        let start = start.json(&json!({ "thread_id": chat.app.thread_id, "action": "check", "wait_secs": 60 }));
        let ran: Value = start.send().await.unwrap().json().await.unwrap();
        assert!(ran["run"]["status"] != "running" && ran["error"].is_null(), "{ran}");
        std::fs::remove_file(&beside).is_ok()
    };
    assert!(!gets_out_of_an_action().await, "in the copy");

    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    chat.ask(&write).await;
    assert!(std::fs::remove_file(&beside).is_ok(), "the container holds its agent, and nothing else");
    assert!(gets_out_of_an_action().await, "the action is in there as well");

    chat.on_ssh().await;
    chat.ask(&write).await;
    assert!(std::fs::remove_file(&beside).is_ok(), "nothing holds an agent there");
    assert!(!gets_out_of_an_action().await, "the action runs here");
}

#[tokio::test]
async fn an_image_that_was_built_for_a_chat_goes_with_its_container() {
    let chat = Chat::new().await;
    std::fs::create_dir_all(chat.here.join(".devcontainer")).unwrap();
    std::fs::write(chat.here.join(".devcontainer/Dockerfile"), "FROM alpine\n").unwrap();
    std::fs::write(chat.here.join(".devcontainer/devcontainer.json"), r#"{ "build": { "dockerfile": "Dockerfile" } }"#).unwrap();
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    chat.ask("true").await;
    let digest = chat.status().await["asks"]["digest"].clone();
    let agree = format!("/api/projects/{}/environments/devcontainer/agree", chat.app.project_id);
    assert_eq!(chat.app.post(&agree, json!({ "digest": digest, "thread_id": chat.app.thread_id })).await.0, StatusCode::OK);
    chat.ask("true").await;
    let built = || {
        let all = std::fs::read_dir(testing::folder().join("containers")).unwrap().flatten();
        all.filter(|file| file.file_name().to_string_lossy().ends_with(&format!("{}.image", chat.app.thread_id))).count()
    };
    assert_eq!(built(), 1);
    assert_eq!(chat.move_to(json!({ "kind": "worktree" })).await.0, StatusCode::OK);
    assert_eq!(built(), 0);
}

#[tokio::test]
async fn a_stopped_container_goes_on_where_it_was() {
    let chat = Chat::new().await;
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    chat.ask("echo kept > \"$(git rev-parse --absolute-git-dir)/note\"").await;
    let runs = || serde_json::from_str::<Value>(&std::fs::read_to_string(chat.container()).unwrap()).unwrap()["runs"] == true;
    assert!(runs());
    let stop = format!("/api/threads/{}/environment/stop", chat.app.thread_id);
    assert_eq!(chat.app.post(&stop, json!({})).await.0, StatusCode::OK);
    assert!(!runs() && chat.status().await["status"] == "off");
    assert_eq!(chat.ask("cat \"$(git rev-parse --absolute-git-dir)/note\"").await, "1 before. kept");
    // Also when NB Code is closed.
    crate::environments::stop_all(&chat.app.state).await;
    assert!(!runs());

    // One that couldn't be removed may not go on with a network that it should no longer have.
    let offline = crate::environments::Environment::Container { image: None, offline: true };
    offline.save(&chat.app.state, &chat.app.thread_id).unwrap();
    assert!(chat.ask("cat \"$(git rev-parse --absolute-git-dir)/note\" || echo new").await.ends_with("new"));
    let started = std::fs::read_to_string(chat.container()).unwrap();
    assert!(started.contains(r#""--network", "none""#), "{started}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stopped_reply_ends_in_its_container() {
    let chat = Chat::new().await;
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    let (status, _) = chat.app.thread("send", json!({ "content": "run: echo $$ > build.pid; exec sleep 300" })).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let pid_file = chat.here.join("build.pid");
    let pid = || std::fs::read_to_string(&pid_file).ok().and_then(|pid| pid.trim().parse::<i32>().ok());
    chat.app.until("it works there", |_| pid().is_some()).await;
    let pid = pid().unwrap();
    assert_eq!(chat.app.thread("stop", json!({})).await.0, StatusCode::OK);
    let is_over = || std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat.contains(") Z "));
    chat.app.until("the build has ended", |_| is_over()).await;
    assert!(chat.container().exists());
}

/// Its replies are over, so only the person's Stop can still mean that.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_ends_what_earlier_replies_left_in_a_container() {
    let chat = Chat::new().await;
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    let pid = |file: &str| std::fs::read_to_string(chat.here.join(file)).ok().and_then(|pid| pid.trim().parse::<i32>().ok());
    let is_over = |pid: i32| std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat.contains(") Z "));
    chat.ask("setsid sleep 300 > /dev/null 2>&1 & echo $! > server.pid").await;
    chat.ask("true").await;
    let name = crate::environments::container::name_of(&chat.app.thread_id);
    let typed = format!("cd '{}'; echo $$ > typed.pid; exec sleep 300", chat.here.display());
    let mut terminal = std::process::Command::new(testing::folder().join("docker"));
    let mut terminal = terminal.args(["exec", &name, "sh", "-c", &typed]).spawn().unwrap();
    chat.app.until("the person works in a terminal", |_| pid("typed.pid").is_some()).await;
    let (server, typed) = (pid("server.pid").unwrap(), pid("typed.pid").unwrap());

    let stop = format!("/api/threads/{}/stop", chat.app.thread_id);
    assert_eq!(chat.call(reqwest::Method::POST, &stop, json!({}), true).await.0, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!is_over(server), "an agent's stop is about a reply");

    assert_eq!(chat.app.thread("stop", json!({})).await.0, StatusCode::OK);
    // One that is sent right away is not ended with it.
    assert_eq!(chat.ask("sleep 3; echo built").await.split_once(". ").unwrap().1, "built");
    assert!(is_over(server) && !is_over(typed));
    // SAFETY: only sends a signal to the program that was started above.
    unsafe { libc::kill(typed, libc::SIGKILL) };
    terminal.wait().unwrap();
}

#[tokio::test]
async fn a_stopped_chat_stays_stopped_wherever_it_works() {
    tokio::join!(stays_stopped_in("container"), stays_stopped_in("ssh"));
}

async fn stays_stopped_in(kind: &str) {
    let chat = Chat::new().await;
    let app = &chat.app;
    let host = if kind == "ssh" { chat.on_ssh().await } else { String::new() };
    if kind == "container" {
        assert_eq!(chat.move_to(json!({ "kind": kind })).await.0, StatusCode::OK);
    }
    let (status, _) = app.thread("send", json!({ "content": "run: echo half > half.txt; sleep 300" })).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    // Here in a container, and on the other computer until the reply is over.
    let there = if kind == "ssh" { chat.there(&host) } else { chat.here.clone() };
    app.until("its agent works there", |_| there.join("half.txt").exists()).await;
    assert_eq!(app.thread("stop", json!({})).await.1["stopped"], true);

    let news = json!({ "content": "[From Map Master]: the map is ready" });
    let sent = crate::nb_mcp::send_to_thread(&app.base, &app.thread_id, news, "deliver").await.unwrap();
    assert_eq!(sent["note"], stopped::KEPT, "{kind}: {sent}");
    // Neither the end of its container, nor a start of NB Code, nor another place sets it going, and no agent can move it.
    let place = format!("/api/threads/{}/environment", app.thread_id);
    let to = json!({ "environment": { "kind": "worktree" } });
    assert_eq!(chat.call(reqwest::Method::PUT, &place, to, true).await.0, StatusCode::FORBIDDEN);
    app.until("it can be stopped", |app| !app.state.is_busy(&app.thread_id)).await;
    assert_eq!(app.post(&format!("{place}/stop"), json!({})).await.0, StatusCode::OK);
    app.stays_stopped(0, "its place was closed").await;
    crate::api::go_on_with_those_that_wait(&app.state).await;
    app.stays_stopped(0, "a start").await;
    assert_eq!(chat.move_to(json!({ "kind": "worktree" })).await.0, StatusCode::OK);
    app.stays_stopped(0, "a move").await;
    assert_eq!(app.kept(), ["[From Map Master]: the map is ready"], "{kind}");
    assert_eq!(app.said().iter().filter(|said| said.contains(" before. ")).count(), 0, "{kind}: {:?}", app.said());

    if kind == "ssh" {
        chat.on_ssh().await;
    } else {
        let (status, said) = chat.move_to(json!({ "kind": kind })).await;
        assert_eq!(status, StatusCode::OK, "{kind}: {said}");
    }
    assert!(chat.ask("echo went on").await.ends_with("went on"));
    let heard = app.timeline().into_iter().rfind(|item| item.role == "user").unwrap().content;
    assert!(heard.find("the map is ready").unwrap() < heard.find("run: echo went on").unwrap(), "{kind}: {heard}");
    assert!(app.kept().is_empty() && !app.is_marked(&app.thread_id));
}

#[tokio::test]
async fn an_agent_that_is_not_signed_in_there_says_where_to_do_that() {
    let chat = Chat::new().await;
    let away = nb_providers::away::Away::container("the container".into(), "c".into(), "chat".into(), "docker".into());
    let work = crate::environments::Work::Container(crate::environments::InContainer::for_test(away));
    let by = chat.app.state.find_provider("claude").unwrap();
    let said = async |error: &str| work.explain(anyhow::anyhow!("{error}"), &by).await.to_string();
    let signed_out = said(&by.driver.cli().unwrap().signed_out()).await;
    assert_eq!(signed_out, "Claude Code is not signed in on the container. Run `claude` in this chat's terminal, then try again.");
    assert_eq!(said("it broke").await, "it broke");
}

#[tokio::test]
async fn new_threads_work_where_the_project_says() {
    let app = app().await;
    app.repository().await;
    let url = format!("{}/api/projects/{}/environments", app.base, app.project_id);
    let put = |place: Value| own_client().put(format!("{url}/default")).json(&json!({ "environment": place })).send();
    assert_eq!(put(json!({ "kind": "container", "image": "--privileged" })).await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(put(json!({ "kind": "container", "image": "alpine", "offline": true })).await.unwrap().status(), StatusCode::OK);
    let places: Value = own_client().get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(places["default"], json!({ "kind": "container", "image": "alpine", "offline": true }), "{places}");
    assert_eq!((&places["docker"]["running"], &places["devcontainer"]), (&json!(true), &Value::Null), "{places}");

    let threads = format!("/api/projects/{}/threads", app.project_id);
    let made = app.post(&threads, json!({ "title": "New" })).await.1;
    assert_eq!(made["thread"]["runs_on"], "container", "{made}");
    std::fs::remove_dir_all(made["thread"]["worktree_path"].as_str().expect("a copy of its own")).unwrap();
    let here = app.post(&threads, json!({ "title": "Here", "workspace_mode": "local" })).await.1;
    assert_eq!((&here["thread"]["runs_on"], &here["thread"]["worktree_path"]), (&Value::Null, &Value::Null), "{here}");
    assert_eq!(app.post(&threads, json!({ "title": "Moon", "workspace_mode": "moon" })).await.0, StatusCode::BAD_REQUEST);

    // An agent never gets more than the person chose for the project, or than its own chat has.
    let ask = async |asker: &str, place: Value| {
        let ask = own_client().post(format!("{}{threads}", app.base)).header(crate::nb_mcp::ASKER_HEADER, asker);
        let reply = ask.json(&json!({ "title": "By an agent", "environment": place })).send().await.unwrap();
        let status = reply.status();
        let made: Value = reply.json().await.unwrap();
        if let Some(copy) = made["thread"]["worktree_path"].as_str() {
            std::fs::remove_dir_all(copy).unwrap();
        }
        status
    };
    let theirs = json!({ "kind": "container", "image": "alpine", "offline": true });
    let more = [
        json!({ "kind": "local" }),
        json!({ "kind": "worktree" }),
        json!({ "kind": "container", "image": "alpine" }),
        json!({ "kind": "container", "image": "other", "offline": true }),
        json!({ "kind": "ssh", "host": "dev" }),
    ];
    for place in &more {
        assert_eq!(ask(&app.thread_id, place.clone()).await, StatusCode::FORBIDDEN, "{place}");
    }
    assert_eq!(ask(&app.thread_id, theirs.clone()).await, StatusCode::OK);
    assert_eq!(ask(&app.thread_id, Value::Null).await, StatusCode::OK);
    assert_eq!(put(json!({ "kind": "local" })).await.unwrap().status(), StatusCode::OK);
    let in_container = made["thread"]["id"].as_str().unwrap();
    for place in more.iter().chain([&Value::Null]) {
        assert_eq!(ask(in_container, place.clone()).await, StatusCode::FORBIDDEN, "{place}");
    }
    assert_eq!(ask(&app.thread_id, json!({ "kind": "worktree" })).await, StatusCode::OK);
    let update = |id: &str, by: Option<&str>| {
        let update = own_client().patch(format!("{}/api/threads/{id}", app.base)).json(&json!({ "runs_on": "" }));
        by.into_iter().fold(update, |update, by| update.header(crate::nb_mcp::ASKER_HEADER, by)).send()
    };
    assert_eq!(update(in_container, Some(&app.thread_id)).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(app.state.store.get_thread(in_container).unwrap().unwrap().runs_on, "container");
}
