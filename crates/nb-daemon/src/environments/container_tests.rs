//! What a container can do to NB Code, to this computer and to its own commits, tried through the routes the page uses.
use super::*;
use std::process::Command;

#[path = "left_here_tests.rs"]
mod left_here;
#[path = "staying_tests.rs"]
mod staying;

impl Chat {
    async fn in_container() -> Self {
        let chat = Self::new().await;
        assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
        chat
    }

    /// Has a `devcontainer.json` that was allowed.
    async fn set_up_with(config: Value) -> Self {
        let chat = Self::new().await;
        std::fs::create_dir_all(chat.here.join(".devcontainer")).unwrap();
        std::fs::write(chat.here.join(".devcontainer/devcontainer.json"), config.to_string()).unwrap();
        assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
        chat.ask("true").await;
        let agree = format!("/api/projects/{}/environments/devcontainer/agree", chat.app.project_id);
        let yes = json!({ "digest": chat.status().await["asks"]["digest"], "thread_id": chat.app.thread_id });
        assert_eq!(chat.app.post(&agree, yes).await.0, StatusCode::OK);
        chat
    }

    fn is_open(&self) -> bool {
        nb_core::outside::is_open(&self.here)
    }

    fn told(&self, what: &str) -> bool {
        self.app.timeline().iter().any(|item| item.content.contains(what))
    }

    /// Sends a message that NB Code asks about before the reply starts. Returns the question.
    async fn ask_and_answer(&self, command: &str, answer: &str) -> String {
        let open = || self.app.state.pending_inputs.read().unwrap().get(&self.app.thread_id).map(|(open, _)| open.clone());
        assert_eq!(self.app.thread("send", json!({ "content": format!("run: {command}") })).await.0, StatusCode::ACCEPTED);
        self.app.until("it asks", |_| open().is_some()).await;
        let asked = open().unwrap();
        self.app.state.resolve_thread_input(&self.app.thread_id, Some(&asked.request_id), answer.into());
        self.app.until_idle().await;
        asked.question
    }

    async fn stop_it(&self) -> StatusCode {
        self.app.post(&format!("/api/threads/{}/environment/stop", self.app.thread_id), json!({})).await.0
    }

    /// Answers like the page's button does.
    pub(super) async fn call(&self, method: reqwest::Method, path: &str, body: Value, by_agent: bool) -> (StatusCode, String) {
        let call = own_client().request(method, format!("{}{path}", self.app.base)).json(&body);
        let call = if by_agent { call.header(crate::nb_mcp::ASKER_HEADER, &self.app.thread_id) } else { call };
        let reply = call.send().await.unwrap();
        (reply.status(), reply.text().await.unwrap())
    }
}

#[tokio::test]
async fn a_container_counts_as_open_from_its_first_command_on() {
    let setup = "touch at-work; while [ ! -e go ]; do sleep 0.05; done; exit 1";
    let chat = Chat::set_up_with(json!({ "image": "alpine", "postCreateCommand": setup })).await;
    assert!(!chat.is_open());
    assert_eq!(chat.app.thread("send", json!({ "content": "run: true" })).await.0, StatusCode::ACCEPTED);
    chat.app.until("it is being set up", |_| chat.here.join("at-work").exists()).await;
    let is_marked = || chat.app.state.store.is_outside_copy(&chat.here.to_string_lossy()).unwrap();
    assert!(chat.is_open() && is_marked());
    std::fs::write(chat.here.join("go"), "").unwrap();
    chat.app.until_idle().await;
    assert!(chat.told("failed in its container"), "{:?}", chat.app.said());
    // What the failed setup left there still counts, but nothing can change it any more.
    assert!(is_marked() && !chat.is_open() && !chat.container().exists());
}

#[tokio::test]
async fn whose_files_they_are_stays_the_same_in_a_container() {
    use nb_core::outside;
    let own = Chat::in_container().await;
    own.ask("echo mine > mine.txt").await;
    assert!(own.here.join("mine.txt").exists() && outside::is_copy(&own.here) && !outside::is_strangers(&own.here));

    let chat = Chat::new().await;
    let whose = "pull request #42 by mona";
    chat.app.state.store.mark_outside_copy_of(&chat.app.project_id, &chat.here.to_string_lossy(), whose).unwrap();
    let allow = || outside::allow_commands(&chat.here, outside::came_last(&chat.here)).unwrap();
    let is_allowed = || outside::unallowed_copy(&chat.here).is_none();
    allow();
    assert!(is_allowed());
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    // Its sign-in is in there, so the yes for this computer isn't enough.
    let asked = chat.ask_and_answer("echo ran > ran.txt", "Don't allow").await;
    assert!(asked.contains("files of pull request #42 by mona") && asked.contains("sign-in in there"), "{asked}");
    assert!(!chat.here.join("ran.txt").exists());
    chat.ask_and_answer("echo ran > ran.txt", "Allow").await;
    assert!(chat.here.join("ran.txt").exists() && outside::whose(&chat.here).as_deref() == Some(whose));
    // Nobody answers a question here, so there is none.
    chat.ask("echo again > again.txt").await;
    assert!(chat.here.join("again.txt").exists());
    // On this computer they may not run any more, and no yes counts before the container has stopped.
    assert!(chat.is_open() && !is_allowed());
    allow();
    assert!(!is_allowed());
    assert_eq!(chat.stop_it().await, StatusCode::OK);
    assert!(!chat.is_open() && !is_allowed());
    allow();
    assert!(is_allowed());
    // It starts again.
    chat.ask_and_answer("echo late > late.txt", "Don't allow").await;
    assert!(!chat.here.join("late.txt").exists());
}

#[tokio::test]
async fn commits_after_a_lock_was_left_are_not_forgotten() {
    let chat = Chat::in_container().await;
    chat.ask("touch \"$(git rev-parse --absolute-git-dir)/index.lock\"").await;
    assert_eq!(chat.stop_it().await, StatusCode::OK);
    chat.ask("rm \"$(git rev-parse --absolute-git-dir)/index.lock\"; echo x > x.txt; git add x.txt; git commit -qm late").await;
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s"]), "late");
}

#[tokio::test]
async fn commits_on_no_branch_get_one_here() {
    let chat = Chat::in_container().await;
    let commit = |name: &str| format!("git commit -q --allow-empty -m {name}");
    chat.ask(&format!("git checkout -q --detach; {}", commit("one"))).await;
    chat.ask(&commit("two")).await;
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s", "commits-container"]), "two");
    assert!(chat.told("on no branch. They are on `commits-container` now"), "{:?}", chat.app.said());
    // The container isn't put back to where it was before.
    assert_eq!(chat.ask("git log -1 --format=%s").await, "2 before. two");
    assert_eq!(git(&chat.here, &["for-each-ref", "refs/heads/commits*"]).lines().count(), 1, "one branch goes on");

    // Somebody goes on here meanwhile.
    git(&chat.here, &["commit", "-q", "--allow-empty", "-m", "here"]);
    let send = json!({ "content": "run: touch started; while [ ! -e go ]; do sleep 0.05; done; git commit -q --allow-empty -m there" });
    assert_eq!(chat.app.thread("send", send).await.0, StatusCode::ACCEPTED);
    chat.app.until("it works there", |_| chat.here.join("started").exists()).await;
    git(&chat.here, &["commit", "-q", "--allow-empty", "-m", "here too"]);
    std::fs::write(chat.here.join("go"), "").unwrap();
    chat.app.until_idle().await;
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s"]), "here too");
    let all = git(&chat.here, &["log", "--format=%s", "--glob=refs/heads/commits*"]);
    assert!(["there", "two"].iter().all(|it| all.lines().any(|line| line == *it)), "{all}");
}

