//! What goes on by itself after a refusal, and what must not.
use super::*;
use crate::retries::{self, GO_ON};
use chrono::{TimeDelta, Utc};
use nb_core::retries::{Retry, Whose};

const BUSY: &str = "Too many requests";

impl Model {
    /// Breaks off with this error, after these words.
    fn refuse(&self, words: &str, error: &str) {
        let words = json!({ "choices": [{ "delta": { "content": words } }] });
        let error = json!({ "error": { "message": error } });
        self.answer(StatusCode::OK, &format!("data: {words}\n\ndata: {error}\n\n"));
    }
}

impl App {
    fn retry(&self, id: &str) -> Option<Retry> {
        self.state.store.retry(id).unwrap().filter(|retry| retry.at.is_some())
    }

    /// As when enough time has passed.
    async fn later(&self) {
        retries::tick(&self.state, Utc::now() + TimeDelta::days(40)).await;
    }

    fn live(&self) -> Option<(String, String)> {
        self.state.live_threads.read().unwrap().get(&self.thread_id).cloned()
    }

    async fn state_of_thread(&self) -> Value {
        own_client().get(format!("{}/api/threads/{}/state", self.base, self.thread_id)).send().await.unwrap().json().await.unwrap()
    }

    fn requests(&self) -> usize {
        self.model.prompts.lock().unwrap().len()
    }

    /// Sends a message that is refused, and returns the wait for the next try.
    async fn refused(&self, words: &str) -> Retry {
        self.model.refuse(words, BUSY);
        self.thread("send", json!({ "content": "Build the page" })).await;
        self.until_idle().await;
        self.retry(&self.thread_id).expect("it waits for another try")
    }
}

#[tokio::test]
async fn a_refused_turn_goes_on_by_itself_where_it_stopped() {
    let app = app().await;
    let mut events = app.state.events_tx.subscribe();
    let retry = app.refused("The header is done.").await;
    let wait = retry.at.unwrap() - Utc::now();
    assert!(wait > TimeDelta::seconds(50) && wait < TimeDelta::seconds(90), "{wait}");
    assert_eq!((retry.why.reason.as_str(), retry.why.task.as_str()), ("Scripted is getting too many requests.", "Build the page"));
    let (status, detail) = app.live().unwrap();
    assert!(status == retries::WAITING && detail.contains("Tries again at "), "{status}: {detail}");
    assert_eq!(app.state_of_thread().await["retry"]["reason"], "Scripted is getting too many requests.");
    let mut told = vec![];
    while let Ok(event) = events.try_recv() {
        told.push(event["event"]["type"].as_str().unwrap_or_default().to_string());
    }
    assert!(told.contains(&"turn_waits".into()) && !told.contains(&"turn_complete".into()), "nobody is called for it: {told:?}");

    retries::tick(&app.state, Utc::now()).await;
    assert_eq!(app.requests(), 1, "it is not time yet");
    app.model.say("The footer is done too.");
    app.later().await;
    app.until("it goes on", |a| a.said().len() == 4 && !a.state.is_busy(&a.thread_id)).await;
    assert!(app.prompt(1).starts_with(GO_ON), "{}", app.prompt(1));
    assert!(app.model.conversation.lock().unwrap().contains("The header is done."), "it knows what it did");
    assert_eq!(app.said()[2..], ["Tried again", "The footer is done too."]);
    assert!(app.state.store.retry(&app.thread_id).unwrap().is_none(), "the next refusal counts from the start");
    assert!(app.state_of_thread().await["retry"].is_null());
}

#[tokio::test]
async fn the_waits_grow_and_leave_no_trail_until_it_gives_up() {
    let app = app().await;
    let first = app.refused("Half").await;
    for (refused, least) in [(2, 2), (3, 5), (4, 10)] {
        app.model.refuse("", BUSY);
        app.later().await;
        app.until("it was refused again", |a| a.retry(&a.thread_id).is_some_and(|retry| retry.why.refused == refused)).await;
        app.until_idle().await;
        let wait = app.retry(&app.thread_id).unwrap().at.unwrap() - Utc::now();
        assert!(wait > TimeDelta::seconds(least * 60 - 10), "{refused}: {wait}");
        assert_eq!(app.said().len(), 2, "{:?}", app.said());
    }

    let mut last = Retry { at: Some(Utc::now()), ..first };
    last.why.refused = 40;
    app.state.store.save_retry(&last).unwrap();
    app.model.refuse("", BUSY);
    app.later().await;
    app.until("it gives up", |a| a.live().is_some_and(|(status, _)| status == "error")).await;
    app.until_idle().await;
    assert!(app.state.store.retry(&app.thread_id).unwrap().is_none());
}

