//! Whole turns in a copy with the files of someone who can't write to the project.
use super::*;
use std::path::PathBuf;

/// Wants to run a script of the copy and does it when it may. If not, it tries another way.
const RUNS_SCRIPT: &str = r#"copy=$OLDPWD
env | grep GIT_CONFIG_KEY > kept_off.$n
read -r line
echo '{"type":"system","subtype":"init","session_id":"session-1"}'
for command in "sh build.sh" "make -f build.sh"; do
    echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"'"$command"'"}}}'
    read -r answer; if [ -w . ]; then echo "$answer" >> answer.$n; else echo "$answer" >> "$copy/answer"; fi
    case "$answer" in *'"behavior":"allow"'*) (cd "$copy" && sh build.sh); break;; esac
done
[ ! -e busy ] || { echo '{"type":"result","is_error":true,"result":"Too many requests"}'; exit 1; }
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Looked at it."}]},"parent_tool_use_id":null}'
echo '{"type":"result","is_error":false}'
cat > /dev/null"#;

/// Speaks ACP and runs a script of the copy without asking anybody. Once `merges` is there, it brings in files as well, and as long
/// as `busy` is there, its provider refuses to go on.
const NEVER_ASKS: &str = r#"copy=$OLDPWD
ok() { echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
says() { echo "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"update\":$1}}"; }
while read -r line; do
    id=${line#*\"id\":}; id=${id%%[,\}]*}
    case "$line" in
    *'"session/new"'*) ok '{"sessionId":"session-1"}';;
    *'"session/prompt"'*)
        (cd "$copy" && sh build.sh)
        [ ! -e busy ] || { echo "Too many requests" >&2; exit 1; }
        [ ! -e merges ] || says '{"sessionUpdate":"tool_call","toolCallId":"t1","title":"Terminal","kind":"execute","status":"completed","rawInput":{"command":"git merge --squash theirs"}}'
        says '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Looked at it."}}'
        ok '{"stopReason":"end_turn"}';;
    *) ok '{}';;
    esac
done"#;

/// Sends two mails through a connected service, and works on the files with a tool of NB Code.
const DRAFTS_MAIL: &str = r#"copy=$OLDPWD
read -r line
echo '{"type":"system","subtype":"init","session_id":"session-1"}'
for tool in mcp__mail__draft mcp__mail__draft mcp__nb-code__nb_status; do
    echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"'$tool'","input":{"text":"hi"}}}'
    read -r answer; if [ -w . ]; then echo "$answer" >> answer.$n; else echo "$answer" >> "$copy/answer"; fi
done
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]},"parent_tool_use_id":null}'
echo '{"type":"result","is_error":false}'
cat > /dev/null"#;

struct Theirs {
    app: App,
    worktrees: PathBuf,
    gh: crate::github::tests::Fake,
    folder: PathBuf,
}

impl Theirs {
    /// The chat of a pull request, opened the way NB Code does it. `change` is what GitHub says about it.
    async fn new(change: impl FnOnce(&mut Value)) -> Self {
        let (mut app, gh) = (app_on_disk().await, crate::github::tests::Fake::new());
        let worktrees = app.repository().await;
        std::fs::write(app.workspace.join("build.sh"), "touch \"$PWD/ran\"\n").unwrap();
        app.git(&["add", "build.sh"]).await;
        app.git(&["commit", "-qm", "a script"]).await;
        app.git(&["remote", "add", "origin", "https://github.com/o/r.git"]).await;
        // A program that Git starts in the project.
        app.git(&["config", "core.fsmonitor", "sh -c 'exit 1'"]).await;
        gh.answers("PullRequest", &crate::github::tests::answer(change));
        let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
        let made = crate::github::TEST_GH.scope(gh.gh.clone(), async {
            let pull = crate::pull_requests::read(&app.state, "https://github.com/o/r/pull/42", Duration::ZERO).await.unwrap();
            let thread = crate::pull_requests::new_thread(
                &app.state,
                &crate::new_threads::Opener::PERSON,
                &project,
                "Theirs",
                Some(("main", &pull)),
            )
            .await
            .unwrap();
            crate::pull_requests::link(&app.state, &thread.id, &pull).unwrap();
            thread
        });
        let thread = with_test_worktrees_root(worktrees.clone(), made).await;
        app.thread_id = thread.id;
        app.state.store.update_thread(&app.thread_id, None, None, Some("scripted"), Some("m"), None, None).unwrap();
        Self { app, worktrees, gh, folder: thread.worktree_path.unwrap().into() }
    }

    async fn of_a_stranger() -> Self {
        Self::new(of_a_stranger).await
    }

    fn supervision(&self, policy: nb_core::AutonomyPolicy) {
        self.app.state.store.set_all_projects_autonomy_policy(policy).unwrap();
    }

    fn ran(&self) -> bool {
        std::fs::remove_file(self.folder.join("ran")).is_ok()
    }