#[tokio::test]
async fn one_branch_that_cannot_have_its_name_does_not_keep_the_others() {
    let chat = Chat::in_container().await;
    git(&chat.here, &["branch", "topic"]);
    let make = "git branch -qD topic; git checkout -qb topic/part; git commit -q --allow-empty -m part; git branch zebra";
    chat.ask(&format!("true; {make}")).await;
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s", "zebra"]), "part");
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s", "topic-part-container"]), "part");
    assert!(
        chat.told("`topic/part` can't be called that here, so what the container has of it is on `topic-part-container`"),
        "{:?}",
        chat.app.said()
    );
    // Both sides go on with that one.
    let said = chat.ask("git commit -q --allow-empty -m more; git branch --show-current; git log -2 --format=%s").await;
    assert_eq!(said, "1 before. topic-part-container\nmore\npart");
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s", "topic-part-container"]), "more");
    assert_eq!(git(&chat.here, &["branch", "--list", "*-container*"]).lines().count(), 1);
}

/// `plain` is what the page sends first, and `anyway` what it sends after the person said yes.
async fn is_asked(chat: &Chat, method: reqwest::Method, path: &str, plain: Value, anyway: (&str, Value)) {
    for (path, body, by_agent) in [(path, &plain, false), (anyway.0, &anyway.1, true)] {
        let (status, why) = chat.call(method.clone(), path, body.clone(), by_agent).await;
        let is_refused = status == StatusCode::PRECONDITION_REQUIRED || (by_agent && status == StatusCode::FORBIDDEN);
        assert!(is_refused, "{method} {path}: {status} {why}");
        assert!(by_agent || why.contains("are not here"), "{why}");
        assert!(chat.container().exists());
    }
}

#[tokio::test]
async fn a_container_with_commits_that_are_not_here_goes_only_after_a_yes() {
    let too_much = "head -c 6000000 /dev/urandom > big.bin; git add big.bin; git commit -qm big; git rm -q --cached big.bin; rm big.bin";
    let chat = Chat::in_container().await;
    chat.ask(too_much).await;
    assert_eq!(git(&chat.here, &["log", "-1", "--format=%s"]), "app");
    assert!(chat.told("commits made in its container are not") && chat.told("too many for one time"), "{:?}", chat.app.said());

    use reqwest::Method;
    let of = |rest: &str| format!("/api/threads/{}{rest}", chat.app.thread_id);
    is_asked(&chat, Method::DELETE, &of(""), json!({}), (&of("?anyway=true"), json!({}))).await;
    is_asked(&chat, Method::POST, &of("/worktree/discard"), json!({}), (&of("/worktree/discard?anyway=true"), json!({}))).await;
    is_asked(&chat, Method::POST, &of("/worktree/merge"), json!({}), (&of("/worktree/merge"), json!({ "anyway": true }))).await;
    let project = format!("/api/projects/{}", chat.app.project_id);
    is_asked(&chat, Method::DELETE, &project, json!({}), (&format!("{project}?anyway=true"), json!({}))).await;
    let to = |anyway: bool| json!({ "environment": { "kind": "worktree" }, "anyway": anyway });
    is_asked(&chat, Method::PUT, &of("/environment"), to(false), (&of("/environment"), to(true))).await;

    // Nobody can be asked when it is only put away, so it stays, and says so once.
    chat.call(Method::PATCH, &of(""), json!({ "status": "archived" }), false).await;
    crate::environments::watch(chat.app.state.clone());
    let why = "So the container stays until this chat is deleted";
    chat.app.until("it says why it stays", |_| chat.told(why)).await;
    chat.app.state.away.put_away.notify_one();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(chat.container().exists());
    assert_eq!(chat.app.timeline().iter().filter(|item| item.content.contains(why)).count(), 1);
    chat.call(Method::PATCH, &of(""), json!({ "status": "active" }), false).await;
    // That second look can still go on, and the chat waits for it.
    chat.app.until_idle().await;

    let (status, moved) = chat.call(Method::PUT, &of("/environment"), to(true), false).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert!(!chat.container().exists());
}

