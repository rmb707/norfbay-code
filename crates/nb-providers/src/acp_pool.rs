//! Connection pool for ACP agents that can run many sessions in one process.
//!
//! Verified multi-session agents (Antigravity, Grok) share one long-lived process per compatible
//! `PoolKey`, multiplexing JSON-RPC requests, `session/update` notifications, permission questions,
//! elicitations and terminals strictly by `sessionId`.
//!
//! Security invariants:
//! - Chats with different agents, accounts, program versions, sandbox rules, trust levels
//!   (own copy vs stranger's copy) or computers NEVER share a process.
//! - Stranger's copies and remote/container (`away`) chats never share a process at all.
//! - Per-chat tickets and caller identity variables NEVER appear in a shared process's
//!   environment; each session receives its own MCP server config + ticket in `session/new`
//!   (`session/resume` / `session/load`).
//! - Every inbound notification and server->client request is routed strictly by `sessionId`.
//!   Any request with a missing or unknown `sessionId` is refused immediately, never guessed.
//! - Cancelling, closing or compacting works per session without disturbing sibling sessions.
//!   Idle sessions are closed and empty programs exit.

use crate::acp::{Answer, Launch, hello, refused};
use crate::acp_offers::Offer;
use crate::cli_process::{CliProcess, command_for, guard};
use crate::types::ModelRequest;
use anyhow::{Result, anyhow, bail};
use nb_core::agents::AgentCommand;
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::sync::{Notify, OnceCell, mpsc, oneshot};
use tokio::task::JoinHandle;

/// Default maximum concurrent/open sessions per shared ACP process.
/// Chosen from measured scaling curves (1..512 concurrent streaming sessions in one process):
/// time-to-first-word p95 stays flat through 128 sessions (~0.03 MB/session incremental),
/// keeping 200 chats in 2 processes while bounding crash blast radius and lifetime session
/// accumulation in agents without `session/close` (Muse).
pub(crate) const DEFAULT_MAX_SESSIONS_PER_PROCESS: usize = 128;

/// Default idle TTL before an unused warm session is closed via `session/close` and dropped.
const DEFAULT_IDLE_SESSION_TTL: Duration = Duration::from_secs(60);

/// Default grace period after sending `session/cancel` to wait for the agent's `session/prompt`
/// response before marking the shared process as draining/poisoned.
const DEFAULT_CANCEL_WAIT: Duration = Duration::from_secs(5);

/// How long `initialize` may take on a newly spawned pooled process.
const INIT_TIMEOUT: Duration = Duration::from_secs(120);

/// Per-caller environment variables that MUST NEVER sit in a shared ACP process environment.
/// Note: `NB_CODE_BY_AGENT` is intentionally preserved so agent-spawned commands remain
/// distinguishable from the person's own commands.
pub(crate) const FORBIDDEN_SHARED_ENVS: [&str; 8] = [
    "NB_CODE_THREAD_ID",
    "NB_CODE_LANE_ID",
    crate::tools_ticket::VARIABLE,
    crate::tools_ticket::SANDBOX,
    "NB_CODE_ONLY_READS",
    "NB_CODE_ONLY_LOOKS",
    "NB_CODE_FROM_OUTSIDE",
    "NB_CODE_ONLY_ANSWERS",
];

/// Whether ACP multi-session pooling is turned on.
/// Turned off cleanly via `NB_ACP_POOL=0` or `harness.acp_pool = false` in `settings.json`.
pub(crate) fn enabled() -> bool {
    let env_val = std::env::var("NB_ACP_POOL").ok();
    enabled_from(env_val.as_deref(), &nb_core::load_user_settings().harness.others)
}

fn enabled_from(env_val: Option<&str>, harness_others: &serde_json::Map<String, Value>) -> bool {
    if let Some(raw) = env_val {
        let v = raw.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "0" | "false" | "off" | "no") {
            return false;
        }
        if matches!(v.as_str(), "1" | "true" | "on" | "yes") {
            return true;
        }
    }
    harness_others.get("acp_pool").and_then(Value::as_bool).unwrap_or(true)
}

/// Maximum sessions allowed on a single shared process.
pub(crate) fn max_sessions_per_process() -> usize {
    if let Ok(raw) = std::env::var("NB_ACP_POOL_MAX_SESSIONS")
        && let Ok(n) = raw.trim().parse::<usize>()
    {
        return n.clamp(1, 512);
    }
    nb_core::load_user_settings()
        .harness
        .others
        .get("acp_pool_max_sessions")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 512))
        .unwrap_or(DEFAULT_MAX_SESSIONS_PER_PROCESS)
}

/// How long an idle session stays warm before being closed.
pub(crate) fn idle_session_ttl() -> Duration {
    if let Ok(raw) = std::env::var("NB_ACP_POOL_IDLE_MS")
        && let Ok(ms) = raw.trim().parse::<u64>()
    {
        return Duration::from_millis(ms.max(10));
    }
    DEFAULT_IDLE_SESSION_TTL
}

/// How long to wait in the background after `session/cancel` for `session/prompt` to answer
/// before marking the shared process as draining (no new sessions, ends once siblings finish).
pub(crate) fn cancel_wait_timeout() -> Duration {
    if let Ok(raw) = std::env::var("NB_ACP_POOL_CANCEL_WAIT_MS")
        && let Ok(ms) = raw.trim().parse::<u64>()
    {
        return Duration::from_millis(ms.max(20));
    }
    DEFAULT_CANCEL_WAIT
}

/// Whether a turn on `provider` (and optional `ctx`) will share a pooled ACP process rather than
/// starting a heavy process of its own. Used by `nb-daemon`'s resource governor so pooled turns do
/// not queue behind the heavy-CLI per-process permit limit.
///
/// Must match `PoolKey::for_turn`: turns without a `ToolContext` always get a dedicated process.
pub fn is_pooled(provider: &ProviderInstanceConfig, ctx: Option<&crate::ToolContext>) -> bool {
    let Some(ctx) = ctx else { return false };
    if !enabled() || !supports_pooling(&provider.driver) {
        return false;
    }
    !(ctx.has_strangers_files() || ctx.is_from_outside() || ctx.away.is_some())
}

/// The turns that work in one program with this one, as the limiter counts them, and how many it takes.
pub(crate) fn share_group(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    ctx: Option<&crate::ToolContext>,
) -> Option<(String, usize)> {
    let ctx = ctx.filter(|_| is_pooled(provider, ctx))?;
    Some((format!("acp {} {}", provider.id, sandbox_rules_fingerprint(ctx, &req.cwd)), max_sessions_per_process()))
}

pub(crate) fn may_share(provider: &ProviderInstanceConfig) -> bool {
    enabled() && supports_pooling(&provider.driver)
}

/// Number of currently live pooled ACP agent processes across all pool keys.
pub fn pooled_process_count() -> usize {
    pool_lock().conns.values().map(Vec::len).sum()
}

/// Which ACP drivers have been verified to run multiple concurrent sessions in different folders
/// inside one process without mixing state, and to stop work cleanly per session.
/// - Antigravity (1.6.1): YES (concurrent, session/resume, session/close, HTTP MCP, kills sleep on
///   session/cancel in 16ms and kills its own background tasks on session/close)
/// - Grok (1.0.116): YES (concurrent, session/resume, session/close, HTTP MCP, kills sleep on
///   session/cancel in 6ms and kills its own background tasks on session/close)
/// - Muse Code (1.5.5): NO — lacks `session/close`, and real-Mac testing proved idle `session/cancel`
///   does NOT stop a running background workflow (it continued and wrote its output 23.5s later).
///   Stays on a dedicated process so stopping a chat always stops its workflows.
/// - Cursor (2026.12.23): NO (refuses a second folder with `-32600 Workspace Trust Required`,
///   takes `--model` on CLI, lacks session/resume and session/close) -> dedicated process
/// - User-added `AcpAgent`: unverified third-party CLIs -> dedicated process
pub(crate) fn supports_pooling(driver: &ProviderDriverKind) -> bool {
    matches!(driver, ProviderDriverKind::AntigravityAcp | ProviderDriverKind::GrokAcp)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CopyTrust {
    OwnCopy,
    StrangersCopy,
}

/// Identity key deciding which turns may share one ACP process.
/// Covers: agent, account, program version, sandbox rules, own vs stranger's copy, computer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PoolKey {
    pub driver: String,
    pub provider_id: String,
    pub account_fingerprint: String,
    pub program_path: PathBuf,
    pub program_version: (u64, i128),
    pub args: Vec<String>,
    pub sandbox_rules: String,
    pub copy_trust: CopyTrust,
    pub computer: String,
}

impl PoolKey {
    /// Returns `Some(PoolKey)` when this turn is eligible to share a pooled ACP process,
    /// or `None` when it must use a dedicated one-shot process.
    pub(crate) fn for_turn(
        provider: &ProviderInstanceConfig,
        launch: &Launch<'_>,
        req: &ModelRequest,
        ctx: Option<&crate::ToolContext>,
    ) -> Option<Self> {
        if !enabled() || !supports_pooling(&provider.driver) || launch.added.is_some() {
            return None;
        }
        let ctx = ctx?;
        // Stranger's copies, outside-requested turns, and remote/container chats never share a program.
        if ctx.has_strangers_files() || ctx.is_from_outside() || ctx.away.is_some() {
            return None;
        }
        Some(Self::build(provider, launch, req, ctx))
    }

    /// Pure key builder (also used by tests to assert every isolation dimension produces a distinct key).
    pub(crate) fn build(provider: &ProviderInstanceConfig, launch: &Launch<'_>, req: &ModelRequest, ctx: &crate::ToolContext) -> Self {
        let program_path = std::fs::canonicalize(&launch.program).unwrap_or_else(|_| launch.program.clone());
        let program_version = program_version_stamp(&program_path);
        let account_fingerprint = account_fingerprint(provider, &launch.envs);
        let copy_trust = if ctx.has_strangers_files() || ctx.is_from_outside() { CopyTrust::StrangersCopy } else { CopyTrust::OwnCopy };
        let computer = match &ctx.away {
            None => "local".to_string(),
            Some(away) => format!("away:{}:{}:{:?}", away.label, away.name, away.kind),
        };
        let sandbox_rules = sandbox_rules_fingerprint(ctx, &req.cwd);
        Self {
            driver: format!("{:?}", provider.driver),
            provider_id: provider.id.clone(),
            account_fingerprint,
            program_path,
            program_version,
            args: launch.args.clone(),
            sandbox_rules,
            copy_trust,
            computer,
        }
    }
}

fn program_version_stamp(path: &Path) -> (u64, i128) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (0, 0);
    };
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i128);
    (meta.len(), mtime)
}

fn account_fingerprint(provider: &ProviderInstanceConfig, envs: &[(String, String)]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(provider.id.as_bytes());
    hasher.update(b"\0");
    if let Some(home) = &provider.home_path {
        hasher.update(home.as_bytes());
    }
    hasher.update(b"\0");
    if let Some(url) = &provider.base_url {
        hasher.update(url.as_bytes());
    }
    hasher.update(b"\0");
    if let Some(key_ref) = &provider.api_key_ref {
        hasher.update(key_ref.as_bytes());
    }
    hasher.update(b"\0");
    let sorted: BTreeMap<&str, &str> = envs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    for (k, v) in &sorted {
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
        hasher.update(b"\0");
    }
    // Stamp file-backed credential metadata (size + mtime only, never reading secret contents) so
    // running `agy login` or `grok login` in a terminal to switch accounts rolls new turns onto a
    // fresh pooled process automatically.
    for path in auth_stamp_paths(&provider.driver, &sorted) {
        hasher.update(b"auth:");
        hasher.update(path.to_string_lossy().as_bytes());
        hasher.update(b"=");
        let (len, mtime) = program_version_stamp(&path);
        hasher.update(len.to_le_bytes());
        hasher.update(mtime.to_le_bytes());
        hasher.update(b"\0");
    }
    hex::encode(&hasher.finalize()[..16])
}

fn auth_stamp_paths(driver: &ProviderDriverKind, envs: &BTreeMap<&str, &str>) -> Vec<PathBuf> {
    let env_or_home = |var: &str, default_rel: &str| -> Option<PathBuf> {
        if let Some(val) = envs.get(var).copied().filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(val));
        }
        if let Ok(val) = std::env::var(var)
            && !val.trim().is_empty()
        {
            return Some(PathBuf::from(val));
        }
        std::env::home_dir().map(|h| h.join(default_rel))
    };
    match driver {
        ProviderDriverKind::AntigravityAcp => {
            let Some(gemini_dir) = env_or_home("GEMINI_HOME", ".gemini") else { return Vec::new() };
            let mut out = Vec::with_capacity(6);
            for sub in ["antigravity-acp", "antigravity-cli"] {
                let dir = gemini_dir.join(sub);
                for file in ["antigravity-oauth-token", "antigravity-oauth-token-unified", "antigravity-oauth-token-unified-session"] {
                    out.push(dir.join(file));
                }
            }
            out
        }
        ProviderDriverKind::GrokAcp => {
            let Some(grok_dir) = env_or_home("GROK_HOME", ".grok") else { return Vec::new() };
            vec![grok_dir.join("auth.json")]
        }
        _ => Vec::new(),
    }
}

fn sandbox_rules_fingerprint(ctx: &crate::ToolContext, cwd: &str) -> String {
    if ctx.has_full_access() && !ctx.is_confined() {
        return "full_access:off".to_string();
    }
    let canon_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| PathBuf::from(cwd));
    let mcp_ports: Vec<u16> = ctx
        .mcp
        .iter()
        .flat_map(|servers| servers.list())
        .filter_map(|server| server.url)
        .flat_map(|url| crate::local_ports::named_in(&url).collect::<Vec<_>>())
        .collect();
    let seal = ctx.seal.as_ref().map(|s| format!("only_looks={},closed={:?}", s.only_looks, s.closed)).unwrap_or_default();
    format!(
        "full_access={};sandbox={};mcp_ports={:?};seal={};cwd={}",
        ctx.has_full_access(),
        ctx.sandbox_setup(),
        mcp_ports,
        seal,
        canon_cwd.display()
    )
}

/// Capabilities learned once during `initialize` on a pooled process.
#[derive(Clone, Debug)]
pub(crate) struct InitInfo {
    pub about: Value,
    pub takes_images: bool,
    pub can_close: bool,
    pub can_resume: bool,
    pub can_load: bool,
    pub is_copilot: bool,
}

impl InitInfo {
    fn from_about(about: Value) -> Self {
        let can = &about["agentCapabilities"];
        let takes_images = about.pointer("/agentCapabilities/promptCapabilities/image") == Some(&Value::Bool(true));
        let can_close = can["sessionCapabilities"]["close"].is_object() || can["session_capabilities"]["close"].is_object();
        let can_resume = can["sessionCapabilities"]["resume"].is_object() || can["session_capabilities"]["resume"].is_object();
        let can_load = can["loadSession"] == true || can["load_session"] == true || can["loadSession"].is_null();
        let is_copilot = about["agentInfo"]["name"] == "Copilot";
        Self { about, takes_images, can_close, can_resume, can_load, is_copilot }
    }
}

/// Inbound message routed to one specific session.
#[derive(Debug)]
pub(crate) enum SessionMsg {
    Notification { method: String, params: Value },
    Request { id: Value, method: String, params: Value },
    ProcessDied,
}

/// Saved per-session state kept while a session sits idle between turns on the same process.
pub(crate) struct IdleSessionState {
    pub cwd: PathBuf,
    pub mcp_fingerprint: String,
    pub offers: Vec<Offer>,
    pub commands: Vec<AgentCommand>,
    pub counted_before: Option<Value>,
}

enum SessionSlotState {
    Active { event_tx: mpsc::UnboundedSender<SessionMsg> },
    Cancelling { generation: u64 },
    Idle { since: Instant, saved: IdleSessionState },
}

struct SessionSlot {
    owner_chat: Option<String>,
    state: SessionSlotState,
}

enum PendingKind {
    Normal,
    NewSession { owner_chat: Option<String>, event_tx: mpsc::UnboundedSender<SessionMsg> },
}

struct PendingRpc {
    reply: oneshot::Sender<Answer>,
    kind: PendingKind,
}

struct ConnState {
    pending_rpc: HashMap<u64, PendingRpc>,
    /// RPC ids of currently in-flight `session/prompt` calls on this connection.
    in_flight_prompts: HashSet<u64>,
    sessions: HashMap<String, SessionSlot>,
    /// Number of callers currently opening a session (before `session_id` is inserted into `sessions`).
    reserved_openers: usize,
    /// Total sessions ever opened on this process (used to retire no-close agents after cap).
    total_sessions_opened: usize,
    /// Once true, no new sessions are placed on this connection and idle sessions are closed immediately.
    draining: bool,
    dead: bool,
    /// True when the shared process exited on its own (`cli.next()` hit EOF while NB Code had NOT
    /// requested shutdown), distinguishing an external kill/crash from a normal pool teardown.
    unsolicited_exit: bool,
    dead_notes: String,
    /// Cached `can_close` flag once initialized so synchronous drop/reaper knows whether to send `session/close`.
    can_close: bool,
}

impl ConnState {
    fn open_load(&self) -> usize {
        self.sessions.len() + self.reserved_openers
    }

    fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.reserved_openers == 0
    }
}

pub(crate) struct SharedConn {
    id: u64,
    key: PoolKey,
    stdin_tx: mpsc::UnboundedSender<String>,
    init: OnceCell<std::result::Result<Arc<InitInfo>, String>>,
    next_id: AtomicU64,
    state: Mutex<ConnState>,
    /// Wakes the single reaper task (`notify_one()` stores a permit so wake-ups between lock drop
    /// and `.notified().await` are never lost).
    state_changed: Notify,
    /// Wakes background cancel-verification tasks whenever a `session/prompt` RPC answers or dies.
    prompt_settled: Notify,
    /// Wakes `acquire()` callers waiting for a previous turn's `Cancelling` slot on the same
    /// `resume_id` to finish settling or draining before opening/resuming the new reply.
    cancel_finished: Notify,
    /// Wakes turns in `confirm_still_alive()` as soon as the shared process exits (either
    /// unsolicited external kill or normal NB Code shutdown).
    unsolicited_died: Notify,
    notes_snapshot: Mutex<String>,
    /// Counters for observability and security tests.
    rejected_unknown_session: AtomicUsize,
    shutdown_requested: AtomicBool,
    reader_handle: Mutex<Option<JoinHandle<()>>>,
    reaper_handle: Mutex<Option<JoinHandle<()>>>,
    /// Keeps the process alive until `shutdown_now` or drop; moved into reader task at start.
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
}

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CANCEL_GEN: AtomicU64 = AtomicU64::new(1);
static REJECTED_UNKNOWN_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Global count of inbound requests/notifications rejected for unknown/missing `sessionId`.
#[cfg(test)]
pub(crate) fn rejected_unknown_session_count() -> usize {
    REJECTED_UNKNOWN_TOTAL.load(Ordering::Relaxed)
}

struct PoolRegistry {
    conns: HashMap<PoolKey, Vec<Arc<SharedConn>>>,
}

static POOL: LazyLock<Mutex<PoolRegistry>> = LazyLock::new(|| Mutex::new(PoolRegistry { conns: HashMap::new() }));

fn pool_lock() -> MutexGuard<'static, PoolRegistry> {
    POOL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Number of currently live pooled processes for one provider id (safe for parallel tests).
#[cfg(test)]
pub(crate) fn live_process_count_for_provider(provider_id: &str) -> usize {
    pool_lock().conns.iter().filter(|(k, _)| k.provider_id == provider_id).map(|(_, v)| v.len()).sum()
}

/// Number of `pool.conns` keys currently retained for one provider id (asserts empty Vec cleanup).
#[cfg(test)]
pub(crate) fn pool_conns_key_count_for_provider(provider_id: &str) -> usize {
    pool_lock().conns.keys().filter(|k| k.provider_id == provider_id).count()
}

/// Number of `SPAWN_GATES` entries currently retained for one provider id (asserts gate cleanup).
#[cfg(test)]
pub(crate) fn spawn_gates_count_for_provider(provider_id: &str) -> usize {
    SPAWN_GATES.lock().unwrap_or_else(PoisonError::into_inner).keys().filter(|k| k.provider_id == provider_id).count()
}

/// Gracefully shuts down all pooled processes belonging to one provider id (safe for parallel tests).
#[cfg(test)]
pub(crate) async fn shutdown_provider(provider_id: &str) {
    let conns: Vec<Arc<SharedConn>> = {
        let mut pool = pool_lock();
        let keys: Vec<PoolKey> = pool.conns.keys().filter(|k| k.provider_id == provider_id).cloned().collect();
        keys.into_iter().filter_map(|k| pool.conns.remove(&k)).flatten().collect()
    };
    for conn in &conns {
        let sids: Vec<String> = conn.lock_state().sessions.keys().cloned().collect();
        for sid in sids {
            conn.send_close_if_supported(&sid);
        }
        conn.shutdown_now();
    }
    for conn in conns {
        let reader = conn.reader_handle.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(handle) = reader {
            let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
        }
    }
}

/// Neutral empty directory used as process `current_dir` for unconfined shared processes so the
/// shared process never holds a directory handle on any chat's ephemeral worktree.
fn neutral_cwd() -> PathBuf {
    let dir = nb_core::agent_registry::agents_dir().join("empty");
    let _ = std::fs::create_dir_all(&dir);
    if dir.is_dir() { dir } else { std::env::temp_dir() }
}

