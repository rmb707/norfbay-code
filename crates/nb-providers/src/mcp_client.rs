//! Talks to MCP servers: programs on this computer over stdio, and remote ones over HTTP.

use crate::cli_process::{CliProcess, command_for};
use crate::http::Events;
use anyhow::{Context, Result, anyhow, bail};
use nb_core::files::Temporary;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const PROTOCOL_VERSION: &str = "2025-06-18";

/// How long a server may take to start: the first run of `npx` or `uvx` downloads it.
const START_LIMIT: Duration = Duration::from_secs(90);

/// The server wants a login or a key.
#[derive(Debug)]
pub(crate) struct NeedsSignIn;

impl std::fmt::Display for NeedsSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("This server needs you to sign in or add an API key. You can do that in Settings → Integrations.")
    }
}

impl std::error::Error for NeedsSignIn {}

/// The server has forgotten the session, and did not run the request.
#[derive(Debug)]
pub(crate) struct SessionGone;

impl std::fmt::Display for SessionGone {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the server ended the session")
    }
}

impl std::error::Error for SessionGone {}

fn hello() -> Value {
    hello_from(&json!({ "name": "NB Code", "version": env!("CARGO_PKG_VERSION") }))
}

fn hello_from(client: &Value) -> Value {
    json!({ "protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": client })
}

pub(crate) fn initialize_message() -> Value {
    json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": hello() })
}

/// The result in a server's reply, or the error it reported.
fn result_of(mut reply: Value) -> Result<Value> {
    let error = &reply["error"];
    if error.is_null() {
        return Ok(reply["result"].take());
    }
    bail!("the server answered: {}", error["message"].as_str().map_or_else(|| error.to_string(), String::from))
}

fn too_slow(limit: Duration) -> anyhow::Error {
    anyhow!("the server did not answer within {} seconds", limit.as_secs())
}

type Reply = oneshot::Sender<Result<Value>>;

/// A request that is on its way. When nobody waits for it any more, the server is told to stop working on it.
struct Unanswered<'a> {
    server: &'a StdioServer,
    id: Option<u64>,
}

impl Drop for Unanswered<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            let cancel = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id } });
            let _ = self.server.outbox.send((cancel, None));
        }
        self.server.used();
        self.server.at_work.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A server running on this computer. Dropping it stops the program and what it started.
pub(crate) struct StdioServer {
    outbox: mpsc::UnboundedSender<(Value, Option<Reply>)>,
    next_id: AtomicU64,
    last_used: Mutex<Instant>,
    /// How many requests wait for an answer.
    at_work: AtomicUsize,
}

impl StdioServer {
    /// `empty` is a folder made for this server alone, which goes when it has ended.
    pub(crate) async fn start(
        command: &str,
        args: &[String],
        cwd: &str,
        env: Vec<(String, String)>,
        empty: Option<Temporary>,
    ) -> Result<Self> {
        Ok(Self::start_for(None, None, command, args, cwd, env, empty).await?.0)
    }

