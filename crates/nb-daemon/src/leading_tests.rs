//! A thread that leads others, in whole conversations.
use super::*;
use nb_core::TurnMode;

impl App {
    fn leads(&self) {
        self.state.store.set_thread_mode(&self.thread_id, Some(TurnMode::Lead), None, None).unwrap();
        crate::leading::watch(self.state.clone());
    }

    /// Opens a thread that the first one leads.
    async fn opens(&self, title: &str) -> String {
        let body = json!({ "title": title, "provider_id": "scripted", "model": "m", "led_by": self.thread_id });
        let (status, made) = self.post(&format!("/api/projects/{}/threads", self.project_id), body).await;
        assert_eq!((status, &made["thread"]["led_by"]), (StatusCode::OK, &json!(self.thread_id)), "{made}");
        made["thread"]["id"].as_str().unwrap().into()
    }

    async fn asks_for(&self, thread: &str, work: &str) {
        let (status, answer) = self.post(&format!("/api/threads/{thread}/send"), json!({ "content": work })).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    }

    async fn put(&self, path: &str, body: Value) -> StatusCode {
        own_client().put(format!("{}{path}", self.base)).json(&body).send().await.unwrap().status()
    }

    fn shows(&self, thread: &str) -> Option<String> {
        self.state.live_threads.read().unwrap().get(thread).map(|(status, _)| status.clone())
    }

    /// What the sidebar gets about one thread.
    async fn listed(&self, thread: &str) -> Value {
        let tree: Value = own_client().get(format!("{}/api/workspace/tree", self.base)).send().await.unwrap().json().await.unwrap();
        let mut left = vec![&tree];
        while let Some(value) = left.pop() {
            if value["thread"]["id"] == thread {
                return value.clone();
            }
            left.extend(value.as_array().into_iter().flatten());
            left.extend(value.as_object().into_iter().flat_map(|fields| fields.values()));
        }
        panic!("the thread is not in the list")
    }

    fn times_asked(&self) -> usize {
        self.model.prompts.lock().unwrap().len()
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let reply = own_client().get(format!("{}{path}", self.base)).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    /// Another provider, with a model of its own.
    fn second_provider(&self) {
        let mut second = self.state.providers.read().unwrap().last().unwrap().clone();
        (second.id, second.default_model, second.allowed_models) = ("second".into(), "other".into(), vec!["other".into()]);
        self.state.providers.write().unwrap().push(second);
    }

    fn route(&self, thread: &str) -> (String, String, String) {
        let thread = self.state.store.get_thread(thread).unwrap().unwrap();
        (thread.provider_id, thread.model, thread.effort)
    }

    /// A subagent of a thread, in the list only: no model works on it.
    fn has_subagent(&self, thread: &str, title: &str, status: &str) -> String {
        let now = chrono::Utc::now();
        let lane = SubagentLane {
            id: nb_core::new_id("lane"),
            project_id: self.project_id.clone(),
            parent_epoch_id: self.state.store.get_active_epoch(&self.project_id).unwrap().id,
            parent_thread_id: Some(thread.into()),
            parent_lane_id: None,
            depth: 0,
            crew_id: None,
            by_agent: true,
            agent_role: AgentRole::Builder,
            title: title.into(),
            prompt: title.into(),
            provider_id: "scripted".into(),
            model: "m".into(),
            effort: "medium".into(),
            worktree_path: None,
            branch: None,
            start_commit: None,
            start_tree: None,
            status: status.into(),
            activity_detail: None,
            gates: vec![],
            receipt: None,
            created_at: now,
            updated_at: now,
        };
        self.state.store.create_lane(&lane).unwrap();
        lane.id
    }

    fn subagent_becomes(&self, thread: &str, lane: &str, status: &str) {
        self.state.store.update_lane_state(lane, status, None, None).unwrap();
        self.state.emit_ws_event(thread, &self.project_id, json!({ "type": "lane_updated", "lane_id": lane, "status": status }));
    }

    fn waits_for_approval(&self, id: &str, thread: &str, lane: Option<&str>) {
        let request = ApprovalRequest {
            id: id.into(),
            project_id: self.project_id.clone(),
            thread_id: Some(thread.into()),
            lane_id: lane.map(String::from),
            tool_name: "run_command".into(),
            canonical_args_json: "{}".into(),
            observation_digest: None,
            call_digest: id.into(),
            reason: "deploy the page".into(),
            status: "pending".into(),
            created_at: chrono::Utc::now(),
            decided_at: None,
        };
        self.state.store.create_approval(&request).unwrap();
    }

    /// Long enough for the leader to be told, if it were.
    async fn nobody_is_asked(&self, times: usize) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(self.times_asked(), times, "{:?}", self.model.prompts.lock().unwrap().last());
    }
}

#[tokio::test]
async fn a_leader_hears_once_what_became_of_a_thread_and_the_person_only_what_matters() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    app.asks_for(&page, "[From [@T](nb-thread://t)]: Build the page").await;
    app.until_asked(1).await;
    app.model.say("The page is built.\n\nAll tests pass.");
    app.until_asked(2).await;
    let heard = app.prompt(1);
    assert!(
        heard.contains(&format!("[From [@The page](nb-thread://{page})]: I'm done.\n\nThe page is built.\n\nAll tests pass.")),
        "{heard}"
    );
    app.model.say("[quiet]");
    app.until("the leader is through", |a| !a.state.is_busy(&a.thread_id) && a.said().contains(&"[quiet]".into())).await;
    assert_eq!((app.shows(&app.thread_id), app.shows(&page)), (None, None), "nothing in it was for the person");

    // The same news is told once, however often the thread is looked at.
    crate::leading::changed(&app.state, &page);
    app.asks_for(&app.thread_id.clone(), "How does it look?").await;
    app.until_asked(3).await;
    assert!(app.prompt(2).contains("How does it look?"));
    app.model.say("The page is done and tested.");
    app.until("the person has an answer", |a| a.shows(&a.thread_id).as_deref() == Some("done")).await;
    assert_eq!(app.times_asked(), 3);
}

