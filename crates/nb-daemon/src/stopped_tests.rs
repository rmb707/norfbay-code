//! A chat the person stopped stays stopped. Nothing but the person sets it going again, and nothing sent to it is lost.
use super::*;
use crate::nb_mcp::{ASKER_HEADER, send_to_thread};
use nb_core::TurnMode;

pub(super) const KEPT: &str = "stopped by the person, message kept";

impl App {
    /// The person stops the chat while its agent works.
    async fn is_stopped_at_work(&self) {
        self.thread("send", json!({ "content": "Build the page" })).await;
        self.until_asked(1).await;
        assert_eq!(self.thread("stop", json!({})).await.1["stopped"], true);
    }

    pub(super) fn kept(&self) -> Vec<String> {
        let kept = self.state.store.list_queued_thoughts_for_thread(&self.project_id, &self.thread_id).unwrap();
        kept.into_iter().map(|message| message.content).collect()
    }

    /// Long enough for the agent to begin, if it did.
    pub(super) async fn stays_stopped(&self, asked: usize, after: &str) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let times = self.model.prompts.lock().unwrap().len();
        assert_eq!((times, self.state.is_busy(&self.thread_id)), (asked, false), "after {after}: {:?}", self.said());
        assert!(self.is_marked(&self.thread_id), "after {after}");
    }

    pub(super) fn is_marked(&self, thread: &str) -> bool {
        serde_json::to_value(self.state.store.get_thread(thread).unwrap().unwrap()).unwrap()["stopped_by_person"] == true
    }

    /// The person writes, and the agent has to hear all of this in this order.
    async fn goes_on_with(&self, words: &str, order: &[&str]) {
        let asked = self.model.prompts.lock().unwrap().len();
        let (status, sent) = self.thread("send", json!({ "content": words })).await;
        assert_eq!((status, &sent["started"]), (StatusCode::ACCEPTED, &json!(true)), "{sent}");
        self.until_asked(asked + 1).await;
        let prompt = self.prompt(asked);
        let at: Vec<_> = order.iter().chain([&words]).map(|part| prompt.find(part)).collect();
        assert!(at.iter().all(Option::is_some) && at.is_sorted(), "{at:?} in {prompt}");
        assert!(self.kept().is_empty() && !self.is_marked(&self.thread_id));
    }

    /// Asks the way the tools of an agent do.
    async fn by_tool(&self, method: reqwest::Method, path: &str, body: Value) -> (StatusCode, Value) {
        let another = self.post(&format!("/api/projects/{}/threads", self.project_id), json!({ "title": "Another" })).await.1;
        let id = another["thread"]["id"].as_str().unwrap();
        let request = own_client().request(method, format!("{}{path}", self.base)).header(ASKER_HEADER, id);
        let reply = request.json(&body).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap_or_default())
    }

    /// Its agent waits for a yes to "Go on".
    fn wants_a_yes(&self, id: &str) {
        let request = ApprovalRequest {
            id: id.into(),
            project_id: self.project_id.clone(),
            thread_id: Some(self.thread_id.clone()),
            lane_id: None,
            tool_name: "run_command".into(),
            canonical_args_json: "{}".into(),
            observation_digest: None,
            call_digest: "d".into(),
            reason: "Go on".into(),
            status: "pending".into(),
            created_at: chrono::Utc::now(),
            decided_at: None,
        };
        self.state.store.create_approval(&request).unwrap();
    }

    async fn led_thread(&self, title: &str) -> String {
        let body = json!({ "title": title, "provider_id": "scripted", "model": "m", "led_by": self.thread_id });
        let made = self.post(&format!("/api/projects/{}/threads", self.project_id), body).await.1;
        made["thread"]["id"].as_str().unwrap().into()
    }
}

