//! Outgoing connection to the NorfBay relay, host handshake, device admission and tunnel dispatch.
//!
//! The computer connects out to `wss://link.norfbay.ai/v1/host` so it needs no open port or Tailscale.
//! Every session completes the signed P-256 handshake from `docs/link.md` before any request is passed
//! on to this computer's own loopback server under `Caller::Linked`.

use crate::account::{Account, TokenError};
use crate::link_crypto::{self, COMMIT, Cipher, Identity, KEY, Offer, REVEAL, SESSION};
use crate::link_streams::{CANCEL, CONTROL, Out, Server, Tunnel, frame};
use axum::http::HeaderValue;
use axum::http::header::{ORIGIN, SEC_WEBSOCKET_PROTOCOL};
use chrono::{DateTime, Utc};
use futures::{SinkExt, StreamExt};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, UdpSocket};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};

/// Header that marks a loopback request forwarded by this daemon's own link tunnel.
pub const LINKED: &str = "x-nb-link";
pub const DEFAULT_RELAY: &str = "wss://link.norfbay.ai";
const SUBPROTOCOL: &str = "nb-link.1";
const MAX_RELAY_MESSAGE: usize = 128 << 10;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const STAYED_UP: Duration = Duration::from_secs(10);
/// How long one message to the relay may take to go out.
const SEND_LIMIT: Duration = Duration::from_secs(10);
/// What a device that waits is called until it says.
const UNNAMED: &str = "New device";
const ROUTE_PROBE_EVERY: Duration = Duration::from_secs(3);

/// Random secret made once when this daemon starts, so only its own loopback requests can claim `Caller::Linked`.
static LOOPBACK_PASS: LazyLock<String> = LazyLock::new(|| {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).expect("system random for link loopback header");
    hex::encode(bytes)
});

/// Builds the internal `x-nb-link` header for `device_id`.
pub fn header_for(device_id: &str) -> Option<HeaderValue> {
    if !valid_device_id(device_id) {
        return None;
    }
    HeaderValue::from_str(&format!("{} {device_id}", *LOOPBACK_PASS)).ok()
}

/// Checks `x-nb-link` in constant time and returns the linked device id, or `None` if forged.
pub fn verify_header(raw: &str) -> Option<String> {
    let (secret, device) = raw.split_once(' ')?;
    let same = bool::from(secret.as_bytes().ct_eq(LOOPBACK_PASS.as_bytes()));
    (same && valid_device_id(device)).then(|| device.to_string())
}

fn valid_device_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_graphic())
}

/// Accepts an override URL only when it points to this computer (`127.0.0.1` or `localhost`).
pub fn local_override_url(raw: &str, allowed_schemes: &[&str]) -> Option<String> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    let here = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
    let clean = url.username().is_empty() && url.password().is_none();
    (here && clean && allowed_schemes.contains(&url.scheme())).then(|| url.as_str().trim_end_matches('/').to_string())
}

/// The relay base URL, using `NB_LINK_URL` only when it points to this computer.
pub fn relay_url() -> String {
    std::env::var("NB_LINK_URL").ok().and_then(|raw| local_override_url(&raw, &["ws", "wss"])).unwrap_or_else(|| DEFAULT_RELAY.into())
}

/// A human-readable name for this computer, at most 60 characters.
pub fn computer_name() -> String {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        let from_cmd = |program: &str, args: &[&str]| {
            std::process::Command::new(program)
                .args(args)
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).to_string())
                .and_then(|s| tidy_name(&s))
        };
        #[cfg(target_os = "macos")]
        if let Some(name) = from_cmd("scutil", &["--get", "ComputerName"]).or_else(|| from_cmd("scutil", &["--get", "LocalHostName"])) {
            return name;
        }
        if let Some(host) = from_cmd("hostname", &[]) {
            let short = host.split('.').next().unwrap_or(&host);
            if let Some(name) = tidy_name(short) {
                return name;
            }
        }
        "This computer".into()
    })
    .clone()
}

pub fn tidy_name(raw: &str) -> Option<String> {
    let clean: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(60).collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Off,
    Connecting,
    Online,
    Problem,
}

impl LinkState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Connecting => "connecting",
            Self::Online => "online",
            Self::Problem => "problem",
        }
    }
}

/// A device whose handshake finished and is waiting for the person at this computer to confirm the six digits.
#[derive(Debug, Clone)]
pub struct Waiting {
    pub id: String,
    pub name: String,
    pub code: String,
    pub asked_at: DateTime<Utc>,
    pub key: Vec<u8>,
    pub session: [u8; SESSION],
    pub since: Instant,
}

/// Live link state shared between the relay task and `/api/account`.
#[derive(Debug)]
pub struct Live {
    pub state: LinkState,
    pub problem: Option<String>,
    pub waiting: Vec<Waiting>,
    /// Active allowed sessions per device id, so `online` stays exact across reconnects.
    pub online: HashMap<String, HashSet<[u8; SESSION]>>,
}

impl Default for Live {
    fn default() -> Self {
        Self { state: LinkState::Off, problem: None, waiting: Vec::new(), online: HashMap::new() }
    }
}