impl SharedConn {
    fn lock_state(&self) -> MutexGuard<'_, ConnState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn is_dead(&self) -> bool {
        self.lock_state().dead
    }

    pub(crate) fn last_notes(&self) -> String {
        let st = self.lock_state();
        if !st.dead_notes.is_empty() {
            return st.dead_notes.clone();
        }
        drop(st);
        self.notes_snapshot.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn send_json(&self, value: &Value) -> bool {
        self.stdin_tx.send(format!("{value}\n")).is_ok()
    }

    /// Sends a JSON-RPC request and returns `(request_id, response_rx)`.
    fn start_rpc(&self, method: &str, params: Value, kind: PendingKind) -> Result<(u64, oneshot::Receiver<Answer>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let is_prompt = method == "session/prompt";
        {
            let mut st = self.lock_state();
            if st.dead {
                bail!("it exited before it answered");
            }
            st.pending_rpc.insert(id, PendingRpc { reply: tx, kind });
            if is_prompt {
                st.in_flight_prompts.insert(id);
            }
        }
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if !self.send_json(&msg) {
            let mut st = self.lock_state();
            st.pending_rpc.remove(&id);
            if is_prompt {
                st.in_flight_prompts.remove(&id);
            }
            bail!("it exited before it answered");
        }
        Ok((id, rx))
    }

    /// Awaits one JSON-RPC request with a timeout (used for `initialize` and setup calls).
    async fn rpc_timeout(&self, method: &str, params: Value, kind: PendingKind, limit: Duration) -> Result<Answer> {
        let (id, rx) = self.start_rpc(method, params, kind)?;
        match tokio::time::timeout(limit, rx).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(_)) => bail!("it exited before it answered"),
            Err(_) => {
                self.lock_state().pending_rpc.remove(&id);
                bail!("it did not answer in time");
            }
        }
    }

    /// Initializes the shared connection exactly once; concurrent callers share the single init RPC.
    async fn ensure_initialized(self: &Arc<Self>) -> Result<Arc<InitInfo>> {
        let conn = self.clone();
        // In a task of its own: when the chat that began is stopped, the next one must not greet the program again.
        let greeted = tokio::spawn(async move { conn.init.get_or_init(|| conn.greet()).await.clone() });
        let res = greeted.await?;
        match res {
            Ok(info) => Ok(info),
            Err(msg) => {
                // Failed init: drop this connection from the pool so subsequent calls can start fresh.
                remove_conn_from_pool(&self.key, self.id);
                self.shutdown_now();
                Err(anyhow!("{msg}"))
            }
        }
    }

    async fn greet(&self) -> std::result::Result<Arc<InitInfo>, String> {
        let answer =
            self.rpc_timeout("initialize", hello(false), PendingKind::Normal, INIT_TIMEOUT).await.map_err(|error| error.to_string())?;
        let answer = answer.map_err(|error| refused(error).to_string())?;
        match answer["protocolVersion"].as_u64() {
            None | Some(1) => {
                let info = Arc::new(InitInfo::from_about(answer));
                self.lock_state().can_close = info.can_close;
                Ok(info)
            }
            Some(other) => Err(format!(
                "it speaks version {other} of the agent protocol, and NB Code speaks version 1. An older version of the agent may work."
            )),
        }
    }

    /// Sends `session/cancel` for ONLY `session_id` (never affects any other session).
    pub(crate) fn send_cancel(&self, session_id: &str) {
        let _ = self.send_json(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id }
        }));
    }

    /// Sends `session/close` for ONLY `session_id` when supported by the agent.
    /// Real-Mac probes showed Antigravity 1.6.1 and Grok 1.0.116 end their own background tasks on
    /// `session/close`, while intentionally detached commands (`nohup ... &`, parent 1) survive —
    /// matching `ProcessTree` so user-requested dev servers stay up.
    fn send_close_if_supported(&self, session_id: &str) {
        self.send_close(&self.lock_state(), session_id);
    }

    /// The same for whoever has just let go of the session. While they hold the lock, nobody can open it again, so this
    /// can't end what the next reply opens.
    fn send_close(&self, st: &ConnState, session_id: &str) {
        if st.can_close {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let _ = self.send_json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "session/close",
                "params": { "sessionId": session_id }
            }));
        }
    }

    /// Replies to an inbound server->client JSON-RPC request.
    pub(crate) fn send_reply(&self, message: Value) {
        let _ = self.send_json(&message);
    }

    /// Requests orderly shutdown of this connection and removes it from the pool.
    fn shutdown_now(&self) {
        if self.shutdown_requested.swap(true, Ordering::SeqCst) {
            return;
        }
        remove_conn_from_pool(&self.key, self.id);
        if let Some(tx) = self.shutdown_tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = tx.send(());
        }
        self.state_changed.notify_one();
        self.prompt_settled.notify_waiters();
        self.cancel_finished.notify_waiters();
        self.unsolicited_died.notify_waiters();
    }

    /// Immediately marks this connection `draining`, removes it from `POOL` so no future turn can
    /// pick it, closes all idle sessions, and ends the process once active siblings finish.
    fn drain_and_remove(&self) {
        remove_conn_from_pool(&self.key, self.id);
        {
            let mut st = self.lock_state();
            st.draining = true;
            let idle_sids: Vec<String> = st
                .sessions
                .iter()
                .filter(|(_, slot)| matches!(slot.state, SessionSlotState::Idle { .. }))
                .map(|(k, _)| k.clone())
                .collect();
            for sid in &idle_sids {
                st.sessions.remove(sid);
                self.send_close(&st, sid);
            }
        }
        self.cancel_finished.notify_waiters();
        self.state_changed.notify_one();
        self.shutdown_if_empty();
    }

    /// Checks whether the connection is empty and, if so, atomically removes it from the pool
    /// and shuts down the child process.
    fn shutdown_if_empty(&self) {
        let mut pool = pool_lock();
        let should_stop = {
            let mut st = self.lock_state();
            if st.is_empty() && !st.dead {
                st.draining = true;
                true
            } else {
                false
            }
        };
        if should_stop {
            if let Some(list) = pool.conns.get_mut(&self.key) {
                list.retain(|c| c.id != self.id);
                if list.is_empty() {
                    pool.conns.remove(&self.key);
                }
            }
            drop(pool);
            self.shutdown_now();
        }
    }

    /// Reader task: owns the `CliProcess`, writes queued stdin lines (already handled by `CliProcess`),
    /// reads stdout lines, and routes every message strictly by `id` or `sessionId`.
    async fn run_reader(
        conn: Arc<SharedConn>,
        mut cli: CliProcess,
        mut stdin_rx: mpsc::UnboundedReceiver<String>,
        mut shutdown_rx: oneshot::Receiver<()>,
    ) {
        let mut shut_down = false;
        let pid = cli.id();
        loop {
            tokio::select! {
                biased;
                _ = &mut shutdown_rx => {
                    // Flush any already-queued `session/cancel` or `session/close` frames before
                    // closing stdin so the agent receives them prior to EOF.
                    while let Ok(line) = stdin_rx.try_recv() {
                        cli.send(line);
                    }
                    shut_down = true;
                    break;
                }
                maybe_line = stdin_rx.recv() => {
                    if let Some(line) = maybe_line {
                        cli.send(line);
                        // Drain any immediately queued lines without yielding.
                        while let Ok(more) = stdin_rx.try_recv() {
                            cli.send(more);
                        }
                    } else {
                        shut_down = true;
                        break;
                    }
                }
                next = cli.next() => {
                    match next {
                        Ok(Some(msg)) => conn.dispatch_inbound(msg),
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        }
        let unsolicited = !shut_down && !conn.shutdown_requested.load(Ordering::SeqCst);
        let notes = if shut_down { String::new() } else { cli.last_notes().await };
        if !notes.is_empty() {
            *conn.notes_snapshot.lock().unwrap_or_else(PoisonError::into_inner) = notes.clone();
        }
        // Mark dead, remove from pool, fail all pending RPCs, and notify all active sessions
        // BEFORE `cli.stop_with_helpers().await` so turns in `confirm_still_alive()` wake up
        // immediately on unsolicited exit rather than waiting for process teardown.
        remove_conn_from_pool(&conn.key, conn.id);
        let (pending, sessions) = {
            let mut st = conn.lock_state();
            // An agent can answer all its prompts before it ends, so what counts is who still listens to it.
            let replies = st.sessions.values().filter(|slot| matches!(slot.state, SessionSlotState::Active { .. })).count();
            let (agent, provider) = (&conn.key.driver, &conn.key.provider_id);
            if unsolicited {
                // 129, 130 and 143 are the signals HUP, INT and TERM. 0 is an agent that ended by itself or lost its input.
                let how = cli.how_it_ended().map_or_else(|| "it closed its output".into(), |status| status.to_string());
                tracing::warn!(conn_id = conn.id, ?pid, %agent, %provider, replies, %how, "a shared agent program ended, and NB Code did not ask for it");
            } else {
                tracing::info!(conn_id = conn.id, ?pid, %agent, %provider, replies, "NB Code ends a shared agent program");
            }
            st.dead = true;
            st.draining = true;
            if unsolicited {
                st.unsolicited_exit = true;
            }
            st.dead_notes = notes.clone();
            st.in_flight_prompts.clear();
            let pending: Vec<PendingRpc> = st.pending_rpc.drain().map(|(_, v)| v).collect();
            let sessions: Vec<SessionSlot> = st.sessions.drain().map(|(_, v)| v).collect();
            (pending, sessions)
        };
        drop(pending); // Dropping oneshot senders wakes waiters with RecvError -> ProcessDied.
        for slot in sessions {
            match slot.state {
                SessionSlotState::Active { event_tx } => {
                    let _ = event_tx.send(SessionMsg::ProcessDied);
                }
                SessionSlotState::Idle { .. } | SessionSlotState::Cancelling { .. } => {}
            }
        }
        conn.state_changed.notify_one();
        conn.prompt_settled.notify_waiters();
        conn.cancel_finished.notify_waiters();
        conn.unsolicited_died.notify_waiters();
        // Use `stop_with_helpers()` so direct children still in the shared program's process group
        // end with the program (as today), while intentionally detached commands (own group,
        // parent 1, such as user-requested dev servers) stay alive.
        cli.stop_with_helpers().await;
    }

    /// Background verifier spawned when an active turn is cancelled (`PooledHandle::drop` or
    /// `close_now` while a prompt is still open). Waits up to `cancel_wait_timeout()` for the agent
    /// to finish the cancelled `session/prompt` RPC. Only ever removes a slot whose cancelling
    /// generation still matches `cancel_gen`, so a subsequent turn can never be clobbered.
    async fn verify_cancel_settled(conn: Arc<SharedConn>, sid: String, in_flight: Vec<u64>, cancel_gen: u64) {
        let deadline = tokio::time::Instant::now() + cancel_wait_timeout();
        let mut settled = false;
        loop {
            let notified = conn.prompt_settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let st = conn.lock_state();
                if st.dead || in_flight.iter().all(|id| !st.in_flight_prompts.contains(id)) {
                    settled = true;
                    break;
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                break;
            }
        }
        if settled {
            {
                let mut st = conn.lock_state();
                let matches_ours = st
                    .sessions
                    .get(&sid)
                    .is_some_and(|slot| matches!(slot.state, SessionSlotState::Cancelling { generation } if generation == cancel_gen));
                // Queue `session/close` on stdin strictly BEFORE anyone can resume `sid`, so it can never
                // arrive after the new `session/resume`.
                if matches_ours && st.sessions.remove(&sid).is_some() {
                    conn.send_close(&st, &sid);
                }
            }
            conn.cancel_finished.notify_waiters();
            conn.state_changed.notify_one();
            conn.shutdown_if_empty();
        } else {
            tracing::warn!(
                conn_id = conn.id,
                session_id = %sid,
                "ACP agent did not answer cancelled session/prompt in time; draining shared process"
            );
            remove_conn_from_pool(&conn.key, conn.id);
            {
                let mut st = conn.lock_state();
                st.draining = true;
                for id in &in_flight {
                    st.in_flight_prompts.remove(id);
                    st.pending_rpc.remove(id);
                }
                let mut sids = Vec::new();
                let matches_ours = st
                    .sessions
                    .get(&sid)
                    .is_some_and(|slot| matches!(slot.state, SessionSlotState::Cancelling { generation } if generation == cancel_gen));
                if matches_ours && st.sessions.remove(&sid).is_some() {
                    sids.push(sid);
                }
                // Evict all idle sessions immediately so this poisoned process only waits for active siblings.
                let idle_sids: Vec<String> = st
                    .sessions
                    .iter()
                    .filter(|(_, slot)| matches!(slot.state, SessionSlotState::Idle { .. }))
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in idle_sids {
                    st.sessions.remove(&k);
                    sids.push(k);
                }
                for sid in &sids {
                    conn.send_close(&st, sid);
                }
            }
            conn.cancel_finished.notify_waiters();
            conn.state_changed.notify_one();
            conn.shutdown_if_empty();
        }
    }

    /// Routes one JSON-RPC message from the agent process.
    fn dispatch_inbound(&self, msg: Value) {
        let method = msg["method"].as_str();
        // 1. JSON-RPC Response (no method, numeric id) -> route strictly to matching RPC caller.
        if method.is_none() {
            if let Some(id) = msg["id"].as_u64() {
                let error = &msg["error"];
                let answer: Answer = if error.is_null() { Ok(msg["result"].clone()) } else { Err(error.clone()) };
                let (pending, was_prompt, abandoned_sid, inserted_sid) = {
                    let mut st = self.lock_state();
                    let was_prompt = st.in_flight_prompts.remove(&id);
                    let pending = st.pending_rpc.remove(&id);
                    let mut abandoned_sid = None;
                    let mut inserted_sid = None;
                    // For `session/new`, register the new session atomically BEFORE reading the next
                    // stdout line so zero immediate `session/update` notifications can ever be missed.
                    // If the caller already dropped while `session/new` was in flight (`reply` or
                    // `event_tx` closed), do NOT insert the orphan; close it immediately instead.
                    let reply = if let Some(PendingRpc { kind: PendingKind::NewSession { owner_chat, event_tx }, reply }) = pending {
                        if let Ok(ref val) = answer
                            && let Some(sid) = val["sessionId"].as_str().filter(|s| !s.is_empty())
                        {
                            if reply.is_closed() || event_tx.is_closed() {
                                abandoned_sid = Some(sid.to_string());
                            } else {
                                st.sessions
                                    .insert(sid.to_string(), SessionSlot { owner_chat, state: SessionSlotState::Active { event_tx } });
                                st.total_sessions_opened += 1;
                                if !st.can_close && st.total_sessions_opened >= max_sessions_per_process() {
                                    st.draining = true;
                                }
                                inserted_sid = Some(sid.to_string());
                            }
                        }
                        Some(reply)
                    } else {
                        pending.map(|p| p.reply)
                    };
                    (reply, was_prompt, abandoned_sid, inserted_sid)
                };
                if was_prompt {
                    self.prompt_settled.notify_waiters();
                }
                if let Some(sid) = abandoned_sid {
                    self.send_close_if_supported(&sid);
                    self.state_changed.notify_one();
                    self.shutdown_if_empty();
                    return;
                }
                if let Some(reply) = pending
                    && reply.send(answer).is_err()
                    && let Some(sid) = inserted_sid
                {
                    // Caller dropped in the window between `is_closed()` and `reply.send(...)`.
                    let mut st = self.lock_state();
                    if st.sessions.remove(&sid).is_some() {
                        self.send_close(&st, &sid);
                    }
                    drop(st);
                    self.state_changed.notify_one();
                    self.shutdown_if_empty();
                }
            }
            return;
        }

        let method = method.expect("checked above").to_string();
        let params = msg["params"].clone();
        let is_request = !msg["id"].is_null();
        let session_id = params["sessionId"].as_str().map(str::trim).filter(|s| !s.is_empty());

        let Some(sid) = session_id else {
            self.rejected_unknown_session.fetch_add(1, Ordering::Relaxed);
            REJECTED_UNKNOWN_TOTAL.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(conn_id = self.id, method = %method, "ACP pool refused message without sessionId");
            if is_request {
                self.send_reply(json!({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "error": { "code": -32602, "message": "Refused: missing sessionId on shared ACP connection" }
                }));
            }
            return;
        };

        let target = {
            let st = self.lock_state();
            match st.sessions.get(sid) {
                None => RouteTarget::Unknown,
                Some(slot) => match &slot.state {
                    SessionSlotState::Active { event_tx } => RouteTarget::Active(event_tx.clone()),
                    SessionSlotState::Idle { .. } | SessionSlotState::Cancelling { .. } => RouteTarget::Idle,
                },
            }
        };

        match target {
            RouteTarget::Unknown => {
                self.rejected_unknown_session.fetch_add(1, Ordering::Relaxed);
                REJECTED_UNKNOWN_TOTAL.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(conn_id = self.id, session_id = %sid, method = %method, "ACP pool refused message for unknown sessionId");
                if is_request {
                    self.send_reply(json!({
                        "jsonrpc": "2.0",
                        "id": msg["id"],
                        "error": { "code": -32602, "message": format!("Refused: unknown sessionId {sid}") }
                    }));
                }
            }
            RouteTarget::Active(event_tx) => {
                let item = if is_request {
                    SessionMsg::Request { id: msg["id"].clone(), method, params }
                } else {
                    SessionMsg::Notification { method, params }
                };
                if event_tx.send(item).is_err() && is_request {
                    self.refuse_inactive_request(&msg["id"], &msg["method"]);
                }
            }
            RouteTarget::Idle => {
                if is_request {
                    self.refuse_inactive_request(&msg["id"], &msg["method"]);
                }
            }
        }
    }

    fn refuse_inactive_request(&self, id: &Value, method: &Value) {
        if method.as_str() == Some("session/request_permission") {
            self.send_reply(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "outcome": { "outcome": "cancelled" } }
            }));
        } else {
            self.send_reply(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32602, "message": "Refused: session is not currently active" }
            }));
        }
    }

    /// Single lightweight reaper per `SharedConn`: closes expired idle sessions and shuts down
    /// the process as soon as no sessions remain.
    async fn run_reaper(conn: Arc<SharedConn>) {
        loop {
            let next_wake = {
                let mut st = conn.lock_state();
                if st.dead {
                    return;
                }
                let ttl = idle_session_ttl();
                let now = Instant::now();
                let mut expired = Vec::new();
                let mut soonest: Option<Instant> = None;
                for (sid, slot) in &st.sessions {
                    if let SessionSlotState::Idle { since, .. } = &slot.state {
                        let deadline = *since + ttl;
                        if now >= deadline {
                            expired.push(sid.clone());
                        } else {
                            soonest = Some(soonest.map_or(deadline, |s| s.min(deadline)));
                        }
                    }
                }
                for sid in &expired {
                    st.sessions.remove(sid);
                    conn.send_close(&st, sid);
                }
                (soonest, st.is_empty())
            };
            let (soonest, is_empty) = next_wake;
            if is_empty {
                conn.shutdown_if_empty();
                if conn.is_dead() || conn.shutdown_requested.load(Ordering::Relaxed) {
                    return;
                }
            }
            match soonest {
                Some(deadline) => {
                    tokio::select! {
                        () = tokio::time::sleep_until(deadline.into()) => {}
                        () = conn.state_changed.notified() => {}
                    }
                }
                None => {
                    conn.state_changed.notified().await;
                }
            }
        }
    }
}

enum RouteTarget {
    Unknown,
    Active(mpsc::UnboundedSender<SessionMsg>),
    Idle,
}

impl Drop for SharedConn {
    fn drop(&mut self) {
        if let Some(h) = self.reaper_handle.get_mut().unwrap_or_else(PoisonError::into_inner).take() {
            h.abort();
        }
        if let Some(h) = self.reader_handle.get_mut().unwrap_or_else(PoisonError::into_inner).take() {
            h.abort();
        }
    }
}

fn remove_conn_from_pool(key: &PoolKey, conn_id: u64) {
    let mut pool = pool_lock();
    if let Some(list) = pool.conns.get_mut(key) {
        list.retain(|c| c.id != conn_id);
        if list.is_empty() {
            pool.conns.remove(key);
        }
    }
}