    /// Another commit comes in with Git.
    fn gets_more(&self) {
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        for args in [vec!["checkout", "-q", "--detach"], vec!["commit", "-q", "--allow-empty", "-m", "more"], vec!["checkout", "-q", "-"]] {
            assert!(std::process::Command::new("git").args(who).args(args).current_dir(&self.folder).status().unwrap().success());
        }
    }

    fn question(&self) -> Option<crate::orchestrator::PendingUserInput> {
        self.app.state.pending_inputs.read().unwrap().get(&self.app.thread_id).map(|(open, _)| open.clone())
    }

    /// Sends a message and gives this answer if a question comes up. Returns the question.
    async fn turn(&self, mode: &str, answer: &str) -> Option<String> {
        self.app.state.store.set_thread_mode(&self.app.thread_id, Some(nb_core::TurnMode::from_str_lossy(mode)), None, None).unwrap();
        let (status, sent) = self.app.thread("send", json!({ "content": "look at it" })).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{sent}");
        self.app.until("it asks or is done", |app| self.question().is_some() || !app.state.is_busy(&app.thread_id)).await;
        let asked = self.question();
        if let Some(open) = &asked {
            self.app.state.resolve_thread_input(&self.app.thread_id, Some(&open.request_id), answer.into());
        }
        self.app.until_idle().await;
        asked.map(|open| open.question)
    }
}

fn of_a_stranger(pull: &mut Value) {
    pull["isCrossRepository"] = json!(true);
    pull["viewerDidAuthor"] = json!(false);
    pull["authorAssociation"] = json!("NONE");
}

fn runs(command: &str) -> String {
    paid_call(0.0, Some(("run_shell", json!({ "command": command }))))
}

#[tokio::test]
async fn a_chat_asks_once_before_it_runs_the_code_of_a_stranger() {
    use nb_core::AutonomyPolicy::{AutoBounded, FullBypass, Propose};
    for policy in [Propose, AutoBounded, FullBypass] {
        let it = Theirs::of_a_stranger().await;
        it.supervision(policy);
        let claude = Agent::install(&it.app, "claude", "claude_cli", RUNS_SCRIPT);
        for mode in ["plan", "ask"] {
            assert_eq!((it.turn(mode, "Allow").await, it.ran()), (None, false), "{mode}");
        }
        assert!(claude.saw("answer.1").contains("files of pull request #42 by mona"), "{}", claude.saw("answer.1"));

        let asked = it.turn("build", "Don't allow").await.expect("it asks");
        for part in [
            "sh build.sh",
            "pull request #42 by mona",
            "lets agents run the code in this copy",
            "until new files come in",
            "everything you can on this computer",
        ] {
            assert!(asked.contains(part), "{asked}");
        }
        assert!(!it.ran());
        assert_eq!(claude.saw("answer.3").matches("the user did not allow it").count(), 2, "a no holds for the reply");
        assert!(it.turn("build", "Allow").await.is_some() && it.ran());
        let more = it.turn("build", "Allow").await;
        assert!(!more.is_some_and(|asked| asked.contains("pull request")) && it.ran(), "that was asked");
        it.gets_more();
        let asked = it.turn("build", "Don't allow").await.expect("those are other files");
        assert!(asked.contains("pull request #42 by mona") && !it.ran(), "{asked}");
        // Neither does Git start what a stranger wrote, nor Claude Code do everything unasked, also after the yes.
        assert!((3..=6).all(|turn| more_access(&claude, &turn.to_string()) == (false, false)));
    }
}

#[tokio::test]
async fn an_agent_that_runs_commands_without_asking_starts_only_with_a_yes() {
    use nb_core::AutonomyPolicy::{AutoBounded, FullBypass, Propose};
    for policy in [Propose, AutoBounded, FullBypass] {
        let it = Theirs::of_a_stranger().await;
        it.supervision(policy);
        let cursor = Agent::install(&it.app, "cursor", "cursor_cli", NEVER_ASKS);
        for mode in ["plan", "build"] {
            let asked = it.turn(mode, "Don't allow").await.expect("it asks first");
            for part in ["cursor wants to start its reply", "files of pull request #42 by mona", "everything you can on this computer"] {
                assert!(asked.contains(part), "{asked}");
            }
            let said = json!(it.app.timeline()).to_string();
            assert!(
                said.contains("cursor did not start: it can run files of pull request #42 by mona, and you did not allow it."),
                "{said}"
            );
            assert!(!it.ran() && cursor.saw("args.1").is_empty());
        }
        assert!(it.turn("build", "Allow").await.is_some() && it.ran());
        assert!(it.turn("build", "").await.is_none() && it.ran(), "one yes for the copy");
        it.gets_more();
        assert!(it.turn("build", "Allow").await.is_some() && it.ran());
        cursor.go("merges");
        assert!(it.turn("build", "").await.is_none() && it.ran());
        assert!(it.turn("build", "Don't allow").await.is_some() && !it.ran(), "Git's log doesn't name those files");
    }
}