impl Live {
    pub fn prune_waiting(&mut self, limit: Duration) -> Vec<[u8; SESSION]> {
        let mut expired = Vec::new();
        self.waiting.retain(|w| {
            let keep = w.since.elapsed() < limit;
            if !keep {
                expired.push(w.session);
            }
            keep
        });
        expired
    }

    fn set_status(&mut self, state: LinkState, problem: Option<String>) -> bool {
        let changed = self.state != state || self.problem != problem;
        self.state = state;
        self.problem = problem;
        changed
    }

    fn clear_sessions(&mut self) -> bool {
        let changed = !self.waiting.is_empty() || !self.online.is_empty();
        self.waiting.clear();
        self.online.clear();
        changed
    }
}

/// Commands from `/api/account` to the live relay connection.
#[derive(Debug)]
pub enum Command {
    Allow { session: [u8; SESSION], device_id: String },
    CloseDevice(String),
}

/// Protocol timers and rate limits from `docs/link.md`, overridable in tests.
#[derive(Debug, Clone)]
pub struct Timing {
    pub ping_every: Duration,
    pub dead_after: Duration,
    pub handshake_limit: Duration,
    pub waiting_limit: Duration,
    pub unknown_window: Duration,
    pub max_unknown_per_min: usize,
    pub max_waiting: usize,
    pub max_sessions: usize,
    pub min_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            ping_every: Duration::from_secs(30),
            dead_after: Duration::from_secs(75),
            handshake_limit: Duration::from_secs(20),
            waiting_limit: Duration::from_secs(600),
            unknown_window: Duration::from_secs(60),
            max_unknown_per_min: 10,
            max_waiting: 3,
            max_sessions: 40,
            min_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn loopback_client() -> reqwest::Client {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).no_proxy().build().expect("a plain loopback client")
}

fn parse_session_id(hex_id: &str) -> Option<[u8; SESSION]> {
    let bytes = hex::decode(hex_id).ok()?;
    bytes.try_into().ok()
}

fn backoff_delay(attempt: u32, timing: &Timing) -> Duration {
    let shift = attempt.min(6);
    let base = timing.min_backoff.saturating_mul(1u32 << shift).min(timing.max_backoff);
    let mut bytes = [0u8; 4];
    let _ = SystemRandom::new().fill(&mut bytes);
    let frac = f64::from(u32::from_be_bytes(bytes)) / f64::from(u32::MAX);
    // Spread reconnects in [0.5 * base, base] while never exceeding max_backoff.
    let factor = 0.5 + 0.5 * frac;
    Duration::from_secs_f64((base.as_secs_f64() * factor).max(0.01))
}

/// Reads the OS routing table without sending any packet, so we notice when a network interface comes back.
fn local_route_ip() -> Option<IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("1.1.1.1:443").ok()?;
    Some(sock.local_addr().ok()?.ip())
}

async fn sleep_backoff(delay: Duration, sync: &mut watch::Receiver<u64>, shutdown: &mut watch::Receiver<bool>, probe_network: bool) {
    let deadline = tokio::time::Instant::now() + delay;
    let initial_ip = if probe_network && delay > ROUTE_PROBE_EVERY { local_route_ip() } else { None };
    let mut probe = tokio::time::interval(ROUTE_PROBE_EVERY);
    probe.tick().await;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => return,
            _ = sync.changed() => return,
            _ = shutdown.changed() => return,
            _ = probe.tick(), if probe_network && delay > ROUTE_PROBE_EVERY => {
                let now_ip = local_route_ip();
                if now_ip.is_some() && now_ip != initial_ip {
                    return;
                }
            }
        }
    }
}

enum Phase {
    AwaitingCommit,
    AwaitingReveal(Offer),
    Waiting { device_id: String, seal: Cipher, open: Cipher, since: Instant },
    Allowed { device_id: String, seal: Cipher, open: Cipher, tunnel: Arc<Tunnel>, pump: AbortHandle },
}

struct Session {
    opened_at: Instant,
    phase: Phase,
}

