//! Goals from the first message to their end, with a scripted model as agent and as judge.
use super::*;
use nb_core::TurnMode;
use nb_core::goals::{Goal, GoalStatus};

const NOT_MET: &str = r#"{"result":"not_met","reason":"2 tests fail"}"#;
const MET: &str = r#"{"result":"met","reason":"All 40 tests pass"}"#;

impl App {
    fn goal(&self) -> Goal {
        self.state.store.goal(&self.thread_id).unwrap().expect("the thread has a goal")
    }

    async fn until_goal(&self, status: GoalStatus) -> Goal {
        self.until("the goal gets there", |a| a.state.store.goal(&a.thread_id).unwrap().is_some_and(|g| g.status == status)).await;
        self.goal()
    }

    async fn change_goal(&self, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/threads/{}/goal", self.base, self.thread_id);
        let reply = own_client().patch(url).json(&body).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    async fn choose(&self, mode: &str) {
        let url = format!("{}/api/threads/{}", self.base, self.thread_id);
        assert!(own_client().patch(url).json(&json!({ "mode": mode })).send().await.unwrap().status().is_success());
    }

    fn mode(&self) -> TurnMode {
        self.state.store.get_thread(&self.thread_id).unwrap().unwrap().mode
    }

    fn asked(&self) -> Vec<String> {
        self.model.prompts.lock().unwrap().clone()
    }
}

/// Everything so far, as every open window hears it.
fn heard(events: &mut tokio::sync::broadcast::Receiver<Arc<Value>>) -> Vec<Value> {
    std::iter::from_fn(|| events.try_recv().ok()).map(|event| event["event"].clone()).collect()
}

/// How each run of the thread ended.
fn endings(heard: &[Value]) -> Vec<String> {
    let ends = heard.iter().filter(|event| event["type"] == "turn_complete");
    ends.map(|event| format!("{}: {}", event["attention"].as_str().unwrap(), event["detail"].as_str().unwrap())).collect()
}

#[tokio::test]
async fn the_agent_is_sent_on_until_the_goal_is_met() {
    let app = app().await;
    let mut events = app.state.events_tx.subscribe();
    for line in ["Two tests left.", NOT_MET, "Fixed them.", MET] {
        app.model.say(line);
    }
    let (status, _) = app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let goal = app.until_goal(GoalStatus::Met).await;
    assert_eq!((goal.turns, goal.note.as_deref()), (2, Some("All 40 tests pass")));
    app.until_idle().await;

    let asked = app.asked();
    assert!(asked[0].starts_with("Work towards this goal until it is met:\n\nall tests pass"), "{}", asked[0]);
    assert!(asked[1].contains("[The agent wrote]\nTwo tests left."), "{}", asked[1]);
    assert!(asked[2].contains("all tests pass") && asked[2].contains("The last check says: 2 tests fail"), "{}", asked[2]);
    assert!(asked[3].contains("Fixed them."));
    assert_eq!(
        app.said(),
        ["/goal all tests pass", "Two tests left.", "Not met yet: 2 tests fail", "Fixed them.", "Goal met. All 40 tests pass"]
    );
    // One goal, one word at the end: nobody is called back between the rounds.
    app.until("the end is told", |a| a.state.live_threads.read().unwrap()[&a.thread_id].0 == "done").await;
    let heard = heard(&mut events);
    assert_eq!(endings(&heard), ["done: Goal met"]);
    assert!(heard.iter().all(|event| event["goal"]["waiting"] != true), "nobody reads that it waits for them");
}

#[tokio::test]
async fn a_goal_never_runs_past_its_limit() {
    let app = app().await;
    let (_, set) = app.thread("goal", json!({ "text": "all tests pass", "max_turns": 2 })).await;
    assert_eq!(set["goal"]["max_turns"], 2);
    for line in ["One.", NOT_MET, "Two.", NOT_MET] {
        app.model.say(line);
    }
    let goal = app.until_goal(GoalStatus::Paused).await;
    assert_eq!(goal.note.as_deref(), Some("It reached its limit of 2 turns. Last check: 2 tests fail"));
    app.until_idle().await;
    assert_eq!(app.asked().len(), 4);

    // Resumed, it gets the same room again and hears where it stood.
    let (status, resumed) = app.change_goal(json!({ "status": "active" })).await;
    assert_eq!((status, resumed["goal"]["turns"].as_u64()), (StatusCode::OK, Some(0)));
    app.until_asked(5).await;
    assert!(app.asked()[4].contains("2 tests fail"));
    app.model.say("Three.");
    app.model.say(MET);
    app.until_goal(GoalStatus::Met).await;
}

#[tokio::test]
async fn stop_and_pause_end_the_loop_and_clear_forgets_it() {
    let app = app().await;
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until_asked(1).await;
    let (_, stopped) = app.thread("stop", json!({})).await;
    assert_eq!(stopped["stopped"], true);
    assert_eq!((app.goal().status, app.goal().note.as_deref()), (GoalStatus::Paused, Some("You stopped it.")));

    // Paused during a turn: that turn is finished and nothing follows it.
    app.thread("send", json!({ "content": "/goal resume" })).await;
    app.until_asked(2).await;
    let (_, paused) = app.thread("steer", json!({ "content": "/goal pause" })).await;
    assert_eq!(paused["goal"]["status"], "paused");
    app.model.say("Did a bit more.");
    app.until_idle().await;
    assert_eq!(app.said().last().unwrap(), "Did a bit more.");
    assert_eq!(app.asked().len(), 2);

    let (_, cleared) = app.thread("send", json!({ "content": "/goal clear" })).await;
    assert_eq!((cleared["mode"].as_str(), cleared["goal"].is_null()), (Some("goal"), true));
    assert!(app.state.store.goal(&app.thread_id).unwrap().is_none());
    let (status, refused) = app.thread("send", json!({ "content": "/goal" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(refused["error"].as_str().unwrap().contains("/goal all tests pass"));
}

#[tokio::test]
async fn a_check_that_fails_pauses_and_says_so() {
    let app = app().await;
    for line in ["Done.", "Looks good to me!", "Yes, it is met."] {
        app.model.say(line);
    }
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    let goal = app.until_goal(GoalStatus::Paused).await;
    let note = goal.note.unwrap();
    assert!(note.starts_with("It could not be checked: the model answered \"Yes, it is met.\""), "{note}");
    app.until_idle().await;
    assert_eq!(app.asked().len(), 3, "asked once more, then never again");
}

#[tokio::test]
async fn a_failed_turn_pauses_the_goal() {
    let app = app().await;
    app.model.answer(StatusCode::BAD_REQUEST, r#"{"error":{"message":"no such model"}}"#);
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    let goal = app.until_goal(GoalStatus::Paused).await;
    assert!(goal.note.unwrap().starts_with("The agent could not go on: "));
}

/// The model's next answer is a command that needs a yes.
fn wants_to_push(app: &App) {
    let call = json!({ "index": 0, "id": "c1", "type": "function", "function": { "name": "run_shell", "arguments": r#"{"command":"git push origin main"}"# } });
    let chunk = json!({ "choices": [{ "delta": { "tool_calls": [call] }, "finish_reason": "tool_calls" }] });
    app.model.answer(StatusCode::OK, &format!("data: {chunk}\n\ndata: [DONE]\n\n"));
}

/// Sends `message`, whose reply ends in a request, and answers that before the reply has ended.
#[expect(clippy::await_holding_lock, reason = "it is what holds the reply")]
async fn answered_too_early(app: &App, message: &str, approved: bool) {
    app.thread("send", json!({ "content": message })).await;
    app.until_asked(1).await;
    {
        // The end of a reply says how the thread is doing now, and can't get past that.
        let _held = app.state.live_threads.write().unwrap();
        wants_to_push(app);
        let open = || app.state.store.list_pending_approvals().unwrap().pop();
        app.until("the agent asks", |_| open().is_some()).await;
        let answer = Json(crate::api::DecideApprovalReq { approved });
        let response = crate::api::decide_approval(State(app.state.clone()), axum::extract::Path(open().unwrap().id), answer).await;
        assert_eq!(response.into_response().status(), StatusCode::OK);
    }
}

fn needs_the_person(app: &App) -> bool {
    app.state.live_threads.read().unwrap().get(&app.thread_id).is_some_and(|live| live.0 == "approval")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_yes_while_the_reply_still_ends_is_not_lost() {
    let app = app().await;
    answered_too_early(&app, "/goal the work is pushed", true).await;
    app.until_asked(2).await;
    assert!(app.asked()[1].starts_with(crate::api::APPROVED), "{}", app.asked()[1]);
    assert!(!needs_the_person(&app));
    app.model.say("It is pushed.");
    app.model.say(MET);
    app.until_goal(GoalStatus::Met).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_no_while_the_reply_still_ends_leaves_nothing_open() {
    let app = app().await;
    answered_too_early(&app, "/goal the work is pushed", false).await;
    app.until_idle().await;
    app.until("nothing is asked any more", |a| !needs_the_person(a)).await;
    assert!(app.goal().waiting && app.goal().note.unwrap().starts_with("You said no"));
    assert_eq!(app.asked().len(), 1, "nothing goes on by itself after a no");
}

#[tokio::test]
async fn a_no_while_the_reply_of_a_helper_is_saved_stops_it() {
    let app = app_on_disk().await;
    // It is saved in two tries, with a moment between them.
    let _full = fill_the_disk(&app);
    wants_to_push(&app);
    let lane = app.helper("the page").await.unwrap();
    app.until("its reply has ended", |a| !a.state.running_lanes.read().unwrap().contains_key(&lane.id)).await;
    assert_eq!(app.lane(&lane.id).status, "running", "that isn't saved yet");
    let open = app.state.store.list_pending_approvals().unwrap();
    app.post(&format!("/api/approvals/{}/decide", open[0].id), json!({ "approved": false })).await;
    assert_eq!(app.lane(&lane.id).status, "cancelled");
    app.until("both tries are over", |a| !a.state.unsaved.lock().unwrap().is_empty()).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(app.lane(&lane.id).status, "cancelled", "it doesn't ask again");
}

#[tokio::test]
async fn what_waits_behind_a_request_goes_out_after_a_no() {
    let app = app().await;
    app.thread("send", json!({ "content": "Push it" })).await;
    app.until_asked(1).await;
    app.post(&format!("/api/projects/{}/thoughts", app.project_id), json!({ "thread_id": app.thread_id, "content": "Then rest" })).await;
    wants_to_push(&app);
    app.until("the person is asked", |a| !a.state.is_busy(&a.thread_id) && needs_the_person(a)).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(app.asked().len(), 1, "it waits for the answer");
    let open = app.state.store.list_pending_approvals().unwrap();
    app.post(&format!("/api/approvals/{}/decide", open[0].id), json!({ "approved": false })).await;
    app.until_asked(2).await;
    assert_eq!(app.asked()[1], "Then rest");
    assert!(!needs_the_person(&app));
    app.thread("stop", json!({})).await;
}

#[tokio::test]
async fn a_goal_waits_while_the_agent_asks_for_an_approval() {
    let app = app().await;
    wants_to_push(&app);
    app.thread("send", json!({ "content": "/goal the work is pushed" })).await;
    app.until("the person is asked", |a| a.state.live_threads.read().unwrap().get(&a.thread_id).is_some_and(|l| l.0 == "approval")).await;
    assert_eq!((app.goal().status, app.goal().waiting), (GoalStatus::Active, true));
    assert_eq!(app.goal().note.as_deref(), Some("The agent asks for your approval."));

    let open = app.state.store.list_pending_approvals().unwrap();
    app.post(&format!("/api/approvals/{}/decide", open[0].id), json!({ "approved": false })).await;
    assert!(app.goal().waiting && app.goal().note.unwrap().starts_with("You said no"), "nothing goes on by itself after a no");
    app.model.say("I left it on this computer.");
    app.model.say(MET);
    app.thread("send", json!({ "content": "Leave it here then" })).await;
    app.until_goal(GoalStatus::Met).await;
}

#[tokio::test]
async fn a_goal_that_needs_the_person_waits_and_goes_on_with_the_answer() {
    let app = app().await;
    app.model.say("Which account?");
    app.model.say(r#"{"result":"needs_person","reason":"It needs to know which account to use."}"#);
    app.thread("send", json!({ "content": "/goal the site is live" })).await;
    app.until("the person is asked", |a| a.state.live_threads.read().unwrap().get(&a.thread_id).is_some_and(|l| l.0 == "input")).await;
    assert_eq!((app.goal().status, app.goal().waiting), (GoalStatus::Active, true));
    app.model.say("It is live.");
    app.model.say(MET);
    app.thread("send", json!({ "content": "The second one" })).await;
    assert_eq!(app.until_goal(GoalStatus::Met).await.turns, 2);
}

#[tokio::test]
async fn a_goal_sent_while_a_turn_runs_starts_after_it_and_by_itself() {
    let app = app().await;
    app.thread("send", json!({ "content": "Tidy up" })).await;
    app.until_asked(1).await;
    for content in ["And the footer", "/goal all tests pass", "Then rest"] {
        app.post(&format!("/api/projects/{}/thoughts", app.project_id), json!({ "thread_id": app.thread_id, "content": content })).await;
    }
    let (status, _) = app.thread("steer", json!({ "content": format!("/goal {}", "x".repeat(5_000)) })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(app.state.store.goal(&app.thread_id).unwrap().is_none());
    app.model.say("Tidy.");
    app.until_asked(2).await;
    assert_eq!(app.asked()[1], "And the footer");
    app.model.say("Footer done.");
    app.until_asked(3).await;
    assert_eq!(app.goal().text, "all tests pass");
    app.model.say("Tests pass.");
    app.until_asked(4).await;
    assert_eq!(app.asked()[3], "Then rest", "the person's words come before the check");
    app.model.say("Resting.");
    app.model.say(MET);
    app.until_goal(GoalStatus::Met).await;
}

#[tokio::test]
async fn a_goal_the_agent_sets_during_its_turn_is_checked_when_it_ends() {
    let app = app().await;
    app.thread("send", json!({ "content": "Work until the tests pass" })).await;
    app.until_asked(1).await;
    let (_, set) = app.thread("goal", json!({ "text": "all tests pass", "max_minutes": 5 })).await;
    assert_eq!(set["goal"]["max_minutes"], 5);
    app.model.say("They pass.");
    app.model.say(MET);
    assert_eq!(app.until_goal(GoalStatus::Met).await.turns, 1);
    app.until_idle().await;

    // The next message leaves it behind.
    app.thread("send", json!({ "content": "Thanks" })).await;
    assert!(app.state.store.goal(&app.thread_id).unwrap().is_none());
}

#[tokio::test]
async fn an_agent_cannot_give_itself_more_room() {
    let app = app().await;
    let mut goal = Goal::new(&app.thread_id, "all tests pass").unwrap();
    (goal.turns, goal.max_turns) = (3, 4);
    app.state.store.save_goal(&goal).unwrap();
    app.thread("send", json!({ "content": "Go on" })).await;
    app.until_asked(1).await;
    app.change_goal(json!({ "status": "paused" })).await;
    app.change_goal(json!({ "status": "active" })).await;
    assert_eq!((app.goal().turns, app.goal().started_at), (3, goal.started_at));
    app.thread("send", json!({ "content": "/goal clear" })).await;
    app.thread("goal", json!({ "text": "all tests pass", "max_turns": 100 })).await;
    app.model.say("Still at it.");
    app.model.say(NOT_MET);
    let ended = app.until_goal(GoalStatus::Paused).await;
    assert_eq!((ended.turns, ended.max_turns, ended.started_at), (4, 4, goal.started_at));
}

#[tokio::test]
async fn closing_the_app_pauses_a_goal_at_work_and_leaves_a_waiting_one() {
    let app = app().await;
    let mut goal = Goal::new(&app.thread_id, "all tests pass").unwrap();
    goal.waiting = true;
    app.state.store.save_goal(&goal).unwrap();
    crate::goals::pause_cut_off(&app.state);
    assert_eq!(app.goal().status, GoalStatus::Active);
    goal.waiting = false;
    app.state.store.save_goal(&goal).unwrap();
    crate::goals::pause_cut_off(&app.state);
    assert_eq!(app.goal().note.as_deref(), Some("NB Code was closed while it was working."));

    // Going back to before it was set takes it away again.
    crate::goals::rewound(&app.state, &app.thread_id, goal.created_at + chrono::Duration::seconds(1));
    assert_eq!(app.goal().status, GoalStatus::Paused);
    crate::goals::rewound(&app.state, &app.thread_id, goal.created_at);
    assert!(app.state.store.goal(&app.thread_id).unwrap().is_none());
}

#[tokio::test]
async fn a_goal_and_a_mode_that_only_reads_end_each_other() {
    let app = app().await;
    app.choose("plan").await;
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until_asked(1).await;
    assert_eq!(app.mode(), TurnMode::Build);
    assert!(!app.asked()[0].contains("[Plan mode."));

    // Chosen while it works, the turn is finished and nothing follows it.
    app.choose("ask").await;
    assert_eq!((app.goal().status, app.goal().note.as_deref()), (GoalStatus::Paused, Some("You chose Ask mode.")));
    app.model.say("Did a bit.");
    app.until_idle().await;
    assert_eq!(app.asked().len(), 1);

    app.thread("send", json!({ "content": "/goal resume" })).await;
    app.until_asked(2).await;
    assert_eq!((app.goal().status, app.mode()), (GoalStatus::Active, TurnMode::Build));
    app.model.say("They pass.");
    app.model.say(MET);
    app.until_goal(GoalStatus::Met).await;
}

#[tokio::test]
async fn an_agent_cannot_leave_plan_mode_with_a_goal() {
    let app = app().await;
    let mut goal = Goal::new(&app.thread_id, "all tests pass").unwrap();
    goal.pause("You paused it.");
    app.state.store.save_goal(&goal).unwrap();
    app.choose("plan").await;
    let ask = async |method: reqwest::Method, path: String, body: Value| {
        let request = own_client().request(method, format!("{}{path}", app.base)).header(crate::nb_mcp::ASKER_HEADER, &app.thread_id);
        let reply = request.json(&body).send().await.unwrap();
        (reply.status(), reply.json::<Value>().await.unwrap())
    };
    let thread = |action: &str| format!("/api/threads/{}/{action}", app.thread_id);
    for (method, path, body) in [
        (reqwest::Method::POST, thread("goal"), json!({ "text": "the site is live" })),
        (reqwest::Method::PATCH, thread("goal"), json!({ "status": "active" })),
        (reqwest::Method::POST, thread("send"), json!({ "content": "/goal the site is live" })),
        (reqwest::Method::POST, thread("steer"), json!({ "content": "/goal resume" })),
        (
            reqwest::Method::POST,
            format!("/api/projects/{}/thoughts", app.project_id),
            json!({ "thread_id": app.thread_id, "content": "/goal the site is live" }),
        ),
    ] {
        let (status, refused) = ask(method, path.clone(), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(refused["error"], "Nothing is changed in Plan mode, so no goal can be worked on. Only the person can change that.");
    }
    assert_eq!((app.mode(), app.goal().text.as_str(), app.goal().status), (TurnMode::Plan, "all tests pass", GoalStatus::Paused));
    app.choose("build").await;
    assert_eq!(ask(reqwest::Method::PATCH, thread("goal"), json!({ "status": "active" })).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_queued_goal_waits_while_the_thread_only_reads() {
    let app = app().await;
    app.thread("send", json!({ "content": "Tidy up" })).await;
    app.until_asked(1).await;
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.choose("plan").await;
    app.model.say("Tidy.");
    app.until_idle().await;
    let (status, refused) = app.thread("queue/send", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["error"], "Nothing is changed in Plan mode, so no goal can be worked on. Choose Build first.");
    app.choose("build").await;
    // The turn that just ended may be the one that sends it.
    assert_eq!(app.thread("queue/send", json!({})).await.0, StatusCode::ACCEPTED);
    app.until_asked(2).await;
    assert_eq!((app.goal().text.as_str(), app.asked().len()), ("all tests pass", 2));
}

#[tokio::test]
async fn a_message_that_only_asks_for_a_plan_leaves_the_goal_for_later() {
    let app = app().await;
    // The goal's own words are no command.
    app.thread("send", json!({ "content": "/goal the /plan in the readme is done" })).await;
    app.until_asked(1).await;
    assert!(!app.asked()[0].contains("[Plan mode."), "{}", app.asked()[0]);
    app.thread("send", json!({ "content": "/plan the next release" })).await;
    app.model.say("Done.");
    app.until_asked(2).await;
    assert!(app.asked()[1].contains("[Plan mode."), "{}", app.asked()[1]);
    assert_eq!(app.goal().note.as_deref(), Some("Your last message asked to change nothing."));
    app.model.say("1. Rename it");
    app.until_idle().await;
    assert_eq!((app.asked().len(), app.mode()), (2, TurnMode::Build), "nothing is checked, and the thread keeps its mode");
}

/// Claude Code with its own goals: it checks twice in one run and is met the second time.
const CLAUDE_GOAL: &str = r#"mkdir -p config/projects/p
log() { echo "{\"type\":\"attachment\",\"attachment\":{\"type\":\"goal_status\",$1}}" >> config/projects/p/session-1.jsonl; }
say() { echo "{\"type\":\"assistant\",\"message\":{\"model\":\"m\",\"content\":[{\"type\":\"text\",\"text\":\"$1\"}]},\"parent_tool_use_id\":null}"; }
while read -r line; do
    echo "$line" >> prompt.$n
    echo '{"type":"system","subtype":"init","session_id":"session-1"}'
    case "$line" in *'"shouldQuery":false'*) echo '{"type":"result","is_error":false}'; continue;; esac
    say "working"
    echo '{"type":"user","goal_not_met":true,"message":{"content":[{"type":"text","text":"Stop hook feedback:\n[all tests pass]: 1 test fails"}]}}'
    say "done"
    until_file go.$n
    log '"met":true,"reason":"every test passes"'
    echo '{"type":"result","is_error":false}'
done"#;

#[tokio::test]
async fn claude_checks_its_own_goal_and_nobody_else_is_asked() {
    let app = app().await;
    let claude = Agent::install(&app, "claude", "claude_cli", CLAUDE_GOAL);
    let config = claude.dir.join("config").display().to_string();
    app.state.providers.write().unwrap().iter_mut().find(|p| p.id == "claude").unwrap().home_path = Some(config);
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until("its first check is counted", |a| a.state.store.goal(&a.thread_id).unwrap().is_some_and(|g| g.turns == 1)).await;
    assert_eq!(app.goal().note.as_deref(), Some("1 test fails"));
    claude.go("go.1");
    let goal = app.until_goal(GoalStatus::Met).await;
    assert_eq!((goal.turns, goal.note.as_deref()), (2, Some("every test passes")));
    assert!(claude.saw("prompt.1").contains(r#""/goal all tests pass""#));
    assert!(app.asked().is_empty());
}

#[tokio::test]
async fn a_pause_ends_the_summary_and_the_goal() {
    let app = app().await;
    let epoch = app.state.store.get_active_epoch(&app.project_id).unwrap().id;
    for n in 0..crate::compaction::AUTO_ROWS {
        let role = if n % 2 == 0 { "user" } else { "assistant" };
        let item = json!({
            "id": nb_core::new_id("msg"), "project_id": app.project_id, "epoch_id": epoch, "thread_id": app.thread_id, "role": role,
            "content": format!("line {n}"), "metadata_json": "{}", "tokens_in": 0, "tokens_out": 0, "cached_tokens": 0, "created_at": chrono::Utc::now(),
        });
        app.state.store.append_timeline(&serde_json::from_value(item).unwrap()).unwrap();
    }
    app.model.say("One.");
    app.model.say(NOT_MET);
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    // The third request is the summary that makes room for the next turn.
    app.until_asked(3).await;
    app.change_goal(json!({ "status": "paused" })).await;
    app.until("the end is told", |a| a.state.live_threads.read().unwrap()[&a.thread_id].0 != "working").await;
    assert_eq!(app.asked().len(), 3, "nothing is sent after a pause");
}

#[tokio::test]
async fn a_goal_goes_on_after_the_files_were_moved_during_its_check() {
    let app = app().await;
    app.model.say("One.");
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until_asked(2).await;
    let hold = crate::orchestrator::ThreadHold::take(&app.state, &app.thread_id).unwrap();
    app.model.say(NOT_MET);
    app.until("the check is counted", |a| a.goal().turns == 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(hold);
    app.until_asked(3).await;
    app.model.say("Two.");
    app.model.say(MET);
    app.until_goal(GoalStatus::Met).await;
}

#[tokio::test]
async fn stop_during_a_check_ends_it_at_once() {
    let app = app().await;
    app.model.say("One.");
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until_asked(2).await;
    app.thread("stop", json!({})).await;
    app.until("the thread is free", |a| a.state.live_threads.read().unwrap().get(&a.thread_id).is_none_or(|l| l.0 != "working")).await;
}

#[tokio::test]
async fn a_thread_deleted_during_a_check_leaves_nothing_behind() {
    let app = app().await;
    app.model.say("One.");
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until_asked(2).await;
    let deleted = own_client().delete(format!("{}/api/threads/{}", app.base, app.thread_id)).send().await.unwrap();
    assert!(deleted.status().is_success());
    app.model.say(NOT_MET);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!app.state.live_threads.read().unwrap().contains_key(&app.thread_id));
}

#[tokio::test]
async fn words_during_a_check_end_it_and_the_turn_they_start_is_checked() {
    let app = app().await;
    app.model.say("One.");
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until_asked(2).await;
    app.thread("send", json!({ "content": "Use bun" })).await;
    app.until_asked(3).await;
    // What the first check would say is about the time before these words. It hangs up soon.
    tokio::time::sleep(Duration::from_millis(500)).await;
    app.model.say("Used bun.");
    app.model.say(MET);
    app.until_goal(GoalStatus::Met).await;
    assert_eq!((app.goal().turns, app.asked().len()), (1, 4), "{:?}", app.said());
}

#[tokio::test]
async fn a_snoozed_thread_sleeps_until_its_goal_is_over() {
    let app = app().await;
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until_asked(1).await;
    let asleep = || app.state.store.get_thread(&app.thread_id).unwrap().unwrap().place.snoozed_until.is_some();
    app.post("/api/threads/organize", json!({ "thread_ids": [app.thread_id], "action": "snooze", "until": "finished" })).await;
    app.model.say("One.");
    app.model.say(NOT_MET);
    app.until_asked(3).await;
    assert!(asleep(), "the next turn for the goal is nobody's message");
    app.model.say("Two.");
    app.model.say(MET);
    app.until_goal(GoalStatus::Met).await;
    app.until("it comes back", |_| !asleep()).await;
}

#[tokio::test]
async fn a_goal_goes_on_when_its_turn_does_after_an_update() {
    for (paused_before, status) in [(false, GoalStatus::Active), (true, GoalStatus::Paused)] {
        let app = app().await;
        let mut goal = Goal::new(&app.thread_id, "all tests pass").unwrap();
        goal.turns = 3;
        app.state.store.save_goal(&goal).unwrap();
        let stopped_at = chrono::Utc::now().timestamp_millis();
        crate::goals::pause_cut_off(&app.state);
        let entry = serde_json::from_value(json!({
            "thread_id": app.thread_id, "project_id": app.project_id, "provider_id": "scripted", "model": "m", "effort": "high",
            "title": "T", "original_prompt": "/goal all tests pass", "progress_summary": "", "completed_tools": 0,
        }));
        // An earlier crash paused it, and the person wrote on without it.
        let stopped_at = if paused_before { stopped_at + 60_000 } else { stopped_at };
        crate::api::resume_chat(&app.state, entry.unwrap(), stopped_at, crate::api::CutOffBy::Update("1.0.0")).await;
        app.until_asked(1).await;
        assert_eq!((app.goal().status, app.goal().turns), (status, 3));
        app.model.say("They pass.");
        if status == GoalStatus::Active {
            app.model.say(MET);
            app.until_goal(GoalStatus::Met).await;
        }
    }
}

/// When Codex takes no goal, its own model is asked how it stands, in a run of its own that can do nothing but answer.
#[tokio::test]
async fn codex_is_checked_by_its_own_model_and_a_stop_ends_that_too() {
    let app = app().await;
    let answer = r#"case $n in
1) say "Two tests left.";;
2) say '{\"result\":\"not_met\",\"reason\":\"2 tests fail\"}';;
3) say "Fixed them.";;
*) echo $$ > "$work/pid"; mv "$work/pid" "$work/check"; exec sleep 60;;
esac"#;
    let codex = Agent::codex_now(&app, answer);
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until("the second check runs", |_| !codex.saw("check").is_empty()).await;
    assert_eq!((app.goal().turns, app.goal().note.as_deref()), (1, Some("2 tests fail")));
    assert!(codex.could_only_answer("args.2") && codex.could_only_answer("args.4"), "{}", codex.saw("args.2"));
    assert!(codex.saw("args.2").contains(r"[The agent wrote]\nTwo tests left."), "{}", codex.saw("args.2"));
    app.thread("stop", json!({})).await;
    // Git Bash counts its processes itself, so only it knows these numbers.
    #[cfg(unix)]
    let bash = "/bin/bash";
    #[cfg(windows)]
    let bash = nb_core::git_bash();
    let runs = |pid: &str| std::process::Command::new(bash).args(["-c", &format!("kill -0 {pid}")]).output().unwrap().status.success();
    app.until("the check is ended", |_| !runs(codex.saw("check").trim())).await;
    assert_eq!(app.goal().status, GoalStatus::Paused);
    assert!(app.asked().is_empty());
}

/// A turn that ends has the thread for a moment longer than it looks for a goal to go on with.
#[tokio::test]
async fn a_goal_resumed_in_the_last_moment_of_a_turn_goes_on() {
    let app = app_on_disk().await;
    let mut goal = Goal::new(&app.thread_id, "all tests pass").unwrap();
    goal.pause("You paused it.");
    app.state.store.save_goal(&goal).unwrap();
    app.thread("send", json!({ "content": "Where are we?" })).await;
    app.until_asked(1).await;

    // The turn takes this row away in that moment.
    app.state.store.save_running_turn(&app.thread_id, "{}").unwrap();
    let db = rusqlite::Connection::open(app.workspace.join("nb.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER resumes BEFORE DELETE ON running_turns
         BEGIN UPDATE goals SET body = json_set(body, '$.status', 'active', '$.ended_at', NULL); END",
    )
    .unwrap();
    app.model.say("Two tests left.");
    app.until_asked(2).await;
    db.execute_batch("DROP TRIGGER resumes").unwrap();
    assert!(app.asked()[1].contains("all tests pass"), "{}", app.asked()[1]);
    app.model.say("Fixed them.");
    app.model.say(MET);
    app.until_goal(GoalStatus::Met).await;
}

#[tokio::test]
async fn a_goal_set_or_resumed_while_the_files_are_moved_begins_after_that() {
    let app = app().await;
    let held = || crate::orchestrator::ThreadHold::take(&app.state, &app.thread_id).expect("no turn runs");
    let hold = held();
    let (set, ()) = tokio::join!(app.thread("goal", json!({ "text": "all tests pass", "max_turns": 3 })), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(app.asked().is_empty());
        drop(hold);
    });
    assert_eq!((set.0, set.1["goal"]["max_turns"].as_u64()), (StatusCode::OK, Some(3)));
    app.until_asked(1).await;
    app.thread("stop", json!({})).await;

    let hold = held();
    let (resumed, ()) = tokio::join!(app.change_goal(json!({ "status": "active" })), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(hold);
    });
    assert_eq!((resumed.0, resumed.1["goal"]["turns"].as_u64()), (StatusCode::OK, Some(0)));
    app.until_asked(2).await;
}

#[tokio::test]
async fn a_goal_that_cannot_go_on_is_not_shown_as_at_work() {
    let app = app().await;
    let mut goal = Goal::new(&app.thread_id, "all tests pass").unwrap();
    goal.pause("You paused it.");
    app.state.store.save_goal(&goal).unwrap();
    app.state.providers.write().unwrap().iter_mut().for_each(|provider| provider.enabled = false);
    let (status, refused) = app.change_goal(json!({ "status": "active" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let goal = app.goal();
    assert!(goal.status == GoalStatus::Paused && goal.note.unwrap().starts_with("The agent could not go on"));
}

#[tokio::test]
async fn a_goal_that_waited_for_room_goes_on_long_after_nb_code_was_closed() {
    let app = app().await;
    app.model.say("Two tests left.");
    app.model.say(MET);
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    let mut goal = app.until_goal(GoalStatus::Met).await;
    app.until_idle().await;
    // In a thread that nobody wrote in since then.
    let made = app.post(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "Old" })).await.1;
    let old = made["thread"]["id"].as_str().unwrap().to_string();
    let then = chrono::Utc::now() - chrono::Duration::minutes(10);
    (goal.status, goal.note, goal.ended_at) = (GoalStatus::Paused, Some(crate::goals::MAKES_ROOM.into()), Some(then));
    (goal.id, goal.thread_id) = ("goal_old".into(), old.clone());
    app.state.store.save_goal(&goal).unwrap();
    let cut_off = json!({
        "thread_id": old, "project_id": app.project_id, "provider_id": "scripted", "model": "m", "effort": "medium",
        "max_output_tokens": null, "original_prompt": "all tests pass", "progress_summary": "", "completed_tools": 0,
    });
    let waits = json!({ "kind": crate::compaction::MAKING_ROOM, "goes_on": cut_off }).to_string();
    let mut note = app.timeline().pop().unwrap();
    (note.role, note.metadata_json) = ("epoch_divider".into(), waits);
    (note.id, note.thread_id, note.created_at) = ("msg_waits".into(), Some(old.clone()), then);
    app.state.store.append_timeline(&note).unwrap();

    app.model.say(&format!("## Goal\n{}", "Make all tests pass. ".repeat(12)));
    app.model.say("Fixed them.");
    app.model.say(MET);
    crate::api::go_on_with_those_that_wait(&app.state).await;
    let status = |app: &App| app.state.store.goal(&old).unwrap().unwrap().status;
    app.until("the old goal is met", |app| status(app) == GoalStatus::Met).await;
}

#[tokio::test]
async fn tracker_goal_rejects_a_false_finish_and_waits_for_the_worker_return() {
    let app = app().await;
    app.state.store.set_project_master(&app.project_id, Some(&app.thread_id)).unwrap();
    app.state
        .store
        .set_mission(
            &app.project_id,
            &json!({
                "action":"start","vision":"Shared world","milestone":"Arrival","acceptance":"Two clients can join","revision":0,"capacity":1
            }),
        )
        .unwrap()
        .unwrap();
    let m = app.state.store.mission(&app.project_id).unwrap().unwrap();
    app.state
        .store
        .swarm_tool(
            &app.project_id,
            &nb_core::SwarmCaller::default(),
            "nb_swarm_claim",
            &json!({"action":"create_subtask","title":"Connect","verify_cmd":"Join"}),
        )
        .unwrap()
        .unwrap();
    app.state.store.reserve_mission(&app.project_id, Some(&app.thread_id), "Connect").unwrap().unwrap().bind("lane_town").unwrap();
    app.model.say("Finished.");
    app.model.say(MET);
    let command = format!("/goal {}", m["work_goal"].as_str().unwrap());
    let (status, _) = app.thread("send", json!({"content":command})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    app.until("waiting for a return", |a| {
        a.state.live_threads.read().unwrap().get(&a.thread_id).is_some_and(|(_, s)| s == "Waiting for project work")
    })
    .await;
    assert_eq!(app.goal().status, GoalStatus::Active);
    let provider = crate::goals::run_for_agent(&app.state, &app.goal(), &command);
    assert!(!(provider.go_on)("Still waiting for the worker"));
    assert_eq!(app.goal().turns, 1);
    assert_eq!(app.model.prompts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn project_run_yields_to_assignment_before_workers_and_expires_while_waiting() {
    let app = app().await;
    let store = &app.state.store;
    store.set_project_master(&app.project_id, Some(&app.thread_id)).unwrap();
    store
        .set_mission(
            &app.project_id,
            &json!({
                "action":"start","vision":"Shared world","milestone":"Arrival","acceptance":"Join","revision":0,"capacity":1
            }),
        )
        .unwrap()
        .unwrap();
    let mut goal = Goal::new(&app.thread_id, "Earlier wording of this project's goal").unwrap();
    goal.project_revision = Some(1);
    store.save_goal(&goal).unwrap();
    assert!(!store.mission_busy(&app.project_id));
    // This is the continuation callback used by both CLI providers.
    let native = crate::goals::run_for_agent(&app.state, &goal, "Continue");
    assert!(!(native.go_on)("Finish planning"));
    assert_eq!(app.goal().turns, 0);
    assert!(!crate::project_work::held(&app.state, &app.thread_id));
    goal.started_at = chrono::Utc::now() - chrono::Duration::minutes(i64::from(goal.max_minutes) + 1);
    store.save_goal(&goal).unwrap();
    assert!(crate::project_work::held(&app.state, &app.thread_id));
    assert_eq!(app.goal().status, GoalStatus::Paused);
    assert!(app.goal().note.as_deref().unwrap().contains("limit"));
    store.clear_goal(&app.thread_id).unwrap();
    assert!(crate::project_work::held(&app.state, &app.thread_id));
}
