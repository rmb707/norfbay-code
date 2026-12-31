//! The client side of the Agent Client Protocol: starts an agent, opens a session in it and plays one turn.
//!
//! An agent is another program that can crash, go silent, print anything or change its mind. Whatever it
//! does, the turn ends and says why. Muse stays when a workflow it launched is still running.

#[path = "acp_pool.rs"]
pub(crate) mod pool;

pub use pool::{
    cancel_session_for_chat as cancel_acp_session_for_chat, drain_provider, is_pooled, pooled_process_count,
    shutdown_all as shutdown_acp_pool,
};

use crate::acp_offers::{self, Offer, SetBy};
use crate::acp_questions::{Asker, Decision, describe_acp_tool, names_only, select_acp_permission_option, wants_to_run};
use crate::acp_terminals::{Terminals, command_line, variables};
use crate::acp_tools::ToolCalls;
use crate::away::Away;
use crate::cli_bridges::{ORCHESTRATION_TOOLS, caller_in_sandbox, combined_prompt, last_user_message, leads_or_is_led, may_write};
use crate::cli_process::{CliProcess, clip, command_for, explain, guard};
use crate::mcp_shared::Sharing;
use crate::one_question::WANTED_A_TOOL;
use crate::own_tools::NAME as NB_CODE;
use crate::permission::{heed_project_settings, trusts_project};
use crate::types::*;
use anyhow::{Context, Result, bail};
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use nb_core::agent_registry::BUILT_IN;
use nb_core::agents::{AgentCommand, AgentFacts, DEFAULT_MODEL};
use nb_core::prices::Tokens;
use nb_core::usage_log::{InputTokens, normalize_token_usage};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig, TurnMode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Drives an agent NB Code knows how to start: Antigravity, Google's agent for Gemini models, Grok, or
/// Meta's Muse Code.
pub async fn run_built_in_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<crate::ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    if provider.driver == ProviderDriverKind::AntigravityAcp {
        crate::acp_install::antigravity_settled().await;
    }
    let trusted = tool_ctx.as_ref().is_some_and(|ctx| ctx.policy_for_agents().allows_bypass());
    let writes = may_write(&req, tool_ctx.as_ref());
    let away = tool_ctx.as_ref().and_then(|ctx| ctx.away.as_ref());
    let launch = built_in(provider, writes, trusted && writes, &req.effort, away)?;
    if !trusts_project(tool_ctx.as_ref(), &req.cwd).await {
        let agent = BUILT_IN.iter().find(|(_, _, driver, _)| *driver == provider.driver).map_or("", |(id, ..)| id);
        heed_project_settings(agent, &launch.name, &req.cwd, &tx).await?;
    }
    play_turn(provider, launch, req, tool_ctx, tx).await
}

/// How such an agent starts. `free` is for one that never has to ask.
pub(crate) fn built_in(
    provider: &ProviderInstanceConfig,
    writes: bool,
    free: bool,
    effort: &str,
    away: Option<&Away>,
) -> Result<Launch<'static>> {
    let program = Away::program_of(away, provider)?;
    let mut args: Vec<&str> = Vec::new();
    match provider.driver {
        ProviderDriverKind::AntigravityAcp => {
            // NB Code's own copy comes with a profile. `agy` uses the one of whoever is signed in.
            if let Some(copy) = nb_core::AntigravityCopy::find().filter(|copy| copy.program == program) {
                let profile = copy.profile.display().to_string();
                let args = ["acp", "--gemini-dir", &profile, "--app-data-dir", "antigravity-acp"];
                let envs =
                    [("GEMINI_HOME", profile.as_str()), ("AGY_ACP_FORCE_FILE_STORAGE", "1"), ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")];
                return launch(provider, program, &args, &envs);
            }
            args.push("acp");
            if free {
                args.push("--dangerously-skip-permissions");
            }
        }
        ProviderDriverKind::GrokAcp => {
            if !writes {
                args.extend(["--permission-mode", "plan"]);
            }
            args.push("agent");
            if free {
                args.push("--always-approve");
            }
            args.push("stdio");
        }
        ProviderDriverKind::MuseCli => {
            args.push("acp");
            // NB Code asks the person itself: the project's autonomy policy
            // picks Muse's session mode below, and an untrusted run is
            // stopped before the project's own settings can start anything.
            // Muse's own sandbox is on when nobody says otherwise, with
            // proxy-only networking, and it only ever blocked work that had
            // already been allowed here (SSH to the other computers, files
            // outside the project). Like Cursor's `--trust` below, it goes.
            args.extend(["--disable-sandbox", "--trust-workspace"]);
            if !writes {
                args.push("--disable-write");
            }
        }
        _ => args.push("acp"),
    }
    // Muse takes the effort as an option, because its own settings only offer the mode and the model.
    let effort = match effort.trim().to_lowercase().as_str() {
        _ if provider.driver != ProviderDriverKind::MuseCli => "",
        "minimal" | "turbo" => "minimal",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" => "xhigh",
        "max" => "max",
        "ultra" | "persistent" => "ultra",
        _ => "",
    };
    let setting = format!("reasoning_effort=\"{effort}\"");
    if !effort.is_empty() {
        args.extend(["-c", &setting]);
    }
    launch(provider, program, &args, &[])
}

/// Drives Cursor's ACP server (`cursor-agent acp`), which asks before it changes anything.
pub(crate) async fn run_cursor_acp_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    model: &str,
    tool_ctx: Option<crate::ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    // It refuses a folder that nobody has opened in a terminal. The caller has looked at the project's settings.
    let mut args = vec!["--trust", "acp"];
    if !model.is_empty() {
        args.splice(..0, ["--model", model]);
    }
    let away = tool_ctx.as_ref().and_then(|ctx| ctx.away.as_ref());
    let launch = launch(provider, Away::program_of(away, provider)?, &args, &[])?;
    play_turn(provider, launch, req, tool_ctx, tx).await
}

fn stderr_contains_sec_trust_fault(text: &str) -> bool {
    let lc = text.to_ascii_lowercase();
    lc.contains("errsecinternalcomponent")
        || (lc.contains("-26276")
            && (lc.contains("osstatus")
                || lc.contains("sectrust")
                || lc.contains("errsec")
                || lc.contains("x509")
                || lc.contains("security")
                || lc.contains("keychain")
                || lc.contains("tls")
                || lc.contains("(-26276)")))
}

fn extract_sec_trust_stderr_excerpt(notes: &str) -> Option<String> {
    let line = notes.lines().map(str::trim).find(|line| stderr_contains_sec_trust_fault(line))?;
    Some(line.chars().take(280).collect())
}

/// How long an agent may take to start and to open a session. Its MCP servers start in that time too.
const SETUP_LIMIT: Duration = Duration::from_secs(120);

/// How long someone may take to sign in.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(15 * 60);

/// How long an agent may say nothing at all before it counts as stuck. Hard thinking takes minutes.
const SILENCE_LIMIT: Duration = Duration::from_secs(15 * 60);

/// How long to confirm an ACP process stays alive while stdin is still open after `session/prompt`
/// answers. Real Antigravity 1.6.1 catches SIGTERM, replies `stopReason: "end_turn"` in 1-3 ms,
/// and exits with code 0 ~180-207 ms later while stdin is still open.
const UNSOLICITED_EXIT_CHECK: Duration = Duration::from_millis(500);
const UNSOLICITED_EXIT_CHECK_WITH_RUNNING_TOOL: Duration = Duration::from_millis(2_000);

/// Real Grok 1.0.122 answers `cancelled` for every prompt when it gets HUP, INT or TERM or loses its input, and exits 0.6
/// seconds later. Only a reply that nobody cancelled waits for this, and that one is an error either way.
const CANCELLED_EXIT_CHECK: Duration = Duration::from_secs(3);

/// What a reply says that broke off because the agent's program ended from outside. NB Code goes on with it by itself.
pub const CUT_OFF: &str = " was cut off, because its program ended.";

fn unsolicited_exit_check(had_running_tools: bool) -> Duration {
    if let Ok(raw) = std::env::var("NB_ACP_EXIT_CHECK_MS")
        && let Ok(ms) = raw.trim().parse::<u64>()
    {
        return Duration::from_millis(ms);
    }
    if had_running_tools { UNSOLICITED_EXIT_CHECK_WITH_RUNNING_TOOL } else { UNSOLICITED_EXIT_CHECK }
}

fn default_silence_limit() -> Duration {
    #[cfg(test)]
    if let Ok(raw) = std::env::var("NB_ACP_TEST_SILENCE_MS")
        && let Ok(ms) = raw.trim().parse::<u64>()
    {
        return Duration::from_millis(ms.max(20));
    }
    SILENCE_LIMIT
}

/// The same while one of its tools runs, such as a long build.
const TOOL_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

/// How long an agent may refuse messages after a question of its own was answered, unless it goes on before.
const DEAF_AFTER_ANSWER: Duration = Duration::from_secs(2);

/// The silence that ends a reply Muse began by itself.
const GOES_ON_QUIET: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 60 });

/// "Authentication required" in the protocol.
const SIGN_IN_FIRST: i64 = -32000;

/// How to start an agent and what to call it.
pub(crate) struct Launch<'a> {
    pub name: String,
    /// What the app shows next to the model while it works.
    pub command: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
    /// What to tell someone who is signed out.
    pub signed_out: String,
    /// Set for an agent the user added, which is asked what it can do instead of known beforehand.
    pub added: Option<&'a nb_core::agents::AddedAgent>,
}

pub(crate) enum AcpTransport {
    Dedicated(CliProcess),
    Pooled(pool::PooledHandle),
}

/// A running ACP agent and what it has done so far this turn.
pub(crate) struct Acp<'a> {
    pub transport: AcpTransport,
    pub agent: String,
    last_id: u64,
    /// Pending JSON-RPC requests when multiplexed over a pooled connection.
    pending_rpcs: FuturesUnordered<BoxFuture<'static, (u64, Result<Answer>)>>,
    /// Cached `initialize` payload when running over a pooled connection.
    init_info: Option<Arc<pool::InitInfo>>,
    /// True when reusing a warm idle session on a pooled process (skip `greet` + `open_session`, still apply `choose`).
    warm_reused: bool,
    /// The session already open in a process that was kept from the last reply.
    session: Option<String>,
    takes_images: bool,
    heard: Vec<Value>,
    /// The workflows still running.
    workflows: Vec<crate::claude_kept::BackgroundTask>,
    /// The kept process goes on by itself, and this reply is for that.
    unasked: bool,
    /// Set while taking in what nobody asked for: the silence after its words that ends the reply.
    over_after: Option<Duration>,
    /// Asked something without a chat. An agent brings tools of its own, and the question can hold text from people nobody knows.
    only_answers: bool,
    ctx: Option<&'a crate::ToolContext>,
    tx: &'a mpsc::Sender<StreamEvent>,
    pub outcome: TurnOutcome,
    cwd: PathBuf,
    asker: Arc<Asker<'a>>,
    /// Requests of the agent that take a while: questions to the user and commands it waits for.
    answering: FuturesUnordered<BoxFuture<'a, Reply>>,
    terminals: Terminals,
    calls: ToolCalls,
    /// What the user said yes to, as the question put it. Each counts for one command.
    approved: Vec<String>,
    /// What the user said instead of approving. The protocol has no place for it in the answer.
    follow_ups: Vec<String>,
    /// What came for it while it worked. The next program gets that again when this one ends before it said anything.
    given: Vec<Added>,
    plans: BTreeMap<String, Vec<PlanStepEntry>>,
    after_tool: bool,
    message_id: Option<String>,
    pub offers: Vec<Offer>,
    pub commands: Vec<AgentCommand>,
    /// The messages of an earlier conversation while it is read. Otherwise nobody wants them again.
    pub replayed: Option<Vec<PastMessage>>,
    /// What Copilot said it has used since it started. It tells that after every message, and not what that one took.
    counted_before: Option<Value>,
    last_heard: Instant,
    /// When its last question was answered.
    answered: Option<Instant>,
    /// How long it may say nothing while no tool runs.
    patience: Duration,
    /// When the current request has to be answered. Without it, being silent is what counts.
    deadline: Option<Instant>,
    /// Why the open session has none of NB Code's tools, when the agent only took it without them.
    lost_tools: Option<String>,
}

/// What the agent answered: its result, or its JSON-RPC error.
pub(crate) type Answer = std::result::Result<Value, Value>;

struct Reply {
    id: Value,
    answer: Value,
    said: Option<String>,
    /// What the question said, when the answer was yes.
    approved: Option<String>,
    /// A command to run now that the user allowed it.
    run: Option<Value>,
}

enum Heard {
    Answer(u64, Answer),
    /// How many messages of the user are waiting that the agent has not been given.
    Added(Vec<String>),
}

/// What NB Code can do for an agent. It keeps no unsaved copies of files, so agents read and write those themselves.
pub(crate) fn hello(added: bool) -> Value {
    let mut can = json!({
        "elicitation": { "form": {}, "url": {} },
        "plan": {},
        "session": { "configOptions": { "boolean": {} }, "compaction": {}, "notices": {} },
    });
    if added {
        can["terminal"] = json!(true);
        can["auth"] = json!({ "terminal": true });
    }
    json!({
        "protocolVersion": 1,
        "clientCapabilities": can,
        "clientInfo": { "name": "nb-code", "title": "NB Code", "version": env!("CARGO_PKG_VERSION") }
    })
}