#[tokio::test]
async fn what_waiting_does_not_solve_is_not_tried_again() {
    for error in [
        "HTTP 400: the request is not valid",
        "HTTP 401: bad key",
        "Please run /login",
        "HTTP 402: insufficient credit",
        "model not found",
        "Your spending limit of $5 for today is reached.",
        "exit status 3",
    ] {
        let app = app().await;
        app.model.refuse("Half", error);
        app.thread("send", json!({ "content": "one" })).await;
        app.until_idle().await;
        assert!(app.state.store.retry(&app.thread_id).unwrap().is_none(), "{error}");
        assert_eq!(app.live().unwrap().0, "error", "{error}");
        app.later().await;
        assert_eq!(app.requests(), 1, "{error}");
    }
}

#[tokio::test]
async fn stop_ends_the_wait_and_a_stopped_turn_never_waits() {
    for by_its_own_button in [false, true] {
        let app = app().await;
        app.refused("Half").await;
        let stopped = if by_its_own_button {
            let url = format!("{}/api/threads/{}/retry", app.base, app.thread_id);
            own_client().delete(url).send().await.unwrap().json::<Value>().await.unwrap()
        } else {
            app.thread("stop", json!({})).await.1
        };
        assert_eq!(stopped["stopped"], true);
        assert_eq!((app.retry(&app.thread_id), app.live()), (None, None));
        app.later().await;
        assert_eq!(app.requests(), 1);
        assert_eq!(app.thread("retry", json!({})).await.0, StatusCode::CONFLICT, "nothing is left to try");
    }

    let app = app().await;
    app.thread("send", json!({ "content": "one" })).await;
    app.until_asked(1).await;
    app.thread("stop", json!({})).await;
    assert!(app.state.store.retry(&app.thread_id).unwrap().is_none());
}

#[tokio::test]
async fn a_newer_message_takes_the_place_of_the_next_try() {
    let app = app().await;
    app.refused("Half").await;
    app.model.say("Something else, done.");
    app.thread("send", json!({ "content": "Do something else" })).await;
    app.until_idle().await;
    assert!(app.state.store.retry(&app.thread_id).unwrap().is_none());
    app.later().await;
    assert_eq!((app.requests(), app.said().last().unwrap().as_str()), (2, "Something else, done."));

    // One that an older version of NB Code didn't end.
    app.state
        .store
        .save_retry(&Retry { whose: Whose::Thread(app.thread_id.clone()), at: Some(Utc::now()), why: Default::default() })
        .unwrap();
    app.later().await;
    assert_eq!((app.requests(), app.retry(&app.thread_id)), (2, None));
}

#[tokio::test]
async fn a_thread_that_was_put_away_is_left_alone() {
    let app = app().await;
    app.refused("Half").await;
    app.state.store.update_thread(&app.thread_id, None, Some("completed"), None, None, None, None).unwrap();
    app.later().await;
    assert_eq!((app.requests(), app.retry(&app.thread_id)), (1, None));
}

#[tokio::test]
async fn try_now_does_not_wait_and_starts_once() {
    let app = app().await;
    app.refused("Half").await;
    let (first, second) = tokio::join!(app.thread("retry", json!({})), app.thread("retry", json!({})));
    let mut answers = [first.0, second.0];
    answers.sort();
    assert_eq!(answers, [StatusCode::OK, StatusCode::CONFLICT]);
    app.until_asked(2).await;
    app.later().await;
    app.model.say("Done.");
    app.until_idle().await;
    assert_eq!(app.requests(), 2);
}

