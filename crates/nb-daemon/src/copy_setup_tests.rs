//! A separate copy from the moment it's made until it's gone, with real commands and real Git.
use super::*;
use crate::new_threads::Opener;
use crate::project_actions::{Place, agree, agreed};
use nb_core::RunStatus;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

struct Copy {
    app: App,
    folder: PathBuf,
}

impl Copy {
    /// Makes a copy of a project with this `nb.json`, whose owner agreed to the actions named.
    async fn new(nb_json: Value, agree_to: &[&str], from_outside: bool) -> Self {
        let app = app().await;
        std::fs::write(app.workspace.join("nb.json"), nb_json.to_string()).unwrap();
        let worktrees = app.repository().await;
        std::fs::write(app.workspace.join(".gitignore"), "worktrees\n.env\nsecret\n").unwrap();
        app.git(&["commit", "-am", "ignore"]).await;
        for (file, text) in [(".env", "KEY=1"), ("notes.txt", "not in Git yet")] {
            std::fs::write(app.workspace.join(file), text).unwrap();
        }
        let root = app.workspace.clone();
        let made = crate::thread_worktrees::create_thread_worktree(&root, &app.thread_id, "T", None);
        let made = with_test_worktrees_root(worktrees, made).await.unwrap();
        let store = &app.state.store;
        let thread = store.set_thread_worktree(&app.thread_id, Some(&made.worktree_path), Some(&made.branch), Some("main"));
        let thread = thread.unwrap().unwrap();
        let copy = Self { folder: made.worktree_path.into(), app };
        for id in agree_to {
            let action = copy.place().file().action(id).unwrap().clone();
            agree(&copy.app.state, &copy.place(), &action).unwrap();
        }
        if from_outside {
            copy.app.state.store.mark_outside_copy(&copy.app.project_id, &copy.folder.to_string_lossy()).unwrap();
        }
        crate::copy_setup::prepare(&copy.app.state, &thread).await;
        copy
    }

    fn place(&self) -> Place {
        Place::of(&self.app.state, &self.app.project_id, Some(&self.app.thread_id)).unwrap()
    }

    fn status(&self, action: &str) -> Option<RunStatus> {
        crate::project_actions::last_run(&self.app.state, &self.place(), action).map(|run| run.status)
    }

    /// Sends a message, answers it, and returns what the model was asked.
    async fn turn(&self, text: &str) -> String {
        let before = self.asked();
        self.app.thread("send", json!({ "content": text })).await;
        self.app.until_asked(before + 1).await;
        self.app.model.say("fine");
        self.app.until_idle().await;
        self.app.model.prompts.lock().unwrap().last().unwrap().clone()
    }

    fn asked(&self) -> usize {
        self.app.model.prompts.lock().unwrap().len()
    }

    fn question(&self) -> Option<String> {
        Some(self.app.state.get_active_run(&self.app.thread_id)?.pending_input?.question)
    }

    async fn until_question(&self) -> String {
        self.app.until("the person is asked", |_| self.question().is_some()).await;
        self.question().unwrap()
    }

    fn notes(&self) -> Vec<(String, Value)> {
        let notes = self.app.timeline().into_iter().filter(|line| line.role == "epoch_divider");
        notes.map(|line| (line.content, serde_json::from_str(&line.metadata_json).unwrap())).collect()
    }
}

#[tokio::test]
async fn the_agent_waits_until_its_copy_is_ready() {
    let file = json!({
        "copy": [".env", "notes.txt", "missing.pem"],
        "actions": { "setup": "until [ -e go ]; do sleep 0.02; done; cat .env > made.txt" },
    });
    let copy = Copy::new(file, &["setup"], false).await;
    let app = &copy.app;
    assert_eq!(std::fs::read_to_string(copy.folder.join(".env")).unwrap(), "KEY=1");
    assert!(!copy.folder.join("notes.txt").exists(), "it would end up in the thread's commit");
    let (note, details) = copy.notes().remove(0);
    assert!(note.starts_with("Setup of this copy: until"), "{note}");
    assert_eq!(details["copied"], json!([".env"]));
    let left_out: Vec<&str> = details["left_out"].as_array().unwrap().iter().filter_map(|file| file[0].as_str()).collect();
    assert_eq!(left_out, ["missing.pem", "notes.txt"]);

    app.thread("send", json!({ "content": "one" })).await;
    let activity = |a: &App| a.state.live_threads.read().unwrap()[&a.thread_id].1 == "Setting up this copy…";
    app.until("it says what it waits for", activity).await;
    assert_eq!(copy.asked(), 0);
    std::fs::write(copy.folder.join("go"), "").unwrap();
    app.until_asked(1).await;
    assert_eq!(std::fs::read_to_string(copy.folder.join("made.txt")).unwrap(), "KEY=1");
    app.model.say("fine");
    app.until_idle().await;
    assert!(app.model.prompts.lock().unwrap()[0].contains("finished without a problem"));
    // It's told once.
    assert!(!copy.turn("two").await.contains("set up"));
}