fn launch(provider: &ProviderInstanceConfig, program: PathBuf, args: &[&str], envs: &[(&str, &str)]) -> Result<Launch<'static>> {
    let about = provider.driver.cli().context("this provider is not a command-line tool")?;
    Ok(Launch {
        name: about.name.into(),
        command: about.command.into(),
        program,
        args: args.iter().map(|arg| arg.to_string()).collect(),
        envs: envs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
        signed_out: about.signed_out(),
        added: None,
    })
}

pub(crate) async fn play_turn(
    provider: &ProviderInstanceConfig,
    launch: Launch<'_>,
    req: ModelRequest,
    tool_ctx: Option<crate::ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let started = Instant::now();
    let _ = tx
        .send(StreamEvent::Meta {
            provider_id: provider.id.clone(),
            model: req.model.clone(),
            node: Some(launch.command.clone()),
            endpoint: None,
        })
        .await;
    let mut owned_resume_id = req.resume_session_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(String::from);
    let away = tool_ctx.as_ref().and_then(|ctx| ctx.away.as_ref());
    let chat = tool_ctx
        .as_ref()
        .and_then(|ctx| ctx.thread_id.clone())
        .filter(|_| provider.driver == ProviderDriverKind::MuseCli && req.lane_id.is_none() && away.is_none());
    // How much it may do is settled when its session opens.
    let trusted = tool_ctx.as_ref().is_some_and(|ctx| ctx.has_full_access());
    let sandbox = tool_ctx.as_ref().map(|ctx| ctx.sandbox_setup()).unwrap_or_default();
    let setup = format!("{} {trusted} {sandbox}", setup_of(&launch, &req));
    let taken = match &chat {
        // With the session: a chat that starts over must not go on in the old one.
        Some(chat) => crate::acp_kept::take(chat, &format!("{setup} {}", owned_resume_id.as_deref().unwrap_or_default())).await,
        None => crate::acp_kept::Taken::None,
    };
    let (mut kept, lost) = match taken {
        crate::acp_kept::Taken::None => (None, Vec::new()),
        crate::acp_kept::Taken::Kept(kept) => (Some(*kept), Vec::new()),
        crate::acp_kept::Taken::Ended(tasks) => (None, tasks),
    };
    let pool_key = pool::PoolKey::for_turn(provider, &launch, &req, tool_ctx.as_ref());
    let mcp_fingerprint = pool_key.as_ref().map(|_| {
        let caller = caller_in_sandbox(tool_ctx.as_ref(), req.mode);
        pool::session_mcp_fingerprint(&req.cwd, &caller, tool_ctx.as_ref())
    });
    let mut pool_retried = false;
    let mut auth_retried = false;
    loop {
        let resume_id = owned_resume_id.as_deref();
        let asker = Asker::new(&launch.name, tool_ctx.as_ref(), req.mode);
        let mut acp = if let Some(kept) = kept.take() {
            Acp::adopt(kept, asker, req.cwd.clone().into(), &tx)
        } else if let (Some(key), Some(ctx), Some(fp)) = (pool_key.as_ref(), tool_ctx.as_ref(), mcp_fingerprint.as_deref()) {
            match pool::acquire(key.clone(), provider, &launch, &req, ctx, resume_id, fp).await {
                Ok(pool::Acquired::Warm { handle, saved, init }) => {
                    Acp::from_pooled_warm(handle, saved, init, asker, req.cwd.clone().into(), &tx)
                }
                Ok(pool::Acquired::Fresh { handle, init }) => Acp::from_pooled(handle, init, asker, req.cwd.clone().into(), &tx),
                Err(error) => {
                    let (signed_out, message) = failure(&launch, &error, "");
                    let code = if signed_out { "auth_failed" } else { "acp_error" };
                    let _ = tx.send(StreamEvent::Error { code: code.into(), message: message.clone(), retryable: !signed_out }).await;
                    bail!(message);
                }
            }
        } else {
            let mut cmd = command_for(&launch.program);
            cmd.args(&launch.args).envs(launch.envs.iter().map(|(name, value)| (name, value)));
            cmd.envs(caller_in_sandbox(tool_ctx.as_ref(), req.mode)).current_dir(&req.cwd);
            if away.is_none() {
                guard(tool_ctx.as_ref(), &mut cmd, &req.cwd, provider).await?;
            }
            Acp::start(&mut cmd, asker, req.cwd.clone().into(), &tx)?
        };
        acp.outcome.node = Some(launch.command.clone());
        if !lost.is_empty() {
            let what: Vec<&str> = lost.iter().map(|task| task.what.as_str()).collect();
            let note =
                format!("{} was started anew for the changed settings, which ended what still ran: {}\n", launch.name, what.join("; "));
            acp.outcome.think(&note, &tx).await;
        }
        let error = match acp.turn(provider, &launch, &req, resume_id).await {
            Ok(finish_reason) => {
                let mut outcome = std::mem::take(&mut acp.outcome);
                let tasks = std::mem::take(&mut acp.workflows);
                // A session without NB Code's tools isn't kept, so that the next message tries again to give it some.
                let ends = tasks.is_empty() || !acp.is_listening() || acp.lost_tools.is_some();
                match (&chat, outcome.provider_session_id.clone(), ends) {
                    (Some(chat), Some(session), false) => {
                        let setup = format!("{setup} {session}");
                        crate::acp_kept::keep(acp.into_kept(session, tasks), chat.clone(), setup);
                    }
                    _ if acp.is_pooled() && acp.is_listening() && acp.lost_tools.is_none() && acp.session.is_some() => {
                        if let Some(fp) = mcp_fingerprint.clone() {
                            acp.release_idle(fp);
                        } else {
                            acp.leave(false).await;
                        }
                    }
                    _ => acp.leave(launch.added.is_some()).await,
                }
                outcome.done(&finish_reason, started, &tx).await;
                return Ok(outcome);
            }
            Err(error) => error,
        };
        let notes = acp.last_notes().await;
        let can_recover_session = acp.is_pooled()
            && !pool_retried
            && !acp.outcome.has_output()
            && error.to_string().contains("exited before it answered")
            && acp.init_info.as_ref().is_some_and(|i| i.can_resume || i.can_load);
        let recover_sid = acp.session.clone().or_else(|| owned_resume_id.clone());
        if can_recover_session && let Some(sid) = recover_sid {
            tracing::warn!(session_id = %sid, "shared ACP process died before reply; reopening session on a fresh process");
            pool_retried = true;
            owned_resume_id = Some(sid);
            acp.hand_back(&req);
            acp.leave(false).await;
            continue;
        }
        let (mut signed_out, mut message) = failure(&launch, &error, &notes);
        // What a shared program printed can be about another chat, so a reply that had begun was signed in.
        let was_signed_in = !signed_out || acp.outcome.has_output();
        if was_signed_in && pool::supports_pooling(&provider.driver) && acp.was_cut_off(&error) {
            signed_out = false;
            // What it printed before has nothing to do with it, and can be of another chat.
            tracing::info!("{}{CUT_OFF} The last thing it printed: {}", launch.name, clip(&without_keys(&launch, &notes), 500));
            message = format!("{}{CUT_OFF}", launch.name);
        }
        if acp.is_pooled() && signed_out {
            acp.drain_pooled_connection();
            if !auth_retried && !acp.outcome.has_output() {
                tracing::warn!(
                    provider_id = %provider.id,
                    "pooled ACP process returned auth failure; draining and retrying once on a fresh process"
                );
                auth_retried = true;
                acp.hand_back(&req);
                acp.leave(false).await;
                continue;
            }
        }
        let error = error.to_string();
        let stale = error.contains("unknown model key") || error.contains("model not found");
        if stale && !acp.outcome.has_output() && owned_resume_id.take().is_some() {
            // An old session can hold on to a model that no longer exists. A new one takes the current model.
            acp.hand_back(&req);
            acp.leave(false).await;
            continue;
        }
        acp.leave(launch.added.is_some()).await;
        if let Some(excerpt) = extract_sec_trust_stderr_excerpt(&notes) {
            tracing::error!(provider_id = %provider.id, stderr = %excerpt, "the ACP agent lost access to the macOS keychain");
            let message = format!("{error} [macOS Security.framework stderr: {excerpt}]");
            let code = "acp_aqua_sec_trust_error".into();
            let _ = tx.send(StreamEvent::Error { code, message: message.clone(), retryable: true }).await;
            bail!(message);
        }
        if signed_out && launch.added.is_some() {
            let _ = nb_core::agents::edit_agent(&provider.id, |agent| agent.said.signed_in = Some(false));
        }
        let code = if signed_out { "auth_failed" } else { "acp_error" };
        let _ = tx.send(StreamEvent::Error { code: code.into(), message: message.clone(), retryable: !signed_out }).await;
        bail!(message);
    }
}

fn setup_of(launch: &Launch<'_>, req: &ModelRequest) -> String {
    let envs = launch.envs.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join(" ");
    format!("{} {} {envs} {} {} {:?} {}", launch.program.display(), launch.args.join(" "), req.cwd, req.model, req.mode, req.effort)
}

/// What to tell the user about an agent that failed, and whether the reason is a missing login.
pub(crate) fn failure(launch: &Launch<'_>, error: &anyhow::Error, notes: &str) -> (bool, String) {
    if is_signed_out(error) {
        return (true, launch.signed_out.clone());
    }
    let (error, notes) = (&without_keys(launch, &error.to_string()), &without_keys(launch, notes));
    let detail = if notes.is_empty() { error.clone() } else { format!("{error}\n{notes}") };
    let (signed_out, message) = explain(&launch.name, &launch.signed_out, &detail);
    match error.strip_prefix("it ") {
        // NB Code's own words about what went wrong read as a sentence. The agent's own can follow.
        Some(rest) if !signed_out && notes.is_empty() => (false, format!("{} {}.", launch.name, rest.trim_end_matches('.'))),
        Some(rest) if !signed_out => {
            (false, format!("{} {}. The last thing it printed: {}", launch.name, rest.trim_end_matches('.'), clip(notes, 500)))
        }
        _ => (signed_out, message),
    }
}

/// Some agents print the key they were given when it is refused, and this ends up in the chat.
pub(crate) fn without_keys(launch: &Launch<'_>, text: &str) -> String {
    let secret = |name: &String| launch.added.is_some_and(|agent| agent.secrets.contains(name));
    let keys = launch.envs.iter().filter(|(name, value)| secret(name) && value.len() > 3);
    nb_core::redact_text(&keys.fold(text.to_string(), |text, (_, key)| text.replace(key, "[SECRET]")))
}

/// What an agent reports of a reply that only consists of words, and about itself.
const ONLY_SAYS: [&str; 14] = [
    "user_message_chunk",
    "agent_message_chunk",
    "agent_thought_chunk",
    "plan",
    "plan_update",
    "plan_removed",
    "notice",
    "compaction_update",
    "usage_update",
    "session_info_update",
    "available_commands_update",
    "config_option_update",
    "current_mode_update",
    "current_model_update",
];

/// The agent wants the user to sign in before it does anything.
#[derive(Debug)]
struct SignedOut(String);

impl std::fmt::Display for SignedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SignedOut {}

/// An error of the agent as an error of the turn.
pub(crate) fn refused(error: Value) -> anyhow::Error {
    let text = rpc_error_text(&error);
    if error["code"].as_i64() == Some(SIGN_IN_FIRST) { SignedOut(text).into() } else { anyhow::anyhow!(text) }
}

pub(crate) fn is_signed_out(error: &anyhow::Error) -> bool {
    error.is::<SignedOut>()
}

impl<'a> Acp<'a> {
    pub(crate) fn start(
        cmd: &mut tokio::process::Command,
        asker: Asker<'a>,
        cwd: PathBuf,
        tx: &'a mpsc::Sender<StreamEvent>,
    ) -> Result<Self> {
        let terminals = Terminals::held_to(asker.ctx.cloned());
        Ok(Self {
            transport: AcpTransport::Dedicated(CliProcess::start_at(asker.ctx.and_then(|ctx| ctx.away.as_ref()), cmd)?),
            agent: asker.agent.clone(),
            last_id: 0,
            pending_rpcs: FuturesUnordered::new(),
            init_info: None,
            warm_reused: false,
            session: None,
            takes_images: false,
            heard: Vec::new(),
            workflows: Vec::new(),
            unasked: false,
            over_after: None,
            only_answers: false,
            ctx: asker.ctx,
            tx,
            outcome: TurnOutcome::default(),
            cwd,
            asker: Arc::new(asker),
            answering: FuturesUnordered::new(),
            terminals,
            calls: ToolCalls::default(),
            approved: Vec::new(),
            follow_ups: Vec::new(),
            given: Vec::new(),
            plans: BTreeMap::new(),
            after_tool: false,
            message_id: None,
            offers: Vec::new(),
            commands: Vec::new(),
            replayed: None,
            counted_before: None,
            last_heard: Instant::now(),
            answered: None,
            patience: SILENCE_LIMIT,
            deadline: None,
            lost_tools: None,
        })
    }

    fn from_pooled(
        handle: pool::PooledHandle,
        init: Arc<pool::InitInfo>,
        asker: Asker<'a>,
        cwd: PathBuf,
        tx: &'a mpsc::Sender<StreamEvent>,
    ) -> Self {
        let terminals = Terminals::held_to(asker.ctx.cloned());
        Self {
            transport: AcpTransport::Pooled(handle),
            agent: asker.agent.clone(),
            last_id: 0,
            pending_rpcs: FuturesUnordered::new(),
            takes_images: init.takes_images,
            counted_before: init.is_copilot.then_some(Value::Null),
            init_info: Some(init),
            warm_reused: false,
            session: None,
            heard: Vec::new(),
            workflows: Vec::new(),
            unasked: false,
            over_after: None,
            only_answers: false,
            ctx: asker.ctx,
            tx,
            outcome: TurnOutcome::default(),
            cwd,
            asker: Arc::new(asker),
            answering: FuturesUnordered::new(),
            terminals,
            calls: ToolCalls::default(),
            approved: Vec::new(),
            follow_ups: Vec::new(),
            given: Vec::new(),
            plans: BTreeMap::new(),
            after_tool: false,
            message_id: None,
            offers: Vec::new(),
            commands: Vec::new(),
            replayed: None,
            last_heard: Instant::now(),
            answered: None,
            patience: default_silence_limit(),
            deadline: None,
            lost_tools: None,
        }
    }