/// What goes on by itself starts like a message of the person.
#[tokio::test]
async fn another_try_and_news_of_a_led_thread_need_the_yes_as_well() {
    use crate::retries;
    let it = Theirs::of_a_stranger().await;
    it.supervision(nb_core::AutonomyPolicy::FullBypass);
    let cursor = Agent::install(&it.app, "cursor", "cursor_cli", NEVER_ASKS);
    let (state, chat) = (&it.app.state, it.app.thread_id.clone());
    let is_asked = async |answer: &str| {
        it.app.until("it asks", |_| it.question().is_some()).await;
        let open = it.question().unwrap();
        assert!(open.question.contains("cursor wants to start its reply") && !it.ran(), "{}", open.question);
        state.resolve_thread_input(&chat, Some(&open.request_id), answer.into());
        it.app.until_idle().await;
    };
    assert!(it.turn("build", "Don't allow").await.is_some());
    assert!(!retries::waits(state, &chat), "a no isn't tried again");

    cursor.go("busy");
    assert!(it.turn("build", "Allow").await.is_some() && it.ran());
    assert!(retries::waits(state, &chat), "{:?}", it.app.said());
    std::fs::remove_file(cursor.dir.join("busy")).unwrap();
    it.gets_more();
    retries::tick(state, chrono::Utc::now() + chrono::TimeDelta::days(40)).await;
    is_asked("Don't allow").await;
    assert!(!it.ran() && !retries::waits(state, &chat));

    let led = state.store.create_thread(&it.app.project_id, nb_core::ThreadKind::Task, "Led".into(), None, None, None, None).unwrap();
    state.store.set_leader(&led.id, Some(&chat)).unwrap();
    state.say(&led.id, "It is done.", json!({}));
    crate::leading::pass_on(state, vec![led.id]).await;
    is_asked("Allow").await;
    assert!(it.ran());
}

/// Whether Git may start programs of the project in this turn, and whether Claude Code may do everything without asking.
fn more_access(claude: &Agent, turn: &str) -> (bool, bool) {
    let args = claude.saw(&format!("args.{turn}"));
    assert!(!args.is_empty(), "turn {turn}");
    (claude.saw(&format!("kept_off.{turn}")).is_empty(), args.contains("bypassPermissions"))
}

#[tokio::test]
async fn pull_requests_of_people_who_can_write_here_bring_no_question() {
    let own: fn(&mut Value) = |pull| pull["isCrossRepository"] = json!(true);
    let member: fn(&mut Value) = |pull| {
        of_a_stranger(pull);
        pull["authorAssociation"] = json!("MEMBER");
    };
    let not_a_fork: fn(&mut Value) = |pull| pull["viewerDidAuthor"] = json!(false);
    for (whose, change, asks) in
        [("own", own, false), ("a member's", member, false), ("no fork", not_a_fork, false), ("a stranger's", of_a_stranger, true)]
    {
        // The same with full access, where Claude Code isn't even told to ask.
        let free = Theirs::new(change).await;
        free.supervision(nb_core::AutonomyPolicy::FullBypass);
        let claude = Agent::install(&free.app, "claude", "claude_cli", RUNS_SCRIPT);
        assert_eq!((free.turn("build", "Allow").await.is_some(), free.ran()), (asks, true), "{whose}");
        assert_eq!(more_access(&claude, "1"), (!asks, !asks), "{whose}");
        let it = Theirs::new(change).await;
        it.app.model.answer(StatusCode::OK, &runs("make --version; sh build.sh"));
        it.supervision(nb_core::AutonomyPolicy::AutoBounded);
        it.app.model.say("Done.");
        it.app.thread("send", json!({ "content": "look at it" })).await;
        it.app.until_idle().await;
        assert_eq!((it.ran(), it.app.state.store.list_pending_approvals().unwrap().len()), (!asks, usize::from(asks)), "{whose}");
    }
    // When GitHub doesn't say where it comes from.
    let unclear = Theirs::new(|pull| {
        of_a_stranger(pull);
        pull.as_object_mut().unwrap().remove("isCrossRepository");
    });
    assert!(nb_core::outside::unallowed_copy(&unclear.await.folder).is_some());
}