#[tokio::test]
async fn what_an_agent_tells_the_person_stays_and_shows() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    app.model.say("The page is built.");
    app.until_asked(2).await;
    let (status, _) = app.thread("tell", json!({ "text": " The page is **ready**. " })).await;
    assert_eq!(status, StatusCode::OK);
    app.model.say("[quiet]");
    app.until("there is something to read", |a| a.shows(&a.thread_id).as_deref() == Some("done")).await;
    let told = app.timeline().into_iter().find(|item| item.content == "The page is **ready**.").expect("it is kept");
    assert_eq!((told.role.as_str(), told.metadata_json.as_str()), ("assistant", r#"{"kind":"told"}"#));
    assert_eq!(app.thread("tell", json!({ "text": "  " })).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_question_of_a_thread_can_be_answered_where_its_leader_is() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    let path = format!("/api/threads/{page}/ask");
    let asks = app.post(&path, json!({ "question": "Dark or light?", "options": ["Dark", "Light"] }));
    let answers = async {
        app.until("it asks", |a| a.shows(&page).as_deref() == Some("input")).await;
        let listed = app.listed(&page).await;
        assert_eq!((&listed["asks"]["question"], &listed["asks"]["options"]), (&json!("Dark or light?"), &json!(["Dark", "Light"])));
        // The leader is told of it once, with what it needs to answer.
        app.until_asked(1).await;
        let id = listed["asks"]["request_id"].as_str().unwrap();
        for part in [id, &page, "Dark or light? (Dark / Light)"] {
            assert!(app.prompt(0).contains(part), "{part}: {}", app.prompt(0));
        }
        app.model.say("[quiet]");
        app.until("the leader is through", |a| !a.state.is_busy(&a.thread_id)).await;
        crate::leading::changed(&app.state, &page);
        app.nobody_is_asked(1).await;
        // Given to what an earlier reply asked at its end, and late: it is not for this question.
        let late = json!({ "answer": "Light", "reply_id": "an_earlier_one" });
        assert_eq!(app.post(&format!("/api/threads/{page}/input"), late).await.0, StatusCode::CONFLICT);
        assert_eq!(app.listed(&page).await["asks"]["request_id"], listed["asks"]["request_id"]);
        let reply = json!({ "answer": "Dark", "request_id": listed["asks"]["request_id"] });
        assert_eq!(app.post(&format!("/api/threads/{page}/input"), reply).await.0, StatusCode::OK);
    };
    let ((status, answer), ()) = tokio::join!(asks, answers);
    assert_eq!((status, &answer["answer"]), (StatusCode::OK, &json!("Dark")), "{answer}");
    assert_eq!(app.listed(&page).await["asks"], Value::Null);
    app.nobody_is_asked(1).await;
}

#[tokio::test]
async fn what_a_leader_says_about_its_threads_is_never_lost() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    app.asks_for(&page, "[From [@T](nb-thread://t)]: Build the page").await;
    app.until_asked(1).await;
    app.model.say("The page is built.");
    app.until_asked(2).await;
    app.model.say("The page is ready, and its tests pass.");
    app.until("there is something to read", |a| a.shows(&a.thread_id).as_deref() == Some("done")).await;
}

#[tokio::test]
async fn a_leader_under_another_one_is_done_when_its_own_threads_are() {
    let app = app().await;
    let (shop, cart) = (app.opens("Shop").await, app.opens("Cart").await);
    app.state.store.set_leader(&cart, Some(&shop)).unwrap();
    app.leads();
    let of_agent = "[From [@T](nb-thread://t)]: Build it";
    app.asks_for(&cart, of_agent).await;
    app.until_asked(1).await;
    app.asks_for(&shop, of_agent).await;
    app.until_asked(2).await;
    // One of the two answers ends, whichever it is. The shop is through once the cart is, and only then the first hears.
    app.model.say("One is done.");
    app.model.say("The other is done.");
    app.until_asked(3).await;
    assert!(app.prompt(2).contains("[@Cart]"), "{}", app.prompt(2));
    app.model.say("The shop is open.");
    app.until_asked(4).await;
    assert!(app.prompt(3).contains("[@Shop]") && app.prompt(3).contains("The shop is open."), "{}", app.prompt(3));
}

#[tokio::test]
async fn a_thread_is_not_done_while_the_message_of_its_own_one_is_on_the_way() {
    let app = app().await;
    let (shop, cart) = (app.opens("Shop").await, app.opens("Cart").await);
    app.state.store.set_leader(&cart, Some(&shop)).unwrap();
    for (at, thread) in [&cart, &shop].into_iter().enumerate() {
        app.asks_for(thread, "[From [@T](nb-thread://t)]: Build it").await;
        app.until_asked(at + 1).await;
        app.model.say("Finished.");
        app.until("it is through", |a| !a.state.is_busy(thread)).await;
    }
    // Only the shop has been heard of so far.
    crate::leading::pass_on(&app.state, vec![shop.clone()]).await;
    app.until_asked(3).await;
    assert!(app.prompt(2).contains("[@Cart]") && !app.prompt(2).contains("[@Shop]"), "{}", app.prompt(2));
}

#[tokio::test]
async fn a_thread_is_not_done_while_its_next_message_goes_out() {
    let app = app().await;
    let page = app.opens("The page").await;
    app.asks_for(&page, "[From [@T](nb-thread://t)]: Build it").await;
    app.until_asked(1).await;
    app.model.say("Finished.");
    app.until("it is through", |a| !a.state.is_busy(&page) && a.state.sending_queues.read().unwrap().is_empty()).await;
    // A message that came as the reply ended is sent once the files are saved.
    let sending = crate::api::SendingQueue::of(&app.state, &page);
    app.state.store.enqueue_thought(&app.project_id, &page, "And the footer").unwrap();
    app.leads();
    app.nobody_is_asked(1).await;
    // It could not go out, so nothing is left to wait for.
    drop(sending);
    app.until_asked(2).await;
    assert!(app.prompt(1).contains("[@The page]") && app.prompt(1).contains("Finished."), "{}", app.prompt(1));
}

#[tokio::test]
async fn what_the_leader_has_read_itself_is_no_news_and_the_rest_waits_for_the_next_start() {
    let app = app().await;
    let (read, other) = (app.opens("Read").await, app.opens("Other").await);
    for (at, thread) in [&read, &other].into_iter().enumerate() {
        app.asks_for(thread, "Go").await;
        app.until_asked(at + 1).await;
        app.model.say("Finished.");
        app.until("it is done", |a| a.shows(thread).as_deref() == Some("done")).await;
    }
    let stranger = json!({ "by": other });
    app.post(&format!("/api/threads/{other}/heard"), stranger).await;
    app.post(&format!("/api/threads/{read}/heard"), json!({ "by": app.thread_id })).await;
    // The app starts again.
    app.leads();
    app.until_asked(3).await;
    let heard = app.prompt(2);
    assert!(heard.contains("[@Other]") && !heard.contains("[@Read]"), "{heard}");
}

#[tokio::test]
async fn a_leader_at_work_hears_it_at_its_next_step() {
    let app = app().await;
    let claude = Agent::install(&app, "claude", "claude_cli", CLAUDE);
    app.leads();
    app.asks_for(&app.thread_id.clone(), "Build it all").await;
    app.until("the leader works", |a| a.said().iter().any(|text| text.contains("Build it all")) && !claude.saw("prompt.1").is_empty())
        .await;
    let page = app.opens("The page").await;
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    app.model.say("The page is built.");
    app.until("the news are in its conversation", |a| a.said().iter().any(|text| text.contains("I'm done.\n\nThe page is built."))).await;
    claude.tell("reads.1", "one");
    app.until("it read them in the same reply", |_| claude.saw("prompt.1").contains("The page is built.")).await;
    claude.go("go.1");
    app.until("it is through", |a| !a.state.is_busy(&a.thread_id)).await;
    assert_eq!(claude.saw("args.2"), "", "one reply is enough");
}

#[tokio::test]
async fn a_thread_that_an_update_stopped_is_not_done() {
    let _file = PENDING_UPDATE.lock().await;
    let app = app().await;
    let page = app.opens("The page").await;
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    app.state.snapshot_and_pause_for_update("9.9.9");

    // The app starts again, and the threads wait for their turn to go on.
    crate::api::recover_interrupted_turns(&app.state);
    app.leads();
    let told = |a: &App| a.said().iter().filter(|text| text.contains("[@The page]")).cloned().collect::<Vec<_>>();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(told(&app), Vec::<String>::new(), "it is about to go on");

    crate::api::resume_interrupted_update_runs(app.state.clone()).await;
    app.until("it goes on", |a| a.state.is_busy(&page)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(told(&app), Vec::<String>::new(), "it works again");

    app.post(&format!("/api/threads/{page}/stop"), json!({})).await;
    app.until("its leader hears what became of it", |a| !told(a).is_empty()).await;
    assert!(told(&app)[0].contains("The person stopped me"), "{:?}", told(&app));
}

#[tokio::test]
async fn nobody_is_told_that_a_thread_is_done_while_an_update_closes_the_app() {
    let _file = PENDING_UPDATE.lock().await;
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    app.state.snapshot_and_pause_for_update("9.9.9");
    app.nobody_is_asked(1).await;
    assert!(!app.said().iter().any(|text| text.contains("[@The page]")), "{:?}", app.said());
    let _ = std::fs::remove_file(crate::orchestrator::pending_update_resume_path());
}

#[tokio::test]
async fn a_thread_that_does_not_go_on_after_an_update_says_so() {
    let _file = PENDING_UPDATE.lock().await;
    let app = app().await;
    let page = app.opens("The page").await;
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    app.state.snapshot_and_pause_for_update("9.9.9");
    crate::api::recover_interrupted_turns(&app.state);
    let _ = std::fs::remove_file(crate::orchestrator::pending_update_resume_path());
    app.leads();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let told = |a: &App| a.said().iter().any(|text| text.contains("[@The page]"));
    assert!(!told(&app), "whether it goes on isn't known yet");
    crate::api::resume_interrupted_update_runs(app.state.clone()).await;
    app.until("its leader hears of it", told).await;
}

#[tokio::test]
async fn stopping_and_failing_are_told_as_what_they_are() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    app.post(&format!("/api/threads/{page}/stop"), json!({})).await;
    app.until_asked(2).await;
    assert!(app.prompt(1).contains("The person stopped me before I was done."), "{}", app.prompt(1));
    // The stopped request is gone, so this goes to the leader.
    app.model.say("All right.");
    app.until("the leader is through", |a| !a.state.is_busy(&a.thread_id) && a.said().len() > 1).await;

    app.asks_for(&page, "Then build the menu").await;
    app.until_asked(3).await;
    app.model.answer(StatusCode::BAD_REQUEST, "no such model");
    app.until_asked(4).await;
    assert!(app.prompt(3).contains("I could not go on: "), "{}", app.prompt(3));
}

#[tokio::test]
async fn a_leader_hears_nothing_while_a_thread_waits_for_another_try() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    for (work, nth) in [("Build the page", 0), ("Build the menu", 3)] {
        app.asks_for(&page, work).await;
        app.until_asked(nth + 1).await;
        app.model.answer(StatusCode::OK, "data: {\"error\":{\"message\":\"Too many requests\"}}\n\n");
        app.until("it waits", |a| crate::retries::waits(&a.state, &page) && !a.state.is_busy(&page)).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(app.times_asked(), nth + 1, "it isn't over yet");
        if nth == 0 {
            crate::retries::tick(&app.state, chrono::Utc::now() + chrono::TimeDelta::days(1)).await;
            app.until_asked(2).await;
            app.model.say("The page is built.");
            app.until_asked(3).await;
            assert!(app.prompt(2).contains("I'm done.\n\nThe page is built."), "{}", app.prompt(2));
            app.model.say("[quiet]");
            app.until("the leader is through", |a| !a.state.is_busy(&a.thread_id)).await;
        }
    }
    assert!(crate::retries::stop(&app.state, &page));
    app.until_asked(5).await;
    assert!(app.prompt(4).contains("The person stopped me before I was done."), "{}", app.prompt(4));
    app.model.say("[quiet]");
    app.until("the leader is through", |a| !a.state.is_busy(&a.thread_id)).await;

    app.asks_for(&page, "Build the footer").await;
    app.until_asked(6).await;
    app.model.answer(StatusCode::OK, "data: {\"error\":{\"message\":\"Too many requests\"}}\n\n");
    app.until("it waits", |a| crate::retries::waits(&a.state, &page) && !a.state.is_busy(&page)).await;
    let (_, stopped) = app.post(&format!("/api/threads/{page}/stop"), json!({ "stopped_by": "leader" })).await;
    assert_eq!(stopped["stopped"], true, "{stopped}");
    assert!(app.state.store.retry(&page).unwrap().is_none());
    app.until_asked(7).await;
    assert!(app.prompt(6).contains("An agent stopped me before I was done"), "{}", app.prompt(6));
}