    fn from_pooled_warm(
        handle: pool::PooledHandle,
        saved: pool::IdleSessionState,
        init: Arc<pool::InitInfo>,
        asker: Asker<'a>,
        cwd: PathBuf,
        tx: &'a mpsc::Sender<StreamEvent>,
    ) -> Self {
        let session = handle.session_id().map(String::from);
        let mut acp = Self::from_pooled(handle, init, asker, cwd, tx);
        acp.session = session;
        acp.warm_reused = true;
        acp.offers = saved.offers;
        acp.commands = saved.commands;
        acp.counted_before = saved.counted_before;
        acp
    }

    pub(crate) fn is_pooled(&self) -> bool {
        matches!(self.transport, AcpTransport::Pooled(_))
    }

    /// Whether the program ended under this reply, without NB Code asking for it. Of a program that has only this reply
    /// nobody knows who ended it, so there the reply has to have begun: one that never starts would do so again.
    fn was_cut_off(&self, error: &anyhow::Error) -> bool {
        let ended = match &self.transport {
            AcpTransport::Pooled(handle) => handle.ended_from_outside(),
            AcpTransport::Dedicated(_) => self.outcome.has_output(),
        };
        ended && error.to_string().contains("exited before it answered")
    }

    fn drain_pooled_connection(&self) {
        if let AcpTransport::Pooled(handle) = &self.transport {
            handle.drain_connection();
        }
    }

    pub(crate) fn is_listening(&self) -> bool {
        match &self.transport {
            AcpTransport::Dedicated(cli) => cli.is_listening(),
            AcpTransport::Pooled(handle) => handle.is_listening(),
        }
    }

    pub(crate) async fn last_notes(&mut self) -> String {
        match &mut self.transport {
            AcpTransport::Dedicated(cli) => cli.last_notes().await,
            AcpTransport::Pooled(handle) => handle.last_notes(),
        }
    }

    fn current_notes(&self) -> String {
        match &self.transport {
            AcpTransport::Dedicated(cli) => cli.notes(),
            AcpTransport::Pooled(handle) => handle.last_notes(),
        }
    }

    /// Ends an agent that has nothing more to do. Added agents often run behind a launcher, which would
    /// leave the agent itself behind. On a pooled connection, closes ONLY this session.
    pub(crate) async fn leave(self, with_helpers: bool) {
        match self.transport {
            AcpTransport::Dedicated(cli) => {
                if with_helpers {
                    cli.stop_with_helpers().await
                } else {
                    cli.stop().await
                }
            }
            AcpTransport::Pooled(handle) => handle.close_now(),
        }
    }

    fn release_idle(self, mcp_fingerprint: String) {
        if let AcpTransport::Pooled(handle) = self.transport {
            handle.release_idle(pool::IdleSessionState {
                cwd: self.cwd,
                mcp_fingerprint,
                offers: self.offers,
                commands: self.commands,
                counted_before: self.counted_before,
            });
        }
    }

    fn adopt(kept: crate::acp_kept::Kept, asker: Asker<'a>, cwd: PathBuf, tx: &'a mpsc::Sender<StreamEvent>) -> Self {
        let terminals = Terminals::held_to(asker.ctx.cloned());
        Self {
            transport: AcpTransport::Dedicated(kept.cli),
            agent: asker.agent.clone(),
            last_id: kept.last_id,
            pending_rpcs: FuturesUnordered::new(),
            init_info: None,
            warm_reused: false,
            session: Some(kept.session),
            takes_images: kept.takes_images,
            heard: kept.heard,
            workflows: kept.tasks,
            unasked: kept.goes_on,
            over_after: None,
            only_answers: false,
            ctx: asker.ctx,
            tx,
            outcome: TurnOutcome::default(),
            cwd,
            asker: Arc::new(asker),
            answering: FuturesUnordered::new(),
            terminals,
            calls: ToolCalls::default(),
            approved: Vec::new(),
            follow_ups: Vec::new(),
            given: Vec::new(),
            plans: BTreeMap::new(),
            after_tool: false,
            message_id: None,
            offers: Vec::new(),
            commands: Vec::new(),
            replayed: None,
            counted_before: None,
            last_heard: Instant::now(),
            answered: None,
            patience: SILENCE_LIMIT,
            deadline: None,
            lost_tools: None,
        }
    }

    fn into_kept(self, session: String, tasks: Vec<crate::claude_kept::BackgroundTask>) -> crate::acp_kept::Kept {
        let Self { transport, last_id, takes_images, heard, .. } = self;
        let AcpTransport::Dedicated(cli) = transport else {
            unreachable!("Muse stays on dedicated processes so stopped workflows always end");
        };
        crate::acp_kept::Kept { cli, last_id, session, takes_images, tasks, goes_on: false, heard }
    }

    /// Confirms the ACP process stays alive briefly while stdin is still open after `session/prompt`
    /// returns. Catches agents like Antigravity 1.6.1 that catch SIGTERM, emit a premature
    /// `stopReason: "end_turn"` in 1-3 ms, and exit with code 0 ~200 ms later.
    async fn confirm_still_alive(&mut self, grace: Duration) -> Result<()> {
        if grace.is_zero() {
            return Ok(());
        }
        match &mut self.transport {
            AcpTransport::Dedicated(cli) => {
                let deadline = tokio::time::Instant::now() + grace;
                loop {
                    match tokio::time::timeout_at(deadline, cli.next()).await {
                        Ok(Ok(Some(msg))) => {
                            if msg["method"] == "session/update" {
                                crate::acp_kept::follow(&msg["params"]["update"], &mut self.workflows);
                            }
                            self.heard.push(msg);
                        }
                        Ok(Ok(None)) | Ok(Err(_)) => bail!("it exited before it answered"),
                        Err(_) => return Ok(()),
                    }
                }
            }
            AcpTransport::Pooled(handle) => handle.confirm_still_alive(grace).await,
        }
    }

    /// Starts the conversation. Returns what the agent says about itself.
    pub(crate) async fn greet(&mut self, added: bool) -> Result<Value> {
        let about = self.setup("initialize", hello(added)).await?.map_err(refused)?;
        match about["protocolVersion"].as_u64() {
            None | Some(1) => {
                if about["agentInfo"]["name"] == "Copilot" {
                    self.counted_before = Some(Value::Null);
                }
                Ok(about)
            }
            Some(other) => bail!(
                "it speaks version {other} of the agent protocol, and NB Code speaks version 1. An older version of the agent may work."
            ),
        }
    }

    /// Runs one turn and returns why it ended.
    async fn turn(
        &mut self,
        provider: &ProviderInstanceConfig,
        launch: &Launch<'_>,
        req: &ModelRequest,
        resume_id: Option<&str>,
    ) -> Result<String> {
        let mut facts = None;
        let (session_id, resumed) = if let Some(session_id) = self.session.clone() {
            if self.warm_reused {
                self.choose(provider, launch, req, &session_id, "").await?;
            }
            (session_id, true)
        } else {
            let about = match &self.init_info {
                Some(init) => init.about.clone(),
                None => self.greet(launch.added.is_some()).await?,
            };
            self.takes_images = about.pointer("/agentCapabilities/promptCapabilities/image") == Some(&Value::Bool(true));
            let (session_id, answer, resumed) = self.open_session(&about, launch, req, resume_id, &provider.id).await?;
            self.session = Some(session_id.clone());
            self.offers = acp_offers::offers(&answer);
            let mut opened = self.facts(&about, launch, &answer["models"]);
            if let Some(added) = launch.added {
                opened = acp_offers::with_known(opened, &added.said, resumed);
            }
            self.choose(provider, launch, req, &session_id, &opened.mode).await?;
            facts = Some(opened);
            (session_id, resumed)
        };
        self.outcome.in_session(&session_id, self.tx).await;

        let stop_reason = if std::mem::take(&mut self.unasked) && req.goes_on {
            self.hear_out().await;
            "end_turn".into()
        } else {
            self.take_heard().await;
            let mut prompt = vec![json!({ "type": "text", "text": self.prompt_text(req, resumed, launch) })];
            if self.takes_images {
                let (message, only_sent) = (last_user_message(req).to_string(), crate::tools::only_sent(self.ctx));
                prompt.extend(tokio::task::spawn_blocking(move || image_blocks(&message, only_sent)).await?);
            }
            let inbox = req.steering_inbox.as_ref().filter(|_| crate::acp_agents::hears_messages(provider));
            self.only_answers = self.ctx.is_none() && resume_id.is_none();
            self.converse(&session_id, prompt, inbox).await?
        };
        // The end of every reply waits for this, so only for the agent that is known to do it.
        if provider.driver == ProviderDriverKind::AntigravityAcp && stop_reason != "cancelled" {
            let had_running_tools = self.calls.any_running_outside_workflows();
            self.confirm_still_alive(unsolicited_exit_check(had_running_tools)).await?;
        }
        // NB Code stops listening when it cancels, so this one came from somewhere else.
        if provider.driver == ProviderDriverKind::GrokAcp && stop_reason == "cancelled" {
            self.confirm_still_alive(CANCELLED_EXIT_CHECK).await?;
        }
        self.calls.finish_all(&mut self.outcome, self.tx).await;
        if let (Some(mut facts), true) = (facts, launch.added.is_some()) {
            acp_offers::note_model(&mut facts, &self.offers);
            facts.commands = std::mem::take(&mut self.commands);
            let _ = nb_core::agents::edit_agent(&provider.id, |agent| agent.said = facts);
        }
        self.explain_end(&stop_reason).await?;
        Ok(stop_reason)
    }

    async fn take_heard(&mut self) {
        for message in std::mem::take(&mut self.heard) {
            if message["method"] == "session/update" {
                self.update(&message["params"]["update"], true).await;
            }
        }
    }

    /// Takes in what Muse says by itself. Nothing in the protocol marks the end of words nobody asked
    /// for, so they are over after a silence.
    async fn hear_out(&mut self) {
        self.over_after = Some(GOES_ON_QUIET);
        self.take_heard().await;
        while self.listen(true, None).await.is_ok() {}
        self.over_after = None;
        self.outcome.answered("", self.tx).await;
    }

    /// A command of the agent has to come first and alone, or it is read as ordinary words.
    fn prompt_text(&self, req: &ModelRequest, resumed: bool, launch: &Launch<'_>) -> String {
        let message = last_user_message(req);
        let named = message.strip_prefix('/').and_then(|rest| rest.split_whitespace().next());
        let known = launch.added.map(|agent| agent.said.commands.as_slice()).unwrap_or(&[]);
        if named.is_some_and(|name| self.commands.iter().chain(known).any(|command| command.name == name)) {
            return message.to_string();
        }
        let prompt = combined_prompt(req, resumed);
        match self.lost_tools {
            Some(_) => {
                format!("[NB Code: your nb_ and computer_ tools could not be connected in this session. Go on without them.]\n\n{prompt}")
            }
            None => prompt,
        }
    }