#[tokio::test]
async fn what_was_queued_goes_out_after_the_work_before_it() {
    let app = app().await;
    app.thread("send", json!({ "content": "one" })).await;
    app.until_asked(1).await;
    app.thread("send", json!({ "content": "then two" })).await;
    app.model.refuse("Half", BUSY);
    app.until_idle().await;
    app.model.say("one is done");
    app.model.say("two is done");
    app.later().await;
    app.until("both are done", |a| a.said().last().is_some_and(|last| last == "two is done")).await;
    assert_eq!(app.said()[2..], ["Tried again", "one is done", "then two", "two is done"]);
}

#[tokio::test]
async fn a_reply_that_was_cut_off_goes_on_at_once_and_not_for_ever() {
    const CUT_OFF: &str = "Grok was cut off, because its program ended.";
    let app = app().await;
    app.model.refuse("The header is done.", CUT_OFF);
    app.thread("send", json!({ "content": "Build the page" })).await;
    app.until_idle().await;
    let retry = app.retry(&app.thread_id).expect("it goes on by itself");
    let wait = retry.at.unwrap() - Utc::now();
    assert!(wait <= TimeDelta::seconds(5), "{wait}");
    assert!(retry.why.cause == "cut_off" && retry.why.reason.ends_with(CUT_OFF), "{:?}", retry.why);

    // Other refusals don't count for this, and one in between starts the count again.
    for (refused, error) in [(2, BUSY), (3, BUSY), (4, CUT_OFF), (5, CUT_OFF), (6, CUT_OFF)] {
        app.model.refuse("A little more.", error);
        app.later().await;
        app.until("it was cut off again", |a| a.retry(&a.thread_id).is_some_and(|retry| retry.why.refused == refused)).await;
        app.until_idle().await;
        assert!(app.prompt(refused as usize - 1).starts_with(GO_ON));
    }
    app.model.refuse("A little more.", CUT_OFF);
    app.later().await;
    app.until("a person has to look", |a| a.live().is_some_and(|(status, _)| status == "error")).await;
    app.until_idle().await;
    assert!(app.state.store.retry(&app.thread_id).unwrap().is_none());
    assert_eq!(app.requests(), 7);
}

#[tokio::test]
async fn the_wait_outlives_the_app() {
    let app = app_on_disk().await;
    let lane = app.helper("Report").await.unwrap();
    app.until_asked(1).await;
    app.model.refuse("Half of it", BUSY);
    app.until_lane(&lane.id, "queued").await;
    app.refused("Half").await;

    // The next start: what it finds in the file, and nothing in memory.
    let store = nb_core::Store::open(&app.workspace.join("nb.sqlite")).unwrap();
    assert_eq!(store.waiting_retries().unwrap().len(), 2);
    app.state.live_threads.write().unwrap().clear();
    crate::api::recover_interrupted_turns(&app.state);
    assert_eq!(app.lane(&lane.id).status, "queued", "it isn't taken for one that was cut off");
    assert_eq!(app.state.store.count_running_lanes(), 0, "an update need not wait for it");

    app.model.say("Done.");
    app.model.say("Done.");
    app.later().await;
    app.later().await;
    app.until("both went on", |a| a.requests() == 4 && a.state.store.waiting_retries().unwrap().is_empty()).await;
    app.until_lane(&lane.id, "completed").await;
}

#[tokio::test]
async fn threads_refused_together_come_back_one_after_another() {
    let app = app().await;
    let mut threads = vec![app.thread_id.clone()];
    for _ in 0..5 {
        let (kind, to) = (nb_core::ThreadKind::Task, Some("scripted".into()));
        threads.push(app.state.store.create_thread(&app.project_id, kind, "T".into(), to, Some("m".into()), None, None).unwrap().id);
    }
    for id in &threads {
        app.model.refuse("Half", BUSY);
        app.post(&format!("/api/threads/{id}/send"), json!({ "content": "one" })).await;
    }
    app.until("all wait", |a| a.state.store.waiting_retries().unwrap().len() == 6).await;
    let times: Vec<_> = app.state.store.waiting_retries().unwrap().into_iter().filter_map(|retry| retry.at).collect();
    assert!(times.windows(2).all(|two| two[1] - two[0] >= TimeDelta::seconds(5)), "{times:?}");

    // Also when all of them are overdue, as after a night with the lid closed.
    for more in 1..=3 {
        app.later().await;
        app.until_asked(6 + more).await;
        assert_eq!(app.state.store.waiting_retries().unwrap().len(), 6 - more);
    }
}