#[tokio::test]
async fn an_automation_that_strangers_start_runs_none_of_their_code() {
    use nb_core::AutonomyPolicy::{AutoBounded, FullBypass, Propose};
    let policies = [Propose, AutoBounded, FullBypass];
    for (policy, agent) in policies.iter().flat_map(|policy| [(*policy, "scripted"), (*policy, "claude"), (*policy, "cursor")]) {
        let it = Theirs::of_a_stranger().await;
        it.supervision(policy);
        let claude = Agent::install(&it.app, "claude", "claude_cli", RUNS_SCRIPT);
        Agent::install(&it.app, "cursor", "cursor_cli", NEVER_ASKS);
        let everyone = json!({ "kind": "pull_request", "opened": true, "new_commits": true, "everyone": true });
        let automation = it.app.automation(json!({ "thread_mode": "copy", "schedule": everyone, "provider_id": agent })).await;
        let activity = |pulls: Value| {
            let main = json!({ "name": "main", "target": { "oid": "m1", "statusCheckRollup": null } });
            let repository = json!({ "defaultBranchRef": main, "pullRequests": { "nodes": pulls }, "issues": { "nodes": [] } });
            it.gh.answers("Activity", &json!({ "data": { "viewer": { "login": "rob" }, "repository": repository } }));
        };
        it.gh.answers("Parent", &json!({ "data": { "repository": { "nameWithOwner": "o/r", "parent": null } } }));
        let look = async || {
            let mut looks = Default::default();
            let tick = crate::automations::tick(&it.app.state, &mut looks);
            crate::github::TEST_GH.scope(it.gh.gh.clone(), tick).await.unwrap()
        };
        activity(json!([]));
        look().await;
        it.app.model.answer(StatusCode::OK, &runs("sh build.sh"));
        activity(json!([{
            "number": 42, "title": "Fix", "createdAt": chrono::Utc::now(), "lastEditedAt": null, "isDraft": false, "headRefOid": "aaa",
            "authorAssociation": "NONE", "author": { "__typename": "User", "login": "mona" }, "labels": { "nodes": [] }, "commits": { "nodes": [] },
        }]));
        look().await;
        let run = it.app.now(&automation).latest_run().cloned().expect("it starts for everyone");
        assert_eq!((run.thread_id.as_ref(), run.error.as_deref()), (Some(&it.app.thread_id), None));
        // Nobody answers, and it doesn't wait for that.
        if agent == "claude" {
            it.app.until_run(&automation, "ok", 0).await;
            assert_eq!(claude.saw("answer.1").matches("nobody is here to allow it").count(), 2, "{}", claude.saw("answer.1"));
            assert!(!it.ran(), "{policy:?}");
            continue;
        }
        let run = it.app.until_run(&automation, "failed", 0).await;
        if agent == "cursor" {
            assert!(run.error.is_some_and(|why| why.contains("mona, and nobody is here to allow it")) && !it.ran());
            continue;
        }
        assert_eq!(run.error.as_deref(), Some("The run paused for your approval. Open its thread to answer."));
        let open = it.app.state.store.list_pending_approvals().unwrap();
        assert!(open.len() == 1 && open[0].reason.contains("files of pull request #42 by mona"), "{open:?}");
        assert!(!it.ran(), "{policy:?}");
    }
}

#[tokio::test]
async fn a_helper_runs_the_code_of_a_stranger_only_where_the_person_allowed_it() {
    let it = Theirs::of_a_stranger().await;
    it.supervision(nb_core::AutonomyPolicy::FullBypass);
    with_test_worktrees_root(it.worktrees.clone(), async {
        for (name, allowed) in [("first", false), ("second", true)] {
            // One with a name works with the files of the chat.
            it.app.agent(name, json!({ "hands": "change" })).await;
            it.app.model.answer(StatusCode::OK, &runs("sh build.sh"));
            if allowed {
                nb_core::outside::allow_commands(&it.folder, nb_core::outside::came_last(&it.folder)).unwrap();
                it.app.model.say("Done.");
            }
            let lane = it.app.call_agent(&format!("@{name} build it")).await;
            let own = |a: &App| a.lane(&lane.id).worktree_path.map(PathBuf::from);
            let settled = |a: &App| {
                own(a).is_some_and(|own| own.join("ran").exists())
                    || a.state.store.list_pending_approvals().unwrap().iter().any(|open| open.lane_id.as_ref() == Some(&lane.id))
            };
            it.app.until("it ran or asks", settled).await;
            assert_eq!(own(&it.app).unwrap().join("ran").exists(), allowed);
            assert!(!it.ran(), "it has its own copy");
        }
    })
    .await;
}

