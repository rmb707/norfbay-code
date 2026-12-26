//! What the message box asks of the daemon: drafts put aside, earlier messages, going back to one, and links.
use super::*;
use reqwest::Method;

impl App {
    async fn ask(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let reply = own_client().request(method, format!("{}{path}", self.base)).json(&body).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    async fn messages(&self, rest: &str) -> Value {
        self.ask(Method::GET, &format!("/api/threads/{}/messages{rest}", self.thread_id), Value::Null).await.1
    }

    /// Sends a message, gets `reply`, and leaves `text` in the project's file as if the agent had written it.
    async fn turn(&self, message: &str, reply: &str, text: &str) {
        self.model.say(reply);
        assert_eq!(self.thread("send", json!({ "content": message })).await.0, StatusCode::ACCEPTED);
        self.until("the reply is saved", |a| a.said().last().is_some_and(|said| said == reply)).await;
        self.until_idle().await;
        std::fs::write(self.workspace.join("app.txt"), text).unwrap();
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.workspace.join("app.txt")).unwrap()
    }
}

#[tokio::test]
async fn a_draft_put_aside_waits_until_it_is_deleted() {
    let app = app().await;
    let draft = json!({ "text": "half a thought", "attachments": [{ "path": "/tmp/a.png" }] });
    let (status, saved) = app.ask(Method::POST, "/api/stash", json!({ "thread_id": app.thread_id, "draft": draft })).await;
    assert_eq!(status, StatusCode::OK);
    let (_, list) = app.ask(Method::GET, "/api/stash", Value::Null).await;
    assert_eq!((&list["drafts"][0]["draft"], &list["drafts"][0]["thread_title"]), (&draft, &json!("T")));
    let path = format!("/api/stash/{}", saved["id"].as_str().unwrap());
    assert_eq!(app.ask(Method::DELETE, &path, Value::Null).await.1["deleted"], true);
    assert_eq!(app.ask(Method::DELETE, &path, Value::Null).await.1["deleted"], false);
}

