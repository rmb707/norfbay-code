//! Sessions as agents and people reach them, over a real connection. Those with a window need the programs that
//! `machine` needs and `zenity`, and say so when they are left out.

use super::*;
use crate::user_shell::is_running;
use futures::{SinkExt, StreamExt};
use reqwest::Method;
use std::path::PathBuf;
use tokio_tungstenite::tungstenite::Message as Sent;

struct Shop {
    state: Arc<AppState>,
    place: Place,
    base: String,
    thread_id: String,
}

impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.place.root);
    }
}

type Answer = (StatusCode, Value);
type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl Shop {
    /// A project with these actions, all of which the person agreed to.
    async fn with(actions: Value) -> Self {
        let shop = Self::unasked(actions).await;
        for action in shop.place.file().actions {
            crate::project_actions::agree(&shop.state, &shop.place, &action).unwrap();
        }
        shop
    }

    async fn unasked(actions: Value) -> Self {
        let (state, mut project, mut thread) = crate::orchestrator::tests::make_test_state();
        let root = std::env::temp_dir().join(nb_core::new_id("desktop-test"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("nb.json"), json!({ "actions": actions }).to_string()).unwrap();
        (project.id, project.workspace_root) = (nb_core::new_id("proj"), root.display().to_string());
        state.store.upsert_project(&project).unwrap();
        (thread.id, thread.project_id) = (nb_core::new_id("thr"), project.id.clone());
        state.store.upsert_imported_thread(&thread).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("127.0.0.1:{}/api/projects/{}/threads/{}/desktop", listener.local_addr().unwrap().port(), project.id, thread.id);
        let app = routes().with_state(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { state, place: Place { project, root, thread_id: None }, base, thread_id: thread.id }
    }

    async fn ask(&self, method: Method, more: &str, asker: Option<&str>, body: Value) -> reqwest::Response {
        let mut request = reqwest::Client::new().request(method, format!("http://{}{more}", self.base));
        if let Some(asker) = asker {
            request = request.header(ASKER_HEADER, asker);
        }
        if !body.is_null() {
            request = request.json(&body);
        }
        request.send().await.unwrap()
    }

    async fn json(&self, method: Method, more: &str, asker: Option<&str>, body: Value) -> Answer {
        let answer = self.ask(method, more, asker, body).await;
        let status = answer.status();
        let text = answer.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(json!({ "error": text })))
    }

    /// The agent of this thread.
    async fn agent(&self, method: Method, more: &str, body: Value) -> Answer {
        self.json(method, more, Some(&self.thread_id), body).await
    }

    async fn open(&self, action: &str) -> String {
        let (status, answer) = self.agent(Method::POST, "", json!({ "action": action })).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer["session"]["id"].as_str().unwrap().into()
    }

    async fn frame(&self, session: &str) -> (u64, Vec<u8>) {
        let answer = self.ask(Method::GET, &format!("/frame?session={session}"), Some(&self.thread_id), Value::Null).await;
        assert_eq!(answer.status(), StatusCode::OK);
        let id = answer.headers()["x-nb-frame"].to_str().unwrap().parse().unwrap();
        (id, answer.bytes().await.unwrap().to_vec())
    }

    /// Waits until the screen has something on it, and then doesn't change any more.
    async fn drawn(&self, session: &str) -> u64 {
        let empty = picture::Screen::empty(SIZE).png().unwrap();
        let (_, mut last) = self.frame(session).await;
        for _ in 0..150 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let (id, png) = self.frame(session).await;
            // The cursor in a field blinks.
            if png != empty && last != empty && png.len().abs_diff(last.len()) < 60 {
                return id;
            }
            last = png;
        }
        panic!("nothing was drawn")
    }

    async fn act(&self, session: &str, frame: u64, act: Value) -> Answer {
        self.agent(Method::POST, "/input", json!({ "session": session, "frame": frame, "act": act })).await
    }

    async fn ended(&self) -> Value {
        for _ in 0..150 {
            let (_, answer) = self.agent(Method::GET, "", Value::Null).await;
            if !answer["session"]["ended"].is_null() {
                return answer["session"]["ended"].clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("it goes on")
    }

    async fn watch(&self, session: &str) -> Socket {
        tokio_tungstenite::connect_async(format!("ws://{}/live?session={session}", self.base)).await.unwrap().0
    }
}

/// The next note for which this holds. Pictures on the way are taken like a page does.
async fn note(socket: &mut Socket, is_it: impl Fn(&Value) -> bool) -> Value {
    let find = async {
        loop {
            match socket.next().await.expect("the connection ended").unwrap() {
                Sent::Text(text) => {
                    let note: Value = serde_json::from_str(&text).unwrap();
                    if is_it(&note) {
                        return note;
                    }
                }
                Sent::Binary(_) => socket.send(Sent::text(r#"{"type":"drawn"}"#)).await.unwrap(),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), find).await.expect("no such note")
}

async fn tell(socket: &mut Socket, message: Value) {
    socket.send(Sent::text(message.to_string())).await.unwrap();
}

async fn until(what: &str, is_so: impl Fn() -> bool) {
    for _ in 0..100 {
        if is_so() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never: {what}");
}

fn can_run(program: &str) -> bool {
    let missing = machine::problem().or_else(|| (!PathBuf::from(program).is_file()).then(|| format!("{program} is missing")));
    if let Some(missing) = &missing {
        eprintln!("left out: {missing}");
    }
    missing.is_none()
}

const DIALOG: &str = "/usr/bin/zenity";

fn dialog() -> Value {
    json!({ "ask": "zenity --entry --title Order --text 'Your name'" })
}

#[tokio::test]
async fn only_what_the_person_agreed_to_can_be_started() {
    let shop = Shop::unasked(json!({ "ask": "sleep 1", "setup": "sleep 1" })).await;
    let (_, seen) = shop.agent(Method::GET, "", Value::Null).await;
    assert_eq!((seen["actions"].as_array().unwrap().len(), &seen["actions"][0]["agreed"]), (1, &json!(false)), "{seen}");
    assert_eq!(seen["actions"][0]["digest"], Value::Null, "an agent isn't told how to agree");
    let digest = shop.place.file().action("ask").unwrap().digest();
    let start = |body| shop.agent(Method::POST, "", body);
    // Where nothing can run, everybody hears that first. Who may start what is the same there.
    let refused = if machine::problem().is_some() { StatusCode::NOT_IMPLEMENTED } else { StatusCode::CONFLICT };
    let may_start = |is_agent, body: Value| {
        let place = Place { project: shop.place.project.clone(), root: shop.place.root.clone(), thread_id: None };
        let asked = Asked { thread_id: shop.thread_id.clone(), place, is_agent, only_looks: false };
        serde_json::from_value(body).is_ok_and(|req| asked.task(&shop.state, &req).is_ok())
    };
    for (body, status) in [
        (json!({ "action": "ask" }), refused),
        (json!({ "action": "ask", "digest": digest }), refused),
        (json!({ "action": "setup" }), refused),
        (json!({ "action": "sleep 1" }), refused),
        (json!({ "action": "ask", "command": "sleep 1" }), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let (is, answer) = start(body.clone()).await;
        assert_eq!(is, status, "{body}: {answer}");
        assert!(!may_start(true, body.clone()), "{body}");
    }
    // What a person saw has changed since.
    let before = json!({ "action": "ask", "digest": "00" });
    let (status, _) = shop.json(Method::POST, "", None, before.clone()).await;
    assert_eq!(status, refused);
    assert!(!may_start(false, before) && may_start(false, json!({ "action": "ask", "digest": digest })));
    assert!(lock(&SESSIONS).get(&shop.thread_id).is_none());
}

#[tokio::test]
async fn nobody_gets_to_the_program_of_another_thread() {
    let shop = Shop::with(json!({ "ask": "sleep 1" })).await;
    let (status, _) = shop.json(Method::GET, "", Some("thr_other"), Value::Null).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = shop.json(Method::POST, "", Some("thr_other"), json!({ "action": "ask" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let elsewhere = format!("http://{}", shop.base.replace(&shop.place.project.id, "proj_other"));
    assert_eq!(reqwest::get(elsewhere).await.unwrap().status(), StatusCode::NOT_FOUND);
    let (status, answer) = shop.act("desktop_gone", 0, json!({ "do": "click", "x": 1, "y": 1 })).await;
    assert_eq!((status, &answer["error"]), (StatusCode::CONFLICT, &json!(ENDED)));
    assert!(tokio_tungstenite::connect_async(format!("ws://{}/live?session=desktop_gone", shop.base)).await.is_err());
}

#[tokio::test]
async fn a_project_around_the_home_folder_is_refused() {
    let shop = Shop::with(json!({ "ask": "sleep 1" })).await;
    let asked = |root| {
        let place = Place { project: shop.place.project.clone(), root, thread_id: None };
        Asked { thread_id: shop.thread_id.clone(), place, is_agent: false, only_looks: false }
    };
    let around = asked(nb_core::nb_home_dir().parent().unwrap().to_path_buf());
    assert!(around.problem(&shop.state).await.unwrap().contains("home folder"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_uses_a_real_window() {
    if !can_run(DIALOG) {
        return;
    }
    let shop = Shop::with(dialog()).await;
    let session = shop.open("ask").await;
    let frame = shop.drawn(&session).await;
    let (status, answer) = shop.agent(Method::POST, "", json!({ "action": "ask" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "one at a time: {answer}");
    let done = |act| shop.act(&session, frame, act);
    let ok = |(status, answer): Answer| assert_eq!(status, StatusCode::OK, "{answer}");
    ok(done(json!({ "do": "text", "text": "wrong" })).await);
    ok(done(json!({ "do": "key", "key": "a", "modifiers": ["ctrl"] })).await);
    ok(done(json!({ "do": "text", "text": "Zoë $HOME `id` \"世" })).await);
    let (_, seen) = shop.agent(Method::GET, "", Value::Null).await;
    assert_eq!(seen["session"]["used_by"], "agent");
    ok(done(json!({ "do": "key", "key": "Enter" })).await);
    let ended = shop.ended().await;
    assert_eq!(ended["reason"], "The program closed.");
    assert!(ended["output"].as_str().unwrap().lines().any(|line| line == "Zoë $HOME `id` \"世"), "{ended}");
    assert_eq!(done(json!({ "do": "key", "key": "Enter" })).await.0, StatusCode::CONFLICT, "after its end");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mouse_has_one_owner() {
    if !can_run(DIALOG) {
        return;
    }
    let shop = Shop::with(dialog()).await;
    let session = shop.open("ask").await;
    let frame = shop.drawn(&session).await;
    let click = json!({ "do": "click", "x": 900, "y": 700 });
    let (mut one, mut two) = (shop.watch(&session).await, shop.watch(&session).await);
    let input = json!({ "type": "input", "act": click });

    tell(&mut one, input.clone()).await;
    note(&mut one, |note| note["type"] == "refused").await;
    tell(&mut one, json!({ "type": "control", "take": true })).await;
    note(&mut one, |note| note["yours"] == true).await;
    note(&mut two, |note| note["session"]["used_by"] == "person" && note["yours"] == false).await;
    let (status, answer) = shop.act(&session, frame, click.clone()).await;
    assert_eq!((status, &answer["error"]), (StatusCode::CONFLICT, &json!(PERSON_HAS_IT)));
    let (status, _) = shop.agent(Method::DELETE, &format!("?session={session}"), Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT, "nor may an agent end what the person uses");

    // The same person on another device.
    tell(&mut two, json!({ "type": "control", "take": true })).await;
    note(&mut two, |note| note["yours"] == true).await;
    note(&mut one, |note| note["yours"] == false).await;
    tell(&mut one, input.clone()).await;
    note(&mut one, |note| note["type"] == "refused").await;

    // Whoever leaves gives it back, also in the middle of dragging something.
    tell(&mut two, json!({ "type": "input", "act": { "do": "pointer", "press": "down", "x": 5, "y": 5 } })).await;
    drop(two);
    note(&mut one, |note| note["session"]["used_by"] == "nobody").await;
    let (status, _) = shop.act(&session, frame, click.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "a handoff invalidates an earlier look");
    let (frame, _) = shop.frame(&session).await;
    let (status, answer) = shop.act(&session, frame, click.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let (status, answer) = shop.act(&session, u64::MAX, click.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "a picture nobody got: {answer}");
    let (status, _) = shop.act(&session, frame, json!({ "do": "click", "x": 5000, "y": 1 })).await;
    assert_eq!(status, StatusCode::CONFLICT, "outside of the screen");
    shop.agent(Method::DELETE, &format!("?session={session}"), Value::Null).await;
    assert_eq!(note(&mut one, |note| !note["session"]["ended"].is_null()).await["session"]["ended"]["reason"], "It was ended.");
}

const PROBE: &str = r#"
echo "display=$DISPLAY wayland=$WAYLAND_DISPLAY bus=$DBUS_SESSION_BUS_ADDRESS nb=$(env | grep -c ^NB_)"
echo "home=$(ls -A "$HOME" | wc -l) displays=$(ls /tmp/.X11-unix | tr '\n' ' ')"
echo "programs=$(ls /proc | grep -c '^[0-9]')"
echo "networks=$(tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' ' | tr '\n' ' ')"
touch written 2>/dev/null && echo "wrote into the project"
touch /usr/written 2>/dev/null && echo "wrote into the system"
cat "$1/secret" 2>/dev/null && echo "read another folder"
grep -q shop nb.json && echo "read the project"
"#;

#[tokio::test(flavor = "multi_thread")]
async fn the_program_sees_nothing_of_the_computer() {
    if !can_run("/bin/sh") {
        return;
    }
    let outside = std::env::temp_dir().join(nb_core::new_id("outside"));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret"), "secret").unwrap();
    let shop = Shop::with(json!({ "probe": format!("sleep 1; : shop; sh probe.sh {}", outside.display()) })).await;
    std::fs::write(shop.place.root.join("probe.sh"), PROBE).unwrap();
    let action = shop.place.file().action("probe").unwrap().clone();
    crate::project_actions::agree(&shop.state, &shop.place, &action).unwrap();
    shop.open("probe").await;
    let ended = shop.ended().await;
    std::fs::remove_dir_all(&outside).unwrap();
    let said: Vec<_> = ended["output"].as_str().unwrap().lines().collect();
    assert_eq!(said[0], "display=:0 wayland= bus= nb=0", "{ended}");
    assert_eq!(said[1], "home=0 displays=X0", "{ended}");
    let programs: u32 = said[2].strip_prefix("programs=").unwrap().parse().unwrap();
    assert!(programs < 10, "it sees only its own: {ended}");
    assert_eq!(said[3..], ["networks=lo", "read the project"], "{ended}");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_left_after_the_end() {
    if !can_run("/bin/sh") {
        return;
    }
    // One that ignores being asked, and leaves something behind.
    let own = std::process::id();
    let nap = |number: u32| format!("sleep {number}.{own}");
    let stubborn = |number| format!("trap '' TERM HUP; (setsid {} &) ; {}; true", nap(number), nap(number));
    let shop =
        Shop::with(json!({ "one": stubborn(5101), "two": stubborn(5102), "three": stubborn(5103), "bad": "echo no such thing; exit 3" }))
            .await;
    let runs = |number: u32| is_running(&format!("^sleep {number}.{own}"));
    let folder = |session: &str| nb_core::nb_home_dir().join("virtual-desktops").join(session);

    let one = shop.open("one").await;
    until("it runs", || runs(5101)).await;
    assert!(folder(&one).exists());
    let (status, answer) = shop.agent(Method::DELETE, &format!("?session={one}"), Value::Null).await;
    assert_eq!((status, &answer["session"]["ended"]["reason"]), (StatusCode::OK, &json!("It was ended.")));
    until("it ended", || !runs(5101)).await;
    assert!(!folder(&one).exists());

    let two = shop.open("two").await;
    until("it runs", || runs(5102)).await;
    let set_status = |status| shop.state.store.update_thread(&shop.thread_id, None, Some(status), None, None, None, None).unwrap();
    set_status("archived");
    until("it ended with its thread", || !runs(5102) && !folder(&two).exists()).await;
    set_status("active");

    // Nobody looks and no agent does anything.
    let action = shop.place.file().action("three").unwrap().clone();
    let root = shop.place.root.canonicalize().unwrap();
    let task = Task { folder: root.clone(), root, command: action.command.clone() };
    let three = start(&shop.thread_id, &action, task, Duration::from_secs(2), || true).await.unwrap();
    until("it runs", || runs(5103)).await;
    let mut watching = shop.watch(&three.id).await;
    note(&mut watching, |note| note["type"] == "state").await;
    tokio::time::sleep(Duration::from_millis(2_600)).await;
    assert!(!three.has_ended(), "someone watches");
    drop(watching);
    until("it was forgotten", || three.has_ended() && !runs(5103)).await;
    assert_eq!(shop.ended().await["reason"], "Nobody used it any more.");

    shop.agent(Method::POST, "", json!({ "action": "bad" })).await;
    assert_eq!(shop.ended().await, json!({ "reason": "The program ended with code 3.", "output": "no such thing" }));
}