    /// Gives the agent the prompt and everything the user adds while it works. Returns why it stopped.
    async fn converse(&mut self, session_id: &str, prompt: Vec<Value>, inbox: Option<&SteeringInbox>) -> Result<String> {
        // An agent that hears it was stopped keeps what it has done for the next turn.
        match &mut self.transport {
            AcpTransport::Dedicated(cli) => {
                let cancel = json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session_id } });
                cli.set_farewell(Some(format!("{cancel}\n")));
            }
            AcpTransport::Pooled(handle) => handle.set_cancel_on_drop(true),
        }
        let mut open = vec![(self.prompt(session_id, prompt), None)];
        let mut later: Vec<String> = Vec::new();
        let mut stop_reason = "end_turn".to_string();
        let said = |text: String| vec![json!({ "type": "text", "text": text })];
        while !open.is_empty() {
            match self.listen(true, inbox).await? {
                Heard::Added(messages) => {
                    let text = format_live_steer_injection(&messages);
                    self.outcome.keep_reply();
                    let _ = self.tx.send(StreamEvent::SteerApplied { messages: messages.len() }).await;
                    open.push((self.prompt(session_id, said(text.clone())), Some(text)));
                }
                Heard::Answer(id, answer) => {
                    let Some(at) = open.iter().position(|(asked, _)| *asked == id) else { continue };
                    let (_, added) = open.remove(at);
                    if let AcpTransport::Pooled(handle) = &mut self.transport {
                        handle.mark_prompt_finished(id);
                    }
                    match (answer, added) {
                        (Ok(done), _) => {
                            self.count_usage(&done["usage"]);
                            stop_reason = done["stopReason"].as_str().unwrap_or("end_turn").to_string();
                        }
                        // It doesn't take a second message while it works, so that one comes right after.
                        (Err(error), Some(text)) => {
                            tracing::info!("{} refused a message during its turn: {error}", self.agent);
                            later.push(text);
                        }
                        (Err(error), None) => return Err(refused(error)),
                    }
                }
            }
            if open.is_empty() {
                self.outcome.answered("", self.tx).await;
                later.append(&mut self.follow_ups);
                if !later.is_empty() {
                    let text = std::mem::take(&mut later).join("\n\n");
                    open.push((self.prompt(session_id, said(text)), None));
                }
            }
        }
        match &mut self.transport {
            AcpTransport::Dedicated(cli) => cli.set_farewell(None),
            AcpTransport::Pooled(handle) => handle.set_cancel_on_drop(false),
        }
        Ok(stop_reason)
    }

    fn prompt(&mut self, session_id: &str, prompt: Vec<Value>) -> u64 {
        self.deadline = None;
        self.last_heard = Instant::now();
        self.ask("session/prompt", json!({ "sessionId": session_id, "prompt": prompt }))
    }

    fn count_usage(&mut self, usage: &Value) {
        if usage.is_null() {
            return;
        }
        let before = self.counted_before.as_mut().map(|before| std::mem::replace(before, usage.clone())).unwrap_or_default();
        let count = |key: &str| usage[key].as_i64().unwrap_or(0) - before[key].as_i64().unwrap_or(0);
        let counted = Tokens {
            read: count("inputTokens"),
            cached: count("cachedReadTokens"),
            cache_writes: count("cachedWriteTokens"),
            written: count("outputTokens"),
        };
        // The total is every kind of token together. A smaller one says that the input has the cached ones in it.
        let every_kind = counted.read + counted.cached + counted.cache_writes + counted.written;
        let input = if (1..every_kind).contains(&count("totalTokens")) { InputTokens::IncludeCached } else { InputTokens::LeaveOutCached };
        let used = normalize_token_usage(input, counted);
        self.outcome.prompt_tokens += used.read;
        self.outcome.completion_tokens += used.written;
        self.outcome.cached_tokens += used.cached;
        self.outcome.cache_write_tokens += used.cache_writes;
        self.outcome.reasoning_tokens += count("thoughtTokens");
    }

    /// A reply that ends early says so, and one that never came is a failure whatever the agent calls it.
    async fn explain_end(&mut self, stop_reason: &str) -> Result<()> {
        let name = &self.agent;
        let note = match stop_reason {
            "refusal" => format!("{name} declined to go on with this."),
            "max_tokens" => format!("{name} reached the longest reply it can give. Send “continue” to go on."),
            "max_turn_requests" => format!("{name} stopped at its own limit of steps. Send “continue” to go on."),
            "cancelled" => bail!("it ended its reply by itself. Try again."),
            _ if !self.outcome.has_output() => bail!("it ended its turn without an answer"),
            // Some agents end their turn when the user says no.
            _ if self.outcome.assistant_text.is_empty() && self.outcome.tool_trace.last().is_some_and(|step| step["status"] == "error") => {
                format!("{name} stopped here, because this step was not allowed or did not work.")
            }
            _ => return Ok(()),
        };
        self.outcome.new_paragraph(self.tx).await;
        self.outcome.say(&format!("_{note}_"), self.tx).await;
        Ok(())
    }

    /// Reopens the earlier session, or starts a new one. Returns its id, what it offers and whether it was reopened.
    async fn open_session(
        &mut self,
        about: &Value,
        launch: &Launch<'_>,
        req: &ModelRequest,
        resume_id: Option<&str>,
        account: &str,
    ) -> Result<(String, Value, bool)> {
        let can = &about["agentCapabilities"];
        let away = self.ctx.and_then(|ctx| ctx.away.as_ref());
        let folder = away.map_or_else(|| req.cwd.clone(), |away| away.path_there(Path::new(&req.cwd)));
        // NB Code's own tools act on this computer, so an agent on another one doesn't get them. Neither does a single
        // question, such as a review.
        let is_chat = self.ctx.is_some() || resume_id.is_some();
        let can_have_tools = is_chat && away.is_none();
        let caller = caller_in_sandbox(self.ctx, req.mode);
        let takes_http = can["mcpCapabilities"]["http"] == true;
        let mut sharing = if can_have_tools && takes_http { Sharing::of(self.ctx, &req.cwd, account, caller.clone()) } else { None };
        let mut servers = if can_have_tools { nb_code_acp_mcp_servers(&caller, sharing.as_ref()) } else { Vec::new() };
        if launch.added.is_some()
            && let Some(ctx) = self.ctx
            // Nobody can hold it to asking before it uses them, which a stranger's files could talk it into.
            && !ctx.has_strangers_files()
            && let Some(connectors) = ctx.mcp.clone()
        {
            servers.extend(connectors.for_agent(&ctx.project_id, takes_http, sharing.as_mut()).await);
        }
        // Resuming doesn't play the whole conversation again, so it comes first. The agents built in here
        // could load a session before all of them said so.
        let reopen = if can["sessionCapabilities"]["resume"].is_object() {
            Some("session/resume")
        } else if can["loadSession"] == true || (launch.added.is_none() && can["loadSession"].is_null()) {
            Some("session/load")
        } else {
            None
        };
        if let (Some(id), Some(method)) = (resume_id, reopen) {
            let params = json!({ "sessionId": id, "cwd": folder, "mcpServers": servers });
            match self.with_or_without_tools(method, params, launch).await? {
                Ok(answer) => {
                    self.say_lost_tools(req).await?;
                    let id = answer["sessionId"].as_str().unwrap_or(id).to_string();
                    if let AcpTransport::Pooled(handle) = &mut self.transport {
                        handle.bind_opened_session(id.clone());
                    }
                    return Ok((id, answer, true));
                }
                Err(error) => {
                    if let AcpTransport::Pooled(handle) = &mut self.transport {
                        handle.clear_failed_preregistration();
                    }
                    tracing::warn!("{} could not reopen session {id}: {error}", self.agent);
                    let text =
                        format!("{} could not reopen its earlier session, so it starts again from the recent messages.\n\n", self.agent);
                    self.outcome.think(&text, self.tx).await;
                }
            }
        }
        let mut params = json!({ "cwd": folder, "mcpServers": servers });
        if let Some(limit) = nb_core::sanitize_max_tokens(req.max_output_tokens) {
            params["_meta"] = json!({ "fleetMaxTokens": limit });
        }
        let answer = self.with_or_without_tools("session/new", params, launch).await?.map_err(refused)?;
        self.say_lost_tools(req).await?;
        let id = answer["sessionId"].as_str().context("it opened a session without an id")?;
        if let AcpTransport::Pooled(handle) = &mut self.transport {
            handle.bind_opened_session(id.to_string());
        }
        Ok((id.to_string(), answer, false))
    }

    /// An agent without NB Code's tools can still do its own work, and the person hears what it lacks. One that leads can't.
    async fn say_lost_tools(&mut self, req: &ModelRequest) -> Result<()> {
        let Some(why) = &self.lost_tools else { return Ok(()) };
        if req.mode == TurnMode::Lead {
            bail!("it did not take NB Code's tools, and a thread that leads others can't work without them. It said: {why}");
        }
        let text = format!("{} did not take NB Code's tools, so it works without them here. It said: {why}\n\n", self.agent);
        self.outcome.think(&text, self.tx).await;
        Ok(())
    }

    /// Some agents refuse a session with MCP servers in it. One of the person's connectors can be the reason, so NB Code's
    /// own server is tried alone before the session opens without any, and `lost_tools` then says so.
    /// Others want to hear at every start how the user signs in.
    pub(crate) async fn with_or_without_tools(&mut self, method: &str, mut params: Value, launch: &Launch<'_>) -> Result<Answer> {
        let mut answer = self.setup(method, params.clone()).await?;
        let way = launch.added.map(|agent| agent.sign_in.as_str()).filter(|way| !way.is_empty());
        if let (Err(error), Some(way)) = (&answer, way)
            && error["code"].as_i64() == Some(SIGN_IN_FIRST)
            && self.setup("authenticate", json!({ "methodId": way })).await?.is_ok()
        {
            answer = self.setup(method, params.clone()).await?;
        }
        let servers = params["mcpServers"].as_array().cloned().unwrap_or_default();
        let own: Vec<Value> = servers.iter().filter(|server| server["name"] == NB_CODE).cloned().collect();
        let mut fewer = Vec::new();
        if !own.is_empty() && own.len() < servers.len() {
            fewer.push(own.clone());
        }
        if !servers.is_empty() {
            fewer.push(Vec::new());
        }
        for servers in fewer {
            let why = match &answer {
                Err(error) if error["code"].as_i64() != Some(SIGN_IN_FIRST) => error["message"].as_str().unwrap_or("no reason").to_string(),
                _ => break,
            };
            tracing::warn!("{} refused {method}, trying with {} MCP servers: {why}", self.agent, servers.len());
            let without_own = servers.is_empty() && !own.is_empty();
            params["mcpServers"] = json!(servers);
            answer = self.setup(method, params.clone()).await?;
            if without_own && answer.is_ok() {
                self.lost_tools = Some(clip(&without_keys(launch, &why), 300).to_string());
            }
        }
        Ok(answer)
    }

    /// What this start taught us about an agent. `listed` is its older list of models, if it has one.
    pub(crate) fn facts(&self, about: &Value, launch: &Launch<'_>, listed: &Value) -> AgentFacts {
        let can = &about["agentCapabilities"];
        let mut facts = AgentFacts {
            version: about["agentInfo"]["version"].as_str().unwrap_or("").into(),
            signed_in: Some(true),
            sign_ins: acp_offers::sign_ins(about, &launch.program.file_name().unwrap_or_default().to_string_lossy()),
            can_sign_out: can["auth"]["logout"].is_object(),
            takes_images: can["promptCapabilities"]["image"] == true,
            ..Default::default()
        };
        acp_offers::note_offers(&mut facts, &self.offers, listed);
        facts
    }

    /// Sets what the user chose, as far as the agent offers it. `usual` is its mode when nobody chose one.
    async fn choose(
        &mut self,
        provider: &ProviderInstanceConfig,
        launch: &Launch<'_>,
        req: &ModelRequest,
        session_id: &str,
        usual: &str,
    ) -> Result<()> {
        // The agent's own settings first: a different provider brings other models.
        for (id, value) in launch.added.iter().flat_map(|added| &added.choices) {
            let offer = self.offers.iter().find(|offer| offer.setting.id == *id).cloned();
            if let Some(offer) = offer.filter(|offer| value.is_boolean() || value.as_str().is_some_and(|value| offer.offers(value))) {
                self.set(session_id, &offer, value.clone()).await?;
            }
        }
        // Cursor gets its model when it starts.
        if provider.driver != ProviderDriverKind::CursorCli {
            self.choose_model(provider, req, session_id).await?;
        }
        if let Some(offer) = acp_offers::of(&self.offers, "thought_level").cloned()
            && let Some(level) = acp_offers::effort_for(&req.effort, &offer)
        {
            self.set(session_id, &offer, json!(level)).await?;
        }
        if let Some(offer) = acp_offers::of(&self.offers, "speed").cloned() {
            self.set(session_id, &offer, acp_offers::speed_for(&req.speed, &offer)).await?;
        }
        // A helper that may not change files only looks around.
        let turn = if may_write(req, self.ctx) || req.mode.only_reads() { req.mode } else { TurnMode::Ask };
        if let Some(switch) = acp_offers::planning_switch(&self.offers).cloned() {
            self.set(session_id, &switch, json!(if turn == TurnMode::Plan { "plan" } else { "default" })).await?;
        }
        // Before the mode, because a mode can bring this along.
        if let Some(offer) = acp_offers::asks_nobody_switch(&self.offers).cloned() {
            self.set(session_id, &offer, json!("off")).await?;
        }
        let (custom, missing) = acp_offers::custom_agent_for(&req.agent_mode, &self.offers);
        if let Some((offer, name)) = custom {
            self.set(session_id, &offer, json!(name)).await?;
        }
        if let Some(name) = missing {
            let text = format!("{} has no custom agent “{name}” here, so it answers itself.\n\n", self.agent);
            self.outcome.think(&text, self.tx).await;
        }
        if let Some(offer) = acp_offers::of(&self.offers, "mode").cloned() {
            let mut own = Some(req.agent_mode.as_str()).filter(|mode| turn == TurnMode::Build && offer.offers(mode));
            if own.is_some_and(acp_offers::allows_itself_everything) && !self.asker.policy_for_agent().allows_bypass() {
                own = None;
                let text = "This project asks before an agent acts, and Autopilot doesn't ask. So this reply is in the usual mode.\n\n";
                self.outcome.think(text, self.tx).await;
            }
            match own.or_else(|| acp_offers::pick_acp_mode(self.asker.policy_for_agent(), turn, &offer, usual)) {
                Some(mode) => self.set(session_id, &offer, json!(mode)).await?,
                None => tracing::info!("{} has none of our modes: {:?}", self.agent, offer.setting.values),
            }
        }

        let limit = nb_core::sanitize_max_tokens(req.max_output_tokens);
        let is_fleet_acp = provider.is_open_weight
            || provider.id.contains("fleet")
            || provider.binary_path.as_deref().unwrap_or("").contains("fleet-harness");
        if launch.added.is_none() && (is_fleet_acp || limit.is_some()) {
            let limit = limit.map_or_else(|| "unlimited".to_string(), |n| n.to_string());
            let _ = self.set_option(session_id, "max_tokens", &limit).await?;
        }
        Ok(())
    }

    async fn choose_model(&mut self, provider: &ProviderInstanceConfig, req: &ModelRequest, session_id: &str) -> Result<()> {
        let antigravity = provider.driver == ProviderDriverKind::AntigravityAcp;
        let model = if antigravity { strip_antigravity_effort_suffix(&req.model) } else { req.model.trim().to_string() };
        if model.is_empty() || model == DEFAULT_MODEL {
            return Ok(());
        }
        if let Some(offer) = acp_offers::of(&self.offers, "model").cloned() {
            if offer.offers(&model) {
                return self.set(session_id, &offer, json!(model)).await;
            }
            let using = offer.setting.current.as_str().map(|m| format!(" {m} answers instead.")).unwrap_or_default();
            self.outcome.think(&format!("{} doesn't offer {model}.{using}\n\n", self.agent), self.tx).await;
            self.outcome.model = offer.setting.current.as_str().map(String::from);
        } else if provider.driver != ProviderDriverKind::AcpAgent {
            // An older version doesn't list what it has, so it is told and may refuse.
            match self.set_option(session_id, "model", &model).await? {
                Ok(answer) if answer["configOptions"].is_array() => {
                    self.offers = acp_offers::renewed(std::mem::take(&mut self.offers), &answer)
                }
                Err(_) if !antigravity => _ = self.setup("session/set_model", json!({ "sessionId": session_id, "modelId": model })).await?,
                _ => {}
            }
            if antigravity
                && acp_offers::of(&self.offers, "thought_level").is_none()
                && !req.effort.trim().is_empty()
                && !model.starts_with("gemini-pro-orchestrator")
            {
                let has_xhigh = matches!(model.as_str(), "gemini-4-neon" | "gemini-helium" | "gemini-4-hydrogen");
                let level = match req.effort.trim().to_lowercase().as_str() {
                    "low" => "low",
                    "medium" => "medium",
                    "xhigh" | "max" | "ultra" | "persistent" if has_xhigh => "xhigh",
                    _ => "high",
                };
                let _ = self.set_option(session_id, "thought_level", level).await?;
            }
        }
        Ok(())
    }

    /// Tells the agent one choice. An agent that refuses it keeps its own.
    pub(crate) async fn set(&mut self, session_id: &str, offer: &Offer, value: Value) -> Result<()> {
        if offer.setting.current == value {
            return Ok(());
        }
        let id = offer.setting.id.clone();
        let (method, mut params) = match offer.set_by {
            SetBy::Option => ("session/set_config_option", json!({ "configId": id, "value": value })),
            SetBy::Mode => ("session/set_mode", json!({ "modeId": value })),
            SetBy::Model => ("session/set_model", json!({ "modelId": value })),
        };
        params["sessionId"] = json!(session_id);
        if value.is_boolean() {
            params["type"] = json!("boolean");
        }
        match self.setup(method, params).await? {
            Ok(answer) => {
                // One choice can change what else there is.
                if answer["configOptions"].is_array() {
                    self.offers = acp_offers::renewed(std::mem::take(&mut self.offers), &answer);
                } else if let Some(offer) = self.offers.iter_mut().find(|offer| offer.setting.id == id) {
                    offer.setting.current = value;
                }
            }
            Err(error) => tracing::warn!("{} refused {method} for {id}: {error}", self.agent),
        }
        Ok(())
    }

    async fn set_option(&mut self, session_id: &str, id: &str, value: &str) -> Result<Answer> {
        self.setup("session/set_config_option", json!({ "sessionId": session_id, "configId": id, "value": value })).await
    }

    pub(crate) async fn setup(&mut self, method: &str, params: Value) -> Result<Answer> {
        self.deadline = Some(Instant::now() + SETUP_LIMIT);
        self.request(method, params, false).await
    }

    /// Has the agent sign the user in, which takes as long as the user does. `on_link` gets the address of
    /// the page the agent prints, in case it can't open one.
    pub(crate) async fn authenticate(&mut self, way: &str, on_link: impl Fn(String)) -> Result<Answer> {
        self.deadline = Some(Instant::now() + SIGN_IN_LIMIT);
        let id = self.ask("authenticate", json!({ "methodId": way }));
        let mut told = None;
        loop {
            tokio::select! {
                heard = self.listen(false, None) => {
                    if let Heard::Answer(answered, answer) = heard? && answered == id {
                        return Ok(answer);
                    }
                }
                () = tokio::time::sleep(Duration::from_millis(400)) => {
                    let link = link_in(&self.current_notes());
                    if link != told {
                        link.iter().cloned().for_each(&on_link);
                        told = link;
                    }
                }
            }
        }
    }

    fn ask(&mut self, method: &str, params: Value) -> u64 {
        match &mut self.transport {
            AcpTransport::Dedicated(cli) => {
                self.last_id += 1;
                cli.send(format!("{}\n", json!({ "jsonrpc": "2.0", "id": self.last_id, "method": method, "params": params })));
                self.last_id
            }
            AcpTransport::Pooled(handle) => match handle.start_request(method, params) {
                Ok((id, rx)) => {
                    self.pending_rpcs
                        .push(Box::pin(async move { (id, rx.await.map_err(|_| anyhow::anyhow!("it exited before it answered"))) }));
                    id
                }
                Err(error) => {
                    self.last_id += 1;
                    let id = self.last_id;
                    self.pending_rpcs.push(Box::pin(std::future::ready((id, Err(error)))));
                    id
                }
            },
        }
    }

    /// Sends a request and serves the agent until it answers. `live` is false while it replays old messages.
    pub(crate) async fn request(&mut self, method: &str, params: Value, live: bool) -> Result<Answer> {
        let id = self.ask(method, params);
        loop {
            if let Heard::Answer(answered, answer) = self.listen(live, None).await?
                && answered == id
            {
                return Ok(answer);
            }
        }
    }

    /// Serves the agent for a moment, for what it says without being asked.
    pub(crate) async fn linger(&mut self, until: impl Fn(&Self) -> bool, limit: Duration) {
        let end = Instant::now() + limit;
        self.deadline = Some(end);
        while !until(self) && Instant::now() < end {
            if self.listen(false, None).await.is_err() {
                return;
            }
        }
    }

    fn hand_back(&mut self, req: &ModelRequest) {
        if let Some(inbox) = &req.steering_inbox {
            inbox.lock().expect("steering inbox lock").put_back(std::mem::take(&mut self.given));
        }
    }

    /// Antigravity refuses a message while it asks for approval, and until it has gone on with its work after that.
    fn can_hear(&self) -> bool {
        self.answering.is_empty() && self.answered.is_none_or(|at| self.last_heard > at || at.elapsed() >= DEAF_AFTER_ANSWER)
    }

    /// From when on it takes messages again without having gone on.
    fn hears_from(&self) -> Option<Instant> {
        self.answered.filter(|_| self.answering.is_empty() && !self.can_hear()).map(|at| at + DEAF_AFTER_ANSWER)
    }

    /// Serves the agent until it answers a request, or the user adds a message for it.
    async fn listen(&mut self, live: bool, inbox: Option<&SteeringInbox>) -> Result<Heard> {
        loop {
            // Looked at every time round: an agent that writes without a pause never lets the timer below run out.
            if let Some(inbox) = inbox.filter(|_| self.can_hear()) {
                let added = inbox.lock().expect("steering inbox lock").drain();
                if !added.is_empty() {
                    let texts = added.iter().map(|message| message.text.clone()).collect();
                    self.given.extend(added);
                    return Ok(Heard::Added(texts));
                }
            }
            // While the agent is silent, nothing else would look at the inbox again.
            let hears_from = self.hears_from().filter(|_| inbox.is_some());
            let patience = match self.over_after {
                Some(_) if self.calls.any_running_outside_workflows() => TOOL_LIMIT,
                Some(quiet) if !self.outcome.assistant_text.is_empty() => quiet,
                None if self.calls.any_running() => TOOL_LIMIT,
                _ => self.patience,
            };
            let limit = self.deadline.unwrap_or(self.last_heard + patience);
            let inbox_notify = inbox.map(|box_| box_.lock().expect("steering inbox lock").notify_handle());
            match &mut self.transport {
                AcpTransport::Dedicated(cli) => {
                    // Every branch can be given up halfway without losing anything.
                    let message = tokio::select! {
                        message = cli.next() => message?,
                        Some(reply) = self.answering.next(), if !self.answering.is_empty() => {
                            self.reply(reply).await;
                            continue;
                        }
                        () = async {
                            if let Some(n) = &inbox_notify {
                                n.notified().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        }, if inbox_notify.is_some() => continue,
                        () = tokio::time::sleep_until(hears_from.unwrap_or_else(Instant::now).into()), if hears_from.is_some() => continue,
                        () = tokio::time::sleep_until(limit.into()) => {
                            // Whoever has a question open is waiting for the user, not stuck.
                            if self.asker.is_waiting() {
                                self.last_heard = Instant::now();
                                self.deadline = self.deadline.map(|_| Instant::now() + SETUP_LIMIT);
                                continue;
                            }
                            match self.deadline {
                                Some(_) => bail!("it did not answer in time"),
                                None => bail!("it has not said anything for {} minutes, so it was stopped", patience.as_secs() / 60),
                            }
                        }
                    };
                    self.last_heard = Instant::now();
                    let Some(message) = message else { bail!("it exited before it answered") };
                    let Some(method) = message["method"].as_str() else {
                        if let Some(id) = message["id"].as_u64() {
                            let error = &message["error"];
                            let answer = if error.is_null() { Ok(message["result"].clone()) } else { Err(error.clone()) };
                            return Ok(Heard::Answer(id, answer));
                        }
                        continue;
                    };
                    let params = &message["params"];
                    let is_request = !message["id"].is_null();
                    let is_step =
                        method == "session/update" && !ONLY_SAYS.contains(&params["update"]["sessionUpdate"].as_str().unwrap_or(""));
                    if self.only_answers && (is_request || is_step) {
                        bail!(WANTED_A_TOOL);
                    }
                    if !is_request {
                        if method == "session/update" {
                            self.update(&params["update"], live).await;
                        }
                        continue;
                    }
                    self.serve(method, message["id"].clone(), params.clone()).await;
                }
                AcpTransport::Pooled(handle) => {
                    enum PooledNext {
                        Rpc(u64, Result<Answer>),
                        Event(Option<pool::SessionMsg>),
                        Reply(Reply),
                        Inbox,
                        Timeout,
                    }
                    // Drain inbound events before RPC responses (`biased;`) so every `session/update`
                    // emitted before a `session/prompt` response is processed in strict FIFO order.
                    let next = tokio::select! {
                        biased;
                        ev = handle.next_event() => PooledNext::Event(ev),
                        Some(reply) = self.answering.next(), if !self.answering.is_empty() => PooledNext::Reply(reply),
                        Some((id, res)) = self.pending_rpcs.next(), if !self.pending_rpcs.is_empty() => PooledNext::Rpc(id, res),
                        () = async {
                            if let Some(n) = &inbox_notify {
                                n.notified().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        }, if inbox_notify.is_some() => PooledNext::Inbox,
                        () = tokio::time::sleep_until(hears_from.unwrap_or_else(Instant::now).into()), if hears_from.is_some() => {
                            PooledNext::Inbox
                        }
                        () = tokio::time::sleep_until(limit.into()) => PooledNext::Timeout,
                    };
                    match next {
                        PooledNext::Inbox => continue,
                        PooledNext::Reply(reply) => {
                            self.reply(reply).await;
                            continue;
                        }
                        PooledNext::Timeout => {
                            if self.asker.is_waiting() {
                                self.last_heard = Instant::now();
                                self.deadline = self.deadline.map(|_| Instant::now() + SETUP_LIMIT);
                                continue;
                            }
                            match self.deadline {
                                Some(_) => bail!("it did not answer in time"),
                                None => bail!("it has not said anything for {} minutes, so it was stopped", patience.as_secs() / 60),
                            }
                        }
                        PooledNext::Rpc(id, res) => {
                            self.last_heard = Instant::now();
                            // Drain any events that were pushed onto `event_tx` by the reader task
                            // before this RPC response was resolved, preserving stdout FIFO order.
                            while let Some(ev) = match &mut self.transport {
                                AcpTransport::Pooled(h) => h.try_next_event(),
                                _ => None,
                            } {
                                self.handle_pooled_event(ev, live).await?;
                            }
                            return Ok(Heard::Answer(id, res?));
                        }
                        PooledNext::Event(ev) => {
                            self.last_heard = Instant::now();
                            let Some(ev) = ev else { bail!("it exited before it answered") };
                            self.handle_pooled_event(ev, live).await?;
                        }
                    }
                }
            }
        }
    }

    async fn handle_pooled_event(&mut self, ev: pool::SessionMsg, live: bool) -> Result<()> {
        match ev {
            pool::SessionMsg::ProcessDied => bail!("it exited before it answered"),
            pool::SessionMsg::Notification { method, params } => {
                let is_step = method == "session/update" && !ONLY_SAYS.contains(&params["update"]["sessionUpdate"].as_str().unwrap_or(""));
                if self.only_answers && is_step {
                    bail!(WANTED_A_TOOL);
                }
                if method == "session/update" {
                    self.update(&params["update"], live).await;
                }
            }
            pool::SessionMsg::Request { id, method, params } => {
                if self.only_answers {
                    bail!(WANTED_A_TOOL);
                }
                // Defense-in-depth session ownership check on top of the pool router.
                if let Some(expected) = self.session.as_deref()
                    && params["sessionId"].as_str() != Some(expected)
                {
                    self.send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32602, "message": "Refused: sessionId mismatch" }
                    }));
                    return Ok(());
                }
                self.serve(&method, id, params).await;
            }
        }
        Ok(())
    }

    /// Answers a request of the agent. An agent that gets no answer waits for one forever.
    async fn serve(&mut self, method: &str, id: Value, params: Value) {
        let (asker, tx) = (self.asker.clone(), self.tx);
        // A command would run on this computer, and not where the agent works.
        let is_away = self.ctx.is_some_and(|ctx| ctx.away.is_some());
        let result = match method {
            _ if is_away && method.starts_with("terminal/") => Err(anyhow::anyhow!("NB Code runs no commands here for an agent elsewhere")),
            "session/request_permission" => {
                self.calls.patch(&params["toolCall"], &self.terminals, &mut self.outcome, tx).await;
                if !self.ctx.is_some_and(|ctx| ctx.has_strangers_files())
                    && leads_other_agents(&params["toolCall"])
                    && leads_or_is_led(self.ctx)
                    && let Some(options) = params["options"].as_array()
                    && let Some(option) = select_acp_permission_option(asker.policy(), true, options)
                {
                    let answer = json!({ "outcome": { "outcome": "selected", "optionId": option } });
                    self.answering.push(Box::pin(std::future::ready(Reply { id, answer, said: None, approved: None, run: None })));
                    return;
                }
                self.answering.push(Box::pin(async move {
                    let Decision { reply, allowed, said } = asker.permission(&params, tx).await;
                    Reply { id, answer: reply, said, approved: allowed.then(|| describe_acp_tool(&params["toolCall"])), run: None }
                }));
                return;
            }
            "elicitation/create" => {
                self.answering.push(Box::pin(async move {
                    Reply { id, answer: asker.elicit(&params).await, said: None, approved: None, run: None }
                }));
                return;
            }
            "terminal/create" => {
                if asker.forbids(&params) {
                    let refusal = json!({ "code": -32000, "message": crate::permission::ONLY_READS });
                    return self.send(json!({ "jsonrpc": "2.0", "id": id, "error": refusal }));
                }
                if asker.allows_command(&params) || self.was_approved(&params) {
                    self.terminals.create(&params, &self.cwd, self.asker.ctx).await
                } else {
                    self.answering.push(Box::pin(async move {
                        let Decision { allowed, said, .. } = asker.command(&params).await;
                        let refusal = json!({ "code": -32000, "message": "The user did not allow this command." });
                        Reply { id, answer: refusal, said, approved: None, run: allowed.then_some(params) }
                    }));
                    return;
                }
            }
            "terminal/wait_for_exit" => match self.terminals.exit(&params) {
                Ok(exit) => {
                    self.answering.push(Box::pin(async move { Reply { id, answer: exit.await, said: None, approved: None, run: None } }));
                    return;
                }
                Err(error) => Err(error),
            },
            "terminal/output" => self.terminals.output(&params),
            "terminal/kill" => self.terminals.kill(&params),
            "terminal/release" => self.terminals.release(&params),
            _ => {
                let error = json!({ "code": -32601, "message": format!("NB Code does not offer {method}") });
                return self.send(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
            }
        };
        self.send(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": format!("{error:#}") } }),
        });
    }

    /// Whether the user has just said yes to this very command. The agent asks before it has it run, and
    /// nobody wants to read the same question twice.
    fn was_approved(&mut self, params: &Value) -> bool {
        let plain = variables(params).iter().all(|(name, _)| !nb_core::agents::is_risky_variable(name));
        let asked = wants_to_run(&command_line(&json!({ "command": params["command"], "args": params["args"] })));
        let at = self.approved.iter().position(|said| *said == asked);
        plain && at.map(|at| self.approved.remove(at)).is_some()
    }

    async fn reply(&mut self, reply: Reply) {
        self.last_heard = Instant::now();
        self.answered = Some(self.last_heard);
        self.follow_ups.extend(reply.said);
        self.approved.extend(reply.approved);
        let is_refusal = reply.answer["code"].is_i64();
        let answer = match &reply.run {
            Some(params) => match self.terminals.create(params, &self.cwd, self.asker.ctx).await {
                Ok(created) => json!({ "result": created }),
                Err(error) => json!({ "error": { "code": -32602, "message": format!("{error:#}") } }),
            },
            None if is_refusal => json!({ "error": reply.answer }),
            None => json!({ "result": reply.answer }),
        };
        let mut message = json!({ "jsonrpc": "2.0", "id": reply.id });
        message.as_object_mut().expect("just made").extend(answer.as_object().expect("just made").clone());
        self.send(message);
    }

    fn send(&self, message: Value) {
        match &self.transport {
            AcpTransport::Dedicated(cli) => cli.send(format!("{message}\n")),
            AcpTransport::Pooled(handle) => handle.send_reply(message),
        }
    }

    /// Takes in one update. Old messages the agent plays again are here already; what it offers is not.
    async fn update(&mut self, update: &Value, live: bool) {
        let kind = update["sessionUpdate"].as_str().unwrap_or("");
        match kind {
            "available_commands_update" => {
                let text = |value: &Value| value.as_str().unwrap_or("").trim().to_string();
                let command = |entry: &Value| {
                    let name = text(&entry["name"]).trim_start_matches('/').to_string();
                    let fits = !name.is_empty() && !name.contains(char::is_whitespace);
                    fits.then(|| AgentCommand { name, description: text(&entry["description"]), hint: text(&entry["input"]["hint"]) })
                };
                self.commands = update["availableCommands"].as_array().into_iter().flatten().filter_map(command).collect();
                return;
            }
            "config_option_update" => {
                self.offers = acp_offers::renewed(std::mem::take(&mut self.offers), update);
                return;
            }
            "current_mode_update" => {
                if let Some(offer) = self.offers.iter_mut().find(|offer| offer.setting.category == "mode") {
                    offer.setting.current = update["currentModeId"].clone();
                }
                return;
            }
            _ if !live => {
                if let Some(replayed) = &mut self.replayed {
                    note_replayed(replayed, kind, update);
                }
                return;
            }
            _ => {}
        }
        let (outcome, tx) = (&mut self.outcome, self.tx);
        let text = spoken(&update["content"]);
        match kind {
            "usage_update" => {
                let count = |key: &str| update[key].as_i64().unwrap_or(0);
                outcome.note_context(ContextSize { tokens: count("used"), window: count("size"), ..Default::default() }, tx).await;
            }
            "agent_thought_chunk" => outcome.think(&text, tx).await,
            "agent_message_chunk" if !text.is_empty() => {
                let id = update["messageId"].as_str().map(String::from);
                let another = id.is_some() && self.message_id.is_some() && id != self.message_id;
                self.message_id = id.or(self.message_id.take());
                if std::mem::take(&mut self.after_tool) || another {
                    outcome.new_paragraph(tx).await;
                }
                outcome.say(&text, tx).await;
            }
            "tool_call" | "tool_call_update" => {
                crate::acp_kept::follow(update, &mut self.workflows);
                // A step of a workflow that began in an earlier reply is not a step of this one.
                let known = self.calls.knows(update["toolCallId"].as_str().unwrap_or(""));
                if self.over_after.is_some() && kind == "tool_call_update" && !known {
                    return;
                }
                self.after_tool |= kind == "tool_call";
                if let Some(plan) = self.calls.patch_or_plan(update, &self.terminals, outcome, tx).await {
                    outcome.plan_changed(plan, tx).await;
                }
            }
            "plan" => outcome.plan_changed(steps(&update["entries"]), tx).await,
            "plan_update" => {
                let plan = &update["plan"];
                let entries = if plan["type"] == "markdown" {
                    written_steps(plan["content"].as_str().unwrap_or(""))
                } else {
                    steps(&plan["entries"])
                };
                self.plans.insert(plan["planId"].as_str().unwrap_or("").into(), entries);
                self.show_plans().await;
            }
            "plan_removed" => {
                if self.plans.remove(update["planId"].as_str().unwrap_or("")).is_some() {
                    self.show_plans().await;
                }
            }
            "notice" => {
                let more = update["description"].as_str().map(|more| format!(" {more}")).unwrap_or_default();
                outcome.think(&format!("\n\n{}{more}\n\n", update["title"].as_str().unwrap_or("")), tx).await;
            }
            "compaction_update" => {
                let said = match update["status"].as_str() {
                    Some("in_progress") => {
                        let _ = tx.send(StreamEvent::ToolDraft { name: SUMS_UP.into() }).await;
                        return;
                    }
                    Some("completed") => format!("{} shortened the conversation to make room.", self.agent),
                    Some("cancelled") => format!("{} did not shorten the conversation after all.", self.agent),
                    Some("failed") => {
                        format!("{} could not shorten the conversation. {}", self.agent, update["error"].as_str().unwrap_or(""))
                    }
                    _ => return,
                };
                outcome.think(&format!("\n\n{said}\n\n"), tx).await;
            }
            _ => {}
        }
    }

    async fn show_plans(&mut self) {
        let entries = self.plans.values().flatten().cloned().collect();
        self.outcome.plan_changed(entries, self.tx).await;
    }
}

