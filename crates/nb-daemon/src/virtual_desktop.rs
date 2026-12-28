//! A thread's program with a window, on a screen that nobody sits at.
//!
//! An agent tries out what it builds, and a person watches or takes over, without anyone's real desktop being touched.
//! Each thread has at most one, and it runs one action of the project that the person agreed to. A request names the
//! action and never a command. `machine` keeps the program away from the rest of the computer.
//!
//! The mouse has one owner. A person who takes it keeps it until they give it back or their connection ends, and agents
//! are refused meanwhile. Whoever acts names the session, and an agent also the picture it goes by, so that nothing
//! meant for an earlier window lands in this one.

mod hands;
mod input;
mod machine;
mod picture;
#[cfg(test)]
mod tests;

use crate::access::{AgentBrowser, SOCKET_PROTOCOL};
use crate::api::fail;
use crate::nb_mcp::ASKER_HEADER;
use crate::orchestrator::AppState;
use crate::project_actions::{Place, agreed};
use crate::project_file::{Action, CLEANUP, SETUP};
use crate::web_pairing::{Guest, access_ended};
use anyhow::{Context, Result, bail, ensure};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use input::Act;
use machine::{Order, Task};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

const SIZE: (u32, u32) = (1280, 800);
/// Each has a display, a program and pictures to pack.
const MOST_AT_ONCE: usize = 4;
/// Without anyone who watches or an agent that uses it.
const FORGOTTEN_AFTER: Duration = Duration::from_secs(120);
/// How old a picture may be that an agent goes by.
const PICTURE_COUNTS: Duration = Duration::from_secs(60);
/// So long after the last thing it did, an agent counts as the one who uses it.
const AGENT_STAYS: Duration = Duration::from_secs(10);
/// A device that went to sleep never says goodbye, and may have the mouse.
const PING_EVERY: Duration = Duration::from_secs(15);
const SILENT_FOR: Duration = Duration::from_secs(40);
/// A long text takes a while to type.
const DONE_WITHIN: Duration = Duration::from_secs(60);
const MOST_WAITING: usize = 256;

const ENDED: &str = "It has ended. Start it again to go on.";
const PERSON_HAS_IT: &str = "The person is using it right now. Try again when they give it back.";