#[tokio::test]
async fn an_unfinished_rebase_is_not_thrown_away_unasked() {
    let chat = Chat::in_container().await;
    let work =
        "echo a > app.txt; git commit -qam a; git checkout -qb other HEAD~; echo b > app.txt; git commit -qam b; git rebase -q - || true";
    chat.ask(work).await;
    assert_eq!(chat.stop_it().await, StatusCode::OK);
    let (status, why) = chat.move_to(json!({ "kind": "worktree" })).await;
    assert!(status == StatusCode::PRECONDITION_REQUIRED && why.to_string().contains("rebase"), "{status} {why}");
    chat.ask("git rebase --abort").await;
    assert_eq!(chat.move_to(json!({ "kind": "worktree" })).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_container_with_commits_that_are_not_here_is_not_made_again() {
    let chat = Chat::in_container().await;
    chat.ask("echo kept > \"$(git rev-parse --absolute-git-dir)/note\"; head -c 6000000 /dev/urandom > big.bin; git add big.bin; git commit -qm big").await;
    let offline = crate::environments::Environment::Container { image: None, offline: true };
    offline.save(&chat.app.state, &chat.app.thread_id).unwrap();
    let said = chat.ask("true").await;
    assert!(said.contains("needs a new container") && said.contains("are not here"), "{said}");
    let started = std::fs::read_to_string(chat.container()).unwrap();
    assert!(!started.contains(r#""none""#), "{started}");
}

#[tokio::test]
async fn what_is_left_of_refused_commits_does_not_count_as_here() {
    let chat = Chat::in_container().await;
    chat.ask("true").await;
    // A commit that is here without the file in it, as after an exchange that was refused halfway.
    let who = "GIT_AUTHOR_DATE=@1700000000+0000 GIT_COMMITTER_DATE=@1700000000+0000 git -c user.name=t -c user.email=t@example.com";
    let make = format!(
        "blob=$(printf 'late\\n' | git hash-object -w --stdin); tree=$(printf '100644 blob %s\\tlate.txt\\n' $blob | git mktree); echo $blob $({who} commit-tree -m late $tree)"
    );
    let made = Command::new("sh").current_dir(&chat.here).args(["-c", &make]).output().unwrap();
    let made = String::from_utf8(made.stdout).unwrap();
    let (blob, commit) = made.trim().split_once(' ').unwrap();
    std::fs::remove_file(chat.app.workspace.join(".git/objects").join(&blob[..2]).join(&blob[2..])).unwrap();
    git(&chat.here, &["cat-file", "-e", commit]);

    let said = chat.ask(&format!("{make}; git update-ref refs/heads/late {commit}")).await;
    assert!(said.ends_with(made.trim()), "{said}");
    assert_eq!(git(&chat.here, &["show", "late:late.txt"]), "late");
}

#[tokio::test]
async fn a_pipe_in_the_place_of_a_dockerfile_keeps_nobody_waiting() {
    let chat = Chat::new().await;
    std::fs::create_dir_all(chat.here.join(".devcontainer")).unwrap();
    std::fs::write(chat.here.join(".devcontainer/devcontainer.json"), r#"{ "build": { "dockerfile": "Dockerfile" } }"#).unwrap();
    assert!(Command::new("mkfifo").arg(chat.here.join(".devcontainer/Dockerfile")).status().unwrap().success());
    let places = format!("{}/api/projects/{}/environments?thread_id={}", chat.app.base, chat.app.project_id, chat.app.thread_id);
    let looks = tokio::spawn(async move { own_client().get(places).send().await.unwrap().text().await.unwrap() });
    let found = tokio::time::timeout(Duration::from_secs(20), looks).await.expect("it doesn't wait").unwrap();
    assert!(found.contains("Dockerfile` could not be read"), "{found}");
    std::fs::remove_file(chat.here.join(".devcontainer/Dockerfile")).unwrap();
    std::fs::write(chat.here.join(".devcontainer/Dockerfile"), "#".repeat(2 << 20)).unwrap();
    let found =
        own_client().get(format!("{}/api/projects/{}/environments?thread_id={}", chat.app.base, chat.app.project_id, chat.app.thread_id));
    assert!(found.send().await.unwrap().text().await.unwrap().contains("it is too big"));
}

#[tokio::test]
async fn what_a_crash_left_of_a_container_goes_too() {
    let chat = Chat::in_container().await;
    chat.ask("true").await;
    let half = chat.container().with_file_name(format!("{}-new.json", crate::environments::container::name_of(&chat.app.thread_id)));
    for goes in [true, false] {
        std::fs::copy(chat.container(), &half).unwrap();
        if goes {
            assert_eq!(chat.stop_it().await, StatusCode::OK);
            assert!(chat.container().exists());
        } else {
            assert_eq!(chat.move_to(json!({ "kind": "worktree" })).await.0, StatusCode::OK);
            assert!(!chat.container().exists());
        }
        assert!(!half.exists());
    }
}

#[tokio::test]
async fn an_api_model_in_a_container_gets_nothing_of_this_computer() {
    let chat = Chat::in_container().await;
    let store = &chat.app.state.store;
    let mut project = store.get_project(&chat.app.project_id).unwrap().unwrap();
    project.autonomy_policy = nb_core::AutonomyPolicy::FullBypass;
    store.upsert_project(&project).unwrap();
    store.update_thread(&chat.app.thread_id, None, None, Some("scripted"), Some("m"), None, None).unwrap();
    // The container has to run first, because there is nobody else who could look.
    let (status, why) = chat.app.thread("btw", json!({ "question": "Why?" })).await;
    assert!(status == StatusCode::CONFLICT && why.to_string().contains("container of this chat is not running"), "{status} {why}");
    std::fs::create_dir_all(chat.app.workspace.join(".nb/rules")).unwrap();
    std::fs::write(chat.app.workspace.join(".nb/rules/sql.md"), "---\nglobs: *.sql\n---\nOnly add columns.").unwrap();
    let client = json!({ "scope": "user", "kind": "preference", "title": "Client", "content": "It is Meyer.", "pinned": true });
    assert_eq!(chat.app.post("/api/memories", client).await.0, StatusCode::CREATED);
    let calls = [
        ("mcp_servers", json!({})),
        ("mcp_call", json!({ "server": "files", "tool": "read", "arguments": {} })),
        ("web_search", json!({ "query": "anything" })),
        ("computer_open", json!({ "url": "http://127.0.0.1:9" })),
        ("nb_secret_run", json!({ "command": "env" })),
    ];
    for (tool, arguments) in &calls {
        chat.app.model.answer(StatusCode::OK, &paid_call(0.0, Some((*tool, arguments.clone()))));
        // Something that works, because it is stopped after too many failures.
        chat.app.model.answer(StatusCode::OK, &paid_call(0.0, Some(("run_shell", json!({ "command": format!("echo {tool}") })))));
    }
    chat.app.model.say("Done.");
    assert_eq!(chat.ask("look around").await, "Done.");
    for (at, (tool, _)) in calls.iter().enumerate() {
        let answer = chat.app.prompt(2 * at + 1);
        assert!(answer.contains("container") || answer.contains("works somewhere else"), "{tool}: {answer}");
    }
    assert!(!chat.app.prompt(1).contains("web_search,"), "nothing names it as one of the tools: {}", chat.app.prompt(1));
    let heard = chat.app.model.conversation.lock().unwrap().clone();
    assert!(heard.contains("`.nb/rules/sql.md`: *.sql") && !heard.contains("Meyer"), "it finds the rule in its copy: {heard}");
    let refused = chat.app.helper("Help").await.unwrap_err();
    assert!(refused.to_string().contains("Helpers work on this computer"), "{refused:#}");
    assert!(chat.app.state.store.list_lanes(&chat.app.project_id).unwrap().is_empty());
}

#[tokio::test]
async fn a_private_key_elsewhere_is_neither_shown_nor_written_over() {
    for place in ["container", "ssh"] {
        let chat = if place == "container" { Chat::in_container().await } else { Chat::new().await };
        let file = if place == "ssh" { chat.there(&chat.on_ssh().await) } else { chat.here.clone() }.join("app.yaml");
        // The key is longer than what is left of the first part that a reader gets, and starts in it.
        let text = format!("port: 1\n{}{}{}", "a: 1\n".repeat(240), made_up_key(), "b: 2\n".repeat(3000));
        std::fs::write(chat.here.join("app.yaml"), &text).unwrap();
        let store = &chat.app.state.store;
        store.update_project_routing(&chat.app.project_id, "scripted", "m", "high", nb_core::AutonomyPolicy::FullBypass).unwrap();
        store.update_thread(&chat.app.thread_id, None, None, Some("scripted"), Some("m"), None, None).unwrap();

        let sha = nb_core::file_sha256(&chat.here.join("app.yaml")).unwrap();
        let row = text.lines().find(|line| line.starts_with("NotAKey30")).unwrap();
        let shown = nb_core::redact_private_keys(&text).replace("port: 1", "port: 2");
        let change = |more: Value| {
            let mut args = json!({ "path": "app.yaml", "expected_sha256": sha });
            args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            args
        };
        let calls = [
            ("read_file", json!({ "path": "app.yaml" })),
            ("read_file", json!({ "path": "app.yaml", "start_line": 260 })),
            ("search_files", json!({ "pattern": "NotAKey30" })),
            ("run_shell", json!({ "command": "cat app.yaml" })),
            ("run_shell", json!({ "command": "sed -n 260,270p app.yaml; tail -n +260 app.yaml" })),
            ("write_file", change(json!({ "content": shown }))),
            ("read_file", json!({ "path": "app.yaml", "end_line": 1 })),
            ("edit_file", change(json!({ "target": row, "replacement": "" }))),
            ("edit_file", change(json!({ "target": "port: 1", "replacement": "port: 2" }))),
            ("run_shell", json!({ "command": "head -1 app.yaml" })),
        ];
        for (tool, arguments) in &calls {
            chat.app.model.answer(StatusCode::OK, &paid_call(0.0, Some((*tool, arguments.clone()))));
        }
        chat.app.model.say("Done.");
        assert_eq!(chat.ask("look around").await, "Done.");
        for (at, (tool, arguments)) in calls.iter().enumerate() {
            let answer = chat.app.prompt(at + 1);
            assert!(!answer.contains("NotAKey") || answer.contains(&arguments.to_string()), "{place}, {tool} {arguments}: {answer}");
            match at {
                0..5 => assert!(answer.contains("[PRIVATE_KEY]"), "{place}, {tool} {arguments}: {answer}"),
                5 | 7 => assert!(answer.contains("nothing was written"), "{place}, {tool}: {answer}"),
                _ => {}
            }
        }
        assert!(chat.app.prompt(calls.len()).contains("port: 2"), "it went there: {}", chat.app.prompt(calls.len()));
        let changed = text.replace("port: 1", "port: 2");
        assert!(std::fs::read_to_string(chat.here.join("app.yaml")).unwrap() == changed, "{place}");
        assert!(std::fs::read_to_string(file).unwrap() == changed, "{place}");
        assert!(!chat.app.timeline().pop().unwrap().metadata_json.contains("NotAKey1"), "nor saved");
    }
}

/// Everything else that tells an agent, or keeps, what is in the files of a chat elsewhere.
#[tokio::test]
async fn a_private_key_elsewhere_is_in_nothing_else_that_is_told() {
    use reqwest::Method;
    for place in ["container", "ssh"] {
        let key = made_up_key();
        // As JSON web keys are written: what says that it is one comes after the secret, too far back to be shown with the name.
        let web = json!({ "d": key.lines().skip(1).take(5).collect::<String>(), "kty": "RSA" });
        let web = format!("export const TAIL = {web};\n");
        let show = "cat app.yaml keys.ts";
        let chat = if place == "container" {
            let setup = format!("[ ! -e app.yaml ] || {{ {show}; exit 1; }}");
            Chat::set_up_with(json!({ "image": "alpine", "postCreateCommand": setup })).await
        } else {
            let chat = Chat::new().await;
            chat.on_ssh().await;
            chat
        };
        let (app, thread) = (&chat.app, chat.app.thread_id.clone());
        let is_clean = |what: &str, said: &str| {
            assert!(!said.contains("NotAKey") && said.contains("[PRIVATE_KEY]"), "{place}, {what}: {said}");
        };
        std::fs::write(chat.here.join("app.yaml"), format!("port: 1\n{key}")).unwrap();
        std::fs::write(chat.here.join("keys.ts"), &web).unwrap();
        std::fs::write(chat.here.join("nb.json"), json!({ "actions": { "show": format!("{show}; exit 3") } }).to_string()).unwrap();
        if place == "container" {
            is_clean("a setup that fails", &chat.ask("true").await);
            std::fs::remove_file(chat.here.join(".devcontainer/devcontainer.json")).unwrap();
        }

        let store = &app.state.store;
        store.update_project_routing(&app.project_id, "scripted", "m", "high", nb_core::AutonomyPolicy::FullBypass).unwrap();
        store.update_thread(&thread, None, None, Some("scripted"), Some("m"), None, None).unwrap();
        let calls = [
            ("read_symbols", json!({ "path": "keys.ts" })),
            ("workspace_symbols", json!({ "query": "TAIL" })),
            ("find_references", json!({ "symbol": "TAIL" })),
        ];
        for (tool, arguments) in &calls {
            app.model.answer(StatusCode::OK, &paid_call(0.0, Some((*tool, arguments.clone()))));
        }
        app.model.say("Done.");
        assert_eq!(chat.ask("look around").await, "Done.");
        for (at, (tool, _)) in calls.iter().enumerate() {
            let said = app.prompt(at + 1);
            if place == "container" && at > 0 {
                assert!(said.contains("outside the container of this chat"), "{tool}: {said}");
            } else {
                is_clean(tool, &said);
            }
        }

        // Agents on this computer can look into the chat's copy.
        for (tool, mut arguments) in [
            ("nb_files", json!({ "path": "app.yaml" })),
            ("nb_files", json!({ "path": "app.yaml", "start_line": 20 })),
            ("nb_files", json!({ "path": "keys.ts" })),
            ("nb_code", json!({ "define": "TAIL" })),
            ("nb_code", json!({ "uses": "TAIL" })),
            ("nb_changes", json!({ "path": "app.yaml" })),
            ("nb_changes", json!({ "path": "keys.ts" })),
        ] {
            arguments["thread_id"] = json!(thread);
            let ask = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": arguments } });
            let said = crate::nb_mcp::handle_mcp_message(&app.base, false, &Default::default(), ask).await.unwrap();
            is_clean(&format!("{tool} {arguments}"), &said.to_string());
        }

        let project = format!("/api/projects/{}", app.project_id);
        let listed = chat.call(Method::GET, &format!("{project}/actions?thread_id={thread}"), Value::Null, false).await.1;
        let listed: Value = serde_json::from_str(&listed).unwrap();
        let yes = json!({ "action": "show", "digest": listed["actions"][0]["digest"], "thread_id": thread });
        let (status, said) = chat.call(Method::POST, &format!("{project}/actions/run"), yes, false).await;
        assert_eq!(status, StatusCode::OK, "{place}: {said}");
        let again = json!({ "action": "show", "thread_id": thread, "wait_secs": 60 });
        let (_, said) = chat.call(Method::POST, &format!("{project}/actions/for-agent"), again, true).await;
        assert!(said.contains(r#""exit_code":3"#), "{place}: {said}");
        is_clean("an action", &said);

        if place == "ssh" {
            let asked = app.model.prompts.lock().unwrap().len();
            let (_, sent) = app.thread("send", json!({ "content": "@bugs uploads fail" })).await;
            let helper = sent["lanes"][0]["id"].as_str().unwrap().to_string();
            app.until_asked(asked + 1).await;
            let own = PathBuf::from(app.lane(&helper).worktree_path.unwrap());
            std::fs::write(own.join("more.yaml"), &key).unwrap();
            std::fs::write(own.join("more.ts"), &web).unwrap();
            app.model.say("Fixed it.\n\n```proof\ntrue\n```");
            app.until_asked(asked + 2).await;
            is_clean("what a helper changed", &app.prompt(asked + 1));
            app.model.say("Fixed it.\n\n```proof\ntest -f more.ts\n```");
            app.until_lane(&helper, "completed").await;
        }
        // Git quotes a setting that it can't use.
        let breaks = json!({ "command": "git config core.compression \"$(cat keys.ts)\"; git commit --allow-empty -m more" });
        app.model.answer(StatusCode::OK, &paid_call(0.0, Some(("run_shell", breaks))));
        app.model.say("Done.");
        chat.ask("break it").await;
        let kept: String = app.timeline().iter().map(|item| format!("{}{}\n", item.content, item.metadata_json)).collect();
        assert!(!kept.contains("NotAKey"), "{place}: {kept}");
        if place == "ssh" {
            is_clean("what Git says there", &chat.move_to(json!({ "kind": "worktree" })).await.1.to_string());
            assert!(chat.told("numeric config value"), "{kept}");
        }
    }
}

/// The regular files below a folder that hold these words.
fn files_with(folder: &std::path::Path, words: &str, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        match entry.file_type().unwrap() {
            kind if kind.is_dir() => files_with(&entry.path(), words, found),
            kind if kind.is_file() => match std::fs::read(entry.path()) {
                Ok(bytes) if String::from_utf8_lossy(&bytes).contains(words) => found.push(entry.path()),
                // Other tests work next to it, and theirs can be gone by now.
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => panic!("{}: {e}", entry.path().display()),
                _ => {}
            },
            _ => {}
        }
    }
}

#[tokio::test]
async fn links_that_a_container_leaves_for_git_lead_nowhere_here() {
    tokio::join!(leaves_links(false), leaves_links(true));
}

/// Tries everything that NB Code does with Git for a chat whose container has links in all places that Git writes to. With
/// `has_inner` also in a repository among its files, which Git here gets to see.
async fn leaves_links(has_inner: bool) {
    use reqwest::Method;
    let chat = Chat::in_container().await;
    let app = &chat.app;
    let outside = std::env::temp_dir().join(nb_core::new_id("nb-owners"));
    std::fs::create_dir(&outside).unwrap();
    let mine = outside.join("key");
    std::fs::write(&mine, "of the owner\n").unwrap();
    let names = "COMMIT_EDITMSG MERGE_MSG SQUASH_MSG FETCH_HEAD ORIG_HEAD AUTO_MERGE logs/HEAD index.lock HEAD.lock packed-refs.lock \
                 refs/x refs/heads/x info/exclude lfs/objects/aa/bb/aabb worktrees/x/COMMIT_EDITMSG worktrees/x/logs/HEAD";
    let plant = format!(
        "mkdir -p lfs/objects/aa/bb logs worktrees/x/logs info; for one in {names}; do rm -rf $one; ln -s '{}' $one; done",
        mine.display()
    );
    // Git follows them where they are its own, or this would show nothing.
    let plain = outside.join("plain");
    std::fs::create_dir(&plain).unwrap();
    git(&plain, &["init", "-q"]);
    std::os::unix::fs::symlink(&mine, plain.join(".git/COMMIT_EDITMSG")).unwrap();
    git(&plain, &["commit", "-q", "--allow-empty", "-m", "written through a link"]);
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "written through a link\n");
    std::fs::remove_dir_all(&plain).unwrap();
    std::fs::write(&mine, "of the owner\n").unwrap();

    // What Git LFS puts in the place of a big file.
    let inner =
        format!("git init -q inner; (unset GIT_DIR GIT_WORK_TREE; cd inner; echo a > a; git add a; git commit -qm a; cd .git; {plant})");
    let pointer = "printf 'version https://git-lfs.github.com/spec/v1\\noid sha256:aabb\\nsize 13\\n' > big.bin; echo '*.bin filter=lfs' > .gitattributes";
    let own = "cd \"$(git rev-parse --absolute-git-dir)\"";
    let inner = if has_inner { inner } else { "true".into() };
    let work = format!("{pointer}; git add -A; git commit -qm made; (unset GIT_DIR GIT_WORK_TREE; {inner})");
    let said = chat.ask(&format!("{work}; ({own}; {plant}; readlink COMMIT_EDITMSG)")).await;
    assert!(said.contains(&*mine.to_string_lossy()), "{said}");
    assert_eq!(chat.here.join("inner/.git/COMMIT_EDITMSG").is_symlink(), has_inner);

    let is_untouched = |after: &str| {
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "of the owner\n", "after {after}");
        let mut found = Vec::new();
        files_with(&app.workspace, "of the owner", &mut found);
        files_with(&nb_core::nb_home_dir().join("worktrees"), "of the owner", &mut found);
        assert!(found.is_empty(), "after {after}: {found:?}");
        assert!(!app.workspace.join(".git/lfs/objects/aa/bb/aabb").exists(), "after {after}");
    };
    is_untouched("the reply");
    let of = |rest: &str| format!("/api/threads/{}{rest}", app.thread_id);
    let git_of = |rest: &str| format!("/api/projects/{}/git/{rest}", app.project_id);
    let one = json!({ "provider_id": "claude", "model": "m" });
    let steps = [
        ("a checkpoint", Method::POST, of("/checkpoints"), json!({ "label": "now" })),
        ("staging", Method::POST, git_of("stage"), json!({ "thread_id": app.thread_id })),
        ("a commit", Method::POST, git_of("commit"), json!({ "message": "by hand", "thread_id": app.thread_id })),
        ("a copy of the chat", Method::POST, of("/fork"), json!({ "title": "Copy" })),
        ("a comparison", Method::POST, of("/compare"), json!({ "content": "run: true", "targets": [one.clone(), one] })),
        ("the changes", Method::GET, format!("/api/projects/{}/changes?thread_id={}", app.project_id, app.thread_id), Value::Null),
        ("a merge", Method::POST, of("/worktree/merge"), json!({ "cleanup": false, "anyway": true })),
        ("coming back", Method::PUT, of("/environment"), json!({ "environment": { "kind": "worktree" }, "anyway": true })),
        ("staging here", Method::POST, git_of("stage"), json!({ "thread_id": app.thread_id })),
        ("a commit here", Method::POST, git_of("commit"), json!({ "message": "here", "thread_id": app.thread_id })),
        ("deleting the copy", Method::POST, of("/worktree/discard?anyway=true"), json!({})),
    ];
    for (what, method, path, body) in steps {
        std::fs::write(chat.here.join("more.txt"), what).unwrap();
        let (status, told) = chat.call(method, &path, body, false).await;
        // NB Code merges no repository that lies in another one.
        let is_done = !told.contains(r#""ok":false"#) || (has_inner && what == "a merge");
        assert!(status.is_success() && is_done, "{what}: {status} {told}");
        app.until_idle().await;
        is_untouched(what);
        if what == "coming back" {
            app.model.say("Done.");
            let helper = app.helper("Look").await.unwrap();
            app.until_lane(&helper.id, "completed").await;
            // The chat replies to that a little later, which would be in the way of what comes next. The helper's receipt is no
            // reply.
            let has_replied = |app: &App| {
                let all = app.timeline();
                all.iter().skip_while(|it| !it.content.contains("“Look” has finished")).any(|it| it.role == "assistant")
            };
            app.until("the chat has replied to that", has_replied).await;
            app.until_idle().await;
            is_untouched("a helper's copy");
        }
    }
    std::fs::remove_dir_all(outside).unwrap();
}

#[tokio::test]
async fn language_servers_stay_away_from_the_files_of_a_container() {
    let chat = Chat::in_container().await;
    chat.ask("true").await;
    let ask = format!("{}/api/projects/{}/diagnostics?thread_id={}", chat.app.base, chat.app.project_id, chat.app.thread_id);
    let reply = own_client().get(&ask).send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::CONFLICT);
    assert!(reply.text().await.unwrap().contains("Language servers run on this computer and stay away from its files"));
    // What is known already is only shown.
    assert_eq!(own_client().get(format!("{ask}&known=true")).send().await.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn no_way_to_a_new_thread_leads_out_of_the_place_the_person_chose() {
    let chat = Chat::new().await;
    let app = &chat.app;
    let default = |place: Value| {
        let url = format!("{}/api/projects/{}/environments/default", app.base, app.project_id);
        own_client().put(url).json(&json!({ "environment": place })).send()
    };
    let theirs = json!({ "kind": "container", "image": "alpine", "offline": true });
    assert_eq!(default(theirs).await.unwrap().status(), StatusCode::OK);
    let place_of = |id: &str| app.state.store.get_thread(id).unwrap().unwrap().execution_env.unwrap_or_default();
    for mode in ["new", "copy"] {
        let it = json!({ "project_id": app.project_id, "title": mode, "prompt": "run: pwd", "provider_id": "claude", "model": "m", "thread_mode": mode, "schedule": { "kind": "daily", "time": "03:00" } });
        let (status, made) = chat.call(reqwest::Method::POST, "/api/automations", it, false).await;
        assert!(status.is_success(), "{made}");
        let made: Value = serde_json::from_str(&made).unwrap();
        let id = made["automation"]["id"].as_str().unwrap().to_string();
        chat.call(reqwest::Method::POST, &format!("/api/automations/{id}/run"), json!({}), false).await;
        let thread = || app.state.store.list_automations().unwrap().into_iter().find(|it| it.id == id)?.last_thread_id;
        app.until("it has a thread", |_| thread().is_some()).await;
        let place = place_of(&thread().unwrap());
        assert!(place.contains("alpine") && place.contains("offline"), "{mode}: {place}");
    }

    // The Master works in the project folder, so an agent opens none.
    for way in ["master", "master/enable"] {
        let path = format!("/api/projects/{}/{way}", app.project_id);
        let (status, why) = chat.call(reqwest::Method::POST, &path, json!({}), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{way}: {why}");
    }

    // An agent in a container gets a copy of its chat only in a container too.
    assert_eq!(chat.move_to(json!({ "kind": "container" })).await.0, StatusCode::OK);
    let fork = |id: &str| {
        let fork = own_client().post(format!("{}/api/threads/{id}/fork", app.base)).header(crate::nb_mcp::ASKER_HEADER, &app.thread_id);
        fork.json(&json!({ "title": "Copy" })).send()
    };
    let here =
        app.post(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "Here", "workspace_mode": "local" })).await.1;
    let here = here["thread"]["id"].as_str().unwrap();
    assert_eq!(default(json!({ "kind": "local" })).await.unwrap().status(), StatusCode::OK);
    let reply = fork(here).await.unwrap();
    let (status, said) = (reply.status(), reply.text().await.unwrap());
    assert!(status == StatusCode::BAD_REQUEST && said.contains("Only a person can have a chat work there"), "{status} {said}");
}

#[tokio::test]
async fn what_goes_on_by_itself_or_is_told_by_a_leader_stays_in_its_place() {
    let half = "if [ -e half.txt ]; then echo \"went on ${NB_CODE_RUN:+inside} $(pwd)\"; else echo half > half.txt; exit 75; fi";
    for is_container in [true, false] {
        let chat = if is_container { Chat::in_container().await } else { Chat::new().await };
        let folder = if is_container { chat.here.clone() } else { chat.there(&chat.on_ssh().await) };
        let (app, inside) = (&chat.app, if is_container { "inside" } else { "" });
        // `pwd` says where it really is, and on a Mac folders for temporary files are behind a link.
        let folder = folder.canonicalize().unwrap_or(folder);
        let is_in_place = |said: &str| assert!(said.contains(&format!("went on {inside} {}", folder.display())), "{said}");
        assert!(chat.ask(half).await.contains("usage limit is reached"));
        assert!(app.state.store.retry(&app.thread_id).unwrap().is_some());
        while app.said().len() < 3 {
            crate::retries::tick(&app.state, chrono::Utc::now() + chrono::TimeDelta::days(2)).await;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        app.until("it goes on", |app| app.said().last().unwrap().contains("went on")).await;
        app.until_idle().await;
        is_in_place(app.said().last().unwrap());

        // An agent that leads it has no more of this computer in it than the chat itself.
        let leader =
            app.post(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "Leads", "workspace_mode": "local" })).await;
        let leader = leader.1["thread"]["id"].as_str().unwrap().to_string();
        app.state.store.set_leader(&app.thread_id, Some(&leader)).unwrap();
        let before = app.said().len();
        let (path, told) = (format!("/api/threads/{leader}/broadcast"), json!({ "content": format!("run: {half}") }));
        let (status, said) = chat.call(reqwest::Method::POST, &path, told, true).await;
        assert!(status.is_success(), "{said}");
        app.until("it has answered", |app| app.said().len() >= before + 2).await;
        app.until_idle().await;
        is_in_place(app.said().last().unwrap());
        if is_container {
            let helper = format!("/api/projects/{}/lanes", app.project_id);
            let work =
                json!({ "parent_thread_id": app.thread_id, "title": "Look", "prompt": "Look", "role": "builder", "provider_id": "auto" });
            let (status, why) = chat.call(reqwest::Method::POST, &helper, work, true).await;
            assert!(!status.is_success() && why.contains("none for a chat in a container"), "{status} {why}");
        }
    }
}

#[tokio::test]
async fn several_models_at_the_same_job_all_stay_in_containers() {
    use reqwest::Method;
    let chat = Chat::in_container().await;
    let app = &chat.app;
    let only_here = json!({
        "id": "here-only", "display_name": "Here Only", "base_url": "", "driver": "acp_agent", "enabled": true, "is_open_weight": false,
        "provider_tier": "frontier", "home_path": "", "default_model": "m", "allowed_models": ["m"],
    });
    app.state.providers.write().unwrap().push(serde_json::from_value(only_here).unwrap());
    let one = |provider: &str| json!({ "provider_id": provider, "model": "m" });
    let is_inside = r#"[ -n "$NB_CODE_RUN" ] && echo "checked inside""#;
    let ask = json!({ "content": "run: echo \"$NB_CODE_RUN\" > where.txt", "verify_cmd": is_inside, "targets": [one("claude"), one("claude"), one("here-only")] });
    let (status, made) = chat.call(Method::POST, &format!("/api/threads/{}/compare", app.thread_id), ask, false).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let made: Value = serde_json::from_str(&made).unwrap();
    let arena = format!("/api/arenas/{}", made["arena_id"].as_str().unwrap());
    let ids: Vec<&str> = made["threads"].as_array().unwrap().iter().map(|it| it["thread_id"].as_str().unwrap()).collect();
    let [good, big, refused] = ids[..] else { panic!("{made}") };
    let thread = |id: &str| app.state.store.get_thread(id).unwrap().unwrap();
    assert!(ids.iter().all(|id| crate::environments::Environment::of(&thread(id)).is_container()));
    let look = async || serde_json::from_str::<Value>(&chat.call(Method::GET, &arena, Value::Null, false).await.1).unwrap();
    let all_are_through = async || {
        for _ in 0..400 {
            let now = look().await;
            let is_checked = |it: &Value| matches!(it["check"]["status"].as_str(), Some("passed" | "failed"));
            if now["candidates"].as_array().unwrap().iter().all(is_checked) && ids.iter().all(|id| !app.state.is_busy(id)) {
                return now["candidates"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{}", look().await);
    };
    let seen = all_are_through().await;
    for at in [0, 1] {
        assert_eq!((&seen[at]["check"]["status"], &seen[at]["files_changed"]), (&json!("passed"), &json!(["where.txt"])), "{seen}");
        assert!(seen[at]["check"]["output"].as_str().unwrap().contains("checked inside"), "{seen}");
        // It ran in there, where it can do no more than the agent. So there is nothing to agree to.
        assert!(seen[at]["check"]["asks"].is_null(), "{seen}");
    }
    assert_eq!(seen[2]["live_status"], "error");
    assert!(seen[2]["assistant_summary"].as_str().unwrap().contains("Here Only only works on this computer"), "{seen}");
    assert!(seen[2]["check"]["output"].as_str().unwrap().contains("container of this chat is not running"), "{seen}");

    // So far it is all the person's own work.
    assert!(look().await["outside"].is_null(), "{}", look().await);
    let of_a_stranger = |id: &&str| {
        let copy = thread(id).worktree_path.unwrap();
        app.state.store.mark_outside_copy_of(&app.project_id, &copy, "pull request #42 by mona").unwrap();
    };
    ids[..2].iter().for_each(of_a_stranger);

    // What a check starts ends with it, or the next one finds its port taken.
    let (_, checked) = chat
        .call(
            Method::POST,
            &format!("{arena}/run-check"),
            json!({ "verify_cmd": "sleep 600 & echo $! > server.pid", "thread_id": good }),
            false,
        )
        .await;
    assert!(checked.contains("passed"), "{checked}");
    let server = std::fs::read_to_string(PathBuf::from(thread(good).worktree_path.unwrap()).join("server.pid")).unwrap();
    let kill = |how: &str| Command::new("kill").args([how, server.trim()]).stderr(std::process::Stdio::null()).status().unwrap().success();
    // A real container has Linux in it, also on a Mac. This stand-in for one can't end them there.
    assert!(cfg!(not(target_os = "linux")) || !kill("-0"));
    kill("-9");

    let too_much =
        "run: head -c 6000000 /dev/urandom > big.bin; git add big.bin; git commit -qm big; git rm -q --cached big.bin; rm big.bin";
    chat.call(Method::POST, &format!("/api/threads/{big}/send"), json!({ "content": too_much }), false).await;
    let open = || app.state.pending_inputs.read().unwrap().get(big).map(|(open, _)| open.request_id.clone());
    app.until("it asks", |_| open().is_some()).await;
    app.state.resolve_thread_input(big, Some(&open().unwrap()), "Allow".into());
    tokio::time::sleep(Duration::from_millis(300)).await;
    all_are_through().await;
    let container = |id: &str| testing::folder().join("containers").join(format!("{}.json", crate::environments::container::name_of(id)));
    let pick = async |picked: Value| {
        loop {
            // Each reply is followed by a check.
            let (status, why) = chat.call(Method::POST, &format!("{arena}/pick"), picked.clone(), false).await;
            if !why.contains("Wait for the checks") {
                return (status, why);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    assert!(look().await["candidates"][0]["check"]["asks"].is_null(), "theirs run in there as well");
    // A yes to losing what only the container has is no yes to merging the files from there, nor the other way around.
    let into = look().await["outside"]["into"].clone();
    let (status, why) = pick(json!({ "winner_thread_id": big, "anyway": true })).await;
    assert!(status == StatusCode::CONFLICT && why.contains("needs a yes of its own"), "{status} {why}");
    let (status, why) = pick(json!({ "winner_thread_id": big, "outside_into": into })).await;
    assert!(status == StatusCode::PRECONDITION_REQUIRED && why.contains("are not here"), "{status} {why}");
    assert!(!chat.here.join("where.txt").exists());
    assert!(ids[..2].iter().all(|id| container(id).exists()) && thread(good).status == "active");

    let (status, picked) = pick(json!({ "winner_thread_id": good, "outside_into": into })).await;
    let picked: Value = serde_json::from_str(&picked).unwrap();
    assert_eq!((status, &picked["cleaned_losers"]), (StatusCode::OK, &json!([refused])), "{picked}");
    assert!(picked["left_over"][0].as_str().unwrap().contains("are not here"), "{picked}");
    assert!(chat.here.join("where.txt").exists() && !container(good).exists() && container(big).exists());
    std::fs::remove_dir_all(thread(big).worktree_path.unwrap()).unwrap();
}

#[tokio::test]
async fn a_yes_after_a_container_failed_or_was_stopped_counts() {
    let chat = Chat::set_up_with(json!({ "image": "alpine", "postCreateCommand": "exit 1" })).await;
    let agree = format!("/api/projects/{}/environments/devcontainer/agree", chat.app.project_id);
    let config = |setup: &str| {
        let config = json!({ "image": "alpine", "postCreateCommand": setup });
        std::fs::write(chat.here.join(".devcontainer/devcontainer.json"), config.to_string()).unwrap();
    };
    let is_agreed_after = async || {
        assert!(chat.ask("true").await.contains("needs your approval"));
        let yes = json!({ "digest": chat.status().await["asks"]["digest"], "thread_id": chat.app.thread_id });
        let (status, why) = chat.app.post(&agree, yes).await;
        assert_eq!(status, StatusCode::OK, "{why}");
        let said = chat.ask("true").await;
        assert_eq!(chat.status().await["status"], "running", "{said}");
    };
    assert!(chat.ask("true").await.contains("failed in its container"));
    config("true");
    is_agreed_after().await;

    // One that runs is stopped first when other settings are chosen.
    config("echo again");
    let offline = crate::environments::Environment::Container { image: None, offline: true };
    offline.save(&chat.app.state, &chat.app.thread_id).unwrap();
    is_agreed_after().await;
}

#[tokio::test]
async fn a_yes_to_a_folder_ends_when_a_repository_comes_into_it() {
    let outside = std::env::temp_dir().join(nb_core::new_id("nb-shared")).join("data");
    std::fs::create_dir_all(&outside).unwrap();
    let outside = outside.canonicalize().unwrap();
    let mount = |how: &str| json!({ "image": "alpine", "mounts": [format!("source={},target=/data,type=bind{how}", outside.display())] });
    let chat = Chat::set_up_with(mount("")).await;
    assert_eq!(chat.ask("echo ran").await.lines().last(), Some("0 before. ran"));
    let agree = format!("/api/projects/{}/environments/devcontainer/agree", chat.app.project_id);
    let yes = async |digest: &Value| chat.app.post(&agree, json!({ "digest": digest, "thread_id": chat.app.thread_id })).await;
    let page = async || {
        let path = format!("/api/projects/{}/environments?thread_id={}", chat.app.project_id, chat.app.thread_id);
        serde_json::from_str::<Value>(&chat.call(reqwest::Method::GET, &path, Value::Null, false).await.1).unwrap()["devcontainer"].clone()
    };
    let started_with = || std::fs::read_to_string(chat.container()).unwrap();
    let before = started_with();

    let theirs = outside.join("theirs");
    std::fs::create_dir(&theirs).unwrap();
    git(&theirs, &["init", "-q"]);
    let why = format!("the Git repository `{}` is in it. Add `readonly`", theirs.display());
    // One that runs is stopped, and then doesn't start again.
    assert_eq!(chat.status().await["status"], "running");
    for _ in 0..2 {
        let said = chat.ask("touch /data/theirs/.git/hooks/pre-commit; touch ran.txt").await;
        assert!(said.contains(&why), "{said}");
        assert!(started_with().contains("\"runs\": false") && !chat.is_open());
    }
    assert!(page().await["error"].as_str().unwrap().contains(&why), "{}", page().await);
    assert!(yes(&json!("0000")).await.1.to_string().contains(&why));
    assert!(started_with().contains("\"runs\": false") && !chat.here.join("ran.txt").exists());

    // What the container has decides, and not what the file leads to now.
    let file = chat.here.join(".devcontainer/devcontainer.json");
    let link = chat.here.join("data");
    let linked = json!({ "image": "alpine", "mounts": ["source=${localWorkspaceFolder}/data,target=/data,type=bind"] }).to_string();
    std::fs::write(&file, &linked).unwrap();
    std::fs::remove_dir_all(&theirs).unwrap();
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    assert!(chat.ask("true").await.contains("needs your approval"));
    assert_eq!(yes(&chat.status().await["asks"]["digest"]).await.0, StatusCode::OK);
    chat.ask("true").await;
    let before_link = started_with();
    assert!(before_link != before && before_link.contains("\"runs\": true"));
    assert_eq!(chat.stop_it().await, StatusCode::OK);
    git(&outside, &["init", "-q", "theirs"]);
    std::fs::remove_file(&link).unwrap();
    std::fs::create_dir(&link).unwrap();
    assert!(chat.ask("true").await.contains("needs your approval"), "it needs a container without that folder");
    assert!(!started_with().contains("\"runs\": true"));

    // Only to read, it goes on after a yes.
    std::fs::write(&file, mount(",readonly").to_string()).unwrap();
    assert!(chat.ask("true").await.contains("needs your approval"));
    let asks = chat.status().await["asks"].clone();
    assert_eq!(asks["wants"][1], format!("Read {} on this computer", outside.canonicalize().unwrap().display()));
    assert_eq!(yes(&asks["digest"]).await.0, StatusCode::OK);
    chat.ask("echo it runs > ran.txt").await;
    assert!(chat.here.join("ran.txt").exists());
    std::fs::remove_dir_all(outside.parent().unwrap()).unwrap();
}

/// Saves a picture and says where it is.
fn picture(path: &std::path::Path) -> String {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"\x89PNG\r\n\x1a\n and what else is in it").unwrap();
    format!("Go on ({})", path.display())
}

#[tokio::test]
async fn a_message_in_a_container_loads_only_what_was_sent_to_it() {
    let chat = Chat::in_container().await;
    let app = &chat.app;
    app.state.store.update_thread(&app.thread_id, None, None, Some("scripted"), Some("m"), None, None).unwrap();
    let loads = async |text: &str| {
        app.model.say("Done.");
        app.thread("send", json!({ "content": text })).await;
        app.until_idle().await;
        app.model.conversation.lock().unwrap().contains("data:image/png")
    };
    // Another agent can have written it.
    let attachments = nb_core::nb_home_dir().join("attachments");
    assert!(!loads(&picture(&app.workspace.join("own.png"))).await);
    assert!(!loads(&picture(&attachments.join("../own.png"))).await);
    assert!(loads(&picture(&attachments.join(format!("{}.png", app.thread_id)))).await);
}

#[tokio::test]
async fn what_an_agent_writes_loads_no_file_of_this_computer() {
    for in_container in [false, true] {
        let chat = if in_container { Chat::in_container().await } else { Chat::new().await };
        let app = &chat.app;
        app.state.store.update_thread(&app.thread_id, None, None, Some("scripted"), Some("m"), None, None).unwrap();
        let own = picture(&app.workspace.join("own.png"));
        let sent = picture(&nb_core::nb_home_dir().join("attachments").join(format!("{}.png", app.thread_id)));
        let has_picture = || app.model.conversation.lock().unwrap().contains("data:image/png");
        let answers = async |options: Vec<&str>, answer: &str| {
            let asks = json!({ "question": "How?", "options": options });
            app.model.answer(StatusCode::OK, &paid_call(0.0, Some(("ask_user", asks))));
            app.thread("send", json!({ "content": "go" })).await;
            let asked = || app.state.get_active_run(&app.thread_id).and_then(|run| run.pending_input);
            app.until("it asks", |_| asked().is_some()).await;
            app.model.say("Done.");
            let reply = json!({ "answer": answer, "request_id": asked().unwrap().request_id });
            assert_eq!(app.thread("input", reply).await.0, StatusCode::OK);
            app.until_idle().await;
            has_picture()
        };
        // An option is in the words of the agent, also in every later message.
        assert!(!answers(vec![&own, "Stop"], &own).await);
        assert!(!answers(vec![&sent, "Stop"], &sent).await);
        assert!(app.said().iter().any(|said| said.starts_with("Go on (")), "{:?}", app.said());
        // What the person types isn't, but a container only gets what was sent to it.
        assert_eq!(answers(vec!["Go on", "Stop"], &own).await, !in_container);
        assert!(answers(vec!["Go on", "Stop"], &sent).await);
    }
}

#[tokio::test]
async fn an_agent_opens_chats_only_on_the_computers_its_owner_named() {
    let chat = Chat::new().await;
    let studio = crate::environments::ssh::Way { host: "studio".into(), ..Default::default() };
    let silent = crate::environments::ssh::Way { host: "silent".into(), ..Default::default() };
    let calm = r#"echo '{ "cores": 8, "cpu_percent": 5, "memory_gb": 32, "memory_free_gb": 20.0 }'"#;
    // The first call makes their home folders. Then they say themselves how busy they are, whatever else runs beside this test.
    for (way, says) in [(studio, calm), (silent, "sleep 60")] {
        nb_core::running::output(&mut way.asking("").unwrap(), std::time::Duration::from_secs(30)).await.unwrap();
        let program = crate::environments::testing::folder().join("hosts").join(&way.host).join("home").join("bin/nb-load");
        std::fs::write(&program, format!("#!/bin/sh\n{says}\n")).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let path = format!("/api/projects/{}/threads", chat.app.project_id);
    let open = async |place: Value| {
        let (status, said) = chat.call(reqwest::Method::POST, &path, json!({ "title": "There", "environment": place }), true).await;
        let made: Value = serde_json::from_str(&said).unwrap_or_default();
        (status, made["thread"]["execution_env"].as_str().unwrap_or(&said).to_string())
    };
    for host in ["studio", "auto"] {
        let (status, place) = open(json!({ "kind": "ssh", "host": host })).await;
        assert!(status.is_success() && place.contains("studio"), "{host}: {status} {place}");
    }
    for place in [
        json!({ "kind": "ssh", "host": "elsewhere" }),
        json!({ "kind": "ssh", "host": "studio", "port": 2222 }),
        json!({ "kind": "ssh", "host": "studio", "folder": "/srv" }),
    ] {
        let (status, why) = open(place.clone()).await;
        assert!(status == StatusCode::FORBIDDEN && why.contains("Only a person"), "{place}: {status} {why}");
    }
    // One that never answers holds nobody up.
    let asked = std::time::Instant::now();
    let load = own_client().get(format!("{}/api/computers/load", chat.app.base)).send().await.unwrap().json::<Value>().await.unwrap();
    assert!(asked.elapsed() < std::time::Duration::from_secs(1), "{:?}", asked.elapsed());
    assert!(load[2]["ssh_host"] == "silent" && load[2]["has_room"] == false && load[2]["error"].is_string(), "{load}");
    assert!(load[0]["ssh_host"].is_null() && load[1]["ssh_host"] == "studio" && load[1]["cpu_percent"] == 5, "{load}");
    assert_eq!((&load[1]["has_room"], &load[1]["agents_at_most"]), (&json!(true), &json!(2)), "{load}");

    // Both work here, and only `claude` is installed there.
    let _codex = Agent::install(&chat.app, "codex", "codex_cli", "");
    for (agent, fine) in [("claude", true), ("codex", false)] {
        let asked = json!({ "title": "There", "environment": { "kind": "ssh", "host": "studio" }, "provider_id": agent });
        let (status, said) = chat.call(reqwest::Method::POST, &path, asked, true).await;
        assert_eq!((status.is_success(), said.contains("Codex isn't installed on studio")), (fine, !fine), "{agent}: {status} {said}");
    }

    // Where the owner chose a container for the project, agents stay in one.
    let kept = json!({ "environment": { "kind": "container" } });
    let default = format!("/api/projects/{}/environments/default", chat.app.project_id);
    let status = own_client().put(format!("{}{default}", chat.app.base)).json(&kept).send().await.unwrap().status();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open(json!({ "kind": "ssh", "host": "studio" })).await.0, StatusCode::FORBIDDEN);
}