#[tokio::test]
async fn messages_of_agents_wait_in_order_until_the_person_goes_on() {
    let app = app().await;
    app.is_stopped_at_work().await;
    for when_busy in ["deliver", "steer", "queue"] {
        let body = json!({ "content": format!("[From Map Master]: news by {when_busy}") });
        let sent = send_to_thread(&app.base, &app.thread_id, body, when_busy).await.unwrap();
        assert_eq!((&sent["note"], &sent["started"]), (&json!(KEPT), &Value::Null), "{when_busy}: {sent}");
        app.stays_stopped(1, when_busy).await;
    }
    assert_eq!(app.kept(), ["deliver", "steer", "queue"].map(|how| format!("[From Map Master]: news by {how}")));

    app.goes_on_with("Go on", &["news by deliver", "news by steer", "news by queue", "[From the person]: "]).await;
    app.model.say("Done.");
    app.until_idle().await;
    assert_eq!(app.model.prompts.lock().unwrap().len(), 2, "all of it was one message");

    // Now it is like any other chat again.
    let sent = send_to_thread(&app.base, &app.thread_id, json!({ "content": "[From Map Master]: more" }), "deliver").await.unwrap();
    assert_eq!(sent["started"], true, "{sent}");
    app.until_asked(3).await;
}

#[tokio::test]
async fn a_command_line_agent_hears_what_was_kept_in_the_session_it_had() {
    let app = app().await;
    let claude = Agent::install(&app, "claude", "claude_cli", CLAUDE);
    app.thread("send", json!({ "content": "build the page" })).await;
    app.until("Claude is at work", |a| a.state.get_active_run(&a.thread_id).is_some_and(|r| r.text == "reply 1")).await;
    app.thread("stop", json!({})).await;
    for news in ["the tests moved", "the header is blue"] {
        send_to_thread(&app.base, &app.thread_id, json!({ "content": format!("[From Map Master]: {news}") }), "deliver").await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!claude.dir.join("run.2").exists());

    for file in ["reads.2", "go.2"] {
        claude.go(file);
    }
    app.thread("send", json!({ "content": "go on" })).await;
    app.until("it is answered", |a| a.said().contains(&"reply 2".into()) && !a.state.is_busy(&a.thread_id)).await;
    let (args, heard) = (claude.saw("args.2"), claude.saw("prompt.2"));
    assert!(args.contains("--resume\nsession-1\n"), "{args}");
    let at = ["the tests moved", "the header is blue", "[From the person]: go on"].map(|text| heard.find(text));
    assert!(at.iter().all(Option::is_some) && at.is_sorted() && !heard.contains("build the page"), "{heard}");
    assert!(app.kept().is_empty() && !claude.dir.join("run.3").exists());
}

#[tokio::test]
async fn no_agent_can_set_it_going_again() {
    let app = app().await;
    let goal = json!({ "text": "all tests pass" });
    let (thread, project) = (format!("/api/threads/{}", app.thread_id), format!("/api/projects/{}", app.project_id));
    app.is_stopped_at_work().await;
    let (post, patch) = (reqwest::Method::POST, reqwest::Method::PATCH);
    for (method, path, body) in [
        (&post, format!("{thread}/send"), json!({ "content": "one", "by_agent": false, "stopped_by_person": false })),
        (&post, format!("{thread}/steer"), json!({ "content": "[From the person]: two", "never_stop": true })),
        (&post, format!("{thread}/message"), json!({ "content": "three" })),
        (&post, format!("{project}/thoughts"), json!({ "thread_id": app.thread_id, "content": "four" })),
        (&post, format!("{thread}/queue/send"), json!({ "content": "" })),
        (&post, format!("{thread}/send"), json!({ "content": "@review look at it" })),
        (&post, format!("{thread}/send"), json!({ "content": "/goal all tests pass" })),
        (&post, format!("{thread}/send"), json!({ "content": "/goal resume" })),
        (&post, format!("{thread}/goal"), goal),
        (&patch, format!("{thread}/goal"), json!({ "status": "active" })),
        (&post, format!("{thread}/retry"), json!({})),
        (&patch, thread.clone(), json!({ "status": "active", "stopped_by_person": false, "title": "T" })),
        (&post, format!("{thread}/stop"), json!({ "stopped_by": "leader" })),
    ] {
        let (_, answer) = app.by_tool(method.clone(), &path, body.clone()).await;
        app.stays_stopped(1, &format!("{path} {body}: {answer}")).await;
    }
    let kept = ["one", "[From the person]: two", "three", "four", "@review look at it", "/goal all tests pass"];
    assert_eq!(app.kept(), kept);
    assert!(app.state.store.lanes_of_thread(&app.thread_id).unwrap().is_empty(), "no helper was called either");

    // With the tools, also from outside NB Code, where nothing says which chat asks.
    for (tool, args) in [
        ("nb_thread_send", json!({ "thread_id": app.thread_id, "content": "five" })),
        ("nb_goal", json!({ "thread_id": app.thread_id, "action": "set", "goal": "all tests pass" })),
        ("nb_thread_manage", json!({ "thread_id": app.thread_id, "action": "restore" })),
        ("nb_thread_manage", json!({ "thread_id": app.thread_id, "action": "wake" })),
        ("nb_thread_stop", json!({ "thread_id": app.thread_id, "stopped_by": "person" })),
    ] {
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": args } });
        crate::nb_mcp::handle_mcp_message(&app.base, false, &Default::default(), call).await.unwrap();
        app.stays_stopped(1, tool).await;
    }
}

