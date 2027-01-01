//! Lets one website, by default the hosted NB Code page, use this computer after it is paired.
//!
//! `nbd` can run commands, so whoever controls a paired website's JavaScript controls this
//! computer. Everything here comes on top of `access::guard` and replaces none of it:
//! - web access is off until someone turns it on at this computer,
//! - one exact HTTPS origin is accepted,
//! - each request carries a pairing token made at this computer. Only its SHA-256 is stored, it
//!   covers named scopes, it expires, and it can be revoked,
//! - browsers can't put headers on a WebSocket, so those use a ticket that works once, for one
//!   path, for a minute,
//! - requests from a website can't manage pairing, run commands with Keychain secrets or change
//!   hooks.
//!
//! These limits stop a website's requests, not its terminal: a shell runs as the owner and can do
//! anything the owner can. Ending a pairing closes its connections and terminals, but can't undo
//! what was run in them.
//!
//! Tokens and tickets are never logged; log lines name a token by its id.

use crate::access::Caller;
use crate::account::LinkedDevice;
use crate::devices::AllowedDevice;
use anyhow::{Context, Result, bail};
use axum::Json;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use futures::StreamExt;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Write;
use std::net::IpAddr;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use subtle::{Choice, ConstantTimeEq};
use tokio::sync::watch;

const DEFAULT_ORIGIN: &str = "https://code.norfbay.ai";
const TOKEN_PREFIX: &str = "nb_pair_";
const TICKET_PREFIX: &str = "nb_wst_";
pub const DEFAULT_TOKEN_DAYS: i64 = 30;
const MAX_TOKEN_DAYS: i64 = 90;
const MAX_TOKENS: usize = 20;
const MAX_LABEL_CHARS: usize = 80;
/// `last_used_at` is written at most this often, so a busy page doesn't rewrite the file.
const LAST_USED_STEP: TimeDelta = TimeDelta::minutes(5);
pub const TICKET_TTL: Duration = Duration::from_secs(60);
const MAX_TICKETS: usize = 256;

const WS_TICKET_PATH: &str = "/api/auth/ws-ticket";
const EVENTS_PATH: &str = "/api/events/ws";
const ALLOWED_METHODS: &str = "GET, POST, PUT, PATCH, DELETE";
const ALLOWED_HEADERS: &str = "Content-Type, Authorization, X-NB-Pair-Token, If-None-Match, Range";

/// What a pairing token may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scope {
    #[serde(rename = "workspace:read")]
    Read,
    /// Changes that cannot start a command.
    #[serde(rename = "workspace:write")]
    Write,
    /// Everything else a website may do. It can run commands, so it is full control.
    #[serde(rename = "threads:run")]
    Run,
}