impl Session {
    fn device_id(&self) -> Option<&str> {
        match &self.phase {
            Phase::Waiting { device_id, .. } | Phase::Allowed { device_id, .. } => Some(device_id),
            Phase::AwaitingCommit | Phase::AwaitingReveal(_) => None,
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Phase::Allowed { tunnel, pump, .. } = &self.phase {
            pump.abort();
            tunnel.end();
        }
    }
}

enum Outcome {
    Stopped,
    RefreshToken { stayed_up: bool },
    Disconnected { problem: Option<String>, stayed_up: bool },
}

/// Runs the supervisor loop that keeps the computer linked while signed in and turned on.
pub async fn run(
    account: Arc<Account>,
    mut cmds: mpsc::UnboundedReceiver<Command>,
    mut sync: watch::Receiver<u64>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut attempt = 0u32;
    let mut force_refresh = false;
    let mut auth_blocked = false;
    let client = loopback_client();

    loop {
        if *shutdown.borrow() {
            break;
        }
        while cmds.try_recv().is_ok() {}
        if !account.is_link_wanted() {
            let changed = {
                let mut live = lock(&account.live);
                let a = live.set_status(LinkState::Off, None);
                let b = live.clear_sessions();
                a || b
            };
            if changed {
                account.notify_changed();
            }
            attempt = 0;
            force_refresh = false;
            auth_blocked = false;
            tokio::select! {
                _ = sync.changed() => {}
                _ = shutdown.changed() => {}
                _ = cmds.recv() => {}
            }
            continue;
        }
        if auth_blocked {
            tokio::select! {
                _ = sync.changed() => {
                    auth_blocked = false;
                    attempt = 0;
                    force_refresh = false;
                }
                _ = shutdown.changed() => {}
                _ = cmds.recv() => {}
            }
            continue;
        }

        if attempt == 0 {
            let changed = lock(&account.live).set_status(LinkState::Connecting, None);
            if changed {
                account.notify_changed();
            }
        }

        let identity = match account.identity() {
            Ok(id) => id,
            Err(e) => {
                let changed = lock(&account.live).set_status(LinkState::Problem, Some(format!("{e:#}")));
                if changed {
                    account.notify_changed();
                }
                auth_blocked = true;
                continue;
            }
        };

        let id_token = match account.fresh_id_token(force_refresh).await {
            Ok(token) => {
                force_refresh = false;
                token
            }
            Err(TokenError::Permanent(why)) => {
                tracing::warn!("NorfBay link sign-in needs attention: {why}");
                let changed = {
                    let mut live = lock(&account.live);
                    let a = live.set_status(LinkState::Problem, Some(why));
                    let b = live.clear_sessions();
                    a || b
                };
                if changed {
                    account.notify_changed();
                }
                auth_blocked = true;
                continue;
            }
            Err(TokenError::Transient(why)) => {
                tracing::info!("NorfBay link could not refresh sign-in yet: {why}");
                let changed = lock(&account.live).set_status(LinkState::Problem, Some(why));
                if changed {
                    account.notify_changed();
                }
                let delay = backoff_delay(attempt, &account.timing);
                attempt = attempt.saturating_add(1);
                let probe = account.relay_url().starts_with("wss://") && !account.relay_url().contains("127.0.0.1");
                sleep_backoff(delay, &mut sync, &mut shutdown, probe).await;
                continue;
            }
        };

        let outcome = connect_and_serve(&account, &client, identity, &id_token, &mut cmds, &mut sync, &mut shutdown).await;
        match outcome {
            Outcome::Stopped => {
                attempt = 0;
                force_refresh = false;
            }
            Outcome::RefreshToken { stayed_up } => {
                force_refresh = true;
                if stayed_up {
                    attempt = 0;
                } else {
                    let delay = backoff_delay(attempt, &account.timing);
                    attempt = attempt.saturating_add(1);
                    sleep_backoff(delay, &mut sync, &mut shutdown, false).await;
                }
            }
            Outcome::Disconnected { problem, stayed_up } => {
                if stayed_up {
                    attempt = 0;
                }
                if !account.is_link_wanted() || *shutdown.borrow() {
                    continue;
                }
                let next_state = if problem.is_some() { LinkState::Problem } else { LinkState::Connecting };
                let changed = {
                    let mut live = lock(&account.live);
                    let a = live.set_status(next_state, problem);
                    let b = live.clear_sessions();
                    a || b
                };
                if changed {
                    account.notify_changed();
                }
                let delay = backoff_delay(attempt, &account.timing);
                attempt = attempt.saturating_add(1);
                let probe = account.relay_url().starts_with("wss://") && !account.relay_url().contains("127.0.0.1");
                sleep_backoff(delay, &mut sync, &mut shutdown, probe).await;
            }
        }
    }

    let changed = {
        let mut live = lock(&account.live);
        let a = live.set_status(LinkState::Off, None);
        let b = live.clear_sessions();
        a || b
    };
    if changed {
        account.notify_changed();
    }
}

/// The relay sends nothing longer than 128 KiB; this bounds what one that doesn't keep to it can make us hold.
fn incoming_limits() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(4 * MAX_RELAY_MESSAGE)).max_frame_size(Some(4 * MAX_RELAY_MESSAGE))
}