    /// The same for another `client`, which some servers offer other tools. Also returns how the server introduced itself. One that
    /// says nothing at all for as long as `silence`, while somebody waits for it, is stopped.
    pub(crate) async fn start_for(
        client: Option<&Value>,
        silence: Option<Duration>,
        command: &str,
        args: &[String],
        cwd: &str,
        env: Vec<(String, String)>,
        empty: Option<Temporary>,
    ) -> Result<(Self, Value)> {
        let program = nb_core::find_cli(command).map_or_else(|| command.into(), |path| path.display().to_string());
        let mut cmd = command_for(Path::new(&program));
        // Short ones are no keys, and would be found in ordinary words.
        let secrets = env.iter().map(|(_, value)| value.clone()).filter(|value| value.len() >= 8).collect();
        cmd.args(args).current_dir(cwd).envs(env);
        let process =
            CliProcess::start(&mut cmd).with_context(|| format!("`{command}` could not be started. Check that it is installed"))?;
        let (outbox, inbox) = mpsc::unbounded_channel();
        tokio::spawn(exchange(empty, process, inbox, silence, secrets));
        let server = Self { outbox, next_id: AtomicU64::new(1), last_used: Mutex::new(Instant::now()), at_work: AtomicUsize::new(0) };
        let about = server.request("initialize", client.map_or_else(hello, hello_from), START_LIMIT).await?;
        let _ = server.outbox.send((json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), None));
        Ok((server, about))
    }

    pub(crate) fn is_running(&self) -> bool {
        !self.outbox.is_closed()
    }

    fn used(&self) {
        if let Ok(mut at) = self.last_used.lock() {
            *at = Instant::now();
        }
    }

    /// How long nobody has needed it.
    pub(crate) fn idle(&self) -> Duration {
        if self.at_work.load(Ordering::Relaxed) > 0 {
            return Duration::ZERO;
        }
        self.last_used.lock().map_or(Duration::ZERO, |at| at.elapsed())
    }

    pub(crate) async fn request(&self, method: &str, params: Value, limit: Duration) -> Result<Value> {
        result_of(timeout(limit, self.relay(method, params)).await.map_err(|_| too_slow(limit))??)
    }

    /// Passes a request on, under an id of its own, and returns the whole reply. Waits for as long as the server runs.
    pub(crate) async fn relay(&self, method: &str, params: Value) -> Result<Value> {
        self.at_work.fetch_add(1, Ordering::Relaxed);
        let mut unanswered = Unanswered { server: self, id: None };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, answer) = oneshot::channel();
        let stopped = || anyhow!("the server has stopped");
        self.outbox
            .send((json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }), Some(reply)))
            .map_err(|_| stopped())?;
        unanswered.id = Some(id);
        let answer = answer.await;
        unanswered.id = None;
        answer.map_err(|_| stopped())?
    }
}

/// Carries messages both ways, so that a slow tool doesn't hold up the others. `_empty` comes first, so that it goes last.
async fn exchange(
    _empty: Option<Temporary>,
    mut process: CliProcess,
    mut inbox: mpsc::UnboundedReceiver<(Value, Option<Reply>)>,
    silence: Option<Duration>,
    secrets: Vec<String>,
) {
    let mut waiting: HashMap<u64, Reply> = HashMap::new();
    // When it said something last, or was asked something while nobody waited.
    let mut heard = Instant::now();
    let mut asked_for_life = false;
    let mut look = tokio::time::interval(silence.map_or(Duration::from_secs(3600), |silence| silence / 4));
    let mut hangs = false;
    loop {
        tokio::select! {
            message = inbox.recv() => {
                let Some((message, reply)) = message else { return };
                if waiting.is_empty() {
                    heard = Instant::now();
                }
                if let (Some(id), Some(reply)) = (message["id"].as_u64(), reply) {
                    waiting.insert(id, reply);
                } else if let Some(id) = message["params"]["requestId"].as_u64() {
                    waiting.remove(&id);
                }
                process.send(format!("{message}\n"));
            }
            message = process.next() => {
                let Ok(Some(message)) = message else { break };
                (heard, asked_for_life) = (Instant::now(), false);
                if message["method"].is_string() {
                    if !message["id"].is_null() {
                        process.send(format!("{}\n", answer_server(&message)));
                    }
                } else if let Some(reply) = message["id"].as_u64().and_then(|id| waiting.remove(&id)) {
                    let _ = reply.send(Ok(message));
                }
            }
            _ = look.tick(), if silence.is_some() && !waiting.is_empty() => {
                let quiet = heard.elapsed();
                if silence.is_some_and(|silence| quiet >= silence) {
                    hangs = true;
                    break;
                }
                // A tool can take long. A server that is well answers this meanwhile.
                if !asked_for_life && silence.is_some_and(|silence| quiet >= silence / 2) {
                    asked_for_life = true;
                    process.send(format!("{}\n", json!({ "jsonrpc": "2.0", "id": "nb-ping", "method": "ping" })));
                }
            }
        }
    }
    inbox.close();
    let mut unanswered: Vec<Reply> = waiting.into_values().collect();
    while let Some((_, reply)) = inbox.recv().await {
        unanswered.extend(reply);
    }
    let why = if hangs {
        drop(process);
        "the server hung, so NB Code stopped it".to_string()
    } else {
        // Waits for the last words on stderr, which hold the reason.
        let (_, mut notes) = process.finish().await;
        secrets.iter().for_each(|secret| notes = notes.replace(secret, "…"));
        let last: Vec<&str> = notes.lines().filter(|line| !line.trim().is_empty()).rev().take(5).collect();
        let said = if last.is_empty() { String::new() } else { format!(": {}", last.into_iter().rev().collect::<Vec<_>>().join("\n")) };
        format!("the server stopped{said}")
    };
    for reply in unanswered {
        let _ = reply.send(Err(anyhow!("{why}")));
    }
}

