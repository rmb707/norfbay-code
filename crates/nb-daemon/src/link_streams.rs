//! What a device that was let in does through the NorfBay link: requests and WebSockets, many at a time in one session.
//!
//! Each one is passed on to this computer's own server, which treats it like any request of another device. Nothing is
//! read faster than the other side takes it: every stream and every session has credit. So a device that stops
//! reading holds a fixed amount of memory here, and no stream but its own.

use crate::access::PROXY_HEADERS;
use crate::link::LINKED;
use axum::body::Bytes;
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::net::TcpStream;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{CloseCode, Data, OpCode};
use tokio_tungstenite::tungstenite::{self, Message};

/// The first byte of what is encrypted.
pub const CONTROL: u8 = 0x01;
pub const REQUEST: u8 = 0x10;
const BODY: u8 = 0x11;
const END: u8 = 0x12;
const ANSWER: u8 = 0x13;
pub const CANCEL: u8 = 0x14;
const CREDIT: u8 = 0x15;
pub const SOCKET: u8 = 0x20;
const SOCKET_OPEN: u8 = 0x21;
const TEXT: u8 = 0x22;
const BINARY: u8 = 0x23;
const CLOSE: u8 = 0x24;

/// The most of a body that one message carries.
const PIECE: usize = 64 << 10;
const STREAM_CREDIT: usize = 1 << 20;
const SESSION_CREDIT: usize = 8 << 20;
const MOST_STREAMS: usize = 128;
/// Messages of one stream that wait for this computer's server. Credit limits their bytes, and this their number.
const MOST_WAITING: usize = 1024;

const UNREADABLE: &str = "The request can't be read.";
const OUTSIDE: &str = "Only addresses under /api/ can be asked for.";
const NO_ANSWER: &str = "NB Code on the computer didn't answer.";
const TAKEN_BACK: &str = "The device took the request back.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn frame(kind: u8, stream: u32, body: &[u8]) -> Vec<u8> {
    [&[kind][..], &stream.to_be_bytes(), body].concat()
}

/// Sends to the device. What is handed over is encrypted and sent in that order.
#[derive(Clone)]
pub struct Out(pub mpsc::Sender<Vec<u8>>);

impl Out {
    /// A session that is over takes nothing more, and whoever sends to it is about to be stopped.
    pub async fn send(&self, kind: u8, stream: u32, body: &[u8]) {
        let _ = self.0.send(frame(kind, stream, body)).await;
    }
}

/// How much may still be sent. Whoever wants to send more waits until the other side says that it read something.
struct Credit {
    left: Mutex<u64>,
    more: Notify,
}

impl Credit {
    fn new(bytes: usize) -> Self {
        Self { left: Mutex::new(bytes as u64), more: Notify::new() }
    }

    fn give(&self, bytes: u64) {
        let mut left = lock(&self.left);
        *left = left.saturating_add(bytes);
        drop(left);
        self.more.notify_waiters();
    }

    fn take(&self, most: usize) -> usize {
        let mut left = lock(&self.left);
        let taken = most.min(usize::try_from(*left).unwrap_or(usize::MAX));
        *left -= taken as u64;
        taken
    }
}

/// How much the device may still send, and how much of what it sent was read since it was last told.
struct Window {
    left: usize,
    read: usize,
    /// The stream is over. What it didn't read was counted for the session then.
    ended: bool,
}

impl Window {
    fn new(bytes: usize) -> Self {
        Self { left: bytes, read: 0, ended: false }
    }

    /// False for more than it was allowed to send.
    fn took(&mut self, bytes: usize) -> bool {
        let fits = bytes <= self.left;
        self.left -= if fits { bytes } else { 0 };
        fits
    }

    /// What the device may send again, once that is worth a message.
    fn back(&mut self) -> Option<[u8; 4]> {
        (self.read >= PIECE).then(|| {
            let back = std::mem::take(&mut self.read);
            self.left += back;
            (back as u32).to_be_bytes()
        })
    }
}