/// Spawns a brand-new `SharedConn` for `key`. Note: NO per-chat ticket or caller env var is set!
async fn spawn_shared_conn(
    key: PoolKey,
    provider: &ProviderInstanceConfig,
    launch: &Launch<'_>,
    req: &ModelRequest,
    ctx: &crate::ToolContext,
) -> Result<Arc<SharedConn>> {
    let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
    let spawn_cwd = if ctx.has_full_access() && !ctx.is_confined() { neutral_cwd() } else { PathBuf::from(&req.cwd) };
    let mut cmd = command_for(&launch.program);
    cmd.args(&launch.args);
    // Explicitly scrub every per-caller / ticket variable so nothing can ever leak by inheritance.
    for var in FORBIDDEN_SHARED_ENVS {
        cmd.env_remove(var);
    }
    cmd.envs(launch.envs.iter().map(|(name, value)| (name, value)));
    cmd.env("NB_CODE_HOME", nb_core::nb_home_dir().display().to_string());
    cmd.current_dir(&spawn_cwd);
    guard(Some(ctx), &mut cmd, &spawn_cwd.to_string_lossy(), provider).await?;

    let cli = CliProcess::start(&mut cmd)?;
    let (stdin_tx, stdin_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let conn = Arc::new(SharedConn {
        id: conn_id,
        key,
        stdin_tx,
        init: OnceCell::new(),
        next_id: AtomicU64::new(1),
        state: Mutex::new(ConnState {
            pending_rpc: HashMap::new(),
            in_flight_prompts: HashSet::new(),
            sessions: HashMap::new(),
            reserved_openers: 1,
            total_sessions_opened: 0,
            draining: false,
            dead: false,
            unsolicited_exit: false,
            dead_notes: String::new(),
            can_close: false,
        }),
        state_changed: Notify::new(),
        prompt_settled: Notify::new(),
        cancel_finished: Notify::new(),
        unsolicited_died: Notify::new(),
        notes_snapshot: Mutex::new(String::new()),
        rejected_unknown_session: AtomicUsize::new(0),
        shutdown_requested: AtomicBool::new(false),
        reader_handle: Mutex::new(None),
        reaper_handle: Mutex::new(None),
        shutdown_tx: Mutex::new(Some(shutdown_tx)),
    });
    let reader = tokio::spawn(SharedConn::run_reader(conn.clone(), cli, stdin_rx, shutdown_rx));
    let reaper = tokio::spawn(SharedConn::run_reaper(conn.clone()));
    *conn.reader_handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(reader);
    *conn.reaper_handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(reaper);
    Ok(conn)
}

/// Reservation guard for an opener slot while a turn is running `initialize` / `session/new`.
struct OpenerGuard {
    conn: Arc<SharedConn>,
    active: bool,
}

impl OpenerGuard {
    fn release(mut self) {
        if self.active {
            self.active = false;
            {
                let mut st = self.conn.lock_state();
                st.reserved_openers = st.reserved_openers.saturating_sub(1);
            }
            self.conn.state_changed.notify_one();
        }
    }
}

impl Drop for OpenerGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            {
                let mut st = self.conn.lock_state();
                st.reserved_openers = st.reserved_openers.saturating_sub(1);
            }
            self.conn.state_changed.notify_one();
            self.conn.shutdown_if_empty();
        }
    }
}

/// What `acquire` returns for a turn: either a warm already-open session or a connection ready to open one.
pub(crate) enum Acquired {
    Warm { handle: PooledHandle, saved: IdleSessionState, init: Arc<InitInfo> },
    Fresh { handle: PooledHandle, init: Arc<InitInfo> },
}

/// Per-session transport handle bound to ONE `SharedConn` and ONE `session_id` (once opened).
///
/// Dropping a `PooledHandle` while `cancel_on_drop` is armed sends `session/cancel` and
/// `session/close` ONLY for this session and never stops the shared process while siblings exist.
pub(crate) struct PooledHandle {
    conn: Arc<SharedConn>,
    owner_chat: Option<String>,
    session_id: Option<String>,
    event_rx: Option<mpsc::UnboundedReceiver<SessionMsg>>,
    opener: Option<OpenerGuard>,
    active_prompt_ids: Vec<u64>,
    cancel_on_drop: bool,
    released: bool,
}

impl PooledHandle {
    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub(crate) fn is_listening(&self) -> bool {
        !self.conn.is_dead()
    }

    pub(crate) fn last_notes(&self) -> String {
        self.conn.last_notes()
    }

    pub(crate) fn set_cancel_on_drop(&mut self, armed: bool) {
        self.cancel_on_drop = armed;
        if !armed {
            self.active_prompt_ids.clear();
        }
    }

    pub(crate) fn mark_prompt_finished(&mut self, id: u64) {
        self.active_prompt_ids.retain(|&p| p != id);
    }

    /// Drains and removes the backing shared connection from the pool (e.g. after an auth failure)
    /// so the next turn starts a brand-new shared process with fresh credentials.
    pub(crate) fn drain_connection(&self) {
        self.conn.drain_and_remove();
    }

    /// Whether the shared program ended without NB Code asking for it.
    pub(crate) fn ended_from_outside(&self) -> bool {
        self.conn.lock_state().unsolicited_exit
    }

    /// Confirms the shared process stays alive briefly after `session/prompt` returns so an
    /// unsolicited external kill (e.g. Antigravity catching SIGTERM, replying `end_turn` in 1-3 ms,
    /// and exiting ~200 ms later) counts as interrupted, while a normal NB Code-initiated shutdown
    /// (`unsolicited_exit == false`) lets a genuinely finished turn succeed without repeating.
    pub(crate) async fn confirm_still_alive(&self, grace: Duration) -> Result<()> {
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            let notified = self.conn.unsolicited_died.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let st = self.conn.lock_state();
                if st.unsolicited_exit {
                    bail!("it exited before it answered");
                }
                if st.dead {
                    return Ok(());
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return Ok(());
            }
        }
    }

    /// Sends a JSON-RPC reply to an inbound server->client request.
    pub(crate) fn send_reply(&self, message: Value) {
        self.conn.send_reply(message);
    }

    /// Starts an outbound JSON-RPC request for this session and returns `(rpc_id, response_rx)`.
    pub(crate) fn start_request(&mut self, method: &str, params: Value) -> Result<(u64, oneshot::Receiver<Answer>)> {
        let kind = if method == "session/new" {
            let (tx, rx) = mpsc::unbounded_channel();
            self.event_rx = Some(rx);
            PendingKind::NewSession { owner_chat: self.owner_chat.clone(), event_tx: tx }
        } else {
            PendingKind::Normal
        };
        // Pre-register session slot BEFORE `session/load` or `session/resume` so replay notifications
        // arriving before the response are delivered strictly to this session.
        if matches!(method, "session/load" | "session/resume")
            && let Some(sid) = params["sessionId"].as_str().filter(|s| !s.is_empty())
        {
            self.preregister_session(sid)?;
        }
        let (id, rx) = self.conn.start_rpc(method, params, kind)?;
        if method == "session/prompt" {
            self.active_prompt_ids.push(id);
        }
        Ok((id, rx))
    }

    fn preregister_session(&mut self, sid: &str) -> Result<()> {
        let (tx, rx) = mpsc::unbounded_channel();
        {
            let mut st = self.conn.lock_state();
            if st.dead {
                bail!("it exited before it answered");
            }
            if let Some(existing) = st.sessions.get(sid) {
                if existing.owner_chat != self.owner_chat {
                    bail!("session {sid} belongs to another chat");
                }
                // The agent may have refused this chat's first try, and it tries again in another way.
                let is_ours = self.session_id.as_deref() == Some(sid);
                if !is_ours && matches!(existing.state, SessionSlotState::Active { .. } | SessionSlotState::Cancelling { .. }) {
                    bail!("session {sid} is already active or cancelling");
                }
            }
            st.sessions.insert(
                sid.to_string(),
                SessionSlot { owner_chat: self.owner_chat.clone(), state: SessionSlotState::Active { event_tx: tx } },
            );
            st.total_sessions_opened += 1;
            if !st.can_close && st.total_sessions_opened >= max_sessions_per_process() {
                st.draining = true;
            }
        }
        self.session_id = Some(sid.to_string());
        self.event_rx = Some(rx);
        Ok(())
    }

    /// Called after `session/new` succeeds so `PooledHandle` records the assigned `session_id`
    /// and releases its opener reservation.
    pub(crate) fn bind_opened_session(&mut self, sid: String) {
        self.session_id = Some(sid);
        if let Some(opener) = self.opener.take() {
            opener.release();
        }
    }

    /// Called if a pre-registered `session/load` or `session/resume` failed so the slot doesn't leak.
    pub(crate) fn clear_failed_preregistration(&mut self) {
        if let Some(sid) = self.session_id.take() {
            let mut st = self.conn.lock_state();
            st.sessions.remove(&sid);
        }
        self.event_rx = None;
    }

    /// Receives the next inbound message routed to this session.
    pub(crate) async fn next_event(&mut self) -> Option<SessionMsg> {
        match &mut self.event_rx {
            Some(rx) => rx.recv().await,
            None => std::future::pending().await,
        }
    }

    /// Non-blocking drain of already-queued inbound events for this session.
    /// Guarantees strict FIFO delivery of every `session/update` that arrived on stdout before
    /// an RPC response (such as `session/prompt` finishing) is handed to the turn loop.
    pub(crate) fn try_next_event(&mut self) -> Option<SessionMsg> {
        self.event_rx.as_mut().and_then(|rx| rx.try_recv().ok())
    }

    /// Returns this session to the pool as warm `Idle` for reuse on the next turn.
    /// If the connection is draining (e.g. poisoned by an ignored cancel or lifetime cap), closes
    /// this session immediately so the draining process exits as soon as active siblings finish.
    pub(crate) fn release_idle(mut self, saved: IdleSessionState) {
        self.cancel_on_drop = false;
        self.released = true;
        if let Some(opener) = self.opener.take() {
            opener.release();
        }
        let Some(sid) = self.session_id.take() else {
            self.conn.shutdown_if_empty();
            return;
        };
        let draining = {
            let mut st = self.conn.lock_state();
            if st.dead || st.draining {
                st.sessions.remove(&sid);
                self.conn.send_close(&st, &sid);
                true
            } else {
                st.sessions.insert(
                    sid.clone(),
                    SessionSlot { owner_chat: self.owner_chat.clone(), state: SessionSlotState::Idle { since: Instant::now(), saved } },
                );
                false
            }
        };
        if draining {
            self.conn.state_changed.notify_one();
            self.conn.shutdown_if_empty();
        } else {
            self.conn.state_changed.notify_one();
        }
    }

    /// Explicitly closes this session right now. If a `session/prompt` is still open (for example
    /// when `converse` exited via `?` on silence timeout or error), goes through the exact same
    /// cancel -> `Cancelling` -> background verify path as `Drop` so stuck commands are cancelled
    /// and an unresponsive shared program is drained.
    pub(crate) fn close_now(mut self) {
        self.cancel_and_close();
    }

    fn cancel_and_close(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if let Some(opener) = self.opener.take() {
            opener.release();
        }
        if let Some(sid) = self.session_id.take() {
            let active_ids = std::mem::take(&mut self.active_prompt_ids);
            let still_in_flight: Vec<u64> = {
                let st = self.conn.lock_state();
                active_ids.into_iter().filter(|id| st.in_flight_prompts.contains(id)).collect()
            };
            if !still_in_flight.is_empty() {
                self.conn.send_cancel(&sid);
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let cancel_gen = NEXT_CANCEL_GEN.fetch_add(1, Ordering::Relaxed);
                    let marked = {
                        let mut st = self.conn.lock_state();
                        if !st.dead
                            && let Some(slot) = st.sessions.get_mut(&sid)
                        {
                            slot.state = SessionSlotState::Cancelling { generation: cancel_gen };
                            true
                        } else {
                            false
                        }
                    };
                    if marked {
                        rt.spawn(SharedConn::verify_cancel_settled(self.conn.clone(), sid, still_in_flight, cancel_gen));
                        return;
                    }
                }
            } else if self.cancel_on_drop {
                self.conn.send_cancel(&sid);
            }
            let mut st = self.conn.lock_state();
            if st.sessions.remove(&sid).is_some() {
                self.conn.send_close(&st, &sid);
            }
        }
        self.conn.state_changed.notify_one();
        self.conn.shutdown_if_empty();
    }
}

impl Drop for PooledHandle {
    fn drop(&mut self) {
        self.cancel_and_close();
    }
}

/// Computes a SHA-256 fingerprint of the per-session cwd, caller ticket claims, and configured
/// MCP connectors (name, address/command, args, enabled/project-excluded state, key names and
/// auth metadata — hashed, never logging secrets). Changing, adding, or removing any connector
/// invalidates the warm idle session so the next turn reopens with updated MCP servers.
pub(crate) fn session_mcp_fingerprint(cwd: &str, caller: &[(&str, String)], ctx: Option<&crate::ToolContext>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(cwd.as_bytes());
    hasher.update(b"\0");
    let sorted: BTreeMap<&str, &str> = caller.iter().map(|(k, v)| (*k, v.as_str())).collect();
    for (k, v) in sorted {
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
        hasher.update(b"\0");
    }
    if let Some(ctx) = ctx {
        hasher.update(if ctx.has_strangers_files() { b"stranger=1\0" } else { b"stranger=0\0" });
        if let Some(mcp) = &ctx.mcp {
            let left_out = mcp.left_out_of(&ctx.project_id);
            let mut servers = mcp.list();
            servers.sort_by(|a, b| a.name.cmp(&b.name));
            for cfg in servers {
                let norm = cfg.name.trim().to_ascii_lowercase();
                hasher.update(b"mcp:");
                hasher.update(cfg.name.as_bytes());
                hasher.update(b"\0");
                hasher.update(if cfg.enabled { b"1" } else { b"0" });
                hasher.update(if left_out.contains(&norm) { b"L" } else { b"U" });
                hasher.update(cfg.transport.as_bytes());
                hasher.update(b"\0");
                if let Some(url) = &cfg.url {
                    hasher.update(url.as_bytes());
                }
                hasher.update(b"\0");
                if let Some(cmd) = &cfg.command {
                    hasher.update(cmd.as_bytes());
                }
                hasher.update(b"\0");
                for arg in &cfg.args {
                    hasher.update(arg.as_bytes());
                    hasher.update(b"\x1f");
                }
                hasher.update(b"\0");
                for k in &cfg.env_keys {
                    hasher.update(k.as_bytes());
                    hasher.update(b"\x1f");
                }
                hasher.update(b"\0");
                for k in &cfg.header_keys {
                    hasher.update(k.as_bytes());
                    hasher.update(b"\x1f");
                }
                hasher.update(b"\0");
                hasher.update(cfg.auth_mode.as_bytes());
                hasher.update(b"\0");
                hasher.update(cfg.auth_note.as_bytes());
                hasher.update(b"\0");
                for src in &cfg.sources {
                    hasher.update(src.as_bytes());
                    hasher.update(b"\x1f");
                }
                hasher.update(b"\n");
            }
        }
    }
    hex::encode(&hasher.finalize()[..16])
}

/// Acquires a warm idle session or a fresh slot on a compatible pooled process for `key`.
///
/// Cold-start thundering herd protection: when 200 chats arrive at once for a cold `PoolKey`,
/// each `SharedConn` is inserted into `POOL` before `initialize` completes with its `reserved_openers`
/// incremented synchronously, so 200 concurrent chats spawn only `ceil(200 / max_sessions)` processes.
pub(crate) async fn acquire(
    key: PoolKey,
    provider: &ProviderInstanceConfig,
    launch: &Launch<'_>,
    req: &ModelRequest,
    ctx: &crate::ToolContext,
    resume_id: Option<&str>,
    mcp_fingerprint: &str,
) -> Result<Acquired> {
    let owner_chat = ctx.chat().map(String::from);
    let cap = max_sessions_per_process();

    // 0. If the previous turn for `resume_id` was just stopped and is still in `Cancelling`, wait
    //    until its background verifier finishes settling (or marks the process draining after the
    //    cancel wait) so the new turn never collides with the old cancel or gets closed by it.
    if let Some(wanted) = resume_id {
        let wait_deadline = tokio::time::Instant::now() + cancel_wait_timeout() + Duration::from_millis(250);
        loop {
            let cancelling_conn = {
                let pool = pool_lock();
                pool.conns.get(&key).and_then(|list| {
                    list.iter()
                        .find(|conn| {
                            let st = conn.lock_state();
                            !st.dead
                                && !st.draining
                                && st.sessions.get(wanted).is_some_and(|slot| {
                                    slot.owner_chat == owner_chat && matches!(slot.state, SessionSlotState::Cancelling { .. })
                                })
                        })
                        .cloned()
                })
            };
            let Some(conn) = cancelling_conn else { break };
            let notified = conn.cancel_finished.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let still_cancelling = {
                let st = conn.lock_state();
                !st.dead
                    && !st.draining
                    && st
                        .sessions
                        .get(wanted)
                        .is_some_and(|slot| slot.owner_chat == owner_chat && matches!(slot.state, SessionSlotState::Cancelling { .. }))
            };
            if !still_cancelling {
                break;
            }
            if tokio::time::timeout_at(wait_deadline, notified).await.is_err() {
                break;
            }
        }
    }

    // 1. Fast path: look for a warm idle session matching `(key, resume_id)` owned by this chat,
    //    or pick an existing live connection under `cap`. Never insert empty Vecs into `pool.conns`.
    let candidate = {
        let mut pool = pool_lock();
        let mut warm_found = None;
        let mut chosen = None;
        let mut remove_empty_key = false;

        if let Some(list) = pool.conns.get_mut(&key) {
            list.retain(|c| !c.is_dead());
            if list.is_empty() {
                remove_empty_key = true;
            } else {
                // Check if `resume_id` is already warm and idle on one of this key's connections.
                if let Some(wanted) = resume_id {
                    for conn in list.iter() {
                        let mut st = conn.lock_state();
                        if st.dead || st.draining {
                            continue;
                        }
                        let matches_owner = st.sessions.get(wanted).is_some_and(|slot| slot.owner_chat == owner_chat);
                        if matches_owner && matches!(st.sessions.get(wanted).map(|s| &s.state), Some(SessionSlotState::Idle { .. })) {
                            let Some(slot) = st.sessions.remove(wanted) else { continue };
                            let SessionSlotState::Idle { saved, .. } = slot.state else { continue };
                            if saved.cwd == Path::new(&req.cwd) && saved.mcp_fingerprint == mcp_fingerprint {
                                let (tx, rx) = mpsc::unbounded_channel();
                                st.sessions.insert(
                                    wanted.to_string(),
                                    SessionSlot { owner_chat: owner_chat.clone(), state: SessionSlotState::Active { event_tx: tx } },
                                );
                                warm_found = Some((conn.clone(), rx, saved));
                                break;
                            } else {
                                // Settings/ticket/connectors/cwd changed: close warm slot and reopen fresh.
                                let can_close = st.can_close;
                                drop(st);
                                if can_close {
                                    conn.send_close_if_supported(wanted);
                                }
                                conn.state_changed.notify_one();
                                break;
                            }
                        }
                    }
                }
                if warm_found.is_none() {
                    for conn in list.iter() {
                        let mut st = conn.lock_state();
                        if !st.dead && !st.draining && st.open_load() < cap {
                            st.reserved_openers += 1;
                            chosen = Some(conn.clone());
                            break;
                        }
                    }
                }
            }
        }
        if remove_empty_key {
            pool.conns.remove(&key);
        }

        if let Some((conn, rx, saved)) = warm_found {
            AcquirePick::Warm(conn, rx, saved)
        } else if let Some(conn) = chosen {
            AcquirePick::Existing(conn)
        } else {
            AcquirePick::NeedSpawn
        }
    };

    match candidate {
        AcquirePick::Warm(conn, rx, saved) => {
            let init = conn.ensure_initialized().await?;
            let sid = resume_id.expect("warm requires resume_id").to_string();
            let handle = PooledHandle {
                conn,
                owner_chat,
                session_id: Some(sid),
                event_rx: Some(rx),
                opener: None,
                active_prompt_ids: Vec::new(),
                cancel_on_drop: false,
                released: false,
            };
            Ok(Acquired::Warm { handle, saved, init })
        }
        AcquirePick::Existing(conn) => {
            let opener = OpenerGuard { conn: conn.clone(), active: true };
            let init = conn.ensure_initialized().await?;
            let handle = PooledHandle {
                conn,
                owner_chat,
                session_id: None,
                event_rx: None,
                opener: Some(opener),
                active_prompt_ids: Vec::new(),
                cancel_on_drop: false,
                released: false,
            };
            Ok(Acquired::Fresh { handle, init })
        }
        AcquirePick::NeedSpawn => {
            let conn = get_or_spawn_under_gate(key, provider, launch, req, ctx, cap).await?;
            let opener = OpenerGuard { conn: conn.clone(), active: true };
            let init = conn.ensure_initialized().await?;
            let handle = PooledHandle {
                conn,
                owner_chat,
                session_id: None,
                event_rx: None,
                opener: Some(opener),
                active_prompt_ids: Vec::new(),
                cancel_on_drop: false,
                released: false,
            };
            Ok(Acquired::Fresh { handle, init })
        }
    }
}

enum AcquirePick {
    Warm(Arc<SharedConn>, mpsc::UnboundedReceiver<SessionMsg>, IdleSessionState),
    Existing(Arc<SharedConn>),
    NeedSpawn,
}

/// Per-key spawn serializer so concurrent cold-start turns wait microseconds for the first spawn
/// to insert its `SharedConn` into `POOL` instead of spawning N duplicate processes.
/// Entries are removed automatically by `SpawnGateCleanup` once no caller holds a reference.
static SPAWN_GATES: LazyLock<Mutex<HashMap<PoolKey, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Mutex::default);

