//! Messages that arrive again because their answer got lost.
use super::*;

impl App {
    async fn send_named(&self, action: &str, name: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}/api/threads/{}/{action}?once={name}", self.base, self.thread_id);
        let reply = own_client().post(url).json(&body).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }
}

#[tokio::test]
async fn a_message_that_arrives_again_is_taken_once() {
    let app = app().await;
    let message = || json!({ "content": "Fix the header" });
    let (first, again) = tokio::join!(app.send_named("send", "message-1", message()), app.send_named("send", "message-1", message()));
    assert_eq!(first.0, StatusCode::ACCEPTED);
    assert_eq!(again.0, first.0, "the second hears how the first went");
    app.until_asked(1).await;
    app.model.say("Done.");
    app.until_idle().await;
    assert_eq!(app.send_named("send", "message-1", message()).await.0, first.0, "also when its reply has ended");
    app.until_idle().await;
    assert_eq!((app.said(), app.model.prompts.lock().unwrap().len()), (vec!["Fix the header".to_string(), "Done.".into()], 1));

    // The same words under another name are another message.
    app.send_named("send", "message-2", message()).await;
    app.until_asked(2).await;
}

#[tokio::test]
async fn one_that_was_refused_or_cut_off_is_not_taken_as_sent() {
    let app = app_on_disk().await;
    let turn_on = |on: bool| app.state.providers.write().unwrap().iter_mut().for_each(|provider| provider.enabled = on);
    turn_on(false);
    let (refused, _) = app.send_named("send", "message-1", json!({ "content": "Hello" })).await;
    assert!(refused.is_client_error(), "{refused}");
    turn_on(true);
    assert_eq!(app.send_named("send", "message-1", json!({ "content": "Hello" })).await.0, StatusCode::ACCEPTED);
    app.until_asked(1).await;

    // NB Code ended while it took this one: whether it is in the thread, only the person can see.
    let name = format!("/api/threads/{}/send message-3", app.thread_id);
    app.state.store.send_once(&name).unwrap();
    let (busy, _) = app.send_named("send", "message-3", json!({ "content": "Hello again" })).await;
    assert_eq!(busy, StatusCode::SERVICE_UNAVAILABLE, "it is still being taken, for all we know");
    let db = rusqlite::Connection::open(app.workspace.join("nb.sqlite")).unwrap();
    db.execute("UPDATE sent_once SET at_ms = at_ms - 90000 WHERE name = ?1", [&name]).unwrap();
    let (unsure, why) = app.send_named("send", "message-3", json!({ "content": "Hello again" })).await;
    assert_eq!(unsure, StatusCode::CONFLICT);
    assert!(why["error"].as_str().unwrap().contains("Look in the thread"), "{why}");
}

#[tokio::test]
async fn one_for_a_thread_that_is_gone_says_so() {
    let app = app().await;
    let url = format!("{}/api/projects/{}/thoughts?once=message-1", app.base, app.project_id);
    let queue = |thread: &str| own_client().post(&url).json(&json!({ "thread_id": thread, "content": "Later" })).send();
    assert_eq!(queue("thr_gone").await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(queue(&app.thread_id).await.unwrap().status(), StatusCode::OK, "a refused one can be sent again");
}

/// The first part of a message arrives, and then the connection stands still.
#[tokio::test]
async fn one_that_never_arrived_completely_can_be_sent_again() {
    use tokio::io::AsyncWriteExt as _;
    let app = app().await;
    let host = app.base.trim_start_matches("http://");
    let mut half = tokio::net::TcpStream::connect(host).await.unwrap();
    let path = format!("/api/threads/{}/send?once=message-1", app.thread_id);
    let head =
        format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n{{\"content\":");
    half.write_all(head.as_bytes()).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (sent, _) = app.send_named("send", "message-1", json!({ "content": "All of it" })).await;
    assert_eq!(sent, StatusCode::ACCEPTED);
    app.until_asked(1).await;
}

#[tokio::test]
async fn a_yes_that_arrives_again_is_taken_once_and_another_one_is_refused() {
    let app = app().await;
    app.state
        .store
        .create_approval(&nb_core::ApprovalRequest {
            id: "appr".into(),
            project_id: app.project_id.clone(),
            thread_id: Some(app.thread_id.clone()),
            lane_id: None,
            tool_name: "run_command".into(),
            canonical_args_json: "{}".into(),
            observation_digest: None,
            call_digest: "digest".into(),
            reason: "deploy".into(),
            status: "pending".into(),
            created_at: chrono::Utc::now(),
            decided_at: None,
        })
        .unwrap();
    let url = |name: &str| format!("{}/api/approvals/appr/decide?once={name}", app.base);
    let decide = |name: &str, approved: bool| own_client().post(url(name)).json(&json!({ "approved": approved })).send();
    assert_eq!(decide("answer-phone", false).await.unwrap().status(), StatusCode::OK);
    // The reply got lost, so the phone sends the same no again.
    let again = decide("answer-phone", false).await.unwrap();
    assert_eq!((again.status(), again.json::<Value>().await.unwrap()["again"].as_bool()), (StatusCode::OK, Some(true)));
    // Another device that still shows the card says yes, which counts for nothing.
    let late = decide("answer-tablet", true).await.unwrap();
    assert_eq!(late.status(), StatusCode::CONFLICT);
    assert_eq!(app.state.store.last_answer(&app.thread_id).unwrap(), Some(false));
}