/// How this computer's own server is reached, and what tells it which device asks.
#[derive(Clone)]
pub struct Server {
    pub address: reqwest::Url,
    pub linked: HeaderValue,
    pub client: reqwest::Client,
}

impl Server {
    /// The full address of a path under `/api/`.
    fn place(&self, path: &str) -> Option<reqwest::Url> {
        if !path.starts_with("/api/") {
            return None;
        }
        let url = reqwest::Url::parse(&format!("{}{path}", self.address.as_str().trim_end_matches('/'))).ok()?;
        // What `..` leads to is decided there, so that is the path that counts.
        (url.path().starts_with("/api/") && url.origin() == self.address.origin()).then_some(url)
    }
}

struct Stream {
    /// Tells it from a later one with the same number.
    serial: u64,
    to_server: mpsc::Sender<(u8, Bytes)>,
    credit: Arc<Credit>,
    window: Arc<Mutex<Window>>,
    task: AbortHandle,
}

/// The streams of one session.
pub struct Tunnel {
    out: Out,
    server: Server,
    streams: Mutex<HashMap<u32, Stream>>,
    serial: AtomicU64,
    credit: Credit,
    window: Mutex<Window>,
}

impl Tunnel {
    pub fn new(out: Out, server: Server) -> Arc<Self> {
        Arc::new(Self {
            out,
            server,
            streams: Mutex::default(),
            serial: AtomicU64::new(0),
            credit: Credit::new(SESSION_CREDIT),
            window: Mutex::new(Window::new(SESSION_CREDIT)),
        })
    }

