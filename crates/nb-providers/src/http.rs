//! What the HTTP providers share: one client, retries, and errors a person can act on.

use crate::types::{StreamEvent, TurnOutcome};
use reqwest::header::{DATE, HeaderMap, RETRY_AFTER};
use reqwest::{Client, RequestBuilder, Response, redirect};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::mpsc::Sender;

/// How long a server may stay silent in the middle of a reply. Slow local models can take minutes to
/// read a long conversation before the first word.
const STALL_LIMIT: Duration = Duration::from_secs(600);

/// The longest a server can ask us to wait before that is an error the user should know about.
const LONGEST_WAIT: Duration = Duration::from_secs(120);

pub(crate) const MAX_RETRIES: u32 = 5;

#[cfg(not(test))]
const BACKOFF_MS: [u64; 5] = [1_000, 2_000, 4_000, 8_000, 15_000];
#[cfg(test)]
const BACKOFF_MS: [u64; 5] = [5, 10, 15, 20, 25];

pub(crate) fn stream_client() -> &'static Client {
    static CLIENT: LazyLock<Client> = LazyLock::new(|| {
        Client::builder()
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(STALL_LIMIT)
            // The key and the conversation go to the server the user named and to no other.
            .redirect(redirect::Policy::custom(|next| {
                let same = next.previous().last().is_some_and(|from| from.host_str() == next.url().host_str());
                if same && next.previous().len() < 5 { next.follow() } else { next.stop() }
            }))
            .user_agent(concat!("NB-Code/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default()
    });
    &CLIENT
}

pub(crate) fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(BACKOFF_MS[(attempt as usize).min(BACKOFF_MS.len() - 1)])
}

/// How long the server asks us to stay away.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    value.parse::<f64>().ok().and_then(|seconds| Duration::try_from_secs_f64(seconds).ok()).or_else(|| {
        let until = chrono::DateTime::parse_from_rfc2822(value).ok()?;
        Some((until.to_utc() - chrono::Utc::now()).to_std().unwrap_or_default())
    })
}

/// Whether a server refused a request because the conversation is longer than the model can read.
pub fn says_too_long(error: &str) -> bool {
    const SIGNS: [&str; 11] = [
        "context length",
        "context window",
        "contextwindow",
        "context_length",
        "context size",
        "context_size",
        "prompt is too long",
        "maximum context",
        "maximum prompt length",
        "maximum number of tokens",
        "too many tokens",
    ];
    let error = error.to_lowercase();
    SIGNS.iter().any(|sign| error.contains(sign))
}

/// The end of a turn whose conversation filled the model's window. The chat then sums up its older part and goes on.
pub(crate) async fn out_of_room(provider: &str, tx: &tokio::sync::mpsc::Sender<StreamEvent>) -> anyhow::Error {
    let message = format!("{provider}: the conversation filled the model's context window.");
    let _ = tx.send(StreamEvent::Error { code: "context_exceeded".into(), message: message.clone(), retryable: false }).await;
    anyhow::anyhow!(message)
}

/// Whether this computer's time is more than 4 minutes away from the server's.
pub(crate) fn clock_is_off(headers: &HeaderMap) -> bool {
    let sent = headers.get(DATE).and_then(|value| chrono::DateTime::parse_from_rfc2822(value.to_str().ok()?).ok());
    sent.is_some_and(|sent| (sent.to_utc() - chrono::Utc::now()).num_seconds().abs() > 240)
}

/// How long to wait before trying again, or `None` when the server asks for longer than is worth waiting.
fn retry_delay(headers: &HeaderMap, attempt: u32) -> Option<Duration> {
    match retry_after(headers) {
        Some(wait) if wait > LONGEST_WAIT => None,
        Some(wait) => Some(wait.max(backoff(0))),
        None => Some(backoff(attempt)),
    }
}

/// What a server said about an error, without the JSON or HTML around it.
pub(crate) fn error_detail(body: &str) -> String {
    let parsed: Value = serde_json::from_str(body).unwrap_or_default();
    // Some servers wrap the error in a list.
    let parsed = parsed.get(0).cloned().unwrap_or(parsed);
    let said = ["/error/message", "/error", "/message", "/detail"]
        .into_iter()
        .find_map(|path| parsed.pointer(path).and_then(Value::as_str))
        .unwrap_or(if body.trim_start().starts_with('<') { "" } else { body });
    said.trim().trim_end_matches('.').chars().take(400).collect()
}