#[tokio::test]
async fn everything_the_person_does_there_sets_it_going_again() {
    let project = |app: &App, action: &str| format!("/api/projects/{}/{action}", app.project_id);
    for way in ["send", "steer", "thoughts", "queue/send", "input", "approval", "goal", "message"] {
        let app = app().await;
        app.is_stopped_at_work().await;
        send_to_thread(&app.base, &app.thread_id, json!({ "content": "[From Map Master]: news" }), "deliver").await.unwrap();
        app.stays_stopped(1, way).await;
        let content = json!({ "content": "Go on" });
        let status = match way {
            "thoughts" => app.post(&project(&app, way), json!({ "thread_id": app.thread_id, "content": "Go on" })).await.0,
            "input" => app.thread(way, json!({ "answer": "Go on" })).await.0,
            "goal" => app.thread(way, json!({ "text": "Go on" })).await.0,
            "message" => {
                let url = format!("{}/api/threads/{}/message", app.base, app.thread_id);
                own_client().post(url).json(&content).send().await.unwrap().status()
            }
            "approval" => {
                app.wants_a_yes("appr_stopped");
                app.post("/api/approvals/appr_stopped/decide", json!({ "approved": true })).await.0
            }
            _ => app.thread(way, content).await.0,
        };
        assert!(status.is_success(), "{way}: {status}");
        app.until_asked(2).await;
        let words = if way == "queue/send" { "news" } else { "Go on" };
        assert!(app.prompt(1).contains(words), "{way}: {}", app.prompt(1));
        assert!(!app.is_marked(&app.thread_id), "{way}");
        app.model.say("Done.");
        if ["goal", "message"].contains(&way) {
            // These begin with a reply of their own.
            app.until_asked(3).await;
            assert!(app.model.prompts.lock().unwrap().iter().any(|prompt| prompt.contains("news")), "{way}");
        }
        app.until("nothing waits any more", |a| a.kept().is_empty()).await;
    }
}

#[tokio::test]
async fn a_yes_that_arrives_after_the_stop_does_not_set_it_going_again() {
    let app = app().await;
    app.thread("send", json!({ "content": "Build the page" })).await;
    app.until_asked(1).await;
    app.wants_a_yes("appr_late");
    assert_eq!(app.thread("stop", json!({})).await.1["stopped"], true);
    assert_eq!(app.post("/api/approvals/appr_late/decide", json!({ "approved": true })).await.0, StatusCode::CONFLICT);
    app.stays_stopped(1, "a late yes").await;
}

#[tokio::test]
async fn a_chat_that_only_waits_asks_for_nothing_once_it_is_stopped() {
    let app = app().await;
    let mark = || app.state.live_threads.read().unwrap().get(&app.thread_id).map(|(mark, _)| mark.clone());
    for (asks, stays) in [("approval", None), ("input", None), ("error", Some("error"))] {
        app.state.set_thread_activity(&app.thread_id, asks, "It waits");
        assert_eq!(app.thread("stop", json!({ "cascade": true })).await.1["stopped"], false);
        assert_eq!(mark().as_deref(), stays, "{asks}");
    }
}