    /// One message of the device. `Err` for what a device that keeps to the rules never sends: the session ends.
    pub async fn take(self: &Arc<Self>, kind: u8, id: u32, body: Vec<u8>) -> Result<(), &'static str> {
        match kind {
            REQUEST | SOCKET => self.begin(kind, id, body).await?,
            BODY | TEXT | BINARY => self.data(kind, id, body).await?,
            END | CLOSE => {
                let waiting = |stream: &Stream| matches!(stream.to_server.try_send((kind, Bytes::new())), Err(TrySendError::Full(_)));
                let said = if kind == CLOSE { Bytes::from(body) } else { Bytes::new() };
                let full = lock(&self.streams).get(&id).is_some_and(|stream| {
                    if kind == CLOSE {
                        matches!(stream.to_server.try_send((kind, said)), Err(TrySendError::Full(_)))
                    } else {
                        waiting(stream)
                    }
                });
                if full {
                    self.overrun(id).await;
                }
            }
            CANCEL => self.forget(id).await,
            CREDIT => {
                let bytes = u64::from(u32::from_be_bytes(body.try_into().map_err(|_| "credit that can't be read")?));
                match id {
                    0 => self.credit.give(bytes),
                    _ => lock(&self.streams).get(&id).into_iter().for_each(|stream| stream.credit.give(bytes)),
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn begin(self: &Arc<Self>, kind: u8, id: u32, head: Vec<u8>) -> Result<(), &'static str> {
        let full = {
            let mut streams = lock(&self.streams);
            if id == 0 || streams.contains_key(&id) {
                return Err("a stream number that is in use");
            }
            let full = streams.len() >= MOST_STREAMS;
            if !full {
                let (to_server, from_device) = mpsc::channel(MOST_WAITING);
                let serial = self.serial.fetch_add(1, Ordering::Relaxed);
                let (credit, window) = (Arc::new(Credit::new(STREAM_CREDIT)), Arc::new(Mutex::new(Window::new(STREAM_CREDIT))));
                let mine = Mine { tunnel: self.clone(), id, credit: credit.clone(), window: window.clone() };
                let task = tokio::spawn(async move {
                    let ended = match kind {
                        REQUEST => mine.request(&head, from_device).await,
                        _ => mine.socket(&head, from_device).await,
                    };
                    if let Err(why) = ended {
                        mine.tunnel.cancel(id, &why).await;
                    }
                    mine.tunnel.done(id, serial).await;
                });
                streams.insert(id, Stream { serial, to_server, credit, window, task: task.abort_handle() });
            }
            full
        };
        if full {
            self.cancel(id, "Too many requests at once.").await;
        }
        Ok(())
    }

    /// A piece of a body, or of a message of a WebSocket, whose first byte says whether more of it follows.
    async fn data(&self, kind: u8, id: u32, body: Vec<u8>) -> Result<(), &'static str> {
        let more = "more than it may send";
        let bytes = if kind == BODY { body.len() } else { body.len().checked_sub(1).ok_or("a message without its first byte")? };
        if bytes > PIECE || !lock(&self.window).took(bytes) {
            return Err(more);
        }
        // Counted and handed over in one go with the streams, so that one which ends meanwhile misses nothing.
        let handed = {
            let streams = lock(&self.streams);
            match streams.get(&id) {
                Some(stream) if !lock(&stream.window).took(bytes) => return Err(more),
                Some(stream) => Some(stream.to_server.try_send((kind, Bytes::from(body)))),
                None => None,
            }
        };
        match handed {
            // It ended already, so nobody reads this.
            None => {
                lock(&self.window).read += bytes;
                self.give_back(&self.window, 0).await;
            }
            Some(Err(TrySendError::Full(_))) => self.overrun(id).await,
            Some(_) => {}
        }
        Ok(())
    }

    async fn overrun(&self, id: u32) {
        self.forget(id).await;
        self.cancel(id, "Too many messages are waiting.").await;
    }

    async fn cancel(&self, id: u32, why: &str) {
        self.out.send(CANCEL, id, json!({ "why": why }).to_string().as_bytes()).await;
    }

    /// Ends a stream from outside.
    async fn forget(&self, id: u32) {
        let stream = lock(&self.streams).remove(&id);
        if let Some(stream) = stream {
            stream.task.abort();
            self.unread(&stream).await;
        }
    }

    /// A stream came to its own end.
    async fn done(&self, id: u32, serial: u64) {
        let stream = {
            let mut streams = lock(&self.streams);
            let mine = streams.get(&id).is_some_and(|stream| stream.serial == serial);
            if mine { streams.remove(&id) } else { None }
        };
        if let Some(stream) = stream {
            self.unread(&stream).await;
        }
    }

    /// What a stream didn't read before it ended counts as read for the session, or that credit would be lost.
    async fn unread(&self, stream: &Stream) {
        let held = {
            let mut window = lock(&stream.window);
            window.ended = true;
            STREAM_CREDIT - window.left - window.read
        };
        lock(&self.window).read += held;
        self.give_back(&self.window, 0).await;
    }

    /// Tells the device that it may send again what was read. Stopped halfway, the next one tells it.
    async fn give_back(&self, window: &Mutex<Window>, stream: u32) {
        if lock(window).read < PIECE {
            return;
        }
        let Ok(room) = self.out.0.reserve().await else { return };
        if let Some(back) = lock(window).back() {
            room.send(frame(CREDIT, stream, &back));
        }
    }

    /// Sends the next piece of `data` once the device has room for it. False when the session is over.
    /// Stopped while it waits, nothing was taken from any credit.
    async fn piece(&self, credit: &Credit, kind: u8, id: u32, data: &mut Bytes) -> bool {
        loop {
            let stream_has_more = credit.more.notified();
            tokio::pin!(stream_has_more);
            stream_has_more.as_mut().enable();
            let session_has_more = self.credit.more.notified();
            tokio::pin!(session_has_more);
            session_has_more.as_mut().enable();
            let Ok(room) = self.out.0.reserve().await else { return false };
            let wanted = data.len().min(PIECE);
            let taken = credit.take(wanted);
            if taken == 0 && wanted > 0 {
                drop(room);
                stream_has_more.await;
                continue;
            }
            let sent = self.credit.take(taken);
            if sent < taken {
                credit.give((taken - sent) as u64);
            }
            if sent == 0 && wanted > 0 {
                drop(room);
                session_has_more.await;
                continue;
            }
            let piece = data.split_to(sent);
            let follows: &[u8] = if kind == BODY { &[] } else { &[u8::from(!data.is_empty())] };
            room.send([&[kind][..], &id.to_be_bytes(), follows, &piece].concat());
            return true;
        }
    }

    /// The session is over.
    pub fn end(&self) {
        lock(&self.streams).drain().for_each(|(_, stream)| stream.task.abort());
    }
}

/// One stream, as its own task sees it.
#[derive(Clone)]
struct Mine {
    tunnel: Arc<Tunnel>,
    id: u32,
    credit: Arc<Credit>,
    window: Arc<Mutex<Window>>,
}

#[derive(Deserialize)]
struct Request {
    method: String,
    path: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    body: bool,
}

#[derive(Deserialize)]
struct Socket {
    path: String,
    #[serde(default)]
    protocols: Vec<String>,
}

#[derive(Deserialize)]
struct Closing {
    code: u16,
    #[serde(default)]
    reason: String,
}

impl Mine {
    /// This computer's server read so much of what the device sent.
    async fn read(&self, bytes: usize) {
        {
            let mut window = lock(&self.window);
            if window.ended {
                return;
            }
            window.read += bytes;
            lock(&self.tunnel.window).read += bytes;
        }
        self.tunnel.give_back(&self.window, self.id).await;
        self.tunnel.give_back(&self.tunnel.window, 0).await;
    }