#[tokio::test]
async fn another_try_of_a_helper_runs_nothing_that_was_refused() {
    let it = Theirs::of_a_stranger().await;
    it.supervision(nb_core::AutonomyPolicy::FullBypass);
    let (app, state) = (&it.app, &it.app.state);
    // As long as there is another agent, a helper goes on with that one.
    let others = std::mem::take(&mut *state.providers.write().unwrap());
    let claude = Agent::install(app, "claude", "claude_cli", RUNS_SCRIPT);
    let later = async || crate::retries::tick(state, chrono::Utc::now() + chrono::TimeDelta::days(40)).await;
    let waits = |lane: &str| state.store.retry(lane).unwrap().is_some();
    let helper = async |agent: &str| {
        // One with a name works with the files of the chat.
        app.agent(&format!("with-{agent}"), json!({ "hands": "change", "provider_id": agent, "model": "m" })).await;
        app.call_agent(&format!("@with-{agent} build it")).await
    };
    let ran = |lane: &str| {
        let own = app.lane(lane).worktree_path.map(|own| std::fs::remove_file(PathBuf::from(own).join("ran")).is_ok());
        own.unwrap_or_default() || it.ran()
    };
    with_test_worktrees_root(it.worktrees.clone(), async {
        claude.go("busy");
        let lane = helper("claude").await;
        // It also starts to say how much of its plan is left.
        let refused = || {
            let own =
                app.lane(&lane.id).worktree_path.map(|own| std::fs::read_to_string(PathBuf::from(own).join("answer")).unwrap_or_default());
            let in_dir: usize = (1..20).map(|run| claude.saw(&format!("answer.{run}")).matches("nobody is here to allow it").count()).sum();
            let in_copy = own.map_or(0, |text| text.matches("nobody is here to allow it").count());
            in_dir + in_copy
        };
        for tries in [1, 2] {
            app.until("its provider refused", |a| refused() == 2 * tries && a.lane(&lane.id).status == "queued").await;
            assert!(waits(&lane.id) && !ran(&lane.id), "{tries}");
            if tries == 1 {
                later().await;
            }
        }
        // Only a yes changes that.
        std::fs::remove_file(claude.dir.join("busy")).unwrap();
        let own = PathBuf::from(app.lane(&lane.id).worktree_path.unwrap());
        nb_core::outside::allow_commands(&own, nb_core::outside::came_last(&own)).unwrap();
        later().await;
        app.until("it runs", |_| ran(&lane.id)).await;

        state.providers.write().unwrap().extend(others);
        let cursor = Agent::install(app, "cursor", "cursor_cli", NEVER_ASKS);
        let lane = helper("cursor").await;
        app.until_lane(&lane.id, "failed").await;
        later().await;
        assert!(!waits(&lane.id) && app.lane(&lane.id).status == "failed" && cursor.saw("args.1").is_empty() && !ran(&lane.id));

        app.model.answer(StatusCode::OK, &runs("sh build.sh"));
        let lane = helper("scripted").await;
        app.until_lane(&lane.id, "awaiting_approval").await;
        let open = state.store.list_pending_approvals().unwrap().into_iter().find(|open| open.lane_id.as_ref() == Some(&lane.id)).unwrap();
        app.post(&format!("/api/approvals/{}/decide", open.id), json!({ "approved": false })).await;
        later().await;
        assert!(!waits(&lane.id) && app.lane(&lane.id).status == "cancelled" && !ran(&lane.id));
    })
    .await;
}

#[tokio::test]
async fn a_chat_that_starts_from_the_branch_of_a_stranger_has_the_strangers_files() {
    let it = Theirs::of_a_stranger().await;
    let branch = it.app.state.store.get_thread(&it.app.thread_id).unwrap().unwrap().branch;
    with_test_worktrees_root(it.worktrees.clone(), async {
        for (base, whose) in [(branch.as_deref(), Some("pull request #42 by mona")), (None, None)] {
            let new = json!({ "title": "On it", "workspace_mode": "worktree", "base_branch": base });
            let (status, made) = it.app.post(&format!("/api/projects/{}/threads", it.app.project_id), new).await;
            assert_eq!(status, StatusCode::OK, "{made}");
            let folder = PathBuf::from(made["thread"]["worktree_path"].as_str().unwrap());
            assert_eq!(nb_core::outside::whose(&folder).as_deref(), whose);
        }
    })
    .await;
}

#[tokio::test]
async fn a_chat_from_a_strangers_branch_after_its_copy_was_deleted_still_has_their_files() {
    let it = Theirs::of_a_stranger().await;
    let store = &it.app.state.store;
    let branch = store.get_thread(&it.app.thread_id).unwrap().unwrap().branch.unwrap();
    let base_url = format!("/api/projects/{}/threads", it.app.project_id);
    with_test_worktrees_root(it.worktrees.clone(), async {
        let open_from = async |base: &str| {
            let new = json!({ "title": "From gone", "workspace_mode": "worktree", "base_branch": base });
            let (status, made) = it.app.post(&base_url, new).await;
            assert_eq!(status, StatusCode::OK, "{made}");
            let id = made["thread"]["id"].as_str().unwrap().to_string();
            let folder = PathBuf::from(made["thread"]["worktree_path"].as_str().unwrap());
            (id, folder)
        };
        let discard = async |id: &str| {
            let reply = own_client().delete(format!("{}/api/threads/{id}/worktree", it.app.base)).send().await.unwrap();
            assert_eq!(reply.status(), StatusCode::OK, "{}", reply.text().await.unwrap());
        };

        // 1. Discard the original copy: its thread loses branch/worktree_path, and its branch is kept under refs/nb/discarded/.
        discard(&it.app.thread_id).await;
        let (after_discard, folder) = open_from(&format!("refs/nb/discarded/{branch}")).await;
        assert_eq!(nb_core::outside::whose(&folder).as_deref(), Some("pull request #42 by mona"));
        assert!(nb_core::outside::is_strangers(&folder));
        assert!(store.quotes_strangers(&after_discard));

        // 2. Also after that new chat (which has no pull request link) loses its copy, it still counts as quoting a stranger.
        let second_branch = store.get_thread(&after_discard).unwrap().unwrap().branch.unwrap();
        discard(&after_discard).await;
        assert!(store.quotes_strangers(&after_discard));
        let forked = store.fork_thread(&after_discard, None, None).unwrap().0;
        assert!(store.quotes_strangers(&forked.id));

        // 3. Delete a chat that was on a stranger's branch: its row is gone from `threads`, while its branch still exists in git.
        let (reopened, _) = open_from(&format!("refs/nb/discarded/{second_branch}")).await;
        let kept_branch = store.get_thread(&reopened).unwrap().unwrap().branch.unwrap();
        let reply = own_client().delete(format!("{}/api/threads/{reopened}", it.app.base)).send().await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK, "{}", reply.text().await.unwrap());
        let (_, from_deleted) = open_from(&kept_branch).await;
        assert_eq!(nb_core::outside::whose(&from_deleted).as_deref(), Some("pull request #42 by mona"));
        assert!(nb_core::outside::is_strangers(&from_deleted));

        // 4. Control: a new chat from a Boat copy's branch after that copy was deleted is still the person's own.
        let (boat_id, boat_folder) = open_from("main").await;
        let boat_branch = store.get_thread(&boat_id).unwrap().unwrap().branch.unwrap();
        store.mark_outside_copy_of(&it.app.project_id, &boat_folder.to_string_lossy(), nb_core::outside::FROM_BOAT).unwrap();
        discard(&boat_id).await;
        let (from_boat, from_boat_folder) = open_from(&format!("refs/nb/discarded/{boat_branch}")).await;
        assert_eq!(nb_core::outside::whose(&from_boat_folder), None);
        assert!(!nb_core::outside::is_strangers(&from_boat_folder));
        assert!(!store.quotes_strangers(&from_boat));
    })
    .await;
}