#[tokio::test]
async fn threads_never_lead_each_other_and_can_stand_alone_again() {
    let app = app().await;
    let (first, second) = (app.opens("First").await, app.opens("Second").await);
    let lead = |thread: &str, leader: Value| {
        let path = format!("/api/threads/{thread}/leader");
        let app = &app;
        async move { app.put(&path, json!({ "led_by": leader })).await }
    };
    assert_eq!(lead(&second, json!(first)).await, StatusCode::OK);
    assert_eq!(lead(&first, json!(second)).await, StatusCode::BAD_REQUEST);
    assert_eq!(lead(&app.thread_id, json!(second)).await, StatusCode::BAD_REQUEST);
    assert_eq!(lead(&first, json!(first)).await, StatusCode::BAD_REQUEST);
    assert_eq!(lead(&first, json!("nobody")).await, StatusCode::BAD_REQUEST);
    assert_eq!(lead("nobody", Value::Null).await, StatusCode::NOT_FOUND);
    assert_eq!(lead(&second, Value::Null).await, StatusCode::OK);
    assert_eq!(app.state.store.led_threads(&app.thread_id).unwrap().len(), 1);
    assert_eq!(app.state.store.get_thread(&second).unwrap().unwrap().led_by, None);
}

#[tokio::test]
async fn agents_that_only_answer_each_other_end_with_a_word_to_the_person() {
    let app = app().await;
    let page = app.opens("The page").await;
    let of_thread = crate::fleet_harness::from_thread(&page, "The page") + "I'm done.";
    let first = app.state.store.get_active_epoch(&app.project_id).unwrap();
    for at in 0..160 {
        let item = TimelineItem {
            id: nb_core::new_id("msg"),
            project_id: app.project_id.clone(),
            epoch_id: first.id.clone(),
            thread_id: Some(app.thread_id.clone()),
            lane_id: None,
            role: if at % 2 == 0 { "user" } else { "assistant" }.into(),
            content: if at % 2 == 0 { of_thread.clone() } else { "Good.".into() },
            metadata_json: "{}".into(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: chrono::Utc::now(),
        };
        app.state.store.append_timeline(&item).unwrap();
    }
    app.leads();
    app.asks_for(&page, "Go on").await;
    app.until_asked(1).await;
    app.model.say("Still at it.");
    app.until("the person is asked", |a| a.shows(&a.thread_id).as_deref() == Some("input")).await;
    assert_eq!(app.times_asked(), 1, "the leader was not asked again");
}

#[tokio::test]
async fn work_that_is_tried_again_stays_between_the_threads_it_was_between() {
    let app = app().await;
    app.leads();
    let store = &app.state.store;
    let epoch = store.get_active_epoch(&app.project_id).unwrap().id;
    let says = |thread: &str, content: &str, details: Value| {
        let id = nb_core::new_id("msg");
        let item = json!({
            "id": id, "project_id": app.project_id, "epoch_id": epoch, "thread_id": thread, "role": "user", "content": content,
            "metadata_json": details.to_string(), "tokens_in": 0, "tokens_out": 0, "cached_tokens": 0, "created_at": chrono::Utc::now(),
        });
        store.append_timeline(&serde_json::from_value(item).unwrap()).unwrap();
        id
    };
    let of_leader = crate::fleet_harness::from_thread(&app.thread_id, "T") + "Build the page";
    for (work, stays) in [(of_leader.as_str(), true), ("Build the page", false)] {
        let page = app.opens("The page").await;
        says(&page, work, json!({}));
        for _ in 0..2 {
            let again = says(&page, "Tried again", json!({ "kind": crate::retries::KIND }));
            let thread = store.get_thread(&page).unwrap().unwrap();
            assert_eq!(crate::leading::is_between_threads(&app.state, &thread, &again), stays, "{work}");
        }
    }
}

#[tokio::test]
async fn a_thread_is_not_done_while_its_subagent_works() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    let menu = app.has_subagent(&page, "The menu", "running");
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    app.model.say("The page is built, the menu follows.");
    app.until("the page is through", |a| !a.state.is_busy(&page)).await;
    app.nobody_is_asked(1).await;
    let others_at_work = || async { app.get(&format!("/api/threads/{page}/state")).await.1["others_at_work"].clone() };
    assert_eq!(others_at_work().await, json!(true));

    app.subagent_becomes(&page, &menu, "completed");
    app.until_asked(2).await;
    assert!(app.prompt(1).contains("I'm done.\n\nThe page is built, the menu follows."), "{}", app.prompt(1));
    assert_eq!(others_at_work().await, json!(false));
}