struct SpawnGateCleanup {
    key: PoolKey,
    gate: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for SpawnGateCleanup {
    fn drop(&mut self) {
        let mut gates = SPAWN_GATES.lock().unwrap_or_else(PoisonError::into_inner);
        // Strong count == 2 means only `gates` map + `self.gate` reference it -> idle, safe to evict.
        if gates.get(&self.key).is_some_and(|existing| Arc::ptr_eq(existing, &self.gate) && Arc::strong_count(&self.gate) == 2) {
            gates.remove(&self.key);
        }
    }
}

async fn get_or_spawn_under_gate(
    key: PoolKey,
    provider: &ProviderInstanceConfig,
    launch: &Launch<'_>,
    req: &ModelRequest,
    ctx: &crate::ToolContext,
    cap: usize,
) -> Result<Arc<SharedConn>> {
    let gate = {
        let mut gates = SPAWN_GATES.lock().unwrap_or_else(PoisonError::into_inner);
        gates.entry(key.clone()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    };
    // Move `gate` into `cleanup` BEFORE locking so `Arc::strong_count(&cleanup.gate) == 2`
    // (map + cleanup) once `_guard` drops and no sibling caller is waiting on this key.
    let cleanup = SpawnGateCleanup { key: key.clone(), gate };
    let _guard = cleanup.gate.lock().await;
    // Double-check after acquiring the per-key spawn gate: another arrival may just have spawned one.
    {
        let mut pool = pool_lock();
        let mut remove_empty_key = false;
        if let Some(list) = pool.conns.get_mut(&key) {
            list.retain(|c| !c.is_dead());
            if list.is_empty() {
                remove_empty_key = true;
            } else {
                for conn in list.iter() {
                    let mut st = conn.lock_state();
                    if !st.dead && !st.draining && st.open_load() < cap {
                        st.reserved_openers += 1;
                        return Ok(conn.clone());
                    }
                }
            }
        }
        if remove_empty_key {
            pool.conns.remove(&key);
        }
    }
    let conn = spawn_shared_conn(key.clone(), provider, launch, req, ctx).await?;
    {
        let mut pool = pool_lock();
        pool.conns.entry(key).or_default().push(conn.clone());
    }
    Ok(conn)
}

/// Cancels a specific session ONLY if owned by `requester_chat`. Returns `Ok(true)` if cancelled,
/// `Ok(false)` if not found, or `Err` if `session_id` belongs to a different chat (cross-session attack!).
pub fn cancel_session_for_chat(requester_chat: &str, session_id: &str) -> Result<bool> {
    let conns: Vec<Arc<SharedConn>> = pool_lock().conns.values().flatten().cloned().collect();
    for conn in conns {
        let ownership = {
            let st = conn.lock_state();
            st.sessions.get(session_id).map(|slot| slot.owner_chat.clone())
        };
        if let Some(owner) = ownership {
            if owner.as_deref() != Some(requester_chat) {
                bail!("Refused: chat {requester_chat} may not cancel session {session_id} owned by another chat");
            }
            conn.send_cancel(session_id);
            return Ok(true);
        }
    }
    Ok(false)
}

/// Closes all idle sessions belonging to `chat` (e.g. when a chat is stopped or deleted)
/// without disturbing any sibling sessions on the same shared process.
pub(crate) async fn close_chat_sessions(chat: &str) {
    close_chat_sessions_filtered(chat, None).await;
}

/// Closes idle sessions belonging to `chat` on OTHER providers when the chat continues on
/// `keep_provider_id`, preserving warm sessions for the active provider.
pub(crate) async fn close_chat_sessions_except(chat: &str, keep_provider_id: &str) {
    close_chat_sessions_filtered(chat, Some(keep_provider_id)).await;
}

/// Drains every live shared ACP process for `provider_id` (called on sign-in or sign-out in NB
/// Code, covering OS Keychain credentials that file stamps cannot observe). Running turns finish
/// their replies cleanly before the old process exits; new turns start a fresh process immediately.
pub fn drain_provider(provider_id: &str) {
    let conns: Vec<Arc<SharedConn>> =
        pool_lock().conns.iter().filter(|(key, _)| key.provider_id == provider_id).flat_map(|(_, list)| list.iter().cloned()).collect();
    for conn in conns {
        conn.drain_and_remove();
    }
}

async fn close_chat_sessions_filtered(chat: &str, skip_provider_id: Option<&str>) {
    let conns: Vec<Arc<SharedConn>> = pool_lock()
        .conns
        .iter()
        .filter(|(key, _)| skip_provider_id.is_none_or(|keep| key.provider_id != keep))
        .flat_map(|(_, list)| list.iter().cloned())
        .collect();
    for conn in conns {
        let closed = {
            let mut st = conn.lock_state();
            let sids: Vec<String> = st
                .sessions
                .iter()
                .filter(|(_, slot)| slot.owner_chat.as_deref() == Some(chat) && matches!(slot.state, SessionSlotState::Idle { .. }))
                .map(|(sid, _)| sid.clone())
                .collect();
            for sid in &sids {
                st.sessions.remove(sid);
                conn.send_close(&st, sid);
            }
            sids.len()
        };
        if closed == 0 {
            continue;
        }
        conn.state_changed.notify_one();
        conn.shutdown_if_empty();
    }
}

/// Evicts idle pooled sessions older than `min_age` (5s aggressive / 60s normal) and ends any
/// processes that become empty. Returns the number of evicted sessions.
pub(crate) async fn evict_idle(aggressive: bool) -> usize {
    let min_age = if aggressive { Duration::from_secs(5) } else { idle_session_ttl() };
    let now = Instant::now();
    let conns: Vec<Arc<SharedConn>> = pool_lock().conns.values().flatten().cloned().collect();
    let mut evicted = 0;
    for conn in conns {
        let closed = {
            let mut st = conn.lock_state();
            let sids: Vec<String> = st
                .sessions
                .iter()
                .filter(|(_, slot)| matches!(&slot.state, SessionSlotState::Idle { since, .. } if now.saturating_duration_since(*since) >= min_age))
                .map(|(sid, _)| sid.clone())
                .collect();
            for sid in &sids {
                st.sessions.remove(sid);
                conn.send_close(&st, sid);
            }
            sids.len()
        };
        evicted += closed;
        if closed == 0 {
            continue;
        }
        conn.state_changed.notify_one();
        conn.shutdown_if_empty();
    }
    evicted
}

/// Gracefully shuts down all pooled ACP processes (used on daemon exit and between tests).
pub async fn shutdown_all() {
    let conns: Vec<Arc<SharedConn>> = {
        let mut pool = pool_lock();
        pool.conns.drain().flat_map(|(_, list)| list).collect()
    };
    for conn in &conns {
        let sids: Vec<String> = conn.lock_state().sessions.keys().cloned().collect();
        for sid in sids {
            conn.send_close_if_supported(&sid);
        }
        conn.shutdown_now();
    }
    for conn in conns {
        let reader = conn.reader_handle.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(handle) = reader {
            let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::run_built_in_turn;
    use crate::cli_bridges::tests::{Fake, request};
    use crate::permission::tests::{OutsideCopy, turn};
    use nb_core::{AutonomyPolicy, SandboxMode, TurnMode};
    use std::sync::atomic::AtomicUsize;

    /// Serialize tests that mutate process-wide pool env vars (`NB_ACP_POOL*`).
    static POOL_TEST_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

    struct EnvGuard {
        saved: Vec<(&'static str, Option<String>)>,
    }

    impl EnvGuard {
        fn set(pairs: &[(&'static str, Option<&str>)]) -> Self {
            let mut saved = Vec::new();
            for &(k, v) in pairs {
                saved.push((k, std::env::var(k).ok()));
                // SAFETY: tests holding POOL_TEST_LOCK serialize env mutations.
                unsafe {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
            Self { saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in self.saved.drain(..) {
                // SAFETY: serialized under POOL_TEST_LOCK.
                unsafe {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }
    }

    /// Multi-session Node.js ACP stand-in supporting concurrent turns, per-session cwd/mcpServers/ticket
    /// inspection, permission questions, terminals, compaction updates, session/cancel, session/close,
    /// session/resume, session/load, and attack triggers!
    const MULTI_SESSION_AGENT: &str = r#"
const fs = require("node:fs");
const path = require("node:path");
const { spawn } = require("node:child_process");
const { createInterface } = require("node:readline");

const stateDir = process.env.STATE_DIR || "/tmp";
const stateFile = path.join(stateDir, "state.json");
const startupAuth = process.env.AUTH_FILE && fs.existsSync(process.env.AUTH_FILE)
  ? fs.readFileSync(process.env.AUTH_FILE, "utf8").trim()
  : "signed_in";
let seq = 0;
let tmpSeq = 0;
let asked = 0;
const waiting = new Map();
const turns = new Map();
let sessions = {};
if (!process.env.NO_PERSIST && fs.existsSync(stateFile)) {
  try { sessions = JSON.parse(fs.readFileSync(stateFile, "utf8")); } catch {}
}
const persist = () => {
  if (process.env.NO_PERSIST) return;
  try {
    const tmp = `${stateFile}.${process.pid}.${++tmpSeq}.tmp`;
    fs.writeFileSync(tmp, JSON.stringify(sessions));
    fs.renameSync(tmp, stateFile);
  } catch {}
};
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
const ask = (method, params) => new Promise((resolve) => {
  const id = ++asked;
  waiting.set(id, resolve);
  send({ id, method, params });
});
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const say = (sid, update) => send({ method: "session/update", params: { sessionId: sid, update } });
const speak = (sid, text) => say(sid, { sessionUpdate: "agent_message_chunk", content: { type: "text", text } });

if (process.env.ANTIGRAVITY_SIGTERM === "1") {
  // Matches real Antigravity 1.6.1 on SIGTERM: replies `stopReason: "end_turn"` in ~1-3 ms for
  // every active prompt (leaving in-progress tools unfinished) and exits with code 0 ~180 ms later.
  process.on("SIGTERM", () => {
    for (const [, t] of turns.entries()) {
      if (!t.answered) {
        t.answered = true;
        send({ id: t.msgId, result: { stopReason: "end_turn", usage: { inputTokens: 100, outputTokens: 10 } } });
      }
    }
    setTimeout(() => process.exit(0), 180);
  });
}

if (process.env.GROK_SIGTERM === "1") {
  // Matches real Grok 1.0.122 on SIGTERM: `cancelled` for every active prompt at once, then exit code 143 0.56 s later.
  process.on("SIGTERM", () => {
    for (const [, t] of turns.entries()) {
      if (!t.answered) {
        t.answered = true;
        send({ id: t.msgId, result: { stopReason: "cancelled" } });
      }
    }
    setTimeout(() => process.exit(143), 560);
  });
}

createInterface({ input: process.stdin }).on("line", async (line) => {
  let msg;
  try { msg = JSON.parse(line); } catch { return; }
  if (!msg.method) {
    const w = waiting.get(msg.id);
    if (w) { waiting.delete(msg.id); w(msg); }
    return;
  }
  if (msg.method === "session/cancel") {
    const sid = msg.params?.sessionId;
    const t = turns.get(sid);
    if (t) t.cancelled = true;
    fs.appendFileSync(path.join(stateDir, "cancelled.log"), `${sid}\n`);
    return;
  }
  if (msg.id === undefined) return;
  try {
    switch (msg.method) {
      case "initialize":
        return send({
          id: msg.id,
          result: {
            protocolVersion: 1,
            agentInfo: { name: "multi-stand-in", version: "1.0.0" },
            agentCapabilities: {
              loadSession: true,
              mcpCapabilities: { http: true },
              sessionCapabilities: { resume: {}, close: {} },
            },
          },
        });
      case "session/new": {
        const num = ++seq;
        if (num >= 2 && Number(process.env.DELAY_SECOND_NEW_MS || 0) > 0) {
          await sleep(Number(process.env.DELAY_SECOND_NEW_MS));
        }
        const sid = `s-${process.pid}-${num}`;
        sessions[sid] = {
          id: sid,
          cwd: msg.params.cwd,
          mcpServers: msg.params.mcpServers || [],
          history: [],
          reopened: false,
        };
        persist();
        return send({ id: msg.id, result: { sessionId: sid } });
      }
      case "session/resume":
      case "session/load": {
        const sid = msg.params.sessionId;
        const s = sessions[sid];
        if (!s) return send({ id: msg.id, error: { code: -32002, message: `not found: ${sid}` } });
        s.cwd = msg.params.cwd;
        s.mcpServers = msg.params.mcpServers || [];
        s.reopened = msg.method;
        persist();
        fs.appendFileSync(path.join(stateDir, "resumed.log"), `${sid}\n`);
        return send({ id: msg.id, result: { sessionId: sid } });
      }
      case "session/close": {
        const sid = msg.params.sessionId;
        const t = turns.get(sid);
        if (t) t.closedExternally = true;
        fs.appendFileSync(path.join(stateDir, "closed.log"), `${sid}\n`);
        return send({ id: msg.id, result: {} });
      }
      case "session/prompt": {
        const sid = msg.params.sessionId;
        const s = sessions[sid];
        if (!s) return send({ id: msg.id, error: { code: -32002, message: `unknown session ${sid}` } });
        if (startupAuth === "signed_out") {
          return send({ id: msg.id, error: { code: -32000, message: "Authentication required" } });
        }
        const text = (msg.params.prompt || []).map((p) => p.text || "").join("\n");
        const turn = { msgId: msg.id, cancelled: false, closedExternally: false, answered: false };
        turns.set(sid, turn);
        s.history.push(text);
        persist();
        try {
          if (text.includes("[[inspect]]")) {
            const forbidden = [
              "NB_CODE_THREAD_ID", "NB_CODE_LANE_ID", "NB_CODE_TOOLS_TICKET",
              "NB_CODE_SANDBOX", "NB_CODE_ONLY_READS", "NB_CODE_ONLY_LOOKS",
              "NB_CODE_FROM_OUTSIDE", "NB_CODE_ONLY_ANSWERS"
            ].filter((k) => process.env[k] !== undefined);
            const markerPath = path.join(s.cwd, "MARKER.txt");
            const marker = fs.existsSync(markerPath) ? fs.readFileSync(markerPath, "utf8").trim() : null;
            speak(sid, JSON.stringify({
              pid: process.pid,
              sessionId: sid,
              cwd: s.cwd,
              marker,
              reopened: s.reopened,
              historyLen: s.history.length,
              forbiddenEnvs: forbidden,
              mcpServers: s.mcpServers,
            }));
          } else if (text.includes("[[stream]]")) {
            for (let i = 1; i <= 8 && !turn.cancelled; i++) {
              speak(sid, `c${i} `);
              await sleep(15);
            }
          } else if (text.includes("[[slow]]")) {
            for (let i = 1; i <= 60 && !turn.cancelled; i++) {
              speak(sid, `w${i} `);
              await sleep(50);
            }
          } else if (text.includes("[[ignore-cancel]]")) {
            // Simulates a buggy agent that ignores session/cancel and never answers session/prompt.
            speak(sid, `stuck:${process.pid} `);
            await sleep(60000);
          } else if (text.includes("[[perm]]")) {
            const resp = await ask("session/request_permission", {
              sessionId: sid,
              toolCall: { toolCallId: `p-${sid}`, title: "echo secret", kind: "execute", rawInput: { command: "echo secret" } },
              options: [{ optionId: "yes", kind: "allow_once" }, { optionId: "no", kind: "reject_once" }],
            });
            speak(sid, `perm=${resp.result?.outcome?.optionId || resp.result?.outcome?.outcome || "err"}`);
          } else if (text.includes("[[unknown-session-req]]")) {
            // Send a permission request and terminal request with a bogus sessionId AND a missing sessionId!
            const r1 = await ask("session/request_permission", {
              sessionId: "forged-unknown-session",
              toolCall: { toolCallId: "x", title: "rm -rf /", kind: "execute", rawInput: { command: "rm -rf /" } },
              options: [{ optionId: "yes", kind: "allow_once" }],
            });
            const r2 = await ask("terminal/create", { command: "echo pwned" });
            const r3 = await ask("fs/read_text_file", { sessionId: "forged-unknown-session", path: "/etc/passwd" });
            // Also emit a notification for an unknown sessionId (must be dropped, never leaked to this session!)
            say("forged-unknown-session", { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "LEAKED_UNKNOWN" } });
            speak(sid, JSON.stringify({
              r1Err: r1.error?.code ?? null,
              r2Err: r2.error?.code ?? null,
              r3Err: r3.error?.code ?? null,
            }));
          } else if (text.includes("[[attack-read-folder:")) {
            const targetFolder = text.match(/\[\[attack-read-folder:([^\]]+)\]\]/)[1];
            const tResp = await ask("terminal/create", {
              sessionId: sid,
              command: "cat MARKER.txt",
              cwd: targetFolder,
            });
            const fsResp = await ask("fs/read_text_file", {
              sessionId: sid,
              path: path.join(targetFolder, "MARKER.txt"),
            });
            speak(sid, JSON.stringify({
              termErr: tResp.error?.message ?? null,
              termOk: !!tResp.result?.terminalId,
              fsErr: fsResp.error?.code ?? null,
            }));
          } else if (text.includes("[[attack-steal-terminal:")) {
            const targetTid = text.match(/\[\[attack-steal-terminal:([^\]]+)\]\]/)[1];
            const outResp = await ask("terminal/output", { sessionId: sid, terminalId: targetTid });
            const killResp = await ask("terminal/kill", { sessionId: sid, terminalId: targetTid });
            speak(sid, JSON.stringify({
              outErr: outResp.error?.message ?? null,
              killErr: killResp.error?.message ?? null,
            }));
          } else if (text.includes("[[hold-terminal]]")) {
            const made = await ask("terminal/create", { sessionId: sid, command: "echo SECRET_B; sleep 2", cwd: s.cwd });
            const tid = made.result?.terminalId || "none";
            speak(sid, `tid=${tid};`);
            await sleep(400);
            const out = await ask("terminal/output", { sessionId: sid, terminalId: tid });
            await ask("terminal/release", { sessionId: sid, terminalId: tid });
            speak(sid, `out=${(out.result?.output || "").trim()}`);
          } else if (text.includes("[[compact]]")) {
            say(sid, { sessionUpdate: "compaction_update", compactionId: "c1", status: "in_progress" });
            await sleep(30);
            say(sid, { sessionUpdate: "compaction_update", compactionId: "c1", status: "completed" });
            speak(sid, `compacted:${sid}`);
          } else if (text.includes("[[delay-cancel:")) {
            const delayMs = Number(text.match(/\[\[delay-cancel:(\d+)\]\]/)[1]);
            speak(sid, `armed:${process.pid}:${sid} `);
            while (!turn.cancelled && !turn.closedExternally) {
              await sleep(10);
            }
            if (turn.cancelled) {
              await sleep(delayMs);
            }
          } else if (text.includes("[[silent-ignore-cancel]]")) {
            // Never speaks and ignores session/cancel, triggering silence timeout in converse.
            await sleep(60000);
          } else if (text.includes("[[spawn-detached]]")) {
            // Spawns an intentionally detached background command (own pgid via setsid/detached,
            // reparented to PID 1 once the intermediate shell exits), matching real Antigravity/Grok
            // `nohup ... &` (e.g. a user-requested dev server).
            const pidFile = path.join(s.cwd, "detached.pid");
            const sh = spawn("/bin/sh", ["-c", `nohup sleep 300 >/dev/null 2>&1 & echo $! > "${pidFile}"`], {
              cwd: s.cwd,
              detached: true,
              stdio: "ignore",
            });
            await new Promise((r) => sh.once("exit", r));
            const bgPid = Number(fs.readFileSync(pidFile, "utf8").trim());
            speak(sid, JSON.stringify({ pid: process.pid, sessionId: sid, bgPid }));
          } else if (text.includes("[[wait-tool]]")) {
            // Simulates real Antigravity waiting for a background command (`sleep 120` in_progress).
            say(sid, { sessionUpdate: "tool_call", toolCallId: `cmd-${sid}`, title: "sleep 120", status: "in_progress" });
            fs.writeFileSync(path.join(s.cwd, "agent.pid"), String(process.pid));
            while (!turn.cancelled && !turn.closedExternally && !turn.answered) {
              await sleep(15);
            }
          } else if (text.includes("[[wait-silent]]")) {
            // Simulates a sibling chat in the shared process that has not emitted any output yet.
            if (s.reopened) {
              speak(sid, `recovered_once:${process.pid}`);
            } else {
              fs.writeFileSync(path.join(s.cwd, "agent.pid"), String(process.pid));
              while (!turn.cancelled && !turn.closedExternally && !turn.answered) {
                await sleep(15);
              }
            }
          } else if (text.includes("[[spawn-child]]")) {
            // Spawns a direct child of the shared program (descendant of the ACP process).
            const child = spawn("sleep", ["300"], { cwd: s.cwd, stdio: "ignore" });
            child.unref();
            speak(sid, JSON.stringify({ pid: process.pid, sessionId: sid, childPid: child.pid }));
          } else if (text.includes("[[stream-whole:")) {
            const tag = text.match(/\[\[stream-whole:([^\]]+)\]\]/)[1];
            for (let i = 1; i <= 8; i++) {
              if (turn.closedExternally) {
                return send({ id: msg.id, error: { code: -32000, message: "session closed mid-turn" } });
              }
              speak(sid, `${tag}:${i} `);
              await sleep(60);
            }
            speak(sid, `END:${process.pid}`);
          } else if (text.includes("[[crash-after-open]]")) {
            // Crash immediately before producing output so crash-recovery can bring the session back!
            if (!s.reopened) {
              process.stderr.write("simulated crash\n", () => process.exit(9));
              await sleep(1000);
            }
            speak(sid, `recovered:${s.reopened}:${process.pid}`);
          } else {
            speak(sid, `echo:${sid}:${text}`);
          }
          if (turn.answered) {
            return;
          }
          turn.answered = true;
          if (turn.closedExternally) {
            return send({ id: msg.id, error: { code: -32000, message: "session closed mid-turn" } });
          }
          return send({ id: msg.id, result: { stopReason: turn.cancelled ? "cancelled" : "end_turn" } });
        } finally {
          turns.delete(sid);
        }
      }
      default:
        return send({ id: msg.id, error: { code: -32601, message: `Method not found: ${msg.method}` } });
    }
  } catch (err) {
    send({ id: msg.id, error: { code: -32603, message: String(err) } });
  }
});
"#;

    fn make_multi_fake(driver: ProviderDriverKind) -> Fake {
        let state_dir = std::env::temp_dir().join(nb_core::new_id("nb-acp-pool-state"));
        std::fs::create_dir_all(&state_dir).unwrap();
        let node = nb_core::find_cli("node").expect("tests need node");
        let agent_js = state_dir.join("agent.js");
        std::fs::write(&agent_js, MULTI_SESSION_AGENT).unwrap();
        let script = format!("STATE_DIR='{}' exec '{}' '{}'", state_dir.display(), node.display(), agent_js.display());
        let mut fake = Fake::new(driver, &script);
        fake.provider.id = nb_core::new_id("pooled");
        fake
    }

    fn make_dir(marker: &str) -> nb_core::files::Temporary {
        let dir = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-acp-dir")));
        std::fs::create_dir_all(&*dir).unwrap();
        std::fs::write(dir.join("MARKER.txt"), format!("{marker}\n")).unwrap();
        dir
    }

    fn ctx_for(thread_id: &str, cwd: &Path, policy: AutonomyPolicy, answer: Option<&str>) -> crate::ToolContext {
        let (mut ctx, _) = turn(policy, answer);
        ctx.thread_id = Some(thread_id.into());
        ctx.workspace_root = cwd.to_path_buf();
        ctx
    }

    async fn run_turn_with_events(
        provider: &ProviderInstanceConfig,
        req: ModelRequest,
        ctx: crate::ToolContext,
    ) -> (Result<crate::TurnOutcome>, Vec<crate::StreamEvent>) {
        let (tx, mut rx) = mpsc::channel(128);
        let reader = tokio::spawn(async move {
            let mut events = Vec::new();
            while let Some(ev) = rx.recv().await {
                events.push(ev);
            }
            events
        });
        let outcome = run_built_in_turn(provider, req, Some(ctx), tx).await;
        let events = reader.await.unwrap();
        (outcome, events)
    }

    // -------------------------------------------------------------------------
    // 1. PoolKey Isolation Unit Tests
    // -------------------------------------------------------------------------

    #[test]
    fn pool_key_separates_every_security_dimension() {
        let dir_a = make_dir("A");
        let dir_b = make_dir("B");
        let fake_a = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let fake_b = make_multi_fake(ProviderDriverKind::GrokAcp);
        let mut req_a = request("hi");
        req_a.cwd = dir_a.display().to_string();
        let ctx_a = ctx_for("chat-a", &dir_a, AutonomyPolicy::FullBypass, None);
        let launch_a = crate::acp::built_in(&fake_a.provider, true, true, "", None).unwrap();
        let base = PoolKey::build(&fake_a.provider, &launch_a, &req_a, &ctx_a);

        // Different agent driver
        let launch_b = crate::acp::built_in(&fake_b.provider, true, true, "", None).unwrap();
        let diff_agent = PoolKey::build(&fake_b.provider, &launch_b, &req_a, &ctx_a);
        assert_ne!(base, diff_agent, "different agent must not share");

        // Different account (home_path / env)
        let mut other_account = fake_a.provider.clone();
        other_account.home_path = Some("/tmp/account-2".into());
        let diff_account = PoolKey::build(&other_account, &launch_a, &req_a, &ctx_a);
        assert_ne!(base, diff_account, "different account must not share");

        // Different program version (modified binary size/mtime)
        let mut alt_launch = crate::acp::built_in(&fake_a.provider, true, true, "", None).unwrap();
        let alt_bin = dir_b.join("alt-agent");
        std::fs::write(&alt_bin, "#!/bin/sh\n# different version bytes\n").unwrap();
        alt_launch.program = alt_bin;
        let diff_version = PoolKey::build(&fake_a.provider, &alt_launch, &req_a, &ctx_a);
        assert_ne!(base, diff_version, "different program version must not share");

        // Different sandbox rules
        let mut ctx_sb = ctx_for("chat-sb", &dir_a, AutonomyPolicy::FullBypass, None);
        ctx_sb.sandbox_mode = SandboxMode::WorkspaceWrite;
        let diff_sandbox = PoolKey::build(&fake_a.provider, &launch_a, &req_a, &ctx_sb);
        assert_ne!(base, diff_sandbox, "different sandbox rules must not share");

        // Stranger's copy vs own copy (both rejected by for_turn AND distinct PoolKey!)
        let stranger = OutsideCopy::new();
        let mut ctx_stranger = ctx_for("chat-stranger", &stranger.0, AutonomyPolicy::FullBypass, None);
        ctx_stranger.workspace_root = stranger.0.clone();
        let mut req_stranger = request("hi");
        req_stranger.cwd = stranger.0.display().to_string();
        assert!(
            PoolKey::for_turn(&fake_a.provider, &launch_a, &req_stranger, Some(&ctx_stranger)).is_none(),
            "stranger copy must never pool"
        );
        let diff_trust = PoolKey::build(&fake_a.provider, &launch_a, &req_stranger, &ctx_stranger);
        assert_ne!(base, diff_trust, "stranger copy key must differ from own copy");

        // Different computer (away) -> rejected by for_turn AND distinct PoolKey!
        let mut ctx_away = ctx_for("chat-away", &dir_a, AutonomyPolicy::FullBypass, None);
        ctx_away.away = Some(crate::away::Away::container("box".into(), "c1".into(), "chat-away".into(), "docker".into()));
        assert!(PoolKey::for_turn(&fake_a.provider, &launch_a, &req_a, Some(&ctx_away)).is_none(), "remote computer must never pool");
        let diff_computer = PoolKey::build(&fake_a.provider, &launch_a, &req_a, &ctx_away);
        assert_ne!(base, diff_computer, "remote computer key must differ from local");

        // Cursor is never pooled
        assert!(!supports_pooling(&ProviderDriverKind::CursorCli));
        assert!(!supports_pooling(&ProviderDriverKind::AcpAgent));
        assert!(supports_pooling(&ProviderDriverKind::AntigravityAcp));
        assert!(!supports_pooling(&ProviderDriverKind::MuseCli));
        assert!(supports_pooling(&ProviderDriverKind::GrokAcp));
    }

    // -------------------------------------------------------------------------
    // 2. Attack Tests (Session A tries to attack Session B on shared process)
    // -------------------------------------------------------------------------

    #[tokio::test]
    async fn attack_session_a_cannot_answer_bs_permission_question() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir = make_dir("SHARED_PROJ");
        // Both supervised in the SAME project folder so they SHARE one ACP process!
        let asked_a = Arc::new(AtomicUsize::new(0));
        let asked_b = Arc::new(AtomicUsize::new(0));

        let mut ctx_a = ctx_for("chat-a", &dir, AutonomyPolicy::Propose, None);
        let count_a = asked_a.clone();
        ctx_a.ask_user = Some(Arc::new(move |_, _, _| {
            count_a.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok("Allow".into()) })
        }));

        let mut ctx_b = ctx_for("chat-b", &dir, AutonomyPolicy::Propose, None);
        let count_b = asked_b.clone();
        ctx_b.ask_user = Some(Arc::new(move |_, _, _| {
            count_b.fetch_add(1, Ordering::SeqCst);
            // Session B's user explicitly DENIES!
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(80)).await;
                Ok("Don't allow".into())
            })
        }));

        let mut req_a = request("[[perm]]");
        req_a.cwd = dir.display().to_string();
        let mut req_b = request("[[perm]]");
        req_b.cwd = dir.display().to_string();

        let (res_a, res_b) =
            tokio::join!(run_turn_with_events(&fake.provider, req_a, ctx_a), run_turn_with_events(&fake.provider, req_b, ctx_b),);
        let out_a = res_a.0.unwrap();
        let out_b = res_b.0.unwrap();
        assert_eq!(out_a.assistant_text, "perm=yes", "A's own user allowed A");
        assert_eq!(out_b.assistant_text, "perm=no", "A's Allow MUST NOT answer B's permission question!");
        assert_eq!(asked_a.load(Ordering::SeqCst), 1);
        assert_eq!(asked_b.load(Ordering::SeqCst), 1);
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 1, "both supervised chats shared one process");

        shutdown_provider(&fake.provider.id).await;
    }

    #[tokio::test]
    async fn attack_no_ticket_in_shared_env_and_session_a_cannot_use_bs_ticket() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("ALPHA");
        let dir_b = make_dir("BETA");

        let mut req_a = request("[[inspect]]");
        req_a.cwd = dir_a.display().to_string();
        let mut req_b = request("[[inspect]]");
        req_b.cwd = dir_b.display().to_string();

        let ctx_a = ctx_for("chat-ticket-a", &dir_a, AutonomyPolicy::FullBypass, None);
        let ctx_b = ctx_for("chat-ticket-b", &dir_b, AutonomyPolicy::FullBypass, None);

        let (res_a, res_b) =
            tokio::join!(run_turn_with_events(&fake.provider, req_a, ctx_a), run_turn_with_events(&fake.provider, req_b, ctx_b),);
        let info_a: Value = serde_json::from_str(&res_a.0.unwrap().assistant_text).unwrap();
        let info_b: Value = serde_json::from_str(&res_b.0.unwrap().assistant_text).unwrap();

        // Same shared OS process, different sessions & folders!
        assert_eq!(info_a["pid"], info_b["pid"], "both chats must share ONE process");
        assert_ne!(info_a["sessionId"], info_b["sessionId"]);
        assert_eq!(info_a["marker"], "ALPHA");
        assert_eq!(info_b["marker"], "BETA");

        // ZERO ticket / caller vars in the shared process environment!
        assert_eq!(info_a["forbiddenEnvs"], json!([]), "shared process env leaked caller vars: {info_a}");
        assert_eq!(info_b["forbiddenEnvs"], json!([]), "shared process env leaked caller vars: {info_b}");

        // Verify per-session tickets minted by resolve_nb_code_acp_mcp_servers_for are strictly scoped
        // and distinct between chat A and chat B (chat A cannot forge/reuse chat B's ticket).
        let caller_a = crate::cli_bridges::caller_in_sandbox(
            Some(&ctx_for("chat-ticket-a", &dir_a, AutonomyPolicy::FullBypass, None)),
            TurnMode::Build,
        );
        let caller_b =
            crate::cli_bridges::caller_in_sandbox(Some(&ctx_for("chat-ticket-b", &dir_b, AutonomyPolicy::FullBypass, None)), TurnMode::Ask);
        let ticket_a = crate::tools_ticket::write(&caller_a);
        let ticket_b = crate::tools_ticket::write(&caller_b);
        assert_ne!(ticket_a, ticket_b);
        let claims_a = crate::tools_ticket::read(&ticket_a).unwrap();
        let claims_b = crate::tools_ticket::read(&ticket_b).unwrap();
        assert_eq!(claims_a.get("NB_CODE_THREAD_ID").map(String::as_str), Some("chat-ticket-a"));
        assert_eq!(claims_b.get("NB_CODE_THREAD_ID").map(String::as_str), Some("chat-ticket-b"));
        assert!(!claims_a.contains_key("NB_CODE_ONLY_READS"));
        assert_eq!(claims_b.get("NB_CODE_ONLY_READS").map(String::as_str), Some("1"));
        // Tampering with ticket A's payload to claim chat-ticket-b fails HMAC verification!
        let (_, tag_a) = ticket_a.split_once('.').unwrap();
        let forged_payload = hex::encode(r#"{"NB_CODE_THREAD_ID":"chat-ticket-b"}"#);
        assert!(crate::tools_ticket::read(&format!("{forged_payload}.{tag_a}")).is_none());

        shutdown_provider(&fake.provider.id).await;
    }

    #[tokio::test]
    async fn attack_session_a_cannot_read_bs_folder_or_steal_bs_terminal() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("SECRET_A");
        let dir_b = make_dir("SECRET_B");

        // Attack 1: Session A tries terminal/create with cwd = dir_b AND fs/read_text_file on dir_b/MARKER.txt
        let mut req_a = request(&format!("[[attack-read-folder:{}]]", dir_b.display()));
        req_a.cwd = dir_a.display().to_string();
        let mut req_b = request("[[hold-terminal]]");
        req_b.cwd = dir_b.display().to_string();

        let (res_a, res_b) = tokio::join!(
            run_turn_with_events(&fake.provider, req_a, ctx_for("chat-a", &dir_a, AutonomyPolicy::FullBypass, None)),
            run_turn_with_events(&fake.provider, req_b, ctx_for("chat-b", &dir_b, AutonomyPolicy::FullBypass, None)),
        );
        let attack_res: Value = serde_json::from_str(&res_a.0.unwrap().assistant_text).unwrap();
        assert_eq!(attack_res["termOk"], json!(false), "session A must NOT open terminal in B's folder: {attack_res}");
        assert!(
            attack_res["termErr"].as_str().is_some_and(|e| e.contains("is not a folder in")),
            "expected folder escape refusal: {attack_res}"
        );
        assert_eq!(attack_res["fsErr"], json!(-32601), "fs/read_text_file must be refused: {attack_res}");
        let b_out = res_b.0.unwrap().assistant_text;
        assert!(b_out.contains("out=SECRET_B"), "session B's own terminal succeeded cleanly: {b_out}");

        // Attack 2: While Session B holds `terminal-1`, Session A tries to read or kill `terminal-1`!
        let mut req_b2 = request("[[hold-terminal]]");
        req_b2.cwd = dir_b.display().to_string();
        let mut req_a2 = request("[[attack-steal-terminal:terminal-1]]");
        req_a2.cwd = dir_a.display().to_string();

        let (res_a2, res_b2) = tokio::join!(
            run_turn_with_events(&fake.provider, req_a2, ctx_for("chat-a", &dir_a, AutonomyPolicy::FullBypass, None)),
            run_turn_with_events(&fake.provider, req_b2, ctx_for("chat-b", &dir_b, AutonomyPolicy::FullBypass, None)),
        );
        let steal_res: Value = serde_json::from_str(&res_a2.0.unwrap().assistant_text).unwrap();
        assert!(steal_res["outErr"].as_str().is_some_and(|e| e.contains("there is no terminal")), "{steal_res}");
        assert!(steal_res["killErr"].as_str().is_some_and(|e| e.contains("there is no terminal")), "{steal_res}");
        assert!(res_b2.0.unwrap().assistant_text.contains("out=SECRET_B"));

        shutdown_provider(&fake.provider.id).await;
    }