    async fn request(&self, head: &[u8], mut from_device: mpsc::Receiver<(u8, Bytes)>) -> Result<(), String> {
        let asked: Request = serde_json::from_slice(head).map_err(|_| UNREADABLE)?;
        let server = &self.tunnel.server;
        let url = server.place(&asked.path).ok_or(OUTSIDE)?;
        let known = [Method::GET, Method::HEAD, Method::POST, Method::PUT, Method::PATCH, Method::DELETE, Method::OPTIONS];
        let method = Method::from_bytes(asked.method.as_bytes()).ok().filter(|method| known.contains(method)).ok_or(UNREADABLE)?;
        let headers = passed_on(&asked.headers).ok_or("A header of the request can't be used.")?;
        let mut request = server.client.request(method, url).headers(headers).header(LINKED, server.linked.clone());
        if asked.body {
            // A short body goes along with the head. A server that refuses a request without reading the rest hangs
            // up, and what arrives then can cost the device the answer.
            let mut start = Vec::new();
            let whole = loop {
                match from_device.recv().await {
                    Some((BODY, piece)) => {
                        self.read(piece.len()).await;
                        start.extend_from_slice(&piece);
                        if start.len() >= PIECE {
                            break false;
                        }
                    }
                    Some((END, _)) => break true,
                    _ => return Err(TAKEN_BACK.into()),
                }
            };
            let start = Bytes::from(start);
            request = request.body(if whole {
                reqwest::Body::from(start)
            } else {
                let mine = self.clone();
                let rest = futures::stream::unfold(Some((mine, from_device)), |reading| async move {
                    let (mine, mut from_device) = reading?;
                    match from_device.recv().await {
                        Some((BODY, piece)) => {
                            mine.read(piece.len()).await;
                            Some((Ok(piece), Some((mine, from_device))))
                        }
                        Some((END, _)) => None,
                        _ => Some((Err(std::io::Error::other(TAKEN_BACK)), None)),
                    }
                });
                reqwest::Body::wrap_stream(futures::stream::once(async { Ok(start) }).chain(rest))
            });
        } else {
            from_device.close();
        }
        let mut answer = request.send().await.map_err(|_| NO_ANSWER)?;
        let head = json!({ "status": answer.status().as_u16(), "headers": shown(answer.headers()) });
        self.tunnel.out.send(ANSWER, self.id, head.to_string().as_bytes()).await;
        while let Some(mut chunk) = answer.chunk().await.map_err(|_| "The answer was cut off.")? {
            while !chunk.is_empty() {
                if !self.tunnel.piece(&self.credit, BODY, self.id, &mut chunk).await {
                    return Ok(());
                }
            }
        }
        self.tunnel.out.send(END, self.id, &[]).await;
        Ok(())
    }