fn status_error(name: &str, status: u16, body: &str, asked_to_wait: Option<Duration>) -> String {
    let about_model = body.to_ascii_lowercase().contains("model");
    let what = match status {
        300..=399 => "sent NB Code on to another address",
        401 => "refused the API key",
        402 => "needs credit on the account",
        403 => "does not allow this",
        404 if about_model => "does not offer this model",
        404 => "has nothing at this address",
        408 | 504 => "took too long",
        413 => "says the message is too large",
        429 => "is limiting requests",
        500..=599 => "had a problem of its own",
        _ => "refused the request",
    };
    let detail = error_detail(body);
    let detail = if detail.is_empty() { String::new() } else { format!(": {detail}") };
    let next = match status {
        401 => " Check the key in Settings → Providers.".into(),
        404 if about_model => " Choose another model.".into(),
        300..=399 | 404 => " Check the base URL in Settings → Providers.".into(),
        500..=599 => " Try again in a moment.".into(),
        _ => match asked_to_wait.map(|wait| wait.as_secs().div_ceil(60)) {
            Some(minutes @ 2..120) => format!(" Try again in about {minutes} minutes."),
            Some(minutes @ 120..) => format!(" Try again in about {} hours.", minutes.div_ceil(60)),
            _ => String::new(),
        },
    };
    format!("{name} {what} (HTTP {status}){detail}.{next}")
}

pub(crate) fn network_error(name: &str, url: &str, error: &reqwest::Error) -> String {
    let parsed = reqwest::Url::parse(url).ok();
    let server = parsed.as_ref().map_or_else(|| url.into(), |url| url.origin().ascii_serialization());
    // Addresses in a private network are numbers, or names without a dot.
    let on_internet = parsed.and_then(|url| url.domain().map(|name| name.contains('.') && !name.ends_with(".local")));
    if error.is_connect() && on_internet == Some(true) {
        format!("Nothing answers at {server}. Check this computer's internet connection, and the base URL in Settings → Providers.")
    } else if error.is_connect() {
        format!("Nothing answers at {server}. Check that {name} is running and that its address in Settings → Providers is right.")
    } else if error.is_timeout() {
        format!("{name} stopped answering. Try again.")
    } else {
        connection_broke(name)
    }
}

pub(crate) fn connection_broke(name: &str) -> String {
    format!("The connection to {name} broke before the reply was finished. Try again.")
}

/// Why a call to a model failed.
#[derive(Debug, Default)]
pub(crate) struct Failure {
    /// `None` when the server never answered or broke off.
    pub(crate) status: Option<u16>,
    pub(crate) headers: HeaderMap,
    pub(crate) body: String,
    pub(crate) message: String,
    /// Nothing listens at the address, so waiting long won't help.
    unreachable: bool,
    retry_in: Option<Duration>,
}

impl Failure {
    /// The reply broke off. `retry_in` is `None` once the user has seen part of it.
    pub(crate) fn broken(message: String, retry_in: Option<Duration>) -> Self {
        Self { message, retry_in, ..Self::default() }
    }

    pub(crate) fn is_unreachable(&self) -> bool {
        self.unreachable
    }

    pub(crate) fn can_retry(&self) -> bool {
        self.retry_in.is_some()
    }

    /// Waits before another try, and says so when the wait is noticeable. False when there should be none.
    pub(crate) async fn wait(
        &self,
        name: &str,
        attempt: &mut u32,
        limit: u32,
        outcome: &mut TurnOutcome,
        tx: &Sender<StreamEvent>,
    ) -> bool {
        // A wrong address or a stopped server should not take half a minute to report.
        let limit = if self.unreachable && !outcome.has_output() { limit.min(2) } else { limit };
        let Some(delay) = self.retry_in.filter(|_| *attempt < limit) else {
            return false;
        };
        *attempt += 1;
        tracing::warn!(provider = name, attempt = *attempt, ?delay, error = %self.message, "retrying a model call");
        if delay >= Duration::from_secs(4) {
            let what = if self.status == Some(429) { "is limiting requests" } else { "had a problem" };
            outcome.think(&format!("\n\n{name} {what}. Trying again in {} s.\n\n", delay.as_secs()), tx).await;
        }
        tokio::time::sleep(delay).await;
        true
    }
}