#[tokio::test]
async fn a_late_answer_only_reaches_the_reply_that_asked() {
    let app = app().await;
    let says = async |words: &str, asked: usize| {
        app.thread("send", json!({ "content": "Go on" })).await;
        app.until_asked(asked).await;
        app.model.say(words);
        app.until("the reply is over", |a| !a.state.is_busy(&a.thread_id)).await;
        crate::api::last_reply_of(&app.state, &app.thread_id).unwrap().id
    };
    let metres = says("Use metres?", 1).await;
    let delete = says("Delete the old database?", 2).await;
    assert_ne!(metres, delete);
    assert_eq!(app.thread("input", json!({ "answer": "Yes", "reply_id": metres })).await.0, StatusCode::CONFLICT);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(app.model.prompts.lock().unwrap().len(), 2, "the agent heard nothing");
    app.state.store.set_stopped_by_person(&app.thread_id, true).unwrap();
    assert_eq!(app.thread("input", json!({ "answer": "Yes", "reply_id": delete })).await.0, StatusCode::CONFLICT);
    app.stays_stopped(2, "a late answer").await;
    app.state.store.set_stopped_by_person(&app.thread_id, false).unwrap();
    assert!(app.thread("input", json!({ "answer": "No, keep it", "reply_id": delete })).await.0.is_success());
    app.until_asked(3).await;
    assert!(app.prompt(2).contains("No, keep it"));
}

#[tokio::test]
async fn two_devices_that_approve_a_plan_at_once_start_it_once() {
    let app = app().await;
    let thread = app.state.store.get_thread(&app.thread_id).unwrap().unwrap();
    for round in 0..20 {
        crate::plan_mode::record_plan(&app.state, &thread, &format!("msg_{round}"), "# Move the data\n1. Edit `src/db.rs`", false);
        let plan = app.state.store.latest_plan_for_thread(&thread.id).unwrap().unwrap();
        let path = format!("/api/threads/{}/plans/{}/approve", thread.id, plan.id);
        let (one, other) = tokio::join!(app.post(&path, json!({})), app.post(&path, json!({})));
        let started = [&one, &other].iter().filter(|reply| reply.0 == StatusCode::OK).count();
        assert_eq!(started, 1, "round {round}: {one:?} {other:?}");
        assert_eq!(app.state.store.get_plan(&plan.id).unwrap().unwrap().state, nb_core::plans::PlanState::Executing, "round {round}");
        app.until_asked(round + 1).await;
        app.thread("stop", json!({})).await;
        app.until("it ended", |a| !a.state.is_busy(&a.thread_id)).await;
    }
}