/// The last web address in what a program printed.
fn link_in(printed: &str) -> Option<String> {
    let start = printed.rfind("https://")?;
    let end = |c: char| c.is_whitespace() || c.is_control() || "\"'<>`)".contains(c);
    let link = printed[start..].split(end).next()?.trim_end_matches(['.', ',']);
    reqwest::Url::parse(link).is_ok_and(|url| url.has_host()).then(|| link.to_string())
}

/// The words in a piece of content. A file it points at becomes a link.
/// A message of an earlier conversation, as the agent plays it back.
#[derive(Debug, Clone, PartialEq)]
pub struct PastMessage {
    pub by_user: bool,
    pub text: String,
    id: Option<String>,
}

fn note_replayed(replayed: &mut Vec<PastMessage>, kind: &str, update: &Value) {
    let by_user = match kind {
        "user_message_chunk" => true,
        "agent_message_chunk" => false,
        _ => return,
    };
    let (text, id) = (spoken(&update["content"]), update["messageId"].as_str().map(String::from));
    match replayed.last_mut().filter(|last| last.by_user == by_user) {
        Some(last) if last.id == id => last.text += &text,
        Some(last) => {
            last.text += &format!("\n\n{text}");
            last.id = id;
        }
        None => replayed.push(PastMessage { by_user, text, id }),
    }
}