#[tokio::test]
async fn the_leader_hears_of_a_thread_once_it_went_on_after_its_last_subagent() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    let menu = app.has_subagent(&page, "The menu", "running");
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    app.model.say("The page is built, the menu follows.");
    app.until("the page is through", |a| !a.state.is_busy(&page)).await;
    app.nobody_is_asked(1).await;

    app.state.store.update_lane_state(&menu, "completed", None, None).unwrap();
    crate::orchestrator::helper_ended(&app.state, &app.state.store.get_lane(&menu).unwrap().unwrap(), "completed");
    app.subagent_becomes(&page, &menu, "completed");
    app.until_asked(2).await;
    assert!(app.prompt(1).contains("Helpers that you started have ended"), "the page goes on first: {}", app.prompt(1));
    app.model.say("The menu fits the page.");
    app.until_asked(3).await;
    assert!(app.prompt(2).contains("[@The page]") && app.prompt(2).contains("The menu fits the page."), "{}", app.prompt(2));
    app.model.say("[quiet]");
    app.nobody_is_asked(3).await;
}

#[tokio::test]
async fn an_approval_that_a_subagent_waits_for_reaches_the_leader_once() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    let menu = app.has_subagent(&page, "The menu", "running");
    app.waits_for_approval("appr_menu", &page, Some(&menu));
    app.nobody_is_asked(0).await;
    app.subagent_becomes(&page, &menu, "awaiting_approval");
    app.until_asked(1).await;
    for part in ["appr_menu", &page, "The menu", "deploy the page"] {
        assert!(app.prompt(0).contains(part), "{part}: {}", app.prompt(0));
    }
    app.model.say("[quiet]");
    app.until("the leader is through", |a| !a.state.is_busy(&a.thread_id)).await;
    app.subagent_becomes(&page, &menu, "awaiting_approval");
    app.nobody_is_asked(1).await;
}

