//! Request admission for the main daemon router.
//!
//! `nbd` can run shells, drive browsers and use Keychain secrets, so whoever reaches it needs a key:
//! - the owner's own programs and the desktop app show the one in NB Code's folder (`nb_core::access_key`). An address
//!   on this computer proves nothing: containers, sandboxed apps and forwarded ports have one too,
//! - each browser, here or on another device, shows its own (`devices`). Without one it gets only the app's own files,
//!   which are the same for everybody, and a way to ask for a key,
//! - the owner's other devices also have to be signed in to the owner's Tailscale account. `tailscale serve` says who
//!   that is, and it alone knows the path that makes this count (`way_in`),
//! - a device that comes through the NorfBay link shows nothing here. The link has checked its key, and marks its requests
//!   with a secret that only this process knows (`link::LINKED`),
//! - a paired website shows its pairing (`web_pairing`), and an automation the secret in its address (`webhooks`).
//!
//! Connections from any other address, or from another person's account on this Mac, are refused
//! whatever they show, so binding to a network interface doesn't open NB Code to the network.
//!
//! Websites open in a browser on this Mac are refused by `Origin`, `Sec-Fetch-Site` and `Host`
//! (the last one covers DNS rebinding).

use crate::account::Account;
pub(crate) mod owner;
use crate::activity::Asked;
use crate::devices::{AllowedDevice, By, Devices, Node, is_same};
use crate::socket_user::Opener;
use crate::web_pairing::{self, Guest, WebPairingStore};
use axum::Json;
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::serve::IncomingStream;
use nb_core::access_key;
use nb_core::started::Started;
use nb_providers::tools_ticket;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, OnceCell};

const TAILNET_CACHE_TTL: Duration = Duration::from_secs(300);
const OAUTH_CALLBACK_PATH: &str = "/api/mcps/oauth/callback";
/// What a page asks for without a script of ours, so its address has to say who asks.
const LINKED_PATHS: [&str; 2] = ["/api/fs/raw", "/api/fleet-harness/events"];
/// The live connections of the interface speak this. Next to it, a browser names its key.
pub const SOCKET_PROTOCOL: &str = "nb-code";
const KEY_PROTOCOL: &str = "nb-key.";

/// Any of these says that a proxy passed the request on. `tailscale serve` always sends the
/// `X-Forwarded-*` ones.
pub(crate) const PROXY_HEADERS: &[&str] = &[
    "tailscale-user-login",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-real-ip",
    "forwarded",
    "via",
    "cf-connecting-ip",
];

/// The key of this computer's own programs. `main` makes sure that there is one before anything can ask.
pub(crate) fn own_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| access_key::read_or_make().expect("NB Code needs a folder where it can keep its key"))
}

/// Asks like one of the owner's own programs.
#[cfg(test)]
pub fn own_client() -> reqwest::Client {
    let headers = HeaderMap::from_iter([(header::HeaderName::from_static(access_key::HEADER), own_key().parse().unwrap())]);
    reqwest::Client::builder().default_headers(headers).build().unwrap()
}

/// Starts every path that `tailscale serve` passes on. Only it was told, so what it says about who is asking is true.
/// Everything else on this computer can send the same headers.
pub fn way_in() -> &'static str {
    static WAY_IN: OnceLock<String> = OnceLock::new();
    WAY_IN.get_or_init(|| access_key::derived(own_key(), "tailscale serve"))
}

/// Attached to requests that `tailscale serve` passed on.
#[derive(Clone, Copy)]
struct ViaTailscale;

/// Takes the way in off the address again. It goes around the whole router, which would find nothing at such a path.
pub async fn take_way_in(mut req: Request, next: Next) -> Response {
    if let Some(uri) = without_way_in(req.uri()) {
        *req.uri_mut() = uri;
        req.extensions_mut().insert(ViaTailscale);
    }
    next.run(req).await
}

fn without_way_in(uri: &Uri) -> Option<Uri> {
    let (first, rest) = uri.path_and_query()?.as_str().strip_prefix('/')?.split_at_checked(way_in().len())?;
    let rest = match rest.chars().next() {
        Some('/') => rest.to_string(),
        None | Some('?') => format!("/{rest}"),
        Some(_) => return None,
    };
    if !is_same(first, way_in()) {
        return None;
    }
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(rest.parse().ok()?);
    Uri::from_parts(parts).ok()
}

/// What a request shows to get in.
enum Shown {
    Key(String),
    /// The address of a file, and what its reader made of it with a key.
    Link {
        address: String,
        tag: String,
    },
}

impl Shown {
    fn by(req: &Request) -> Option<Self> {
        let headers = req.headers();
        if let Some(key) = header_str(headers, access_key::HEADER) {
            return Some(Self::Key(key.into()));
        }
        let protocols = header_str(headers, header::SEC_WEBSOCKET_PROTOCOL.as_str()).unwrap_or_default();
        if let Some(key) = protocols.split(',').find_map(|protocol| protocol.trim().strip_prefix(KEY_PROTOCOL)) {
            return Some(Self::Key(key.into()));
        }
        if req.method() != Method::GET || !LINKED_PATHS.contains(&req.uri().path()) {
            return None;
        }
        let (address, tag) = req.uri().path_and_query()?.as_str().rsplit_once("k=")?;
        Some(Self::Link { address: address.strip_suffix(['?', '&'])?.into(), tag: tag.into() })
    }

    fn is(&self, key: &str) -> bool {
        match self {
            Self::Key(shown) => is_same(shown, key),
            Self::Link { address, tag } => is_same(tag, &access_key::address_tag(&access_key::for_links(key), address)),
        }
    }

    fn browser(self) -> By {
        match self {
            Self::Key(key) => By::browser(&key),
            Self::Link { address, tag } => By::Link { address, tag },
        }
    }
}

/// Attached to a request without a key. It gets the app's own files, and may ask for one.
#[derive(Clone, Copy)]
pub struct Stranger;

/// Someone signed in to their company or to NorfBay, and their browser comes back.
fn is_sign_in_return(method: &Method, path: &str) -> bool {
    method == Method::GET && matches!(path, crate::company::CALLBACK | crate::account::CALLBACK)
}

/// What is the same for everybody, or leads to a key.
fn needs_no_key(method: &Method, path: &str) -> bool {
    let reads = matches!(*method, Method::GET | Method::HEAD);
    (reads && !path.starts_with("/api/"))
        // The browser of someone who signed in somewhere comes back to the callback. What it brings has a secret in it.
        || (reads && matches!(path, "/api/health" | "/api/visual" | "/api/agent-client" | OAUTH_CALLBACK_PATH))
        || is_sign_in_return(method, path)
        || (*method == Method::POST && matches!(path, "/api/key/ask" | "/api/key/redeem" | "/api/key/open"))
}

/// The other end of a connection.
#[derive(Clone)]
pub struct Peer {
    address: IpAddr,
    /// Its port and ours.
    ports: (u16, u16),
    /// Whether it is, or may be, from another person's account on this computer, looked up at its first request.
    other_user: Arc<OnceCell<bool>>,
    /// Whom the program at the other end works for, looked up when it matters. `None` when it can't be found.
    works_for: Arc<OnceCell<Option<Vec<Started>>>>,
}

impl Peer {
    pub fn new(remote: SocketAddr, local: io::Result<SocketAddr>) -> Self {
        let ports = (remote.port(), local.map_or(0, |local| local.port()));
        Self { address: remote.ip().to_canonical(), ports, other_user: Arc::default(), works_for: Arc::default() }
    }

    /// In-process peer used when the daemon's own `/api/mcp` dispatches internal API routes directly
    /// without opening a loopback TCP socket or inspecting process tables.
    pub(crate) fn local_in_process(local: SocketAddr) -> Self {
        let peer = Self::new(SocketAddr::from(([127, 0, 0, 1], 0)), Ok(local));
        let _ = peer.other_user.set(false);
        let _ = peer.works_for.set(Some(Vec::new()));
        peer
    }

    #[cfg(test)]
    pub(crate) fn known(remote: &str) -> Self {
        let peer = Self::new(remote.parse().unwrap(), Ok(SocketAddr::from(([127, 0, 0, 1], 7337))));
        peer.other_user.set(false).unwrap();
        peer
    }

    /// The same for a program that works for these, or that is gone.
    #[cfg(test)]
    pub(crate) fn working_for(works_for: Option<Vec<Started>>) -> Self {
        // No program calls from this port.
        let peer = Self::known("127.0.0.1:1");
        works_for.into_iter().for_each(|all| peer.works_for.set(Some(all)).unwrap());
        peer
    }

    async fn is_other_user(&self) -> bool {
        let (from, to) = self.ports;
        let look_up = || async move { tokio::task::spawn_blocking(move || crate::socket_user::is_other(from, to)).await.unwrap_or(true) };
        *self.other_user.get_or_init(look_up).await
    }