fn spoken(content: &Value) -> String {
    match content["type"].as_str() {
        Some("resource_link") => {
            let uri = content["uri"].as_str().unwrap_or("");
            format!("[{}]({uri})", content["title"].as_str().or_else(|| content["name"].as_str()).unwrap_or(uri))
        }
        _ => content["text"].as_str().unwrap_or("").to_string(),
    }
}

pub(crate) fn steps(entries: &Value) -> Vec<PlanStepEntry> {
    let entry = |entry: &Value| {
        let content = entry.get("content").or_else(|| entry.get("title"))?.as_str()?.trim().to_string();
        let status = entry["status"].as_str().unwrap_or("pending").to_lowercase();
        (!content.is_empty()).then_some(PlanStepEntry { content, status })
    };
    entries.as_array().into_iter().flatten().filter_map(entry).collect()
}

/// The list items of a plan that is written as text.
fn written_steps(plan: &str) -> Vec<PlanStepEntry> {
    let item = |line: &str| {
        let line = line.trim_start();
        let number = line.find(|c: char| !c.is_ascii_digit()).filter(|at| *at > 0).map(|at| &line[at..]);
        let rest =
            line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).or_else(|| number.and_then(|rest| rest.strip_prefix(". ")))?;
        let (status, rest) = match rest.get(..4) {
            Some("[x] " | "[X] ") => ("completed", &rest[4..]),
            Some("[ ] ") => ("pending", &rest[4..]),
            _ => ("pending", rest),
        };
        Some(PlanStepEntry { content: rest.trim().to_string(), status: status.into() })
    };
    plan.lines().filter_map(item).filter(|step| !step.content.is_empty()).collect()
}

fn rpc_error_text(error: &Value) -> String {
    let said = error["message"].as_str().map(String::from).unwrap_or_else(|| error.to_string());
    let data = &error["data"];
    let more = data.as_str().or_else(|| data["message"].as_str()).or_else(|| data["details"].as_str());
    match more {
        // The protocol's own name for an error says less than the agent does.
        Some(more) if matches!(said.as_str(), "Internal error" | "Invalid params") => more.to_string(),
        Some(more) if !said.contains(more) => format!("{said}: {more}"),
        _ => said,
    }
}

/// The pictures attached to a message, as ACP sends them.
fn image_blocks(message: &str, only_sent: bool) -> Vec<Value> {
    let (images, _) = crate::multimodal::extract_attached_media_paths(message, only_sent);
    // The agent can open what is left out itself: the message names the files.
    let (encoded, _) = crate::multimodal::attached_images(&images, &mut crate::multimodal::Room::new(only_sent));
    encoded.into_iter().map(|(mime, data)| json!({ "type": "image", "mimeType": mime, "data": data })).collect()
}

/// Whether this call is one of NB Code's tools to lead other agents.
fn leads_other_agents(call: &Value) -> bool {
    ORCHESTRATION_TOOLS.iter().any(|tool| names_only(call, tool))
}

fn build_nb_code_acp_mcp_server(nbd_path: &str, daemon_url: &str, caller: &[(&str, String)]) -> Value {
    let mut env = vec![json!({ "name": "NB_CODE_URL", "value": daemon_url })];
    env.extend(caller.iter().map(|(name, id)| json!({ "name": name, "value": id })));
    json!({
        "name": NB_CODE,
        "command": nbd_path,
        "args": ["mcp-stdio"],
        "env": env
    })
}

/// NB Code's own tools: at their address, or as a program for an agent that shares nothing.
fn nb_code_acp_mcp_servers(caller: &[(&str, String)], sharing: Option<&Sharing>) -> Vec<Value> {
    if let Some(sharing) = sharing {
        return vec![sharing.acp_server(NB_CODE, &sharing.own_tools())];
    }
    let served_by = crate::own_tools::served_by();
    served_by.map(|(program, address)| build_nb_code_acp_mcp_server(&program, &address, caller)).into_iter().collect()
}