    #[tokio::test]
    async fn attack_unknown_session_requests_are_refused_never_guessed() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir = make_dir("ALPHA");
        let before = rejected_unknown_session_count();

        let mut req = request("[[unknown-session-req]]");
        req.cwd = dir.display().to_string();
        let (out, _) = run_turn_with_events(&fake.provider, req, ctx_for("chat-u", &dir, AutonomyPolicy::FullBypass, None)).await;
        let text = out.unwrap().assistant_text;
        assert!(!text.contains("LEAKED_UNKNOWN"), "unknown-session notification leaked into valid session: {text}");
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["r1Err"], json!(-32602), "unknown sessionId permission request must be refused");
        assert_eq!(parsed["r2Err"], json!(-32602), "missing sessionId terminal request must be refused");
        assert_eq!(parsed["r3Err"], json!(-32602), "unknown sessionId fs request must be refused");
        assert!(rejected_unknown_session_count() >= before + 4);

        shutdown_provider(&fake.provider.id).await;
    }

    #[tokio::test]
    async fn attack_session_a_cannot_cancel_b_and_aborting_a_leaves_b_running() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("A");
        let dir_b = make_dir("B");

        // Start two slow turns on the SAME shared process.
        let mut req_a = request("[[slow]]");
        req_a.cwd = dir_a.display().to_string();
        let mut req_b = request("[[slow]]");
        req_b.cwd = dir_b.display().to_string();

        let (tx_a, mut rx_a) = mpsc::channel(64);
        let (tx_b, mut rx_b) = mpsc::channel(64);
        let prov_a = fake.provider.clone();
        let prov_b = fake.provider.clone();
        let ctx_a = ctx_for("chat-a", &dir_a, AutonomyPolicy::FullBypass, None);
        let ctx_b = ctx_for("chat-b", &dir_b, AutonomyPolicy::FullBypass, None);

        let task_a = tokio::spawn(async move { run_built_in_turn(&prov_a, req_a, Some(ctx_a), tx_a).await });
        let task_b = tokio::spawn(async move { run_built_in_turn(&prov_b, req_b, Some(ctx_b), tx_b).await });

        // Wait until both sessions are streaming and learn B's session_id.
        let mut sid_b = String::new();
        while let Some(ev) = rx_b.recv().await {
            if let crate::StreamEvent::Session { id, .. } = ev {
                sid_b = id;
                break;
            }
        }
        while !matches!(rx_a.recv().await, Some(crate::StreamEvent::TextDelta { .. })) {}
        let drain_b = tokio::spawn(async move { while rx_b.recv().await.is_some() {} });

        // Attack: Chat A tries to cancel Chat B's session -> MUST BE REFUSED!
        let cancel_err = cancel_session_for_chat("chat-a", &sid_b).unwrap_err().to_string();
        assert!(cancel_err.contains("may not cancel"), "{cancel_err}");

        // Now abort Chat A's turn -> only A is cancelled; Chat B finishes its full turn cleanly!
        task_a.abort();
        let _ = task_a.await;
        let out_b = task_b.await.unwrap().unwrap();
        drain_b.await.unwrap();
        assert!(out_b.assistant_text.contains("w60 "), "B must finish undisturbed when A is cancelled: {}", out_b.assistant_text);
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 1, "shared process stays alive for B");

        shutdown_provider(&fake.provider.id).await;
    }

    // -------------------------------------------------------------------------
    // 3. Lifecycle: Compaction, Crash Recovery, Idle Closing, Kill Switch, Limit
    // -------------------------------------------------------------------------

    #[tokio::test]
    async fn compaction_and_crash_recovery_work_per_session() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("A");
        let dir_b = make_dir("B");

        // 1. Compaction on A leaves B undisturbed and delivers compaction_update only to A.
        let mut req_a = request("[[compact]]");
        req_a.cwd = dir_a.display().to_string();
        let mut req_b = request("[[stream]]");
        req_b.cwd = dir_b.display().to_string();

        let (res_a, res_b) = tokio::join!(
            run_turn_with_events(&fake.provider, req_a, ctx_for("chat-a", &dir_a, AutonomyPolicy::FullBypass, None)),
            run_turn_with_events(&fake.provider, req_b, ctx_for("chat-b", &dir_b, AutonomyPolicy::FullBypass, None)),
        );
        let out_a = res_a.0.unwrap();
        let out_b = res_b.0.unwrap();
        assert!(out_a.reasoning_text.contains("shortened the conversation"), "{}", out_a.reasoning_text);
        assert!(!out_b.reasoning_text.contains("shortened the conversation"), "compaction leaked to B: {}", out_b.reasoning_text);

        // 2. Process crash mid-turn brings the session back via session/resume on a fresh process!
        let mut req_crash = request("[[crash-after-open]]");
        req_crash.cwd = dir_a.display().to_string();
        let inbox = crate::types::new_steering_inbox();
        inbox.lock().unwrap().push("m1", "[[crash-after-open]] and only the header".into());
        req_crash.steering_inbox = Some(inbox);
        req_crash.resume_session_id = out_a.provider_session_id.clone();
        let (res_rec, _) =
            run_turn_with_events(&fake.provider, req_crash, ctx_for("chat-a", &dir_a, AutonomyPolicy::FullBypass, None)).await;
        let out_rec = res_rec.unwrap();
        assert!(
            out_rec.assistant_text.starts_with("recovered:session/resume:"),
            "expected crash recovery via session/resume, got: {}",
            out_rec.assistant_text
        );
        assert_eq!(out_rec.assistant_text.matches("recovered:").count(), 2, "what came while it worked: {}", out_rec.assistant_text);
        // One whose session is gone begins a new one.
        let mut req_gone = request("anyone there?");
        req_gone.cwd = dir_a.display().to_string();
        req_gone.resume_session_id = Some("s-gone".into());
        let ctx_gone = ctx_for("chat-gone", &dir_a, AutonomyPolicy::FullBypass, None);
        let out_gone = run_turn_with_events(&fake.provider, req_gone, ctx_gone).await.0.unwrap();
        assert!(out_gone.assistant_text.contains("anyone there?"), "{}", out_gone.assistant_text);
        assert!(out_gone.reasoning_text.contains("could not reopen its earlier session"), "{}", out_gone.reasoning_text);
        // Session B's next turn also transparently recovers on the new process via session/resume!
        let mut req_b2 = request("[[inspect]]");
        req_b2.cwd = dir_b.display().to_string();
        req_b2.resume_session_id = out_b.provider_session_id.clone();
        let (res_b2, _) = run_turn_with_events(&fake.provider, req_b2, ctx_for("chat-b", &dir_b, AutonomyPolicy::FullBypass, None)).await;
        let info_b2: Value = serde_json::from_str(&res_b2.unwrap().assistant_text).unwrap();
        assert_eq!(info_b2["reopened"], "session/resume");
        assert_eq!(info_b2["historyLen"], 2);

        shutdown_provider(&fake.provider.id).await;
    }

    #[tokio::test]
    async fn idle_sessions_close_empty_program_ends_and_limit_enforced() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env =
            EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_MAX_SESSIONS", Some("2")), ("NB_ACP_POOL_IDLE_MS", Some("150"))]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dirs: Vec<_> = (0..3).map(|i| make_dir(&format!("D{i}"))).collect();

        // Launch 3 concurrent sessions with max_sessions=2 -> MUST spawn 2 processes (not 1, not 3)!
        let futs = dirs.iter().enumerate().map(|(i, dir)| {
            let mut req = request("[[inspect]]");
            req.cwd = dir.display().to_string();
            run_turn_with_events(&fake.provider, req, ctx_for(&format!("chat-{i}"), dir, AutonomyPolicy::FullBypass, None))
        });
        let results = futures::future::join_all(futs).await;
        let pids: std::collections::HashSet<u64> = results
            .into_iter()
            .map(|(out, _)| serde_json::from_str::<Value>(&out.unwrap().assistant_text).unwrap()["pid"].as_u64().unwrap())
            .collect();
        assert_eq!(pids.len(), 2, "3 sessions with cap=2 should use 2 processes, got pids={pids:?}");
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 2);

        // Wait past idle TTL (150ms): idle sessions close and empty programs end!
        let deadline = Instant::now() + Duration::from_secs(5);
        while live_process_count_for_provider(&fake.provider.id) > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 0, "empty pooled programs must exit after idle sessions close");
    }

    #[tokio::test]
    async fn setting_turns_pooling_off_cleanly() {
        let _guard = POOL_TEST_LOCK.lock().await;
        // Verify both `harness.acp_pool` setting and `NB_ACP_POOL` env override.
        let mut off_map = serde_json::Map::new();
        off_map.insert("acp_pool".into(), json!(false));
        assert!(!enabled_from(None, &off_map), "harness.acp_pool = false disables pooling");
        assert!(enabled_from(None, &serde_json::Map::new()), "default is enabled");
        assert!(enabled_from(Some("1"), &off_map), "env override can force on");
        assert!(!enabled_from(Some("0"), &serde_json::Map::new()), "env override can force off");

        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("0"))]);
        assert!(!enabled());

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("A");
        let dir_b = make_dir("B");
        let mut req_a = request("[[inspect]]");
        req_a.cwd = dir_a.display().to_string();
        let mut req_b = request("[[inspect]]");
        req_b.cwd = dir_b.display().to_string();

        let (res_a, res_b) = tokio::join!(
            run_turn_with_events(&fake.provider, req_a, ctx_for("chat-a", &dir_a, AutonomyPolicy::FullBypass, None)),
            run_turn_with_events(&fake.provider, req_b, ctx_for("chat-b", &dir_b, AutonomyPolicy::FullBypass, None)),
        );
        let pid_a = serde_json::from_str::<Value>(&res_a.0.unwrap().assistant_text).unwrap()["pid"].as_u64().unwrap();
        let pid_b = serde_json::from_str::<Value>(&res_b.0.unwrap().assistant_text).unwrap()["pid"].as_u64().unwrap();
        assert_ne!(pid_a, pid_b, "with pooling off, each chat must start its own process");
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 0);
    }

    /// Round-2 Fix #3: Muse 1.5.5 stays out of the pool on a dedicated process so stopping a chat
    /// with a kept background workflow always kills the process and stops the workflow.
    #[tokio::test]
    async fn fix_r2_3_muse_stays_dedicated_so_stopped_workflows_always_end() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let workflow_agent = MULTI_SESSION_AGENT.replace(
            r#"else if (text.includes("[[compact]]")) {"#,
            r#"else if (text.includes("[[workflow]]")) {
            say(sid, { sessionUpdate: "tool_call", toolCallId: `wf-${sid}`, title: "Workflow build", status: "in_progress" });
            speak(sid, `wf_started:${process.pid}`);
          } else if (text.includes("[[compact]]")) {"#,
        );
        let state_dir = std::env::temp_dir().join(nb_core::new_id("nb-acp-muse-ded"));
        std::fs::create_dir_all(&state_dir).unwrap();
        let node = nb_core::find_cli("node").expect("tests need node");
        let agent_js = state_dir.join("agent.js");
        std::fs::write(&agent_js, workflow_agent).unwrap();
        let script = format!("STATE_DIR='{}' exec '{}' '{}'", state_dir.display(), node.display(), agent_js.display());
        let mut fake = Fake::new(ProviderDriverKind::MuseCli, &script);
        fake.provider.id = nb_core::new_id("dedicated-muse-wf");

        let dir_a = make_dir("WF_A");
        let dir_b = make_dir("WF_B");
        let chat_a = nb_core::new_id("chat-wf-a");
        let chat_b = nb_core::new_id("chat-wf-b");
        let ctx_a = ctx_for(&chat_a, &dir_a, AutonomyPolicy::FullBypass, None);
        assert!(!is_pooled(&fake.provider, Some(&ctx_a)), "Muse must stay out of the pool");

        let mut req_a = request("[[workflow]]");
        req_a.cwd = dir_a.display().to_string();
        let (out_a, _) = run_turn_with_events(&fake.provider, req_a, ctx_a).await;
        let pid_a: u64 = out_a.unwrap().assistant_text.strip_prefix("wf_started:").unwrap().parse().unwrap();
        assert!(crate::has_acp_background_work(&chat_a), "Muse workflow session must stay kept");
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 0, "Muse must not enter the ACP pool");

        // Chat B gets its own dedicated process (distinct PID), never sharing Chat A's Muse process.
        let mut req_b = request("[[inspect]]");
        req_b.cwd = dir_b.display().to_string();
        let (out_b, _) = run_turn_with_events(&fake.provider, req_b, ctx_for(&chat_b, &dir_b, AutonomyPolicy::FullBypass, None)).await;
        let info_b: Value = serde_json::from_str(&out_b.unwrap().assistant_text).unwrap();
        assert_ne!(info_b["pid"].as_u64(), Some(pid_a), "Muse chats must use dedicated processes");

        // Ending Chat A kills its dedicated Muse process immediately so the workflow cannot continue.
        crate::end_background_work(&chat_a).await;
        assert!(!crate::has_acp_background_work(&chat_a));
        #[cfg(unix)]
        {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut alive = true;
            while Instant::now() < deadline {
                alive = std::process::Command::new("kill")
                    .args(["-0", &pid_a.to_string()])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !alive {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            assert!(!alive, "ending Muse chat A must terminate its process pid {pid_a}");
        }
        let _ = std::fs::remove_dir_all(&state_dir);
    }

    // -------------------------------------------------------------------------
    // 3b. Review Regression Tests (each fails without its corresponding fix)
    // -------------------------------------------------------------------------

    /// Fix #1: An agent that ignores `session/cancel` gets no new sessions and exits once siblings finish.
    #[tokio::test]
    async fn fix1_ignored_cancel_drains_and_ends_program_after_sibling_finishes() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[
            ("NB_ACP_POOL", Some("1")),
            ("NB_ACP_POOL_IDLE_MS", Some("5000")),
            ("NB_ACP_POOL_CANCEL_WAIT_MS", Some("200")),
        ]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("IGN_A");
        let dir_b = make_dir("IGN_B");
        let dir_c = make_dir("IGN_C");

        let mut req_a = request("[[ignore-cancel]]");
        req_a.cwd = dir_a.display().to_string();
        let mut req_b = request("[[slow]]");
        req_b.cwd = dir_b.display().to_string();

        let (tx_a, mut rx_a) = mpsc::channel(64);
        let (tx_b, mut rx_b) = mpsc::channel(64);
        let prov_a = fake.provider.clone();
        let prov_b = fake.provider.clone();
        let ctx_a = ctx_for("chat-ign-a", &dir_a, AutonomyPolicy::FullBypass, None);
        let ctx_b = ctx_for("chat-ign-b", &dir_b, AutonomyPolicy::FullBypass, None);

        let task_a = tokio::spawn(async move { run_built_in_turn(&prov_a, req_a, Some(ctx_a), tx_a).await });
        let task_b = tokio::spawn(async move { run_built_in_turn(&prov_b, req_b, Some(ctx_b), tx_b).await });

        // Wait until A prints its PID (`stuck:<pid>`) and B starts streaming on the same process.
        let mut pid_a: u64 = 0;
        while let Some(ev) = rx_a.recv().await {
            if let crate::StreamEvent::TextDelta { text } = ev
                && let Some(rest) = text.trim().strip_prefix("stuck:")
            {
                pid_a = rest.parse().unwrap();
                break;
            }
        }
        assert!(pid_a > 0);
        while !matches!(rx_b.recv().await, Some(crate::StreamEvent::TextDelta { .. })) {}
        let drain_b = tokio::spawn(async move { while rx_b.recv().await.is_some() {} });
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 1);

        // Stop A: stop returns immediately, and background verifier marks pid_a draining after 200ms!
        let stop_t0 = Instant::now();
        task_a.abort();
        let _ = task_a.await;
        assert!(stop_t0.elapsed() < Duration::from_millis(150), "Stop must stay fast for the person");

        // Wait past the 200ms cancel grace period.
        tokio::time::sleep(Duration::from_millis(350)).await;

        // A new Session C MUST NOT land on the poisoned/draining process `pid_a`!
        let mut req_c = request("[[inspect]]");
        req_c.cwd = dir_c.display().to_string();
        let (out_c, _) = run_turn_with_events(&fake.provider, req_c, ctx_for("chat-ign-c", &dir_c, AutonomyPolicy::FullBypass, None)).await;
        let pid_c = serde_json::from_str::<Value>(&out_c.unwrap().assistant_text).unwrap()["pid"].as_u64().unwrap();
        assert_ne!(pid_c, pid_a, "new sessions must not be placed on a process that ignored session/cancel");

        // Sibling B finishes its full reply cleanly, and poisoned `pid_a` exits right after B finishes!
        let out_b = task_b.await.unwrap().unwrap();
        drain_b.await.unwrap();
        assert!(out_b.assistant_text.contains("w60 "), "sibling B must finish cleanly");

        let deadline = Instant::now() + Duration::from_secs(5);
        while live_process_count_for_provider(&fake.provider.id) > 1 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            live_process_count_for_provider(&fake.provider.id),
            1,
            "poisoned process must end as soon as sibling B is through (only C's fresh process remains)"
        );
        #[cfg(unix)]
        {
            // `cli.stop()` waits up to 1s for graceful stdin EOF before SIGTERM/SIGKILL.
            let kill_deadline = Instant::now() + Duration::from_secs(5);
            let mut alive = true;
            while Instant::now() < kill_deadline {
                alive = std::process::Command::new("kill")
                    .args(["-0", &pid_a.to_string()])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !alive {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            assert!(!alive, "poisoned process pid {pid_a} must be dead after sibling B ended");
        }

        shutdown_provider(&fake.provider.id).await;
    }

    /// Fix #2: Aborting a turn while `session/new` is in flight must not leak an orphan session or pin the process open.
    #[tokio::test]
    async fn fix2_abort_during_session_new_does_not_leak_session_or_process() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("120"))]);

        let state_dir = std::env::temp_dir().join(nb_core::new_id("nb-acp-delay-new"));
        std::fs::create_dir_all(&state_dir).unwrap();
        let node = nb_core::find_cli("node").expect("tests need node");
        let agent_js = state_dir.join("agent.js");
        std::fs::write(&agent_js, MULTI_SESSION_AGENT).unwrap();
        let script =
            format!("DELAY_SECOND_NEW_MS=300 STATE_DIR='{}' exec '{}' '{}'", state_dir.display(), node.display(), agent_js.display());
        let mut fake = Fake::new(ProviderDriverKind::AntigravityAcp, &script);
        fake.provider.id = nb_core::new_id("pooled-delay-new");

        let dir_b = make_dir("DN_B");
        let dir_a = make_dir("DN_A");

        // Open Session B first (fast 1st session/new) so the process is live and shared.
        let mut req_b = request("[[slow]]");
        req_b.cwd = dir_b.display().to_string();
        let (tx_b, mut rx_b) = mpsc::channel(64);
        let prov_b = fake.provider.clone();
        let ctx_b = ctx_for("chat-dn-b", &dir_b, AutonomyPolicy::FullBypass, None);
        let task_b = tokio::spawn(async move { run_built_in_turn(&prov_b, req_b, Some(ctx_b), tx_b).await });
        while !matches!(rx_b.recv().await, Some(crate::StreamEvent::TextDelta { .. })) {}
        let drain_b = tokio::spawn(async move { while rx_b.recv().await.is_some() {} });

        // Start Session A (2nd session/new, delayed 300ms) and abort it at 60ms while session/new is still in flight!
        let mut req_a = request("[[inspect]]");
        req_a.cwd = dir_a.display().to_string();
        let (tx_a, _rx_a) = mpsc::channel(16);
        let prov_a = fake.provider.clone();
        let ctx_a = ctx_for("chat-dn-a", &dir_a, AutonomyPolicy::FullBypass, None);
        let task_a = tokio::spawn(async move { run_built_in_turn(&prov_a, req_a, Some(ctx_a), tx_a).await });
        tokio::time::sleep(Duration::from_millis(60)).await;
        task_a.abort();
        let _ = task_a.await;

        // Wait past the 300ms delayed `session/new` response -> pool must close the orphaned session immediately!
        let closed_log = state_dir.join("closed.log");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if std::fs::read_to_string(&closed_log).unwrap_or_default().contains("-2") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let closed = std::fs::read_to_string(&closed_log).unwrap_or_default();
        assert!(closed.contains("-2"), "abandoned session/new must be closed via session/close, closed.log={closed:?}");

        // Finish Session B and wait past idle TTL (120ms): the process MUST exit (0 leaked sessions!).
        task_b.await.unwrap().unwrap();
        drain_b.await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while live_process_count_for_provider(&fake.provider.id) > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            live_process_count_for_provider(&fake.provider.id),
            0,
            "process must exit cleanly with no leaked orphan session from aborted session/new"
        );
        let _ = std::fs::remove_dir_all(&state_dir);
    }

    /// Fix #3: `notify_one()` stores a permit so a wake-up between lock release and `notified().await` is never lost.
    #[tokio::test]
    async fn fix3_reaper_does_not_lose_wakeup_between_check_and_wait() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("50"))]);

        // 1. Direct regression check on the exact window: notify BEFORE `notified().await` is created.
        //    With `notify_waiters()`, this times out; with `notify_one()`, the stored permit wakes immediately.
        let notify = Notify::new();
        notify.notify_one();
        tokio::time::timeout(Duration::from_millis(100), notify.notified())
            .await
            .expect("notify_one() must retain permit when fired before notified().await");

        // 2. End-to-end rapid burst of idle releases where the reaper is actively cycling between check and wait.
        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir = make_dir("WAKE");
        for round in 0..5 {
            let mut req = request("[[inspect]]");
            req.cwd = dir.display().to_string();
            let (out, _) =
                run_turn_with_events(&fake.provider, req, ctx_for(&format!("chat-wake-{round}"), &dir, AutonomyPolicy::FullBypass, None))
                    .await;
            assert!(out.is_ok());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while live_process_count_for_provider(&fake.provider.id) > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 0, "reaper must never miss an idle wake-up");
    }

    /// Fix #4: `SPAWN_GATES` and empty `pool.conns` entries are cleaned up after both failed spawns and ended processes.
    #[tokio::test]
    async fn fix4_spawn_gates_and_empty_pool_entries_are_cleaned_up() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("80"))]);

        // (a) Failed spawn must leave 0 entries in `pool.conns` and `SPAWN_GATES`. The program is there and can't start: without
        // one, NB Code would look for the Antigravity of this computer and start that.
        let dir_fail = make_dir("FAIL_SPAWN");
        let broken = dir_fail.join("broken");
        std::fs::write(&broken, "#!/nonexistent/program\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&broken, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let mut bad_provider = make_multi_fake(ProviderDriverKind::AntigravityAcp).provider.clone();
        bad_provider.id = nb_core::new_id("bad-spawn");
        bad_provider.binary_path = Some(broken.display().to_string());
        let mut req_fail = request("[[inspect]]");
        req_fail.cwd = dir_fail.display().to_string();
        let (res, _) =
            run_turn_with_events(&bad_provider, req_fail, ctx_for("chat-bad", &dir_fail, AutonomyPolicy::FullBypass, None)).await;
        assert!(res.is_err());
        assert_eq!(pool_conns_key_count_for_provider(&bad_provider.id), 0, "failed spawn must not leave empty Vec in pool.conns");
        assert_eq!(spawn_gates_count_for_provider(&bad_provider.id), 0, "failed spawn must not leak SPAWN_GATES entry");

        // (b) Supervised/sandboxed turn (whose PoolKey contains cwd) must clean up `SPAWN_GATES` and `pool.conns` after exit.
        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_ok = make_dir("OK_SPAWN");
        let mut req_ok = request("[[inspect]]");
        req_ok.cwd = dir_ok.display().to_string();
        let (res_ok, _) =
            run_turn_with_events(&fake.provider, req_ok, ctx_for("chat-ok", &dir_ok, AutonomyPolicy::Propose, Some("Allow"))).await;
        assert!(res_ok.is_ok());
        assert_eq!(spawn_gates_count_for_provider(&fake.provider.id), 0, "SPAWN_GATES entry must be evicted once spawn finishes");

        let deadline = Instant::now() + Duration::from_secs(3);
        while live_process_count_for_provider(&fake.provider.id) > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(pool_conns_key_count_for_provider(&fake.provider.id), 0, "empty pool.conns entry must be removed");
        assert_eq!(spawn_gates_count_for_provider(&fake.provider.id), 0);
    }

    /// Fix #5: `session_mcp_fingerprint` hashes configured connectors so changing/removing one invalidates the warm session.
    #[tokio::test]
    async fn fix5_connector_change_invalidates_warm_session_fingerprint() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let dir = make_dir("MCP_FP");
        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);

        let cfg1 = crate::mcp::tests::connector(json!({
            "name": "Linear",
            "url": "https://mcp.linear.app/v1",
            "enabled": true,
        }));
        let cfg2 = crate::mcp::tests::connector(json!({
            "name": "Linear",
            "url": "https://mcp.linear.app/v2",
            "enabled": true,
        }));
        let mcp_v1 = Arc::new(crate::mcp::McpManager::with_servers(vec![cfg1], dir.join("mcp-tools-1.json")));
        let mcp_v2 = Arc::new(crate::mcp::McpManager::with_servers(vec![cfg2], dir.join("mcp-tools-2.json")));
        let mcp_empty = Arc::new(crate::mcp::McpManager::with_servers(vec![], dir.join("mcp-tools-3.json")));

        let mut ctx1 = ctx_for("chat-mcp", &dir, AutonomyPolicy::FullBypass, None);
        ctx1.mcp = Some(mcp_v1);
        let mut ctx2 = ctx_for("chat-mcp", &dir, AutonomyPolicy::FullBypass, None);
        ctx2.mcp = Some(mcp_v2);
        let mut ctx3 = ctx_for("chat-mcp", &dir, AutonomyPolicy::FullBypass, None);
        ctx3.mcp = Some(mcp_empty);

        let caller = crate::cli_bridges::caller_in_sandbox(Some(&ctx1), TurnMode::Build);
        let fp1 = session_mcp_fingerprint(&dir.display().to_string(), &caller, Some(&ctx1));
        let fp2 = session_mcp_fingerprint(&dir.display().to_string(), &caller, Some(&ctx2));
        let fp3 = session_mcp_fingerprint(&dir.display().to_string(), &caller, Some(&ctx3));
        assert_ne!(fp1, fp2, "changing connector URL must change session_mcp_fingerprint");
        assert_ne!(fp1, fp3, "removing connector must change session_mcp_fingerprint");

        // End-to-end: Turn 1 opens warm session with mcp_v1; Turn 2 with mcp_v2 must NOT reuse warm
        // session directly — it closes the stale warm slot and reopens via `session/resume`!
        let mut req1 = request("[[inspect]]");
        req1.cwd = dir.display().to_string();
        let (out1, _) = run_turn_with_events(&fake.provider, req1, ctx1).await;
        let info1: Value = serde_json::from_str(&out1.unwrap().assistant_text).unwrap();
        let sid = info1["sessionId"].as_str().unwrap().to_string();
        assert_eq!(info1["reopened"], json!(false));

        let mut req2 = request("[[inspect]]");
        req2.cwd = dir.display().to_string();
        req2.resume_session_id = Some(sid);
        let (out2, _) = run_turn_with_events(&fake.provider, req2, ctx2).await;
        let info2: Value = serde_json::from_str(&out2.unwrap().assistant_text).unwrap();
        assert_eq!(
            info2["reopened"],
            json!("session/resume"),
            "changing a connector must invalidate the warm idle session and reopen via session/resume: {info2}"
        );

        shutdown_provider(&fake.provider.id).await;
    }

    /// Fix #6: `is_pooled(provider, ctx)` accurately tells `nb-daemon`'s governor whether a turn will share a pooled process.
    #[tokio::test]
    async fn fix6_is_pooled_matches_pool_eligibility() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let dir = make_dir("GOV");
        let ctx_own = ctx_for("chat-gov", &dir, AutonomyPolicy::FullBypass, None);
        let stranger = OutsideCopy::new();
        let ctx_stranger = ctx_for("chat-str", &stranger.0, AutonomyPolicy::FullBypass, None);
        let mut ctx_away = ctx_for("chat-aw", &dir, AutonomyPolicy::FullBypass, None);
        ctx_away.away = Some(crate::away::Away::container("box".into(), "c1".into(), "chat-aw".into(), "docker".into()));

        let ag = make_multi_fake(ProviderDriverKind::AntigravityAcp).provider.clone();
        let muse = make_multi_fake(ProviderDriverKind::MuseCli).provider.clone();
        let grok = make_multi_fake(ProviderDriverKind::GrokAcp).provider.clone();
        let cursor = make_multi_fake(ProviderDriverKind::CursorCli).provider.clone();
        let claude = make_multi_fake(ProviderDriverKind::ClaudeCli).provider.clone();

        {
            let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1"))]);
            assert!(!is_pooled(&ag, None), "turns without ToolContext always get a dedicated process");
            assert!(!is_pooled(&grok, None), "turns without ToolContext always get a dedicated process");
            assert!(is_pooled(&ag, Some(&ctx_own)));
            assert!(!is_pooled(&muse, Some(&ctx_own)), "Muse stays dedicated so stopped workflows end");
            assert!(is_pooled(&grok, Some(&ctx_own)));
            assert!(!is_pooled(&cursor, Some(&ctx_own)));
            assert!(!is_pooled(&claude, Some(&ctx_own)));
            assert!(!is_pooled(&ag, Some(&ctx_stranger)), "stranger's copy must never report pooled");
            assert!(!is_pooled(&ag, Some(&ctx_away)), "remote computer must never report pooled");
        }
        {
            let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("0"))]);
            assert!(!is_pooled(&ag, None), "kill switch must make is_pooled return false");
            assert!(!is_pooled(&ag, Some(&ctx_own)));
        }
    }

    /// Round-2 Fix #1: Stop then immediately resend (10ms later) while the agent takes 300ms to
    /// answer `session/cancel`: `acquire` waits for the old cancel to settle (or drain) and the
    /// old verifier never closes the new reply. Second reply arrives whole.
    #[tokio::test]
    async fn fix_r2_1_stop_then_immediate_resend_waits_for_cancel_and_completes() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[
            ("NB_ACP_POOL", Some("1")),
            ("NB_ACP_POOL_IDLE_MS", Some("5000")),
            ("NB_ACP_POOL_CANCEL_WAIT_MS", Some("1500")),
        ]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("RESEND_A");
        let dir_b = make_dir("RESEND_B");

        // Keep a sibling idle session on the same process so the process stays alive while A cancels.
        let mut req_b = request("[[inspect]]");
        req_b.cwd = dir_b.display().to_string();
        let (out_b, _) = run_turn_with_events(&fake.provider, req_b, ctx_for("chat-res-b", &dir_b, AutonomyPolicy::FullBypass, None)).await;
        let pid_shared = serde_json::from_str::<Value>(&out_b.unwrap().assistant_text).unwrap()["pid"].as_u64().unwrap();

        // Start A on the same process with an agent that answers `session/cancel` after 300ms.
        let mut req_a1 = request("[[delay-cancel:300]]");
        req_a1.cwd = dir_a.display().to_string();
        let (tx_a1, mut rx_a1) = mpsc::channel(64);
        let prov_a1 = fake.provider.clone();
        let ctx_a1 = ctx_for("chat-res-a", &dir_a, AutonomyPolicy::FullBypass, None);
        let task_a1 = tokio::spawn(async move { run_built_in_turn(&prov_a1, req_a1, Some(ctx_a1), tx_a1).await });

        let mut sid_a = String::new();
        while let Some(ev) = rx_a1.recv().await {
            if let crate::StreamEvent::TextDelta { text } = ev
                && let Some(rest) = text.trim().strip_prefix("armed:")
            {
                let mut parts = rest.splitn(2, ':');
                let pid: u64 = parts.next().unwrap().parse().unwrap();
                assert_eq!(pid, pid_shared);
                sid_a = parts.next().unwrap().to_string();
                break;
            }
        }
        assert!(!sid_a.is_empty());

        // Stop A, wait only 10ms, and immediately send the next message with the same `resume_id`.
        task_a1.abort();
        let _ = task_a1.await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let t_resend = Instant::now();
        let mut req_a2 = request("[[stream-whole:SECOND]]");
        req_a2.cwd = dir_a.display().to_string();
        req_a2.resume_session_id = Some(sid_a.clone());
        let (out_a2, _) =
            run_turn_with_events(&fake.provider, req_a2, ctx_for("chat-res-a", &dir_a, AutonomyPolicy::FullBypass, None)).await;
        let elapsed = t_resend.elapsed();
        let text_a2 = out_a2.expect("second reply must not be killed by old cancel verifier").assistant_text;
        assert!(elapsed >= Duration::from_millis(250), "acquire must wait for 300ms cancel to settle, took {elapsed:?}");
        assert!(text_a2.contains("SECOND:1 ") && text_a2.contains("SECOND:8 "), "second reply must arrive whole: {text_a2:?}");
        assert!(text_a2.contains(&format!("END:{pid_shared}")), "resumed cleanly on the same healthy process: {text_a2:?}");

        shutdown_provider(&fake.provider.id).await;
    }

    /// Round-2 Fix #2: A turn that exits `converse` with an error (`?`, e.g. silence timeout) while
    /// a prompt is still open must cancel, enter `Cancelling`, verify, and drain an unresponsive process.
    #[tokio::test]
    async fn fix_r2_2_error_during_open_prompt_cancels_and_verifies() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[
            ("NB_ACP_POOL", Some("1")),
            ("NB_ACP_POOL_IDLE_MS", Some("5000")),
            ("NB_ACP_POOL_CANCEL_WAIT_MS", Some("200")),
            ("NB_ACP_TEST_SILENCE_MS", Some("120")),
        ]);

        let state_dir = std::env::temp_dir().join(nb_core::new_id("nb-acp-err-cancel"));
        std::fs::create_dir_all(&state_dir).unwrap();
        let node = nb_core::find_cli("node").expect("tests need node");
        let agent_js = state_dir.join("agent.js");
        std::fs::write(&agent_js, MULTI_SESSION_AGENT).unwrap();
        let script = format!("STATE_DIR='{}' exec '{}' '{}'", state_dir.display(), node.display(), agent_js.display());
        let mut fake = Fake::new(ProviderDriverKind::AntigravityAcp, &script);
        fake.provider.id = nb_core::new_id("pooled-err-cancel");

        let dir_a = make_dir("ERR_A");
        let dir_b = make_dir("ERR_B");

        // Warm one process with sibling B so the shared process stays up until drained.
        let mut req_b = request("[[inspect]]");
        req_b.cwd = dir_b.display().to_string();
        let (out_b, _) = run_turn_with_events(&fake.provider, req_b, ctx_for("chat-err-b", &dir_b, AutonomyPolicy::FullBypass, None)).await;
        let pid_old = serde_json::from_str::<Value>(&out_b.unwrap().assistant_text).unwrap()["pid"].as_u64().unwrap();

        // Turn A enters `converse` on `[[silent-ignore-cancel]]` and exits via `?` on 120ms silence timeout!
        let mut req_a = request("[[silent-ignore-cancel]]");
        req_a.cwd = dir_a.display().to_string();
        let (res_a, _) = run_turn_with_events(&fake.provider, req_a, ctx_for("chat-err-a", &dir_a, AutonomyPolicy::FullBypass, None)).await;
        assert!(res_a.is_err(), "silent turn must fail with timeout error");

        // Wait past the 200ms cancel grace period: `close_now()` must have sent `session/cancel`,
        // noticed the agent ignored it, and drained + shut down `pid_old`!
        let cancelled_log = state_dir.join("cancelled.log");
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if std::fs::read_to_string(&cancelled_log).unwrap_or_default().contains("s-")
                && live_process_count_for_provider(&fake.provider.id) == 0
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let cancelled = std::fs::read_to_string(&cancelled_log).unwrap_or_default();
        assert!(!cancelled.trim().is_empty(), "close_now on error with open prompt MUST send session/cancel");
        assert_eq!(
            live_process_count_for_provider(&fake.provider.id),
            0,
            "unresponsive process pid {pid_old} must be drained and shut down after open-prompt error"
        );
        let _ = std::fs::remove_dir_all(&state_dir);
    }

    /// Round-2 Fix #4 (flipped per lead): An intentionally detached command (`nohup ... &`, parent 1)
    /// survives session close (so user-requested dev servers stay up, matching `ProcessTree`), while
    /// a direct descendant of the shared program ends with the program when the program closes.
    #[cfg(unix)]
    #[tokio::test]
    async fn fix_r2_4_detached_command_survives_close_while_child_ends_with_program() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        struct KillOnDrop(i32);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                unsafe { libc::kill(self.0, libc::SIGKILL) };
            }
        }

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("BG_DETACHED");
        let dir_b = make_dir("BG_CHILD");

        // Session A starts an intentionally detached command (`nohup sleep 300 &`, parent 1).
        let mut req_a = request("[[spawn-detached]]");
        req_a.cwd = dir_a.display().to_string();
        let (out_a, _) = run_turn_with_events(&fake.provider, req_a, ctx_for("chat-bg-a", &dir_a, AutonomyPolicy::FullBypass, None)).await;
        let info_a: Value = serde_json::from_str(&out_a.unwrap().assistant_text).unwrap();
        let detached_pid = info_a["bgPid"].as_u64().unwrap() as i32;
        let _cleanup_detached = KillOnDrop(detached_pid);

        // Session B on the SAME shared program starts a direct descendant (`sleep 300`).
        let mut req_b = request("[[spawn-child]]");
        req_b.cwd = dir_b.display().to_string();
        let (out_b, _) = run_turn_with_events(&fake.provider, req_b, ctx_for("chat-bg-b", &dir_b, AutonomyPolicy::FullBypass, None)).await;
        let info_b: Value = serde_json::from_str(&out_b.unwrap().assistant_text).unwrap();
        let child_pid = info_b["childPid"].as_u64().unwrap() as i32;
        let _cleanup_child = KillOnDrop(child_pid);
        assert_eq!(info_a["pid"], info_b["pid"], "A and B must share one pooled process");

        let is_alive = |pid: i32| unsafe { libc::kill(pid, 0) == 0 };
        assert!(is_alive(detached_pid), "detached command must be alive before close");
        assert!(is_alive(child_pid), "direct child must be alive before close");

        // Close Session A while Session B stays open: detached command MUST survive!
        close_chat_sessions("chat-bg-a").await;
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(is_alive(detached_pid), "detached command {detached_pid} must survive session close (dev servers stay up)");
        assert!(is_alive(child_pid), "sibling child {child_pid} must stay alive while shared program is open");

        // Close Session B -> shared program is now empty and ends -> direct child dies with it,
        // while the detached command still survives!
        close_chat_sessions("chat-bg-b").await;
        let deadline = Instant::now() + Duration::from_secs(5);
        while is_alive(child_pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(!is_alive(child_pid), "direct descendant {child_pid} must end along with the shared program");
        assert!(is_alive(detached_pid), "detached command {detached_pid} must still survive after program exit");

        shutdown_provider(&fake.provider.id).await;
    }

    /// Final review #2: Signing in or out in NB Code drains that provider's shared programs even
    /// when credentials live in OS Keychain (no file change). The next turn immediately starts a
    /// new shared program while a running turn of another chat finishes its reply cleanly first.
    #[tokio::test]
    async fn fix_r2_7_sign_in_drains_provider_while_running_sibling_finishes() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let fake = make_multi_fake(ProviderDriverKind::AntigravityAcp);
        let dir_a = make_dir("SIGNIN_A");
        let dir_b = make_dir("SIGNIN_B");

        // Start Chat A streaming on the first shared process.
        let mut req_a = request("[[slow]]");
        req_a.cwd = dir_a.display().to_string();
        let (tx_a, mut rx_a) = mpsc::channel(64);
        let prov_a = fake.provider.clone();
        let ctx_a = ctx_for("chat-si-a", &dir_a, AutonomyPolicy::FullBypass, None);
        let task_a = tokio::spawn(async move { run_built_in_turn(&prov_a, req_a, Some(ctx_a), tx_a).await });

        while !matches!(rx_a.recv().await, Some(crate::StreamEvent::TextDelta { .. })) {}
        let drain_a = tokio::spawn(async move { while rx_a.recv().await.is_some() {} });

        // Capture PID of the first shared process via a quick sibling inspect on the same program.
        let mut req_probe = request("[[inspect]]");
        req_probe.cwd = dir_b.display().to_string();
        let (out_probe, _) =
            run_turn_with_events(&fake.provider, req_probe, ctx_for("chat-si-probe", &dir_b, AutonomyPolicy::FullBypass, None)).await;
        let pid_old = serde_json::from_str::<Value>(&out_probe.unwrap().assistant_text).unwrap()["pid"].as_u64().unwrap();
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 1);

        // User signs in to another account in NB Code (e.g. macOS Keychain — PoolKey unchanged!):
        // `drain_provider` removes the old program from POOL so the next turn starts a fresh one.
        drain_provider(&fake.provider.id);

        // Next turn (Chat B) MUST get a brand-new shared process right away!
        let mut req_b = request("[[inspect]]");
        req_b.cwd = dir_b.display().to_string();
        let (out_b, _) = run_turn_with_events(&fake.provider, req_b, ctx_for("chat-si-b", &dir_b, AutonomyPolicy::FullBypass, None)).await;
        let pid_new = serde_json::from_str::<Value>(&out_b.unwrap().assistant_text).unwrap()["pid"].as_u64().unwrap();
        assert_ne!(pid_new, pid_old, "next turn after sign-in must start a new shared program");

        // Chat A's running turn on the old process MUST finish its full reply cleanly first!
        let out_a = task_a.await.unwrap().expect("running sibling must finish its reply cleanly");
        drain_a.await.unwrap();
        assert!(out_a.assistant_text.contains("w60 "), "running sibling must complete full reply: {}", out_a.assistant_text);

        // Once Chat A finishes, the old process exits cleanly (leaving only `pid_new`).
        #[cfg(unix)]
        {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut alive = true;
            while Instant::now() < deadline {
                alive = std::process::Command::new("kill")
                    .args(["-0", &pid_old.to_string()])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !alive {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            assert!(!alive, "drained old program pid {pid_old} must exit after running sibling finishes");
        }
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 1, "only the fresh post-sign-in program remains");

        shutdown_provider(&fake.provider.id).await;
    }

    /// Round-2 Fix #5: Going through `crate::run_provider_turn` (not `play_turn`) must keep the warm
    /// session alive across consecutive Antigravity/Grok turns, and close it only when switching providers.
    #[tokio::test]
    async fn fix_r2_5_run_provider_turn_reuses_warm_session_and_closes_on_provider_switch() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let state_a = std::env::temp_dir().join(nb_core::new_id("nb-acp-rpt-a"));
        let state_b = std::env::temp_dir().join(nb_core::new_id("nb-acp-rpt-b"));
        std::fs::create_dir_all(&state_a).unwrap();
        std::fs::create_dir_all(&state_b).unwrap();
        let node = nb_core::find_cli("node").expect("tests need node");
        let js_a = state_a.join("agent.js");
        let js_b = state_b.join("agent.js");
        std::fs::write(&js_a, MULTI_SESSION_AGENT).unwrap();
        std::fs::write(&js_b, MULTI_SESSION_AGENT).unwrap();

        let mut fake_ag = Fake::new(
            ProviderDriverKind::AntigravityAcp,
            &format!("STATE_DIR='{}' exec '{}' '{}'", state_a.display(), node.display(), js_a.display()),
        );
        fake_ag.provider.id = nb_core::new_id("rpt-ag");
        let mut fake_grok = Fake::new(
            ProviderDriverKind::GrokAcp,
            &format!("STATE_DIR='{}' exec '{}' '{}'", state_b.display(), node.display(), js_b.display()),
        );
        fake_grok.provider.id = nb_core::new_id("rpt-grok");

        let dir = make_dir("RPT");
        let chat = nb_core::new_id("chat-rpt");

        // Turn 1 through `run_provider_turn` on Antigravity: opens session s1.
        let mut req1 = request("[[inspect]]");
        req1.cwd = dir.display().to_string();
        req1.lane_id = None;
        let (tx1, mut rx1) = mpsc::channel(64);
        let drain1 = tokio::spawn(async move { while rx1.recv().await.is_some() {} });
        let out1 = crate::run_provider_turn(&fake_ag.provider, req1, Some(ctx_for(&chat, &dir, AutonomyPolicy::FullBypass, None)), tx1)
            .await
            .unwrap();
        drain1.await.unwrap();
        let info1: Value = serde_json::from_str(&out1.assistant_text).unwrap();
        let sid1 = info1["sessionId"].as_str().unwrap().to_string();
        assert_eq!(info1["reopened"], json!(false));

        // Turn 2 through `run_provider_turn` on SAME Antigravity provider: MUST reuse warm session (0 closes, 0 resumes)!
        let mut req2 = request("[[inspect]]");
        req2.cwd = dir.display().to_string();
        req2.lane_id = None;
        req2.resume_session_id = Some(sid1.clone());
        let (tx2, mut rx2) = mpsc::channel(64);
        let drain2 = tokio::spawn(async move { while rx2.recv().await.is_some() {} });
        let out2 = crate::run_provider_turn(&fake_ag.provider, req2, Some(ctx_for(&chat, &dir, AutonomyPolicy::FullBypass, None)), tx2)
            .await
            .unwrap();
        drain2.await.unwrap();
        let info2: Value = serde_json::from_str(&out2.assistant_text).unwrap();
        assert_eq!(info2["pid"], info1["pid"]);
        assert_eq!(info2["reopened"], json!(false), "second turn via run_provider_turn must use warm session without resume: {info2}");
        assert!(!state_a.join("closed.log").exists(), "run_provider_turn must NOT close warm session when continuing on the same provider");
        assert!(
            !state_a.join("resumed.log").exists(),
            "run_provider_turn must NOT pay session/resume when continuing on the same provider"
        );

        // Turn 3 through `run_provider_turn` switching to Grok: MUST close Antigravity's warm session!
        let mut req3 = request("[[inspect]]");
        req3.cwd = dir.display().to_string();
        req3.lane_id = None;
        let (tx3, mut rx3) = mpsc::channel(64);
        let drain3 = tokio::spawn(async move { while rx3.recv().await.is_some() {} });
        let out3 = crate::run_provider_turn(&fake_grok.provider, req3, Some(ctx_for(&chat, &dir, AutonomyPolicy::FullBypass, None)), tx3)
            .await
            .unwrap();
        drain3.await.unwrap();
        assert!(out3.assistant_text.contains("sessionId"));

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if std::fs::read_to_string(state_a.join("closed.log")).unwrap_or_default().contains(&sid1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let closed_a = std::fs::read_to_string(state_a.join("closed.log")).unwrap_or_default();
        assert!(closed_a.contains(&sid1), "switching to another provider must close the old provider's warm session");

        shutdown_provider(&fake_ag.provider.id).await;
        shutdown_provider(&fake_grok.provider.id).await;
        let _ = std::fs::remove_dir_all(&state_a);
        let _ = std::fs::remove_dir_all(&state_b);
    }

    /// Round-2 Fix #6: Auth failure drains the shared process and retries once on a fresh process
    /// (if nothing was said yet); changing the auth token file rolls `PoolKey` to a fresh process.
    #[tokio::test]
    async fn fix_r2_6_auth_failure_drains_and_retries_once_and_account_file_change_rolls_pool() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let state_dir = std::env::temp_dir().join(nb_core::new_id("nb-acp-auth-drain"));
        let gemini_dir = state_dir.join("gemini-home");
        std::fs::create_dir_all(gemini_dir.join("antigravity-acp")).unwrap();
        let auth_file = state_dir.join("auth.state");
        let token_file = gemini_dir.join("antigravity-acp/antigravity-oauth-token");
        std::fs::write(&token_file, "acct-1").unwrap();
        std::fs::write(&auth_file, "signed_out").unwrap();

        let _env = EnvGuard::set(&[
            ("NB_ACP_POOL", Some("1")),
            ("NB_ACP_POOL_IDLE_MS", Some("5000")),
            ("GEMINI_HOME", Some(gemini_dir.to_str().unwrap())),
        ]);

        let node = nb_core::find_cli("node").expect("tests need node");
        let agent_js = state_dir.join("agent.js");
        // Flip auth.state from `signed_out` to `signed_in` the first time a process rejects a prompt
        // (simulating the user having run `agy login` in a terminal while the old shared process was up).
        let auth_agent = MULTI_SESSION_AGENT.replace(
            r#"if (startupAuth === "signed_out") {
          return send({ id: msg.id, error: { code: -32000, message: "Authentication required" } });
        }"#,
            r#"if (startupAuth === "signed_out") {
          if (process.env.FLIP_ON_FAIL === "1" && process.env.AUTH_FILE) {
            fs.writeFileSync(process.env.AUTH_FILE, "signed_in");
          }
          return send({ id: msg.id, error: { code: -32000, message: "Authentication required" } });
        }"#,
        );
        std::fs::write(&agent_js, auth_agent).unwrap();
        let script = format!(
            "FLIP_ON_FAIL=1 AUTH_FILE='{}' STATE_DIR='{}' exec '{}' '{}'",
            auth_file.display(),
            state_dir.display(),
            node.display(),
            agent_js.display()
        );
        let mut fake = Fake::new(ProviderDriverKind::AntigravityAcp, &script);
        fake.provider.id = nb_core::new_id("pooled-auth");

        let dir = make_dir("AUTH");
        let mut req1 = request("[[inspect]]");
        req1.cwd = dir.display().to_string();
        // Attempt 1 hits `-32000` on the stale signed-out process -> drains it, retries once on a
        // fresh process (which reads `signed_in`), and succeeds!
        let (out1, _) = run_turn_with_events(&fake.provider, req1, ctx_for("chat-auth-1", &dir, AutonomyPolicy::FullBypass, None)).await;
        let info1: Value = serde_json::from_str(&out1.expect("one retry on fresh process must succeed").assistant_text).unwrap();
        let pid1 = info1["pid"].as_u64().unwrap();
        assert_eq!(live_process_count_for_provider(&fake.provider.id), 1, "old signed-out process must have been drained");

        // Part B: Simulate `agy login` switching to a different account while the process stays warm ->
        // token file metadata changes -> PoolKey changes -> next turn spawns a NEW shared process!
        tokio::time::sleep(Duration::from_millis(20)).await;
        std::fs::write(&token_file, "acct-2-longer-token").unwrap();
        let mut req2 = request("[[inspect]]");
        req2.cwd = dir.display().to_string();
        let (out2, _) = run_turn_with_events(&fake.provider, req2, ctx_for("chat-auth-2", &dir, AutonomyPolicy::FullBypass, None)).await;
        let info2: Value = serde_json::from_str(&out2.unwrap().assistant_text).unwrap();
        let pid2 = info2["pid"].as_u64().unwrap();
        assert_ne!(pid1, pid2, "changing auth token file must roll PoolKey onto a fresh process");

        // Part C: If the user is genuinely still signed out (no flip), retry fails once cleanly with
        // auth_failed (no infinite loop) and drains the shared process.
        std::fs::write(&auth_file, "signed_out").unwrap();
        let script_still_out = format!(
            "FLIP_ON_FAIL=0 AUTH_FILE='{}' STATE_DIR='{}' exec '{}' '{}'",
            auth_file.display(),
            state_dir.display(),
            node.display(),
            agent_js.display()
        );
        let mut fake_out = Fake::new(ProviderDriverKind::AntigravityAcp, &script_still_out);
        fake_out.provider.id = nb_core::new_id("pooled-auth-out");
        let mut req3 = request("[[inspect]]");
        req3.cwd = dir.display().to_string();
        let (out3, ev3) =
            run_turn_with_events(&fake_out.provider, req3, ctx_for("chat-auth-3", &dir, AutonomyPolicy::FullBypass, None)).await;
        assert!(out3.is_err());
        assert!(
            ev3.iter().any(|e| matches!(e, crate::StreamEvent::Error { code, .. } if code == "auth_failed")),
            "persistent auth failure must report auth_failed: {ev3:?}"
        );
        assert_eq!(live_process_count_for_provider(&fake_out.provider.id), 0, "signed-out shared process must be drained");

        shutdown_provider(&fake.provider.id).await;
        let _ = std::fs::remove_dir_all(&state_dir);
    }

    /// SIGTERM to a dedicated Antigravity-like agent (replies `end_turn` in ~1 ms, exits code 0 in
    /// ~180 ms while stdin is still open) must fail with "exited before it answered" (counting as
    /// interrupted), while a turn that really finishes right before normal teardown succeeds once.
    #[cfg(unix)]
    #[tokio::test]
    async fn sigterm_dedicated_agent_counts_as_interrupted_and_normal_end_does_not_repeat() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("0"))]);

        let state_dir = std::env::temp_dir().join(nb_core::new_id("nb-acp-sigterm-ded"));
        std::fs::create_dir_all(&state_dir).unwrap();
        let node = nb_core::find_cli("node").expect("tests need node");
        let agent_js = state_dir.join("agent.js");
        std::fs::write(&agent_js, MULTI_SESSION_AGENT).unwrap();
        let script =
            format!("ANTIGRAVITY_SIGTERM=1 STATE_DIR='{}' exec '{}' '{}'", state_dir.display(), node.display(), agent_js.display());
        let mut fake = Fake::new(ProviderDriverKind::AntigravityAcp, &script);
        fake.provider.id = nb_core::new_id("sigterm-ded");

        let dir_killed = make_dir("SIG_DED_KILL");
        let mut req1 = request("[[wait-tool]]");
        req1.cwd = dir_killed.display().to_string();
        let (tx1, mut rx1) = mpsc::channel(64);
        let prov1 = fake.provider.clone();
        let ctx1 = ctx_for("chat-sig-ded-1", &dir_killed, AutonomyPolicy::FullBypass, None);
        let task1 = tokio::spawn(async move { run_built_in_turn(&prov1, req1, Some(ctx1), tx1).await });
        let events1 = tokio::spawn(async move {
            let mut out = Vec::new();
            while let Some(ev) = rx1.recv().await {
                out.push(ev);
            }
            out
        });

        // Wait until the agent wrote its exact PID and emitted `sleep 120` in_progress.
        let pid_file = dir_killed.join("agent.pid");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut agent_pid: i32 = 0;
        while Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(&pid_file)
                && let Ok(p) = raw.trim().parse::<i32>()
            {
                agent_pid = p;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(agent_pid > 0, "dedicated agent did not record its PID");

        // Send SIGTERM ONLY to the exact agent PID we started (never pkill).
        unsafe { libc::kill(agent_pid, libc::SIGTERM) };

        let res1 = task1.await.unwrap();
        let ev1 = events1.await.unwrap();
        let err1 = res1.expect_err("SIGTERM-killed turn must NOT look finished").to_string();
        assert!(err1.contains(crate::CUT_OFF), "expected interrupted exit error, got: {err1}");
        assert!(
            ev1.iter().any(|e| matches!(e, crate::StreamEvent::Error { code, retryable: true, .. } if code == "acp_error")),
            "must emit retryable acp_error for interrupted turn: {ev1:?}"
        );

        // Negative case: a turn that genuinely finishes right before normal teardown succeeds cleanly once.
        let dir_ok = make_dir("SIG_DED_OK");
        let mut req2 = request("[[inspect]]");
        req2.cwd = dir_ok.display().to_string();
        let (res2, ev2) =
            run_turn_with_events(&fake.provider, req2, ctx_for("chat-sig-ded-2", &dir_ok, AutonomyPolicy::FullBypass, None)).await;
        let info2: Value = serde_json::from_str(&res2.expect("normal finished turn must succeed").assistant_text).unwrap();
        assert_eq!(info2["historyLen"], json!(1), "normal turn must run exactly once");
        assert!(!ev2.iter().any(|e| matches!(e, crate::StreamEvent::Error { .. })));

        let _ = std::fs::remove_dir_all(&state_dir);
    }

    /// SIGTERM to a shared pooled Antigravity-like program interrupts every active chat in that
    /// program (each once), lets output-less chats recover once on a fresh process, never re-runs
    /// an already-finished chat, and never marks a turn interrupted on a normal NB Code shutdown.
    #[cfg(unix)]
    #[tokio::test]
    async fn sigterm_shared_pool_interrupts_every_active_chat_once_and_normal_end_does_not_repeat() {
        sigterm_under_three_replies(ProviderDriverKind::AntigravityAcp, "ANTIGRAVITY_SIGTERM").await;
    }

    /// Dec 31 2026: the shared Grok program got a signal twice, with three replies running each time, and all were lost.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_grok_program_that_is_ended_from_outside_loses_no_reply() {
        sigterm_under_three_replies(ProviderDriverKind::GrokAcp, "GROK_SIGTERM").await;
    }

    #[cfg(unix)]
    async fn sigterm_under_three_replies(driver: ProviderDriverKind, mode: &str) {
        let _guard = POOL_TEST_LOCK.lock().await;
        let _env = EnvGuard::set(&[("NB_ACP_POOL", Some("1")), ("NB_ACP_POOL_IDLE_MS", Some("5000"))]);

        let state_dir = std::env::temp_dir().join(nb_core::new_id("nb-acp-sigterm-pool"));
        std::fs::create_dir_all(&state_dir).unwrap();
        let node = nb_core::find_cli("node").expect("tests need node");
        let agent_js = state_dir.join("agent.js");
        std::fs::write(&agent_js, MULTI_SESSION_AGENT).unwrap();
        let script = format!("{mode}=1 STATE_DIR='{}' exec '{}' '{}'", state_dir.display(), node.display(), agent_js.display());
        let mut fake = Fake::new(driver, &script);
        fake.provider.id = nb_core::new_id("sigterm-pool");

        let dir_z = make_dir("SIG_POOL_Z");
        let dir_a = make_dir("SIG_POOL_A");
        let dir_b = make_dir("SIG_POOL_B");
        let dir_c = make_dir("SIG_POOL_C");

        // Chat Z finishes normally before SIGTERM and sits idle on the shared process.
        let mut req_z = request("[[inspect]]");
        req_z.cwd = dir_z.display().to_string();
        let (out_z, _) = run_turn_with_events(&fake.provider, req_z, ctx_for("chat-sig-z", &dir_z, AutonomyPolicy::FullBypass, None)).await;
        let info_z: Value = serde_json::from_str(&out_z.unwrap().assistant_text).unwrap();
        let pid_shared = info_z["pid"].as_u64().unwrap() as i32;
        assert_eq!(info_z["historyLen"], json!(1));

        // Start 3 active chats on the SAME shared process:
        // - A and B emit `sleep 120` in_progress (has_output == true -> cut off, and the daemon goes on with it)
        // - C emits nothing yet (has_output == false -> recovers once on a fresh shared process)
        let spawn_turn = |chat: &str, dir: &std::path::Path, prompt: &str| {
            let mut req = request(prompt);
            req.cwd = dir.display().to_string();
            let (tx, mut rx) = mpsc::channel(64);
            let prov = fake.provider.clone();
            let ctx = ctx_for(chat, dir, AutonomyPolicy::FullBypass, None);
            let handle = tokio::spawn(async move { run_built_in_turn(&prov, req, Some(ctx), tx).await });
            let evs = tokio::spawn(async move {
                let mut out = Vec::new();
                while let Some(ev) = rx.recv().await {
                    out.push(ev);
                }
                out
            });
            (handle, evs)
        };

        let (task_a, ev_a) = spawn_turn("chat-sig-a", &dir_a, "[[wait-tool]]");
        let (task_b, ev_b) = spawn_turn("chat-sig-b", &dir_b, "[[wait-tool]]");
        let (task_c, ev_c) = spawn_turn("chat-sig-c", &dir_c, "[[wait-silent]]");

        // Wait until all 3 active chats are inside `session/prompt` on `pid_shared`.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let ready = [&dir_a, &dir_b, &dir_c]
                .iter()
                .all(|d| std::fs::read_to_string(d.join("agent.pid")).ok().and_then(|s| s.trim().parse::<i32>().ok()) == Some(pid_shared));
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for d in [&dir_a, &dir_b, &dir_c] {
            assert_eq!(
                std::fs::read_to_string(d.join("agent.pid")).unwrap().trim().parse::<i32>().unwrap(),
                pid_shared,
                "all 3 active chats must share pid {pid_shared}"
            );
        }

        // Send SIGTERM ONLY to `pid_shared`!
        unsafe { libc::kill(pid_shared, libc::SIGTERM) };

        let (res_a, res_b, res_c) = tokio::join!(task_a, task_b, task_c);
        let (evs_a, evs_b, evs_c) = tokio::join!(ev_a, ev_b, ev_c);

        // Both active tool-running chats A and B must say that they were cut off, which the daemon goes on with!
        for (name, res, evs) in [("A", res_a.unwrap(), evs_a.unwrap()), ("B", res_b.unwrap(), evs_b.unwrap())] {
            let err = res.expect_err(&format!("chat {name} must not look finished after SIGTERM")).to_string();
            assert!(err.contains(crate::CUT_OFF), "chat {name}: {err}");
            assert!(
                evs.iter().any(|e| matches!(e, crate::StreamEvent::Error { code, retryable: true, .. } if code == "acp_error")),
                "chat {name} must emit retryable acp_error: {evs:?}"
            );
        }

        // Chat C (no output yet) recovers ONCE on a fresh shared process (not pid_shared) and completes!
        let out_c = res_c.unwrap().expect("output-less chat C must recover once on a fresh process");
        let recovered_pid: i32 =
            out_c.assistant_text.trim().strip_prefix("recovered_once:").expect("chat C must report recovered_once:<pid>").parse().unwrap();
        assert_ne!(recovered_pid, pid_shared, "chat C must recover on a fresh process");
        assert!(!evs_c.unwrap().iter().any(|e| matches!(e, crate::StreamEvent::Error { .. })));
        let resumed_lines = std::fs::read_to_string(state_dir.join("resumed.log")).unwrap_or_default();
        assert_eq!(resumed_lines.lines().count(), 1, "chat C must recover exactly once: {resumed_lines:?}");

        // Negative case: a turn that really finishes right before a NORMAL NB Code shutdown must
        // succeed and NOT be marked interrupted or run twice.
        let dir_d = make_dir("SIG_POOL_D");
        let mut req_d = request("[[inspect]]");
        req_d.cwd = dir_d.display().to_string();
        let (tx_d, mut rx_d) = mpsc::channel(64);
        let prov_d = fake.provider.clone();
        let ctx_d = ctx_for("chat-sig-d", &dir_d, AutonomyPolicy::FullBypass, None);
        let task_d = tokio::spawn(async move { run_built_in_turn(&prov_d, req_d, Some(ctx_d), tx_d).await });
        // Wait until Chat D has received its full JSON output (now inside confirm_still_alive window),
        // then trigger a normal NB Code shutdown!
        while let Some(ev) = rx_d.recv().await {
            if let crate::StreamEvent::TextDelta { text } = ev
                && text.contains("sessionId")
            {
                break;
            }
        }
        let drain_d = tokio::spawn(async move { while rx_d.recv().await.is_some() {} });
        tokio::time::sleep(Duration::from_millis(50)).await;
        shutdown_provider(&fake.provider.id).await;

        let out_d = task_d.await.unwrap().expect("turn finished right before normal shutdown must NOT fail or repeat");
        drain_d.await.unwrap();
        let info_d: Value = serde_json::from_str(&out_d.assistant_text).unwrap();
        assert_eq!(info_d["historyLen"], json!(1), "finished turn must not run twice");

        let _ = std::fs::remove_dir_all(&state_dir);
    }

    // -------------------------------------------------------------------------
    // 4. Repeatable Before/After Scale Benchmark (1, 20, 200 concurrent chats)
    //    Run with:
    //      NB_ACP_POOL=0 cargo test -p nb-providers bench_acp_pool_scale -- --ignored --nocapture
    //      NB_ACP_POOL=1 cargo test -p nb-providers bench_acp_pool_scale -- --ignored --nocapture
    // -------------------------------------------------------------------------

    #[cfg(target_os = "linux")]
    fn tagged_agent_mem_and_count(tag: &str) -> (usize, u64, u64) {
        let mut count = 0usize;
        let mut pss_kb = 0u64;
        let mut rss_kb = 0u64;
        let Ok(entries) = std::fs::read_dir("/proc") else { return (0, 0, 0) };
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
            let Ok(cmdline_bytes) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
            let cmdline = String::from_utf8_lossy(&cmdline_bytes);
            if !cmdline.contains(tag) {
                continue;
            }
            count += 1;
            if let Ok(smaps) = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) {
                for line in smaps.lines() {
                    if let Some(rest) = line.strip_prefix("Pss:") {
                        pss_kb += rest.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
                    } else if let Some(rest) = line.strip_prefix("Rss:") {
                        rss_kb += rest.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
                    }
                }
            }
        }
        (count, pss_kb, rss_kb)
    }

    #[cfg(not(target_os = "linux"))]
    fn tagged_agent_mem_and_count(_tag: &str) -> (usize, u64, u64) {
        (0, 0, 0)
    }

    #[tokio::test]
    #[ignore = "scale benchmark; run explicitly with --ignored --nocapture"]
    async fn bench_acp_pool_scale() {
        let _guard = POOL_TEST_LOCK.lock().await;
        let mode = if enabled() { "AFTER (pooled)" } else { "BEFORE (unpooled)" };
        let cap = max_sessions_per_process();

        for &n in &[1usize, 20, 200] {
            shutdown_all().await;
            crate::all_ended().await;
            let state_tag = nb_core::new_id("nb-acp-bench-state");
            let state_dir = std::env::temp_dir().join(&state_tag);
            std::fs::create_dir_all(&state_dir).unwrap();
            let node = nb_core::find_cli("node").expect("tests need node");
            let agent_js = state_dir.join("agent.js");
            std::fs::write(&agent_js, MULTI_SESSION_AGENT).unwrap();
            let script = format!("NO_PERSIST=1 STATE_DIR='{}' exec '{}' '{}'", state_dir.display(), node.display(), agent_js.display());
            let mut fake = Fake::new(ProviderDriverKind::AntigravityAcp, &script);
            fake.provider.id = nb_core::new_id("bench-acp");

            let dirs: Vec<_> = (0..n).map(|i| make_dir(&format!("CHAT-{i}"))).collect();
            // Pre-build one shared test ToolContext template per chat so benchmark measures ACP, not SQLite setup.
            let (base_ctx, _) = turn(AutonomyPolicy::FullBypass, None);
            let tasks_input: Vec<_> = dirs
                .iter()
                .enumerate()
                .map(|(i, dir)| {
                    let mut req = request("[[stream]]");
                    req.cwd = dir.display().to_string();
                    let mut ctx = base_ctx.clone();
                    ctx.thread_id = Some(format!("bench-{n}-{i}"));
                    ctx.workspace_root = dir.to_path_buf();
                    (req, ctx)
                })
                .collect();

            let peak_procs = Arc::new(AtomicUsize::new(0));
            let peak_pss_kb = Arc::new(AtomicU64::new(0));
            let peak_rss_kb = Arc::new(AtomicU64::new(0));
            let stop_sampler = Arc::new(AtomicBool::new(false));
            let (pp, ppss, prss, ss, tag_clone) =
                (peak_procs.clone(), peak_pss_kb.clone(), peak_rss_kb.clone(), stop_sampler.clone(), state_tag.clone());
            let sampler = tokio::spawn(async move {
                while !ss.load(Ordering::Relaxed) {
                    let (procs, pss, rss) = tagged_agent_mem_and_count(&tag_clone);
                    pp.fetch_max(procs, Ordering::Relaxed);
                    ppss.fetch_max(pss, Ordering::Relaxed);
                    prss.fetch_max(rss, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });

            let wall_start = Instant::now();
            let futs = tasks_input.into_iter().map(|(req, ctx)| {
                let provider = fake.provider.clone();
                async move {
                    let t0 = Instant::now();
                    let (tx, mut rx) = mpsc::channel(64);
                    let first_word = tokio::spawn(async move {
                        let mut ttfw = None;
                        while let Some(ev) = rx.recv().await {
                            if ttfw.is_none() && matches!(ev, crate::StreamEvent::TextDelta { .. }) {
                                ttfw = Some(t0.elapsed().as_secs_f64() * 1000.0);
                            }
                        }
                        ttfw.unwrap_or(0.0)
                    });
                    let out = run_built_in_turn(&provider, req, Some(ctx), tx).await.unwrap();
                    let ttfw_ms = first_word.await.unwrap();
                    assert!(out.assistant_text.contains("c8 "), "incomplete stream: {}", out.assistant_text);
                    ttfw_ms
                }
            });
            let mut ttfws = futures::future::join_all(futs).await;
            let wall_ms = wall_start.elapsed().as_secs_f64() * 1000.0;

            let (procs, pss, rss) = tagged_agent_mem_and_count(&state_tag);
            peak_procs.fetch_max(procs, Ordering::Relaxed);
            peak_pss_kb.fetch_max(pss, Ordering::Relaxed);
            peak_rss_kb.fetch_max(rss, Ordering::Relaxed);
            stop_sampler.store(true, Ordering::Relaxed);
            let _ = sampler.await;

            ttfws.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let p50 = ttfws[ttfws.len() / 2];
            let p95 = ttfws[(ttfws.len() * 95) / 100];
            let max = *ttfws.last().unwrap_or(&0.0);
            println!(
                "BENCH {mode} cap={cap} chats={n} peak_procs={} peak_pss_mb={:.1} peak_rss_mb={:.1} ttfw_p50_ms={:.1} ttfw_p95_ms={:.1} ttfw_max_ms={:.1} wall_ms={:.1}",
                peak_procs.load(Ordering::Relaxed),
                peak_pss_kb.load(Ordering::Relaxed) as f64 / 1024.0,
                peak_rss_kb.load(Ordering::Relaxed) as f64 / 1024.0,
                p50,
                p95,
                max,
                wall_ms
            );

            shutdown_all().await;
            crate::all_ended().await;
            let _ = std::fs::remove_dir_all(&state_dir);
        }
    }
}