/// The last session of each thread, also after it ended, to say why.
static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Session>>>> = LazyLock::new(Default::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone)]
struct Frame {
    /// A picture is valid only for this session, until somebody takes control.
    id: u64,
    png: Bytes,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct End {
    reason: String,
    /// The last lines the program printed.
    output: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Now {
    is_running: bool,
    ended: Option<End>,
    /// The connection of the person who has the mouse.
    person: Option<u64>,
    agent_until: Option<Instant>,
}

struct Session {
    id: String,
    action: String,
    name: String,
    started_at: DateTime<Utc>,
    next_frame: AtomicU64,
    last_look: Mutex<Option<(u64, Instant)>>,
    forgotten_after: Duration,
    used: Mutex<Instant>,
    orders: Sender<Order>,
    /// Things to do that the machine hasn't got to yet.
    waiting: AtomicUsize,
    now: watch::Sender<Now>,
    frames: watch::Sender<Option<Frame>>,
}

impl Session {
    fn frame(&self, png: Bytes) -> Frame {
        Frame { id: self.next_frame.fetch_add(1, Ordering::Relaxed), png }
    }

    fn show(&self, png: Bytes) {
        self.frames.send_replace(Some(self.frame(png)));
    }

    fn is_watched(&self) -> bool {
        self.frames.receiver_count() > 0
    }

    fn is_running(&self) {
        self.use_it();
        self.now.send_modify(|now| now.is_running = true);
    }

    fn use_it(&self) {
        *lock(&self.used) = Instant::now();
    }

    /// Whether the agent that used it has just stopped to.
    fn agent_left(&self) -> bool {
        self.now.send_if_modified(|now| now.agent_until.take_if(|until| *until <= Instant::now()).is_some())
    }

    fn is_forgotten(&self) -> bool {
        if self.is_watched() {
            self.use_it();
        }
        lock(&self.used).elapsed() >= self.forgotten_after
    }

    fn has_ended(&self) -> bool {
        self.now.borrow().ended.is_some()
    }

    fn close(&self, end: End) {
        self.frames.send_replace(None);
        self.now.send_modify(|now| *now = Now { ended: Some(end), ..Now::default() });
    }

    fn order(&self, order: Order) -> Result<()> {
        ensure!(!self.has_ended(), ENDED);
        self.orders.send(order).ok().context(ENDED)
    }

    /// `by` is the connection of a person, and nobody for an agent.
    fn act(&self, by: Option<u64>, act: Act, done: Option<oneshot::Sender<()>>) -> Result<()> {
        ensure!(self.waiting.load(Ordering::Relaxed) < MOST_WAITING, "It can't keep up. Wait a moment.");
        self.waiting.fetch_add(1, Ordering::Relaxed);
        self.order(Order::Act { by, act, done })
    }

    /// Whether whoever sent this still has the mouse, now that it is its turn.
    fn may_do(&self, by: Option<u64>) -> bool {
        self.waiting.fetch_sub(1, Ordering::Relaxed);
        self.now.borrow().person == by
    }

    /// Gives a person's connection the mouse, or takes it back from that one.
    fn give(&self, viewer: u64, wants_it: bool) -> Result<()> {
        let changed = self.now.send_if_modified(|now| {
            let next = if wants_it { Some(viewer) } else { now.person.filter(|person| *person != viewer) };
            let changed = now.ended.is_none() && next != now.person;
            if changed {
                *lock(&self.last_look) = None;
                (now.person, now.agent_until) = (next, None);
            }
            changed
        });
        if changed { self.order(Order::LetGo) } else { Ok(()) }
    }

    /// What a person does over their connection.
    fn person_does(&self, viewer: u64, act: Act) -> Result<()> {
        ensure!(self.now.borrow().person == Some(viewer), "Someone else has the mouse now. Take it to go on.");
        act.steps().map_err(anyhow::Error::msg)?;
        self.act(Some(viewer), act, None)
    }

    /// What an agent does, going by a picture it got from here.
    async fn agent_does(&self, frame: u64, act: Act) -> Result<()> {
        act.steps().map_err(anyhow::Error::msg)?;
        ensure!(self.now.borrow().person.is_none(), PERSON_HAS_IT);
        ensure!(
            lock(&self.last_look).is_some_and(|(id, at)| frame == id && at.elapsed() <= PICTURE_COUNTS),
            "That picture is out of date. Look again."
        );
        ensure!(!self.has_ended(), ENDED);
        self.use_it();
        let is_free = self.now.send_if_modified(|now| {
            if now.person.is_none() {
                now.agent_until = Some(Instant::now() + AGENT_STAYS);
            }
            now.person.is_none()
        });
        ensure!(is_free, PERSON_HAS_IT);
        let (done, is_done) = oneshot::channel();
        self.act(None, act, Some(done))?;
        match tokio::time::timeout(DONE_WITHIN, is_done).await {
            Ok(Ok(())) => Ok(()),
            _ if self.has_ended() => bail!(ENDED),
            _ if self.now.borrow().person.is_some() => bail!(PERSON_HAS_IT),
            _ => bail!("It didn't take that in time. Look again."),
        }
    }

    async fn look(&self) -> Result<Frame> {
        self.use_it();
        let (answer, frame) = oneshot::channel();
        self.order(Order::Look(answer))?;
        tokio::time::timeout(DONE_WITHIN, frame).await.ok().and_then(Result::ok).context(ENDED)
    }

    fn looked(&self, png: Bytes) -> Frame {
        let picture = self.frame(png);
        if self.now.borrow().person.is_none() {
            *lock(&self.last_look) = Some((picture.id, Instant::now()));
        }
        picture
    }

    async fn end(&self) {
        // When it can't take the order it is already ending.
        let _ = self.orders.send(Order::End);
        let mut now = self.now.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(10), now.wait_for(|now| now.ended.is_some())).await;
    }

    fn shown(&self) -> Value {
        let now = self.now.borrow();
        json!({
            "id": self.id,
            "action": self.action,
            "name": self.name,
            "started_at": self.started_at,
            "width": SIZE.0,
            "height": SIZE.1,
            "running": now.is_running,
            "ended": now.ended,
            "used_by": if now.person.is_some() { "person" } else if now.agent_until.is_some() { "agent" } else { "nobody" },
        })
    }
}

/// Starts an action for a thread and waits until its program runs. One that the person didn't agree to is refused by
/// whoever calls this.
async fn start(
    thread_id: &str,
    action: &Action,
    task: Task,
    forgotten_after: Duration,
    is_wanted: impl Fn() -> bool + Send + 'static,
) -> Result<Arc<Session>> {
    let (orders, to_do) = channel();
    let session = Arc::new(Session {
        id: nb_core::new_id("desktop"),
        action: action.id.clone(),
        name: action.name.clone(),
        started_at: Utc::now(),
        next_frame: AtomicU64::new(1),
        last_look: Mutex::new(None),
        forgotten_after,
        used: Mutex::new(Instant::now()),
        orders,
        waiting: AtomicUsize::new(0),
        now: watch::Sender::default(),
        frames: watch::Sender::default(),
    });
    {
        let mut sessions = lock(&SESSIONS);
        let running: Vec<_> = sessions.iter().filter(|(_, session)| !session.has_ended()).map(|(thread, _)| thread).collect();
        ensure!(
            !running.iter().any(|thread| *thread == thread_id),
            "A program already runs in the background of this thread. End it first."
        );
        ensure!(running.len() < MOST_AT_ONCE, "{MOST_AT_ONCE} programs already run in the background. End one first.");
        sessions.insert(thread_id.into(), session.clone());
    }
    let its = session.clone();
    // Everything that is started ends with this thread, so it can't be one that is shared.
    let started = std::thread::Builder::new().name("virtual-desktop".into()).spawn(move || {
        let end = machine::run(&its, &task, &to_do, is_wanted);
        its.close(end);
    });
    if let Err(e) = started {
        session.close(End { reason: format!("It didn't start: {e}."), output: String::new() });
    }
    let mut now = session.now.subscribe();
    if let Some(end) = now.wait_for(|now| now.is_running || now.ended.is_some()).await?.ended.clone() {
        bail!("{} {}", end.reason, end.output);
    }
    drop(now);
    Ok(session)
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/projects/{id}/threads/{thread_id}/desktop", get(read_api).post(start_api).delete(end_api))
        .route("/api/projects/{id}/threads/{thread_id}/desktop/frame", get(frame_api))
        .route("/api/projects/{id}/threads/{thread_id}/desktop/input", post(input_api))
        .route("/api/projects/{id}/threads/{thread_id}/desktop/live", get(live_api))
}

/// The thread a request is about, and who asks. An agent only gets to the one of its own thread.
struct Asked {
    thread_id: String,
    place: Place,
    /// An agent, through its tools.
    is_agent: bool,
    /// An agent that has NB Code open in a browser. It may look on, and has its tools for the rest.
    only_looks: bool,
}

impl FromRequestParts<Arc<AppState>> for Asked {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Response> {
        let Path((project_id, thread_id)) =
            Path::<(String, String)>::from_request_parts(parts, state).await.map_err(IntoResponse::into_response)?;
        let thread = state.store.get_thread(&thread_id).map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
        if thread.is_none_or(|thread| thread.project_id != project_id || thread.status == "archived") {
            return Err(fail(StatusCode::NOT_FOUND, "This project has no such open thread."));
        }
        let asker = parts.headers.get(ASKER_HEADER);
        if asker.is_some_and(|asker| asker.as_bytes() != thread_id.as_bytes()) {
            return Err(fail(StatusCode::FORBIDDEN, "This belongs to another thread."));
        }
        let place = Place::of(state, &project_id, Some(&thread_id)).map_err(|e| fail(StatusCode::CONFLICT, format!("{e:#}")))?;
        Ok(Self { thread_id, place, is_agent: asker.is_some(), only_looks: parts.extensions.get::<AgentBrowser>().is_some() })
    }
}

impl Asked {
    /// The session with this name, as long as it is the one of this thread.
    fn session(&self, id: &str) -> Result<Arc<Session>, Response> {
        let session = lock(&SESSIONS).get(&self.thread_id).filter(|session| session.id == id && !session.has_ended()).cloned();
        session.ok_or_else(|| fail(StatusCode::CONFLICT, ENDED))
    }