pub(crate) async fn send(
    request: RequestBuilder,
    name: &str,
    url: &str,
    attempt: u32,
    is_temporary: impl Fn(u16, &str) -> bool,
) -> Result<Response, Failure> {
    let (client, request) = request.build_split();
    let request = request.map_err(|error| Failure::broken(format!("The request to {name} could not be made: {error}"), None))?;
    let keys = ["authorization", "x-api-key"].map(|header| {
        let value = request.headers().get(header).and_then(|value| value.to_str().ok()).unwrap_or_default();
        value.trim_start_matches("Bearer ").to_string()
    });
    let response = client.execute(request).await.map_err(|error| Failure {
        unreachable: error.is_connect(),
        ..Failure::broken(network_error(name, url, &error), Some(backoff(attempt)))
    })?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let mut body = response.text().await.unwrap_or_default();
    // Some servers repeat the key they refused, and errors are shown, logged and saved. Local servers take
    // any word as a key, such as “ollama”; that is no secret, and may be part of what the error says.
    for key in keys.iter().filter(|key| key.len() >= 12) {
        // In JSON some signs have another form.
        let in_json = serde_json::to_string(key).unwrap_or_default();
        body = body.replace(key, "[key]").replace(in_json.trim_matches('"'), "[key]");
    }
    Err(Failure {
        status: Some(status),
        message: status_error(name, status, &body, retry_after(&headers)),
        unreachable: false,
        retry_in: if is_temporary(status, &body) { retry_delay(&headers, attempt) } else { None },
        headers,
        body,
    })
}

/// The JSON events of a streamed reply, as they arrive.
pub(crate) struct Events {
    pub(crate) response: Response,
    reader: EventReader,
    ready: VecDeque<Value>,
    closed: bool,
    /// The server said the reply is complete. Without this the connection may just have dropped.
    pub(crate) complete: bool,
}

impl Events {
    pub(crate) fn new(response: Response) -> Self {
        Self { response, reader: EventReader::default(), ready: VecDeque::new(), closed: false, complete: false }
    }

    /// The last line that was a remark about the stream and no event.
    pub(crate) fn remark(&self) -> &str {
        &self.reader.remark
    }

    pub(crate) async fn next(&mut self) -> reqwest::Result<Option<Value>> {
        while self.ready.is_empty() && !self.closed {
            // Reading to the end lets the connection be used again, but some servers never close it.
            let chunk = if self.complete {
                tokio::time::timeout(Duration::from_millis(200), self.response.chunk()).await.unwrap_or(Ok(None)).unwrap_or(None)
            } else {
                self.response.chunk().await?
            };
            match chunk {
                Some(bytes) => self.ready.extend(self.reader.push(&bytes)),
                None => {
                    self.ready.extend(self.reader.finish());
                    self.closed = true;
                }
            }
            self.complete |= self.reader.done;
        }
        Ok(self.ready.pop_front())
    }
}

/// Splits a streamed reply into its JSON events.
#[derive(Default)]
struct EventReader {
    line: Vec<u8>,
    /// Everything received when the server answers with plain JSON instead of a stream.
    plain: Vec<u8>,
    streaming: bool,
    /// The closing `[DONE]` has been seen.
    done: bool,
    remark: String,
}