#[tokio::test]
async fn an_approval_that_a_thread_waits_for_reaches_the_leader_and_an_old_one_does_not() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    app.waits_for_approval("appr_old", &page, None);
    crate::leading::changed(&app.state, &page);
    app.nobody_is_asked(0).await;

    // The reply that asks for it ends there.
    let reply = TimelineItem {
        id: nb_core::new_id("msg"),
        project_id: app.project_id.clone(),
        epoch_id: app.state.store.get_active_epoch(&app.project_id).unwrap().id,
        thread_id: Some(page.clone()),
        lane_id: None,
        role: "assistant".into(),
        content: "I need your yes.".into(),
        metadata_json: json!({ "awaiting_approval": true }).to_string(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: None,
        model: None,
        node: None,
        latency_ms: None,
        created_at: chrono::Utc::now(),
    };
    app.state.store.append_timeline(&reply).unwrap();
    crate::leading::changed(&app.state, &page);
    app.until_asked(1).await;
    assert!(app.prompt(0).contains("I wait for an approval (`appr_old`"), "{}", app.prompt(0));
}

#[tokio::test]
async fn a_thread_that_an_agent_stopped_does_not_blame_the_person() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    let stop = |asker: Option<String>| {
        let mut request = own_client().post(format!("{}/api/threads/{page}/stop", app.base)).json(&json!({ "stopped_by": "leader" }));
        if let Some(asker) = asker {
            request = request.header(crate::nb_mcp::ASKER_HEADER, asker);
        }
        async { assert_eq!(request.send().await.unwrap().status(), StatusCode::OK) }
    };
    app.asks_for(&page, "Build the page").await;
    app.until_asked(1).await;
    stop(None).await;
    app.until_asked(2).await;
    assert!(app.prompt(1).contains("An agent stopped me before I was done, not the person."), "{}", app.prompt(1));
    assert!(!app.prompt(1).contains("The person stopped me"), "{}", app.prompt(1));
    app.model.say("[quiet]");
    app.until("the leader is through", |a| !a.state.is_busy(&a.thread_id)).await;

    // What the leader did itself is no news to it.
    app.asks_for(&page, "Once more").await;
    app.until_asked(3).await;
    stop(Some(app.thread_id.clone())).await;
    app.nobody_is_asked(3).await;
}

#[tokio::test]
async fn stopping_a_thread_can_stop_everything_below_it() {
    let app = app().await;
    let (shop, cart) = (app.opens("Shop").await, app.opens("Cart").await);
    app.state.store.set_leader(&cart, Some(&shop)).unwrap();
    let beside = app.opens("Beside").await;
    app.leads();
    for (at, thread) in [&shop, &cart, &beside].into_iter().enumerate() {
        app.asks_for(thread, "Build it").await;
        app.until_asked(at + 1).await;
    }
    let below = app.has_subagent(&cart, "Prices", "running");
    let other = app.has_subagent(&beside, "Other", "running");

    let body = json!({ "cascade": true, "stopped_by": "leader" });
    let (status, answer) = app.post(&format!("/api/threads/{shop}/stop"), body).await;
    assert_eq!((status, &answer["stopped_threads"], &answer["stopped_subagents"]), (StatusCode::OK, &json!([shop, cart]), &json!(1)));
    assert_eq!((app.lane(&below).status.as_str(), app.lane(&other).status.as_str()), ("cancelled", "running"));
    assert!(!app.state.is_busy(&shop) && !app.state.is_busy(&cart) && app.state.is_busy(&beside));
    // Only the one above hears of it: the shop would go on otherwise.
    app.until_asked(4).await;
    assert!(app.prompt(3).contains("[@Shop]") && !app.prompt(3).contains("[@Cart]"), "{}", app.prompt(3));
    app.nobody_is_asked(4).await;
    assert!(!app.state.is_busy(&shop));

    // Without that, those below go on.
    app.asks_for(&cart, "Build it").await;
    app.until_asked(5).await;
    let answer = app.post(&format!("/api/threads/{shop}/stop"), json!({})).await.1;
    assert_eq!((&answer["stopped_threads"], app.state.is_busy(&cart)), (&json!([]), true));
}

#[tokio::test]
async fn a_message_to_a_busy_thread_can_change_its_model() {
    let app = app().await;
    app.second_provider();
    let before = app.route(&app.thread_id);
    app.thread("send", json!({ "content": "one" })).await;
    app.until_asked(1).await;
    let (status, why) = app.thread("steer", json!({ "content": "no", "provider_id": "nobody" })).await;
    assert!(status.is_client_error(), "{why}");
    assert_eq!(app.route(&app.thread_id), before, "a provider that isn't there changes nothing");

    let to = json!({ "content": "two", "provider_id": "second", "model": "other", "effort": "high" });
    let (status, sent) = app.thread("send", to).await;
    assert_eq!((status, &sent["queued"]), (StatusCode::ACCEPTED, &json!(true)));
    let after = ("second".to_string(), "other".to_string(), "high".to_string());
    assert_eq!(app.route(&app.thread_id), after);
    app.model.say("reply one");
    app.model.say("reply two");
    app.until("both are answered", |a| a.said().len() == 4).await;
    app.until_idle().await;
    let last = app.timeline().pop().unwrap();
    assert_eq!((last.provider_id.as_deref(), last.model.as_deref()), (Some("second"), Some("other")));

    // The same in the middle of a reply.
    app.thread("send", json!({ "content": "three" })).await;
    app.until_asked(3).await;
    app.thread("steer", json!({ "content": "four", "provider_id": "scripted" })).await;
    assert_eq!(app.route(&app.thread_id), ("scripted".to_string(), "m".to_string(), "high".to_string()));
}

#[tokio::test]
async fn an_agent_that_is_stopped_to_hear_a_message_goes_on_with_the_new_model() {
    let app = app().await;
    app.second_provider();
    let grok = Agent::install(&app, "grok_acp", "grok_acp", AGENT);
    grok.go("says.1");
    app.thread("send", json!({ "content": "build the page" })).await;
    app.until("it is at work", |a| a.state.get_active_run(&a.thread_id).is_some_and(|r| !r.text.is_empty())).await;
    let (_, sent) = app.thread("steer", json!({ "content": "make it blue", "provider_id": "second" })).await;
    assert_eq!((&sent["mode"], &sent["provider_id"], &sent["model"]), (&json!("checkpoint_handoff"), &json!("second"), &json!("other")));
    app.until_asked(1).await;
    assert!(app.prompt(0).contains("make it blue"), "{}", app.prompt(0));
    let route = app.route(&app.thread_id);
    assert_eq!((route.0.as_str(), route.1.as_str()), ("second", "other"));
}