    fn may_act(&self) -> Result<(), Response> {
        if self.only_looks {
            return Err(fail(StatusCode::FORBIDDEN, "Only a person can do this, in their own window."));
        }
        Ok(())
    }

    /// Why nothing can run here, on this computer or for this thread.
    async fn problem(&self, state: &AppState) -> Option<String> {
        match self.place.container(state) {
            Ok(None) => {}
            Ok(Some(_)) => return Some("This thread works in a container, and its programs can't be shown here.".into()),
            Err(e) => return Some(format!("{e:#}")),
        }
        // The program can read the project's folder.
        let private = [Some(nb_core::nb_home_dir()), std::env::home_dir()];
        if private.iter().flatten().any(|folder| folder.starts_with(&self.place.root)) {
            return Some("The project's folder has your whole home folder in it, which programs here must not read.".into());
        }
        tokio::task::spawn_blocking(machine::problem).await.unwrap_or_else(|e| Some(e.to_string()))
    }

    /// The action and where it runs, as the project's file has them now.
    fn task(&self, state: &AppState, req: &StartReq) -> Result<(Action, Task)> {
        let file = self.place.file();
        if let Some(problem) = file.problem {
            bail!(problem);
        }
        let action = file.action(&req.action).filter(|action| can_be_shown(action));
        let action = action.with_context(|| format!("There is no action called `{}` here.", req.action))?;
        // A yes that comes along is only for this once, and only a person can give it.
        let says_yes = !self.is_agent && req.digest.as_ref() == Some(&action.digest());
        ensure!(says_yes || agreed(state, &self.place, action), "`{}` has changed, or the person hasn't agreed to it yet.", action.command);
        let root = self.place.root.canonicalize()?;
        let folder = root.join(&action.folder).canonicalize().with_context(|| format!("There is no folder `{}` here.", action.folder))?;
        ensure!(folder.is_dir() && folder.starts_with(&root), "The folder `{}` leads out of the project.", action.folder);
        Ok((action.clone(), Task { root, folder, command: action.command.clone() }))
    }
}

/// These prepare a copy of the project and clean it up. They have no window.
fn can_be_shown(action: &Action) -> bool {
    action.id != SETUP && action.id != CLEANUP
}

async fn read_api(State(state): State<Arc<AppState>>, asked: Asked) -> Json<Value> {
    let problem = asked.problem(&state).await;
    let file = asked.place.file();
    let actions = file.actions.iter().chain(&file.suggested).filter(|action| can_be_shown(action)).map(|action| {
        json!({
            "id": action.id,
            "name": action.name,
            "command": action.in_full(),
            "agreed": agreed(&state, &asked.place, action),
            // Agreeing is up to the person.
            "digest": (!asked.is_agent && !asked.only_looks).then(|| action.digest()),
        })
    });
    let session = lock(&SESSIONS).get(&asked.thread_id).map(|session| session.shown());
    Json(json!({ "problem": problem.or(file.problem.clone()), "actions": actions.collect::<Vec<_>>(), "session": session }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartReq {
    action: String,
    /// The person agrees to what this names.
    digest: Option<String>,
}

async fn start_api(State(state): State<Arc<AppState>>, asked: Asked, Json(req): Json<StartReq>) -> Response {
    if let Err(refused) = asked.may_act() {
        return refused;
    }
    if let Some(problem) = asked.problem(&state).await {
        return fail(StatusCode::NOT_IMPLEMENTED, problem);
    }
    let (action, task) = match asked.task(&state, &req) {
        Ok(found) => found,
        Err(e) => return fail(StatusCode::CONFLICT, format!("{e:#}")),
    };
    let (thread_id, root) = (asked.thread_id.clone(), task.root.clone());
    let is_wanted = move || {
        // A thread that can't be read right now isn't gone.
        root.is_dir() && state.store.get_thread(&thread_id).map_or(true, |thread| thread.is_some_and(|thread| thread.status != "archived"))
    };
    match start(&asked.thread_id, &action, task, FORGOTTEN_AFTER, is_wanted).await {
        Ok(session) => Json(json!({ "session": session.shown() })).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, format!("{e:#}").trim()),
    }
}

#[derive(Deserialize)]
struct Which {
    session: String,
    #[serde(default)]
    json: bool,
}

async fn end_api(asked: Asked, Query(which): Query<Which>) -> Response {
    let session = match asked.may_act().and_then(|()| asked.session(&which.session)) {
        Ok(session) => session,
        Err(refused) => return refused,
    };
    if asked.is_agent && session.now.borrow().person.is_some() {
        return fail(StatusCode::CONFLICT, PERSON_HAS_IT);
    }
    session.end().await;
    Json(json!({ "session": session.shown() })).into_response()
}

/// What is on the screen now. Its number goes back with whatever an agent does because of it.
async fn frame_api(asked: Asked, Query(which): Query<Which>) -> Response {
    let session = match asked.session(&which.session) {
        Ok(session) => session,
        Err(refused) => return refused,
    };
    match session.look().await {
        Ok(Frame { id, png }) if which.json => {
            use base64::Engine;
            let picture = base64::engine::general_purpose::STANDARD.encode(png);
            ([(header::CACHE_CONTROL, "no-store")], Json(json!({ "frame": id, "png": picture }))).into_response()
        }
        Ok(Frame { id, png }) => {
            let head = [(header::CONTENT_TYPE, "image/png".to_string()), (header::CACHE_CONTROL, "no-store".to_string())];
            (head, [("x-nb-frame", id.to_string())], png).into_response()
        }
        Err(e) => fail(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputReq {
    session: String,
    frame: u64,
    act: Act,
}

async fn input_api(asked: Asked, Json(req): Json<InputReq>) -> Response {
    let session = match asked.may_act().and_then(|()| asked.session(&req.session)) {
        Ok(session) => session,
        Err(refused) => return refused,
    };
    match session.agent_does(req.frame, req.act).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

async fn live_api(asked: Asked, guest: Guest, Query(which): Query<Which>, ws: WebSocketUpgrade) -> Response {
    let session = match asked.session(&which.session) {
        Ok(session) => session,
        Err(refused) => return refused,
    };
    let may_act = !asked.is_agent && !asked.only_looks;
    ws.max_message_size(64 * 1024).protocols([SOCKET_PROTOCOL]).on_upgrade(move |socket| async move {
        static VIEWERS: AtomicU64 = AtomicU64::new(1);
        let viewer = VIEWERS.fetch_add(1, Ordering::Relaxed);
        // Taken back however the connection ends.
        let _view = View { session: session.clone(), viewer };
        tokio::select! {
            _ = watch(socket, &session, viewer, may_act) => {}
            () = access_ended(guest) => {}
        }
    })
}

struct View {
    session: Arc<Session>,
    viewer: u64,
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = self.session.give(self.viewer, false);
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromViewer {
    /// The last picture is on the screen, so the next one can come.
    Drawn,
    Control {
        take: bool,
    },
    Input {
        act: Act,
    },
}

/// Pictures (binary) and what is going on (JSON), and the mouse and keys of the person back.
async fn watch(mut socket: WebSocket, session: &Session, viewer: u64, may_act: bool) -> Result<(), axum::Error> {
    let (mut now, mut frames) = (session.now.subscribe(), session.frames.subscribe());
    now.mark_changed();
    frames.mark_changed();
    let (mut is_drawing, mut heard) = (false, Instant::now());
    let mut ping = tokio::time::interval(PING_EVERY);
    loop {
        tokio::select! {
            Ok(()) = now.changed() => {
                let (yours, ended) = {
                    let now = now.borrow_and_update();
                    (now.person == Some(viewer), now.ended.is_some())
                };
                let state = json!({ "type": "state", "session": session.shown(), "yours": yours });
                socket.send(Message::Text(state.to_string().into())).await?;
                if ended {
                    return socket.send(Message::Close(None)).await;
                }
            }
            Ok(()) = frames.changed(), if !is_drawing => {
                let frame = frames.borrow_and_update().clone();
                if let Some(frame) = frame {
                    is_drawing = true;
                    socket.send(Message::Binary(frame.png)).await?;
                }
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENT_FOR {
                    return Ok(());
                }
                socket.send(Message::Ping(Bytes::new())).await?;
            }
            message = socket.recv() => {
                let Some(message) = message else { return Ok(()) };
                heard = Instant::now();
                let done = match message? {
                    Message::Text(text) => match serde_json::from_str(&text) {
                        Ok(FromViewer::Drawn) => {
                            is_drawing = false;
                            Ok(())
                        }
                        Ok(_) if !may_act => Err(anyhow::anyhow!("Only a person can do this, in their own window.")),
                        Ok(FromViewer::Control { take }) => session.give(viewer, take),
                        Ok(FromViewer::Input { act }) => session.person_does(viewer, act),
                        Err(_) => Err(anyhow::anyhow!("NB Code doesn't know what that means.")),
                    },
                    Message::Close(_) => return Ok(()),
                    _ => Ok(()),
                };
                if let Err(e) = done {
                    socket.send(Message::Text(json!({ "type": "refused", "message": format!("{e:#}") }).to_string().into())).await?;
                }
            }
        }
    }
}