impl EventReader {
    fn push(&mut self, bytes: &[u8]) -> Vec<Value> {
        let mut events = Vec::new();
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(piece);
            if piece.ends_with(b"\n") {
                events.extend(self.take_line());
            }
        }
        events
    }

    /// The events left once the connection has closed. The last line may lack its line break.
    fn finish(&mut self) -> Vec<Value> {
        let mut events: Vec<Value> = self.take_line().into_iter().collect();
        if !self.streaming
            && let Ok(whole) = serde_json::from_slice(&self.plain)
        {
            events.push(whole);
        }
        events
    }

    fn take_line(&mut self) -> Option<Value> {
        let line = std::mem::take(&mut self.line);
        let text = String::from_utf8_lossy(&line);
        let Some(data) = text.trim().strip_prefix("data:").map(str::trim) else {
            if text.starts_with(':') {
                self.remark = text.trim().into();
            }
            if !self.streaming {
                self.plain.extend_from_slice(&line);
            }
            return None;
        };
        self.streaming = true;
        self.done |= data == "[DONE]";
        serde_json::from_str(data).ok()
    }
}

/// Whether an address belongs to a service itself and not to a server that speaks its language. In tests, the
/// stand-in counts as the service.
pub(crate) fn is_at(address: &str, host: &str) -> bool {
    let is = |own: &str| own == host || (cfg!(test) && own == "127.0.0.1");
    reqwest::Url::parse(address).is_ok_and(|url| url.host_str().is_some_and(is))
}