    async fn socket(&self, head: &[u8], mut from_device: mpsc::Receiver<(u8, Bytes)>) -> Result<(), String> {
        let asked: Socket = serde_json::from_slice(head).map_err(|_| UNREADABLE)?;
        let server = &self.tunnel.server;
        let mut url = server.place(&asked.path).ok_or(OUTSIDE)?;
        let _ = url.set_scheme("ws");
        let mut request = url.as_str().into_client_request().map_err(|_| UNREADABLE)?;
        request.headers_mut().insert(LINKED, server.linked.clone());
        if !asked.protocols.is_empty() {
            let wanted = HeaderValue::from_str(&asked.protocols.join(", ")).map_err(|_| UNREADABLE)?;
            request.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, wanted);
        }
        let at = (url.host_str().unwrap_or_default(), url.port_or_known_default().unwrap_or_default());
        let connection = TcpStream::connect(at).await.map_err(|_| NO_ANSWER)?;
        let (socket, answer) = match tokio_tungstenite::client_async(request, connection).await {
            Ok(open) => open,
            Err(tungstenite::Error::Http(refused)) => {
                return Err(format!("NB Code on the computer refused the connection (error {}).", refused.status().as_u16()));
            }
            Err(_) => return Err(NO_ANSWER.into()),
        };
        let protocol = answer.headers().get(SEC_WEBSOCKET_PROTOCOL).and_then(|protocol| protocol.to_str().ok()).unwrap_or_default();
        self.tunnel.out.send(SOCKET_OPEN, self.id, json!({ "protocol": protocol }).to_string().as_bytes()).await;
        let (mut to_server, mut from_server) = socket.split();

        // Each piece goes on as it comes, so a long message is never held here as a whole.
        let up = async {
            let mut goes_on = false;
            while let Some((kind, mut body)) = from_device.recv().await {
                let message = match kind {
                    TEXT | BINARY => {
                        let more = body.split_to(1)[0] != 0;
                        let code = match (goes_on, kind) {
                            (true, _) => Data::Continue,
                            (false, TEXT) => Data::Text,
                            (false, _) => Data::Binary,
                        };
                        goes_on = more;
                        Message::Frame(Frame::message(body, OpCode::Data(code), !more))
                    }
                    CLOSE => Message::Close(closing(&body)),
                    _ => continue,
                };
                let bytes = if let Message::Frame(piece) = &message { piece.payload().len() } else { 0 };
                if to_server.send(message).await.is_err() {
                    break;
                }
                self.read(bytes).await;
            }
        };
        let down = async {
            let (code, reason) = loop {
                let (kind, mut data) = match from_server.next().await {
                    Some(Ok(Message::Text(text))) => (TEXT, Bytes::from(text)),
                    Some(Ok(Message::Binary(data))) => (BINARY, data),
                    Some(Ok(Message::Close(said))) => {
                        break said.map_or((1005, String::new()), |said| (said.code.into(), said.reason.to_string()));
                    }
                    Some(Ok(_)) => continue,
                    // It went without saying goodbye.
                    Some(Err(_)) | None => break (1006, String::new()),
                };
                // Also for an empty message, which is one piece without anything in it.
                loop {
                    if !self.tunnel.piece(&self.credit, kind, self.id, &mut data).await {
                        return;
                    }
                    if data.is_empty() {
                        break;
                    }
                }
            };
            let said: u16 = code;
            self.tunnel.out.send(CLOSE, self.id, json!({ "code": said, "reason": reason }).to_string().as_bytes()).await;
        };
        // `up` also ends when the server stopped listening; `down` still has its goodbye to pass on.
        tokio::pin!(down);
        tokio::select! {
            () = up => down.await,
            () = &mut down => {}
        }
        Ok(())
    }
}

/// The goodbye of the device, as far as it can be said on a WebSocket.
fn closing(said: &[u8]) -> Option<CloseFrame> {
    let said: Closing = serde_json::from_slice(said).ok()?;
    let code = Some(CloseCode::from(said.code)).filter(|code| code.is_allowed()).unwrap_or(CloseCode::Normal);
    // A goodbye carries at most 123 bytes of text.
    let mut reason = said.reason;
    while reason.len() > 123 {
        reason.pop();
    }
    Some(CloseFrame { code, reason: reason.into() })
}