#[tokio::test]
async fn a_setup_nobody_agreed_to_is_asked_for_first() {
    let file = json!({ "actions": { "setup": "echo ready > made.txt", "cleanup": "echo bye" } });
    let copy = Copy::new(file.clone(), &[], false).await;
    assert_eq!(copy.status("setup"), Some(RunStatus::Waiting));
    copy.app.thread("send", json!({ "content": "one" })).await;
    let question = copy.until_question().await;
    assert!(
        question.contains("may NB Code run this command:\n\necho ready > made.txt\n\nand before the copy is removed\necho bye"),
        "{question}"
    );
    assert!(!copy.folder.join("made.txt").exists());
    copy.app.thread("input", json!({ "answer": "Run it" })).await;
    copy.app.until_asked(1).await;
    assert!(copy.folder.join("made.txt").exists());
    assert!(copy.place().file().actions.iter().all(|action| agreed(&copy.app.state, &copy.place(), action)));

    // Going on without it is an answer too, and the agent hears about it.
    let copy = Copy::new(file.clone(), &[], false).await;
    copy.app.thread("send", json!({ "content": "one" })).await;
    copy.until_question().await;
    copy.app.thread("input", json!({ "answer": "Go on without it" })).await;
    copy.app.until_asked(1).await;
    assert!(copy.app.model.prompts.lock().unwrap()[0].contains("chose not to run `echo ready > made.txt`"));
    assert_eq!((copy.status("setup"), copy.folder.join("made.txt").exists()), (Some(RunStatus::Skipped), false));

    // Running it from the list of actions answers the question as well.
    let copy = Copy::new(file, &["cleanup"], false).await;
    copy.app.thread("send", json!({ "content": "one" })).await;
    copy.until_question().await;
    let setup = copy.place().file().action("setup").unwrap().clone();
    let run = json!({ "thread_id": copy.app.thread_id, "action": "setup", "digest": setup.digest() });
    let (status, body) = copy.app.post(&format!("/api/projects/{}/actions/run", copy.app.project_id), run).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    copy.app.until_asked(1).await;
    assert_eq!(copy.question(), None);
}

#[tokio::test]
async fn a_failed_setup_is_shown_to_the_agent_and_a_cut_off_one_runs_again() {
    let file = json!({ "actions": { "setup": "echo run >> runs.txt; [ -e runs.ok ] || sleep 30; echo No such package; exit 3" } });
    let copy = Copy::new(file, &["setup"], false).await;
    let runs = || std::fs::read_to_string(copy.folder.join("runs.txt")).unwrap_or_default().lines().count();
    copy.app.until("it runs", |_| runs() == 1).await;
    // NB Code quits in the middle.
    crate::project_actions::end_all(&copy.app.state).await;
    assert_eq!(copy.status("setup"), Some(RunStatus::Waiting));
    std::fs::write(copy.folder.join("runs.ok"), "").unwrap();
    let told = copy.turn("one").await;
    assert!(told.contains("failed with code 3") && told.contains("No such package"), "{told}");
    assert_eq!((runs(), copy.status("setup")), (2, Some(RunStatus::Failed)));
}