#[tokio::test]
async fn a_new_thread_goes_on_with_the_model_of_its_leader() {
    let app = app().await;
    app.second_provider();
    app.state.store.update_thread(&app.thread_id, None, None, Some("second"), Some("other"), Some("high"), None).unwrap();
    let path = format!("/api/projects/{}/threads", app.project_id);
    let route = |made: &Value| ["provider_id", "model", "effort"].map(|key| made["thread"][key].as_str().unwrap().to_string());
    let led = app.post(&path, json!({ "title": "Led", "led_by": app.thread_id, "mode": "lead" })).await.1;
    assert_eq!((route(&led), &led["thread"]["mode"]), (["second", "other", "high"].map(String::from), &json!("lead")), "{led}");
    // `auto` never takes one that costs money for each request, and says what there is.
    let (status, why) = app.post(&path, json!({ "title": "Auto", "led_by": app.thread_id, "provider_id": "auto" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{why}");
    assert!(why["error"].as_str().unwrap().contains("(`second`): costs money for each request"), "{why}");
    // A model can be called that too.
    let named = app.post(&path, json!({ "title": "Named", "provider_id": "second", "model": "auto" })).await.1;
    assert_eq!(route(&named)[..2], ["second", "auto"].map(String::from), "{named}");
    // What is asked for counts, and a provider brings its own model.
    let chosen = app.post(&path, json!({ "title": "Chosen", "led_by": app.thread_id, "provider_id": "scripted" })).await.1;
    assert_eq!(route(&chosen)[..2], ["scripted", "m"].map(String::from), "{chosen}");
    // Without a leader it is that of the latest thread.
    app.state.store.update_thread(chosen["thread"]["id"].as_str().unwrap(), None, None, None, None, Some("low"), None).unwrap();
    let alone = app.post(&path, json!({ "title": "Alone" })).await.1;
    assert_eq!(route(&alone)[..2], ["scripted", "m"].map(String::from), "{alone}");
}

#[tokio::test]
async fn only_the_person_can_restore_an_archived_master() {
    let app = app().await;
    let master = app.state.store.enable_project_master(&app.project_id).unwrap();
    let (_, archived) = app.post("/api/threads/organize", json!({ "action": "archive", "thread_ids": [master.id] })).await;
    assert_eq!(archived["before"][0]["id"], master.id);
    let path = format!("{}/api/threads/{}", app.base, master.id);
    let client = own_client();
    for request in [
        client.patch(&path).json(&json!({ "status": "active" })),
        client.delete(&path),
        client.post(format!("{}/api/threads/put-back", app.base)).json(&json!({ "action": "archive", "before": archived["before"] })),
    ] {
        let response = request.header(crate::nb_mcp::ASKER_HEADER, &app.thread_id).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(!app.state.store.get_project(&app.project_id).unwrap().unwrap().master_enabled);
        assert_eq!(app.state.store.get_thread(&master.id).unwrap().unwrap().status, "archived");
    }
}

#[tokio::test]
async fn any_thread_of_a_project_can_become_its_master() {
    let app = app().await;
    let path = format!("/api/projects/{}/master", app.project_id);
    let (status, made) = app.post(&path, json!({ "thread_id": app.thread_id })).await;
    assert_eq!((status, &made["thread"]["kind"], &made["thread"]["mode"]), (StatusCode::OK, &json!("master"), &json!("lead")), "{made}");
    let page = app.opens("The page").await;
    app.post(&path, json!({ "thread_id": page })).await;
    let before = app.state.store.get_thread(&app.thread_id).unwrap().unwrap();
    assert_eq!(before.kind, nb_core::ThreadKind::Task);

    let mut other = app.state.store.get_project(&app.project_id).unwrap().unwrap();
    (other.id, other.title) = (nb_core::new_id("proj"), "Other".into());
    other.workspace_root = app.workspace.join("other").display().to_string();
    std::fs::create_dir(&other.workspace_root).unwrap();
    let other = app.state.store.upsert_project(&other).unwrap();
    let (status, why) = app.post(&format!("/api/projects/{}/master", other.id), json!({ "thread_id": page })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{why}");
    assert_eq!(app.post(&path, json!({ "thread_id": "nobody" })).await.0, StatusCode::NOT_FOUND);
    let page = app.state.store.get_thread(&page).unwrap().unwrap();
    assert_eq!((page.kind, page.project_id), (nb_core::ThreadKind::Master, app.project_id.clone()));
}

#[tokio::test]
async fn the_tree_has_every_thread_below_and_what_it_waits_for() {
    let app = app().await;
    app.state.store.set_project_master(&app.project_id, Some(&app.thread_id)).unwrap();
    let (shop, cart, page) = (app.opens("Shop").await, app.opens("Cart").await, app.opens("The page").await);
    app.state.store.set_leader(&cart, Some(&shop)).unwrap();
    app.has_subagent(&cart, "Prices", "running");
    let menu = app.has_subagent(&page, "The menu", "awaiting_approval");
    app.has_subagent(&page, "Old", "completed");
    app.waits_for_approval("appr_menu", &page, Some(&menu));

    let (status, tree) = app.get(&format!("/api/threads/{}/tree", app.thread_id)).await;
    assert_eq!(status, StatusCode::OK, "{tree}");
    let root = &tree["root"];
    assert_eq!((&root["thread_id"], &root["kind"], &root["mode"]), (&json!(app.thread_id), &json!("master"), &json!("lead")));
    let children = root["children"].as_array().unwrap();
    let find = |id: &str| children.iter().find(|it| it["thread_id"] == id).unwrap();
    assert_eq!(children.len(), 2, "{tree}");
    let under_shop = &find(&shop)["children"][0];
    assert_eq!(
        (&under_shop["thread_id"], &under_shop["led_by"], &under_shop["live_status"]),
        (&json!(cart), &json!(shop), &json!("working"))
    );
    assert_eq!((&under_shop["subagents"][0]["title"], &under_shop["subagents"][0]["status"]), (&json!("Prices"), &json!("running")));
    assert_eq!((&find(&page)["live_status"], &find(&page)["needs_input"]["id"]), (&json!("approval"), &json!("appr_menu")));
    assert_eq!(find(&page)["subagents"].as_array().unwrap().len(), 2);
    let totals = &tree["totals"];
    assert_eq!((&totals["threads"], &totals["subagents"], &totals["needs_input_threads"]), (&json!(4), &json!(3), &json!(1)));
    let pending = tree["pending_inputs"].as_array().unwrap();
    assert_eq!((pending.len(), &pending[0]["thread_id"], &pending[0]["kind"]), (1, &json!(page), &json!("approval")));

    let short = app.get(&format!("/api/threads/{page}/tree?include_completed_subagents=false")).await.1;
    assert_eq!((short["root"]["subagents"].as_array().unwrap().len(), &short["totals"]["threads"]), (1, &json!(1)));
    let own = app.get(&format!("/api/threads/{}/subagents", app.thread_id)).await.1;
    let all = app.get(&format!("/api/threads/{}/subagents?include_descendants=true", app.thread_id)).await.1;
    assert_eq!((own["lanes"].as_array().unwrap().len(), all["lanes"].as_array().unwrap().len()), (0, 3));
    assert_eq!(app.get("/api/threads/nobody/tree").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_whole_answer_of_a_subagent_can_be_read() {
    let app = app().await;
    let lane = app.helper("the menu").await.unwrap();
    app.until_asked(1).await;
    let answer = format!("The menu is built. {} The end.", "It has many entries. ".repeat(200));
    app.model.say(&answer);
    app.until_lane(&lane.id, "completed").await;
    assert!(app.lane(&lane.id).receipt.unwrap().summary.chars().count() < 1_000, "the list has only the beginning");
    for path in [format!("/api/subagents/{}", lane.id), format!("/api/projects/{}/subagents/{}", app.project_id, lane.id)] {
        let (status, read) = app.get(&path).await;
        assert_eq!((status, read["receipt"]["summary"].as_str()), (StatusCode::OK, Some(answer.as_str())), "{path}");
        assert_eq!(read["messages"].as_array().unwrap().last().unwrap()["content"], json!(answer));
    }
    assert_eq!(app.get("/api/subagents/nobody").await.0, StatusCode::NOT_FOUND);
    assert_eq!(app.get(&format!("/api/projects/other/subagents/{}", lane.id)).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn one_message_reaches_the_threads_a_leader_has_and_no_others() {
    let app = app().await;
    app.second_provider();
    let (shop, cart) = (app.opens("Shop").await, app.opens("Cart").await);
    app.state.store.set_leader(&cart, Some(&shop)).unwrap();
    let stranger = app.opens("Stranger").await;
    app.state.store.set_leader(&stranger, None).unwrap();
    let path = format!("/api/threads/{}/broadcast", app.thread_id);
    let said = |thread: &str| app.state.store.list_thread_timeline(thread, 9).unwrap().into_iter().map(|it| it.content).collect::<Vec<_>>();

    let (status, why) = app.post(&path, json!({ "content": "Stop there", "thread_ids": [shop, stranger] })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{why}");
    assert!(why["error"].as_str().unwrap().contains(&stranger), "{why}");
    assert!(said(&shop).is_empty() && said(&stranger).is_empty(), "nothing was sent");
    assert_eq!(app.post(&path, json!({ "content": " " })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.post(&format!("/api/threads/{stranger}/broadcast"), json!({ "content": "Hi" })).await.0, StatusCode::BAD_REQUEST);

    let (status, sent) = app.post(&path, json!({ "content": "Use blue" })).await;
    assert_eq!((status, &sent["ok"], &sent["sent"][0]["thread_id"]), (StatusCode::OK, &json!(true), &json!(shop)), "{sent}");
    assert_eq!((sent["sent"].as_array().unwrap().len(), said(&shop), said(&cart).len()), (1, vec!["Use blue".to_string()], 0));

    // One works and the other doesn't. Both go on with the other model.
    let to = json!({ "provider_id": "second", "model": "other", "effort": "high", "include_descendants": true });
    let sent = app.post(&path, to).await.1;
    let all: Vec<_> = sent["sent"].as_array().unwrap().iter().map(|it| it["status"].as_str().unwrap()).collect();
    assert_eq!(all, ["rerouted", "rerouted"], "{sent}");
    for thread in [&shop, &cart] {
        assert_eq!(app.route(thread), ("second".to_string(), "other".to_string(), "high".to_string()));
    }
    assert_eq!(app.route(&stranger).0, "scripted");
    let queued = app.post(&path, json!({ "content": "Then green", "thread_ids": [shop], "when_busy": "queue" })).await.1;
    assert_eq!(queued["sent"][0]["status"], json!("queued"), "{queued}");
}

/// What was sent to the open pages since the last look: `turn_complete` rings, `turn_waits` doesn't.
fn rings(events: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<Value>>, thread: &str) -> Vec<String> {
    let ends = std::iter::from_fn(|| events.try_recv().ok()).filter(|event| event["thread_id"] == thread);
    ends.filter_map(|event| event["event"]["type"].as_str().map(String::from)).filter(|kind| kind.starts_with("turn_")).collect()
}

#[tokio::test]
async fn a_leader_whose_threads_work_calls_the_person_only_for_a_decision() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    app.asks_for(&page, "Build the page").await;
    app.model.answer(StatusCode::OK, NEVER_ENDS);
    app.until_asked(1).await;
    let leader = app.thread_id.clone();
    let through = |a: &App| !a.state.is_busy(&a.thread_id);
    let mut events = app.state.events_tx.subscribe();
    let from_a_thread = "[From [@T](nb-thread://t)]: How is it going?";

    for (asked, says, shows, ends) in [
        ("Get it done", "The page is being built. I check it when it is there.", "done", "turn_complete"),
        ("Is it far?", "The page is being built. Nothing needed from you.", "update", "turn_waits"),
        (from_a_thread, "The page is being built. I check it when it is there.", "update", "turn_waits"),
        (from_a_thread, "**Your call:** the shop needs a paid plan.\n\nThe page is still being built.", "done", "turn_complete"),
    ] {
        let times = app.times_asked();
        app.asks_for(&leader, asked).await;
        app.until_asked(times + 1).await;
        app.model.say(says);
        app.until("it has answered", through).await;
        assert_eq!(app.shows(&leader).as_deref(), Some(shows), "{asked} {says}");
        assert_eq!(app.listed(&leader).await["goes_on"], true, "its thread still works");
        let mut told = Vec::new();
        while told.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
            told = rings(&mut events, &leader);
        }
        assert_eq!(told, [ends], "{asked} {says}");
    }

    let times = app.times_asked();
    app.asks_for(&leader, from_a_thread).await;
    app.until_asked(times + 1).await;
    assert_eq!(app.thread("tell", json!({ "text": "It still needs your yes for the plan." })).await.0, StatusCode::OK);
    app.model.say("[quiet]");
    app.until("it has answered", through).await;
    assert_eq!(app.shows(&leader).as_deref(), Some("done"), "also a decision that it told between its steps");
}

#[tokio::test]
async fn a_reply_that_needs_nothing_calls_only_who_asked_for_it() {
    let app = app().await;
    for (asked, shows) in [("Is it live?", "done"), ("[From [@T](nb-thread://t)]: Is it live?", "update")] {
        let times = app.times_asked();
        app.asks_for(&app.thread_id.clone(), asked).await;
        app.until_asked(times + 1).await;
        app.model.say("It is live. Nothing needed from you.");
        app.until("it has answered", |a| !a.state.is_busy(&a.thread_id)).await;
        assert_eq!(app.shows(&app.thread_id).as_deref(), Some(shows), "{asked}");
    }
}

#[tokio::test]
async fn what_waits_for_the_person_shows_also_while_work_goes_on() {
    let app = app().await;
    app.leads();
    let page = app.opens("The page").await;
    app.asks_for(&page, "Build the page").await;
    app.model.answer(StatusCode::OK, NEVER_ENDS);
    app.until_asked(1).await;
    let leader = app.thread_id.clone();
    let through = |a: &App| !a.state.is_busy(&a.thread_id);

    app.asks_for(&leader, "Go on").await;
    app.until_asked(2).await;
    app.model.say("The page is being built. Dark or light?");
    app.until("it has answered", through).await;
    assert_eq!(app.shows(&leader).as_deref(), Some("input"), "a question at the end");

    let path = format!("/api/threads/{leader}/ask");
    let asks = app.post(&path, json!({ "question": "Dark or light?", "options": ["Dark", "Light"] }));
    let answers = async {
        // Not by the status: the question before left the same one.
        app.until("it asks", |a| a.state.pending_inputs.read().unwrap().contains_key(&leader)).await;
        let listed = app.listed(&leader).await;
        assert_eq!((&listed["live_status"], &listed["goes_on"]), (&json!("input"), &json!(true)), "a question from outside");
        assert_eq!(app.post(&format!("/api/threads/{leader}/input"), json!({ "answer": "Dark" })).await.0, StatusCode::OK);
    };
    tokio::join!(asks, answers);

    let key = json!({ "service": "shop", "label": "Shop", "reason": "To pay", "thread_id": leader, "force_prompt": true });
    let needs_a_key = app.post("/api/secrets/prompts", key);
    let replies = async {
        app.until("it needs a key", |a| !a.state.keychain_hub.list_pending().is_empty()).await;
        app.asks_for(&leader, "[From [@T](nb-thread://t)]: How far is it?").await;
        app.until_asked(3).await;
        app.model.say("The page is being built.");
        app.until("it has answered", through).await;
        assert_eq!(app.shows(&leader).as_deref(), Some("done"), "nobody has given it the key yet");
        let id = app.state.keychain_hub.list_pending()[0].id.clone();
        assert_eq!(app.post(&format!("/api/secrets/prompts/{id}/cancel"), json!({})).await.0, StatusCode::OK);
    };
    tokio::join!(needs_a_key, replies);
}

#[tokio::test]
async fn mission_summary_replaces_routine_reports_and_a_new_chat_can_recover() {
    let app = app().await;
    // app() also creates a default master on another provider. The scripted chat must own this mission.
    app.state.store.set_project_master(&app.project_id, Some(&app.thread_id)).unwrap();
    app.leads();
    let root = format!("/api/projects/{}", app.project_id);
    let (code, body) = app
        .post(
            &format!("{root}/swarm/mission"),
            json!({
                "action":"start","revision":0,"capacity":2,"vision":"Build a shared world",
                "milestone":"Two pilots","acceptance":"Both walk into town"
            }),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    for title in ["Pilot A", "Pilot B"] {
        let (code, body) = app
            .post(
                &format!("{root}/swarm/tools/nb_swarm_claim"),
                json!({"args":{
                    "action":"create_subtask","title":title,"verify_cmd":"Enter town"
                }}),
            )
            .await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }
    let (code, _) = app
        .post(
            &format!("{root}/threads"),
            json!({"title":"Pilot A","led_by":app.thread_id,"calling_lane":"lane_unknown","task_id":"swt_invalid"}),
        )
        .await;
    assert!(!code.is_success());
    let a = app.opens("Pilot A").await;
    let b = app.opens("Pilot B").await;
    let (code, _) = app.post(&format!("{root}/threads"), json!({"title":"Unplanned","led_by":app.thread_id})).await;
    assert!(!code.is_success());
    app.asks_for(&a, "Begin").await;
    app.until_asked(1).await;
    assert!(app.prompt(0).contains("Enter town"));
    app.asks_for(&b, "Begin").await;
    app.until_asked(2).await;
    app.model.say(&"long worker output ".repeat(500));
    app.until("first worker filed", |a| a.state.store.mission(&a.project_id).unwrap().unwrap()["tasks"][0]["stage"] == "review").await;
    assert_eq!(app.times_asked(), 2);
    app.model.say("Finished my part");
    app.until_asked(3).await;
    let digest = app.prompt(2);
    assert!(digest.contains("Vision & Tracker") && !digest.contains(&"long worker output ".repeat(12)));
    app.model.say("[quiet]");
    let (status, new) = app.post(&format!("{root}/threads"), json!({"title":"Fresh","provider_id":"scripted","model":"m"})).await;
    assert_eq!(status, StatusCode::OK);
    let id = new["thread"]["id"].as_str().unwrap();
    app.state.store.set_project_master(&app.project_id, Some(id)).unwrap();
    app.asks_for(id, "Where are we?").await;
    app.until_asked(4).await;
    let fresh = app.prompt(3);
    assert!(
        fresh.contains("Build a shared world")
            && fresh.contains("Both walk into town")
            && fresh.contains("Pilot A")
            && fresh.contains("Pilot B"),
        "{fresh}"
    );
    app.model.say("Two tasks need integration.");
}