    /// Everyone that the program behind this connection works for, whoever it says it is. `None` when it can't be found. With
    /// `looks_again` the next request on the same connection looks once more. Tailscale's own service is never found, so there
    /// each request would wait for the same answer.
    pub async fn works_for(&self, looks_again: bool) -> Option<&[Started]> {
        let (from, to) = self.ports;
        let look_up = move || match crate::socket_user::opener(from, to) {
            Opener::Program(pid) => Ok(Some(crate::memory_guard::works_for(pid))),
            Opener::Untold => Ok(Some(Vec::new())),
            Opener::Gone if looks_again => Err(()),
            Opener::Gone => Ok(None),
        };
        let found = self.works_for.get_or_try_init(|| async move { tokio::task::spawn_blocking(look_up).await.unwrap_or(Err(())) });
        found.await.ok()?.as_deref()
    }

    /// Where this connection reached NB Code.
    pub fn own_address(&self) -> String {
        format!("http://127.0.0.1:{}", self.ports.1)
    }
}

impl Connected<IncomingStream<'_, TcpListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self::new(*stream.remote_addr(), stream.io().local_addr())
    }
}

/// Attached to requests from a browser that agents drive.
#[derive(Clone, Copy)]
pub struct AgentBrowser;

/// Attached to requests that show the key of the owner's own programs in the header made for it. A page never has it.
#[derive(Clone, Copy)]
pub struct OwnKey;

/// What NB Code wrote in the ticket of an agent in the sandbox, which calls a tool with it.
#[derive(Clone)]
pub struct Held(pub HashMap<String, String>);

/// Whether an agent asks and not a person: through its tools, or in a browser it drives.
#[derive(Clone, Copy)]
pub struct ByAgent(pub bool);

impl<S: Send + Sync> FromRequestParts<S> for ByAgent {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let by_tool = parts.headers.contains_key(crate::nb_mcp::ASKER_HEADER);
        Ok(Self(by_tool || parts.extensions.get::<AgentBrowser>().is_some()))
    }
}

pub fn from_agent_browser(headers: &HeaderMap, own_port: &str) -> bool {
    let mark = nb_providers::AGENT_BROWSER_MARK;
    let cookie = format!("{mark}={own_port}");
    header_str(headers, mark) == Some(own_port)
        || headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).any(|c| c.trim() == cookie)
}

/// Why an agent may not do this in NB Code's own window. `may_use` is false for one that may only look.
fn agent_refusal(method: &Method, path: &str, may_use: bool) -> Option<&'static str> {
    // These connections take keys and clicks, or what a person says to their agents.
    let acts =
        path.ends_with("/terminal/ws") || path == "/api/show/ws" || (path.starts_with("/api/browser/sessions/") && path.ends_with("/live"));
    // And this one shows a secret.
    let secret = path.starts_with("/api/automations/") && path.ends_with("/address");
    // These look things up with the person's accounts elsewhere, or say who may ask for work.
    let accounts = path.starts_with("/api/integrations/")
        // Where they were on the web is their own business.
        || path.starts_with("/api/browser/places")
        || path.starts_with("/api/jira")
        || (path.starts_with("/api/threads/") && path.ends_with("/linear"))
        || (path.starts_with("/api/projects/") && path.split('/').nth(4) == Some("jira"));
    // The text of changes is only read. It is asked for with POST because the names of many files don't fit in an address.
    let reads = matches!(*method, Method::GET | Method::HEAD)
        || (*method == Method::POST && matches!(path.split('/').collect::<Vec<_>>()[..], ["", "api", "projects", _, "changes", "patches"]));
    if reads && !acts && !secret && !accounts {
        return None;
    }
    if !may_use {
        return Some(
            "the agent in this browser can look at NB Code but not change it. It can use its nb_ tools instead; people use their own window",
        );
    }
    (!agent_may_change(method, path)).then_some("only a person can do this, in their own window")
}

/// What an agent can do in NB Code's own window when it may use it like a person. Whatever is not listed stays with
/// the person: approvals and questions, an order to merge, the work of a helper, how much agents may do, sign-ins, keys, hooks, providers, updates, terminals
/// and which commands of a project may run.
fn agent_may_change(method: &Method, path: &str) -> bool {
    let parts: Vec<&str> = path.strip_prefix("/api/").unwrap_or("").split('/').collect();
    match parts[..] {
        ["threads", _, "input" | "ask" | "ack"]
        | ["threads", _, "pull-requests", "watch"]
        | ["projects", "apply-autonomy" | "import-t3"]
        | ["projects", _, "terminal" | "terminals" | "actions" | "keys", ..]
        // The Master of a project leads, and only the person chooses a mode.
        | ["projects", _, "master", ..]
        // What becomes of the work of a helper. For one that an agent called itself, it has a tool.
        | ["projects", _, "lanes", _, "merge" | "discard"]
        | ["projects", _, "git", "allow-programs"] => false,
        ["automations", _, "address"] | ["threads", _, "linear"] | ["projects", _, "jira", ..] => false,
        ["projects", _] => method != Method::DELETE,
        ["threads" | "projects" | "thoughts" | "findings" | "automations" | "profiles" | "organizer", ..] => true,
        ["browser", "sessions"] | ["computer", "observe"] | ["settings", "harness"] | ["skills", "expand"] | ["switchyard", "route"] => {
            true
        }
        ["browser", "sessions", _] => true,
        ["fs", "attachments" | "attach-paths"] => true,
        _ => false,
    }
}

/// Who sent a request, attached to every admitted request as an extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Caller {
    Local,
    Tailnet {
        login: String,
        address: String,
    },
    /// Another device that reaches this computer through the NorfBay link.
    Linked {
        device: String,
    },
    /// A website paired with this computer, whatever device its browser is on.
    Website,
}

impl Caller {
    pub fn is_remote(&self) -> bool {
        *self != Caller::Local
    }

    /// Tells one other computer from the next, and one website from the next by its `pairing`.
    pub fn computer(&self, pairing: Option<&str>) -> Option<String> {
        match self {
            Caller::Local => None,
            Caller::Tailnet { address, .. } => Some(address.clone()),
            Caller::Linked { device } => Some(device.clone()),
            Caller::Website => pairing.map(|id| format!("website {id}")),
        }
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty())
}