#[tokio::test]
async fn files_from_outside_ask_again_even_for_an_agreed_command() {
    let copy = Copy::new(json!({ "actions": { "setup": "echo ready > made.txt" } }), &["setup"], true).await;
    copy.app.thread("send", json!({ "content": "one" })).await;
    let question = copy.until_question().await;
    assert!(question.starts_with("The files here didn't all come from you, and they can change what this does."), "{question}");
    assert!(!copy.folder.join("made.txt").exists());
    copy.app.thread("input", json!({ "answer": "Run it" })).await;
    copy.app.until_asked(1).await;
    assert!(copy.folder.join("made.txt").exists());
}

#[tokio::test]
async fn files_from_outside_stay_so_when_their_copy_comes_back() {
    let copy = Copy::new(json!({ "actions": { "setup": "echo ready > made.txt" } }), &["setup"], true).await;
    let allowed = || agreed(&copy.app.state, &copy.place(), copy.place().file().action("setup").unwrap());
    let thread = || copy.app.state.store.get_thread(&copy.app.thread_id).unwrap().unwrap();
    crate::copy_setup::prepare(&copy.app.state, &thread()).await;
    assert!(!allowed(), "nobody has allowed it yet");
    agree(&copy.app.state, &copy.place(), copy.place().file().action("setup").unwrap()).unwrap();
    crate::copy_setup::prepare(&copy.app.state, &thread()).await;
    assert!(allowed());
}

#[tokio::test]
async fn an_idle_copy_is_tidied_up_before_the_rule_removes_it() {
    let copy = Copy::new(json!({ "actions": { "cleanup": "echo gone >> \"$NB_PROJECT_ROOT/cleaned.txt\"" } }), &["cleanup"], false).await;
    let state = &copy.app.state;
    crate::organize::organize(state, &copy.app.thread_id, &nb_core::organize::Organize::Settle).unwrap();
    std::fs::write(copy.folder.join("page.txt"), "new").unwrap();
    assert!(crate::thread_rules::tidy_folders(state, chrono::TimeDelta::zero()).await.unwrap().is_empty());
    assert!(!copy.app.workspace.join("cleaned.txt").exists(), "a copy that stays is left alone");

    std::fs::remove_file(copy.folder.join("page.txt")).unwrap();
    assert_eq!(crate::thread_rules::tidy_folders(state, chrono::TimeDelta::zero()).await.unwrap().len(), 1);
    assert!(!copy.folder.exists());
    assert_eq!(std::fs::read_to_string(copy.app.workspace.join("cleaned.txt")).unwrap(), "gone\n");
}

#[tokio::test]
async fn an_idle_copy_goes_with_the_files_it_was_given_and_gets_them_again() {
    let copy = Copy::new(json!({ "copy": [".env", "secret"] }), &[], false).await;
    let state = &copy.app.state;
    let tidied = async || crate::thread_rules::tidy_folders(state, chrono::TimeDelta::zero()).await.unwrap().len();
    crate::organize::organize(state, &copy.app.thread_id, &nb_core::organize::Organize::Settle).unwrap();
    assert!(copy.folder.join(".env").is_file());
    std::fs::write(copy.folder.join(".env"), "KEY=2").unwrap();
    assert_eq!(tidied().await, 0, "changed here, so it is nowhere else");
    std::fs::write(copy.folder.join(".env"), "KEY=1").unwrap();
    std::fs::write(copy.folder.join("secret"), "only here").unwrap();
    assert_eq!(tidied().await, 0, "the project doesn't have this one");
    std::fs::remove_file(copy.folder.join("secret")).unwrap();
    assert_eq!(tidied().await, 1);
    assert!(!copy.folder.exists());

    copy.turn("Go on").await;
    assert_eq!(std::fs::read_to_string(copy.folder.join(".env")).unwrap(), "KEY=1");
}

