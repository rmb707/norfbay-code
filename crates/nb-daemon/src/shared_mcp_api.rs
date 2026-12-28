//! How agents reach tools over HTTP: NB Code's own at `/api/mcp`, and the person's servers that run once for all of them, see
//! `nb_providers::mcp_shared`. A tool can take hours, and an agent gives up on a connection that says nothing. So a tool
//! answers in a stream that says every few seconds that it is still there.

use crate::access::{self, Held, Peer};
use crate::orchestrator::AppState;
use crate::outside_agents::Agent;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use nb_core::access_key;
use nb_providers::mcp_shared::{self, Asker};
use nb_providers::tools_ticket;
use serde_json::Value;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;

const SESSION: &str = "mcp-session-id";
/// Some agents, and what stands between, give up after a minute without a word.
const STILL_HERE: Duration = Duration::from_secs(15);

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route(&format!("{}{{id}}", mcp_shared::PATH), post(shared_api).layer(DefaultBodyLimit::max(28 * 1024 * 1024)))
}

type AllAtWork = HashMap<String, (Arc<()>, oneshot::Sender<()>)>;

/// The tools at work for agents that can call them off, by the agent and the number of its request.
static AT_WORK: LazyLock<Mutex<AllAtWork>> = LazyLock::new(Mutex::default);

fn at_work() -> std::sync::MutexGuard<'static, AllAtWork> {
    AT_WORK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A tool in `AT_WORK`, for as long as somebody waits for its answer.
struct AtWork(String, Arc<()>);

impl Drop for AtWork {
    fn drop(&mut self) {
        // An agent can use a number again, and then the place is that of the later one.
        let mut all = at_work();
        if all.get(&self.0).is_some_and(|(whose, _)| Arc::ptr_eq(whose, &self.1)) {
            all.remove(&self.0);
        }
    }
}

/// What a request shows about who sends it.
pub struct Shows {
    headers: HeaderMap,
    peer: Option<Peer>,
}

impl<S: Send + Sync> FromRequestParts<S> for Shows {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<ConnectInfo<Peer>>().map(|ConnectInfo(peer)| peer.clone());
        Ok(Self { headers: parts.headers.clone(), peer })
    }
}

impl Shows {
    fn said(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// Refuses a ticket that a program shows which works for another chat. Out of a sandbox nobody sees which program asks, and
    /// one that works for several chats belongs to none.
    ///
    /// Finding out who asks looks at every program of the computer. What a server has to offer is no secret between chats, and
    /// every agent asks for that when it starts, so only what does something is worth it.
    pub async fn is_its_own(&self, held: &HashMap<String, String>, message: &Value) -> Result<(), &'static str> {
        let method = message["method"].as_str().unwrap_or_default();
        if ["initialize", "ping"].contains(&method) || method.ends_with("/list") {
            return Ok(());
        }
        let Some(peer) = self.peer.as_ref().filter(|_| !held.contains_key(tools_ticket::SANDBOX)) else { return Ok(()) };
        let said = |name: &str| held.get(name).map(String::as_str);
        let (thread, lane) = (said(nb_core::started::THREAD), said(nb_core::started::LANE));
        let is_other =
            |named: &Option<String>, own: Option<&str>| named.as_deref().is_some_and(|named| !named.is_empty() && Some(named) != own);
        match peer.works_for(true).await {
            Some(all) if all.iter().any(|who| is_other(&who.thread, thread) || is_other(&who.lane, lane)) => {
                Err("this ticket is for another chat")
            }
            _ => Ok(()),
        }
    }

    /// Answers `message` with what `work` comes to. The agent can call it off, and it ends when the agent is gone.
    pub async fn answers(&self, message: &Value, work: impl Future<Output = Option<Value>> + Send + 'static) -> Response {
        // Without a session nobody can tell whose request it is. Its tool still ends when the agent closes the connection.
        let named = |id: &Value| {
            let session = self.said(SESSION).filter(|session| !session.is_empty())?;
            Some(format!("{} {session} {id}", self.said(access_key::HEADER).unwrap_or_default()))
        };
        if message["method"] == "notifications/cancelled" {
            let named = named(&message["params"]["requestId"]);
            if let Some((_, call_off)) = named.and_then(|name| at_work().remove(&name)) {
                let _ = call_off.send(());
            }
            return StatusCode::ACCEPTED.into_response();
        }
        let takes_stream = self.said(header::ACCEPT.as_str()).is_some_and(|accept| accept.contains("text/event-stream"));
        if message["method"] != "tools/call" || !takes_stream {
            let mut answer = match work.await {
                Some(reply) => Json(reply).into_response(),
                None => StatusCode::ACCEPTED.into_response(),
            };
            if message["method"] == "initialize"
                && let Ok(session) = HeaderValue::from_str(&mcp_shared::session(message))
            {
                answer.headers_mut().insert(SESSION, session);
            }
            return answer;
        }
        let (call_off, called_off) = oneshot::channel();
        let here = named(&message["id"]).map(|name| {
            let whose = Arc::new(());
            at_work().insert(name.clone(), (whose.clone(), call_off));
            AtWork(name, whose)
        });
        let events = async_stream::stream! {
            let _here = here;
            tokio::select! {
                reply = work => if let Some(reply) = reply {
                    yield Ok::<_, Infallible>(Event::default().event("message").data(reply.to_string()));
                },
                Ok(()) = called_off => {}
            }
        };
        Sse::new(events).keep_alive(KeepAlive::new().interval(STILL_HERE)).into_response()
    }
}