fn strip_antigravity_effort_suffix(model: &str) -> String {
    let clean = model.trim();
    for suffix in ["-xhigh", "-high", "-medium", "-low"] {
        if let Some(base) = clean.strip_suffix(suffix)
            && !base.is_empty()
        {
            return base.to_string();
        }
    }
    clean.to_string()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::acp_questions::changes_something;
    use crate::permission::tests::turn;
    use crate::shell::bash;
    use nb_core::AutonomyPolicy;

    fn agent<'a>(program: &str, args: &[&str], ctx: Option<&'a crate::ToolContext>, tx: &'a mpsc::Sender<StreamEvent>) -> Acp<'a> {
        Acp::start(command_for(program.as_ref()).args(args), Asker::new("Grok", ctx, TurnMode::Build), std::env::temp_dir(), tx).unwrap()
    }

    #[tokio::test]
    async fn an_agent_that_goes_silent_is_given_up() {
        let (tx, _rx) = mpsc::channel(64);
        let mut acp = agent(bash(), &["-c", "sleep 60"], None, &tx);
        acp.patience = Duration::from_millis(50);
        let error = acp.request("session/prompt", Value::Null, true).await.unwrap_err();
        assert!(error.to_string().starts_with("it has not said anything for"), "{error}");
    }

    #[tokio::test]
    async fn a_supervised_agent_asks_the_user_and_learns_what_is_not_offered() {
        let script = r#"read -r prompt
echo '{"id":1,"method":"fs/read_text_file","params":{}}'; read -r fs; echo "$fs" >&2
for n in 2 3; do
echo '{"id":'$n',"method":"session/request_permission","params":{"toolCall":{"kind":"execute","title":"npm test"},"options":[{"optionId":"yes","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}}'
read -r answer; echo "$answer" >&2
done
echo '{"id":1,"result":{}}'"#;
        for (answer, option, questions) in [("Don't allow", "no", 2), ("Allow", "yes", 2), ("Allow for the rest of this reply", "yes", 1)] {
            let (ctx, asked) = turn(AutonomyPolicy::Propose, Some(answer));
            let (tx, _rx) = mpsc::channel(64);
            let mut acp = agent(bash(), &["-c", script], Some(&ctx), &tx);
            acp.request("session/prompt", Value::Null, true).await.unwrap().unwrap();
            let (_, notes) = match acp.transport {
                AcpTransport::Dedicated(cli) => cli.finish().await,
                AcpTransport::Pooled(_) => unreachable!(),
            };
            assert!(notes.contains("-32601"), "{notes}");
            assert_eq!(notes.matches(&format!(r#""optionId":"{option}""#)).count(), 2, "{notes}");
            assert_eq!(asked.lock().unwrap().len(), questions);
            assert_eq!(asked.lock().unwrap()[0], "Grok wants to run this command:\n\nnpm test");
        }
    }

    #[tokio::test]
    async fn a_tool_is_done_when_the_agent_says_so() {
        let (tx, _rx) = mpsc::channel(64);
        let mut acp = agent(bash(), &["-c", "cat"], None, &tx);
        acp.update(&json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "title": "npm test", "kind": "execute" }), true).await;
        acp.update(
            &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "in_progress", "rawOutput": "1 of 9" }),
            true,
        )
        .await;
        assert_eq!(acp.outcome.tool_trace[0]["status"], "running");
        acp.update(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "failed", "rawOutput": "2 failed" }), true)
            .await;
        assert_eq!(acp.outcome.tool_trace[0]["status"], "error");
        assert_eq!(acp.outcome.tool_trace[0]["output"], "2 failed");
    }

    /// Opens a session with a connector and NB Code's tools at an agent that refuses the servers matching `$1`.
    async fn opened_by(refuses: &str, asked: &std::path::Path) -> (Answer, Option<String>) {
        let script = r#"while read -r line; do n=$((n+1)); echo "$line" >> "$2"
if [[ "$line" =~ $1 ]]; then echo '{"id":'$n',"error":{"code":-32602,"message":"bad servers"}}'; else echo '{"id":'$n',"result":{"sessionId":"s"}}'; fi; done"#;
        let provider: ProviderInstanceConfig = serde_json::from_value(json!({
            "id": "a", "display_name": "A", "driver": ProviderDriverKind::AntigravityAcp, "enabled": true, "is_open_weight": false,
            "provider_tier": "frontier", "default_model": "", "allowed_models": []
        }))
        .unwrap();
        let launch = launch(&provider, bash().into(), &[], &[]).unwrap();
        let (tx, _rx) = mpsc::channel(64);
        let mut acp = agent(bash(), &["-c", script, "agent", refuses, asked.to_str().unwrap()], None, &tx);
        let servers = [build_nb_code_acp_mcp_server("/nbd", "http://127.0.0.1:1", &[]), json!({ "name": "linear", "command": "x" })];
        let answer = acp.with_or_without_tools("session/new", json!({ "mcpServers": servers }), &launch).await.unwrap();
        (answer, acp.lost_tools.clone())
    }

    #[tokio::test]
    async fn a_refused_session_keeps_nb_codes_tools_or_says_that_it_lost_them() {
        for (refuses, tries, lost) in [
            ("nothing at all", vec![(true, true)], None),
            // A connector was the reason, and NB Code's tools stay.
            ("linear", vec![(true, true), (true, false)], None),
            ("command", vec![(true, true), (true, false), (false, false)], Some("bad servers")),
        ] {
            let asked = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-acp-asked")));
            let (answer, lost_tools) = opened_by(refuses, &asked).await;
            assert!(answer.is_ok(), "{refuses}");
            let asked = std::fs::read_to_string(&*asked).unwrap();
            let sent: Vec<_> = asked.lines().map(|line| (line.contains("nb-code"), line.contains("linear"))).collect();
            assert_eq!(sent, tries, "{refuses}");
            assert_eq!(lost_tools.as_deref(), lost, "{refuses}");
        }
        // Without any session at all it is a failure, not a loss of tools.
        let asked = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-acp-asked")));
        let (answer, lost_tools) = opened_by("session/new", &asked).await;
        assert!(answer.is_err() && lost_tools.is_none());
    }

    #[tokio::test]
    async fn an_agent_without_nb_codes_tools_says_so_and_cannot_lead() {
        let (tx, _rx) = mpsc::channel(64);
        let mut acp = agent(bash(), &["-c", "sleep 60"], None, &tx);
        let request = |mode| ModelRequest { mode, ..crate::cli_bridges::tests::request("go") };
        acp.say_lost_tools(&request(TurnMode::Lead)).await.unwrap();
        acp.lost_tools = Some("bad servers".into());
        let error = acp.say_lost_tools(&request(TurnMode::Lead)).await.unwrap_err().to_string();
        assert!(error.starts_with("it did not take NB Code's tools") && error.ends_with("bad servers"), "{error}");
        acp.say_lost_tools(&request(TurnMode::Build)).await.unwrap();
        let told = &acp.outcome.reasoning_text;
        assert!(told.contains("Grok did not take NB Code's tools"), "{told}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_supervised_agent_that_leads_is_not_asked_about_it() {
        // The first three titles are of Cursor, Antigravity and Claude.
        for title in ["nb-code-nb_thread_create: nb_thread_create", "nb_spawn_subagent (nb-code MCP Server)", "mcp__nb-code__nb_usage"] {
            assert!(leads_other_agents(&json!({ "title": title, "kind": "other" })), "{title}");
        }
        for call in [
            json!({ "title": "computer_act (nb-code MCP Server)" }),
            json!({ "title": "nb_secret_run (nb-code MCP Server)" }),
            json!({ "title": "nb_thread_create (linear MCP Server)" }),
            json!({ "title": "nb-code: nb_thread_create and rm" }),
            json!({ "title": "nb-code nb_thread_create", "kind": "edit" }),
            json!({ "title": "nb-code nb_thread_create", "rawInput": { "command": "nb-code nb_thread_create" } }),
        ] {
            assert!(!leads_other_agents(&call), "{call}");
        }
        let script = r#"read -r prompt; n=1
for tool in nb_thread_create computer_act; do n=$((n+1))
echo '{"id":'$n',"method":"session/request_permission","params":{"toolCall":{"kind":"other","title":"'$tool' (nb-code MCP Server)"},"options":[{"optionId":"yes","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}}'
read -r answer; echo "$answer" >> "$1"
done
echo '{"id":1,"result":{}}'"#;
        let copy = crate::permission::tests::OutsideCopy::new();
        let container = in_a_container(&copy.0);
        // An ordinary supervised chat is asked about both, and so is one that leads with the files of a stranger, wherever it works.
        for (mode, is_strangers, away, questions) in [
            (TurnMode::Lead, false, None, 1),
            (TurnMode::Build, false, None, 2),
            (TurnMode::Lead, true, None, 2),
            (TurnMode::Lead, true, Some(container), 2),
        ] {
            let (tx, _rx) = mpsc::channel(64);
            let (mut ctx, asked) = crate::permission::tests::turn(AutonomyPolicy::Propose, Some("Don't allow"));
            if is_strangers {
                ctx.workspace_root = copy.0.clone();
            }
            ctx.away = away;
            let ctx = crate::cli_bridges::tests::in_thread(ctx, mode);
            let heard = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-acp-heard")));
            let mut acp = agent(bash(), &["-c", script, "agent", heard.to_str().unwrap()], Some(&ctx), &tx);
            acp.request("session/prompt", Value::Null, true).await.unwrap().unwrap();
            let heard = std::fs::read_to_string(&*heard).unwrap();
            assert_eq!(heard.contains("\"yes\""), questions == 1, "{heard}");
            assert!(heard.contains("\"no\""), "{heard}");
            assert_eq!(asked.lock().unwrap().len(), questions, "{mode:?}");
        }
    }

    /// It is really this computer, so everything after the container's name runs here. `folder` is for its files.
    #[cfg(unix)]
    pub(crate) fn in_a_container(folder: &Path) -> Away {
        let docker = folder.join("docker");
        std::fs::write(&docker, "#!/bin/bash\nwhile [ \"$1\" != it ]; do shift; done; shift; exec \"$@\"\n").unwrap();
        std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        Away::container("its container".into(), "it".into(), "c1".into(), docker.display().to_string())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_elsewhere_gets_no_command_run_on_this_computer() {
        use crate::away::AwayKind;
        let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-acp-elsewhere")));
        std::fs::create_dir(&*folder).unwrap();
        let (script, there, heard) = (folder.join("agent"), folder.join("there"), folder.join("heard"));
        let agent_there = r#"read -r prompt
echo '{"id":2,"method":"terminal/create","params":{"sessionId":"s","command":"touch","args":["ran"]}}'
read -r answer; echo "$answer" > "$1"
echo '{"id":1,"result":{}}'"#;
        std::fs::write(&script, agent_there).unwrap();
        // The way to each of them. It is really this computer, and all that is ever started there is the agent.
        std::fs::write(
            &there,
            format!(
                "#!/bin/bash
exec /bin/bash '{}' '{}'
",
                script.display(),
                heard.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&there, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let there = there.display().to_string();
        let container = Away::container("its container".into(), "it".into(), "c1".into(), there.clone());
        let computer = |kind| Away { shell: vec![there.clone()], kind, ..container.clone() };
        let ssh = computer(AwayKind::Own { root: "/there".into() });
        for away in [Some(ssh), Some(computer(AwayKind::Rented)), Some(container.clone()), None] {
            let (tx, _rx) = mpsc::channel(64);
            let (mut ctx, _) = crate::permission::tests::turn(AutonomyPolicy::FullBypass, None);
            ctx.workspace_root = folder.to_path_buf();
            ctx.away = away;
            let mut acp = agent("/bin/bash", &[script.to_str().unwrap(), heard.to_str().unwrap()], Some(&ctx), &tx);
            acp.cwd = folder.to_path_buf();
            acp.request("session/prompt", Value::Null, true).await.unwrap().unwrap();
            let heard = std::fs::read_to_string(&heard).unwrap();
            assert_eq!(heard.contains("for an agent elsewhere"), ctx.away.is_some(), "{:?}: {heard}", ctx.away);
            assert_eq!(heard.contains("terminalId"), ctx.away.is_none(), "{:?}: {heard}", ctx.away);
        }
    }

    #[tokio::test]
    async fn a_signed_out_agent_says_so() {
        // What `agy acp` 1.6.1 answers without a login.
        let script = r#"while read -r line; do case "$line" in
*initialize*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}';;
*session/new*) n=$((n+1)); echo '{"jsonrpc":"2.0","error":{"code":-32000,"message":"Authentication required"},"id":'$((n+1))'}';;
esac; done"#;
        let provider = ProviderInstanceConfig {
            id: "gemini".into(),
            display_name: "Gemini".into(),
            driver: ProviderDriverKind::AntigravityAcp,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: None,
            home_path: None,
            default_model: String::new(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        };
        let req = ModelRequest {
            project_id: "p".into(),
            epoch_id: "e".into(),
            lane_id: None,
            cwd: std::env::temp_dir().display().to_string(),
            model: String::new(),
            effort: String::new(),
            mode: TurnMode::Build,
            speed: String::new(),
            agent_mode: String::new(),
            system_prompt: String::new(),
            messages: vec![],
            tools: vec![],
            extra_body: None,
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: None,
            goal: None,
            goes_on: false,
        };
        let (tx, _rx) = mpsc::channel(64);
        let launch = launch(&provider, bash().into(), &["-c", script], &[]).unwrap();
        let error = play_turn(&provider, launch, req, None, tx).await.unwrap_err();
        assert!(error.to_string().starts_with("Antigravity is signed out. Run `agy login`"), "{error}");
    }

    #[test]
    fn acp_mcp_server_entry_matches_spec() {
        let entry = build_nb_code_acp_mcp_server(
            "/home/someone/.nb-code/releases/current/nbd",
            "http://127.0.0.1:7337",
            &[("NB_CODE_THREAD_ID", "thr_1".into())],
        );
        assert_eq!(entry["name"], "nb-code");
        assert_eq!(entry["command"], "/home/someone/.nb-code/releases/current/nbd");
        assert_eq!(entry["args"], json!(["mcp-stdio"]));
        assert_eq!(
            entry["env"],
            json!([
                { "name": "NB_CODE_URL", "value": "http://127.0.0.1:7337" },
                { "name": "NB_CODE_THREAD_ID", "value": "thr_1" }
            ])
        );
    }

    #[tokio::test]
    async fn acp_narration_leaves_the_reply() {
        let update =
            |update: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s", "update": update } });
        let text = |text: &str| update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }));
        let tool = |id: &str| update(json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": "Read file" }));
        let messages = [
            tool("t0"),
            text("Checking"),
            text(" the build."),
            tool("t1"),
            update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" })),
            text("It passed:\n![chart](/tmp/chart.png)"),
            tool("t2"),
            text("12 tests"),
            text(" in all."),
            json!({ "jsonrpc": "2.0", "id": 7, "result": { "stopReason": "end_turn" } }),
        ];
        let (tx, rx) = mpsc::channel(64);
        // `cat` stands in for the agent: it answers with exactly what it is sent.
        let mut acp = agent(bash(), &["-c", "cat"], None, &tx);
        acp.last_id = 6;
        for message in messages {
            acp.send(message);
        }
        acp.request("ignored", Value::Null, true).await.unwrap().unwrap();
        assert_eq!(acp.outcome.assistant_text, "12 tests in all.");
        let notes = [(1, "Checking the build."), (2, "It passed:\n![chart](/tmp/chart.png)")];
        assert_eq!(crate::types::tests::noted(&acp.outcome), notes);
        assert!(acp.outcome.notes[1].report, "a picture always shows");
        crate::types::tests::seen_live(rx, &acp.outcome);
    }

    #[test]
    fn extracts_macos_sec_trust_26276_from_acp_stderr() {
        let notes = "info: booting\nerror: Post https://cloudcode-pa.googleapis.com: x509: OSStatus -26276\ndone";
        let excerpt = extract_sec_trust_stderr_excerpt(notes).expect("should match -26276");
        assert!(excerpt.contains("OSStatus -26276"));
        assert!(extract_sec_trust_stderr_excerpt("info: connected cleanly\n").is_none());
    }

    #[test]
    fn only_what_the_project_allows_is_allowed() {
        let call = |kind: &str, command: &str| json!({ "kind": kind, "rawInput": { "command": command } });
        let folder = std::path::Path::new("/p");
        assert!(changes_something(&call("edit", ""), folder) && changes_something(&call("execute", "rm -r build"), folder));
        assert!(!changes_something(&call("execute", "git status"), folder) && !changes_something(&call("read", ""), folder));

        let opts = vec![
            json!({ "optionId": "allow_always_1", "kind": "allow_always" }),
            json!({ "optionId": "allow_once_1", "kind": "allow_once" }),
            json!({ "optionId": "reject_once_1", "kind": "reject_once" }),
        ];
        // Unsupervised / FullBypass -> allow_always, unless it was refused all the same
        assert_eq!(select_acp_permission_option(nb_core::AutonomyPolicy::FullBypass, true, &opts).as_deref(), Some("allow_always_1"));
        assert_eq!(select_acp_permission_option(nb_core::AutonomyPolicy::FullBypass, false, &opts).as_deref(), Some("reject_once_1"));
        // Supervised / Propose without approval -> reject_once (never silently allow!)
        assert_eq!(select_acp_permission_option(nb_core::AutonomyPolicy::Propose, false, &opts).as_deref(), Some("reject_once_1"));
        // Supervised / Propose with exact-call approval -> allow_once
        assert_eq!(select_acp_permission_option(nb_core::AutonomyPolicy::Propose, true, &opts).as_deref(), Some("allow_once_1"));
        // Supervised with no reject option -> None (cancel outcome)
        let allow_only = vec![json!({ "optionId": "allow_always_1", "kind": "allow_always" })];
        assert_eq!(select_acp_permission_option(nb_core::AutonomyPolicy::Propose, false, &allow_only), None);
    }

    #[tokio::test]
    async fn what_an_agent_read_includes_what_was_cached() {
        for (usage, read) in [
            (json!({ "inputTokens": 83_545, "cachedReadTokens": 1_287_920, "cachedWriteTokens": 4_000, "outputTokens": 1_500 }), 1_375_465),
            (json!({ "inputTokens": 100, "cachedReadTokens": 900, "outputTokens": 20, "totalTokens": 1_020 }), 1_000),
            (json!({ "inputTokens": 1_000, "cachedReadTokens": 900, "outputTokens": 20, "totalTokens": 1_020 }), 1_000),
        ] {
            let (tx, _rx) = mpsc::channel(8);
            let mut acp = agent(bash(), &["-c", "cat"], None, &tx);
            acp.count_usage(&usage);
            assert_eq!(acp.outcome.prompt_tokens, read);
            assert_eq!(acp.outcome.cached_tokens, usage["cachedReadTokens"]);
            assert_eq!(acp.outcome.completion_tokens, usage["outputTokens"]);
            assert!(acp.outcome.cached_tokens + acp.outcome.cache_write_tokens <= acp.outcome.prompt_tokens);
        }
    }

    #[tokio::test]
    async fn an_agent_that_tells_its_total_is_not_counted_twice() {
        let (tx, _rx) = mpsc::channel(8);
        let mut acp = agent(bash(), &["-c", "cat"], None, &tx);
        acp.counted_before = Some(Value::Null);
        // What Copilot 1.0.129 answered to two messages. A command in between uses nothing and can say nothing.
        acp.count_usage(&json!({ "inputTokens": 16_215, "outputTokens": 5, "totalTokens": 16_220, "cachedReadTokens": 13_824 }));
        acp.count_usage(&Value::Null);
        acp.count_usage(&json!({ "inputTokens": 32_564, "outputTokens": 10, "totalTokens": 32_574, "cachedReadTokens": 29_696 }));
        assert_eq!((acp.outcome.prompt_tokens, acp.outcome.completion_tokens, acp.outcome.cached_tokens), (32_564, 10, 29_696));
    }

    /// Answers as Muse Code 1.5.5 does: the launch returns at once, the workflow is a step of its own that
    /// stays open, and Muse may speak while it runs. When it ends Muse reads the result and then speaks,
    /// with pauses, and never says that it has finished.
    const LEAVES_SWARM: &str = r#"ok() { echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
tool() { echo "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s1\",\"update\":$1}}"; }
say() { tool "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}"; }
step() { tool "{\"sessionUpdate\":\"$1\",\"toolCallId\":\"$2\",\"title\":\"$3\",\"status\":\"$4\"}"; }
after() { until [ -e "$1" ]; do sleep 0.05; done; }
trap 'kill $(cat child.pid) >/dev/null 2>&1' EXIT
while read -r line; do
    echo "$line" >> heard
    id=${line#*\"id\":}; id=${id%%[,\}]*}
    case "$line" in
    *'"initialize"'*) ok '{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}}}';;
    *'"session/new"'*|*'"session/resume"'*|*'"session/load"'*) ok '{"sessionId":"s1"}';;
    *'"session/prompt"'*)
        case "$line" in
        *swarm*)
            (after finished; echo done > child.done) & echo $! > child.pid
            step tool_call w1 workflow in_progress
            tool '{"sessionUpdate":"tool_call_update","toolCallId":"w1","status":"completed","rawOutput":"{\\"status\\":\\"launched\\"}"}'
            step tool_call run1 'Workflow research' in_progress
            step tool_call a1 main/workflow-agent/1 in_progress
            say Started
            ok '{"stopReason":"end_turn"}'
            (
                after halfway; say Halfway
                after finished
                step tool_call_update a1 main/workflow-agent/1 in_progress
                step tool_call_update run1 'Workflow research' completed
                sleep 1; step tool_call r1 read_file in_progress
                sleep 1; step tool_call_update r1 read_file completed
                sleep 1; say 'The swarm'
                sleep 1; say ' finished'
            ) &
            ;;
        *) say Hello; ok '{"stopReason":"end_turn"}';;
        esac;;
    *) ok '{}';;
    esac