/// Splits `host[:port]` or `[v6]:port` into a lowercase host without brackets or port.
fn host_only(authority: &str) -> String {
    let raw = authority.trim();
    let host = if let Some(rest) = raw.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else if raw.matches(':').count() == 1 {
        raw.split(':').next().unwrap_or(raw)
    } else {
        raw
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn env_list(name: &str) -> Vec<String> {
    match std::env::var(name) {
        Ok(val) if !val.is_empty() => val.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect(),
        _ => Vec::new(),
    }
}

/// A rebinding attack needs a name the attacker's DNS answers for, and on a hostile network that can
/// be any single-label name. IP literals, `localhost` and Tailscale-controlled `ts.net` names are
/// safe; other names must be in `extra`.
fn host_allowed(authority: &str, extra: &[String]) -> bool {
    let host = host_only(authority);
    !host.is_empty()
        && (host.parse::<IpAddr>().is_ok()
            || host == "localhost"
            || host.ends_with(".localhost")
            || host.ends_with(".ts.net")
            || extra.contains(&host))
}

fn origin_allowed(origin: &str, authority: &str, extra: &[String]) -> bool {
    let origin = origin.to_ascii_lowercase();
    extra.contains(&origin)
        || origin
            .split_once("://")
            .is_some_and(|(scheme, rest)| matches!(scheme, "http" | "https") && rest == authority.to_ascii_lowercase())
}

/// Whether a request that names no proxy asked for this Mac itself. One for a tailnet or network name
/// was passed on by something that hides who sent it, such as `tailscale serve --tcp`.
fn asked_locally(authority: &str, extra: &[String]) -> bool {
    let host = host_only(authority);
    host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(|address| address.is_loopback())
        || extra.contains(&host)
}

/// Origin, Host and fetch-metadata checks. Returns the refusal reason, or `None` when admitted.
fn browser_refusal(
    headers: &HeaderMap,
    method: &Method,
    path: &str,
    authority: &str,
    extra_hosts: &[String],
    extra_origins: &[String],
) -> Option<&'static str> {
    if !authority.is_empty() && !host_allowed(authority, extra_hosts) {
        return Some("unrecognized Host header");
    }
    if let Some(origin) = header_str(headers, "origin")
        && !origin_allowed(origin, authority, extra_origins)
    {
        return Some("cross-origin request");
    }
    let is_oauth_return = (method == Method::GET && path == OAUTH_CALLBACK_PATH) || is_sign_in_return(method, path);
    if path.starts_with("/api/")
        && !is_oauth_return
        && header_str(headers, "origin").is_none()
        && matches!(header_str(headers, "sec-fetch-site"), Some("cross-site" | "same-site"))
    {
        return Some("cross-site request");
    }
    None
}

/// The login a device in `tailscale status --json` belongs to. One with a tag, such as a server, belongs to nobody, even
/// where Tailscale still names who set it up.
fn login_of(status: &Value, device: &Value) -> Option<String> {
    if device["Tags"].as_array().is_some_and(|tags| !tags.is_empty()) {
        return None;
    }
    let user = device["UserID"].as_i64()?.to_string();
    status["User"][user]["LoginName"].as_str().map(str::to_ascii_lowercase)
}

/// The device that has a tailnet address.
fn device_at(status: &Value, address: IpAddr) -> Option<&Value> {
    let peers = status["Peer"].as_object().into_iter().flat_map(|peers| peers.values());
    std::iter::once(&status["Self"]).chain(peers).find(|device| addresses_of(device).any(|ip| ip == address))
}

fn addresses_of(device: &Value) -> impl Iterator<Item = IpAddr> {
    device["TailscaleIPs"].as_array().into_iter().flatten().filter_map(Value::as_str).filter_map(|ip| ip.parse().ok())
}

fn login_at(status: &Value, address: IpAddr) -> Option<String> {
    login_of(status, device_at(status, address)?)
}

/// What Tailscale knows about the device at an address. One that joined a moment ago isn't in the kept answer.
async fn node_at(address: IpAddr) -> Option<Node> {
    static LOOKED: Mutex<Option<Instant>> = Mutex::const_new(None);
    let known = |status: &Value| Node::read(device_at(status, address)?, address);
    if let Some(node) = known(&*tailnet_status().await) {
        return Some(node);
    }
    let mut looked = LOOKED.lock().await;
    if looked.is_some_and(|at| at.elapsed() < Duration::from_secs(5)) {
        return known(&*tailnet_status().await);
    }
    *looked = Some(Instant::now());
    known(&nb_core::tailscale_status_json().await?)
}

/// The device at an address in the tailnet. Without an ID the address stands for it. Tailscale gives each device one that stays.
async fn device_node(address: IpAddr) -> Node {
    node_at(address).await.unwrap_or_else(|| Node { id: address.to_string(), name: address.to_string(), address })
}

/// Whether the owner let this program or website on a device in, or what it is told instead.
fn device_refusal(gate: &Gate, node: Node, by: By) -> Result<AllowedDevice, Response> {
    if let Some(allowed) = gate.devices.pass(&node, by.clone()) {
        return Ok(allowed);
    }
    let who = if by == By::Program { format!("programs on “{}”", node.name) } else { format!("“{}”", node.name) };
    tracing::warn!("refused {who} ({}): not allowed yet", node.id);
    if gate.devices.ask(node, by) {
        let _ = gate.events.send(Arc::new(json!({ "event": { "type": "devices_changed" } })));
    }
    let error = format!("Allow {who} first, in NB Code on the computer it wants to use: Settings, Phone and tablet.");
    Err((StatusCode::FORBIDDEN, Json(json!({ "ok": false, "code": "device_not_allowed", "error": error }))).into_response())
}

/// What the owner's own page takes as a sign to ask for a key, and what a program tells its user.
fn no_key() -> Response {
    let error = "This browser or program may not use NB Code yet. Open NB Code there again. An agent that ran during an update has to be started again.";
    (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false, "code": "key_required", "error": error }))).into_response()
}

/// What decides who gets in.
#[derive(Clone)]
pub struct Gate {
    pub web: Arc<WebPairingStore>,
    pub devices: Arc<Devices>,
    /// Knows the devices that come through the NorfBay link. None lets in no such device.
    pub account: Option<Arc<Account>>,
    pub events: tokio::sync::broadcast::Sender<Arc<Value>>,
}

/// This Mac's short name on the tailnet, which other devices can use without the `ts.net` domain.
fn tailnet_name(status: &Value) -> Option<String> {
    let name = status["Self"]["DNSName"].as_str()?.split('.').next()?;
    (!name.is_empty()).then(|| name.to_ascii_lowercase())
}

/// Whether this is a `ts.net` name of somebody else's tailnet. Tailscale itself answers for the names in ours, but a
/// hostile network can say that any other one leads here, and a page there can add what `tailscale serve` adds.
fn is_foreign_name(status: &Value, authority: &str) -> bool {
    let host = host_only(authority);
    let own = status["Self"]["DNSName"].as_str().and_then(|name| name.trim_end_matches('.').split_once('.'));
    own.is_some_and(|(_, tailnet)| host.ends_with(".ts.net") && !host.ends_with(&format!(".{}", tailnet.to_ascii_lowercase())))
}

/// `tailscale status --json`, or null while Tailscale is off.
async fn tailnet_status() -> Arc<Value> {
    static CACHE: Mutex<Option<(Instant, Arc<Value>)>> = Mutex::const_new(None);
    let mut cache = CACHE.lock().await;
    if let Some((at, status)) = cache.as_ref()
        && at.elapsed() < TAILNET_CACHE_TTL
        && login_of(status, &status["Self"]).is_some()
    {
        return status.clone();
    }
    let status = Arc::new(nb_core::tailscale_status_json().await.unwrap_or_default());
    *cache = Some((Instant::now(), status.clone()));
    status
}

async fn owner_logins() -> BTreeSet<String> {
    let status = tailnet_status().await;
    env_list("NB_CODE_ALLOWED_LOGINS").into_iter().chain(login_of(&status, &status["Self"])).collect()
}

fn is_tailnet_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 64,
        IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

fn is_proxied(headers: &HeaderMap) -> bool {
    PROXY_HEADERS.iter().any(|name| headers.contains_key(*name))
}

/// The login and address of a device that came through `tailscale serve`, which replaces both headers
/// with one value of its own. Other proxies pass on what the sender wrote and add the real address to
/// the list, so anything but a single tailnet address proves nothing.
fn tailnet_identity(headers: &HeaderMap) -> Option<(String, IpAddr)> {
    let only = |name: &str| {
        let mut values = headers.get_all(name).iter();
        values.next().filter(|_| values.next().is_none())?.to_str().ok().map(str::trim)
    };
    let address = only("x-forwarded-for")?.parse().ok().filter(|address| is_tailnet_address(*address))?;
    let login = only("tailscale-user-login").filter(|login| !login.is_empty())?;
    Some((login.to_ascii_lowercase(), address))
}

pub fn refuse(reason: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": format!("NB Code refused this request: {reason}") }))).into_response()
}

pub fn peer(extensions: &Extensions) -> Option<Peer> {
    extensions.get::<ConnectInfo<Peer>>().map(|ConnectInfo(peer)| peer.clone())
}

fn authority<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> &'a str {
    header_str(headers, header::HOST.as_str()).or_else(|| uri.authority().map(|a| a.as_str())).unwrap_or("")
}

/// Refuses what a website open in a browser could have sent.
async fn refuse_website(method: &Method, uri: &Uri, headers: &HeaderMap) -> Option<Response> {
    let authority = authority(uri, headers);
    let mut hosts = env_list("NB_CODE_ALLOWED_HOSTS");
    if !host_allowed(authority, &hosts) {
        hosts.extend(tailnet_name(&*tailnet_status().await));
    }
    let origins = env_list("NB_CODE_ALLOWED_ORIGINS");
    let mut reason = browser_refusal(headers, method, uri.path(), authority, &hosts, &origins);
    if let Some((login, _)) = tailnet_identity(headers) {
        let status = tailnet_status().await;
        // A login that someone added by hand can come by way of another tailnet.
        let own = login_of(&status, &status["Self"]) == Some(login);
        reason = reason.or((own && is_foreign_name(&status, authority)).then_some("the address of another tailnet"));
    }
    let reason = reason?;
    tracing::warn!("refused {method} {}: {reason}", uri.path());
    Some(refuse(reason))
}

/// Admission for the listener on this Mac's tailnet address. Teammates exchange team presence there;
/// the project and MCP bundle is only for the owner's own devices.
pub async fn peer_guard(State(gate): State<Gate>, mut req: Request, next: Next) -> Response {
    if let Some(refused) = refuse_website(req.method(), req.uri(), req.headers()).await {
        return refused;
    }
    if req.uri().path().starts_with("/api/tailscale/") {
        let status = tailnet_status().await;
        let Some(address) = peer(req.extensions()).map(|peer| peer.address) else {
            return refuse("it doesn't say who sent it");
        };
        let login = login_at(&status, address);
        let owners = owner_logins().await;
        if !login.is_some_and(|login| owners.contains(&login)) {
            return refuse("this tailnet account does not own this computer");
        }
        match device_refusal(&gate, device_node(address).await, By::Program) {
            Ok(device) => req.extensions_mut().insert(device),
            Err(refusal) => return refusal,
        };
    }
    if let Some(sign_in_first) = crate::company::refusal(req.method(), req.uri().path()) {
        return sign_in_first;
    }
    next.run(req).await
}