/// Servers check that we are still here, and some won't go on without an answer.
fn answer_server(request: &Value) -> Value {
    if request["method"] == "ping" {
        return json!({ "jsonrpc": "2.0", "id": request["id"], "result": {} });
    }
    json!({ "jsonrpc": "2.0", "id": request["id"], "error": { "code": -32601, "message": "Method not found" } })
}

/// An open conversation with a remote server.
pub(crate) struct HttpSession {
    url: String,
    headers: HeaderMap,
    next_id: AtomicU64,
}

impl HttpSession {
    /// `headers` go with every request and may hold keys.
    pub(crate) async fn open(http: &Client, url: &str, headers: &[(String, String)], token: Option<&str>) -> Result<Self> {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let name = HeaderName::try_from(name).with_context(|| format!("“{name}” is not a valid header name"))?;
            let mut value = HeaderValue::try_from(value).with_context(|| format!("The value of the header “{name}” is not valid"))?;
            value.set_sensitive(true);
            map.insert(name, value);
        }
        let mut session = Self { url: url.into(), headers: map, next_id: AtomicU64::new(1) };
        let limit = Duration::from_secs(30);
        let mut events = session.post(http, token, Some(0), "initialize", hello(), limit).await?;
        if let Some(id) = events.response.headers().get("mcp-session-id") {
            session.headers.insert("mcp-session-id", id.clone());
        }
        let agreed = timeout(limit, answer(&mut events, 0)).await.map_err(|_| too_slow(limit))??;
        let version = agreed["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSION);
        session.headers.insert("mcp-protocol-version", HeaderValue::from_str(version)?);
        // Servers that keep no session ignore this or refuse it, and both are fine.
        let _ = session.post(http, token, None, "notifications/initialized", json!({}), limit).await;
        Ok(session)
    }

    pub(crate) async fn request(&self, http: &Client, token: Option<&str>, method: &str, params: Value, limit: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let asking = async { answer(&mut self.post(http, token, Some(id), method, params, limit).await?, id).await };
        timeout(limit, asking).await.map_err(|_| too_slow(limit))?
    }

    async fn post(
        &self,
        http: &Client,
        token: Option<&str>,
        id: Option<u64>,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Events> {
        let mut message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        if let Some(id) = id {
            message["id"] = json!(id);
        }
        let mut headers = self.headers.clone();
        if let Some(token) = token {
            headers.insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).context("The saved key is not valid")?);
        }
        let request =
            http.post(&self.url).headers(headers).header("Accept", "application/json, text/event-stream").timeout(limit).json(&message);
        let response = request
            .send()
            .await
            .map_err(|error| if error.is_timeout() { too_slow(limit) } else { anyhow!("nothing answers at {}", self.url) })?;
        let status = response.status();
        if status.is_success() {
            return Ok(Events::new(response));
        }
        let in_session = self.headers.contains_key("mcp-session-id");
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(NeedsSignIn.into()),
            StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST | StatusCode::GONE if in_session => return Err(SessionGone.into()),
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED if method == "initialize" => bail!(
                "this address does not accept MCP requests (HTTP {}). Use the server's “Streamable HTTP” address, which often ends in /mcp",
                status.as_u16()
            ),
            _ => {}
        }
        let body = response.text().await.unwrap_or_default();
        bail!("the server refused the request (HTTP {}): {}", status.as_u16(), crate::http::error_detail(&body))
    }
}