done
echo closed >> heard"#;

    fn muse_chat() -> crate::ToolContext {
        let mut ctx = turn(AutonomyPolicy::FullBypass, None).0;
        ctx.thread_id = Some("chat-swarm".into());
        ctx
    }

    #[cfg(unix)]
    fn child_alive(fake: &crate::cli_bridges::tests::Fake) -> bool {
        let pid = fake.saw("child.pid");
        let pid = pid.trim();
        !pid.is_empty() && std::process::Command::new("kill").args(["-0", pid]).status().is_ok_and(|s| s.success())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn muse_answers_while_its_swarm_runs_and_goes_on_when_it_ends() {
        let fake = crate::cli_bridges::tests::Fake::new(ProviderDriverKind::MuseCli, LEAVES_SWARM);
        let ask = |text: &str, session: Option<&str>| {
            let mut req = crate::cli_bridges::tests::request(text);
            req.cwd = fake.dir.display().to_string();
            req.resume_session_id = session.map(String::from);
            req
        };
        let mut news = crate::background_news();
        let mut goes_on = async || loop {
            if let (chat, crate::BackgroundNews::GoesOn { ended }) = news.recv().await.unwrap()
                && chat == "chat-swarm"
            {
                return ended;
            }
        };

        let first = fake.run(ask("run a swarm", None), Some(muse_chat())).await.0.unwrap();
        assert_eq!(first.assistant_text, "Started", "the answer stands before the swarm is done");
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert!(child_alive(&fake), "the swarm is still running after the reply");
        assert_eq!(crate::left_running("chat-swarm").iter().map(|task| task.what.as_str()).collect::<Vec<_>>(), ["research"]);

        let second = fake.run(ask("how is it going?", Some("s1")), Some(muse_chat())).await.0.unwrap();
        assert_eq!(second.assistant_text, "Hello", "a message reaches it meanwhile");
        assert!(child_alive(&fake), "a message does not end the swarm");
        assert_eq!(crate::left_running("chat-swarm").len(), 1);

        let by_itself = || {
            let mut req = ask("[what ended]", Some("s1"));
            req.goes_on = true;
            req
        };
        let wait = std::time::Duration::from_secs(20);
        std::fs::write(fake.dir.join("halfway"), "").unwrap();
        let ended = tokio::time::timeout(wait, goes_on()).await.expect("it speaks by itself");
        assert!(ended.is_empty(), "nothing has ended yet");
        let midway = fake.run(by_itself(), Some(muse_chat())).await.0.unwrap();
        assert_eq!(midway.assistant_text, "Halfway");
        assert!(child_alive(&fake), "words during a swarm do not end it");
        assert_eq!(crate::left_running("chat-swarm").len(), 1);

        std::fs::write(fake.dir.join("finished"), "").unwrap();
        let ended = tokio::time::timeout(wait, goes_on()).await.expect("it goes on by itself");
        assert_eq!(ended, ["research"]);
        let third = fake.run(by_itself(), Some(muse_chat())).await.0.unwrap();
        assert_eq!(third.assistant_text, "The swarm finished", "all of it, across the pauses");
        assert!(!fake.saw("heard").contains("what ended"), "nobody had to tell it");
        assert_eq!(fake.saw("args").matches("acp").count(), 1, "all of it was one process");
        assert!(!crate::has_background_work("chat-swarm"));

        // Without a kept process the child would already be gone. Stop still ends what is left.
        std::fs::remove_file(fake.dir.join("halfway")).ok();
        std::fs::remove_file(fake.dir.join("finished")).ok();
        std::fs::remove_file(fake.dir.join("child.done")).ok();
        fake.run(ask("run a swarm", Some("s1")), Some(muse_chat())).await.0.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(child_alive(&fake));
        crate::end_background_work("chat-swarm").await;
        let is_gone = async {
            while child_alive(&fake) {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(wait, is_gone).await.expect("stop ends the swarm");
        assert!(!crate::has_background_work("chat-swarm"));
    }

    #[tokio::test]
    async fn a_chat_that_starts_over_does_not_go_on_in_the_kept_session() {
        let fake = crate::cli_bridges::tests::Fake::new(ProviderDriverKind::MuseCli, LEAVES_SWARM);
        let ask = |text: &str, session: Option<&str>| {
            let mut req = crate::cli_bridges::tests::request(text);
            req.cwd = fake.dir.display().to_string();
            req.resume_session_id = session.map(String::from);
            req
        };
        let chat = || {
            let mut ctx = muse_chat();
            ctx.thread_id = Some("chat-over".into());
            ctx
        };
        fake.run(ask("run a swarm", None), Some(chat())).await.0.unwrap();
        assert!(crate::has_background_work("chat-over"));
        fake.run(ask("something else", None), Some(chat())).await.0.unwrap();
        assert_eq!(fake.saw("heard").matches("session/new").count(), 2, "{}", fake.saw("heard"));
        assert!(!crate::has_background_work("chat-over"));
    }
}