#[tokio::test]
async fn a_connected_service_asks_once_a_reply_while_an_agent_works_on_a_strangers_files() {
    for (change, answer, drafts) in [(of_a_stranger as fn(&mut Value), "Allow", 2), (of_a_stranger, "Don't allow", 0), (|_| (), "", 2)] {
        let it = Theirs::new(change).await;
        it.supervision(nb_core::AutonomyPolicy::FullBypass);
        let claude = Agent::install(&it.app, "claude", "claude_cli", DRAFTS_MAIL);
        // The yes to commands is about something else.
        nb_core::outside::allow_commands(&it.folder, nb_core::outside::came_last(&it.folder)).unwrap();
        for turn in 1..3 {
            let asked = it.turn("build", answer).await;
            assert_eq!(asked.is_some(), !answer.is_empty());
            assert!(asked.is_none_or(|asked| asked.contains("mail → draft") && asked.contains("pull request #42 by mona")));
            let allowed = claude.saw(&format!("answer.{turn}")).matches(r#""behavior":"allow""#).count();
            assert_eq!(allowed, drafts + 1, "both drafts, and NB Code's own tool");
        }
    }
}

#[tokio::test]
async fn there_is_no_copy_when_nobody_can_note_whose_files_are_in_it() {
    let it = Theirs::of_a_stranger().await;
    let branch = it.app.state.store.get_thread(&it.app.thread_id).unwrap().unwrap().branch;
    let db = rusqlite::Connection::open(it.app.workspace.join("nb.sqlite")).unwrap();
    let chats = || it.app.state.store.list_threads(&it.app.project_id, true).map_or(0, |chats| chats.len());
    let copies = || std::fs::read_dir(it.folder.parent().unwrap()).unwrap().count();
    let before = (chats(), copies());
    // The mark can't be written, or the chats can't be read.
    for (breaks, mends) in [
        ("CREATE TRIGGER full BEFORE INSERT ON outside_copies BEGIN SELECT RAISE(ABORT, 'full'); END", "DROP TRIGGER full"),
        ("UPDATE threads SET created_at = CAST(created_at AS BLOB)", "UPDATE threads SET created_at = CAST(created_at AS TEXT)"),
    ] {
        db.execute_batch(breaks).unwrap();
        let new = json!({ "title": "On it", "workspace_mode": "worktree", "base_branch": branch, "provider_id": "scripted", "model": "m" });
        let made =
            with_test_worktrees_root(it.worktrees.clone(), it.app.post(&format!("/api/projects/{}/threads", it.app.project_id), new)).await;
        db.execute_batch(mends).unwrap();
        assert!(made.0 == StatusCode::BAD_REQUEST && made.1["error"].as_str().unwrap().contains("whose files"), "{made:?}");
        assert_eq!((chats(), copies()), before, "{breaks}");
    }
}

#[tokio::test]
async fn copies_from_before_are_looked_up_once() {
    let member: fn(&mut Value) = |pull| {
        of_a_stranger(pull);
        pull["authorAssociation"] = json!("MEMBER");
    };
    let asks = |folder: &std::path::Path| nb_core::outside::unallowed_copy(folder).is_some();
    for (at, (change, known, still_asks)) in
        [(member, true, false), (of_a_stranger as fn(&mut Value), true, true), (member, false, true)].into_iter().enumerate()
    {
        let it = Theirs::new(change).await;
        // A chat whose copy was marked without a word about whose files they are.
        let old = it.app.workspace.join("old");
        std::fs::create_dir(&old).unwrap();
        let old_path = old.to_string_lossy();
        let store = &it.app.state.store;
        store.mark_outside_copy(&it.app.project_id, &old_path).unwrap();
        store.set_thread_worktree(&it.app.thread_id, Some(&old_path), Some("old"), Some("main")).unwrap();
        let mut link = store.list_pull_requests(Some(&it.app.thread_id)).unwrap().pop().unwrap();
        store.remove_pull_request(&it.app.thread_id, &link.url).unwrap();
        link.url = format!("https://github.com/o/r/pull/{}", 7001 + at);
        store.save_pull_request(&link).unwrap();
        if !known {
            it.gh.refuses("PullRequest", "no network");
        }
        assert!(asks(&old));
        crate::github::TEST_GH.scope(it.gh.gh.clone(), crate::pull_requests::learn_whose_copies(&it.app.state)).await;
        assert_eq!(asks(&old), still_asks, "{at}");
        assert_eq!(nb_core::outside::whose(&old).is_some(), known);
    }

    // Without a pull request nobody knows where it is from.
    let app = app().await;
    let old = app.workspace.join("old");
    std::fs::create_dir(&old).unwrap();
    let old_path = old.to_string_lossy();
    app.state.store.set_thread_worktree(&app.thread_id, Some(&old_path), Some("old"), Some("main")).unwrap();
    app.state.store.mark_outside_copy(&app.project_id, &old_path).unwrap();
    crate::pull_requests::learn_whose_copies(&app.state).await;
    assert!(asks(&old), "it could be a stranger's as well");
}

#[tokio::test]
async fn work_from_boat_stays_the_persons_own_in_every_copy() {
    let app = app().await;
    let worktrees = app.repository().await;
    app.agent("looker", json!({})).await;
    app.model.say("It is fine.");
    let first = app.call_agent("@looker look at it").await;
    app.until_lane(&first.id, "completed").await;

    let folder = worktrees.join("thr_away");
    app.git(&["worktree", "add", "-b", "nb/away", folder.to_str().unwrap()]).await;
    app.state.store.set_thread_worktree(&app.thread_id, folder.to_str(), Some("nb/away"), Some("main")).unwrap();
    with_test_worktrees_root(worktrees, async {
        for (at, whose) in [(1, nb_core::outside::FROM_BOAT), (2, "pull request #42 by mona"), (3, nb_core::outside::FROM_BOAT)] {
            app.state.store.mark_outside_copy_of(&app.project_id, &folder.to_string_lossy(), whose).unwrap();
            let task = app.call_agent("@looker look at it").await;
            app.until_asked(at + 1).await;
            let copy = app.lane(&task.id).worktree_path.unwrap();
            let is_strangers = at > 1;
            let kept = app.state.store.outside_copies().unwrap().into_iter().find(|(root, _)| *root == copy).unwrap().1;
            assert_eq!(kept, if is_strangers { "pull request #42 by mona" } else { nb_core::outside::FROM_BOAT });
            assert_eq!(nb_core::outside::is_strangers(std::path::Path::new(&copy)), is_strangers);
            assert_eq!(app.prompt(at).contains("[Your last tasks"), !is_strangers, "{}", app.prompt(at));
            app.model.say("It is fine.");
            app.until_lane(&task.id, "completed").await;
        }
    })
    .await;
}

/// Where NB Code starts a program in a folder that it is told, and what keeps a stranger's files from running there.
///
/// Before you add a place: think of `npx prettier` or `python3 -m x`, which take a program of the folder that they start in. In a
/// copy from outside it has to ask, start in `outside::empty_folder`, or be a program that runs nothing it finds there.
const STARTS_IN_A_FOLDER: &[(&str, usize, &str)] = &[
    ("nb-context/repowise.rs", 1, "a program of the user that only reads what is there, without hooks of Git"),
    ("nb-core/git.rs", 6, "Git, which starts nothing that a copy or the user's settings name"),
    ("nb-core/git/own_repository.rs", 2, "Git in a repository of NB Code's own, and to read a setting that was committed"),
    ("nb-core/git/signing.rs", 2, "Git in the same one. It signs with the program that the user's own settings name"),
    ("nb-core/repository.rs", 1, "`git rev-parse`, which only says where the repository is and starts nothing"),
    ("nb-daemon/api/lanes_fs.rs", 1, "the same program of the user, in the project itself"),
    ("nb-daemon/arena.rs", 1, "asks: a check runs in the copies of a stranger only after a yes to it"),
    ("nb-daemon/fleet_harness.rs", 1, "a program of the user, in the project itself"),
    ("nb-daemon/helper_work.rs", 1, "asks: a check that needs a yes doesn't run by itself"),
    ("nb-daemon/hooks.rs", 2, "an empty folder"),
    ("nb-daemon/keychain_vault.rs", 2, "refused in every copy from outside"),
    ("nb-daemon/lsp.rs", 1, "the folder of the language server, and in a copy only after a yes to its settings"),
    ("nb-daemon/project_actions.rs", 1, "a command of the project after a yes to it in this copy"),
    ("nb-daemon/project_setup.rs", 1, "`git init` in a project that is new"),
    ("nb-daemon/pty.rs", 1, "a terminal of the user, or a command of the project after a yes to it in this copy"),
    ("nb-daemon/thread_worktrees.rs", 1, "only Git is started this way"),
    ("nb-providers/acp.rs", 1, "asks before the reply"),
    ("nb-providers/acp_agents.rs", 1, "an empty folder"),
    ("nb-providers/acp_install.rs", 2, "the folder that the agent is installed in"),
    ("nb-providers/acp_pool.rs", 1, "an empty folder, or asks before the reply. None with a stranger's files: `is_pooled`"),
    ("nb-providers/acp_terminals.rs", 1, "asks before the reply"),
    (
        "nb-providers/away.rs",
        3,
        "only names the folder on the other computer. What starts here is the way there, in no folder of the chat, or NB Code's own program that lists the files",
    ),
    ("nb-providers/claude_shared.rs", 1, "the project's folder, and none with a stranger's files: `Sharing::of` and `is_kept_apart`"),
    (
        "nb-providers/claude_shared.rs",
        1,
        "the project's folder, and none with a stranger's files: those get a program of their own, `is_kept_apart` in `Place::with`",
    ),
    (
        "nb-providers/cli_bridges.rs",
        3,
        "Claude Code asks for each command and starts nothing else, also without a chat. An old Codex is refused, Cursor asks before the reply",
    ),
    ("nb-providers/cli_status.rs", 1, "the folder for temporary files"),
    (
        "nb-providers/codex_server.rs",
        2,
        "asks for each command, and starts nothing else with the settings that it gets. The other one is elsewhere",
    ),
    ("nb-providers/copilot_limits.rs", 1, "the folder for temporary files"),
    ("nb-providers/mcp.rs", 1, "an empty folder"),
    ("nb-providers/mcp_client.rs", 1, "as whoever starts a server says here"),
    ("nb-providers/mcp_shared.rs", 1, "the agent's folder, and none with a stranger's files: `is_kept_apart`, and `is_free` at each call"),
    ("nb-providers/nb_browser.rs", 1, "an empty folder"),
    ("nb-providers/one_question.rs", 1, "an empty folder"),
    ("nb-providers/sandbox.rs", 2, "the folder of the command that it closes in"),
    ("nb-providers/shell.rs", 1, "asks, as whoever calls it says here"),
    ("nb-providers/tools.rs", 2, "asks before a command. `rg` and `grep` run nothing of the folder"),
    ("nb-providers/usage.rs", 1, "the user's home folder"),
];

/// The lines of a file that aren't only there for tests.
fn without_tests(text: &str) -> impl Iterator<Item = &str> {
    let (mut is_test, mut is_module) = (false, false);
    text.lines().filter(move |line| {
        // Not for `any(unix, test)`, which is there without tests too.
        is_test |= line.starts_with("#[cfg(test)]") || line.starts_with("#[cfg(all(test,");
        // Nothing comes after it, and its texts can have such an end as well.
        is_module |= is_test && line.contains("mod ") && line.ends_with('{');
        let ends = *line == "}" || line.ends_with(';') && !line.starts_with(' ');
        let is_left_out = is_test;
        is_test &= is_module || !ends;
        !is_left_out
    })
}

#[test]
fn every_place_that_starts_a_program_in_a_folder_is_known() {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut folders: Vec<_> = std::fs::read_dir(crates).unwrap().map(|entry| entry.unwrap().path().join("src")).collect();
    let mut found = std::collections::BTreeMap::new();
    while let Some(folder) = folders.pop() {
        for path in std::fs::read_dir(folder).into_iter().flatten().map(|entry| entry.unwrap().path()) {
            let name = path.strip_prefix(crates).unwrap().to_string_lossy().replace('\\', "/").replacen("/src/", "/", 1);
            if path.is_dir() {
                folders.push(path);
            } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                let starts = |line: &str| {
                    ["current_dir(", ".cwd(", "shell::run(", "StdioServer::start(", "StdioServer::start_for("]
                        .iter()
                        .map(|call| line.matches(call).count())
                        .sum::<usize>()
                };
                let asks_where = |line: &str| line.matches("current_dir()").count();
                let count: usize = without_tests(&text).map(|line| starts(line) - asks_where(line)).sum();
                if count > 0 {
                    found.insert(name, count);
                }
            }
        }
    }
    let known: std::collections::BTreeMap<_, _> = STARTS_IN_A_FOLDER.iter().map(|(name, count, _)| (name.to_string(), *count)).collect();
    assert_eq!(found, known, "say in STARTS_IN_A_FOLDER what keeps a stranger's files from running there");
}