#[tokio::test]
async fn a_broadcast_says_that_the_message_was_kept() {
    let app = app().await;
    let page = app.led_thread("The page").await;
    app.post(&format!("/api/threads/{page}/stop"), json!({ "stopped_by": "person" })).await;
    let path = format!("/api/threads/{}/broadcast", app.thread_id);
    for when_busy in ["deliver", "steer", "queue"] {
        let body = json!({ "content": "[From T]: hurry", "when_busy": when_busy });
        let (_, sent) = app.by_tool(reqwest::Method::POST, &path, body).await;
        assert_eq!(sent["sent"][0]["status"], KEPT, "{when_busy}: {sent}");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(app.model.prompts.lock().unwrap().is_empty() && app.is_marked(&page));

    let (_, sent) = app.post(&path, json!({ "content": "Go on", "when_busy": "queue" })).await;
    assert_eq!(sent["sent"][0]["status"], "delivered", "the person's own message: {sent}");
    app.until_asked(1).await;
}

#[tokio::test]
async fn threads_go_on_under_a_stopped_master_and_their_reports_wait_for_the_person() {
    let app = app().await;
    app.state.store.set_thread_mode(&app.thread_id, Some(TurnMode::Lead), None, None).unwrap();
    crate::leading::watch(app.state.clone());
    let (page, menu) = (app.led_thread("The page").await, app.led_thread("The menu").await);
    for (at, thread) in [&page, &menu].into_iter().enumerate() {
        app.post(&format!("/api/threads/{thread}/send"), json!({ "content": "Build it" })).await;
        app.until_asked(at + 1).await;
    }
    app.thread("send", json!({ "content": "How is it going?" })).await;
    app.until_asked(3).await;
    app.thread("stop", json!({ "stopped_by": "person" })).await;
    assert!(app.state.is_busy(&page) && app.state.is_busy(&menu), "they are not what was stopped");

    app.model.say("The page is built.");
    app.until("the first report is kept", |a| a.kept().len() == 1).await;
    // Whoever still waits for its answer is asked for in the same way.
    let asked = own_client().post(format!("{}/api/threads/{menu}/ask", app.base));
    let asked = tokio::spawn(asked.json(&json!({ "question": "Which colour?", "timeout_secs": 60 })).send());
    app.until("the question is kept", |a| a.kept().len() == 2).await;
    app.stays_stopped(3, "both reports").await;
    let kept = app.kept();
    assert!(kept[0].contains("The page is built.") || kept[0].contains("The menu"), "{kept:?}");
    assert!(kept.iter().any(|report| report.contains("Which colour?")), "{kept:?}");
    let order: Vec<&str> = kept.iter().map(String::as_str).collect();
    app.goes_on_with("What did they say?", &order).await;
    asked.abort();
}

#[tokio::test]
async fn whoever_leads_a_stopped_leader_hears_that_the_person_stopped_it() {
    let app = app().await;
    crate::leading::watch(app.state.clone());
    let (shop, cart) = (app.led_thread("The shop").await, app.led_thread("The cart").await);
    app.state.store.set_leader(&cart, Some(&shop)).unwrap();
    for (at, thread) in [&shop, &cart].into_iter().enumerate() {
        app.post(&format!("/api/threads/{thread}/send"), json!({ "content": "Build it" })).await;
        app.until_asked(at + 1).await;
    }
    app.post(&format!("/api/threads/{shop}/stop"), json!({})).await;
    // Until the model has noticed that nobody waits for the shop any more.
    tokio::time::sleep(Duration::from_millis(200)).await;
    app.model.say("The cart is built.");
    app.until_asked(3).await;
    assert!(app.prompt(2).contains("[@The shop]") && app.prompt(2).contains("The person stopped me"), "{}", app.prompt(2));
    let kept = app.state.store.list_queued_thoughts_for_thread(&app.project_id, &shop).unwrap();
    assert!(kept.len() == 1 && kept[0].content.contains("The cart is built."), "{kept:?}");
}

#[tokio::test]
async fn stop_all_stops_and_keeps_stopped_what_is_below() {
    let app = app().await;
    crate::leading::watch(app.state.clone());
    let page = app.led_thread("The page").await;
    app.post(&format!("/api/threads/{page}/send"), json!({ "content": "Build it" })).await;
    app.until_asked(1).await;
    let answer = app.thread("stop", json!({ "cascade": true, "stopped_by": "person" })).await.1;
    assert_eq!(answer["stopped_threads"], json!([page]));
    let sent = send_to_thread(&app.base, &page, json!({ "content": "[From T]: go on" }), "deliver").await.unwrap();
    assert_eq!(sent["note"], KEPT, "{sent}");
    app.stays_stopped(1, "the end of the thread below").await;
}

#[tokio::test]
async fn stop_also_ends_the_helpers_and_the_background_work_of_the_chat() {
    let app = app().await;
    let claude = Agent::install(&app, "claude", "claude_cli", BUILDS);
    crate::background::watch(app.state.clone());
    let helper = app.helper("the footer").await.unwrap();
    app.until_asked(1).await;
    app.thread("send", json!({ "content": "build it" })).await;
    app.until("the build is left running", |a| !a.state.is_busy(&a.thread_id) && nb_providers::has_background_work(&a.thread_id)).await;

    app.thread("stop", json!({})).await;
    assert_eq!(app.lane(&helper.id).status, "cancelled");
    assert!(!nb_providers::has_background_work(&app.thread_id));
    claude.go("built");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(app.said(), ["build it", "started 1"], "and nobody goes on for them");
    assert!(!claude.dir.join("run.2").exists());
}

#[tokio::test]
async fn a_background_task_that_ended_at_that_moment_does_not_wake_it() {
    let app = app().await;
    app.is_stopped_at_work().await;
    let thread = app.state.store.get_thread(&app.thread_id).unwrap().unwrap();
    crate::background::go_on(app.state.clone(), thread, vec!["Build the app".into()]).await;
    app.stays_stopped(1, "the end of a background task").await;
    assert_eq!(app.kept(), ["[From NB Code]: Finished in the background: Build the app"]);
    app.goes_on_with("Go on", &["Build the app", "[From the person]: "]).await;
}

#[tokio::test]
async fn a_late_helper_does_not_wake_it() {
    let app = app().await;
    app.is_stopped_at_work().await;
    let refused = app.helper("the header").await.unwrap_err().to_string();
    assert_eq!(refused, "It was stopped before it began.");
    // As if this one had begun just before that, and nobody had found it.
    app.state.store.set_stopped_by_person(&app.thread_id, false).unwrap();
    app.helper("the footer").await.unwrap();
    app.state.store.set_stopped_by_person(&app.thread_id, true).unwrap();
    app.until("the helper is at work", |a| a.model.prompts.lock().unwrap().iter().any(|asked| asked.contains("the footer"))).await;
    app.model.say("The footer is done.");
    app.until("its answer is kept", |a| !a.kept().is_empty()).await;
    app.stays_stopped(2, "the end of a helper").await;
    app.goes_on_with("Now the header", &["The footer is done.", "[From the person]: "]).await;
}

#[tokio::test]
async fn a_retry_that_was_planned_does_not_wake_it() {
    let app = app().await;
    app.model.answer(StatusCode::OK, "data: {\"error\":{\"message\":\"Too many requests\"}}\n\n");
    app.thread("send", json!({ "content": "Build the page" })).await;
    app.until("it waits for another try", |a| crate::retries::waits(&a.state, &a.thread_id) && !a.state.is_busy(&a.thread_id)).await;
    let retry = app.state.store.retry(&app.thread_id).unwrap().unwrap();
    app.thread("stop", json!({})).await;
    // As if the refusal had been written down a moment later.
    app.state.store.save_retry(&retry).unwrap();
    crate::retries::tick(&app.state, chrono::Utc::now() + chrono::TimeDelta::days(40)).await;
    app.stays_stopped(1, "the time of the next try").await;
}

#[tokio::test]
async fn who_ends_the_wait_for_another_try_stops_the_chat() {
    let app = app().await;
    app.model.answer(StatusCode::OK, "data: {\"error\":{\"message\":\"Too many requests\"}}\n\n");
    app.thread("send", json!({ "content": "Build the page" })).await;
    app.until("it waits for another try", |a| crate::retries::waits(&a.state, &a.thread_id) && !a.state.is_busy(&a.thread_id)).await;
    let path = format!("/api/threads/{}/retry", app.thread_id);
    app.by_tool(reqwest::Method::DELETE, &path, json!({})).await;
    assert!(!app.is_marked(&app.thread_id), "an agent did it");
    own_client().delete(format!("{}{path}", app.base)).send().await.unwrap();
    send_to_thread(&app.base, &app.thread_id, json!({ "content": "[From Map Master]: news" }), "deliver").await.unwrap();
    app.stays_stopped(1, "a message").await;
}

#[tokio::test]
async fn news_of_a_pull_request_does_not_wake_it() {
    let it = Watched::new("watch/stopped", None).await;
    it.app.thread("stop", json!({})).await;
    it.now(a_failed_check);
    it.look().await;
    it.look().await;
    it.app.stays_stopped(0, "a failed check").await;
    let kept = it.app.kept();
    assert!(kept.len() == 1 && kept[0].starts_with("[From NB Code]: ") && kept[0].contains("CI / test"), "{kept:?}");
    it.app.goes_on_with("Look at that", &["CI / test", "[From the person]: "]).await;
}

#[tokio::test]
async fn a_goal_does_not_go_on() {
    let app = app().await;
    app.thread("send", json!({ "content": "/goal all tests pass" })).await;
    app.until_asked(1).await;
    app.thread("stop", json!({})).await;
    let goal = || app.state.store.goal(&app.thread_id).unwrap().unwrap();
    assert_eq!(goal().status, nb_core::goals::GoalStatus::Paused);
    // As if its check had ended a moment later.
    assert!(crate::goals::begin_again(&app.state, &goal()).await.is_err());
    app.stays_stopped(1, "the check of the goal").await;
}

#[tokio::test]
async fn the_queue_behind_the_stopped_reply_waits_too() {
    let app = app().await;
    app.thread("send", json!({ "content": "Build the page" })).await;
    app.until_asked(1).await;
    send_to_thread(&app.base, &app.thread_id, json!({ "content": "[From Map Master]: first" }), "queue").await.unwrap();
    app.thread("send", json!({ "content": "and the footer" })).await;
    app.thread("stop", json!({})).await;
    crate::api::send_queued_later(app.state.clone(), app.thread_id.clone());
    app.stays_stopped(1, "its files were moved").await;
    app.goes_on_with("Go on", &["first", "[From the person]: and the footer"]).await;
}

#[tokio::test]
async fn an_automation_keeps_its_prompt_there_and_goes_on_with_chats_of_its_own() {
    let app = app().await;
    let make = async |more: Value| {
        let mut body = json!({
            "project_id": app.project_id, "title": "Triage", "prompt": "Look at it", "provider_id": "scripted", "model": "m",
            "schedule": { "kind": "interval", "minutes": 60 },
        });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        app.post("/api/automations", body).await.1["automation"]["id"].as_str().unwrap().to_string()
    };
    let same = make(json!({ "thread_mode": "continue" })).await;
    let run = async |id: &str| app.post(&format!("/api/automations/{id}/run"), json!({})).await;
    let now = |id: &str| app.state.store.get_automation(id).unwrap().unwrap();
    run(&same).await;
    app.until_asked(1).await;
    let thread = now(&same).last_thread_id.unwrap();
    app.post(&format!("/api/threads/{thread}/stop"), json!({})).await;
    let mut looks = crate::automation_triggers::Looks::default();
    for _ in 0..2 {
        crate::automations::tick(&app.state, &mut looks).await.unwrap();
        run(&same).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(app.model.prompts.lock().unwrap().len(), 1);
    let kept = app.state.store.list_queued_thoughts_for_thread(&app.project_id, &thread).unwrap();
    assert_eq!(kept.iter().map(|it| it.content.as_str()).collect::<Vec<_>>(), ["[From the automation “Triage”]: Look at it"], "once");
    let last = now(&same).latest_run().unwrap().clone();
    assert_eq!((last.status.as_str(), last.error.as_deref()), ("failed", Some(KEPT)));

    let own = make(json!({ "title": "Fresh" })).await;
    run(&own).await;
    app.until_asked(2).await;
}

#[tokio::test]
async fn an_update_goes_on_with_what_ran_and_not_with_what_the_person_stopped() {
    let entry = |app: &App| {
        let entry = json!({
            "thread_id": app.thread_id, "project_id": app.project_id, "provider_id": "scripted", "model": "m", "effort": "high",
            "title": "T", "original_prompt": "build the page", "progress_summary": "", "completed_tools": 0,
        });
        serde_json::from_value(entry).unwrap()
    };
    for stopped in [false, true] {
        let app = app().await;
        if stopped {
            app.thread("stop", json!({})).await;
        }
        crate::api::resume_chat(&app.state, entry(&app), 0, crate::api::CutOffBy::Update("9.9.9")).await;
        if stopped {
            app.stays_stopped(0, "an update").await;
            assert!(app.said().is_empty(), "{:?}", app.said());
        } else {
            app.until_asked(1).await;
        }
    }
}

#[tokio::test]
async fn it_stays_stopped_and_keeps_its_messages_after_a_restart() {
    let app = app_on_disk().await;
    app.is_stopped_at_work().await;
    send_to_thread(&app.base, &app.thread_id, json!({ "content": "[From Map Master]: news" }), "deliver").await.unwrap();
    crate::api::recover_interrupted_turns(&app.state);
    let again = nb_core::Store::open(&app.workspace.join("nb.sqlite")).unwrap();
    let thread = serde_json::to_value(again.get_thread(&app.thread_id).unwrap().unwrap()).unwrap();
    assert_eq!(thread["stopped_by_person"], true);
    assert_eq!(again.list_queued_thoughts_for_thread(&app.project_id, &app.thread_id).unwrap().len(), 1);
    let (copy, _) = again.fork_thread(&app.thread_id, None, None).unwrap();
    assert!(serde_json::to_value(copy).unwrap()["stopped_by_person"].is_null(), "a copy is a chat of its own");
}

#[tokio::test]
async fn a_chat_that_an_agent_stopped_or_that_ended_by_itself_still_hears_others() {
    for how in ["an agent stops it", "a leader stops it", "it ends"] {
        let app = app().await;
        app.thread("send", json!({ "content": "Build the page" })).await;
        app.until_asked(1).await;
        let stop = format!("/api/threads/{}/stop", app.thread_id);
        match how {
            // The way its browser would, without saying that it isn't the person.
            "an agent stops it" => drop(app.by_tool(reqwest::Method::POST, &stop, json!({ "stopped_by": "person" })).await),
            "a leader stops it" => drop(app.post(&stop, json!({ "stopped_by": "leader" })).await),
            _ => app.model.say("Done."),
        }
        app.until_idle().await;
        assert!(!app.is_marked(&app.thread_id), "{how}");
        let sent = send_to_thread(&app.base, &app.thread_id, json!({ "content": "[From Map Master]: news" }), "deliver").await.unwrap();
        assert_eq!(sent["started"], true, "{how}: {sent}");
        app.until_asked(2).await;
    }
}

#[tokio::test]
async fn a_migrated_pre_update_stopped_chat_keeps_agent_messages() {
    let (mut state, project, _) = make_test_state();
    let folder = std::env::temp_dir().join(nb_core::new_id("nb-mig-stopped"));
    std::fs::create_dir(&folder).unwrap();
    let db = folder.join("nb.sqlite");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(include_str!("../../nb-core/src/testdata/0.15.0.sql")).unwrap();
    let now = "2026-12-01T00:00:00+00:00";
    conn.execute(
        "INSERT INTO projects (id, title, workspace_root, default_provider, default_model, default_effort, autonomy_policy, created_at, updated_at)
         VALUES ('proj_old', 'Old', ?1, 'scripted', 'm', 'low', 'propose', ?2, ?2)",
        rusqlite::params![folder.display().to_string(), now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO epochs (id, project_id, epoch_number, status, prefix_hash, created_at)
         VALUES ('epoch_old', 'proj_old', 1, 'active', '', ?1)",
        [now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads (id, project_id, title, provider_id, model, effort, created_at, updated_at)
         VALUES ('thr_old_stopped', 'proj_old', 'Stopped before update', 'scripted', 'm', 'low', ?1, ?1)",
        [now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, metadata_json, created_at)
         VALUES ('msg_old_stopped', 'proj_old', 'epoch_old', 'thr_old_stopped', 'assistant', 'Halfway', '{\"stopped_by_user\":true}', ?1)",
        [now],
    )
    .unwrap();
    drop(conn);

    Arc::get_mut(&mut state).unwrap().store = nb_core::Store::open(&db).unwrap();
    let mut app = app_with(state, project, folder).await;
    app.project_id = "proj_old".into();
    app.thread_id = "thr_old_stopped".into();
    assert!(app.is_marked(&app.thread_id), "migration must mark the pre-update stopped chat");

    let call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "nb_thread_send", "arguments": { "thread_id": app.thread_id, "content": "wake up?" } }
    });
    let reply = crate::nb_mcp::handle_mcp_message(&app.base, false, &Default::default(), call).await.unwrap();
    let text = reply.to_string();
    assert!(text.contains(KEPT), "expected kept note in {text}");
    app.stays_stopped(0, "nb_thread_send on migrated thread").await;
    assert_eq!(app.kept().len(), 1);
    assert!(app.kept()[0].contains("wake up?"), "{:?}", app.kept());
}