#[tokio::test]
async fn threads_refused_on_different_providers_come_back_together() {
    let app = app().await;
    // Register a second provider account pointing at the same scripted mock server.
    {
        let mut providers = app.state.providers.write().unwrap();
        let mut second = providers.iter().find(|p| p.id == "scripted").expect("scripted provider").clone();
        second.id = "scripted-b".into();
        second.display_name = "Scripted B".into();
        providers.push(second);
    }
    let make = |provider: &str| {
        app.state
            .store
            .create_thread(&app.project_id, nb_core::ThreadKind::Task, provider.into(), Some(provider.into()), Some("m".into()), None, None)
            .unwrap()
            .id
    };
    let a1 = app.thread_id.clone();
    let a2 = make("scripted");
    let b1 = make("scripted-b");
    let b2 = make("scripted-b");
    for id in [&a1, &a2, &b1, &b2] {
        app.model.refuse("Half", BUSY);
        app.post(&format!("/api/threads/{id}/send"), json!({ "content": "one" })).await;
    }
    app.until("all four wait", |a| a.state.store.waiting_retries().unwrap().len() == 4).await;

    // One tick brings back one thread per provider account (2 total), keeping the second on each waiting.
    app.later().await;
    app.until_asked(6).await;
    assert_eq!(app.state.store.waiting_retries().unwrap().len(), 2);

    // Next tick brings back the remaining two (one per provider).
    app.later().await;
    app.until_asked(8).await;
    assert!(app.state.store.waiting_retries().unwrap().is_empty());
}

#[tokio::test]
async fn a_goal_goes_on_with_its_refused_turn() {
    let app = app().await;
    app.model.refuse("Half", BUSY);
    app.thread("send", json!({ "content": "/goal the page is there" })).await;
    app.until_idle().await;
    let paused = app.state.store.goal(&app.thread_id).unwrap().unwrap();
    assert_eq!(paused.status, nb_core::goals::GoalStatus::Paused);
    app.later().await;
    app.until_asked(2).await;
    let goal = app.state.store.goal(&app.thread_id).unwrap().unwrap();
    assert_eq!((goal.status, goal.id), (nb_core::goals::GoalStatus::Active, paused.id));
}

#[tokio::test]
async fn an_agent_with_a_session_goes_on_in_it() {
    let app = app().await;
    let script = r#"read -r line; echo "$line" > prompt.$n
echo '{"type":"system","subtype":"init","session_id":"session-1"}'
if [ $n = 1 ]; then
    echo '{"type":"result","is_error":true,"result":"You'\''ve hit your session limit · resets RESET (UTC)","session_id":"session-1"}'; exit 1
fi
echo '{"type":"result","is_error":false,"result":"All done","session_id":"session-1"}'"#;
    let resets = Utc::now() + TimeDelta::hours(3);
    let agent = Agent::install(&app, "claude", "claude_cli", &script.replace("RESET", &resets.format("%-I:%M%P").to_string()));
    app.thread("send", json!({ "content": "Build the page" })).await;
    app.until_idle().await;
    let retry = app.retry(&app.thread_id).unwrap_or_else(|| panic!("{:?}", app.said()));
    let late = retry.at.unwrap() - resets;
    assert!(late.num_minutes().abs() < 5, "when the plan has room again, whatever the clock here says: {late}");
    app.later().await;
    app.until("it goes on", |a| a.said().last().is_some_and(|last| last == "All done")).await;
    assert!(agent.saw("args.2").contains("session-1"), "{}", agent.saw("args.2"));
    assert!(agent.saw("prompt.2").contains("Go on with the task where it stopped"), "{}", agent.saw("prompt.2"));
}