async fn connect_and_serve(
    account: &Arc<Account>,
    client: &reqwest::Client,
    identity: Identity,
    id_token: &str,
    cmds: &mut mpsc::UnboundedReceiver<Command>,
    sync: &mut watch::Receiver<u64>,
    shutdown: &mut watch::Receiver<bool>,
) -> Outcome {
    let endpoint = format!("{}/v1/host", account.relay_url().trim_end_matches('/'));
    let mut request = match endpoint.into_client_request() {
        Ok(req) => req,
        Err(_) => {
            return Outcome::Disconnected { problem: Some("The relay address is not valid.".into()), stayed_up: false };
        }
    };
    // `/v1/host` refuses any `Origin` header.
    request.headers_mut().remove(ORIGIN);
    let proto_value = match HeaderValue::from_str(&format!("{SUBPROTOCOL}, token.{id_token}")) {
        Ok(value) => value,
        Err(_) => {
            return Outcome::RefreshToken { stayed_up: false };
        }
    };
    request.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, proto_value);

    let dial = tokio::select! {
        res = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async_with_config(request, Some(incoming_limits()), false)) => res,
        _ = sync.changed() => return Outcome::Stopped,
        _ = shutdown.changed() => return Outcome::Stopped,
    };
    let (socket, response) = match dial {
        Ok(Ok(open)) => open,
        Ok(Err(tungstenite::Error::Http(resp))) if resp.status().as_u16() == 401 => {
            return Outcome::RefreshToken { stayed_up: false };
        }
        Ok(Err(tungstenite::Error::Http(resp))) => {
            let code = resp.status().as_u16();
            return Outcome::Disconnected {
                problem: Some(format!("The NorfBay relay refused the connection (error {code}).")),
                stayed_up: false,
            };
        }
        Ok(Err(_)) | Err(_) => {
            return Outcome::Disconnected { problem: Some("Can't reach the NorfBay relay right now.".into()), stayed_up: false };
        }
    };

    let accepted = response.headers().get(SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok());
    if accepted != Some(SUBPROTOCOL) {
        return Outcome::Disconnected { problem: Some("The NorfBay relay answered with an unknown protocol.".into()), stayed_up: false };
    }

    let (mut ws_tx, mut ws_rx) = socket.split();
    let host_name = computer_name();
    let hello = json!({
        "t": "hello",
        "host": link_crypto::id_of(identity.public()),
        "name": host_name,
    });
    if push(&mut ws_tx, Message::Text(hello.to_string().into())).await.is_err() {
        return Outcome::Disconnected { problem: Some("The connection to the NorfBay relay closed.".into()), stayed_up: false };
    }

    let changed = lock(&account.live).set_status(LinkState::Online, None);
    if changed {
        account.notify_changed();
    }

    let connected_at = Instant::now();
    let mut last_heard = Instant::now();
    let mut sessions: HashMap<[u8; SESSION], Session> = HashMap::new();
    let (relay_out_tx, mut relay_out_rx) = mpsc::channel::<([u8; SESSION], Vec<u8>)>(256);

    let mut ping_tick = tokio::time::interval(account.timing.ping_every);
    ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_tick.tick().await;

    let housekeep_step =
        account.timing.handshake_limit.min(account.timing.waiting_limit).min(Duration::from_secs(1)).max(Duration::from_millis(50));
    let mut housekeep_tick = tokio::time::interval(housekeep_step);
    housekeep_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    housekeep_tick.tick().await;

    let mut outcome = Outcome::Disconnected { problem: None, stayed_up: false };

    loop {
        tokio::select! {
            biased;
            _ = sync.changed() => {
                // Signed out, turned off or signed in again: this connection was for what was before.
                let _ = push(&mut ws_tx, Message::Close(None)).await;
                outcome = Outcome::Stopped;
                break;
            }
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    let _ = push(&mut ws_tx, Message::Close(None)).await;
                    outcome = Outcome::Stopped;
                    break;
                }
            }
            Some(cmd) = cmds.recv() => {
                match cmd {
                    Command::Allow { session: sid, device_id } => {
                        if promote_waiting(account, client, &mut ws_tx, &mut sessions, &relay_out_tx, sid, &device_id).await.is_err() {
                            break;
                        }
                    }
                    Command::CloseDevice(device_id) => {
                        let matching: Vec<[u8; SESSION]> = sessions
                            .iter()
                            .filter(|(_, s)| s.device_id() == Some(device_id.as_str()))
                            .map(|(sid, _)| *sid)
                            .collect();
                        for sid in matching {
                            drop_session(&mut sessions, account, sid);
                            if send_close(&mut ws_tx, sid).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            _ = ping_tick.tick() => {
                if push(&mut ws_tx, Message::Text("ping".into())).await.is_err() {
                    outcome = Outcome::Disconnected { problem: None, stayed_up: connected_at.elapsed() >= STAYED_UP };
                    break;
                }
            }
            _ = housekeep_tick.tick() => {
                if last_heard.elapsed() >= account.timing.dead_after {
                    outcome = Outcome::Disconnected { problem: None, stayed_up: connected_at.elapsed() >= STAYED_UP };
                    break;
                }
                let expired: Vec<[u8; SESSION]> = sessions
                    .iter()
                    .filter(|(_, s)| match &s.phase {
                        Phase::AwaitingCommit | Phase::AwaitingReveal(_) => s.opened_at.elapsed() >= account.timing.handshake_limit,
                        Phase::Waiting { since, .. } => since.elapsed() >= account.timing.waiting_limit,
                        Phase::Allowed { .. } => false,
                    })
                    .map(|(sid, _)| *sid)
                    .collect();
                for sid in expired {
                    drop_session(&mut sessions, account, sid);
                    if send_close(&mut ws_tx, sid).await.is_err() {
                        break;
                    }
                }
                let pruned = lock(&account.live).prune_waiting(account.timing.waiting_limit);
                if !pruned.is_empty() {
                    account.notify_changed();
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(msg)) => {
                        last_heard = Instant::now();
                        match msg {
                            Message::Text(text) => {
                                let text = text.as_str();
                                if text == "pong" {
                                    continue;
                                }
                                if text == "ping" {
                                    if push(&mut ws_tx, Message::Text("pong".into())).await.is_err() {
                                        break;
                                    }
                                    continue;
                                }
                                let Ok(val) = serde_json::from_str::<Value>(text) else { continue };
                                match val["t"].as_str() {
                                    Some("open") => {
                                        let Some(hex_id) = val["session"].as_str() else { continue };
                                        let Some(sid) = parse_session_id(hex_id) else { continue };
                                        if sessions.contains_key(&sid) || sessions.len() >= account.timing.max_sessions {
                                            let _ = send_close(&mut ws_tx, sid).await;
                                            continue;
                                        }
                                        sessions.insert(sid, Session { opened_at: Instant::now(), phase: Phase::AwaitingCommit });
                                    }
                                    Some("close") => {
                                        let Some(hex_id) = val["session"].as_str() else { continue };
                                        let Some(sid) = parse_session_id(hex_id) else { continue };
                                        drop_session(&mut sessions, account, sid);
                                    }
                                    Some("error") => {
                                        let code = val["code"].as_str().unwrap_or("unknown");
                                        tracing::warn!("NorfBay relay reported error: {code}");
                                    }
                                    _ => {}
                                }
                            }
                            Message::Binary(data) => {
                                if data.len() < SESSION {
                                    continue;
                                }
                                let sid: [u8; SESSION] = data[..SESSION].try_into().expect("16 bytes");
                                if data.len() > MAX_RELAY_MESSAGE {
                                    drop_session(&mut sessions, account, sid);
                                    let _ = send_close(&mut ws_tx, sid).await;
                                    continue;
                                }
                                let payload = &data[SESSION..];
                                let keep = handle_binary(
                                    account,
                                    client,
                                    &identity,
                                    &host_name,
                                    &mut ws_tx,
                                    &mut sessions,
                                    &relay_out_tx,
                                    sid,
                                    payload,
                                ).await;
                                let close = match keep {
                                    Ok(Next::Keep) => false,
                                    Ok(Next::Close) => true,
                                    // `take` may wait for room among the outgoing messages, which only this loop empties.
                                    Ok(Next::Take(tunnel, kind, stream, body)) => {
                                        let mut take = std::pin::pin!(tunnel.take(kind, stream, body));
                                        let taken = loop {
                                            tokio::select! {
                                                taken = &mut take => break Some(taken),
                                                Some((to, plain)) = relay_out_rx.recv() => {
                                                    if forward(&mut ws_tx, account, &mut sessions, to, plain).await.is_err() {
                                                        break None;
                                                    }
                                                }
                                            }
                                        };
                                        let Some(taken) = taken else { break };
                                        taken.is_err()
                                    }
                                    Err(()) => break,
                                };
                                if close {
                                    drop_session(&mut sessions, account, sid);
                                    if send_close(&mut ws_tx, sid).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            Message::Ping(data) => {
                                if push(&mut ws_tx, Message::Pong(data)).await.is_err() {
                                    break;
                                }
                            }
                            Message::Pong(_) | Message::Frame(_) => {}
                            Message::Close(frame) => {
                                let code = frame.as_ref().map(|f| u16::from(f.code));
                                let stayed_up = connected_at.elapsed() >= STAYED_UP;
                                outcome = match code {
                                    Some(4401) => Outcome::RefreshToken { stayed_up },
                                    Some(4409) => Outcome::Disconnected {
                                        problem: Some("Another NB Code connected with this computer's key.".into()),
                                        stayed_up,
                                    },
                                    Some(4429) => Outcome::Disconnected {
                                        problem: Some("Too many computers are linked to this NorfBay account.".into()),
                                        stayed_up,
                                    },
                                    Some(4403) => Outcome::Disconnected {
                                        problem: Some("The NorfBay relay refused this connection.".into()),
                                        stayed_up,
                                    },
                                    Some(4400 | 4408) => Outcome::Disconnected {
                                        problem: Some("The NorfBay relay closed the connection.".into()),
                                        stayed_up,
                                    },
                                    _ => Outcome::Disconnected { problem: None, stayed_up },
                                };
                                return finish_connection(&mut sessions, account, outcome);
                            }
                        }
                    }
                    Some(Err(_)) | None => {
                        outcome = Outcome::Disconnected { problem: None, stayed_up: connected_at.elapsed() >= STAYED_UP };
                        break;
                    }
                }
            }
            Some((sid, plain)) = relay_out_rx.recv() => {
                if forward(&mut ws_tx, account, &mut sessions, sid, plain).await.is_err() {
                    break;
                }
            }
        }
    }

    finish_connection(&mut sessions, account, outcome)
}

fn finish_connection(sessions: &mut HashMap<[u8; SESSION], Session>, account: &Account, outcome: Outcome) -> Outcome {
    sessions.clear();
    let changed = lock(&account.live).clear_sessions();
    if changed {
        account.notify_changed();
    }
    outcome
}

type WsSink =
    futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, Message>;

/// Sends to the relay, and gives up on a connection that takes nothing.
async fn push(ws_tx: &mut WsSink, message: Message) -> Result<(), ()> {
    match tokio::time::timeout(SEND_LIMIT, ws_tx.send(message)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

/// Passes on what a session has to say to its device. `Err` when the relay connection is gone.
async fn forward(
    ws_tx: &mut WsSink,
    account: &Account,
    sessions: &mut HashMap<[u8; SESSION], Session>,
    sid: [u8; SESSION],
    plain: Vec<u8>,
) -> Result<(), ()> {
    // A session that already closed gets nothing more.
    let Some(Session { phase: Phase::Allowed { seal, .. }, .. }) = sessions.get_mut(&sid) else { return Ok(()) };
    if !seal_and_send(ws_tx, sid, seal, &plain).await? {
        drop_session(sessions, account, sid);
        send_close(ws_tx, sid).await?;
    }
    Ok(())
}

async fn send_close(ws_tx: &mut WsSink, sid: [u8; SESSION]) -> Result<(), ()> {
    let msg = json!({ "t": "close", "session": hex::encode(sid) }).to_string();
    push(ws_tx, Message::Text(msg.into())).await
}

/// Seals and sends one encrypted frame. `Ok(false)` means the frame exceeded the relay's 128 KiB limit.
async fn seal_and_send(ws_tx: &mut WsSink, sid: [u8; SESSION], seal: &mut Cipher, plain: &[u8]) -> Result<bool, ()> {
    let Ok(sealed) = seal.seal(&sid, plain) else { return Ok(false) };
    if sealed.len() > MAX_RELAY_MESSAGE {
        return Ok(false);
    }
    push(ws_tx, Message::Binary(sealed.into())).await?;
    Ok(true)
}

fn drop_session(sessions: &mut HashMap<[u8; SESSION], Session>, account: &Account, sid: [u8; SESSION]) {
    let Some(session) = sessions.remove(&sid) else { return };
    let changed = {
        let mut live = lock(&account.live);
        match session.phase {
            Phase::Waiting { .. } => {
                let before = live.waiting.len();
                live.waiting.retain(|w| w.session != sid);
                live.waiting.len() != before
            }
            Phase::Allowed { ref device_id, .. } => {
                let removed = live.online.get_mut(device_id).is_some_and(|set| set.remove(&sid));
                if live.online.get(device_id).is_some_and(HashSet::is_empty) {
                    live.online.remove(device_id);
                }
                removed
            }
            Phase::AwaitingCommit | Phase::AwaitingReveal(_) => false,
        }
    };
    if changed {
        account.notify_changed();
    }
}

fn make_tunnel(
    account: &Account,
    client: &reqwest::Client,
    device_id: &str,
    sid: [u8; SESSION],
    relay_out_tx: &mpsc::Sender<([u8; SESSION], Vec<u8>)>,
) -> Option<(Arc<Tunnel>, AbortHandle)> {
    let linked = header_for(device_id)?;
    let server = Server { address: account.server_address(), linked, client: client.clone() };
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
    let tunnel = Tunnel::new(Out(out_tx), server);
    let relay_out_tx = relay_out_tx.clone();
    let pump = tokio::spawn(async move {
        while let Some(plain) = out_rx.recv().await {
            if relay_out_tx.send((sid, plain)).await.is_err() {
                break;
            }
        }
    })
    .abort_handle();
    Some((tunnel, pump))
}

async fn promote_waiting(
    account: &Account,
    client: &reqwest::Client,
    ws_tx: &mut WsSink,
    sessions: &mut HashMap<[u8; SESSION], Session>,
    relay_out_tx: &mpsc::Sender<([u8; SESSION], Vec<u8>)>,
    sid: [u8; SESSION],
    device_id: &str,
) -> Result<(), ()> {
    let Some(session) = sessions.get_mut(&sid) else { return Ok(()) };
    let is_match = matches!(&session.phase, Phase::Waiting { device_id: cur, .. } if cur == device_id);
    if !is_match {
        return Ok(());
    }
    let Some((tunnel, pump)) = make_tunnel(account, client, device_id, sid, relay_out_tx) else {
        drop_session(sessions, account, sid);
        return send_close(ws_tx, sid).await;
    };
    let prev = std::mem::replace(&mut session.phase, Phase::AwaitingCommit);
    let Phase::Waiting { device_id, mut seal, open, .. } = prev else { unreachable!() };
    let state_frame = frame(CONTROL, 0, br#"{"t":"state","allowed":true}"#);
    match seal_and_send(ws_tx, sid, &mut seal, &state_frame).await {
        Ok(true) => {
            session.phase = Phase::Allowed { device_id: device_id.clone(), seal, open, tunnel, pump };
            let inserted = lock(&account.live).online.entry(device_id).or_default().insert(sid);
            if inserted {
                account.notify_changed();
            }
            Ok(())
        }
        Ok(false) => {
            pump.abort();
            tunnel.end();
            drop_session(sessions, account, sid);
            send_close(ws_tx, sid).await
        }
        Err(()) => {
            pump.abort();
            tunnel.end();
            Err(())
        }
    }
}

/// What became of a session after a message.
enum Next {
    Keep,
    Close,
    /// A message for its streams.
    Take(Arc<Tunnel>, u8, u32, Vec<u8>),
}

/// Processes one binary payload from the relay for `sid`. `Err(())` when the relay socket died.
async fn handle_binary(
    account: &Account,
    client: &reqwest::Client,
    identity: &Identity,
    host_name: &str,
    ws_tx: &mut WsSink,
    sessions: &mut HashMap<[u8; SESSION], Session>,
    relay_out_tx: &mpsc::Sender<([u8; SESSION], Vec<u8>)>,
    sid: [u8; SESSION],
    payload: &[u8],
) -> Result<Next, ()> {
    let Some(session) = sessions.get_mut(&sid) else {
        return Ok(Next::Keep);
    };
    match &mut session.phase {
        Phase::AwaitingCommit => {
            if payload.first() != Some(&COMMIT) || payload.len() != 1 + 32 {
                return Ok(Next::Close);
            }
            // Count unknown handshake starts when sending message 2; known keys are refunded after message 3.
            // The count outlives the connection, so connecting again doesn't start it over.
            let full = {
                let mut unknown_starts = lock(&account.unknown_starts);
                while unknown_starts.front().is_some_and(|(at, _)| at.elapsed() >= account.timing.unknown_window) {
                    unknown_starts.pop_front();
                }
                unknown_starts.len() >= account.timing.max_unknown_per_min
            };
            if full {
                return Ok(Next::Close);
            }
            let Ok(offer) = Offer::new(sid, &payload[1..]) else {
                return Ok(Next::Close);
            };
            let msg2 = [&sid[..], &offer.message(identity.public())].concat();
            push(ws_tx, Message::Binary(msg2.into())).await?;
            lock(&account.unknown_starts).push_back((Instant::now(), sid));
            session.phase = Phase::AwaitingReveal(offer);
            Ok(Next::Keep)
        }
        Phase::AwaitingReveal(_) => {
            if payload.first() != Some(&REVEAL) {
                return Ok(Next::Close);
            }
            let prev = std::mem::replace(&mut session.phase, Phase::AwaitingCommit);
            let Phase::AwaitingReveal(offer) = prev else { unreachable!() };
            let Ok((confirm, mut agreed)) = offer.accept(identity, &payload[1..]) else {
                return Ok(Next::Close);
            };
            if agreed.guest.len() != KEY {
                return Ok(Next::Close);
            }
            let device_id = link_crypto::id_of(&agreed.guest);
            let allowed = account.is_allowed_device(&device_id, &agreed.guest);
            if allowed.is_some() {
                // Known allowed device does not consume the unknown-device handshake rate limit.
                lock(&account.unknown_starts).retain(|(_, id)| *id != sid);
                let Some((tunnel, pump)) = make_tunnel(account, client, &device_id, sid, relay_out_tx) else {
                    return Ok(Next::Close);
                };
                let msg4 = [&sid[..], &confirm].concat();
                push(ws_tx, Message::Binary(msg4.into())).await?;
                let state_msg = json!({ "t": "state", "allowed": true, "name": host_name }).to_string();
                let state_frame = frame(CONTROL, 0, state_msg.as_bytes());
                if !seal_and_send(ws_tx, sid, &mut agreed.seal, &state_frame).await? {
                    pump.abort();
                    tunnel.end();
                    return Ok(Next::Close);
                }
                session.phase = Phase::Allowed { device_id: device_id.clone(), seal: agreed.seal, open: agreed.open, tunnel, pump };
                lock(&account.live).online.entry(device_id).or_default().insert(sid);
                account.notify_changed();
                return Ok(Next::Keep);
            }

            // Unknown device: enforce the waiting cap before completing message 4.
            let replaced = {
                let mut live = lock(&account.live);
                live.prune_waiting(account.timing.waiting_limit);
                let existing = live.waiting.iter().position(|w| w.id == device_id);
                if let Some(idx) = existing {
                    Some(live.waiting.remove(idx).session)
                } else if live.waiting.len() >= account.timing.max_waiting {
                    return Ok(Next::Close);
                } else {
                    None
                }
            };
            if let Some(old_sid) = replaced {
                drop_session(sessions, account, old_sid);
                send_close(ws_tx, old_sid).await?;
            }
            let msg4 = [&sid[..], &confirm].concat();
            push(ws_tx, Message::Binary(msg4.into())).await?;
            let state_msg = json!({ "t": "state", "allowed": false, "name": host_name }).to_string();
            let state_frame = frame(CONTROL, 0, state_msg.as_bytes());
            if !seal_and_send(ws_tx, sid, &mut agreed.seal, &state_frame).await? {
                return Ok(Next::Close);
            }
            let since = Instant::now();
            lock(&account.live).waiting.push(Waiting {
                id: device_id.clone(),
                name: UNNAMED.into(),
                code: agreed.code,
                asked_at: Utc::now(),
                key: agreed.guest,
                session: sid,
                since,
            });
            if let Some(session) = sessions.get_mut(&sid) {
                session.phase = Phase::Waiting { device_id, seal: agreed.seal, open: agreed.open, since };
            }
            account.notify_changed();
            Ok(Next::Keep)
        }
        Phase::Waiting { seal, open, .. } => {
            let Ok(plain) = open.open(payload) else {
                return Ok(Next::Close);
            };
            if plain.len() < 5 {
                return Ok(Next::Close);
            }
            let kind = plain[0];
            let stream_id = u32::from_be_bytes(plain[1..5].try_into().expect("4 bytes"));
            let body = &plain[5..];
            if kind == CONTROL && stream_id == 0 {
                if let Ok(val) = serde_json::from_slice::<Value>(body)
                    && val["t"] == "about"
                    && let Some(name) = val["name"].as_str().and_then(tidy_name)
                {
                    let mut changed = false;
                    {
                        let mut live = lock(&account.live);
                        if let Some(entry) = live.waiting.iter_mut().find(|w| w.session == sid)
                            && entry.name == UNNAMED
                            && name != UNNAMED
                        {
                            entry.name = name;
                            changed = true;
                        }
                    }
                    if changed {
                        account.notify_changed();
                    }
                }
                return Ok(Next::Keep);
            }
            // While not allowed, everything else from the guest is refused with CANCEL.
            let cancel = frame(CANCEL, stream_id, br#"{"why":"Allow this device on the computer first."}"#);
            Ok(if seal_and_send(ws_tx, sid, seal, &cancel).await? { Next::Keep } else { Next::Close })
        }
        Phase::Allowed { device_id, open, tunnel, .. } => {
            let Ok(plain) = open.open(payload) else {
                return Ok(Next::Close);
            };
            if plain.len() < 5 {
                return Ok(Next::Close);
            }
            let kind = plain[0];
            let stream_id = u32::from_be_bytes(plain[1..5].try_into().expect("4 bytes"));
            let body = plain[5..].to_vec();
            if kind == CONTROL && stream_id == 0 {
                if let Ok(val) = serde_json::from_slice::<Value>(body.as_slice())
                    && val["t"] == "about"
                    && let Some(name) = val["name"].as_str().and_then(tidy_name)
                {
                    account.rename_device(device_id, &name);
                }
                return Ok(Next::Keep);
            }
            let tunnel = tunnel.clone();
            Ok(Next::Take(tunnel, kind, stream_id, body))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_header_verifies_only_this_process_secret() {
        let valid = header_for("dev_123").unwrap();
        assert_eq!(verify_header(valid.to_str().unwrap()).as_deref(), Some("dev_123"));
        assert_eq!(verify_header("wrong dev_123"), None);
        assert_eq!(verify_header(""), None);
        assert_eq!(verify_header("onlysecret"), None);
        assert_eq!(verify_header(&format!("{} ", *LOOPBACK_PASS)), None);
        assert_eq!(verify_header(&format!("{} a b", *LOOPBACK_PASS)), None);
        assert!(header_for("").is_none());
        assert!(header_for("bad space").is_none());
    }

    #[test]
    fn override_urls_only_count_for_this_computer() {
        assert_eq!(local_override_url("ws://127.0.0.1:8787/", &["ws", "wss"]).as_deref(), Some("ws://127.0.0.1:8787"));
        assert_eq!(local_override_url("http://localhost:9000", &["http", "https"]).as_deref(), Some("http://localhost:9000"));
        for bad in [
            "wss://evil.example",
            "https://evil.example",
            "ws://127.0.0.1.evil.example:8787",
            "http://localhost.evil.example:9000",
            "http://user:pass@127.0.0.1:9000",
            "http://127.0.0.1:8787",
            "ftp://127.0.0.1:9000",
            "",
        ] {
            let schemes: &[&str] = if bad.starts_with("http") { &["ws", "wss"] } else { &["http", "https", "ws", "wss"] };
            assert_eq!(local_override_url(bad, schemes), None, "{bad}");
        }
    }

    #[test]
    fn backoff_grows_and_never_exceeds_limit() {
        let timing = Timing::default();
        for attempt in 0..12 {
            let d = backoff_delay(attempt, &timing);
            assert!(d <= timing.max_backoff, "attempt {attempt}: {d:?}");
            assert!(d >= Duration::from_millis(10));
        }
    }

    #[test]
    fn tidy_name_strips_controls_and_caps_at_60_chars() {
        assert_eq!(tidy_name("  iPhone,\n Safari\t "), Some("iPhone, Safari".into()));
        assert_eq!(tidy_name("   \n\r "), None);
        assert_eq!(tidy_name(&"a".repeat(80)).unwrap().len(), 60);
    }
}