/// A server that plays back canned answers, for the providers' tests.
#[cfg(test)]
pub(crate) mod fake {
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The start of a picture that was sent to NB Code.
    pub(crate) fn sent_picture() -> std::path::PathBuf {
        let folder = nb_core::nb_home_dir().join("attachments");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("{}.png", nb_core::new_id("nb-img")));
        std::fs::write(&file, b"\x89PNG\r\n\x1a\n123").unwrap();
        file
    }

    /// Gives each request the next answer. Returns the address, and what was asked as `[path, body]`.
    pub(crate) async fn server(answers: Vec<String>) -> (String, tokio::task::JoinHandle<Vec<(String, Value)>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let asked = tokio::spawn(async move {
            let mut asked = Vec::new();
            for answer in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let (head, body) = loop {
                    let mut piece = [0; 8192];
                    let size = socket.read(&mut piece).await.unwrap();
                    assert!(size > 0, "the request was cut short");
                    request.extend_from_slice(&piece[..size]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head.to_lowercase().split("content-length: ").nth(1).and_then(|rest| rest.lines().next()?.parse().ok());
                    if body.len() >= length.unwrap_or(0) {
                        break (head.to_string(), body.to_string());
                    }
                };
                asked.push((head.split(' ').nth(1).unwrap().into(), serde_json::from_str(&body).unwrap_or_default()));
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
            // The port stays taken, or the server of another test gets it, and with it what is still sent here.
            tokio::spawn(async move { while listener.accept().await.is_ok() {} });
            asked
        });
        (url, asked)
    }

    pub(crate) fn answer(status: u16, headers: &str, body: &str) -> String {
        format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len())
    }

    /// A streamed answer. Ends without `[DONE]`, as when the connection drops.
    pub(crate) fn stream(events: &[Value]) -> String {
        let events: String = events.iter().map(|event| format!("data: {event}\n\n")).collect();
        answer(200, "Content-Type: text/event-stream\r\n", &events)
    }

    /// A streamed answer that closes properly.
    pub(crate) fn whole_stream(events: &[Value]) -> String {
        let events: String = events.iter().map(|event| format!("data: {event}\n\n")).collect();
        answer(200, "Content-Type: text/event-stream\r\n", &(events + "data: [DONE]\n\n"))
    }

    pub(crate) fn request(model: &str, text: &str) -> crate::ModelRequest {
        crate::ModelRequest {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            cwd: "/tmp".into(),
            model: model.into(),
            effort: "xhigh".into(),
            mode: Default::default(),
            speed: String::new(),
            agent_mode: String::new(),
            system_prompt: String::new(),
            messages: vec![crate::ChatMessage {
                role: "user".into(),
                content: text.into(),
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            tools: Vec::new(),
            extra_body: None,
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: None,
            goal: None,
            goes_on: false,
        }
    }

    pub(crate) fn tool() -> crate::ToolDef {
        crate::ToolDef {
            name: "list_subagents".into(),
            description: "List subagents".into(),
            parameters: serde_json::json!({ "type": "object" }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(value: &str) -> Option<Duration> {
        retry_delay(&HeaderMap::from_iter([(RETRY_AFTER, value.parse().unwrap())]), 0)
    }

    #[test]
    fn waits_as_long_as_the_server_asks_but_not_forever() {
        assert_eq!(after("37"), Some(Duration::from_secs(37)));
        assert_eq!(after("0.5"), Some(Duration::from_millis(500)));
        assert_eq!(after("3600"), None);
        assert_eq!(after("soon"), Some(backoff(0)));
        let soon = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc2822();
        let wait = after(&soon).unwrap().as_secs();
        assert!((55..=60).contains(&wait), "{wait}");
        assert_eq!(retry_delay(&HeaderMap::new(), 2), Some(backoff(2)));
    }

    #[test]
    fn errors_say_what_happened_and_what_to_do() {
        let openai = r#"{"error":{"message":"Incorrect API key provided: sk-abc.","type":"invalid_request_error"}}"#;
        assert_eq!(
            status_error("OpenAI", 401, openai, None),
            "OpenAI refused the API key (HTTP 401): Incorrect API key provided: sk-abc. Check the key in Settings → Providers."
        );
        assert_eq!(status_error("X", 502, "<html>nginx</html>", None), "X had a problem of its own (HTTP 502). Try again in a moment.");
        assert_eq!(status_error("X", 400, r#"[{"error":{"message":"Bad"}}]"#, None), "X refused the request (HTTP 400): Bad.");
        assert_eq!(
            status_error("Ollama", 404, r#"{"error":"model 'x' not found"}"#, None),
            "Ollama does not offer this model (HTTP 404): model 'x' not found. Choose another model."
        );
        assert_eq!(
            status_error("X", 404, "<html>", None),
            "X has nothing at this address (HTTP 404). Check the base URL in Settings → Providers."
        );
        let hour = Some(Duration::from_secs(3600));
        assert_eq!(
            status_error("X", 429, r#"{"error":"Slow down"}"#, hour),
            "X is limiting requests (HTTP 429): Slow down. Try again in about 60 minutes."
        );
    }

    #[tokio::test]
    async fn a_key_is_not_passed_on_to_another_server() {
        let moved = fake::answer(307, "Location: http://localhost:9/v1/models\r\n", "");
        let (url, _) = fake::server(vec![moved]).await;
        let request = stream_client().get(format!("{url}/models")).header("x-api-key", "secret");
        let failure = send(request, "X", &url, 0, |_, _| false).await.err().unwrap();
        assert_eq!(failure.message, "X sent NB Code on to another address (HTTP 307). Check the base URL in Settings → Providers.");
    }

    #[tokio::test]
    async fn being_offline_is_not_blamed_on_the_provider() {
        let get = |url: &'static str| async move { send(stream_client().get(url), "X", url, 0, |_, _| false).await.err().unwrap().message };
        let remote = get("https://api.nothing.invalid/v1").await;
        assert_eq!(
            remote,
            "Nothing answers at https://api.nothing.invalid. Check this computer's internet connection, and the base URL in Settings → Providers."
        );
        let local = get("http://127.0.0.1:9/v1").await;
        assert!(local.contains("Check that X is running"), "{local}");
    }

    #[test]
    fn events_survive_any_split() {
        let stream = "event: x\ndata: {\"n\":\"é🙂\"}\r\n\n: ping\ndata:{\"n\":2}\ndata: [DONE]\ndata: {\"n\":3}";
        for size in [1, 2, 3, 7, 500] {
            let mut reader = EventReader::default();
            let mut events: Vec<Value> = stream.as_bytes().chunks(size).flat_map(|chunk| reader.push(chunk)).collect();
            events.extend(reader.finish());
            assert_eq!(events.iter().map(|e| e["n"].to_string()).collect::<Vec<_>>(), ["\"é🙂\"", "2", "3"]);
            assert!(reader.done);
        }
    }

    #[test]
    fn a_reply_that_is_not_streamed_still_counts() {
        let mut reader = EventReader::default();
        assert!(reader.push(b"{\n  \"choices\": [1]\n}\n").is_empty());
        assert_eq!(reader.finish(), [serde_json::json!({ "choices": [1] })]);
    }
}