impl Scope {
    pub const ALL: [Scope; 3] = [Scope::Read, Scope::Write, Scope::Run];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPairingConfig {
    pub enabled: bool,
    pub allowed_origin: String,
}

impl Default for WebPairingConfig {
    fn default() -> Self {
        Self { enabled: false, allowed_origin: DEFAULT_ORIGIN.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairToken {
    pub id: String,
    pub label: String,
    token_hash: String,
    pub scopes: Vec<Scope>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
}

impl PairToken {
    fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && now < self.expires_at
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Saved {
    config: WebPairingConfig,
    tokens: Vec<PairToken>,
}

struct TicketRecord {
    token_id: String,
    path: String,
    expires_at: Instant,
}

pub struct WebPairingStore {
    file: PathBuf,
    saved: Mutex<Saved>,
    tickets: Mutex<HashMap<[u8; 32], TicketRecord>>,
    /// Signalled on every change, so open sockets notice when their token stops working.
    changes: watch::Sender<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("web pairing lock")
}

fn random_secret(prefix: &str) -> Result<String> {
    let mut bytes = [0u8; 32];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        bail!("this computer could not produce random numbers");
    }
    Ok(format!("{prefix}{}", hex::encode(bytes)))
}

fn is_secret(raw: &str, prefix: &str) -> bool {
    raw.strip_prefix(prefix).is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn token_hash(raw: &str) -> String {
    hex::encode(Sha256::digest(raw))
}

/// Accepts exactly what a browser sends as `Origin` for a public HTTPS website.
fn check_origin(origin: &str) -> Result<()> {
    let url = reqwest::Url::parse(origin)
        .ok()
        .filter(|url| url.scheme() == "https" && !origin.contains('*') && url.origin().ascii_serialization() == origin);
    let Some(host) = url.as_ref().and_then(|url| url.host_str()) else {
        bail!("Enter one full website address that starts with https:// and has no path, such as {DEFAULT_ORIGIN}");
    };
    let is_ip = host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok();
    if is_ip || host == "localhost" || host.ends_with(".localhost") || host.ends_with(".ts.net") {
        bail!("Enter a public website. Your own computers don't need pairing");
    }
    Ok(())
}

fn read_saved(file: &Path) -> Result<Saved> {
    match std::fs::read(file) {
        Ok(raw) => {
            let saved: Saved = serde_json::from_slice(&raw).context("the file is not valid")?;
            check_origin(&saved.config.allowed_origin)?;
            Ok(saved)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
        Err(e) => Err(e.into()),
    }
}

fn write_saved(file: &Path, saved: &Saved) -> Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let draft = file.with_extension(format!("{}.tmp", nb_core::new_id("draft")));
    let written = (|| -> Result<()> {
        // A new file every time, so it never keeps the looser permissions of an old one.
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut out = options.open(&draft)?;
        out.write_all(&serde_json::to_vec_pretty(saved)?)?;
        out.sync_all()?;
        drop(out);
        Ok(std::fs::rename(&draft, file)?)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&draft);
    }
    written.context("could not save web access settings")
}

impl WebPairingStore {
    pub fn open_default() -> Arc<Self> {
        Self::open(nb_core::nb_home_dir().join("web-pairing.json"))
    }

    /// A file that can't be read leaves web access off with no tokens.
    pub fn open(file: PathBuf) -> Arc<Self> {
        let saved = read_saved(&file).unwrap_or_else(|e| {
            tracing::warn!("web access stays off, {} could not be used: {e:#}", file.display());
            Saved::default()
        });
        Arc::new(Self { file, saved: Mutex::new(saved), tickets: Mutex::new(HashMap::new()), changes: watch::Sender::new(()) })
    }

    pub fn config(&self) -> WebPairingConfig {
        lock(&self.saved).config.clone()
    }

    pub fn active_tokens(&self) -> Vec<PairToken> {
        let now = Utc::now();
        lock(&self.saved).tokens.iter().filter(|t| t.is_active(now)).cloned().collect()
    }

    /// Turns web access on or off, or changes the website. Tokens made for one website stop working
    /// when another takes its place.
    pub fn configure(&self, enabled: Option<bool>, origin: Option<&str>) -> Result<WebPairingConfig> {
        if let Some(origin) = origin {
            check_origin(origin)?;
        }
        let mut saved = lock(&self.saved);
        let mut next = saved.clone();
        next.config.enabled = enabled.unwrap_or(next.config.enabled);
        let moved = origin.filter(|origin| *origin != next.config.allowed_origin);
        if let Some(origin) = moved {
            next.config.allowed_origin = origin.into();
        }
        // Turning access on again later must not bring back pairings nobody can see meanwhile.
        if moved.is_some() || !next.config.enabled {
            let now = Utc::now();
            next.tokens.iter_mut().filter(|t| t.revoked_at.is_none()).for_each(|t| t.revoked_at = Some(now));
        }
        let config = next.config.clone();
        let written = write_saved(&self.file, &next);
        if written.is_ok() {
            *saved = next;
        } else if !config.enabled {
            // Turning it off takes effect now even when it can't be saved.
            saved.config.enabled = false;
        }
        drop(saved);
        self.changes.send_replace(());
        written.map(|()| config)
    }

    /// Makes a token and returns it with its record. This is the only time the token is readable.
    pub fn create_token(&self, label: &str, scopes: &[Scope], days: i64) -> Result<(String, PairToken)> {
        let label: String = label.trim().chars().take(MAX_LABEL_CHARS).collect();
        if label.is_empty() {
            bail!("Give this pairing a name");
        }
        if scopes.is_empty() {
            bail!("Choose at least one thing this pairing may do");
        }
        if !(1..=MAX_TOKEN_DAYS).contains(&days) {
            bail!("A pairing lasts between 1 and {MAX_TOKEN_DAYS} days");
        }
        let raw = random_secret(TOKEN_PREFIX)?;
        let now = Utc::now();
        let record = PairToken {
            id: nb_core::new_id("pair"),
            label,
            token_hash: token_hash(&raw),
            scopes: scopes.to_vec(),
            created_at: now,
            expires_at: now + TimeDelta::days(days),
            revoked_at: None,
            last_used_at: None,
        };
        let mut saved = lock(&self.saved);
        if !saved.config.enabled {
            bail!("Turn on web access first");
        }
        let mut next = saved.clone();
        next.tokens.retain(|t| t.is_active(now));
        if next.tokens.len() >= MAX_TOKENS {
            bail!("There are already {MAX_TOKENS} pairings. Remove one first");
        }
        next.tokens.push(record.clone());
        write_saved(&self.file, &next)?;
        *saved = next;
        tracing::info!("made web pairing {}", record.id);
        Ok((raw, record))
    }

    /// Returns false when there is no such active token.
    pub fn revoke_token(&self, id: &str) -> Result<bool> {
        let now = Utc::now();
        let mut saved = lock(&self.saved);
        let Some(token) = saved.tokens.iter_mut().find(|t| t.id == id && t.is_active(now)) else {
            return Ok(false);
        };
        token.revoked_at = Some(now);
        let written = write_saved(&self.file, &saved);
        drop(saved);
        self.changes.send_replace(());
        tracing::info!("revoked web pairing {id}");
        written.map(|()| true)
    }

    /// The active token with this value. Every stored hash is compared, in constant time.
    fn authenticate(&self, raw: &str, now: DateTime<Utc>) -> Option<PairToken> {
        if !is_secret(raw, TOKEN_PREFIX) {
            return None;
        }
        let hash = token_hash(raw);
        let mut saved = lock(&self.saved);
        let mut found = None;
        for (index, token) in saved.tokens.iter().enumerate() {
            let same: Choice = token.token_hash.as_bytes().ct_eq(hash.as_bytes());
            if bool::from(same) {
                found = Some(index);
            }
        }
        let token = &mut saved.tokens[found?];
        if !token.is_active(now) {
            return None;
        }
        let stale = token.last_used_at.is_none_or(|at| now - at >= LAST_USED_STEP);
        if stale {
            token.last_used_at = Some(now);
        }
        let token = token.clone();
        if stale && let Err(e) = write_saved(&self.file, &saved) {
            tracing::warn!("could not note when web pairing {} was used: {e:#}", token.id);
        }
        Some(token)
    }

    pub fn is_paired(&self, token_id: &str) -> bool {
        self.time_left(token_id).is_some()
    }

    /// How long a token keeps working, or `None` once it doesn't.
    fn time_left(&self, token_id: &str) -> Option<Duration> {
        let now = Utc::now();
        let saved = lock(&self.saved);
        let token = saved.tokens.iter().find(|t| t.id == token_id && t.is_active(now))?;
        saved.config.enabled.then(|| (token.expires_at - now).to_std().unwrap_or_default())
    }

    /// Makes a ticket that opens one WebSocket at `path` within a minute.
    pub fn issue_ws_ticket(&self, token_id: &str, path: &str) -> Result<String> {
        self.issue_ws_ticket_at(token_id, path, Instant::now())
    }

    fn issue_ws_ticket_at(&self, token_id: &str, path: &str, now: Instant) -> Result<String> {
        if !is_socket(path) {
            bail!("There is no live connection at that address");
        }
        let raw = random_secret(TICKET_PREFIX)?;
        let mut tickets = lock(&self.tickets);
        tickets.retain(|_, ticket| now < ticket.expires_at);
        if tickets.len() >= MAX_TICKETS
            && let Some(oldest) = tickets.iter().min_by_key(|(_, ticket)| ticket.expires_at).map(|(key, _)| *key)
        {
            tickets.remove(&oldest);
        }
        let record = TicketRecord { token_id: token_id.into(), path: path.into(), expires_at: now + TICKET_TTL };
        tickets.insert(Sha256::digest(&raw).into(), record);
        Ok(raw)
    }

    /// Uses up a ticket, whatever the outcome, and returns the id of the token it was made with.
    pub fn consume_ws_ticket(&self, raw: &str, path: &str) -> Result<String> {
        self.consume_ws_ticket_at(raw, path, Instant::now())
    }

    fn consume_ws_ticket_at(&self, raw: &str, path: &str, now: Instant) -> Result<String> {
        let key: [u8; 32] = Sha256::digest(raw).into();
        let Some(ticket) = lock(&self.tickets).remove(&key) else {
            bail!("this connection ticket is unknown or already used");
        };
        if now >= ticket.expires_at {
            bail!("this connection ticket has expired");
        }
        if ticket.path != path {
            bail!("this connection ticket is for another address");
        }
        Ok(ticket.token_id)
    }

    /// The `Origin` of a request from the configured website, whether or not web access is on.
    /// These requests go through [`admit`]; `access::guard` refuses every other website.
    pub fn website(&self, headers: &HeaderMap) -> Option<String> {
        let origin = headers.get(header::ORIGIN)?.to_str().ok()?;
        (origin == self.config().allowed_origin).then(|| origin.to_string())
    }
}

/// Requests only this computer may make, whoever else is signed in: they run stored commands, use Keychain
/// secrets, or decide which passwords are saved and which websites and devices get in.
pub fn computer_only(method: &Method, path: &str) -> bool {
    // The clipboard is that of whoever sits at the computer, and so is the browser that is opened there.
    path.starts_with("/api/loops/") || matches!(path, "/api/secrets/run" | "/api/fs/copy" | "/api/key/open" | crate::company::CALLBACK | crate::account::CALLBACK)
        || (method != Method::GET && (path.starts_with("/api/company") || path.starts_with("/api/account")))
        || (method != Method::GET && (path.starts_with("/api/hooks") || path.starts_with("/api/sign-ins")))
        // What is on this computer's screen, and the chat over it.
        || (path.starts_with("/api/show/") && (method != Method::GET || path == "/api/show/ws"))
        // Opens this computer to Tailscale devices.
        || (method != Method::GET && path == "/api/phone/share")
        || ["/api/tailscale/web-access", "/api/tailscale/pair-tokens", "/api/tailscale/serve", "/api/devices"]
            .iter()
            .any(|managed| path.starts_with(managed))
}

/// Of those, what the owner may also do on a device that Tailscale confirms is theirs: say which passwords are saved.
/// Connecting a keychain or the browser's own passwords stays at the computer.
pub fn owner_may_elsewhere(path: &str) -> bool {
    path.starts_with("/api/sign-ins") && !path.starts_with("/api/sign-ins/keychain") && path != "/api/sign-ins/autofill"
}

/// A website gets less than the owner's other devices: nothing under `/api/tailscale/`, which
/// carries project and MCP settings between them, except the two status reads, and not the button that opens
/// this computer to those devices. The desktop app's own question stays open for a while, so it would still be
/// answered after the pairing ended.
fn closed_to_websites(method: &Method, path: &str) -> bool {
    let status = method == Method::GET && matches!(path, "/api/tailscale/status" | "/api/tailscale/discover");
    computer_only(method, path)
        || matches!(path, "/api/alerts/desktop" | "/api/phone/share")
        || path.starts_with("/api/key/")
        || (path.starts_with("/api/tailscale/") && !status)
}

fn segments(path: &str) -> Vec<&str> {
    path.split('/').skip(1).collect()
}

fn is_terminal(path: &str) -> bool {
    matches!(segments(path)[..], ["api", "projects" | "coding-agents", id, "terminal", "ws"] if !id.is_empty())
}

/// The picture of a browser page, which also takes clicks and keys.
fn is_browser_view(path: &str) -> bool {
    matches!(segments(path)[..], ["api", "browser", "sessions", id, "live"] if !id.is_empty())
}

fn is_socket(path: &str) -> bool {
    path == EVENTS_PATH || is_terminal(path) || is_browser_view(path)
}

/// Anything not listed as a plain read or a harmless change needs the strongest scope, so a new
/// route is never open to a weaker token by accident.
fn required_scope(method: &Method, path: &str) -> Scope {
    // These reach any file, signed-in browser pages, the screen, stored secrets' names, the commands and settings
    // of tools and agents, or every repository the person can see.
    const PRIVATE_READS: [&str; 11] = [
        "/api/account",
        "/api/fs/",
        "/api/browser/",
        "/api/computer/",
        "/api/secrets",
        "/api/sign-ins",
        "/api/mcp",
        "/api/pull-requests",
        "/api/integrations",
        "/api/jira",
        "/api/company/",
    ];
    if path == WS_TICKET_PATH {
        return Scope::Read;
    }
    if matches!(*method, Method::GET | Method::HEAD) {
        let private = is_terminal(path)
            || PRIVATE_READS.iter().any(|prefix| path.starts_with(prefix))
            || matches!(
                segments(path)[..],
                ["api", "projects", _, "file" | "keys"]
                    // What an agent prints while someone signs it in can hold the link for that.
                    | ["api", "coding-agents"] | ["api", "coding-agents", _, "commands" | "job"]
                    // The secret that starts an automation.
                    | ["api", "automations", _, "address"]
                    // Tickets, read with the owner's Linear and Jira accounts.
                    | ["api", "threads", _, "linear"] | ["api", "projects", _, "jira", ..]
            );
        return if private { Scope::Run } else { Scope::Read };
    }
    // The rest of `/api/nbrouter/` changes which key pays and where it is sent, so it is not a harmless change.
    match segments(path)[..] {
        ["api", "nbrouter", "vouchers", "redeem"]
        | ["api", "threads", _, "ack"]
        | ["api", "projects", _, "pin"]
        | ["api", "findings", _, "dismiss"] => Scope::Write,
        _ => Scope::Run,
    }
}

/// Attached to every request admitted from a paired website.
#[derive(Clone)]
pub struct PairedWebsite {
    pub token_id: String,
    store: Arc<WebPairingStore>,
}

impl PairedWebsite {
    /// Resolves when the pairing is revoked, expires or web access is turned off.
    pub async fn ended(&self) {
        // Timers stand still while the computer sleeps, so the clock is read again every minute.
        const RECHECK: Duration = Duration::from_secs(60);
        let mut changes = self.store.changes.subscribe();
        while let Some(left) = self.store.time_left(&self.token_id) {
            tokio::select! {
                _ = changes.changed() => {}
                () = tokio::time::sleep(left.min(RECHECK)) => {}
            }
        }
    }
}

/// Resolves when whoever has a connection open may no longer have it: a website whose pairing ended, or a device that
/// was removed. For everybody, this computer too, when a company asks for a sign-in and nobody is signed in any more.
pub async fn access_ended(guest: Guest) {
    tokio::select! {
        () = guest_ended(guest) => {}
        () = crate::company::signed_out() => {}
    }
}

/// Resolves when this website or device itself may no longer ask.
async fn guest_ended(Guest(website, device, linked): Guest) {
    let website = async {
        match website {
            Some(website) => website.ended().await,
            None => std::future::pending().await,
        }
    };
    let device = async {
        match device {
            Some(device) => device.ended().await,
            None => std::future::pending().await,
        }
    };
    let linked = async {
        match linked {
            Some(linked) => linked.ended().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = website => {}
        () = device => {}
        () = linked => {}
    }
}

/// Who asks from somewhere else.
#[derive(Clone)]
pub struct Guest(Option<PairedWebsite>, Option<AllowedDevice>, Option<LinkedDevice>);

impl Guest {
    pub fn of(request: &axum::http::Extensions) -> Self {
        Self(request.get().cloned(), request.get().cloned(), request.get().cloned())
    }
}

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Guest {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self::of(&parts.extensions))
    }
}

/// Waits for an answer, and cuts it off when whoever asked may no longer have it: one that is still to come, or a live
/// event stream. Other answers are over in a moment.
pub async fn while_allowed(guest: Guest, answer: impl Future<Output = Response>) -> Response {
    let response = tokio::select! {
        response = answer => response,
        // Not for a company's sign-in: `company::refusal` has already let through what stays open without one.
        () = guest_ended(guest.clone()) => return crate::access::refuse("this device or website may no longer use this computer"),
    };
    let live = response.headers().get(header::CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    if !live {
        return response;
    }
    let (parts, body) = response.into_parts();
    let ended = Box::pin(access_ended(guest));
    Response::from_parts(parts, Body::from_stream(body.into_data_stream().take_until(ended)))
}

#[derive(Debug, PartialEq, Eq)]
pub enum WebAdmission {
    Preflight,
    Paired {
        token_id: String,
    },
    /// `readable` lets the configured website see why, so it can ask to be paired again.
    Refused {
        status: StatusCode,
        code: &'static str,
        reason: &'static str,
        readable: bool,
    },
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim)
}

fn presented_token(headers: &HeaderMap) -> Option<&str> {
    header_str(headers, "x-nb-pair-token").or_else(|| header_str(headers, "authorization").and_then(|v| v.strip_prefix("Bearer ")))
}

/// Decides a request from another website. `access::guard` has already checked the address, the
/// Host and, for a tailnet device, that it belongs to this computer's owner. Being that owner, or
/// being on this computer, is not enough here: the website itself has to be paired.
pub fn evaluate_cross_origin_web_request(
    store: &WebPairingStore,
    caller: &Caller,
    origin: &str,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    query: Option<&str>,
) -> WebAdmission {
    let refused = |status, code, reason, readable| {
        let from = if caller.is_remote() { "another device" } else { "this computer" };
        tracing::warn!("refused website request {method} {path} from a browser on {from}: {reason}");
        WebAdmission::Refused { status, code, reason, readable }
    };
    let config = store.config();
    if !config.enabled {
        return refused(StatusCode::FORBIDDEN, "web_access_off", "web access is off on this computer", false);
    }
    if origin != config.allowed_origin {
        return refused(StatusCode::FORBIDDEN, "origin_not_allowed", "this website is not allowed", false);
    }
    let asked = header_str(headers, "access-control-request-method").filter(|_| method == Method::OPTIONS);
    let intended = asked.and_then(|m| m.parse::<Method>().ok()).unwrap_or_else(|| method.clone());
    if closed_to_websites(&intended, path) {
        let reason = "this can only be done on the computer itself";
        return refused(StatusCode::FORBIDDEN, "computer_only", reason, true);
    }
    if asked.is_some() {
        return WebAdmission::Preflight;
    }

    let unpaired = || refused(StatusCode::UNAUTHORIZED, "pairing_required", "this website is not paired", true);
    let upgrade = header_str(headers, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let token = if upgrade || is_socket(path) {
        let ticket = query.unwrap_or_default().split('&').find_map(|pair| pair.strip_prefix("ticket="));
        let Some(Ok(token_id)) = ticket.map(|raw| store.consume_ws_ticket(raw, path)) else {
            return unpaired();
        };
        store.active_tokens().into_iter().find(|t| t.id == token_id)
    } else {
        presented_token(headers).and_then(|raw| store.authenticate(raw, Utc::now()))
    };
    let Some(token) = token else {
        return unpaired();
    };
    if !token.scopes.contains(&required_scope(method, path)) {
        return refused(StatusCode::FORBIDDEN, "scope_missing", "this pairing does not allow that", true);
    }
    WebAdmission::Paired { token_id: token.id }
}

fn add_cors(headers: &mut HeaderMap, origin: &str) {
    if let Ok(origin) = HeaderValue::from_str(origin) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
        headers.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("ETag, Content-Range, Accept-Ranges"));
    }
}

/// The last step of `access::guard` for a request from [`WebPairingStore::website`].
/// `device` says whether the device that the browser is on may use this computer, `None` for this computer itself.
/// A pairing that someone took to a device that was removed, or never allowed, is not enough. `Err` is for a website that
/// was not let in.
pub async fn admit(
    store: Arc<WebPairingStore>,
    caller: &Caller,
    origin: &str,
    device: impl Future<Output = Result<Option<AllowedDevice>, Response>>,
    mut req: Request,
    next: Next,
) -> Result<Response, Response> {
    let (uri, headers) = (req.uri(), req.headers());
    let admission = evaluate_cross_origin_web_request(&store, caller, origin, req.method(), uri.path(), headers, uri.query());
    let (mut answer, readable) = match admission {
        WebAdmission::Preflight => {
            let allow = [(header::ACCESS_CONTROL_ALLOW_METHODS, ALLOWED_METHODS), (header::ACCESS_CONTROL_ALLOW_HEADERS, ALLOWED_HEADERS)];
            (Ok((StatusCode::NO_CONTENT, allow).into_response()), true)
        }
        WebAdmission::Refused { status, code, reason, readable } => {
            let error = format!("NB Code refused this request: {reason}");
            (Err((status, Json(json!({ "ok": false, "code": code, "error": error }))).into_response()), readable)
        }
        WebAdmission::Paired { token_id } => match device.await {
            Err(refused) => (Err(refused), true),
            Ok(device) => {
                let website = PairedWebsite { token_id, store };
                req.extensions_mut().insert(Caller::Website);
                req.extensions_mut().insert(website.clone());
                if let Some(device) = &device {
                    req.extensions_mut().insert(device.clone());
                }
                (Ok(crate::access::run(req, next).await), true)
            }
        },
    };
    if readable {
        let (Ok(response) | Err(response)) = &mut answer;
        add_cors(response.headers_mut(), origin);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::any;
    use tower::ServiceExt;

    const EVIL: &str = "https://evil.example";
    const THREADS: &str = "/api/threads/t1/send";

    struct Fixture {
        store: Arc<WebPairingStore>,
        file: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.file.parent().unwrap());
        }
    }

    fn fixture() -> Fixture {
        let file = std::env::temp_dir().join(nb_core::new_id("web-pairing-test")).join("web-pairing.json");
        Fixture { store: WebPairingStore::open(file.clone()), file }
    }

    fn enabled() -> Fixture {
        let fixture = fixture();
        fixture.store.configure(Some(true), None).unwrap();
        fixture
    }

    fn paired(fixture: &Fixture, scopes: &[Scope]) -> (String, String) {
        let (raw, record) = fixture.store.create_token("Laptop", scopes, DEFAULT_TOKEN_DAYS).unwrap();
        (raw, record.id)
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        pairs.iter().map(|(k, v)| (k.parse().unwrap(), v.parse().unwrap())).collect()
    }

    fn ask(store: &WebPairingStore, origin: &str, method: Method, path: &str, sent: &[(&'static str, &str)]) -> WebAdmission {
        let (path, query) = path.split_once('?').map_or((path, None), |(path, query)| (path, Some(query)));
        evaluate_cross_origin_web_request(store, &Caller::Local, origin, &method, path, &headers(sent), query)
    }

    fn with_token(store: &WebPairingStore, method: Method, path: &str, token: &str) -> WebAdmission {
        ask(store, DEFAULT_ORIGIN, method, path, &[("x-nb-pair-token", token)])
    }

    fn code(admission: WebAdmission) -> &'static str {
        match admission {
            WebAdmission::Refused { code, .. } => code,
            WebAdmission::Paired { .. } => "paired",
            WebAdmission::Preflight => "preflight",
        }
    }

    fn expire(store: &WebPairingStore, id: &str) {
        let mut saved = lock(&store.saved);
        saved.tokens.iter_mut().find(|t| t.id == id).unwrap().expires_at = Utc::now() - TimeDelta::seconds(1);
    }

    #[test]
    fn web_access_starts_off_and_off_beats_a_valid_token() {
        let f = fixture();
        assert_eq!(f.store.config(), WebPairingConfig { enabled: false, allowed_origin: DEFAULT_ORIGIN.into() });
        assert!(f.store.create_token("Laptop", &Scope::ALL, 30).is_err());

        f.store.configure(Some(true), None).unwrap();
        let (token, _) = paired(&f, &Scope::ALL);
        assert_eq!(code(with_token(&f.store, Method::GET, "/api/projects", &token)), "paired");
        f.store.configure(Some(false), None).unwrap();
        assert_eq!(code(with_token(&f.store, Method::GET, "/api/projects", &token)), "web_access_off");
        assert_eq!(
            code(ask(&f.store, DEFAULT_ORIGIN, Method::OPTIONS, THREADS, &[("access-control-request-method", "POST")])),
            "web_access_off"
        );
    }

    #[test]
    fn only_the_exact_origin_is_accepted_even_with_a_valid_token() {
        let f = enabled();
        let (token, _) = paired(&f, &Scope::ALL);
        for origin in [
            EVIL,
            "null",
            "",
            "http://code.norfbay.ai",
            "https://code.norfbay.ai.evil.example",
            "https://evil-code.norfbay.ai",
            "https://x.code.norfbay.ai",
            "https://code.norfbay.ai:8443",
            "https://code.norfbay.ai/",
            "https://CODE.norfbay.ai",
        ] {
            let sent = [("x-nb-pair-token", token.as_str())];
            assert_eq!(code(ask(&f.store, origin, Method::GET, "/api/projects", &sent)), "origin_not_allowed", "{origin}");
            assert_eq!(f.store.website(&headers(&[("origin", origin)])), None, "{origin}");
        }
        assert_eq!(f.store.website(&headers(&[("origin", DEFAULT_ORIGIN)])).as_deref(), Some(DEFAULT_ORIGIN));
    }

    #[test]
    fn only_one_public_https_website_can_be_configured() {
        let f = fixture();
        for origin in [
            "*",
            "https://*",
            "https://*.norfbay.ai",
            "http://code.norfbay.ai",
            "https://code.norfbay.ai/",
            "https://code.norfbay.ai/app",
            "https://user@code.norfbay.ai",
            "https://code.norfbay.ai, https://evil.example",
            "https://localhost",
            "https://127.0.0.1",
            "https://[::1]",
            "https://mac.tail1.ts.net",
            "null",
            "",
        ] {
            assert!(f.store.configure(Some(true), Some(origin)).is_err(), "{origin}");
        }
        assert!(!f.store.config().enabled, "a refused website must not turn web access on");
        assert_eq!(f.store.configure(None, Some("https://nb.example:8443")).unwrap().allowed_origin, "https://nb.example:8443");
    }

    #[test]
    fn being_the_owner_or_on_this_computer_does_not_replace_pairing() {
        let f = enabled();
        let owner = Caller::Tailnet { login: "owner@example.com".into(), address: "100.64.0.9".into() };
        for caller in [Caller::Local, owner] {
            let none = HeaderMap::new();
            let admission =
                evaluate_cross_origin_web_request(&f.store, &caller, DEFAULT_ORIGIN, &Method::GET, "/api/projects", &none, None);
            assert_eq!(code(admission), "pairing_required");
        }
    }

    #[test]
    fn forged_expired_and_revoked_tokens_are_refused() {
        let f = enabled();
        let (token, id) = paired(&f, &Scope::ALL);
        let hash = token_hash(&token);
        let guess = format!("{TOKEN_PREFIX}{}", "0".repeat(64));
        let upper = format!("{TOKEN_PREFIX}{}", token[TOKEN_PREFIX.len()..].to_uppercase());
        for forged in ["", "x", TOKEN_PREFIX, &guess, &upper, &hash, &format!("{TOKEN_PREFIX}{hash}"), &token[..70], &id] {
            assert_eq!(code(with_token(&f.store, Method::GET, "/api/projects", forged)), "pairing_required", "{forged}");
        }
        let in_url = format!("/api/projects?token={token}&ticket={token}");
        assert_eq!(code(ask(&f.store, DEFAULT_ORIGIN, Method::GET, &in_url, &[])), "pairing_required");
        let bearer = format!("Bearer {token}");
        let sent = [("authorization", bearer.as_str())];
        assert_eq!(code(ask(&f.store, DEFAULT_ORIGIN, Method::GET, "/api/projects", &sent)), "paired");

        assert!(f.store.revoke_token(&id).unwrap());
        assert!(!f.store.revoke_token(&id).unwrap());
        assert_eq!(code(with_token(&f.store, Method::GET, "/api/projects", &token)), "pairing_required");

        let (token, id) = paired(&f, &Scope::ALL);
        expire(&f.store, &id);
        assert_eq!(code(with_token(&f.store, Method::GET, "/api/projects", &token)), "pairing_required");
    }

    #[test]
    fn tokens_have_limits() {
        let f = enabled();
        for (label, scopes, days) in
            [(" ", &Scope::ALL[..], 30), ("a", &[][..], 30), ("a", &Scope::ALL[..], 0), ("a", &Scope::ALL[..], MAX_TOKEN_DAYS + 1)]
        {
            assert!(f.store.create_token(label, scopes, days).is_err(), "{label:?} {days}");
        }
        for _ in 0..MAX_TOKENS {
            paired(&f, &[Scope::Read]);
        }
        assert!(f.store.create_token("one more", &[Scope::Read], 30).is_err());
    }

    #[test]
    fn changing_the_website_revokes_its_tokens() {
        let f = enabled();
        let (token, _) = paired(&f, &Scope::ALL);
        f.store.configure(None, Some("https://other.example")).unwrap();
        assert!(f.store.active_tokens().is_empty());
        f.store.configure(None, Some(DEFAULT_ORIGIN)).unwrap();
        assert_eq!(code(with_token(&f.store, Method::GET, "/api/projects", &token)), "pairing_required");
    }

    #[test]
    fn the_file_is_private_holds_only_hashes_and_survives_a_restart() {
        let f = enabled();
        let (token, id) = paired(&f, &[Scope::Read]);
        let text = std::fs::read_to_string(&f.file).unwrap();
        assert!(!text.contains(&token) && !text.contains(&token[TOKEN_PREFIX.len()..]));
        assert!(text.contains(&token_hash(&token)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f.file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let reopened = WebPairingStore::open(f.file.clone());
        assert_eq!(with_token(&reopened, Method::GET, "/api/projects", &token), WebAdmission::Paired { token_id: id });
    }

    #[test]
    fn a_damaged_or_tampered_file_leaves_web_access_off() {
        let f = enabled();
        paired(&f, &Scope::ALL);
        let wildcard = std::fs::read_to_string(&f.file).unwrap().replace(DEFAULT_ORIGIN, "*");
        for text in [wildcard.as_str(), "{", ""] {
            std::fs::write(&f.file, text).unwrap();
            let reopened = WebPairingStore::open(f.file.clone());
            assert!(!reopened.config().enabled);
            assert!(reopened.active_tokens().is_empty());
        }
    }

    #[test]
    fn no_pairing_can_do_what_belongs_to_the_computer() {
        let f = enabled();
        let (token, _) = paired(&f, &Scope::ALL);
        for (method, path) in [
            (Method::GET, "/api/tailscale/web-access"),
            (Method::HEAD, "/api/tailscale/web-access"),
            (Method::PUT, "/api/tailscale/web-access"),
            (Method::POST, "/api/tailscale/pair-tokens"),
            (Method::DELETE, "/api/tailscale/pair-tokens/pair_1"),
            (Method::POST, "/api/tailscale/serve/enable"),
            (Method::POST, "/api/phone/share"),
            (Method::DELETE, "/api/phone/share"),
            (Method::POST, "/api/key/redeem"),
            (Method::POST, "/api/devices/link"),
            (Method::GET, "/api/tailscale/bundle"),
            (Method::GET, "/api/alerts/desktop"),
            (Method::POST, "/api/tailscale/apply"),
            (Method::PUT, "/api/tailscale/config"),
            (Method::POST, "/api/secrets/run"),
            (Method::GET, "/api/loops/p1"),
            (Method::POST, "/api/loops/p1/l1"),
            (Method::PUT, "/api/hooks"),
            (Method::POST, "/api/hooks/h1/test"),
            (Method::GET, "/api/show/ws"),
            (Method::POST, "/api/show/send"),
            (Method::POST, "/api/show/open"),
            (Method::PUT, "/api/show/settings"),
        ] {
            assert_eq!(code(with_token(&f.store, method.clone(), path, &token)), "computer_only", "{method} {path}");
            let sent = [("access-control-request-method", method.as_str())];
            assert_eq!(code(ask(&f.store, DEFAULT_ORIGIN, Method::OPTIONS, path, &sent)), "computer_only", "{method} {path}");
        }
        assert_eq!(code(with_token(&f.store, Method::GET, "/api/tailscale/discover", &token)), "paired");
    }

    #[test]
    fn a_weaker_pairing_cannot_run_things_or_reach_private_data() {
        let f = enabled();
        let (read, _) = paired(&f, &[Scope::Read]);
        let (write, _) = paired(&f, &[Scope::Read, Scope::Write]);
        let (run, _) = paired(&f, &Scope::ALL);
        let run_only = [
            (Method::POST, THREADS),
            (Method::GET, "/api/fs/raw"),
            (Method::GET, "/api/projects/p1/file"),
            (Method::GET, "/api/automations/a1/address"),
            (Method::GET, "/api/browser/sessions"),
            (Method::GET, "/api/computer/windows"),
            (Method::GET, "/api/secrets"),
            (Method::GET, "/api/projects/p/keys"),
            (Method::GET, "/api/sign-ins"),
            (Method::GET, "/api/coding-agents"),
            (Method::GET, "/api/coding-agents/opencode/job"),
            (Method::GET, "/api/mcps"),
            (Method::GET, "/api/pull-requests"),
            (Method::GET, "/api/pull-requests/files?url=https://github.com/company/secret/pull/1"),
            (Method::GET, "/api/integrations/slack"),
            (Method::GET, "/api/integrations/linear/issues?q=salary"),
            (Method::GET, "/api/threads/t1/linear"),
            (Method::GET, "/api/projects/p1/jira/issues"),
            (Method::PUT, "/api/settings"),
            (Method::PUT, "/api/projects/p1/obsidian-card"),
            (Method::PUT, "/api/nbrouter/config"),
            (Method::POST, "/api/nbrouter/accounts/import"),
            (Method::DELETE, "/api/nbrouter/key"),
            (Method::POST, "/api/some/route/added/later"),
        ];
        for (method, path) in run_only {
            assert_eq!(code(with_token(&f.store, method.clone(), path, &read)), "scope_missing", "{method} {path}");
            assert_eq!(code(with_token(&f.store, method.clone(), path, &write)), "scope_missing", "{method} {path}");
            assert_eq!(code(with_token(&f.store, method.clone(), path, &run)), "paired", "{method} {path}");
        }
        for (method, path) in [(Method::POST, "/api/nbrouter/vouchers/redeem"), (Method::POST, "/api/threads/t1/ack")] {
            assert_eq!(code(with_token(&f.store, method.clone(), path, &read)), "scope_missing");
            assert_eq!(code(with_token(&f.store, method, path, &write)), "paired");
        }
        for path in ["/api/projects", "/api/coding-agents/signed-in", "/api/coding-agents/opencode/logo"] {
            assert_eq!(code(with_token(&f.store, Method::GET, path, &read)), "paired", "{path}");
        }
    }

    #[test]
    fn a_ticket_works_once_for_one_path_within_a_minute() {
        let f = enabled();
        let start = Instant::now();
        let issue = || f.store.issue_ws_ticket_at("pair_1", EVENTS_PATH, start).unwrap();

        let ticket = issue();
        assert_eq!(f.store.consume_ws_ticket_at(&ticket, EVENTS_PATH, start).unwrap(), "pair_1");
        assert!(f.store.consume_ws_ticket_at(&ticket, EVENTS_PATH, start).is_err(), "replay");

        let ticket = issue();
        assert!(f.store.consume_ws_ticket_at(&ticket, "/api/projects/p1/terminal/ws", start).is_err(), "other path");
        assert!(f.store.consume_ws_ticket_at(&ticket, EVENTS_PATH, start).is_err(), "a wrong path uses it up");

        assert!(f.store.consume_ws_ticket_at(&issue(), EVENTS_PATH, start + TICKET_TTL).is_err(), "expired");
        assert!(f.store.consume_ws_ticket_at("nb_wst_guess", EVENTS_PATH, start).is_err());
        for path in ["/api/projects", "/api/events/ws/", "/api/events/ws?x=1", "/api/projects//terminal/ws", "", "/"] {
            assert!(f.store.issue_ws_ticket("pair_1", path).is_err(), "{path}");
        }
    }

    #[test]
    fn unused_tickets_do_not_pile_up() {
        let f = enabled();
        let start = Instant::now();
        let first = f.store.issue_ws_ticket_at("pair_1", EVENTS_PATH, start).unwrap();
        for n in 1..=MAX_TICKETS as u64 {
            f.store.issue_ws_ticket_at("pair_1", EVENTS_PATH, start + Duration::from_millis(n)).unwrap();
        }
        assert_eq!(lock(&f.store.tickets).len(), MAX_TICKETS);
        assert!(f.store.consume_ws_ticket_at(&first, EVENTS_PATH, start).is_err());
    }

    #[test]
    fn sockets_need_a_ticket_from_a_pairing_that_still_works() {
        let f = enabled();
        let (token, id) = paired(&f, &Scope::ALL);
        let upgrade = [("upgrade", "websocket"), ("x-nb-pair-token", token.as_str())];
        let open = |ticket: &str, path: &str| {
            code(ask(&f.store, DEFAULT_ORIGIN, Method::GET, &format!("{path}?cwd=%2Ftmp&ticket={ticket}"), &upgrade))
        };
        assert_eq!(code(ask(&f.store, DEFAULT_ORIGIN, Method::GET, EVENTS_PATH, &upgrade)), "pairing_required");
        assert_eq!(open(&token, EVENTS_PATH), "pairing_required", "the token itself is not a ticket");

        let ticket = f.store.issue_ws_ticket(&id, EVENTS_PATH).unwrap();
        assert_eq!(open(&ticket, EVENTS_PATH), "paired");
        assert_eq!(open(&ticket, EVENTS_PATH), "pairing_required");

        let (_, reader) = paired(&f, &[Scope::Read]);
        for terminal in ["/api/projects/p1/terminal/ws", "/api/coding-agents/opencode/terminal/ws"] {
            assert_eq!(open(&f.store.issue_ws_ticket(&reader, terminal).unwrap(), terminal), "scope_missing");
            assert_eq!(open(&f.store.issue_ws_ticket(&id, terminal).unwrap(), terminal), "paired");
        }

        let ticket = f.store.issue_ws_ticket(&id, EVENTS_PATH).unwrap();
        f.store.revoke_token(&id).unwrap();
        assert_eq!(open(&ticket, EVENTS_PATH), "pairing_required");
    }

    #[tokio::test]
    async fn open_connections_end_when_the_pairing_does() {
        let f = enabled();
        let stops: [fn(&WebPairingStore, &str); 3] = [
            |store, id| assert!(store.revoke_token(id).unwrap()),
            |store, _| {
                store.configure(Some(false), None).unwrap();
            },
            |store, _| {
                store.configure(None, Some("https://other.example")).unwrap();
            },
        ];
        for stop in stops {
            f.store.configure(Some(true), Some(DEFAULT_ORIGIN)).unwrap();
            let (_, id) = paired(&f, &Scope::ALL);
            let website = PairedWebsite { token_id: id.clone(), store: f.store.clone() };
            let socket = tokio::spawn(access_ended(Guest(Some(website.clone()), None, None)));
            let events = futures::stream::pending::<Result<Vec<u8>, std::io::Error>>();
            let live = ([(header::CONTENT_TYPE, "text/event-stream")], Body::from_stream(events)).into_response();
            let live = while_allowed(Guest(Some(website), None, None), async { live }).await;
            let stream = tokio::spawn(axum::body::to_bytes(live.into_body(), 1024));
            let own_window = tokio::spawn(access_ended(Guest(None, None, None)));
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(!socket.is_finished() && !stream.is_finished());
            stop(&f.store, &id);
            tokio::time::timeout(Duration::from_secs(20), socket).await.unwrap().unwrap();
            tokio::time::timeout(Duration::from_secs(20), stream).await.unwrap().unwrap().unwrap();
            assert!(!own_window.is_finished(), "only paired websites are cut off");
            own_window.abort();
        }
    }

    /// Sends a request through [`admit`] to a route that says which pairing it got.
    async fn send(store: &Arc<WebPairingStore>, origin: &'static str, req: axum::http::request::Builder) -> Response {
        let store = store.clone();
        let paired = |req: Request| async move { req.extensions().get::<PairedWebsite>().unwrap().token_id.clone() };
        Router::new()
            .fallback(any(paired))
            .layer(axum::middleware::from_fn(move |req: Request, next: Next| {
                let store = store.clone();
                async move { admit(store, &Caller::Local, origin, std::future::ready(Ok(None)), req, next).await }
            }))
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn only_the_configured_website_can_read_answers() {
        let f = enabled();
        let (token, _) = paired(&f, &Scope::ALL);
        let get = || Request::get("/api/projects").header("x-nb-pair-token", &token);
        let allowed = |response: &Response| response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).cloned();

        let response = send(&f.store, DEFAULT_ORIGIN, get()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(allowed(&response).unwrap(), DEFAULT_ORIGIN);
        assert_eq!(response.headers()[header::VARY], "Origin");
        assert!(!response.headers().contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS));

        let unpaired = send(&f.store, DEFAULT_ORIGIN, Request::get("/api/projects")).await;
        assert_eq!(unpaired.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(allowed(&unpaired).unwrap(), DEFAULT_ORIGIN);

        let preflight = Request::options(THREADS).header("access-control-request-method", "POST");
        let response = send(&f.store, DEFAULT_ORIGIN, preflight).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_METHODS], ALLOWED_METHODS);

        let evil = send(&f.store, EVIL, get()).await;
        assert_eq!((evil.status(), allowed(&evil)), (StatusCode::FORBIDDEN, None));
        f.store.configure(Some(false), None).unwrap();
        let off = send(&f.store, DEFAULT_ORIGIN, get()).await;
        assert_eq!((off.status(), allowed(&off)), (StatusCode::FORBIDDEN, None));
    }
}