pub async fn guard(State(gate): State<Gate>, req: Request, next: Next) -> Response {
    let mut asked = Asked::new(req.method(), req.uri().path(), req.headers());
    let answer = decide(&gate, req, next, asked.as_mut()).await;
    if let Some(asked) = asked {
        asked.answered(answer.is_ok(), answer.as_ref().unwrap_or_else(|refused| refused).status());
    }
    answer.unwrap_or_else(|refused| refused)
}

/// Lets a request in or says why not. `Err` is for someone who has no business here. `asked` is told who asks, once that
/// is known for sure: whoever is on this computer can write anything into a header.
async fn decide(gate: &Gate, mut req: Request, next: Next, mut asked: Option<&mut Asked>) -> Result<Response, Response> {
    // `tailscale serve` connects from this Mac too, so every legitimate caller has a loopback address.
    let Some(peer) = peer(req.extensions()).filter(|peer| peer.address.is_loopback()) else {
        return Err(refuse("open it through this computer's Tailscale address instead"));
    };
    if peer.is_other_user().await {
        return Err(refuse("someone else is signed in to this computer, and it may be from them"));
    }
    if crate::webhooks::is_for_automation(req.uri().path()) {
        return Ok(next.run(req).await);
    }
    // The one website that can be paired skips only the check on where it comes from. The Host and
    // the owner are still checked here, and `web_pairing::admit` then asks for its pairing token.
    let web = gate.web.clone();
    let website = web.website(req.headers());
    if website.is_some() {
        let mut checked = req.headers().clone();
        checked.remove(header::ORIGIN);
        checked.remove("sec-fetch-site");
        if let Some(refused) = refuse_website(req.method(), req.uri(), &checked).await {
            return Err(refused);
        }
    } else if let Some(refused) = refuse_website(req.method(), req.uri(), req.headers()).await {
        return Err(refused);
    }
    let shown = Shown::by(&req);
    let headers = req.headers();
    let path = req.uri().path().to_string();
    let has_agents_key = shown.as_ref().is_some_and(|shown| shown.is(nb_providers::agent_key()));
    let by_agent = has_agents_key || from_agent_browser(headers, &nb_providers::shell_policy::own_port());
    let may_use = header_str(headers, nb_providers::OWN_WINDOW_HEADER) == Some(nb_providers::own_window_pass());
    let ticket = header_str(headers, access_key::HEADER).and_then(tools_ticket::read);
    if let Some(asked) = asked.as_deref_mut() {
        // The mark of an agent's browser is no secret, so for one that is refused only its key or ticket counts.
        asked.agent = has_agents_key || ticket.is_some();
    }
    if by_agent && let Some(reason) = agent_refusal(req.method(), &path, may_use) {
        return Err(refuse(reason));
    }
    if ticket.is_some() && path != "/api/mcp" && !path.starts_with(nb_providers::mcp_shared::PATH) {
        return Err(refuse("an agent in the sandbox can only use NB Code's tools"));
    }
    let via_tailscale = req.extensions().get::<ViaTailscale>().is_some();
    let mut links = headers.get_all(crate::link::LINKED).iter();
    if let Some(link) = links.next() {
        // Whatever else says where a request comes from was not written by the link.
        let alone = links.next().is_none() && !via_tailscale && !is_proxied(headers) && website.is_none();
        let id = link.to_str().ok().filter(|_| alone).and_then(crate::link::verify_header);
        let Some(id) = id else {
            return Err(refuse("only NB Code's own link can use that header"));
        };
        let Some(device) = gate.account.as_ref().and_then(|account| account.linked_device(&id)) else {
            return Err(refuse("this device may no longer use this computer"));
        };
        if let Some(asked) = asked.as_deref_mut() {
            asked.from.clone_from(&device.name);
        }
        // It needs no key for a browser here, and may not get one: that would still work after it was removed.
        if web_pairing::computer_only(req.method(), &path) || path.starts_with("/api/key/") {
            return Err(refuse("this can only be done on the computer that runs NB Code"));
        }
        if by_agent {
            req.extensions_mut().insert(AgentBrowser);
        }
        req.extensions_mut().insert(Caller::Linked { device: id });
        req.extensions_mut().insert(device);
        return Ok(run(req, next).await);
    }
    let mut verified_owner = false;
    let (caller, node) = if via_tailscale || is_proxied(headers) {
        let Some((login, address)) = tailnet_identity(headers) else {
            return Err(refuse("only `tailscale serve` can pass requests on, from a device with a user signed in"));
        };
        if via_tailscale && let Some(asked) = asked.as_deref_mut() {
            asked.from = gate.devices.name_at(address).unwrap_or_else(|| address.to_string());
            asked.who.clone_from(&login);
        }
        if !owner_logins().await.contains(&login) {
            tracing::warn!("refused tailnet caller {login} ({address}) on {path}");
            return Err(refuse("this tailnet account does not own this computer"));
        }
        let computer_only = web_pairing::computer_only(req.method(), &path);
        if computer_only && !web_pairing::owner_may_elsewhere(&path) {
            return Err(refuse("this can only be done on the computer that runs NB Code"));
        }
        let node = device_node(address).await;
        // Manually configured extra accounts still need an explicit grant.
        // A header alone can never establish same-owner trust.
        if via_tailscale
            && website.is_none()
            && !by_agent
            && ticket.is_none()
            && !headers.contains_key(crate::nb_mcp::ASKER_HEADER)
            && !headers.contains_key("tailscale-funnel-request")
            && (shown.is_some() || path == "/api/key/ask")
            && (computer_only || !matches!(&shown, Some(Shown::Key(key)) if gate.devices.pass(&node, By::browser(key)).is_some()))
            && {
                let status = tailnet_status().await;
                login_of(&status, &status["Self"]).as_deref() == Some(login.as_str())
            }
        {
            match owner::check(&node).await {
                owner::Identity::Owner => verified_owner = true,
                owner::Identity::Refuse => return Err(refuse("This device is not owned by this computer's Tailscale user.")),
                owner::Identity::Unknown if computer_only => {
                    return Err(refuse("Tailscale could not confirm just now that this device is yours. Try again in a moment"));
                }
                owner::Identity::Unknown => {}
            }
        }
        if computer_only && !verified_owner {
            return Err(refuse("this can only be done on the computer that runs NB Code, or on its owner's own devices"));
        }
        (Caller::Tailnet { login, address: address.to_string() }, node)
    } else if asked_locally(authority(req.uri(), headers), &env_list("NB_CODE_ALLOWED_HOSTS")) {
        (Caller::Local, Node::here())
    } else {
        return Err(refuse("something passed it on without saying who sent it; use `tailscale serve` in HTTPS mode"));
    };
    let shows_who = via_tailscale || !caller.is_remote();
    let old_address =
        || refuse("this address was made by an older version. On the computer, open Settings, Phone and tablet, and create it again");
    if by_agent {
        req.extensions_mut().insert(AgentBrowser);
    }
    if let Some(origin) = website {
        if !shows_who {
            return Err(old_address());
        }
        // The device is checked after the pairing, so that a page without one can't make this computer ask.
        let device = async { if caller.is_remote() { device_refusal(gate, node, By::Website).map(Some) } else { Ok(None) } };
        let answer = web_pairing::admit(web, &caller, &origin, device, req, next).await?;
        if let Some(asked) = asked {
            asked.from = "paired website".into();
        }
        return Ok(answer);
    }
    let is_own = |shown: &Shown| has_agents_key || (caller == Caller::Local && (ticket.is_some() || shown.is(own_key())));
    if !shown.as_ref().is_some_and(is_own) {
        let shows_key = shown.is_some();
        let device = if !shows_who {
            None
        } else {
            match shown {
                Some(shown) => {
                    let by = shown.browser();
                    gate.devices.pass(&node, by.clone()).or_else(|| if verified_owner { gate.devices.pass_owner(&node, by) } else { None })
                }
                None if caller.is_remote() => gate.devices.pass(&node, By::Program),
                None => None,
            }
        };
        match device {
            Some(device) => {
                if caller.is_remote() && web_pairing::computer_only(req.method(), &path) && !device.is_trusted_browser() {
                    return Err(refuse("this can only be done on the computer that runs NB Code, or on its owner's own devices"));
                }
                req.extensions_mut().insert(device);
            }
            None if needs_no_key(req.method(), &path) => {
                if !shows_who && path.starts_with("/api/key/") {
                    return Err(old_address());
                }
                req.extensions_mut().insert(Stranger);
            }
            None => {
                let headers = req.headers();
                let is_page = shows_key || ["origin", "sec-fetch-site", "sec-fetch-mode"].iter().any(|name| headers.contains_key(*name));
                if !caller.is_remote() || is_page {
                    return Err(no_key());
                }
                return Err(if shows_who { device_refusal(gate, node, By::Program).err().unwrap_or_else(no_key) } else { old_address() });
            }
        }
    }
    if !by_agent && caller == Caller::Local && header_str(req.headers(), access_key::HEADER).is_some_and(|key| is_same(key, own_key())) {
        req.extensions_mut().insert(OwnKey);
    }
    if let Some(held) = ticket {
        req.extensions_mut().insert(Held(held));
    }
    if verified_owner {
        req.extensions_mut().insert(owner::VerifiedOwner);
    }
    req.extensions_mut().insert(caller);
    req.extensions_mut().insert(node);
    Ok(run(req, next).await)
}