/// Headers that say who asks or where from, and those that belong to one connection, are never taken from the device.
fn may_pass(name: &str) -> bool {
    const NEVER: [&str; 12] = [
        "host",
        "origin",
        "cookie",
        "authorization",
        "connection",
        "upgrade",
        "keep-alive",
        "te",
        "trailer",
        "transfer-encoding",
        "content-length",
        "expect",
    ];
    const NEVER_STARTS: [&str; 6] = ["x-nb-", "x-forwarded-", "proxy-", "tailscale-", "cf-", "sec-"];
    !(NEVER.contains(&name)
        || PROXY_HEADERS.contains(&name)
        || name == nb_providers::AGENT_BROWSER_MARK
        || NEVER_STARTS.iter().any(|start| name.starts_with(start)))
}

fn passed_on(headers: &[(String, String)]) -> Option<HeaderMap> {
    let mut passed = HeaderMap::new();
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
        if may_pass(name.as_str()) {
            passed.append(name, HeaderValue::from_str(value).ok()?);
        }
    }
    Some(passed)
}

/// What the device gets to see of an answer's headers. A cookie would be of no use to it.
fn shown(headers: &HeaderMap) -> Vec<(&str, &str)> {
    let kept = |name: &str| !matches!(name, "connection" | "keep-alive" | "transfer-encoding" | "upgrade" | "trailer" | "set-cookie");
    headers.iter().filter(|(name, _)| kept(name.as_str())).filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_says_nothing_about_the_sender_is_passed_on() {
        for name in [
            "host",
            "origin",
            "cookie",
            "authorization",
            "x-nb-link",
            "x-nb-asker",
            "x-nb-own-window",
            "x-nb-pair-token",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-real-ip",
            "forwarded",
            "via",
            "tailscale-user-login",
            "tailscale-user-name",
            "cf-connecting-ip",
            "proxy-authorization",
            "nb_agent_browser",
            "sec-fetch-site",
            "sec-websocket-key",
            "upgrade",
            "connection",
            "content-length",
            "transfer-encoding",
        ] {
            assert!(!may_pass(name), "{name}");
        }
        for name in ["content-type", "accept", "accept-encoding", "if-none-match", "range", "last-event-id", "user-agent"] {
            assert!(may_pass(name), "{name}");
        }
        let pairs = |pairs: &[(&str, &str)]| pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect::<Vec<_>>();
        let passed =
            passed_on(&pairs(&[("Content-Type", "text/plain"), ("X-NB-Link", "x"), ("Cookie", "a=b"), ("Accept", "*/*")])).unwrap();
        assert_eq!(passed.len(), 2, "names count in any case");
        assert!(passed_on(&pairs(&[("a b", "x")])).is_none() && passed_on(&pairs(&[("a", "x\r\ny: z")])).is_none());
    }

    #[test]
    fn only_addresses_under_api_are_reached() {
        let server = Server {
            address: "http://127.0.0.1:7337".parse().unwrap(),
            linked: HeaderValue::from_static("x"),
            client: reqwest::Client::new(),
        };
        let place = |path: &str| server.place(path).map(|url| url.to_string());
        assert_eq!(place("/api/threads?x=1").as_deref(), Some("http://127.0.0.1:7337/api/threads?x=1"));
        for path in [
            "/",
            "",
            "/assets/app.js",
            "/apix",
            "api/x",
            "/api",
            "//evil.example/api/",
            "@evil.example/api/",
            "http://evil.example/api/",
            "/api/../assets/app.js",
            "/api/x/../../index.html",
            "/api/%2e%2e/index.html",
            "/api/%2E%2E/%2e%2e/",
            "/api\\..\\index.html",
            "/api/..",
        ] {
            assert_eq!(place(path), None, "{path}");
        }
    }

    /// What `/api/key/ask` does for a device that may not use it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_refusal_arrives_also_when_nobody_read_the_request() {
        let app = axum::Router::new()
            .route("/api/refused", axum::routing::post(|| async { axum::http::StatusCode::FORBIDDEN }))
            .route("/api/length", axum::routing::post(|body: Bytes| async move { body.len().to_string() }))
            .layer(axum::extract::DefaultBodyLimit::disable());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap()).parse().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (out, mut to_device) = mpsc::channel(64);
        let server = Server { address, linked: HeaderValue::from_static("x"), client: reqwest::Client::new() };
        let tunnel = Tunnel::new(Out(out), server);
        let post = |path: &str| json!({ "method": "POST", "path": path, "headers": [], "body": true }).to_string().into_bytes();

        // Several at once, as a page asks for them, so that they share connections which the server is just closing.
        let mut lost = Vec::new();
        for round in 0..400u32 {
            let ids = (round * 5 + 1)..(round * 5 + 6);
            for id in ids.clone() {
                tunnel.take(REQUEST, id, post("/api/refused")).await.unwrap();
            }
            // Now and then the refusal is there before the body.
            let wait = std::time::Instant::now();
            while wait.elapsed() < std::time::Duration::from_micros(u64::from(round)) {}
            for id in ids {
                tunnel.take(BODY, id, b"{}".to_vec()).await.unwrap();
                tunnel.take(END, id, Vec::new()).await.unwrap();
            }
            for _ in 0..5 {
                loop {
                    let said = to_device.recv().await.unwrap();
                    match said[0] {
                        END => break,
                        CANCEL => {
                            lost.push(String::from_utf8_lossy(&said[5..]).into_owned());
                            break;
                        }
                        ANSWER => assert!(String::from_utf8_lossy(&said).contains("403")),
                        _ => {}
                    }
                }
            }
        }
        assert!(lost.is_empty(), "{} of 2000 refusals were lost: {}", lost.len(), lost[0]);

        // A long one still goes through piece by piece, and nothing of it is missing.
        for (id, pieces) in [(3001, 0), (3002, 1), (3003, 3), (3004, 12)] {
            tunnel.take(REQUEST, id, post("/api/length")).await.unwrap();
            for _ in 0..pieces {
                tunnel.take(BODY, id, vec![7; PIECE - 1]).await.unwrap();
            }
            tunnel.take(END, id, Vec::new()).await.unwrap();
            let mut body = Vec::new();
            loop {
                let said = to_device.recv().await.unwrap();
                match said[0] {
                    BODY => body.extend_from_slice(&said[5..]),
                    END => break,
                    CANCEL => panic!("{}", String::from_utf8_lossy(&said)),
                    _ => {}
                }
            }
            assert_eq!(String::from_utf8(body).unwrap(), (pieces * (PIECE - 1)).to_string());
        }
    }

    #[test]
    fn credit_is_counted_to_the_byte() {
        let mut window = Window::new(100_000);
        assert!(window.took(99_999) && !window.took(2) && window.took(1) && !window.took(1));
        window.read += PIECE - 1;
        assert_eq!(window.back(), None, "not worth a message yet");
        window.read += 1;
        assert_eq!(window.back(), Some((PIECE as u32).to_be_bytes()));
        assert_eq!((window.left, window.read), (PIECE, 0));

        let credit = Credit::new(10);
        assert_eq!((credit.take(4), credit.take(100), credit.take(1)), (4, 6, 0));
        credit.give(u64::MAX);
        credit.give(5);
        assert_eq!(credit.take(7), 7, "more than can be counted is still only a lot");
    }

    #[test]
    fn a_goodbye_is_one_that_can_be_said() {
        let of = |said: &str| closing(said.as_bytes()).map(|frame| (u16::from(frame.code), frame.reason.to_string()));
        assert_eq!(of(r#"{"code":4000,"reason":"bye"}"#), Some((4000, "bye".into())));
        assert_eq!(of(r#"{"code":1006}"#), Some((1000, String::new())), "nobody can send this one");
        assert_eq!(of("nothing"), None);
        assert_eq!(of(&json!({ "code": 1000, "reason": "é".repeat(100) }).to_string()).unwrap().1.len(), 122);
    }
}