#[tokio::test]
async fn earlier_messages_come_newest_first_and_page_by_page() {
    let app = app().await;
    for (message, reply) in [("one", "a"), ("two", "b"), ("three", "c")] {
        app.model.say(reply);
        app.thread("send", json!({ "content": message })).await;
        app.until("the reply is saved", |a| a.said().last().is_some_and(|said| said == reply)).await;
        app.until_idle().await;
    }
    let texts =
        |page: &Value| page["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let page = app.messages("?limit=2").await;
    assert_eq!(texts(&page), ["three", "two"]);
    let before = page["messages"][1]["id"].as_str().unwrap();
    assert_eq!(texts(&app.messages(&format!("?before={before}")).await), ["one"]);
}

#[tokio::test]
async fn editing_from_a_message_keeps_or_puts_back_the_files() {
    let app = app().await;
    app.repository().await;
    app.turn("one", "First.", "after one\n").await;
    app.turn("two", "Second.", "after two\n").await;
    app.turn("three", "Third.", "after three\n").await;
    let sent = app.messages("").await;
    let path = |n: usize| format!("/api/threads/{}/messages/{}/rewind", app.thread_id, sent["messages"][n]["id"].as_str().unwrap());

    let (_, preview) = app.ask(Method::GET, &path(0), Value::Null).await;
    assert_eq!(preview, json!({ "later": 1, "files": { "changes": [{ "path": "app.txt", "change": "changed" }], "blocked": null } }));
    assert_eq!(app.ask(Method::POST, &path(0), json!({ "files": false })).await.0, StatusCode::OK);
    assert_eq!((app.said(), app.file().as_str()), (["one", "First.", "two", "Second."].map(String::from).to_vec(), "after three\n"));

    // A second window still shows the message that is gone.
    let (status, gone) = app.ask(Method::POST, &path(0), json!({ "files": false })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(gone["error"].as_str().unwrap().contains("no longer in the thread"), "{gone}");

    assert_eq!(app.ask(Method::POST, &path(1), json!({ "files": true })).await.0, StatusCode::OK);
    assert_eq!((app.said(), app.file().as_str()), (["one", "First."].map(String::from).to_vec(), "after one\n"));

    // The model hears nothing of what was taken back.
    app.turn("two again", "Better.", "x\n").await;
    assert_eq!(app.said(), ["one", "First.", "two again", "Better."]);
    let (_, unchanged) = app.ask(Method::GET, &path(2), Value::Null).await;
    assert_eq!(unchanged["later"], 3);
}

#[tokio::test]
async fn going_back_waits_for_the_reply_and_works_without_git() {
    let app = app().await;
    app.thread("send", json!({ "content": "one" })).await;
    app.until_asked(1).await;
    let id = app.messages("").await["messages"][0]["id"].as_str().unwrap().to_string();
    let path = format!("/api/threads/{}/messages/{id}/rewind", app.thread_id);
    let (status, busy) = app.ask(Method::POST, &path, json!({ "files": false })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(busy["error"].as_str().unwrap().contains("or stop it"), "{busy}");
    app.model.say("First.");
    app.until_idle().await;
    let (_, preview) = app.ask(Method::GET, &path, Value::Null).await;
    assert_eq!(preview, json!({ "later": 1, "files": null }));
    assert_eq!(app.ask(Method::POST, &path, json!({ "files": true })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.ask(Method::POST, &path, json!({ "files": false })).await.0, StatusCode::OK);
    assert!(app.said().is_empty());
}

#[tokio::test]
async fn a_message_taken_from_the_queue_is_either_edited_or_sent() {
    let app = app().await;
    app.thread("send", json!({ "content": "one" })).await;
    app.until_asked(1).await;
    let (_, queued) =
        app.post(&format!("/api/projects/{}/thoughts", app.project_id), json!({ "thread_id": app.thread_id, "content": "next" })).await;
    let path = format!("/api/thoughts/{}", queued["thought"]["id"].as_str().unwrap());
    assert_eq!(app.ask(Method::DELETE, &path, Value::Null).await.1["removed"], true);
    assert_eq!(app.ask(Method::DELETE, &path, Value::Null).await.1["removed"], false);
    app.model.say("Done.");
    app.until_idle().await;
    assert_eq!(app.said(), ["one", "Done."]);
}

#[tokio::test]
async fn the_agent_is_told_how_to_follow_a_link_to_a_thread() {
    let app = app().await;
    let message = "Do it like [@Fix login](nb-thread://thread_1)";
    app.model.say("Done.");
    app.thread("send", json!({ "content": message })).await;
    app.until_idle().await;
    let asked = app.model.prompts.lock().unwrap()[0].clone();
    assert!(asked.starts_with(message) && asked.contains("read_thread"), "{asked}");
    assert_eq!(app.said()[0], message, "the person sees what they wrote");
}

#[tokio::test]
async fn a_photo_nobody_can_open_is_refused_in_plain_words() {
    use base64::Engine as _;
    let app = app().await;
    let broken = base64::engine::general_purpose::STANDARD.encode(b"\0\0\0\x18ftypheic and nothing else");
    let (status, reply) = app.post("/api/fs/attachments", json!({ "filename": "IMG_1.HEIC", "data_base64": broken })).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(reply["error"].as_str().unwrap().contains("Save it as a JPEG"), "{reply}");
}

#[tokio::test]
async fn a_next_message_is_asked_for_once_and_never_while_something_waits() {
    let app = app().await;
    let suggest = || crate::suggestions::suggest(&app.state, &app.thread_id);
    assert_eq!(suggest().await.unwrap(), None, "nothing was said yet");
    app.turn("Fix the header", "The header is fixed. The tests are not run yet.", "one").await;

    app.model.say("Run the tests");
    let before = app.model.prompts.lock().unwrap().len();
    let (first, second) = tokio::join!(suggest(), suggest());
    assert_eq!(first.unwrap().as_deref(), Some("Run the tests"));
    assert_eq!(second.unwrap().as_deref(), Some("Run the tests"));
    assert_eq!(suggest().await.unwrap().as_deref(), Some("Run the tests"));
    let asked = app.model.prompts.lock().unwrap().split_off(before);
    assert_eq!(asked.len(), 1, "one request for one reply");
    assert!(asked[0].contains("The tests are not run yet"));

    let thread = app.state.store.get_thread(&app.thread_id).unwrap().unwrap();
    app.state.store.enqueue_thought(&thread.project_id, &app.thread_id, "Next thing").unwrap();
    assert_eq!(suggest().await.unwrap(), None, "a message is waiting already");
}