/// The answer for someone who was let in, unless their company wants them to sign in first.
pub(crate) async fn run(req: Request, next: Next) -> Response {
    match crate::company::refusal(req.method(), req.uri().path()) {
        Some(sign_in_first) => sign_in_first,
        None => web_pairing::while_allowed(Guest::of(req.extensions()), next.run(req)).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = "127.0.0.1:7337";
    const TAILNET: &str = "sams-laptop.tail1234.ts.net:7337";

    #[tokio::test]
    async fn a_program_that_was_missed_once_is_found_at_the_next_request() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        // The same peer all along, as on a connection that a browser keeps open.
        let peer = Peer::new(socket.local_addr().unwrap(), listener.local_addr());
        assert_eq!(peer.works_for(true).await, None, "nothing is connected yet");
        // One from far away comes through a service that nobody can look at, so that isn't tried at each request.
        let from_far = Peer::new(socket.local_addr().unwrap(), listener.local_addr());
        assert_eq!(from_far.works_for(false).await, None);
        let _open = socket.connect(listener.local_addr().unwrap()).await.unwrap();
        assert_eq!(from_far.works_for(false).await, None, "it was looked for again");
        assert_eq!(peer.works_for(true).await, Some(&[][..]));
    }

    #[test]
    fn the_owner_manages_saved_passwords_on_their_own_devices_too() {
        use web_pairing::owner_may_elsewhere as may;
        assert!(may("/api/sign-ins") && may("/api/sign-ins/import") && may("/api/sign-ins/older") && may("/api/sign-ins/sgn_1"));
        assert!(!may("/api/sign-ins/keychain/connect") && !may("/api/sign-ins/keychain/accounts") && !may("/api/sign-ins/autofill"));
        assert!(!may("/api/devices") && !may("/api/hooks") && !may("/api/secrets/run") && !may("/api/company"));
    }

    #[test]
    fn hooks_and_secret_commands_stay_on_the_mac() {
        use web_pairing::computer_only;
        assert!(computer_only(&Method::POST, "/api/secrets/run"));
        assert!(computer_only(&Method::POST, "/api/fs/copy"));
        assert!(computer_only(&Method::PUT, "/api/hooks"));
        assert!(computer_only(&Method::POST, "/api/hooks/hook_1/test"));
        assert!(computer_only(&Method::POST, "/api/sign-ins/import"));
        assert!(computer_only(&Method::POST, "/api/sign-ins/autofill"));
        assert!(computer_only(&Method::POST, "/api/sign-ins/keychain/accounts"));
        assert!(computer_only(&Method::POST, "/api/sign-ins/keychain/connect"));
        assert!(computer_only(&Method::GET, "/api/show/ws") && computer_only(&Method::PUT, "/api/show/settings"));
        assert!(!computer_only(&Method::GET, "/api/show/status"));
        assert!(!computer_only(&Method::GET, "/api/hooks"));
        assert!(!computer_only(&Method::POST, "/api/automations"));
    }

    /// The real guard in front of a route that says it was reached.
    #[tokio::test]
    async fn a_paired_website_passes_the_guard_only_with_its_token() {
        use crate::web_pairing::Scope;
        use axum::body::Body;
        use tower::ServiceExt;
        let dir = std::env::temp_dir().join(nb_core::new_id("guard-test"));
        let web = WebPairingStore::open(dir.join("web-pairing.json"));
        let site = web.config().allowed_origin;
        let gate = Gate { web: web.clone(), devices: Arc::default(), account: None, events: tokio::sync::broadcast::channel(1).0 };
        let app = axum::Router::new()
            .fallback(axum::routing::any(|| async { "reached" }))
            .layer(axum::middleware::from_fn_with_state(gate, guard));
        let ask = |pairs: Vec<(&'static str, String)>, path: &'static str, peer: &'static str| {
            let app = app.clone();
            async move {
                let mut req = Request::post(path).body(Body::empty()).unwrap();
                req.headers_mut().extend(pairs.iter().map(|(k, v)| (k.parse::<header::HeaderName>().unwrap(), v.parse().unwrap())));
                req.extensions_mut().insert(ConnectInfo(Peer::known(peer)));
                app.oneshot(req).await.unwrap().status().as_u16()
            }
        };
        let own = "127.0.0.1:50000";
        let send = "/api/threads/t1/send";
        let from = |origin: &str, token: &str, host: &str| {
            vec![
                ("origin", origin.to_string()),
                ("sec-fetch-site", "cross-site".into()),
                ("host", host.into()),
                ("x-nb-pair-token", token.into()),
            ]
        };
        assert_eq!(ask(from(&site, "x", LOCAL), send, own).await, 403, "off by default");
        web.configure(Some(true), None).unwrap();
        let (token, record) = web.create_token("Laptop", &Scope::ALL, 1).unwrap();
        assert_eq!(ask(from(&site, &token, LOCAL), send, own).await, 200);
        assert_eq!(ask(from(&site, "x", LOCAL), send, own).await, 401);
        assert_eq!(ask(from("https://evil.example", &token, LOCAL), send, own).await, 403);
        assert_eq!(ask(from(&site, &token, "rebind.evil.example:7337"), send, own).await, 403);
        assert_eq!(ask(from(&site, &token, LOCAL), send, "192.168.1.20:50000").await, 403);
        assert_eq!(ask(from(&site, &token, LOCAL), "/api/tailscale/pair-tokens", own).await, 403);
        assert_eq!(ask(from(&site, &token, LOCAL), "/api/secrets/run", own).await, 403);
        let mut funnel = from(&site, &token, TAILNET);
        funnel.push(("x-forwarded-for", "203.0.113.9".into()));
        assert_eq!(ask(funnel, send, own).await, 403, "a token does not replace the owner check");
        assert_eq!(ask(vec![("host", LOCAL.into())], send, own).await, 401, "local callers without a key are refused");
        assert_eq!(
            ask(vec![("host", LOCAL.into()), (access_key::HEADER, own_key().into())], send, own).await,
            200,
            "programs here with the key pass"
        );
        let from_sandbox = |ticket: &str| vec![("host", LOCAL.into()), (access_key::HEADER, ticket.to_string())];
        let ticket = tools_ticket::write(&[("NB_CODE_THREAD_ID", "thr_1".into())]);
        assert_eq!(ask(from_sandbox(&ticket), "/api/mcp", own).await, 200, "a tool in the sandbox passes");
        assert_eq!(ask(from_sandbox(&ticket), "/api/mcp/shared/x", own).await, 200, "a shared server decides itself");
        for path in [send, "/api/projects/apply-sandbox", "/api/alerts/threads/t1/answer", "/api/coding-agents", "/api/secrets/run"] {
            assert_eq!(ask(from_sandbox(&ticket), path, own).await, 403, "its ticket is good for nothing else");
        }
        assert_eq!(ask(from_sandbox(&ticket[2..]), "/api/mcp", own).await, 401, "one that was changed is worth nothing");
        web.revoke_token(&record.id).unwrap();
        assert_eq!(ask(from(&site, &token, LOCAL), send, own).await, 401);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.insert(*k, v.parse().unwrap());
        }
        map
    }

    fn refusal(pairs: &[(&'static str, &str)], path: &str, host: &str) -> Option<&'static str> {
        browser_refusal(&headers(pairs), &Method::POST, path, host, &[], &[])
    }

    #[test]
    fn websites_cannot_reach_the_api() {
        for origin in ["https://evil.example", "null", "http://localhost:3000", "http://127.0.0.1:8080"] {
            assert_eq!(refusal(&[("origin", origin)], "/api/threads/x/send", LOCAL), Some("cross-origin request"), "{origin}");
        }
        assert_eq!(refusal(&[("sec-fetch-site", "cross-site")], "/api/health", LOCAL), Some("cross-site request"));
        assert_eq!(refusal(&[], "/api/health", "rebind.evil.example:7337"), Some("unrecognized Host header"));
    }

    #[test]
    fn own_ui_cli_and_desktop_shell_are_admitted() {
        assert_eq!(refusal(&[], "/api/mcp", LOCAL), None);
        assert_eq!(refusal(&[("origin", "http://127.0.0.1:7337")], "/api/mcp", LOCAL), None);
        assert_eq!(refusal(&[("origin", "http://localhost:5177")], "/api/mcp", "localhost:5177"), None);
        assert_eq!(refusal(&[("origin", "https://sams-laptop.tail1234.ts.net:7337")], "/api/mcp", TAILNET), None);
        assert_eq!(refusal(&[("sec-fetch-site", "same-origin")], "/api/health", LOCAL), None);
    }

    #[test]
    fn oauth_providers_can_redirect_back_but_only_with_get() {
        let h = headers(&[("sec-fetch-site", "cross-site")]);
        assert_eq!(browser_refusal(&h, &Method::GET, OAUTH_CALLBACK_PATH, LOCAL, &[], &[]), None);
        assert!(browser_refusal(&h, &Method::POST, OAUTH_CALLBACK_PATH, LOCAL, &[], &[]).is_some());
    }

    #[test]
    fn the_browser_agents_drive_can_look_but_not_change() {
        let marked = headers(&[("cookie", "a=b; nb_agent_browser=7337")]);
        assert!(from_agent_browser(&marked, "7337"));
        assert!(!from_agent_browser(&marked, "7601"), "another NB Code under test is not affected");
        assert!(!from_agent_browser(&headers(&[]), "7337"));
        assert!(from_agent_browser(&headers(&[("nb_agent_browser", "7337")]), "7337"), "the header alone is enough");

        for (method, path) in [
            (Method::POST, "/api/threads/t/send"),
            (Method::GET, "/api/projects/p/terminal/ws"),
            (Method::GET, "/api/browser/sessions/s/live"),
            (Method::GET, "/api/show/ws"),
            (Method::DELETE, "/api/projects/p/changes/patches"),
            (Method::POST, "/api/projects/p/changes"),
            (Method::POST, "/api/projects/p/changes/patches/more"),
            (Method::POST, "/api/projects/p/git/changes/patches"),
            (Method::POST, "/api/projects/p/git/stage-hunk"),
            (Method::POST, "/api/threads/p/changes/patches"),
        ] {
            assert!(agent_refusal(&method, path, false).is_some(), "{method} {path}");
        }
        assert!(agent_refusal(&Method::GET, "/api/projects", false).is_none());
        assert!(agent_refusal(&Method::POST, "/api/projects/p/changes/patches", false).is_none(), "the text of changes is only read");
    }

    #[test]
    fn the_persons_accounts_elsewhere_are_not_for_the_browser_agents_drive() {
        for path in [
            "/api/integrations/slack",
            "/api/integrations/gitlab",
            "/api/integrations/linear",
            "/api/integrations/linear/teams",
            "/api/integrations/linear/issues",
            "/api/threads/t/linear",
            "/api/jira",
            "/api/jira/projects",
            "/api/jira/issues/WEB-42",
            "/api/projects/p/jira",
            "/api/projects/p/jira/issues",
            "/api/browser/places",
            "/api/browser/places/history",
        ] {
            for may_use in [false, true] {
                assert!(agent_refusal(&Method::GET, path, may_use).is_some(), "{path}");
                assert!(agent_refusal(&Method::PUT, path, may_use).is_some(), "{path}");
            }
        }
        assert!(agent_refusal(&Method::GET, "/api/threads/t", false).is_none());
    }

    #[test]
    fn an_agent_that_may_use_the_app_still_leaves_the_persons_decisions_to_the_person() {
        let refused = |method: Method, path: &str| agent_refusal(&method, path, true).is_some();
        for path in [
            "/api/threads",
            "/api/threads/t/send",
            "/api/threads/t/steer",
            "/api/threads/t/stop",
            "/api/threads/t/pull-requests",
            "/api/projects/p/threads",
            "/api/projects/p/lanes",
            "/api/automations",
            "/api/settings/harness",
            "/api/browser/sessions",
        ] {
            assert!(!refused(Method::POST, path), "{path}");
        }
        for path in [
            "/api/approvals/a/decide",
            "/api/threads/t/input",
            "/api/threads/t/ack",
            "/api/projects/apply-autonomy",
            "/api/projects/p/terminals/t",
            "/api/projects/p/actions/run",
            "/api/projects/p/keys",
            "/api/projects/p/master",
            "/api/projects/p/master/enable",
            "/api/projects/p/lanes/l/merge",
            "/api/projects/p/lanes/l/discard",
            "/api/action-runs/r/stop",
            "/api/automations/a/address",
            "/api/projects/p/git/allow-programs",
            "/api/threads/t/pull-requests/watch",
            "/api/pull-requests/act",
            "/api/secrets",
            "/api/secrets/run",
            "/api/secrets/prompts/s/submit",
            "/api/hooks",
            "/api/settings/providers",
            "/api/settings/providers/p/enabled",
            "/api/updates/app/install",
            "/api/updates/preferences",
            "/api/mcp",
            "/api/mcps",
            "/api/mcps/m/auth",
            "/api/sign-ins",
            "/api/sign-ins/import",
            "/api/sign-ins/autofill",
            "/api/sign-ins/keychain/accounts",
            "/api/sign-ins/keychain/connect",
            "/api/browser/asks/a",
            "/api/browser/profiles/p/window",
            "/api/browser/sessions/b/act",
            "/api/browser/sessions/b/sign-in",
            "/api/browser/sessions/b/window-done",
            "/api/computer/act",
            "/api/computer/screen",
            "/api/tailscale/config",
            "/api/team/config",
            "/api/alerts/threads/t/answer",
            "/api/alerts/rules",
            "/api/phone/share",
            "/api/show/send",
            "/api/show/open",
            "/api/show/settings",
            "/api/new-one",
        ] {
            assert!(refused(Method::POST, path), "{path}");
        }
        assert!(refused(Method::GET, "/api/projects/p/terminal/ws") && refused(Method::GET, "/api/browser/sessions/s/live"));
        assert!(refused(Method::GET, "/api/show/ws"));
        assert!(refused(Method::DELETE, "/api/computer/screen"));
        assert!(refused(Method::DELETE, "/api/projects/p") && !refused(Method::PATCH, "/api/projects/p"));
    }

    #[test]
    fn hosts_parse_with_ports_and_ipv6() {
        assert_eq!(host_only("[::1]:7337"), "::1");
        assert_eq!(host_only("LOCALHOST:7337"), "localhost");
        assert!(host_allowed("[fd7a:115c:a1e0::1:2a55]:7337", &[]));
        assert!(host_allowed("localhost:7337", &[]));
        assert!(!host_allowed("x:7337", &[]), "a hostile network can answer for any short name");
        assert!(host_allowed("sams-laptop:7337", &["sams-laptop".into()]));
        assert!(!host_allowed("ts.net.evil.example", &[]));
        assert!(host_allowed("nb.example.test", &["nb.example.test".into()]));
    }

    #[test]
    fn only_tailscale_serve_can_say_who_is_asking() {
        let identity = |pairs: &[(&'static str, &str)]| tailnet_identity(&headers(pairs));
        let login = ("tailscale-user-login", "Owner@Example.com");
        assert_eq!(
            identity(&[login, ("x-forwarded-for", "100.64.0.9")]),
            Some(("owner@example.com".into(), "100.64.0.9".parse().unwrap()))
        );
        assert!(identity(&[login, ("x-forwarded-for", "fd7a:115c:a1e0::9")]).is_some());
        assert_eq!(identity(&[("x-forwarded-for", "100.64.0.9")]), None, "a shared or tagged device");
        for forwarded in ["203.0.113.9", "127.0.0.1", "100.64.0.9, 203.0.113.9", "100.128.0.1", ""] {
            assert_eq!(identity(&[login, ("x-forwarded-for", forwarded)]), None, "{forwarded}");
        }
        assert_eq!(identity(&[login]), None);
        let mut twice = headers(&[login, ("x-forwarded-for", "100.64.0.9")]);
        twice.append("x-forwarded-for", "203.0.113.9".parse().unwrap());
        assert_eq!(tailnet_identity(&twice), None);
    }

    #[test]
    fn a_passed_on_request_is_not_local() {
        assert!(!is_proxied(&headers(&[("user-agent", "curl")])));
        for name in PROXY_HEADERS {
            assert!(is_proxied(&headers(&[(name, "x")])), "{name}");
        }
        for host in ["127.0.0.1:7337", "localhost:7337", "nb.localhost:7337", "[::1]:7337", ""] {
            assert!(asked_locally(host, &[]), "{host}");
        }
        for host in [TAILNET, "192.168.1.5:5177", "100.64.0.2:7337"] {
            assert!(!asked_locally(host, &[]), "{host}");
        }
        assert!(asked_locally("nb.example.test", &["nb.example.test".into()]));
    }

    #[test]
    fn logins_and_names_come_from_the_tailnet() {
        let status = json!({
            "Self": {
                "UserID": 42,
                "DNSName": "Sams-Laptop.tail1234.ts.net.",
                "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1:2a55"]
            },
            "Peer": {
                "nodekey:a": { "UserID": 42, "TailscaleIPs": ["100.64.0.2"] },
                "nodekey:b": { "UserID": 77, "TailscaleIPs": ["100.64.0.9"] }
            },
            "User": {
                "42": { "LoginName": "Owner@Example.com" },
                "77": { "LoginName": "guest@example.com" }
            }
        });
        let login = |address: &str| login_at(&status, address.parse().unwrap());
        assert_eq!(login_of(&status, &status["Self"]).as_deref(), Some("owner@example.com"));
        assert_eq!(login("100.64.0.2").as_deref(), Some("owner@example.com"));
        assert_eq!(login("fd7a:115c:a1e0:0::1:2a55").as_deref(), Some("owner@example.com"));
        assert_eq!(login("100.64.0.9").as_deref(), Some("guest@example.com"));
        assert_eq!(login("127.0.0.1"), None);
        assert_eq!(tailnet_name(&status).as_deref(), Some("sams-laptop"));
        assert_eq!(tailnet_name(&Value::Null), None);
    }

    #[tokio::test]
    async fn container_cannot_spoof_tailscale_or_bypass_key() {
        use axum::body::Body;
        use tower::ServiceExt;
        let dir = std::env::temp_dir().join(nb_core::new_id("guard-container"));
        let web = WebPairingStore::open(dir.join("web-pairing.json"));
        let devices = Arc::new(Devices::default());
        // Allow programs on a known phone IP, so only genuine `way_in` traffic from that IP may enter.
        let phone = Node { id: "100.64.0.9".into(), name: "100.64.0.9".into(), address: "100.64.0.9".parse().unwrap() };
        assert!(devices.ask(phone.clone(), By::Program));
        let wait_id = devices.list()["waiting"][0]["id"].as_str().unwrap().to_string();
        devices.allow_waiting(&wait_id).unwrap();
        let gate = Gate { web, devices, account: None, events: tokio::sync::broadcast::channel(1).0 };
        let app = axum::Router::new()
            .fallback(axum::routing::any(|| async { "reached" }))
            .layer(axum::middleware::from_fn_with_state(gate, guard))
            .layer(axum::middleware::from_fn(take_way_in));
        let send = |pairs: Vec<(&'static str, String)>, path: String| {
            let app = app.clone();
            async move {
                let mut req = Request::get(&path).body(Body::empty()).unwrap();
                req.headers_mut().extend(pairs.iter().map(|(k, v)| (k.parse::<header::HeaderName>().unwrap(), v.parse().unwrap())));
                req.extensions_mut().insert(ConnectInfo(Peer::known("127.0.0.1:50000")));
                app.oneshot(req).await.unwrap().status().as_u16()
            }
        };
        // Spoofed Tailscale headers WITHOUT `way_in` must fail even with a garbage X-NB-Key.
        let spoof =
            vec![("host", TAILNET.into()), ("x-forwarded-for", "100.64.0.9".into()), ("tailscale-user-login", "owner@example.com".into())];
        assert!(matches!(send(spoof.clone(), "/api/projects".into()).await, 401 | 403));
        let mut spoof_with_key = spoof.clone();
        spoof_with_key.push((access_key::HEADER, "0".repeat(64)));
        assert!(matches!(send(spoof_with_key, "/api/projects".into()).await, 401 | 403));
        // Local without key is 401; with own_key is 200; with file link tag only opens that exact path.
        assert_eq!(send(vec![("host", LOCAL.into())], "/api/projects".into()).await, 401);
        assert_eq!(send(vec![("host", LOCAL.into()), (access_key::HEADER, own_key().into())], "/api/projects".into()).await, 200);
        let tag = access_key::address_tag(&access_key::for_links(own_key()), "/api/fs/raw?path=a.png");
        assert_eq!(send(vec![("host", LOCAL.into())], format!("/api/fs/raw?path=a.png&k={tag}")).await, 200);
        assert_eq!(send(vec![("host", LOCAL.into())], format!("/api/fs/raw?path=b.png&k={tag}")).await, 401);
        assert_eq!(send(vec![("host", LOCAL.into())], format!("/api/projects?k={tag}")).await, 401);
        // `without_way_in` strips only the exact prefix.
        let w = way_in();
        assert_eq!(without_way_in(&format!("/{w}/api/health?x=1").parse().unwrap()).unwrap().to_string(), "/api/health?x=1");
        assert_eq!(without_way_in(&format!("/{w}").parse().unwrap()).unwrap().to_string(), "/");
        assert!(without_way_in(&format!("/{w}extra/api/health").parse().unwrap()).is_none());
    }

    /// What the guard makes of a request: the answer, whether that counts as let in, and who the record says it was.
    struct Seen {
        status: u16,
        answer: String,
        let_in: bool,
        who: String,
        from: String,
        agent: bool,
    }

    /// The real guard with one device of each kind that was let in.
    struct Door {
        dir: std::path::PathBuf,
        gate: Gate,
        account: Arc<Account>,
    }

    impl Drop for Door {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Door {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(nb_core::new_id("door-test"));
            let events = tokio::sync::broadcast::channel(4).0;
            let nowhere = || "http://127.0.0.1:1".to_string();
            let (account, ..) = crate::account::new_for_test(
                dir.join("account.json"),
                events.clone(),
                Default::default(),
                nowhere(),
                nowhere(),
                nowhere().parse().unwrap(),
            );
            account.let_in("dev_phone", "Sam's phone");
            let web = WebPairingStore::open(dir.join("web-pairing.json"));
            let gate = Gate { web, devices: Arc::default(), account: Some(account.clone()), events };
            Self { dir, gate, account }
        }

        async fn ask(&self, method: Method, path: &str, sent: &[(&'static str, &str)]) -> Seen {
            use tower::ServiceExt;
            let (gate, seen) = (self.gate.clone(), Arc::new(std::sync::Mutex::new(None)));
            let at_the_door = {
                let seen = seen.clone();
                move |req: Request, next: Next| {
                    let (gate, seen) = (gate.clone(), seen.clone());
                    async move {
                        let mut asked = Asked::about(req.method(), req.uri().path(), req.headers());
                        let answer = decide(&gate, req, next, Some(&mut asked)).await;
                        *seen.lock().unwrap() = Some((answer.is_ok(), asked));
                        answer.unwrap_or_else(|refused| refused)
                    }
                }
            };
            let who = |req: Request| async move {
                let node = req.extensions().get::<Node>().map(|node| node.id.clone());
                Json(json!({ "reached": req.extensions().get::<Caller>(), "node": node })).into_response()
            };
            let app = axum::Router::new()
                .fallback(who)
                .layer(axum::middleware::from_fn(at_the_door))
                .layer(axum::middleware::from_fn(take_way_in));
            let mut req = Request::builder().method(method).uri(path).body(axum::body::Body::empty()).unwrap();
            for (name, value) in sent {
                req.headers_mut().append(*name, value.parse().unwrap());
            }
            if !req.headers().contains_key("host") {
                req.headers_mut().insert("host", LOCAL.parse().unwrap());
            }
            req.extensions_mut().insert(ConnectInfo(Peer::known("127.0.0.1:50000")));
            let response = app.oneshot(req).await.unwrap();
            let status = response.status().as_u16();
            let answer = axum::body::to_bytes(response.into_body(), 1 << 16).await.unwrap();
            let (let_in, asked) = seen.lock().unwrap().take().unwrap();
            let answer = String::from_utf8_lossy(&answer).into_owned();
            Seen { status, answer, let_in, who: asked.who, from: asked.from, agent: asked.agent }
        }
    }

    const SPOOF: [(&str, &str); 2] = [("x-forwarded-for", "100.64.0.9"), ("tailscale-user-login", "owner@example.com")];

    fn link(device: &str) -> String {
        crate::link::header_for(device).unwrap().to_str().unwrap().into()
    }

    #[tokio::test]
    async fn only_the_link_itself_brings_a_device_in_without_a_key() {
        let door = Door::new();
        let (linked, name) = (link("dev_phone"), crate::link::LINKED);
        let seen = door.ask(Method::GET, "/api/threads", &[(name, &linked)]).await;
        assert_eq!((seen.status, seen.let_in, seen.from.as_str()), (200, true, "Sam's phone"));
        assert_eq!(
            serde_json::from_str::<Value>(&seen.answer).unwrap(),
            json!({ "reached": { "kind": "linked", "device": "dev_phone" }, "node": null }),
            "never this computer itself"
        );

        let zeros = format!("{} dev_phone", "0".repeat(64));
        for wrong in ["", "x", "x dev_phone", &zeros, linked.trim_end_matches("dev_phone")] {
            // A key that would do on its own doesn't help.
            let seen = door.ask(Method::GET, "/api/threads", &[(name, wrong), (access_key::HEADER, own_key())]).await;
            assert_eq!((seen.status, seen.let_in, seen.from.as_str()), (403, false, ""), "{wrong:?}");
        }
        let site = door.gate.web.config().allowed_origin;
        for more in [(name, linked.as_str()), SPOOF[0], SPOOF[1], ("via", "x"), ("origin", site.as_str())] {
            let seen = door.ask(Method::GET, "/api/threads", &[(name, &linked), more]).await;
            assert_eq!((seen.status, seen.let_in), (403, false), "with {}", more.0);
        }
        let seen = door.ask(Method::GET, &format!("/{}/api/threads", way_in()), &[(name, &linked)]).await;
        assert_eq!((seen.status, seen.let_in), (403, false), "through tailscale serve");
    }

    #[tokio::test]
    async fn a_linked_device_gets_no_key_and_is_out_as_soon_as_it_is_removed() {
        let mut door = Door::new();
        let name = crate::link::LINKED;
        let (linked, other) = (link("dev_phone"), link("dev_other"));
        for (method, path) in [
            (Method::POST, "/api/key/ask"),
            (Method::POST, "/api/key/redeem"),
            (Method::POST, "/api/key/open"),
            (Method::GET, "/api/devices"),
            (Method::POST, "/api/devices/link"),
            (Method::POST, "/api/devices/x/allow"),
            (Method::POST, "/api/account/sign-in"),
            (Method::DELETE, "/api/account/sign-in"),
            (Method::PUT, "/api/account/link"),
            (Method::POST, "/api/account/devices/x/allow"),
            (Method::GET, crate::account::CALLBACK),
            (Method::GET, crate::company::CALLBACK),
            (Method::POST, "/api/company/sign-in"),
            (Method::POST, "/api/phone/share"),
            (Method::POST, "/api/secrets/run"),
            (Method::POST, "/api/tailscale/web-access"),
        ] {
            let seen = door.ask(method, path, &[(name, &linked)]).await;
            assert_eq!((seen.status, seen.let_in), (403, false), "{path}");
        }
        assert_eq!(door.ask(Method::GET, "/api/threads", &[(name, &other)]).await.status, 403, "one that nobody let in");
        assert_eq!(door.ask(Method::GET, "/api/threads", &[(name, &linked)]).await.status, 200);
        let _ = door.account.remove_device("dev_phone");
        assert_eq!(door.ask(Method::GET, "/api/threads", &[(name, &linked)]).await.status, 403);
        assert_eq!(door.ask(Method::GET, "/", &[(name, &linked)]).await.status, 403, "also not for what everybody may see");
        door.account.let_in("dev_phone", "Sam's phone");
        door.gate.account = None;
        assert_eq!(door.ask(Method::GET, "/api/threads", &[(name, &linked)]).await.status, 403, "before the account is open");
    }

    #[tokio::test]
    async fn whoever_signed_in_comes_back_without_a_key() {
        let door = Door::new();
        let from_outside = [("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "navigate")];
        for path in [crate::account::CALLBACK, crate::company::CALLBACK] {
            let back = format!("{path}?state=x&code=y");
            assert_eq!(door.ask(Method::GET, &back, &from_outside).await.status, 200, "{path}");
            assert_eq!(door.ask(Method::POST, path, &[]).await.status, 401, "{path}");
            assert_eq!(door.ask(Method::GET, &format!("{path}/more"), &[]).await.status, 401, "{path}");
        }
        for path in ["/api/account", "/api/company"] {
            assert_eq!(door.ask(Method::GET, path, &[]).await.status, 401, "{path}");
        }
        assert_eq!(door.ask(Method::POST, "/api/account/sign-in", &[]).await.status, 401);
    }

    #[tokio::test]
    async fn the_record_believes_no_name_that_a_request_gives_itself() {
        let door = Door::new();
        let phone = Node { id: "n1".into(), name: "Owner's iPhone".into(), address: "100.64.0.9".parse().unwrap() };
        assert!(door.gate.devices.ask(phone, By::Program));
        door.gate.devices.allow_waiting("n1.programs").unwrap();
        let site = door.gate.web.config().allowed_origin;
        let mark = nb_providers::AGENT_BROWSER_MARK;
        for sent in [&SPOOF[..], &SPOOF[..1], &[("origin", &site), ("x-nb-pair-token", "x")], &[("x-nb-pair-token", "x")], &[(mark, "x")]] {
            let seen = door.ask(Method::POST, "/api/threads/t/send", sent).await;
            assert!(!seen.let_in, "{sent:?}");
            assert_eq!((seen.who.as_str(), seen.from.as_str(), seen.agent), ("", "", false), "{sent:?}");
        }
        // `tailscale serve` does know who asks, also when that person may not come in.
        let seen = door.ask(Method::GET, &format!("/{}/api/threads", way_in()), &SPOOF).await;
        assert_eq!((seen.who.as_str(), seen.from.as_str()), ("owner@example.com", "Owner's iPhone"));
    }

    #[tokio::test]
    async fn someone_without_a_key_does_not_count_as_let_in() {
        let door = Door::new();
        let seen = door.ask(Method::POST, "/api/threads/t/send", &[]).await;
        assert_eq!((seen.status, seen.let_in), (401, false));
        let seen = door.ask(Method::POST, "/api/threads/t/send", &[(access_key::HEADER, "wrong")]).await;
        assert_eq!((seen.status, seen.let_in), (401, false));
        let seen = door.ask(Method::POST, "/api/threads/t/send", &[(access_key::HEADER, own_key())]).await;
        assert_eq!((seen.status, seen.let_in), (200, true));
        let seen = door.ask(Method::GET, "/api/threads", &[(access_key::HEADER, nb_providers::agent_key())]).await;
        assert!(seen.let_in && seen.agent, "an agent's key is an agent's work");
    }

    /// The owner of this computer passes on the old address of a phone, without the way in.
    #[tokio::test]
    async fn an_address_from_before_the_keys_does_not_count_as_let_in() {
        let status = tailnet_status().await;
        let Some(login) = login_of(&status, &status["Self"]) else { return };
        let door = Door::new();
        let seen = door.ask(Method::POST, "/api/key/ask", &[("x-forwarded-for", "100.64.0.9"), ("tailscale-user-login", &login)]).await;
        assert_eq!((seen.status, seen.let_in, seen.from.as_str()), (403, false, ""));
    }

    #[tokio::test]
    async fn a_company_sign_in_comes_after_the_key_and_does_not_stop_anyone_from_getting_one() {
        let door = Door::new();
        let closed = async {
            let threads = "/api/threads";
            assert_eq!(door.ask(Method::GET, threads, &[]).await.status, 401, "a stranger isn't told about the company");
            let seen = door.ask(Method::GET, threads, &[(access_key::HEADER, own_key())]).await;
            assert!(seen.status == 403 && seen.answer.contains("company_sign_in") && seen.let_in);
            for path in ["/api/key/ask", "/api/key/redeem", "/api/key/open"] {
                assert_eq!(door.ask(Method::POST, path, &[]).await.status, 200, "{path}");
            }
            for path in ["/api/company/sign-in", "/api/devices/link"] {
                assert_eq!(door.ask(Method::POST, path, &[]).await.status, 401, "{path}");
                assert_eq!(door.ask(Method::POST, path, &[(access_key::HEADER, own_key())]).await.status, 200, "{path}");
            }
            let linked = link("dev_phone");
            let seen = door.ask(Method::GET, threads, &[(crate::link::LINKED, &linked)]).await;
            assert!(seen.status == 403 && seen.answer.contains("company_sign_in"), "a linked device waits as well");
            let site = door.gate.web.config().allowed_origin;
            door.gate.web.configure(Some(true), None).unwrap();
            let (token, _) = door.gate.web.create_token("Laptop", &web_pairing::Scope::ALL, 1).unwrap();
            let seen = door.ask(Method::GET, threads, &[("origin", &site), ("x-nb-pair-token", &token)]).await;
            assert!(seen.status == 403 && seen.answer.contains("company_sign_in"), "and so does a paired website");
        };
        crate::company::CLOSED_HERE.scope((), closed).await;
    }
}