/// Reads until the reply to our request. The server may send progress first, and may leave the stream open after.
async fn answer(events: &mut Events, id: u64) -> Result<Value> {
    while let Some(message) = events.next().await.context("the connection broke before the server answered")? {
        if message["method"].is_null() && message["id"].as_u64() == Some(id) {
            return result_of(message);
        }
    }
    bail!("the server closed the connection without answering")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake;

    /// Answers every request, after `$1` for the ones called "slow". `$KEY` comes from the settings.
    const SERVER: &str = r#"
while read -r line; do
  id=$(sed -n 's/^{"id":\([0-9]*\).*/\1/p' <<<"$line")
  case "$line" in
    *'"initialize"'*)
      echo '{"jsonrpc":"2.0","id":"are you there","method":"ping"}'
      read -r pong; [[ "$pong" == *'"id":"are you there"'*'"result"'* ]] || exit 7
      echo "{\"id\":$id,\"result\":{}}";;
    *'"slow"'*) (sleep 0.4; echo "{\"id\":$id,\"result\":\"slow\"}") & ;;
    *'"never"'*) ;;
    *cancelled*) told=yes;;
    *'"told"'*) echo "{\"id\":$id,\"result\":\"$told\"}";;
    *'"refuse"'*) echo "{\"id\":$id,\"error\":{\"code\":-32602,\"message\":\"city is required\"}}";;
    *'"id"'*) echo "a line that is not JSON"; echo "{\"id\":$id,\"result\":\"$KEY\"}";;
  esac
done"#;

    fn here() -> String {
        std::env::temp_dir().to_string_lossy().into_owned()
    }

    async fn start(script: &str) -> Result<StdioServer> {
        StdioServer::start(crate::shell::bash(), &["-c".into(), script.into()], &here(), vec![("KEY".into(), "from settings".into())], None)
            .await
    }

    #[tokio::test]
    async fn a_slow_tool_does_not_hold_up_the_others() {
        let server = start(SERVER).await.unwrap();
        let ask = |method: &'static str| server.request(method, json!({}), Duration::from_secs(5));
        let started = Instant::now();
        let timed = async |method| (ask(method).await.unwrap(), started.elapsed());
        let ((slow, slow_after), (quick, after)) = tokio::join!(timed("slow"), timed("quick"));
        assert_eq!((slow, quick), (json!("slow"), json!("from settings")));
        assert!(after < slow_after, "{after:?} of {slow_after:?}");
        assert!(ask("refuse").await.unwrap_err().to_string().contains("city is required"));
    }

    #[tokio::test]
    async fn a_tool_that_never_answers_ends_and_the_server_stays_usable() {
        let server = start(SERVER).await.unwrap();
        let error = server.request("never", json!({}), Duration::from_millis(100)).await.unwrap_err();
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert_eq!(server.request("quick", json!({}), Duration::from_secs(5)).await.unwrap(), "from settings");
    }

    #[tokio::test]
    async fn stopping_the_agent_stops_the_tool_too() {
        let server = start(SERVER).await.unwrap();
        let call = server.request("never", json!({}), Duration::from_secs(60));
        let _ = timeout(Duration::from_millis(100), call).await;
        assert_eq!(server.request("told", json!({}), Duration::from_secs(5)).await.unwrap(), "yes");
    }

    #[tokio::test]
    async fn a_server_that_cannot_run_says_why() {
        let error = start("echo 'npm error 404 Not Found' >&2; exit 1").await.err().unwrap();
        assert!(error.to_string().contains("npm error 404"), "{error}");
        let error = StdioServer::start("no-such-mcp-server", &[], &here(), vec![], None).await.err().unwrap();
        assert!(error.to_string().contains("Check that it is installed"), "{error}");
    }

    #[tokio::test]
    async fn progress_before_the_reply_is_skipped() {
        let hello = fake::answer(200, "", &json!({ "id": 0, "result": {} }).to_string());
        let events = [
            json!({ "method": "notifications/progress", "params": {} }),
            json!({ "id": 1, "method": "sampling/createMessage" }),
            json!({ "id": 1, "result": "done" }),
        ];
        let (url, _asked) = fake::server(vec![hello, fake::answer(202, "", ""), fake::stream(&events), fake::stream(&events[..1])]).await;
        let http = Client::new();
        let session = HttpSession::open(&http, &url, &[], None).await.unwrap();
        let limit = Duration::from_secs(5);
        assert_eq!(session.request(&http, None, "tools/call", json!({}), limit).await.unwrap(), "done");
        assert!(session.request(&http, None, "tools/call", json!({}), limit).await.is_err());
    }
}