#[tokio::test]
async fn a_message_that_got_no_answer_comes_along_until_it_has_one() {
    let app = app().await;
    let script = r#"read -r line; echo "$line" > prompt.$n
echo '{"type":"system","subtype":"init","session_id":"session-1"}'
if [ $n = 3 ]; then
    echo '{"type":"assistant","message":{"content":[{"type":"text","text":"The header is done."}]},"session_id":"session-1"}'
fi
if [ $n -le 3 ]; then
    echo '{"type":"result","is_error":true,"result":"Claude was cut off, because its program ended.","session_id":"session-1"}'; exit 1
fi
echo '{"type":"result","is_error":false,"result":"All done","session_id":"session-1"}'"#;
    let agent = Agent::install(&app, "claude", "claude_cli", script);
    app.thread("send", json!({ "content": "Build the page" })).await;
    for refused in 1..=3 {
        app.until("it was cut off", |a| a.retry(&a.thread_id).is_some_and(|retry| retry.why.refused == refused)).await;
        app.until_idle().await;
        app.later().await;
    }
    app.until("it is done", |a| a.said().last().is_some_and(|last| last == "All done")).await;
    for (at, comes_along) in [(2, true), (3, true), (4, false)] {
        assert!(agent.saw(&format!("args.{at}")).contains("session-1"), "it goes on in its own conversation");
        let prompt = agent.saw(&format!("prompt.{at}"));
        assert!(prompt.contains("Go on with the task where it stopped"), "{prompt}");
        assert_eq!(prompt.contains("Build the page"), comes_along, "{at}: {prompt}");
    }
}

#[tokio::test]
async fn a_refused_helper_waits_goes_on_and_then_reports() {
    let app = app().await;
    let lane = app.helper("Report").await.unwrap();
    app.until_asked(1).await;
    app.model.refuse("Chapter one is written.", BUSY);
    app.until_lane(&lane.id, "queued").await;
    let activity = app.lane(&lane.id).activity_detail.unwrap();
    assert!(activity.starts_with("Tries again at ") && activity.ends_with("M. Scripted is getting too many requests."), "{activity}");
    assert!(app.said().is_empty(), "nothing failed yet: {:?}", app.said());

    app.model.refuse("", BUSY);
    app.later().await;
    app.until("it was refused again", |a| a.retry(&lane.id).is_some_and(|retry| retry.why.refused == 2)).await;
    app.until_lane(&lane.id, "queued").await;
    app.model.say("The report is done.");
    app.later().await;
    app.until_lane(&lane.id, "completed").await;
    assert!(app.model.conversation.lock().unwrap().contains("Chapter one is written."), "it knows how far it was");
    let told = app.state.store.list_timeline(&app.project_id, None, Some(&lane.id), 50).unwrap();
    assert_eq!(told.iter().filter(|item| item.content == GO_ON).count(), 1, "it is told once");
    app.until("the thread hears of it", |a| a.said().len() == 1).await;
    assert!(app.said()[0].contains("The report is done."), "{:?}", app.said());
    assert!(app.state.store.retry(&lane.id).unwrap().is_none());
}

#[tokio::test]
async fn a_helper_that_is_stopped_or_really_failed_does_not_come_back() {
    let app = app().await;
    let stopped = app.helper("Stopped").await.unwrap();
    app.until_asked(1).await;
    app.model.refuse("Half", BUSY);
    app.until_lane(&stopped.id, "queued").await;
    cancel_subagent_lane_cascade(&app.state, &stopped.id).unwrap();
    app.later().await;
    assert_eq!((app.lane(&stopped.id).status.as_str(), app.requests()), ("cancelled", 1));

    let failed = app.helper("Failed").await.unwrap();
    app.until_asked(2).await;
    app.model.refuse("Half", "HTTP 401: bad key");
    app.until_lane(&failed.id, "failed").await;
    app.until("the thread hears of it", |a| a.said().iter().any(|said| said.contains("Failed]** (`failed`)"))).await;
    app.later().await;
    assert_eq!(app.lane(&failed.id).status, "failed");
    // The agent of the thread goes on with what it hears, and nobody else does.
    app.until_asked(3).await;
    app.model.say("Noted.");
    app.until_idle().await;
    app.later().await;
    assert_eq!((app.lane(&failed.id).status.as_str(), app.requests()), ("failed", 3));

    // What it is asked meanwhile takes the place of the next try.
    let asked = app.helper("Asked").await.unwrap();
    app.until_asked(4).await;
    app.model.refuse("Half", BUSY);
    app.until_lane(&asked.id, "queued").await;
    send_lane_message(app.state.clone(), &app.project_id, &asked.id, "Something else".into(), None, None, None).await.unwrap();
    app.until_asked(5).await;
    assert!(app.state.store.retry(&asked.id).unwrap().is_none());
}