async fn shared_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    held: Option<Extension<Held>>,
    outside: Option<Extension<Agent>>,
    shows: Shows,
    Json(message): Json<Value>,
) -> Response {
    let Some(Extension(Held(held))) = held else { return access::refuse("only an agent of a chat can use this") };
    if outside.is_some() || held.contains_key(tools_ticket::SANDBOX) || held.contains_key("NB_CODE_FROM_OUTSIDE") {
        return access::refuse("an agent that is kept apart gets no servers of the person");
    }
    let Some(asker) = Asker::of(&held) else { return access::refuse("this ticket is not for the person's servers") };
    if let Err(why) = shows.is_its_own(&held, &message).await {
        return access::refuse(why);
    }
    if !is_free(&state, &asker) {
        return access::refuse("this chat is kept apart, or gone");
    }
    let session =
        shows.said(SESSION).map(String::from).or_else(|| (message["method"] == "initialize").then(|| mcp_shared::session(&message)));
    let asked = message.clone();
    shows.answers(&message, async move { mcp_shared::answer(&asker, &id, session.as_deref(), asked).await }).await
}

/// Whether nothing holds this chat in now. The person can have put it into a sandbox since its agent started.
fn is_free(state: &AppState, asker: &Asker) -> bool {
    let store = &state.store;
    let lane = asker.lane.as_ref().map(|id| store.get_lane(id).ok().flatten());
    if matches!(lane, Some(None)) || mcp_shared::is_strangers(std::path::Path::new(&asker.folder)) {
        return false;
    }
    let lane = lane.flatten();
    let thread = asker.thread.as_ref().or(lane.as_ref().and_then(|lane| lane.parent_thread_id.as_ref()));
    let thread = thread.map(|id| store.get_thread(id).ok().flatten());
    if matches!(thread, Some(None)) {
        return false;
    }
    let thread = thread.flatten();
    let project = thread.as_ref().map(|thread| &thread.project_id).or(lane.as_ref().map(|lane| &lane.project_id));
    let project = project.and_then(|id| store.get_project(id).ok().flatten());
    thread.as_ref().is_none_or(|thread| !store.is_from_outside(&thread.id))
        && project.is_some_and(|project| !project.effective_sandbox_mode(thread.as_ref()).is_active())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use futures::StreamExt;
    use nb_core::started::{LANE, Started, THREAD};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    fn shows(peer: Peer, session: &str) -> Shows {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, "application/json, text/event-stream".parse().unwrap());
        headers.insert(access_key::HEADER, "a ticket".parse().unwrap());
        headers.insert(SESSION, session.parse().unwrap());
        Shows { headers, peer: Some(peer) }
    }

    fn works_for(thread: &str) -> Peer {
        Peer::working_for(Some(vec![Started { thread: Some(thread.into()), ..Started::default() }]))
    }

    /// Uses a tool of a server that isn't there, so whoever passes hears just that.
    async fn ask(state: &Arc<AppState>, held: Option<&[(&str, &str)]>, from: Peer) -> (StatusCode, String) {
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "x" } }).to_string();
        let mut request = Request::post(format!("{}made-up", mcp_shared::PATH)).header("content-type", "application/json");
        let extensions = request.extensions_mut().unwrap();
        extensions.insert(ConnectInfo(from));
        if let Some(held) = held {
            extensions.insert(Held(held.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()));
        }
        let answer = routes().with_state(state.clone()).oneshot(request.body(Body::from(call)).unwrap()).await.unwrap();
        (answer.status(), String::from_utf8(to_bytes(answer.into_body(), 10_000).await.unwrap().to_vec()).unwrap())
    }

    #[tokio::test]
    async fn only_the_agent_of_a_free_chat_reaches_a_shared_server() {
        let (state, project, thread) = crate::orchestrator::tests::make_test_state();
        let own =
            [(THREAD, &*thread.id), ("NB_CODE_SERVERS", "made-up"), ("NB_CODE_SERVERS_FOLDER", "/f"), ("NB_CODE_SERVERS_PROJECT", "/f")];
        let with = |more: &[(&'static str, &'static str)]| [&own[..], more].concat();
        let (status, said) = ask(&state, Some(&own), works_for(&thread.id)).await;
        assert!(status == 200 && said.contains("isn't there for this chat"), "{status} {said}");
        assert_eq!(ask(&state, Some(&own), Peer::working_for(Some(Vec::new()))).await.0, 200, "a program that nobody can tell");
        for (held, from, why) in [
            (None, works_for(&thread.id), "no ticket"),
            (Some(&own[..1]), works_for(&thread.id), "a ticket for NB Code's own tools only"),
            (Some(&own[..]), works_for("thr_other"), "another chat's ticket"),
            (Some(&with(&[(tools_ticket::SANDBOX, "read-only")])), works_for(&thread.id), "an agent in the sandbox"),
            (Some(&with(&[("NB_CODE_FROM_OUTSIDE", "1")])), works_for(&thread.id), "one that somebody outside asked"),
            (Some(&with(&[(LANE, "lane_gone")])), works_for(&thread.id), "a lane that is gone"),
        ] {
            assert_eq!(ask(&state, held, from).await.0, StatusCode::FORBIDDEN, "{why}");
        }
        // Its agent goes on running with the ticket it has.
        state.store.upsert_project(&nb_core::Project { sandbox_mode: nb_core::SandboxMode::WorkspaceWrite, ..project.clone() }).unwrap();
        assert_eq!(ask(&state, Some(&own), works_for(&thread.id)).await.0, StatusCode::FORBIDDEN, "put into the sandbox since");
        state.store.upsert_project(&project).unwrap();
        assert_eq!(ask(&state, Some(&own), works_for(&thread.id)).await.0, 200);
        state.store.delete_thread(&thread.id).unwrap();
        assert_eq!(ask(&state, Some(&own), works_for(&thread.id)).await.0, StatusCode::FORBIDDEN, "deleted since");
    }

    /// Counts the tools that work right now.
    struct Works(Arc<AtomicUsize>);
    impl Drop for Works {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn a_tool_says_that_it_works_and_ends_when_it_is_called_off_or_nobody_waits() {
        let working = Arc::new(AtomicUsize::new(0));
        let endless = || {
            let working = working.clone();
            async move {
                working.fetch_add(1, Ordering::SeqCst);
                let _works = Works(working);
                std::future::pending::<Option<Value>>().await
            }
        };
        let call = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call" });
        let count = |now: usize| {
            let working = working.clone();
            async move {
                for _ in 0..200 {
                    if working.load(Ordering::SeqCst) == now {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                panic!("{} work, not {now}", working.load(Ordering::SeqCst));
            }
        };
        let (one, other) = (shows(works_for("thr_1"), "s1."), shows(works_for("thr_1"), "s2."));
        let read = |answer: Response| tokio::spawn(answer.into_body().into_data_stream().for_each(|_| async {}));
        let first = read(one.answers(&call, endless()).await);
        // The same number, from another agent.
        let second = read(other.answers(&call, endless()).await);
        count(2).await;
        let call_off = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 7 } });
        assert_eq!(one.answers(&call_off, async { None }).await.status(), StatusCode::ACCEPTED);
        first.await.unwrap();
        count(1).await;
        assert!(!second.is_finished(), "only its own");
        second.abort();
        count(0).await;
        assert!(!at_work().keys().any(|name| name.starts_with("a ticket s1.") || name.starts_with("a ticket s2.")), "nothing stays behind");
    }

    /// An agent that keeps no session is told from no other, and nothing says that a number is used only once in one.
    #[tokio::test]
    async fn each_gets_its_answer_also_when_nobody_can_tell_two_calls_apart() {
        for session in [None, Some("s4.")] {
            let mut asks = shows(works_for("thr_1"), session.unwrap_or("-"));
            if session.is_none() {
                asks.headers.remove(SESSION);
                asks.headers.remove(access_key::HEADER);
            }
            let call = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call" });
            let mut open = Vec::new();
            for result in ["first", "second"] {
                let (ends, ended) = oneshot::channel::<()>();
                let work = async move { ended.await.ok().map(|()| json!({ "id": 7, "result": result })) };
                let body = asks.answers(&call, work).await.into_body();
                open.push((result, ends, tokio::spawn(to_bytes(body, 10_000))));
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if session.is_none() {
                let call_off = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 7 } });
                assert_eq!(asks.answers(&call_off, async { None }).await.status(), StatusCode::ACCEPTED);
            }
            for (result, ends, said) in open {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let _ = ends.send(());
                let said = said.await.unwrap().unwrap();
                assert!(String::from_utf8_lossy(&said).contains(result), "{result} with session {session:?}: {said:?}");
            }
        }
        assert!(!at_work().keys().any(|name| name.starts_with("a ticket s4.") || name.starts_with("  ")), "nothing stays behind");
    }

    #[tokio::test(start_paused = true)]
    async fn a_tool_that_takes_an_hour_is_heard_of_all_the_time() {
        let work = async {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Some(json!({ "id": 1, "result": "done" }))
        };
        let answer = shows(works_for("thr_1"), "s3.").answers(&json!({ "id": 1, "method": "tools/call" }), work).await;
        assert_eq!(answer.headers()[header::CONTENT_TYPE], "text/event-stream");
        let (mut parts, mut said) = (answer.into_body().into_data_stream(), String::new());
        while let Some(part) = tokio::time::timeout(STILL_HERE * 2, parts.next()).await.expect("it said nothing") {
            said += std::str::from_utf8(&part.unwrap()).unwrap();
        }
        assert!(said.matches(":\n").count() > 200 && said.ends_with("data: {\"id\":1,\"result\":\"done\"}\n\n"), "{said}");
    }
}