#[tokio::test]
async fn a_copy_is_tidied_up_before_it_goes() {
    let file = json!({ "actions": { "cleanup": "echo gone >> \"$NB_PROJECT_ROOT/cleaned.txt\"; exit 1", "run": "sleep 300" } });
    for (route, body) in [("worktree/merge", json!({ "cleanup": true })), ("worktree/discard", json!({}))] {
        let copy = Copy::new(file.clone(), &["cleanup", "run"], false).await;
        let server = crate::project_actions::start(&copy.app.state, &copy.place(), "run", nb_core::SandboxMode::Off).await.unwrap();
        std::fs::write(copy.folder.join("page.txt"), "new").unwrap();
        let (status, answer) = copy.app.thread(route, body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(!copy.folder.exists(), "a cleanup that fails doesn't keep the copy: {answer}");
        assert_eq!(std::fs::read_to_string(copy.app.workspace.join("cleaned.txt")).unwrap(), "gone\n");
        assert_eq!(copy.app.state.store.get_action_run(&server.id).unwrap().unwrap().status, RunStatus::Stopped);
        assert!(copy.notes().iter().any(|(note, _)| note.starts_with("Cleanup of this copy: echo gone")), "{:?}", copy.notes());
    }
    let copy = Copy::new(file, &[], false).await;
    copy.app.thread("worktree/discard", json!({})).await;
    assert!(!copy.folder.exists() && !copy.app.workspace.join("cleaned.txt").exists());
    assert!(copy.notes()[0].0.contains("you haven't agreed to echo gone"), "{:?}", copy.notes());
}

#[tokio::test]
async fn a_copy_without_a_setup_makes_nobody_wait() {
    let copy = Copy::new(json!({ "actions": { "run": "sleep 300" } }), &[], false).await;
    assert_eq!(copy.turn("one").await, "one");
    assert!(copy.notes().is_empty());
}

#[tokio::test]
async fn a_helpers_copy_is_set_up_too() {
    let app = app().await;
    let nb_json = json!({ "actions": { "setup": "echo ready > made.txt" } }).to_string();
    std::fs::write(app.workspace.join("nb.json"), &nb_json).unwrap();
    let worktrees = app.repository().await;
    std::fs::write(app.workspace.join(".gitignore"), "worktrees\nmade.txt\n").unwrap();
    app.git(&["commit", "-am", "ignore"]).await;
    with_test_worktrees_root(worktrees, async {
        let lane = app.helper("Add a page").await.unwrap();
        app.until_asked(1).await;
        assert!(app.model.prompts.lock().unwrap()[0].contains("its owner hasn't agreed to `echo ready > made.txt`"));
        assert!(!PathBuf::from(lane.worktree_path.unwrap()).join("made.txt").exists());

        let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
        let root = PathBuf::from(&project.workspace_root);
        let place = Place { project, root, thread_id: None };
        agree(&app.state, &place, place.file().action("setup").unwrap()).unwrap();
        let lane = app.helper("Add another").await.unwrap();
        app.until_asked(2).await;
        assert!(PathBuf::from(lane.worktree_path.unwrap()).join("made.txt").exists());
        assert!(app.model.prompts.lock().unwrap()[1].contains("finished without a problem"));
    })
    .await;
}

#[tokio::test]
async fn an_agent_runs_what_the_person_agreed_to_and_asks_about_the_rest() {
    let copy = Copy::new(json!({ "actions": { "test": "echo 12 passed; exit 1", "deploy": "touch deployed" } }), &["test"], false).await;
    let app = &copy.app;
    let path = format!("/api/projects/{}/actions/for-agent", app.project_id);
    let ask = |action: &str| json!({ "thread_id": app.thread_id, "action": action, "wait_secs": 20 });
    let (_, tested) = app.post(&path, ask("test")).await;
    assert_eq!(
        (&tested["status"], &tested["exit_code"], &tested["output"]),
        (&json!("failed"), &json!(1), &json!("12 passed")),
        "{tested}"
    );

    let open = || app.state.pending_inputs.read().unwrap().get(&app.thread_id).map(|(prompt, _)| prompt.question.clone());
    let answered = |answer: &'static str| async move {
        app.until("the person is asked", |_| open().is_some()).await;
        assert_eq!(open().unwrap(), "The agent wants to run this command:\n\ntouch deployed");
        app.thread("input", json!({ "answer": answer })).await;
    };
    let ((status, refused), ()) = tokio::join!(app.post(&path, ask("deploy")), answered("Not today"));
    assert_eq!((status, &refused["error"]), (StatusCode::CONFLICT, &json!("It didn't run. The person said: Not today")));
    assert!(!copy.folder.join("deployed").exists());
    let ((_, done), ()) = tokio::join!(app.post(&path, ask("deploy")), answered("Run it"));
    assert_eq!(done["status"], "ok", "{done}");
    assert!(copy.folder.join("deployed").exists());

    // Nobody is there to ask.
    std::fs::write(app.workspace.join("nb.json"), json!({ "actions": { "deploy": "touch again" } }).to_string()).unwrap();
    let (status, _) = app.post(&path, json!({ "action": "deploy" })).await;
    assert_eq!((status, app.workspace.join("again").exists()), (StatusCode::CONFLICT, false));
    let (_, unknown) = app.post(&path, ask("lint")).await;
    assert_eq!(unknown["error"], "There is no action called `lint` here. There is: deploy, test.");
}

#[tokio::test]
async fn an_agreed_command_asks_again_in_a_copy_with_someone_elses_files() {
    let file = json!({ "actions": { "setup": "echo ready > made.txt", "test": "echo ran >> tested.txt" } });
    let copy = Copy::new(file, &["setup", "test"], true).await;
    let app = &copy.app;
    let path = format!("/api/projects/{}/actions/for-agent", app.project_id);
    let ask = json!({ "thread_id": app.thread_id, "action": "test", "wait_secs": 20 });
    let open = || app.state.pending_inputs.read().unwrap().get(&app.thread_id).map(|(prompt, _)| prompt.question.clone());
    let answered = async {
        app.until("the person is asked", |_| open().is_some()).await;
        assert!(open().unwrap().contains("The files here didn't all come from you, and they can change what this does."), "{:?}", open());
        assert!(!copy.folder.join("tested.txt").exists());
        app.thread("input", json!({ "answer": "Run it" })).await;
    };
    let ((_, done), ()) = tokio::join!(app.post(&path, ask.clone()), answered);
    assert_eq!(done["status"], "ok", "{done}");
    // The yes holds for this copy.
    let (_, again) = app.post(&path, ask).await;
    assert_eq!(again["status"], "ok", "{again}");
    let listed: Value = own_client()
        .get(format!("{}/api/projects/{}/actions?thread_id={}", app.base, app.project_id, app.thread_id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!((&listed["actions"][0]["agreed"], &listed["actions"][1]["agreed"]), (&json!(false), &json!(true)), "{listed}");

    // A branch of the thread has the same files.
    let person = Opener::PERSON;
    let forked = with_test_worktrees_root(
        app.workspace.join("worktrees"),
        crate::branching::fork(&app.state, &person, &app.thread_id, None, None, false),
    );
    let (thread, _) = forked.await.unwrap();
    let place = Place::of(&app.state, &app.project_id, Some(&thread.id)).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(crate::project_actions::last_run(&app.state, &place, "setup").unwrap().status, RunStatus::Waiting);
    assert!(!place.root.join("made.txt").exists());
}

#[tokio::test]
async fn someone_elses_files_dont_say_which_secrets_come_along() {
    let copy = Copy::new(json!({ "copy": [".env"] }), &[], true).await;
    assert!(copy.folder.join(".env").exists());
    std::fs::write(copy.app.workspace.join("secret"), "KEY=2").unwrap();
    std::fs::write(copy.folder.join("nb.json"), json!({ "copy": [".env", "secret"] }).to_string()).unwrap();
    let thread = copy.app.state.store.get_thread(&copy.app.thread_id).unwrap().unwrap();
    crate::copy_setup::prepare(&copy.app.state, &thread).await;
    assert!(!copy.folder.join("secret").exists());
}

#[tokio::test]
async fn the_pull_request_of_a_fork_makes_a_copy_from_outside() {
    let (app, gh) = (app().await, crate::github::tests::Fake::new());
    let worktrees = app.repository().await;
    app.git(&["remote", "add", "origin", "https://github.com/o/r.git"]).await;
    let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
    for of_fork in [true, false] {
        gh.answers("PullRequest", &crate::github::tests::answer(|pull| pull["isCrossRepository"] = json!(of_fork)));
        let made = crate::github::TEST_GH.scope(gh.gh.clone(), async {
            let pull = crate::pull_requests::read(&app.state, "https://github.com/o/r/pull/42", Duration::ZERO).await.unwrap();
            crate::pull_requests::new_thread(&app.state, &Opener::PERSON, &project, "Theirs", Some(("main", &pull))).await.unwrap()
        });
        let thread = with_test_worktrees_root(worktrees.clone(), made).await;
        let place = Place::of(&app.state, &app.project_id, Some(&thread.id)).unwrap();
        assert_eq!(place.from_outside(&app.state), of_fork);
    }
}

/// What an agent put in the place of a folder doesn't decide what is copied, nor where to.
#[cfg(unix)]
#[test]
fn files_come_along_without_following_links() {
    let around = std::env::temp_dir().join(nb_core::new_id("nb-bring-links"));
    for folder in ["project", "copy", "keys"] {
        std::fs::create_dir_all(around.join(folder)).unwrap();
    }
    std::fs::write(around.join("keys/id"), "KEY-7781").unwrap();
    std::os::unix::fs::symlink(around.join("keys"), around.join("project/conf")).unwrap();
    crate::orchestrator::tests::sandboxed_agent_in(&around.join("project"));
    let bring = |file: &str| crate::copy_setup::copy_file(&around.join("project"), &around.join("copy"), Path::new(file));
    assert!(bring("conf/id").is_err() && !around.join("copy/conf/id").exists());
    std::fs::write(around.join("project/.env"), "KEY=1").unwrap();
    std::os::unix::fs::symlink(around.join("keys/new"), around.join("copy/.env")).unwrap();
    assert!(bring(".env").is_err() && !around.join("keys/new").exists());
    std::fs::remove_file(around.join("copy/.env")).unwrap();
    bring(".env").unwrap();
    assert_eq!(std::fs::read_to_string(around.join("copy/.env")).unwrap(), "KEY=1");
    std::fs::remove_dir_all(around).unwrap();
}

#[tokio::test]
async fn work_on_a_merge_request_starts_from_its_commits() {
    use crate::code_host::gitlab::tests::{of_eves_fork, pull_with, without_its_fork};
    const HOST: &str = "https://gitlab.example.test";
    let ways = [
        (pull_with(|_| {}).await, Some("group/sub/repo")),
        (pull_with(of_eves_fork).await, Some("eve/repo")),
        (pull_with(without_its_fork).await, None),
    ];
    for (pull, pushes_to) in ways {
        let app = app().await;
        let worktrees = app.repository().await;
        let (there, address) = (worktrees.join("there.git").display().to_string(), format!("{HOST}/group/sub/repo.git"));
        app.git(&["init", "--bare", &there]).await;
        app.git(&["checkout", "-b", "theirs"]).await;
        app.git(&["commit", "--allow-empty", "-m", "Theirs"]).await;
        app.git(&["push", &there, "HEAD:refs/merge-requests/42/head"]).await;
        app.git(&["checkout", "main"]).await;
        app.git(&["branch", "-D", "theirs"]).await;
        // The person's own fork is `origin`, so the address of the project itself is worked out from that.
        app.git(&["remote", "add", "origin", &format!("{HOST}/ada/repo.git")]).await;
        app.git(&["config", &format!("url.{there}.insteadOf"), &address]).await;
        let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
        let person = Opener::PERSON;
        let press = || {
            // Each time, because what the page has shown only counts for ten seconds.
            crate::pull_requests::tests::was_read(&pull);
            let made = crate::pull_requests::thread_for_pull(&app.state, &person, &project, &pull.url);
            with_test_worktrees_root(worktrees.clone(), made)
        };
        let thread = press().await.unwrap_or_else(|problem| panic!("{pushes_to:?}: {problem}"));
        let folder = PathBuf::from(thread.worktree_path.as_ref().unwrap());
        let git = async |args: &[&str]| crate::code_host::git(&folder, args).await.unwrap_or_default();
        assert_eq!(git(&["log", "-1", "--format=%s"]).await, "Theirs");
        let branch = git(&["branch", "--show-current"]).await;
        assert_eq!(thread.branch.as_deref(), Some(branch.as_str()));
        let remote = git(&["config", &format!("branch.{branch}.remote")]).await;
        // Under the stranger's name and without its place, a push would go to a branch of that name in the person's own project.
        assert_eq!(
            (branch == "fix", remote),
            (pushes_to.is_some(), pushes_to.map_or_else(String::new, |repo| format!("{HOST}/{repo}.git")))
        );
        let place = Place::of(&app.state, &app.project_id, Some(&thread.id)).unwrap();
        assert_eq!(place.from_outside(&app.state), pull.from_fork, "{pushes_to:?}");
        assert_eq!(press().await.unwrap().id, thread.id, "one chat for each merge request");
    }
}

// On Windows no chat works in a container: `environments::NOT_HERE`.
#[cfg(unix)]
#[tokio::test]
async fn a_strangers_merge_request_in_a_container_stays_one() {
    let mut app = app().await;
    let worktrees = app.repository().await;
    // GitLab, as far as Git sees it. It keeps the commits of a merge request, also without the fork they came from.
    let gitlab = app.workspace.join("worktrees.git");
    app.git(&["clone", "-q", "--bare", ".", &gitlab.to_string_lossy()]).await;
    app.git(&["commit", "-q", "--allow-empty", "-m", "of a stranger"]).await;
    app.git(&["push", "-q", &gitlab.to_string_lossy(), "HEAD:refs/merge-requests/42/head"]).await;
    app.git(&["reset", "-q", "--hard", "HEAD~"]).await;
    app.git(&["remote", "add", "origin", "ssh://gitlab.example.test/group/sub/repo.git"]).await;
    app.git(&["config", "ssh.variant", "ssh"]).await;
    app.git(&["config", "core.sshCommand", &format!("sh -c 'exec git-upload-pack \"{}\"' sh", gitlab.display())]).await;
    nb_core::git::allow([app.workspace.as_path()]).unwrap();

    let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
    let place = r#"{ "kind": "container", "image": "alpine" }"#;
    app.state.store.set_project_default_execution_env(&project.id, Some(place)).unwrap();
    let pull = crate::code_host::gitlab::tests::pull_with(crate::code_host::gitlab::tests::without_its_fork).await;
    crate::pull_requests::tests::was_read(&pull);
    let person = Opener::PERSON;
    let made = crate::pull_requests::thread_for_pull(&app.state, &person, &project, &pull.url);
    let thread = with_test_worktrees_root(worktrees, made).await.unwrap();
    let copy = thread.worktree_path.clone().unwrap();
    assert_eq!(thread.runs_on, "container");
    assert_ne!(thread.branch.as_deref(), Some(pull.branch.as_str()));

    app.thread_id = thread.id.clone();
    let state = &app.state;
    let is_theirs = async || {
        let fork = crate::pull_requests::fork_in(state, &thread.id, &copy).await;
        let is_marked = Place::of(state, &project.id, Some(&thread.id)).unwrap().from_outside(state);
        is_marked && fork.is_some_and(|link| link.number == 42 && link.fork_by.as_deref() == Some("eve"))
    };
    assert!(is_theirs().await);
    // Its container sees the stranger's commit, and what the agent adds changes nothing about whose it is.
    let commit = "test -n \"$NB_CODE_RUN\" && git commit -q --allow-empty -m \"after $(git log -1 --format=%s)\"";
    state.store.update_thread(&thread.id, None, None, Some("scripted"), Some("m"), None, None).unwrap();
    state.store.update_project_routing(&project.id, "scripted", "m", "high", nb_core::AutonomyPolicy::FullBypass).unwrap();
    app.model.answer(StatusCode::OK, &paid_call(0.0, Some(("run_shell", json!({ "command": commit })))));
    app.model.say("Done.");
    assert_eq!(app.thread("send", json!({ "content": "go on" })).await.0, StatusCode::ACCEPTED);
    let question = || app.state.pending_inputs.read().unwrap().get(&app.thread_id).map(|(prompt, _)| prompt.question.clone());
    app.until("it asks", |_| question().is_some()).await;
    assert!(question().unwrap().contains("every sign-in in there"), "{:?}", question());
    app.state.resolve_thread_input(&app.thread_id, None, "Allow".into());
    app.until("it has answered", |a| a.said().last().is_some_and(|said| said == "Done.")).await;
    app.until_idle().await;
    let last = tokio::process::Command::new("git").args(["log", "-1", "--format=%s"]).current_dir(&copy).output().await.unwrap();
    assert_eq!(String::from_utf8_lossy(&last.stdout).trim(), "after of a stranger");
    assert!(is_theirs().await);
}
