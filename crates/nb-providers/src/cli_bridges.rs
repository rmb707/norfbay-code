use crate::away::{Away, claude_home};
use crate::claude_goal::{ClaudeGoal, Step};
use crate::claude_kept::{self, BackgroundTask, CompactTake, Kept, LONGEST_QUIET, Taken};
use crate::claude_waits;
use crate::cli_process::{CliProcess, command_for, explain_failure, guard, guard_git, hold};
use crate::codex_server::TooOld;
use crate::cursor_models::wire_id;
use crate::makers;
use crate::mcp_shared::{self, Sharing};
use crate::one_question::WANTED_A_TOOL;
use crate::outside_commands::{StepsAtWork, outside_copies_run};
use crate::own_tools;
use crate::permission::{self, ONLY_READS, Permission};
use crate::sandbox::SandboxPolicy;
use crate::shell_policy::{approval_reason, more_than_reads};
use crate::tools::{only_sent, resolve_path_to_change};
use crate::types::*;
use anyhow::{Context, Result, bail};
use nb_core::makers::glm_plan_problem;
use nb_core::prices::Tokens;
use nb_core::usage_log::{InputTokens, normalize_token_usage};
use nb_core::{AgentCli, ProviderDriverKind, ProviderInstanceConfig, TurnMode};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

/// What else is set for an official CLI on the user's own server: `{"env": {name: value or {"secret": where it is}}}`.
/// `None` for a secret that can't be read, such as while the keychain is locked.
fn listed_env(provider: &ProviderInstanceConfig) -> Vec<(String, Option<String>)> {
    let listed = provider.extra_body.as_ref().and_then(|extra| extra["env"].as_object());
    listed.into_iter().flatten().map(|(name, set)| (name.clone(), value_of(set))).collect()
}

fn value_of(set: &Value) -> Option<String> {
    match set["secret"].as_str() {
        Some(place) => nb_core::keychain::read(place.strip_prefix("keychain:")?, None).ok()?,
        None => set.as_str().map(String::from),
    }
}

pub(crate) fn escape_toml_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// NB Code's tools that ask or tell the user something, so nobody has to allow them first.
pub const TOOLS_THAT_ASK: [&str; 5] = ["nb_ask_user", "nb_tell", "nb_request_secret", "nb_notify", "computer_sign_in"];

/// This one changes files, and NB Code asks before each time itself: it knows whose work that is.
pub(crate) const ASKS_EACH_TIME: &str = "nb_merge_subagent";

/// Claude Code's tools in a chat that somebody other than the owner asked for.
const TOOLS_FROM_OUTSIDE: &str = "Bash,Edit,Glob,Grep,Read,Write,WebFetch,WebSearch";

/// NB Code's tools to lead other agents: threads, helpers, the board they share, and what each provider has left. No agent
/// program asks about these where `leads_or_is_led`. `nbd mcp-stdio` still does when one reaches a project where agents ask
/// less. A thread that is set to change nothing still can't use those that change something.
pub const ORCHESTRATION_TOOLS: [&str; 29] = [
    "nb_thread_create",
    "nb_thread_send",
    "nb_thread_wait",
    "nb_thread_read",
    "nb_thread_manage",
    "nb_thread_stop",
    "nb_thread_compare",
    "nb_threads_list",
    "nb_thread_tree",
    "nb_thread_broadcast",
    "nb_tell",
    "nb_spawn_subagent",
    "nb_wait_subagents",
    "nb_send_subagent",
    "nb_cancel_subagent",
    "nb_merge_subagent",
    "nb_list_subagents",
    "nb_read_subagent",
    "nb_models_list",
    "nb_usage",
    "nb_crew_list",
    "nb_status",
    "nb_projects_list",
    "nb_swarm_read",
    "nb_swarm_claim",
    "nb_swarm_note",
    "nb_swarm_review",
    "nb_swarm_announce",
    "nb_swarm_landed",
];

pub fn is_orchestration_tool(name: &str) -> bool {
    ORCHESTRATION_TOOLS.contains(&name)
}

/// NB Code's tools that an agent program doesn't have to ask for.
pub fn asks_by_itself(tool: &str) -> bool {
    tool == ASKS_EACH_TIME || TOOLS_THAT_ASK.contains(&tool)
}

/// Whether this agent works in a thread that leads others or that another one leads. The person set that up to run by
/// itself, so leading needs no yes there. Any other supervised chat asks as it does about everything.
pub(crate) fn leads_or_is_led(ctx: Option<&crate::ToolContext>) -> bool {
    let thread = ctx.and_then(|ctx| ctx.store.get_thread(ctx.thread_id.as_deref()?).ok()?);
    thread.is_some_and(|thread| thread.mode == TurnMode::Lead || thread.kind == nb_core::ThreadKind::Master || thread.led_by.is_some())
}

/// NB Code's tools that Claude Code doesn't have to ask for. It wants them named up front.
fn claude_allowed_tools(leads: bool) -> String {
    let leading = ORCHESTRATION_TOOLS.iter().filter(|_| leads);
    let tools: BTreeSet<&str> = TOOLS_THAT_ASK.iter().chain([&ASKS_EACH_TIME]).chain(leading).copied().collect();
    tools.into_iter().map(|tool| format!("mcp__nb-code__{tool}")).collect::<Vec<_>>().join(",")
}

/// The settings that hand Claude Code its servers. The ticket they need goes into its environment.
fn servers_for_claude(
    ctx: Option<&crate::ToolContext>,
    req: &ModelRequest,
    provider: &ProviderInstanceConfig,
    cmd: &mut Command,
) -> Option<PathBuf> {
    let Some(mut sharing) = Sharing::of(ctx, &req.cwd, &provider.id, caller(ctx, req.mode)) else { return own_tools::settings_file() };
    let settings = crate::mcp_of_claude::settings_file(&mut sharing, provider, &req.cwd)?;
    cmd.env(mcp_shared::TICKET, sharing.ticket());
    Some(settings)
}

/// Beside those that only read, what an agent may use in a thread that is set to change nothing.
pub const LOOKING_TOOLS: [&str; 3] = ["computer_open", "computer_close", "nb_post_media"];

/// Codex starts tools with a clean environment, so what NB Code's need is spelled out.
fn codex_nb_mcp_args(nbd_path: &str, daemon_url: &str, caller: &[(&str, String)], supervised: bool) -> Vec<String> {
    let mut settings = vec![
        format!("command=\"{}\"", escape_toml_string(nbd_path)),
        "args=[\"mcp-stdio\"]".into(),
        format!("env.NB_CODE_URL=\"{}\"", escape_toml_string(daemon_url)),
    ];
    settings.extend(caller.iter().map(|(name, id)| format!("env.{name}=\"{}\"", escape_toml_string(id))));
    // Some wait for other agents or for the user, far longer than Codex gives a tool by itself.
    settings.push(format!("tool_timeout_sec={NB_TOOL_SECONDS}"));
    if supervised {
        // `codex exec` can't ask, so it refuses every tool that may change something. NB Code's ask the user themselves.
        settings.extend(["default_tools_approval_mode=\"approve\"", "env.NB_CODE_ASK_AS=\"Codex\""].map(String::from));
    }
    settings.into_iter().flat_map(|s| ["-c".into(), format!("mcp_servers.nb_code.{s}")]).collect()
}

/// The same for Codex's app server.
pub(crate) fn codex_nb_mcp_server(caller: &[(&'static str, String)], sharing: Option<&Sharing>) -> Option<Value> {
    if let Some(sharing) = sharing {
        let headers = json!({ nb_core::access_key::HEADER: sharing.ticket() });
        return Some(json!({ "url": sharing.own_tools(), "http_headers": headers, "tool_timeout_sec": NB_TOOL_SECONDS }));
    }
    let (nbd, daemon_url) = own_tools::served_by()?;
    let env: Value = [("NB_CODE_URL", daemon_url)].into_iter().chain(caller.iter().cloned()).collect();
    Some(json!({ "command": nbd, "args": ["mcp-stdio"], "env": env, "tool_timeout_sec": NB_TOOL_SECONDS }))
}

/// How long one of NB Code's tools may take. Some wait for other agents or the user, who may be away for a while.
pub(crate) const NB_TOOL_SECONDS: u64 = 3600;

/// The program with NB Code's tools and what it is started with, for the agents that NB Code runs itself.
#[allow(dead_code)]
pub(crate) fn nb_tools_program(ctx: &crate::ToolContext) -> Option<(String, Vec<(String, String)>)> {
    let (nbd, daemon_url) = own_tools::served_by()?;
    let caller = caller_in_sandbox(Some(ctx), ctx.turn_mode);
    // The program then asks the person itself.
    let asks = !ctx.live_autonomy_policy().allows_bypass() && !leads_or_is_led(Some(ctx));
    let asks = asks.then(|| ("NB_CODE_ASK_AS", "The agent".to_string()));
    let env = [("NB_CODE_URL", daemon_url)].into_iter().chain(caller).chain(asks);
    Some((nbd, env.map(|(name, value)| (name.to_string(), value)).collect()))
}

/// Tells NB Code's own tools which chat or helper uses them, so what they start belongs to it, and whether they may
/// change anything.
pub(crate) fn caller(ctx: Option<&crate::ToolContext>, mode: TurnMode) -> Vec<(&'static str, String)> {
    let only_reads = mode.only_reads().then(|| ("NB_CODE_ONLY_READS", "1".into()));
    let only_looks = ctx.and_then(|c| c.seal.as_ref()).filter(|seal| seal.only_looks).map(|_| ("NB_CODE_ONLY_LOOKS", "1".into()));
    let from_outside = ctx.filter(|c| c.is_from_outside()).map(|_| ("NB_CODE_FROM_OUTSIDE", "1".into()));
    // For an agent whose own settings name NB Code's tools: it starts them itself, whatever it gets from here.
    let only_answers = (ctx.is_none() && mode.only_reads()).then(|| ("NB_CODE_ONLY_ANSWERS", "1".into()));
    let thread = ctx.and_then(|c| c.thread_id.clone()).map(|id| ("NB_CODE_THREAD_ID", id));
    let lane = ctx.and_then(|c| c.lane_id.clone()).map(|id| ("NB_CODE_LANE_ID", id));
    // Which of the tools to list. Some agents start them with a clean environment.
    let toolsets = std::env::var("NB_MCP_TOOLSETS").ok().map(|names| ("NB_MCP_TOOLSETS", names));
    // Where their key is, when they are in no sandbox.
    let home = ("NB_CODE_HOME", nb_core::nb_home_dir().display().to_string());
    thread
        .into_iter()
        .chain(lane)
        .chain(only_reads)
        .chain(only_looks)
        .chain(only_answers)
        .chain(from_outside)
        .chain(toolsets)
        .chain([home])
        .collect()
}

/// The same for an agent that runs in the sandbox as a whole, whose tools can't read the key.
pub(crate) fn caller_in_sandbox(ctx: Option<&crate::ToolContext>, mode: TurnMode) -> Vec<(&'static str, String)> {
    let mut caller = caller(ctx, mode);
    if let Some(sandbox) = ctx.map(|c| c.live_sandbox_mode()).filter(|sandbox| sandbox.is_active()) {
        let about = [&caller[..], &[(crate::tools_ticket::SANDBOX, sandbox.to_string())]].concat();
        caller.push((crate::tools_ticket::VARIABLE, crate::tools_ticket::write(&about)));
    }
    caller
}

/// Cursor has no option for one more MCP server, but a plugin brings its own. Cursor starts the servers of a plugin
/// without its own environment and fills in `${env:NAME}`, so the file names what this caller has and holds no ids.
/// There is one folder for each set of names.
fn write_cursor_plugin(root: &Path, nbd_path: &str, daemon_url: &str, caller: &[(&str, String)]) -> Option<PathBuf> {
    let names: Vec<&str> = caller.iter().map(|(name, _)| *name).collect();
    let kind: Vec<String> =
        names.iter().map(|name| name.trim_start_matches("NB_CODE_").trim_start_matches("NB_").to_ascii_lowercase()).collect();
    // Cursor names the server after the last folder.
    let folder = root.join(if kind.is_empty() { "plain".to_string() } else { kind.join("-") }).join("nb-code");
    let mut config = own_tools::settings(nbd_path, daemon_url);
    for name in names {
        config["mcpServers"]["nb-code"]["env"][name] = json!(format!("${{env:{name}}}"));
    }
    let manifest = json!({ "name": "nb-code", "version": env!("CARGO_PKG_VERSION"), "description": "NB Code's tools" });
    own_tools::keep(&folder.join(".cursor-plugin/plugin.json"), &manifest).ok()?;
    own_tools::keep(&folder.join("mcp.json"), &config).ok()?;
    Some(folder)
}

/// What Cursor is started with when it may do everything. `--approve-mcps` is for every server it knows, so only then.
/// The plugin needs it: without, Cursor lists its tools and refuses each call.
fn cursor_free_args(nb_plugin: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["--force".into(), "--approve-mcps".into()];
    if let Some(folder) = nb_plugin {
        args.extend(["--plugin-dir".into(), folder.into()]);
    }
    args
}

/// What a new session needs to know before the user's message: the instructions and the latest messages.
///
/// Empty when the agent resumes its own session, which already has both.
pub(crate) fn session_preface(req: &ModelRequest, resumed: bool) -> String {
    if resumed {
        return String::new();
    }
    let history = recent_messages(req);
    if history.is_empty() { req.system_prompt.trim().to_string() } else { format!("{}\n\n{history}", req.system_prompt) }
}

/// The latest messages before the user's newest one, for an agent that hasn't seen them.
pub(crate) fn recent_messages(req: &ModelRequest) -> String {
    let earlier = &req.messages[..req.messages.len().saturating_sub(1)];
    let mut budget = 18_000usize;
    let mut kept: Vec<String> = Vec::new();
    // Newest first, so the budget runs out on the oldest messages.
    for message in earlier.iter().rev().take(14) {
        let clip: String = message.content.chars().take(budget.min(1600)).collect();
        if clip.trim().is_empty() {
            continue;
        }
        budget -= clip.chars().count();
        kept.push(format!("[{}]: {clip}\n\n", message.role));
    }
    if kept.is_empty() {
        return String::new();
    }
    kept.reverse();
    format!("## Recent Thread History (Continuity Handoff)\n{}", kept.concat())
}

pub(crate) fn last_user_message(req: &ModelRequest) -> &str {
    req.messages.iter().rev().find(|m| m.role == "user").map_or("", |m| m.content.as_str())
}

pub(crate) fn combined_prompt(req: &ModelRequest, resumed: bool) -> String {
    let preface = session_preface(req, resumed);
    let message = last_user_message(req);
    if preface.is_empty() { message.to_string() } else { format!("{preface}\n\n---\nUser request:\n{message}") }
}

/// The agent no longer has the session it was asked to resume.
#[derive(Debug)]
struct SessionGone;

impl std::fmt::Display for SessionGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the earlier session is gone")
    }
}

impl std::error::Error for SessionGone {}

/// Whether a program can be given this as the name of a session, without taking it for an option or a place on the disk.
pub fn is_session_name(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphanumeric()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:#".contains(&b))
}

pub(crate) fn session_to_resume(req: &ModelRequest) -> Option<String> {
    req.resume_session_id.as_deref().map(str::trim).filter(|id| is_session_name(id)).map(String::from)
}

pub(crate) async fn say_session_gone(name: &str, tx: &mpsc::Sender<StreamEvent>) {
    let text = format!("{name} could not reopen its earlier session, so it starts again from the recent messages.\n\n");
    let _ = tx.send(StreamEvent::ReasoningDelta { text }).await;
}

/// Turns a failed run into an error for the user. `opened` says whether the agent got as far as opening its session.
pub(crate) async fn failure(
    cli: &AgentCli,
    code: &str,
    detail: &str,
    resuming: bool,
    opened: bool,
    tx: &mpsc::Sender<StreamEvent>,
) -> anyhow::Error {
    let (signed_out, message) = if makers::is_explained(detail) { (false, detail.into()) } else { explain_failure(cli, detail) };
    if resuming && !opened && !signed_out {
        return SessionGone.into();
    }
    let code = if signed_out { "auth_failed" } else { code };
    let _ = tx.send(StreamEvent::Error { code: code.into(), message: message.clone(), retryable: !signed_out }).await;
    anyhow::anyhow!(message)
}

pub(crate) fn text_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn count_of(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// Claude Code repeats what a server refused, and the limit of a GLM plan isn't one of Claude's.
pub(crate) fn of_its_server(provider: &ProviderInstanceConfig, detail: String) -> String {
    makers::used_up(&claude_address(provider).unwrap_or_default(), &provider.display_name, None, &detail).unwrap_or(detail)
}

/// The server Claude Code is sent to: a variable of its own goes before the address in the form.
pub fn claude_address(provider: &ProviderInstanceConfig) -> Option<String> {
    if provider.driver != ProviderDriverKind::ClaudeCli || !has_own_server(provider) {
        return None;
    }
    match provider.extra_body.as_ref().map(|extra| &extra["env"][CLAUDE_SERVER[0]]).filter(|set| !set.is_null()) {
        // One that can't be read is unknown, and not what the form says.
        Some(set) => value_of(set).map(|url| if url.trim().is_empty() { own_address(provider) } else { Some(url) })?,
        None => own_address(provider),
    }
}

/// Where a provider's requests really go, as far as NB Code or the agent's own settings say. Those settings are also there
/// without a home of its own. Empty when nobody names a server. It can ask the keychain, which takes a moment.
pub fn server_address(provider: &ProviderInstanceConfig) -> String {
    let address = match provider.driver {
        ProviderDriverKind::ClaudeCli => claude_address(provider).or_else(|| claude_settings_address(&claude_home(provider)?)),
        ProviderDriverKind::CodexCli => codex_address(provider).or_else(|| codex_settings_address(provider)),
        _ => own_address(provider),
    };
    address.unwrap_or_default()
}

/// Whether this provider sends an official CLI through the user's own server.
pub fn has_own_server(provider: &ProviderInstanceConfig) -> bool {
    provider.id.contains("-hub") || own_address(provider).is_some() || home_names_server(provider)
}

/// Whether the agent's settings in a home of its own send it to a server. Without that it is another account at the maker.
fn home_names_server(provider: &ProviderInstanceConfig) -> bool {
    let Some(home) = &provider.home_path else { return false };
    if provider.driver == ProviderDriverKind::CodexCli {
        return nb_core::leaving_t3::codex_server(Some(home)).is_some();
    }
    claude_settings_address(Path::new(home)).is_some()
}

fn claude_settings_address(home: &Path) -> Option<String> {
    let settings: Value = serde_json::from_slice(&std::fs::read(home.join("settings.json")).ok()?).ok()?;
    settings["env"][CLAUDE_SERVER[0]].as_str().map(String::from)
}

fn own_address(provider: &ProviderInstanceConfig) -> Option<String> {
    provider.base_url.as_deref().map(str::trim).filter(|url| !url.is_empty()).map(String::from)
}

/// The server Codex is sent to with options, because its own settings don't name it.
fn codex_address(provider: &ProviderInstanceConfig) -> Option<String> {
    if provider.driver != ProviderDriverKind::CodexCli {
        return None;
    }
    let named = nb_core::leaving_t3::codex_server(provider.home_path.as_deref()).is_some();
    let hub = || std::env::var("NB_CODEX_HUB_URL").ok().filter(|url| provider.id.contains("-hub") && !named && !url.trim().is_empty());
    let url = own_address(provider).or_else(hub)?;
    let url = url.trim_end_matches('/');
    // Codex adds only what comes after the version.
    let bare = url.split_once("://").is_some_and(|(_, rest)| !rest.contains('/'));
    Some(if bare { format!("{url}/v1") } else { url.into() })
}

/// The server that Codex's own settings name, when NB Code sends it to none. Those are also there without a home of its own.
fn codex_settings_address(provider: &ProviderInstanceConfig) -> Option<String> {
    if provider.driver != ProviderDriverKind::CodexCli || codex_address(provider).is_some() {
        return None;
    }
    nb_core::leaving_t3::codex_goes_to(&codex_home(provider)?)
}

/// An error when Codex's own settings send it to a GLM Coding Plan, which its maker doesn't allow.
pub(crate) fn check_codex_settings(provider: &ProviderInstanceConfig) -> Result<()> {
    match codex_settings_address(provider).and_then(|url| glm_plan_problem(&provider.driver, &url)) {
        Some(problem) => bail!(problem),
        None => Ok(()),
    }
}

/// The options that send Codex to the user's own server.
pub(crate) fn codex_server_args(provider: &ProviderInstanceConfig) -> Vec<String> {
    let Some(url) = codex_address(provider) else { return vec![] };
    let mut server =
        format!("name=\"{}\",base_url=\"{}\",wire_api=\"responses\"", escape_toml_string(&provider.display_name), escape_toml_string(&url));
    if provider.api_key_ref.is_some() {
        server.push_str(&format!(",env_key=\"{CODEX_KEY}\""));
    }
    ["-c".into(), format!("model_providers.nbcode={{{server}}}"), "-c".into(), "model_provider=\"nbcode\"".into()].into()
}

/// Where the user's own server is, and the key for it.
pub fn own_server(provider: &ProviderInstanceConfig) -> Result<(String, Option<String>)> {
    let env = own_server_env(provider)?;
    let find = |name: &str| env.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
    let (url, key) = if provider.driver == ProviderDriverKind::ClaudeCli {
        (find(CLAUDE_SERVER[0]), find(CLAUDE_SERVER[1]))
    } else {
        let named = nb_core::leaving_t3::codex_server(provider.home_path.as_deref());
        (codex_address(provider).or(named.map(|server| server.base_url)), find(&codex_key_name(provider)))
    };
    let url = url.with_context(|| format!("Add the address of your server for {} in Settings → Providers.", provider.display_name))?;
    Ok((url.trim().trim_end_matches('/').trim_end_matches("/v1").into(), key))
}

/// Runs an official CLI as the account this provider stands for: the maker's own, unless the user has a server.
pub(crate) fn set_account(provider: &ProviderInstanceConfig, cmd: &mut Command) -> Result<()> {
    let (home, own_server_only) = match provider.driver {
        ProviderDriverKind::ClaudeCli => ("CLAUDE_CONFIG_DIR", CLAUDE_SERVER),
        ProviderDriverKind::CodexCli => ("CODEX_HOME", CODEX_SERVER),
        _ => return Ok(()),
    };
    check_codex_settings(provider)?;
    if let Some(dir) = &provider.home_path {
        cmd.env(home, dir);
    }
    if has_own_server(provider) {
        cmd.envs(own_server_env(provider)?);
    } else {
        for name in own_server_only {
            cmd.env_remove(name);
        }
    }
    Ok(())
}

/// The address of the user's own server and the key for it, as each CLI reads them.
const CLAUDE_SERVER: [&str; 2] = ["ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN"];
const CODEX_SERVER: [&str; 2] = ["OPENAI_BASE_URL", CODEX_KEY];
const CODEX_KEY: &str = "NB_CODEX_SERVER_KEY";

/// The variable in which Codex looks for the key: its own settings can name another one.
fn codex_key_name(provider: &ProviderInstanceConfig) -> String {
    let named = || nb_core::leaving_t3::codex_server(provider.home_path.as_deref())?.key_name;
    if codex_address(provider).is_some() { None } else { named() }.unwrap_or_else(|| CODEX_KEY.into())
}

/// What sends an official CLI to the user's own server. An error when that isn't known: the CLI would otherwise go
/// to its maker, with whatever account is signed in there, while the conversation names the server.
pub(crate) fn own_server_env(provider: &ProviderInstanceConfig) -> Result<Vec<(String, String)>> {
    let key = provider.api_key_ref.as_ref().and_then(|_| crate::openai_compat::resolve_runtime_api_key(provider));
    own_server_env_from(provider, listed_env(provider), key, std::env::var("NB_CLAUDE_HUB_URL").ok())
}

fn own_server_env_from(
    provider: &ProviderInstanceConfig,
    listed: Vec<(String, Option<String>)>,
    saved_key: Option<String>,
    hub_address: Option<String>,
) -> Result<Vec<(String, String)>> {
    let claude = provider.driver == ProviderDriverKind::ClaudeCli;
    let codex_key = codex_key_name(provider);
    let [address, key] = if claude { CLAUDE_SERVER } else { [CODEX_SERVER[0], &codex_key] };
    if provider.api_key_ref.is_some() && saved_key.is_none() {
        bail!(
            "{} was not started, because the key for your server could not be read. Unlock the keychain or enter it again, then try again.",
            provider.display_name
        );
    }
    let mut env = Vec::new();
    for (name, value) in listed {
        match value {
            Some(value) => env.push((name, value)),
            None if name == address || (name == key && saved_key.is_none()) => bail!(
                "{} was not started, because {name} for your server could not be read. Unlock the keychain or enter it again, then try again.",
                provider.display_name
            ),
            None => {}
        }
    }
    if claude && !env.iter().any(|(name, value)| name == address && !value.trim().is_empty()) {
        // One with only a home of its own can also be a second account at the maker.
        let is_hub = provider.id.contains("-hub");
        let known = [provider.base_url.clone(), hub_address.filter(|_| is_hub)].into_iter().flatten().find(|url| !url.trim().is_empty());
        match known {
            Some(url) => env.push((address.into(), url.trim().trim_end_matches('/').trim_end_matches("/v1").into())),
            None if is_hub => bail!("Add the address of your server for {} in Settings → Providers.", provider.display_name),
            // The key is for the server, so it stays here.
            None => return Ok(env),
        }
    }
    if let Some(saved) = saved_key
        && !env.iter().any(|(name, _)| name == key)
    {
        env.push((key.into(), saved));
    }
    let goes_to = if claude {
        env.iter().find(|(name, _)| name == address).map(|(_, url)| url.clone())
    } else {
        let named = || Some(nb_core::leaving_t3::codex_server(provider.home_path.as_deref())?.base_url);
        codex_address(provider).or_else(named)
    };
    if let Some(problem) = goes_to.and_then(|url| glm_plan_problem(&provider.driver, &url)) {
        bail!(problem);
    }
    Ok(env)
}

pub(crate) fn may_write(req: &ModelRequest, ctx: Option<&crate::ToolContext>) -> bool {
    !req.mode.only_reads() && ctx.is_none_or(|c| c.capabilities.can_write_files)
}

/// Whether it changes nothing, but can build and try things in a copy that is thrown away.
pub(crate) fn looks_in_a_copy(req: &ModelRequest, ctx: Option<&crate::ToolContext>) -> bool {
    !req.mode.only_reads() && ctx.and_then(|c| c.seal.as_ref()).is_some_and(|seal| seal.only_looks && !seal.open.is_empty())
}

/// Drives Claude Code (`claude --print`) with the user's own login, or the server set up for this provider.
pub async fn run_claude_cli_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<crate::ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    // Each of these is large, and one turn holds only one of them.
    if let Some(done) = Box::pin(crate::claude_shared::run(provider, &req, tool_ctx.as_ref(), &tx)).await? {
        return Ok(done);
    }
    let _room = crate::room_for_own_program(req.lane_id.as_deref()).await;
    let session = session_to_resume(&req);
    if session.as_deref().is_some_and(crate::claude_shared::is_shared) {
        say_session_gone("Claude Code", &tx).await;
    } else if let Some(session) = session {
        match Box::pin(run_claude_cli_once(provider, &req, Some(&session), tool_ctx.as_ref(), None, &tx)).await {
            Err(error) if error.is::<SessionGone>() => say_session_gone("Claude Code", &tx).await,
            done => return done,
        }
    }
    Box::pin(run_claude_cli_once(provider, &req, None, tool_ctx.as_ref(), None, &tx)).await
}

/// Returned by `compact_claude_session` when the kept Claude process began speaking on its own
/// before reading `/compact`; the process is handed back as `GoesOn` so no text is lost.
#[derive(Debug)]
pub struct KeptWentOn;

impl std::fmt::Display for KeptWentOn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the agent started a reply before compacting")
    }
}

impl std::error::Error for KeptWentOn {}

/// Lets Claude Code sum up the older part of its own session, which keeps more than a summary from outside would. The
/// outcome's context is what is left of it. `None` when it has no such session. When a Claude process is already kept
/// alive for `thread_id` (running background commands), `/compact` is sent to that same process so the commands survive.
pub async fn compact_claude_session(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    thread_id: &str,
    sandbox: SandboxPolicy,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<Option<TurnOutcome>> {
    let Some(session) = session_to_resume(req) else { return Ok(None) };
    const TIMEOUT: Duration = Duration::from_secs(600);
    if !thread_id.is_empty()
        && let Some(outcome) = compact_kept_claude_session(provider, req, thread_id, &session, TIMEOUT, tx).await?
    {
        return Ok(Some(outcome));
    }
    let message = ChatMessage { role: "user".into(), content: "/compact".into(), reasoning: None, tool_calls: None, tool_call_id: None };
    let req = ModelRequest { messages: vec![message], ..req.clone() };
    let done = tokio::time::timeout(TIMEOUT, run_claude_cli_once(provider, &req, Some(&session), None, Some(sandbox), tx))
        .await
        .context("Claude Code took too long")?;
    match done {
        Err(error) if error.is::<SessionGone>() => Ok(None),
        done => {
            let outcome = done?;
            anyhow::ensure!(outcome.summed_up, "Claude Code did not sum up its session");
            Ok(Some(outcome))
        }
    }
}

/// Sends `/compact` to the already-running kept Claude Code process for `thread_id`, reads until
/// compaction finishes, and always returns the process to `claude_kept` with its background tasks
/// intact (unless this future is aborted by Stop). Returns `Ok(None)` when no kept process exists.
async fn compact_kept_claude_session(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    thread_id: &str,
    session: &str,
    timeout: Duration,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<Option<TurnOutcome>> {
    let mut guard = match claude_kept::take_for_compact(thread_id, session).await {
        CompactTake::None => return Ok(None),
        CompactTake::Unsafe(reason) => bail!("{reason}"),
        CompactTake::Taken(guard) => guard,
    };
    let started = Instant::now();
    let own_server = has_own_server(provider);
    let _ = tx
        .send(StreamEvent::Meta {
            provider_id: provider.id.clone(),
            model: req.model.clone(),
            node: Some("claude-code".into()),
            endpoint: (!own_server).then(|| "api.anthropic.com".into()),
        })
        .await;
    let compact_uuid = uuid::Uuid::new_v4().to_string();
    let line = match claude_message(String::new(), "/compact".into(), false).await {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(mut val) => {
                val["uuid"] = json!(compact_uuid);
                format!("{val}\n")
            }
            Err(e) => {
                guard.put_back(session, None);
                return Err(e.into());
            }
        },
        Err(e) => {
            guard.put_back(session, None);
            return Err(e);
        }
    };
    guard.kept_mut().cli.send(line);

    let mut claude = ClaudeStream { opened: true, tasks: guard.kept_mut().tasks.clone(), ..Default::default() };
    let mut outcome = TurnOutcome { node: Some("claude-code".into()), provider_session_id: Some(session.into()), ..Default::default() };
    let deadline = tokio::time::Instant::now() + timeout;
    let mut replayed = false;
    let mut compacting = false;
    let mut timed_out = false;
    let mut read_err: Option<anyhow::Error> = None;

    loop {
        let next = tokio::select! {
            ev = guard.kept_mut().cli.next() => ev,
            () = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                break;
            }
        };
        let event = match next {
            Ok(Some(event)) => event,
            Ok(None) => break,
            Err(e) => {
                read_err = Some(e);
                break;
            }
        };
        claude_kept::heed_ended(&event, &mut guard.kept_mut().coming);
        if event["type"] == "control_request" {
            claude_kept::turn_down(&guard.kept_mut().cli, &event);
            continue;
        }
        if event["isReplay"] == true {
            if event["uuid"].as_str().is_none_or(|u| u == compact_uuid) {
                replayed = true;
            }
            continue;
        }
        if event["subtype"] == "background_tasks_changed" {
            let left = BackgroundTask::listed(&event);
            let over: Vec<String> = guard
                .kept_mut()
                .tasks
                .iter()
                .filter(|task| !left.iter().any(|other| other.id == task.id))
                .map(|task| task.what.clone())
                .collect();
            guard.kept_mut().ended.extend(over);
            guard.update_tasks(left);
        }
        if event["subtype"] == "compact_boundary" || (event["subtype"] == "status" && event["status"] == "compacting") {
            compacting = true;
        }
        // If Claude began an autonomous reply before reading `/compact`, hand the process right back
        // as `GoesOn` (and cancel the unread `/compact`) so none of its words are thrown away.
        if !replayed
            && !compacting
            && matches!(text_of(&event, "type"), "stream_event" | "assistant")
            && event["parent_tool_use_id"].is_null()
        {
            let cancel = json!({
                "type": "control_request",
                "request_id": format!("cancel-{compact_uuid}"),
                "request": { "subtype": "cancel_async_message", "message_uuid": compact_uuid },
            });
            guard.kept_mut().cli.send(format!("{cancel}\n"));
            guard.put_back_going_on(event);
            return Err(KeptWentOn.into());
        }
        claude.read(&event, &mut outcome, tx).await;
        if event["type"] == "result" && (replayed || outcome.summed_up || event["is_error"] == true) {
            break;
        }
    }

    // Always put the kept process back before returning errors so background commands never die to make room.
    guard.put_back(session, outcome.provider_session_id.as_deref());

    if let Some(err) = read_err {
        return Err(err);
    }
    if timed_out {
        bail!("Claude Code took too long");
    }
    if let Some(detail) = claude.failure {
        bail!("Claude Code could not compact: {detail}");
    }
    anyhow::ensure!(outcome.summed_up, "Claude Code did not sum up its session");
    outcome.done(claude.ended_by.as_deref().unwrap_or("stop"), started, tx).await;
    Ok(Some(outcome))
}

/// How Claude Code is started for one request, and what the reply needs to know about that.
pub(crate) struct ClaudeCommand {
    pub cmd: Command,
    gets_tools: bool,
    fast: bool,
    /// The project's settings that it doesn't follow.
    pub left_out: Vec<String>,
    pub limits_of: String,
    pub effort: Option<&'static str>,
}

/// `is_shared` is for a program that works for several helpers. It gets the same rights, and nothing that belongs to one of them.
pub(crate) async fn claude_command(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    resume_id: Option<&str>,
    ctx: Option<&crate::ToolContext>,
    program: &Path,
    is_shared: bool,
) -> Result<ClaudeCommand> {
    let own_server = has_own_server(provider);
    let away = ctx.and_then(|c| c.away.as_ref());
    let policy = ctx.map(|c| c.policy_for_agents()).unwrap_or_default();
    // A helper agent has nobody to ask, so edits in its own folder are allowed up front.
    let unattended = ctx.is_some_and(|c| c.ask_user.is_none());
    let from_outside = ctx.is_some_and(|c| c.is_from_outside());
    let plans = req.mode == TurnMode::Plan;
    let mode = if plans {
        "plan"
    } else if req.mode == TurnMode::Ask {
        "default"
    } else if policy.allows_bypass() {
        "bypassPermissions"
    } else if !from_outside && (policy.allows_mutating_shell() || unattended) {
        "acceptEdits"
    } else {
        "default"
    };
    let mut cmd = command_for(program);
    cmd.args(["--print", "--verbose", "--output-format", "stream-json"]);
    // Claude Code then puts its permission questions on stdout and waits for the answer on stdin.
    cmd.args(["--input-format", "stream-json", "--permission-prompt-tool", "stdio", "--permission-mode", mode]);
    if is_shared {
        cmd.arg("--forward-subagent-text");
    } else {
        cmd.args(["--include-partial-messages", "--replay-user-messages"]);
    }
    // In plan mode Claude Code keeps itself from editing anything but the plan.
    if !plans && !may_write(req, ctx) {
        cmd.args(["--disallowedTools", "Edit,MultiEdit,Write,NotebookEdit"]);
    }
    if from_outside {
        // Only NB Code's own servers and none of the person's settings: those can allow commands and bring other tools.
        cmd.args(["--tools", TOOLS_FROM_OUTSIDE, "--strict-mcp-config", "--setting-sources", ""]);
        cmd.env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
    }
    // NB Code's own tools act on this computer, so an agent on another one doesn't get them.
    let gets_tools = away.is_none() && (ctx.is_some() || resume_id.is_some());
    if ctx.is_none() && resume_id.is_none() {
        // A single question, often about text from strangers, such as a review. No tool can be talked into anything.
        cmd.args(["--tools", "", "--strict-mcp-config"]);
    } else if is_shared {
        // Whoever starts it names the servers.
        cmd.args(["--strict-mcp-config", "--allowedTools", &claude_allowed_tools(leads_or_is_led(ctx))]);
    } else if gets_tools && let Some(settings) = servers_for_claude(ctx, req, provider, &mut cmd) {
        cmd.arg("--mcp-config").arg(settings);
        cmd.args(["--allowedTools", &claude_allowed_tools(leads_or_is_led(ctx))]);
    }
    let mut model = nb_core::sanitize_model_id(&req.model);
    if !model.is_empty() {
        if let Some(window) = req.context_window_override {
            let base = model.strip_suffix("[1m]").unwrap_or(&model);
            model = if window >= 900_000 { format!("{base}[1m]") } else { base.to_string() };
        }
        cmd.args(["--model", &model]);
        // For a model that isn't Claude's it doesn't go by the ending alone.
        if model.ends_with("[1m]") && makers::glm_plan_host(provider).is_some() {
            cmd.env("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "1000000");
        }
    }
    let limits_of = format!("{} {} {program:?} {model} {:?}", provider.id, away.map_or("", |away| &away.name), req.context_window_override);
    let asked = req.effort.trim().to_lowercase();
    let effort = (!asked.is_empty()).then(|| {
        let effort = match asked.as_str() {
            "low" => "low",
            "medium" => "medium",
            "xhigh" | "ultra" => "xhigh",
            "max" | "persistent" => "max",
            _ => "high",
        };
        if !is_shared {
            cmd.args(["--effort", effort]);
        }
        effort
    });
    // Said either way, so that what `/fast` saved in a terminal doesn't decide what a message here costs.
    let fast = req.speed == "fast";
    let mut settings = json!({ "fastMode": fast });
    if asked == "ultra" {
        settings["ultracode"] = json!(true);
    }
    if let Some(window) = req.context_window_override {
        // Without this it sums up older messages long before a window of a million tokens is full.
        settings["autoCompactWindow"] = json!(window.clamp(100_000, 1_000_000));
    }
    if ctx.is_some_and(|c| c.is_confined()) {
        // macOS doesn't start a sandbox in a sandbox.
        settings["sandbox"] = json!({ "enabled": false });
    }
    if asks_for_each_command(ctx, &req.cwd) {
        // What the user allowed Claude Code for good was about their own files. This counts for more.
        let ask = [&COMMANDS_OF_CLAUDE[..], &EDITS_OF_CLAUDE, &["mcp__*"]].concat();
        settings["permissions"] = json!({ "ask": ask });
        // The user may have told it to run anything in its sandbox, where it could still change the copy.
        settings["sandbox"]["autoAllowBashIfSandboxed"] = json!(false);
        // The user's own hooks, plugins and MCP servers start in this folder, where `npx prettier` is a file of the stranger.
        settings["disableAllHooks"] = json!(true);
        settings["disableSkillShellExecution"] = json!(true);
        settings["enabledPlugins"] = no_plugins(provider);
        settings["disableClaudeAiConnectors"] = json!(true);
        cmd.arg("--strict-mcp-config");
    } else if from_outside {
        // It runs some commands without asking, because they only read. They read any file, though.
        settings["permissions"] = json!({ "ask": ["Bash"] });
    } else if ctx.is_some_and(|c| c.has_strangers_files()) {
        // Its commands do nothing to this computer, but services of the person can be connected there too.
        settings["permissions"] = json!({ "ask": ["mcp__*"] });
    }
    cmd.args(["--settings", &settings.to_string()]);
    let is_trusted = permission::trusts_project(ctx, &req.cwd).await;
    let left_out = if is_trusted { Vec::new() } else { permission::settings_left_out("claude-acp", Path::new(&req.cwd)).await };
    // In a stranger's copy they could still come in while it works.
    if !from_outside && (!left_out.is_empty() || asks_for_each_command(ctx, &req.cwd)) {
        // It leaves out CLAUDE.md too. There is no option for the other files alone.
        cmd.args(["--setting-sources", "user"]);
    }
    if away.is_none() {
        // The other computer has its own way to the models. The keys of this one are not even read for it.
        set_account(provider, &mut cmd)?;
    }
    if fast && (own_server || away.is_some()) {
        // Claude Code asks Anthropic whether the account has fast mode, which it can't do through another server.
        cmd.env("CLAUDE_CODE_SKIP_FAST_MODE_ORG_CHECK", "1");
    }
    // One that works for several is told with each call for whom.
    let names_one = |name: &str| [nb_core::started::THREAD, nb_core::started::LANE].contains(&name);
    cmd.envs(caller_in_sandbox(ctx, req.mode).into_iter().filter(|(name, _)| !is_shared || !names_one(name)));
    // Claude then says when it has nothing left to do, and when it goes on by itself.
    cmd.env("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1");
    Ok(ClaudeCommand { cmd, gets_tools, fast, left_out, limits_of, effort })
}

pub(crate) fn without_settings(left_out: &[String]) -> String {
    format!(
        "Claude Code runs without this project's own settings and notes, because {} can start programs. You can allow that under Changes.\n",
        left_out.join(", ")
    )
}

/// The command for a chat's Claude Code, and what a program has to have been started with to go on with the chat. The rights are
/// looked up now, and can be others than those that a reply began with.
async fn command_for_chat(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    resume_id: Option<&str>,
    ctx: Option<&crate::ToolContext>,
    program: &Path,
) -> Result<(ClaudeCommand, String)> {
    let mut claude = Box::pin(claude_command(provider, req, resume_id, ctx, program, false)).await?;
    claude.cmd.current_dir(&req.cwd);
    if let Some(away) = ctx.and_then(|c| c.away.as_ref()) {
        // One that was kept from before works on the computer it was started on.
        claude.cmd.env("NB_AWAY", &away.name);
    }
    let full_access = ctx.is_some_and(|c| c.has_full_access());
    let setup = format!("{} {full_access} {}", fingerprint(&claude.cmd), ctx.map(|c| c.sandbox_setup()).unwrap_or_default());
    Ok((claude, setup))
}

/// Starts it where the chat works, in the sandbox that holds now.
async fn start_for_chat(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    resume_id: Option<&str>,
    ctx: Option<&crate::ToolContext>,
    sandbox: Option<SandboxPolicy>,
    mut cmd: Command,
) -> Result<CliProcess> {
    if let Some(session) = resume_id {
        cmd.args(["--resume", session]);
    }
    if let Some(away) = ctx.and_then(|c| c.away.as_ref()) {
        return CliProcess::start(&mut away.run_there(&cmd, crate::away::claude_home(provider).as_deref()));
    }
    if let Some(policy) = sandbox {
        hold(policy, &mut cmd, provider)?;
    }
    guard(ctx, &mut cmd, &req.cwd, provider).await?;
    let cli = CliProcess::start_in_turn(&mut cmd).await?;
    if req.lane_id.is_some() {
        cli.goes_second();
    }
    Ok(cli)
}

async fn run_claude_cli_once(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    resume_id: Option<&str>,
    ctx: Option<&crate::ToolContext>,
    sandbox: Option<SandboxPolicy>,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let started = Instant::now();
    let own_server = has_own_server(provider);
    let _ = tx
        .send(StreamEvent::Meta {
            provider_id: provider.id.clone(),
            model: req.model.clone(),
            node: Some("claude-code".into()),
            endpoint: (!own_server).then(|| "api.anthropic.com".into()),
        })
        .await;
    let away = ctx.and_then(|c| c.away.as_ref());
    let program = Away::program_of(away, provider)?;

    let (command, mut setup) = command_for_chat(provider, req, resume_id, ctx, &program).await?;
    let ClaudeCommand { cmd, gets_tools, fast, left_out, limits_of, .. } = command;

    let chat = ctx.and_then(|c| c.thread_id.clone()).filter(|_| req.lane_id.is_none());
    let taken = match &chat {
        Some(chat) => claude_kept::take(chat, &format!("{setup} {}", resume_id.unwrap_or_default())).await,
        None => Taken::None,
    };
    let (kept, lost) = match taken {
        Taken::None => (None, Vec::new()),
        Taken::Kept(kept) => (Some(*kept), Vec::new()),
        Taken::Ended(tasks) => (None, tasks),
    };
    let message = last_user_message(req).to_string();
    let mut goal = ClaudeGoal::default();
    let home = crate::agent_home::in_use(provider, ctx).unwrap_or_default();
    // It goes on with what it left running, and nobody has said anything.
    let goes_on = req.goes_on && kept.is_some();
    // Claude repeats each message when it reads it. Until then one added mid-turn also stays in the inbox, so
    // it isn't lost when the turn is stopped.
    let (mut prompt_read, mut prompt_waits) = (goes_on, kept.is_some() && !goes_on);
    let opening = if goes_on {
        Vec::new()
    } else {
        goal.open(&home, req, resume_id, session_preface(req, resume_id.is_some()), message.clone(), only_sent(ctx)).await?
    };
    let mut claude = ClaudeStream { wants_fast: fast, wants_tools: gets_tools, limits: known_limits(&limits_of), ..Default::default() };
    let mut asks_for_limits = claude.limits.sums_up_at == 0;
    let mut held = None;
    let mut coming = StepsAtWork::new();
    let mut cli = match kept {
        Some(Kept { cli, tasks, began, coming: still, .. }) => {
            (claude.opened, claude.tasks, coming) = (true, tasks, still);
            held = began;
            cli
        }
        None => start_for_chat(provider, req, resume_id, ctx, sandbox, cmd).await?,
    };
    for line in opening {
        cli.send(line);
    }
    if let Some(inbox) = &req.steering_inbox {
        inbox.lock().expect("steering inbox lock").can_hand_back();
    }

    let mut outcome =
        TurnOutcome { node: Some("claude-code".into()), provider_session_id: resume_id.map(String::from), ..Default::default() };
    if !lost.is_empty() {
        let what: Vec<&str> = lost.iter().map(|task| task.what.as_str()).collect();
        let note = format!("Claude Code was started anew for the changed settings, which ended what still ran: {}\n", what.join("; "));
        outcome.think(&note, tx).await;
    }
    if !left_out.is_empty() {
        outcome.think(&without_settings(&left_out), tx).await;
    }
    let mut waiting_since: Option<Instant> = None;
    // The messages Claude has been given and has not read: our name for each, and its own.
    let mut given: VecDeque<(String, String)> = VecDeque::new();
    let mut asked_back: HashMap<String, (String, oneshot::Sender<bool>)> = HashMap::new();
    let mut allowed = AllowedForReply::default();
    let mut watch = claude_waits::Watch::of(ctx, req, &provider.id);
    // Goes with the next message.
    let mut preface = String::new();
    let inbox_notify = req.steering_inbox.as_ref().map(|box_| box_.lock().expect("steering inbox lock").notify_handle());
    loop {
        let listening = cli.is_listening();
        // What it left running would end with it, and a message that it was given would be lost.
        let is_free = claude.tasks.is_empty() && coming.is_empty() && given.is_empty() && listening;
        let rests_at = watch.as_ref().and_then(claude_waits::Watch::can_rest_at).filter(|_| is_free);
        let printed = if let Some(event) = held.take() {
            Some(Some(event))
        } else {
            tokio::select! {
                event = cli.next() => Some(event?),
                () = async {
                    if let Some(n) = &inbox_notify {
                        n.notified().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if listening && inbox_notify.is_some() => None,
                () = tokio::time::sleep(Duration::from_secs(2)), if listening && waiting_since.is_some() => None,
                () = async { tokio::time::sleep_until(rests_at.unwrap()).await }, if rests_at.is_some() => None,
                () = crate::away::is_gone(away) => return Err(crate::away::Lost(away.map(|away| away.label.clone()).unwrap_or_default()).into()),
            }
        };
        if let Some(Some(event)) = &printed {
            claude_kept::heed_ended(event, &mut coming);
            if let Some(watch) = &mut watch {
                watch.note(event);
            }
        }
        if printed.is_none()
            && rests_at.is_some_and(|at| at <= tokio::time::Instant::now())
            && let (Some(watch), Some(session)) = (&mut watch, outcome.provider_session_id.clone())
            && let Some(waits) = watch.take_over()
        {
            cli.stop().await;
            let added = async {
                while let Some(notify) = &inbox_notify
                    && req.steering_inbox.as_ref().is_none_or(|inbox| inbox.lock().expect("steering inbox lock").unread() == 0)
                {
                    notify.notified().await;
                }
                if inbox_notify.is_none() {
                    std::future::pending::<()>().await;
                }
            };
            let said = watch.wait(&waits, added).await;
            let result = json!({ "type": "tool_result", "tool_use_id": waits.id, "content": said.as_deref().unwrap_or("A new message came first.") });
            claude.read(&json!({ "type": "user", "message": { "content": [result] } }), &mut outcome, tx).await;
            claude.settled = outcome.tokens();
            let (again, its_setup) = command_for_chat(provider, req, Some(&session), ctx, &program).await?;
            cli = start_for_chat(provider, req, Some(&session), ctx, None, again.cmd).await?;
            setup = its_setup;
            match said {
                Some(said) => {
                    cli.send(claude_message(String::new(), claude_waits::goes_on(&said), only_sent(ctx)).await?);
                    continue;
                }
                None => preface = claude_waits::STILL_WORK.into(),
            }
        }
        let step = printed.as_ref().and_then(Option::as_ref).map_or(Step::Read, |event| goal.step(event));
        match step {
            Step::Read => {}
            Step::Skip => continue,
            Step::SendMessage => {
                cli.send(claude_message(String::new(), message.clone(), only_sent(ctx)).await?);
                continue;
            }
            Step::End => {
                cli.stop().await;
                outcome.goal = goal.outcome(&home, None);
                outcome.done("stop", started, tx).await;
                return Ok(outcome);
            }
        }
        match printed {
            None => {}
            Some(None) => break,
            Some(Some(event)) if event["type"] == "control_request" => {
                let request = &event["request"];
                if req.mode == TurnMode::Plan && request["tool_name"] == "ExitPlanMode" {
                    outcome.new_paragraph(tx).await;
                    outcome.say(text_of(&request["input"], "plan"), tx).await;
                    outcome.keep_reply();
                }
                let answer = answer_claude(request, req.mode, ctx, &mut allowed, &mut coming).await;
                let reply = json!({ "subtype": "success", "request_id": event["request_id"], "response": answer });
                cli.send(format!("{}\n", json!({ "type": "control_response", "response": reply })));
            }
            Some(Some(event)) if event["type"] == "control_response" => {
                let answer = &event["response"];
                if answer["request_id"] == LIMITS_ASKED {
                    claude.learn_limits(&answer["response"], &mut outcome, tx).await;
                    keep_limits(&limits_of, claude.limits);
                } else if let Some((id, tell)) = asked_back.remove(text_of(answer, "request_id")) {
                    let back = answer["response"]["cancelled"] == true;
                    if back {
                        given.retain(|(message, _)| *message != id);
                        if given.is_empty() {
                            claude.nothing_was_asked();
                        }
                        if let Some(inbox) = &req.steering_inbox {
                            inbox.lock().expect("steering inbox lock").done_with(&id);
                        }
                    }
                    let _ = tell.send(back);
                }
            }
            Some(Some(event)) if event["isReplay"] == true => {
                // What came right behind the prompt can be read together with it, and then only the last name is said.
                let named = match event["uuid"].as_str() {
                    Some(uuid) => given.iter().position(|(_, name)| name == uuid),
                    None => prompt_read.then_some(0),
                };
                if let Some((id, _)) = named.and_then(|at| given.remove(at)) {
                    if let Some(inbox) = &req.steering_inbox {
                        inbox.lock().expect("steering inbox lock").done_with(&id);
                    }
                    outcome.keep_reply();
                    let _ = tx.send(StreamEvent::SteerApplied { messages: 1 }).await;
                }
                (prompt_read, prompt_waits) = (true, false);
            }
            Some(Some(event)) => claude.read(&event, &mut outcome, tx).await,
        }
        if claude.gave_up {
            break;
        }
        if asks_for_limits && cli.is_listening() && outcome.context.is_some_and(|size| size.tokens >= WORTH_ASKING) {
            asks_for_limits = false;
            let ask = json!({ "type": "control_request", "request_id": LIMITS_ASKED, "request": { "subtype": "get_context_usage" } });
            cli.send(format!("{ask}\n"));
        }
        // What the user adds while Claude works, it reads between its steps.
        if cli.is_listening()
            && let Some(inbox) = &req.steering_inbox
        {
            let (added, wanted_back) = {
                let mut inbox = inbox.lock().expect("steering inbox lock");
                (inbox.give(), inbox.wanted_back())
            };
            for message in added {
                let name = uuid::Uuid::new_v4().to_string();
                let mut line: Value =
                    serde_json::from_str(&claude_message(std::mem::take(&mut preface), message.text, only_sent(ctx)).await?)?;
                line["uuid"] = json!(name);
                cli.send(format!("{line}\n"));
                if given.is_empty() {
                    claude.asked_more();
                }
                given.push_back((message.id, name));
            }
            // The message was taken back meanwhile.
            if !preface.is_empty() {
                cli.send(claude_message(String::new(), std::mem::take(&mut preface), only_sent(ctx)).await?);
            }
            for (id, tell) in wanted_back {
                // Without a name Claude has read it already. Dropping `tell` says so.
                let Some((_, name)) = given.iter().find(|(message, _)| *message == id) else { continue };
                let request = json!({ "subtype": "cancel_async_message", "message_uuid": name });
                cli.send(format!("{}\n", json!({ "type": "control_request", "request_id": name, "request": request })));
                asked_back.insert(name.clone(), (id, tell));
            }
        }
        if !claude.finished {
            // A subagent that still talks starts the wait again, but there is no second answer to wait for.
            waiting_since = None;
            claude.answered |= claude.said_nothing();
            claude.finished = claude.answered;
        }
        if !claude.finished {
            continue;
        }
        let quiet = waiting_since.get_or_insert_with(Instant::now).elapsed();
        if quiet > LONGEST_QUIET {
            cli.end_input();
        }
        let is_idle = claude.idle.unwrap_or(claude.tasks.is_empty() || quiet > SURELY_IDLE);
        if !is_idle || ((prompt_waits || !given.is_empty()) && quiet < SURELY_IDLE) {
            continue;
        }
        // On another computer everything it started ends with the connection, so the reply lasts until that is done.
        let can_wait = away.is_none() && !claude.tasks.iter().any(|task| task.helper);
        if claude.tasks.is_empty() {
            // It can go on with what has just ended, and would then not hear anything any more.
            if claude.ran_out.is_none_or(|at| at.elapsed() > SURELY_IDLE) {
                cli.end_input();
            }
        } else if let (Some(chat), Some(session), None, true) = (&chat, &outcome.provider_session_id, &req.goal, can_wait) {
            let setup = format!("{setup} {session}");
            claude_kept::keep(Kept { cli, tasks: claude.tasks, began: None, ended: Vec::new(), coming }, chat.clone(), setup);
            if let Some(detail) = claude.failure {
                let detail = of_its_server(provider, detail);
                let cli = provider.driver.cli().context("Claude Code has a command")?;
                return Err(failure(&cli, "claude_cli_failed", &detail, resume_id.is_some(), claude.opened, tx).await);
            }
            outcome.done(claude.ended_by.as_deref().unwrap_or("stop"), started, tx).await;
            return Ok(outcome);
        }
    }
    if let Some(away) = away.filter(|away| !away.is_container() && claude.failure.is_none() && !claude.answered)
        && cli.code().await == Some(crate::away::NOT_REACHED)
    {
        return Err(crate::away::Lost(away.label.clone()).into());
    }
    let (ok, notes) = cli.finish().await;
    if claude.failure.is_none() && !claude.answered {
        claude.failure = Some(if ok && notes.trim().is_empty() { "it ended before its answer was done".into() } else { notes });
    }
    if let Some(detail) = claude.failure {
        let detail = of_its_server(provider, detail);
        let opened = claude.opened;
        let cli = provider.driver.cli().context("Claude Code has a command")?;
        return Err(failure(&cli, "claude_cli_failed", &detail, resume_id.is_some(), opened, tx).await);
    }
    outcome.goal = goal.outcome(&home, outcome.provider_session_id.as_deref());
    outcome.done(claude.ended_by.as_deref().unwrap_or("stop"), started, tx).await;
    Ok(outcome)
}

const LIMITS_ASKED: &str = "nb-context-limits";
/// A chat shorter than this is far from any limit. The instructions of Claude Code alone are longer.
const WORTH_ASKING: i64 = 10_000;

/// What Claude Code said about a model's window, by account, program, model and chosen window. Working it out takes it
/// a moment, and it is the same in every chat.
static LIMITS: LazyLock<Mutex<HashMap<String, (Instant, ContextSize)>>> = LazyLock::new(Mutex::default);

pub(crate) fn known_limits(of: &str) -> ContextSize {
    let known = LIMITS.lock().expect("limits lock");
    known.get(of).filter(|(asked, _)| asked.elapsed() < Duration::from_secs(6 * 3600)).map(|(_, limits)| *limits).unwrap_or_default()
}

fn keep_limits(of: &str, limits: ContextSize) {
    if limits.window > 0 {
        LIMITS.lock().expect("limits lock").insert(of.into(), (Instant::now(), limits));
    }
}

/// How often to look for something the user added.
pub(crate) const STEER_CHECK: Duration = Duration::from_millis(150);

/// By then Claude has done what it was going to do without being asked, also on a busy computer.
const SURELY_IDLE: Duration = Duration::from_secs(10);

/// What a tool is started with, without saying it: the key for the user's server is part of it.
pub(crate) fn fingerprint(cmd: &Command) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let (cmd, mut hash) = (cmd.as_std(), DefaultHasher::new());
    (cmd.get_program(), cmd.get_current_dir()).hash(&mut hash);
    cmd.get_args().for_each(|arg| arg.hash(&mut hash));
    cmd.get_envs().for_each(|env| env.hash(&mut hash));
    format!("{:016x}", hash.finish())
}

/// The line that gives Claude Code a message.
pub(crate) async fn claude_message(preface: String, message: String, only_sent: bool) -> Result<String> {
    let content = tokio::task::spawn_blocking(move || claude_content(&preface, &message, only_sent)).await?;
    Ok(format!("{}\n", json!({ "type": "user", "message": { "role": "user", "content": content } })))
}

/// The user's message with its pictures and PDFs attached.
pub(crate) fn claude_content(preface: &str, message: &str, only_sent: bool) -> Value {
    let content = crate::multimodal::build_anthropic_user_content(message, &mut crate::multimodal::Room::new(only_sent));
    if preface.is_empty() {
        return content;
    }
    let mut blocks = vec![json!({ "type": "text", "text": format!("{preface}\n\n---\nUser request:") })];
    match content {
        Value::Array(more) => blocks.extend(more),
        text => blocks.push(json!({ "type": "text", "text": text })),
    }
    Value::Array(blocks)
}

/// What the person allowed for the rest of a reply, in the rules Claude Code suggests for it. Claude Code doesn't get
/// them, because it would go by them for as long as it runs, and that can be longer than the reply.
#[derive(Default)]
pub(crate) struct AllowedForReply(Vec<Value>);

impl AllowedForReply {
    /// The rules one call falls under. Without any it is only like itself, and so is one that Claude Code asks about
    /// whatever was allowed before: for its safety, or because the person's own settings say so. Of a command with
    /// parts it doesn't say which of them those are.
    fn rules(request: &Value) -> Vec<Value> {
        let itself = vec![json!([request["tool_name"], request["input"]])];
        let is_asked_anyway = request.get("classifier_approvable").is_some_and(|it| !it.is_null())
            || request["suppress_always_allow_rule"] == true
            || request["hook_asked"] == true
            || matches!(text_of(request, "decision_reason_type"), "safetyCheck" | "rule" | "hook" | "subcommandResults");
        let rules = |suggestion: &Value| match suggestion["rules"].as_array() {
            Some(rules) => rules.iter().map(|rule| json!([suggestion["type"], suggestion["behavior"], rule])).collect(),
            None => vec![json!([suggestion["type"], suggestion["mode"], suggestion["directories"]])],
        };
        let suggested: Vec<Value> = request["permission_suggestions"].as_array().into_iter().flatten().flat_map(rules).collect();
        // Of a command with many parts it doesn't name them all.
        if is_asked_anyway || suggested.is_empty() || suggested.len() >= 5 { itself } else { suggested }
    }

    fn covers(&self, request: &Value) -> bool {
        Self::rules(request).iter().all(|rule| self.0.contains(rule))
    }
}

/// Turns off each plugin the user has. Claude Code has no option for all of them.
fn no_plugins(provider: &ProviderInstanceConfig) -> Value {
    let file = crate::away::claude_home(provider).unwrap_or_default().join("settings.json");
    let settings: Value = std::fs::read(file).ok().and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default();
    settings["enabledPlugins"].as_object().into_iter().flatten().map(|(name, _)| (name.clone(), json!(false))).collect()
}

/// The tools of Claude Code that run commands. Whose a tool is and what it does is told by its name alone.
pub(crate) const COMMANDS_OF_CLAUDE: [&str; 3] = ["Bash", "PowerShell", "Monitor"];
/// Those that change a file, which can be anywhere.
pub(crate) const EDITS_OF_CLAUDE: [&str; 3] = ["Edit", "Write", "NotebookEdit"];

/// Whether an agent has to put every command to NB Code, because someone who can't write to the project wrote the files. What it
/// runs on another computer is no danger to this one.
pub(crate) fn asks_for_each_command(ctx: Option<&crate::ToolContext>, folder: &str) -> bool {
    // Without a context it is no chat, such as when a session is summed up. Its files are still theirs.
    ctx.is_none_or(|c| c.away.is_none()) && nb_core::outside::is_strangers(Path::new(folder))
}

/// Tools of Claude Code that change nothing. A helper that it starts asks for each of its own tools as well.
const CLAUDE_ONLY_READS: &[&str] = &[
    "Read",
    "Glob",
    "Grep",
    "LS",
    "NotebookRead",
    "WebFetch",
    "WebSearch",
    "ToolSearch",
    "TodoWrite",
    "TaskCreate",
    "TaskGet",
    "TaskList",
    "TaskUpdate",
    "TaskOutput",
    "TaskStop",
    "BashOutput",
    "KillShell",
    "Task",
    "Agent",
    "EnterPlanMode",
    "ListMcpResourcesTool",
    "ReadMcpResourceTool",
];

/// Answers what Claude Code asks its host: permission to use a tool, or its own questions for the user.
pub(crate) async fn answer_claude(
    request: &Value,
    mode: TurnMode,
    ctx: Option<&crate::ToolContext>,
    allowed: &mut AllowedForReply,
    coming: &mut StepsAtWork,
) -> Value {
    let answer = decide_for_claude(request, mode, ctx, allowed).await;
    if let (Some(command), Some(ctx)) = (request["input"]["command"].as_str(), ctx)
        && answer["behavior"] == "allow"
    {
        // What a monitor runs goes on after this step.
        let line = if text_of(request, "tool_name") == "Monitor" { &format!("{command} &") } else { command };
        coming.insert(text_of(request, "tool_use_id").into(), permission::heed_command(Some(ctx), line, &ctx.workspace_root));
    }
    answer
}

async fn decide_for_claude(request: &Value, mode: TurnMode, ctx: Option<&crate::ToolContext>, allowed: &mut AllowedForReply) -> Value {
    let input = &request["input"];
    let tool = text_of(request, "tool_name");
    if tool == "AskUserQuestion" {
        return answer_questions(input, ctx).await;
    }
    let folder = ctx.map_or(Path::new("/"), |ctx| ctx.workspace_root.as_path());
    let yes = json!({ "behavior": "allow", "updatedInput": input });
    let from_outside = ctx.is_some_and(|ctx| ctx.is_from_outside());
    // It asks for these only outside its folder.
    if from_outside && matches!(tool, "Read" | "Glob" | "Grep") {
        return json!({ "behavior": "deny", "message": "Somebody else asked for this work, so you only read in your copy of the project." });
    }
    // Any other tool can take an argument of this name, such as one of a connected service.
    let command = input["command"].as_str().filter(|_| COMMANDS_OF_CLAUDE.contains(&tool));
    // Work that others asked for has its own question for every command, and a yes to that is none to a stranger's files.
    if let Some(command) = command.filter(|_| !from_outside)
        && ctx.is_some_and(|ctx| ctx.away.is_none())
    {
        // What it starts to go on beside the rest is like a line that ends this way.
        let is_beside = tool == "Monitor" || input["run_in_background"] == true;
        let line = if is_beside { format!("{command} &") } else { command.to_string() };
        let copies = outside_copies_run(&line, folder);
        if !copies.is_empty() {
            let answer = match mode.only_reads() {
                true => Permission::Denied(permission::only_reads_copies(&copies)),
                false => permission::ask_about_copies(ctx, "Claude Code", &describe_claude_tool("Bash", input), &line, &copies).await,
            };
            return match answer {
                Permission::Denied(message) => json!({ "behavior": "deny", "message": message }),
                _ => yes,
            };
        }
        // There it asks for commands it otherwise just runs.
        let may_change = ctx.is_some_and(|c| c.ask_user.is_none() || c.live_autonomy_policy().allows_mutating_shell());
        if !mode.only_reads()
            && !from_outside
            && nb_core::outside::is_strangers(folder)
            && approval_reason(command, folder, may_change).is_none()
        {
            return yes;
        }
    }
    let edited = input["file_path"].as_str().or(input["notebook_path"].as_str()).filter(|_| EDITS_OF_CLAUDE.contains(&tool));
    if let (Some(ctx), Some(file)) = (ctx.filter(|ctx| ctx.is_in_strangers_copy()), edited)
        && !mode.only_reads()
        && !from_outside
    {
        match resolve_path_to_change(folder, file) {
            // It asks for these only there.
            Ok(_) if ctx.live_autonomy_policy().allows_mutating_shell() => return yes,
            Err(why) if ctx.live_sandbox_mode().is_active() => {
                let message = format!("This chat runs in the sandbox, so only files in the copy can be changed. {why}");
                return json!({ "behavior": "deny", "message": message });
            }
            _ => {}
        }
    }
    if let Some(ctx) = ctx.filter(|ctx| ctx.has_strangers_files())
        && let Some(name) = tool.strip_prefix("mcp__")
    {
        // NB Code's own hold themselves to what this chat may do. One of that name on another computer doesn't.
        let own = name.strip_prefix("nb-code__").filter(|_| ctx.away.is_none());
        if own.is_some_and(|own| asks_by_itself(own) || ctx.live_autonomy_policy().allows_bypass()) {
            return yes;
        }
        if own.is_none() {
            return match permission::ask_to_reach_out(ctx, "Claude Code", &name.replace("__", " → "), input, None).await {
                Permission::Denied(message) => json!({ "behavior": "deny", "message": message }),
                _ => yes,
            };
        }
    }
    if mode.only_reads() {
        let refusal = match tool {
            "ExitPlanMode" => {
                Some("The person has your plan in front of them and decides when to start. End your reply now, without repeating the plan.")
            }
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => Some(ONLY_READS),
            _ if COMMANDS_OF_CLAUDE.contains(&tool) => match more_than_reads(text_of(input, "command"), folder) {
                Some(_) => Some(ONLY_READS),
                None if from_outside => None,
                None => return yes,
            },
            _ => None,
        };
        if let Some(message) = refusal {
            return json!({ "behavior": "deny", "message": message });
        }
    }
    // Nobody but the person can say whether any other tool changes something. NB Code's own hold themselves to the mode.
    let unknown = mode.only_reads() && !tool.starts_with("mcp__nb-code__") && !CLAUDE_ONLY_READS.contains(&tool);
    if allowed.covers(request) {
        return yes;
    }
    let wish = describe_claude_tool(tool, input);
    let answer = if unknown {
        permission::ask_person(ctx, "Claude Code", &wish).await
    } else {
        permission::ask(ctx, "Claude Code", &wish, command).await
    };
    match answer {
        Permission::Once => yes,
        Permission::Reply => {
            allowed.0.extend(AllowedForReply::rules(request));
            yes
        }
        Permission::Denied(message) => json!({ "behavior": "deny", "message": message }),
    }
}

async fn answer_questions(input: &Value, ctx: Option<&crate::ToolContext>) -> Value {
    let deny = |message: String| json!({ "behavior": "deny", "message": message });
    let Some(ask_user) = ctx.and_then(|c| c.ask_user.as_ref()) else {
        return deny("Nobody is here to answer. Choose the most sensible option and say so in your reply.".into());
    };
    let mut answers = serde_json::Map::new();
    for question in input["questions"].as_array().into_iter().flatten() {
        let text = text_of(question, "question");
        let options = question["options"].as_array().into_iter().flatten().map(|o| text_of(o, "label").to_string());
        match ask_user(text.to_string(), options.collect(), None).await {
            Ok(answer) => answers.insert(text.to_string(), answer.into()),
            Err(error) => return deny(format!("The user did not answer: {error}")),
        };
    }
    let mut answered = input.clone();
    answered["answers"] = Value::Object(answers);
    json!({ "behavior": "allow", "updatedInput": answered })
}

fn describe_claude_tool(tool: &str, input: &Value) -> String {
    let edits = || -> String {
        let one = std::slice::from_ref(input);
        let edits = input["edits"].as_array().map_or(one, Vec::as_slice).iter();
        let edits = edits.map(|edit| {
            let everywhere = if edit["replace_all"] == true { "Everywhere in the file:\n" } else { "" };
            format!("{everywhere}{}", permission::change(text_of(edit, "old_string"), text_of(edit, "new_string")))
        });
        edits.collect::<Vec<_>>().join("\n")
    };
    match tool {
        "Bash" => format!("run this command:\n\n{}", permission::shortened(text_of(input, "command"))),
        "Edit" | "MultiEdit" => format!("change {}:\n\n{}", text_of(input, "file_path"), edits()),
        "Write" => format!("change {}:\n\n{}", text_of(input, "file_path"), permission::whole_file(text_of(input, "content"))),
        "NotebookEdit" => {
            format!("change {}:\n\n{}", text_of(input, "notebook_path"), permission::change("", text_of(input, "new_source")))
        }
        "WebFetch" => format!("open {}", permission::shortened(text_of(input, "url"))),
        "ExitPlanMode" => format!("start on this plan:\n\n{}", permission::shortened(text_of(input, "plan"))),
        _ => {
            let arguments = permission::shortened(&permission::describe_arguments(input));
            format!("use {}: {arguments}", tool.trim_start_matches("mcp__").replace("__", " → "))
        }
    }
}

/// Claude's `input_tokens` leaves out what was cached, unlike every other provider.
pub(crate) fn tokens_of_claude(usage: &Value) -> Tokens {
    let counted = Tokens {
        read: count_of(usage, "input_tokens"),
        cached: count_of(usage, "cache_read_input_tokens"),
        cache_writes: count_of(usage, "cache_creation_input_tokens"),
        written: count_of(usage, "output_tokens"),
    };
    normalize_token_usage(InputTokens::LeaveOutCached, counted)
}

/// Reads what Claude Code prints during one turn.
#[derive(Default)]
pub(crate) struct ClaudeStream {
    wants_fast: bool,
    /// Whether it should have NB Code's tools, until it said what it has.
    wants_tools: bool,
    /// The window's size, and at how much of it Claude Code sums up older messages.
    pub limits: ContextSize,
    model: String,
    /// The message that is arriving, and whether its text did so in pieces. It also comes as a whole afterwards.
    message: String,
    in_pieces: bool,
    new_block: bool,
    opened: bool,
    finished: bool,
    /// The same, whatever its subagents still say.
    answered: bool,
    /// What it left running can still wake it after its answer.
    tasks: Vec<BackgroundTask>,
    /// When the last of that ended, until its next answer.
    ran_out: Option<Instant>,
    /// Whether it has nothing to do. An older Claude Code doesn't say.
    idle: Option<bool>,
    idle_since: Option<Instant>,
    /// How it stood when the user added something, until it does anything.
    before: Option<Standing>,
    /// Set when waiting longer can't help.
    gave_up: bool,
    pub failure: Option<String>,
    /// Why its last answer ended. Its own commands and older versions don't say.
    ended_by: Option<String>,
    /// What its current model call used so far, and the turn's tokens when it last said the exact total.
    call: Value,
    settled: Tokens,
    /// The latest message of a subagent, which comes in several parts.
    helper_message: String,
}

/// Whether it is finished, has answered and is idle, and since when.
type Standing = (bool, bool, Option<bool>, Option<Instant>);

impl ClaudeStream {
    pub(crate) async fn read(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        outcome.in_session(text_of(event, "session_id"), tx).await;
        // A subagent's messages belong to its own conversation, which has its own context.
        let own = event["parent_tool_use_id"].is_null();
        if matches!(text_of(event, "type"), "stream_event" | "assistant" | "result") || event["subtype"] == "session_state_changed" {
            self.before = None;
        }
        if matches!(text_of(event, "type"), "stream_event" | "assistant") {
            self.finished = false;
            self.answered &= !own;
        }
        match text_of(event, "type") {
            "system" => match text_of(event, "subtype") {
                "init" => {
                    self.opened = true;
                    self.model = text_of(event, "model").to_string();
                    if let Some(servers) = event["mcp_servers"].as_array()
                        && std::mem::take(&mut self.wants_tools)
                    {
                        let own = servers.iter().find(|server| server["name"] == own_tools::NAME);
                        let status = own.map_or("not started", |own| text_of(own, "status"));
                        if !matches!(status, "connected" | "pending") {
                            outcome.think(&format!("\n\n{}\n\n", own_tools::missing("Claude Code", status)), tx).await;
                        }
                    }
                }
                "api_retry" => self.retrying(event, outcome, tx).await,
                "status" => self.sums_up(event, outcome, tx).await,
                "compact_boundary" => {
                    outcome.summed_up = true;
                    let left = count_of(&event["compact_metadata"], "post_tokens");
                    self.note_context(ContextSize { tokens: left, ..Default::default() }, outcome, tx).await;
                    outcome.think("\n\nClaude summed up the older messages to make room, and goes on.\n\n", tx).await;
                }
                "background_tasks_changed" => {
                    self.tasks = BackgroundTask::listed(event);
                    self.ran_out = self.tasks.is_empty().then(Instant::now);
                }
                "session_state_changed" => {
                    let is_idle = event["state"] == "idle";
                    (self.idle, self.idle_since) = (Some(is_idle), is_idle.then(Instant::now));
                }
                _ => {}
            },
            "stream_event" => self.partial(&event["event"], own, outcome, tx).await,
            "assistant" => {
                let message = &event["message"];
                let error = text_of(event, "error");
                if !error.is_empty() {
                    let said = message.pointer("/content/0/text").and_then(Value::as_str).unwrap_or("");
                    self.failure = Some(format!("{error}: {said}"));
                    return;
                }
                if own {
                    self.note_context(ContextSize::from_anthropic(&message["usage"]), outcome, tx).await;
                } else {
                    self.helper_used(message, tx).await;
                }
                for block in message["content"].as_array().into_iter().flatten() {
                    match text_of(block, "type") {
                        "tool_use" => {
                            let (name, input) = (text_of(block, "name"), &block["input"]);
                            if name == "TodoWrite" {
                                outcome.plan_changed(plan_from(&input["todos"]), tx).await;
                            }
                            let id = text_of(block, "id");
                            if own {
                                outcome.step_started(id, name, "", input, tx).await
                            } else {
                                outcome.tool_started(id, name, "", input, tx).await
                            }
                        }
                        "text" if own && !(self.in_pieces && self.message == text_of(message, "id")) => {
                            outcome.new_paragraph(tx).await;
                            outcome.say(text_of(block, "text"), tx).await;
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                for block in event["message"]["content"].as_array().into_iter().flatten() {
                    if text_of(block, "type") != "tool_result" {
                        continue;
                    }
                    let output = match &block["content"] {
                        Value::String(text) => text.clone(),
                        Value::Array(parts) => parts.iter().map(|part| text_of(part, "text")).collect::<Vec<_>>().join("\n"),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    };
                    let is_error = block["is_error"].as_bool().unwrap_or(false);
                    outcome.tool_finished(text_of(block, "tool_use_id"), output.trim(), is_error, tx).await;
                }
            }
            "result" => self.result(event, outcome, tx).await,
            _ => {}
        }
    }

    async fn note_context(&self, size: ContextSize, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        let window = if size.window > 0 { size.window } else { self.limits.window };
        outcome.note_context(ContextSize { window, sums_up_at: self.limits.sums_up_at, ..size }, tx).await;
    }

    async fn learn_limits(&mut self, told: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        self.limits.window = count_of(told, "rawMaxTokens");
        self.limits.sums_up_at = if told["isAutoCompactEnabled"] == true { count_of(told, "autoCompactThreshold") } else { 0 };
        if let Some(size) = outcome.context {
            self.note_context(size, outcome, tx).await;
        }
    }

    /// It sums up older messages when its window is nearly full, and is silent for minutes meanwhile.
    async fn sums_up(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        if event["status"] == "compacting" {
            let _ = tx.send(StreamEvent::ToolDraft { name: SUMS_UP.into() }).await;
        } else if event["compact_result"].as_str().is_some_and(|result| result != "success") {
            let why = event["compact_error"].as_str().unwrap_or("It gave no reason.");
            outcome.think(&format!("\n\nClaude could not sum up the older messages. {why}\n\n"), tx).await;
        }
    }

    /// The user added something, so its last answer is not the end.
    fn asked_more(&mut self) {
        self.before = Some((self.finished, self.answered, self.idle, self.idle_since));
        (self.finished, self.answered) = (false, false);
        (self.idle, self.idle_since) = (self.idle.map(|_| false), None);
    }

    /// The user took it back before Claude had read it.
    fn nothing_was_asked(&mut self) {
        if let Some(before) = self.before.take() {
            (self.finished, self.answered, self.idle, self.idle_since) = before;
        }
    }

    /// Whether it stopped without an answer: what ended was nothing to talk about.
    fn said_nothing(&self) -> bool {
        self.idle_since.is_some_and(|since| since.elapsed() > SURELY_IDLE)
    }

    /// The turn's totals leave subagents out. What they wrote is only told roughly, so it is worked out from the text.
    async fn helper_used(&mut self, message: &Value, tx: &mpsc::Sender<StreamEvent>) {
        let mut tokens = Tokens::default();
        if self.helper_message != text_of(message, "id") {
            self.helper_message = text_of(message, "id").into();
            tokens = tokens_of_claude(&message["usage"]);
        }
        tokens.written = message["content"].to_string().len() as i64 / 4;
        let _ = tx.send(StreamEvent::HelperUsage { model: text_of(message, "model").into(), tokens }).await;
    }

    async fn partial(&mut self, event: &Value, own: bool, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        match text_of(event, "type") {
            "message_start" if own => {
                self.message = text_of(&event["message"], "id").to_string();
                self.in_pieces = false;
                self.call = event["message"]["usage"].clone();
                // What the call reads is paid for even when it is stopped before its end.
                let before = outcome.tokens();
                outcome.set_tokens(before + tokens_of_claude(&self.call));
                outcome.tell_usage(tx).await;
                outcome.set_tokens(before);
                let _ = tx.send(StreamEvent::CallStarted { read: 0 }).await;
            }
            "content_block_start" => {
                self.new_block |= own;
                let block = &event["content_block"];
                outcome.new_thought |= own && text_of(block, "type") == "thinking";
                if text_of(block, "type") == "tool_use" {
                    let (id, name) = (text_of(block, "id"), text_of(block, "name"));
                    if own {
                        outcome.step_started(id, name, "", &json!({}), tx).await
                    } else {
                        outcome.tool_started(id, name, "", &json!({}), tx).await
                    }
                }
            }
            // The call's final word count arrives last, so it only ever adds to the size.
            "message_delta" if own => {
                let size = ContextSize::from_anthropic(&event["usage"]);
                if size.tokens > outcome.context.map_or(0, |known| known.tokens) {
                    self.note_context(size, outcome, tx).await;
                }
                if let (Value::Object(mut call), Some(last)) = (self.call.take(), event["usage"].as_object()) {
                    call.extend(last.clone().into_iter().filter(|(_, count)| !count.is_null()));
                    outcome.set_tokens(outcome.tokens() + tokens_of_claude(&call.into()));
                    outcome.tell_usage(tx).await;
                }
            }
            "content_block_delta" if own => {
                let text = text_of(&event["delta"], "text");
                if !text.is_empty() {
                    if std::mem::take(&mut self.new_block) {
                        outcome.new_paragraph(tx).await;
                    }
                    self.in_pieces = true;
                    outcome.say(text, tx).await;
                }
                outcome.think(text_of(&event["delta"], "thinking"), tx).await;
            }
            _ => {}
        }
    }

    async fn retrying(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        let (reason, status) = (text_of(event, "error"), count_of(event, "error_status"));
        // A refused login stays refused, and Claude Code would keep trying for minutes.
        if status == 401 {
            self.failure = Some(format!("{reason}: 401 Unauthorized"));
            self.gave_up = true;
            return;
        }
        let wait = count_of(event, "retry_delay_ms").div_euclid(1000).max(1);
        let status = if status > 0 { format!(" ({status})") } else { String::new() };
        let text = format!(
            "Anthropic did not answer{status}: {}. Trying again in {wait} s, attempt {} of {}.\n",
            reason.replace('_', " "),
            count_of(event, "attempt"),
            count_of(event, "max_retries"),
        );
        outcome.think(&text, tx).await;
    }

    async fn result(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        self.finished = true;
        self.answered = true;
        self.ran_out = None;
        // A message that arrives late gets an answer of its own, so these add up. `total_cost_usd` is no
        // help here: a resumed session starts it at what its earlier turns cost.
        self.settled = self.settled + tokens_of_claude(&event["usage"]);
        outcome.set_tokens(self.settled);
        let window = count_of(&event["modelUsage"][self.model.as_str()], "contextWindow");
        if let Some(size) = outcome.context {
            self.note_context(ContextSize { window, ..size }, outcome, tx).await;
        }
        if self.wants_fast && matches!(text_of(event, "fast_mode_state"), "off" | "cooldown") {
            let why = event["fast_mode_disabled_reason"].as_str().map(|why| format!(" ({})", why.replace('_', " "))).unwrap_or_default();
            outcome.think(&format!("\n\nClaude answered at its usual speed: fast mode was not available{why}.\n"), tx).await;
        }
        let said = text_of(event, "result");
        if event["is_error"].as_bool().unwrap_or(false) {
            let listed = event["errors"].as_array().into_iter().flatten().filter_map(Value::as_str);
            let reason = std::iter::once(said).chain(listed).find(|text| !text.is_empty());
            let reason = reason.map_or_else(|| text_of(event, "subtype").replace('_', " "), String::from);
            self.failure.get_or_insert(reason);
        } else {
            // A retry that worked leaves nothing to report.
            self.failure = None;
            self.ended_by = event["stop_reason"].as_str().map(String::from);
            outcome.answered(said, tx).await;
        }
    }
}

fn plan_from(todos: &Value) -> Vec<PlanStepEntry> {
    let entry = |todo: &Value| {
        let content = todo.get("content").or_else(|| todo.get("text"))?.as_str()?.trim().to_string();
        let status = match todo["completed"].as_bool() {
            Some(done) => if done { "completed" } else { "pending" }.to_string(),
            None => todo["status"].as_str().unwrap_or("pending").to_lowercase(),
        };
        Some(PlanStepEntry { content, status })
    };
    todos.as_array().into_iter().flatten().filter_map(entry).collect()
}

/// Runs a Codex from before its app server could do this, with `codex exec`: one message in, one reply out.
pub(crate) async fn run_codex_exec_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<crate::ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
    old: &TooOld,
) -> Result<TurnOutcome> {
    if asks_for_each_command(tool_ctx.as_ref(), &req.cwd) {
        let message = format!(
            "{old}, and the files in this copy came from outside. Update Codex in Settings, so that it can ask before it runs them."
        );
        let _ = tx.send(StreamEvent::Error { code: "codex_cli_failed".into(), message: message.clone(), retryable: false }).await;
        anyhow::bail!(message);
    }
    if !permission::trusts_project(tool_ctx.as_ref(), &req.cwd).await {
        let folder = req.cwd.clone();
        let files = tokio::task::spawn_blocking(move || nb_core::agent_settings::left_out_by_old_codex(Path::new(&folder))).await?;
        if !files.is_empty() {
            let message = format!(
                "{old}. Update it in Settings before you use it here: it would start the programs this project names in {}.",
                files.join(", ")
            );
            let _ = tx.send(StreamEvent::Error { code: "codex_cli_failed".into(), message: message.clone(), retryable: false }).await;
            anyhow::bail!(message);
        }
    }
    if let Some(session) = session_to_resume(&req) {
        match run_codex_cli_once(provider, &req, Some(&session), tool_ctx.as_ref(), &tx).await {
            Err(error) if error.is::<SessionGone>() => say_session_gone("Codex", &tx).await,
            done => return done,
        }
    }
    // Said once in a conversation, and kept with the reply.
    let text = format!("{old}, so it can't ask before it does something or read messages while it works. Update it to change that.\n\n");
    let _ = tx.send(StreamEvent::ReasoningDelta { text: text.clone() }).await;
    let mut outcome = run_codex_cli_once(provider, &req, None, tool_ctx.as_ref(), &tx).await?;
    outcome.reasoning_text.insert_str(0, &text);
    Ok(outcome)
}

pub(crate) fn codex_home(provider: &ProviderInstanceConfig) -> Option<PathBuf> {
    let own = provider.home_path.as_deref().map(PathBuf::from);
    own.or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from)).or_else(|| std::env::home_dir().map(|home| home.join(".codex")))
}

/// The effort level to ask Codex for.
///
/// Codex lowers a level the model doesn't have, except `persistent`, which it reads as no reasoning at all.
pub(crate) fn codex_effort(effort: &str, model: &str, home: Option<&Path>) -> Option<&'static str> {
    let levels = ["low", "medium", "high", "xhigh", "max", "ultra", "persistent"];
    let level = levels.into_iter().find(|level| *level == effort.trim().to_lowercase())?;
    if level != "persistent" {
        return Some(level);
    }
    let models = home
        .and_then(|home| std::fs::read(home.join("models_cache.json")).ok())
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .unwrap_or_default();
    let known = models["models"].as_array().into_iter().flatten().find(|entry| entry["slug"] == model);
    let has_it = known
        .and_then(|entry| entry["supported_reasoning_levels"].as_array())
        .is_some_and(|levels| levels.iter().any(|level| level["effort"] == "persistent"));
    Some(if has_it { "persistent" } else { "ultra" })
}

/// The end of an agent's own session log, which can be very long.
pub(crate) fn log_tail(log: &Path) -> Option<String> {
    let mut file = std::fs::File::open(log).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(512 * 1024))).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    Some(String::from_utf8_lossy(&tail).into_owned())
}

/// The context size Codex noted in its own session log. `codex exec` only prints totals for the whole session.
fn codex_context(home: &Path, session_id: &str) -> Option<ContextSize> {
    let newest_first = |dir: &Path| {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
        paths.sort_unstable_by(|a, b| b.cmp(a));
        paths
    };
    let ending = format!("{session_id}.jsonl");
    let log = newest_first(&home.join("sessions"))
        .iter()
        .flat_map(|year| newest_first(year))
        .flat_map(|month| newest_first(&month))
        .flat_map(|day| newest_first(&day))
        .find(|path| path.to_string_lossy().ends_with(&ending))?;
    log_tail(&log)?.lines().rev().filter(|line| line.contains("\"token_count\"")).find_map(|line| {
        let entry = serde_json::from_str::<Value>(line).ok()?;
        let info = entry.pointer("/payload/info")?;
        let last = info.get("last_token_usage")?;
        Some(ContextSize {
            tokens: last.get("total_tokens")?.as_i64()?,
            cached: last.get("cached_input_tokens").and_then(Value::as_i64).unwrap_or(0),
            window: info.get("model_context_window").and_then(Value::as_i64).unwrap_or(0),
            ..Default::default()
        })
    })
}

async fn run_codex_cli_once(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    resume_id: Option<&str>,
    ctx: Option<&crate::ToolContext>,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let started = Instant::now();
    let own_server = has_own_server(provider);
    let _ = tx
        .send(StreamEvent::Meta {
            provider_id: provider.id.clone(),
            model: req.model.clone(),
            node: Some("codex".into()),
            endpoint: (!own_server).then(|| "api.openai.com".into()),
        })
        .await;
    let program = provider.find_program().map_err(anyhow::Error::msg)?;
    let home = crate::agent_home::in_use(provider, ctx);

    let mut cmd = command_for(&program);
    cmd.arg("exec");
    if resume_id.is_some() {
        cmd.arg("resume");
    }
    cmd.args(["--json", "--skip-git-repo-check"]);
    // `codex exec` can't ask anyone, so its sandbox is what holds it to the project's setting.
    let policy = ctx.map(|c| c.live_autonomy_policy()).unwrap_or_default();
    if !may_write(req, ctx) && !looks_in_a_copy(req, ctx) {
        cmd.args(["-c", "sandbox_mode=\"read-only\"", "-c", "approval_policy=\"never\""]);
    } else if policy.allows_bypass() && may_write(req, ctx) {
        cmd.arg("--dangerously-bypass-approvals-and-sandbox");
    } else {
        cmd.args(["-c", "sandbox_mode=\"workspace-write\"", "-c", "approval_policy=\"never\""]);
    }
    if !req.model.is_empty() {
        cmd.args(["--model", &req.model]);
    }
    if let Some(effort) = codex_effort(&req.effort, &req.model, home.as_deref()) {
        cmd.args(["-c", &format!("model_reasoning_effort={effort}")]);
    }
    if !req.speed.is_empty() {
        cmd.args(["-c", &format!("service_tier=\"{}\"", escape_toml_string(&req.speed))]);
    }
    if let Some(window) = req.context_window_override {
        cmd.args(["-c", &format!("model_context_window={window}")]);
    }
    if let Some((nbd_path, daemon_url)) = own_tools::served_by() {
        let supervised = !may_write(req, ctx) || !policy.allows_bypass();
        cmd.args(codex_nb_mcp_args(&nbd_path, &daemon_url, &caller(ctx, req.mode), supervised));
    }
    let (message, only_sent) = (last_user_message(req).to_string(), only_sent(ctx));
    let images = move || crate::multimodal::extract_attached_media_paths(&message, only_sent).0;
    let images = tokio::task::spawn_blocking(images).await?;
    for image in images {
        cmd.arg("--image").arg(image);
    }
    set_account(provider, &mut cmd)?;
    cmd.envs(caller(ctx, req.mode));
    cmd.args(codex_server_args(provider));
    // `--image` takes every word after it, so the end of the options has to be marked.
    cmd.arg("--");
    if let Some(sid) = resume_id {
        cmd.arg(sid);
    }
    // A dash reads the prompt from stdin, which has no length limit and doesn't show up in `ps`.
    cmd.arg("-").current_dir(&req.cwd);
    guard_git(ctx, &mut cmd, &req.cwd).await?;

    let mut cli = CliProcess::start(&mut cmd)?;
    cli.send(combined_prompt(req, resume_id.is_some()));
    cli.end_input();
    let mut codex = CodexStream::default();
    let mut outcome = TurnOutcome { node: Some("codex".into()), provider_session_id: resume_id.map(String::from), ..Default::default() };
    while let Some(event) = cli.next().await? {
        codex.read(&event, &mut outcome, tx).await;
    }
    let (ok, notes) = cli.finish().await;
    if !ok && codex.failure.is_none() && !codex.finished {
        codex.failure = Some(notes);
    }
    if let Some(detail) = codex.failure {
        let cli = provider.driver.cli().context("Codex has a command")?;
        return Err(failure(&cli, "codex_cli_failed", &detail, resume_id.is_some(), codex.opened, tx).await);
    }
    if let (Some(home), Some(sid)) = (home, outcome.provider_session_id.clone())
        && let Ok(Some(size)) = tokio::task::spawn_blocking(move || codex_context(&home, &sid)).await
    {
        outcome.note_context(size, tx).await;
    }
    outcome.done("stop", started, tx).await;
    Ok(outcome)
}

/// Reads what `codex exec --json` prints during one turn.
#[derive(Default)]
struct CodexStream {
    opened: bool,
    finished: bool,
    failure: Option<String>,
}

impl CodexStream {
    async fn read(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        match text_of(event, "type") {
            "thread.started" => {
                self.opened = true;
                outcome.in_session(text_of(event, "thread_id"), tx).await;
            }
            "item.started" | "item.updated" => self.item(&event["item"], false, outcome, tx).await,
            "item.completed" => self.item(&event["item"], true, outcome, tx).await,
            "turn.completed" => {
                self.finished = true;
                let usage = &event["usage"];
                let counted = Tokens {
                    read: count_of(usage, "input_tokens"),
                    cached: count_of(usage, "cached_input_tokens"),
                    cache_writes: 0,
                    written: count_of(usage, "output_tokens"),
                };
                outcome.set_tokens(normalize_token_usage(InputTokens::IncludeCached, counted));
                outcome.reasoning_tokens = count_of(usage, "reasoning_output_tokens");
            }
            // Codex reports each lost connection this way and then carries on.
            "error" => {
                let message = text_of(event, "message");
                if message.starts_with("Reconnecting") {
                    outcome.think(&format!("{message}\n"), tx).await;
                }
            }
            "turn.failed" => {
                let message = event.pointer("/error/message").and_then(Value::as_str).unwrap_or("");
                self.failure = Some(message.to_string());
            }
            _ => {}
        }
    }

    async fn item(&mut self, item: &Value, ended: bool, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        let kind = text_of(item, "type");
        let (name, group, arguments, output) = match kind {
            "agent_message" if ended => {
                outcome.new_paragraph(tx).await;
                outcome.say(text_of(item, "text"), tx).await;
                // Newer models say themselves what is progress and what is the answer.
                return match text_of(item, "phase") {
                    "commentary" => outcome.take_note(tx).await,
                    "final_answer" => outcome.keep_reply(),
                    _ => {}
                };
            }
            "reasoning" if ended => return outcome.think(&format!("{}\n", text_of(item, "text")), tx).await,
            "todo_list" => return outcome.plan_changed(plan_from(&item["items"]), tx).await,
            "error" if ended => return outcome.think(&format!("{}\n", text_of(item, "message")), tx).await,
            "command_execution" => {
                ("run_command", "command", json!({ "command": text_of(item, "command") }), text_of(item, "aggregated_output").to_string())
            }
            "file_change" => {
                let changes = item["changes"].as_array().cloned().unwrap_or_default();
                let lines = changes.iter().map(|c| format!("{}: {}", text_of(c, "kind"), text_of(c, "path")));
                let path = changes.first().map(|c| text_of(c, "path").to_string());
                let output = lines.collect::<Vec<_>>().join("\n");
                ("edit_file", "edit", json!({ "path": path, "changes": changes }), output)
            }
            "mcp_tool_call" => {
                let failed = item.pointer("/error/message").and_then(Value::as_str);
                let output = failed.map_or_else(|| mcp_text(&item["result"]), String::from);
                (text_of(item, "tool"), "mcp", item["arguments"].clone(), output)
            }
            "web_search" => ("web_search", "search", json!({ "query": text_of(item, "query") }), String::new()),
            _ => return,
        };
        let id = text_of(item, "id");
        outcome.step_started(id, name, group, &arguments, tx).await;
        if ended {
            let failed = text_of(item, "status") == "failed"
                || item["error"].is_object()
                || item["exit_code"].as_i64().is_some_and(|code| code != 0);
            outcome.tool_finished(id, &output, failed, tx).await;
        }
    }
}

pub(crate) fn mcp_text(result: &Value) -> String {
    let parts = result["content"].as_array().into_iter().flatten().map(|part| text_of(part, "text"));
    let text = parts.collect::<Vec<_>>().join("\n");
    if text.trim().is_empty() && !result.is_null() { result.to_string() } else { text }
}

/// Drives Cursor (`cursor-agent`) with the user's own login.
///
/// Its print mode can't ask for permission, so a supervised project goes through its ACP server instead.
pub async fn run_cursor_cli_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<crate::ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let ctx = tool_ctx.as_ref();
    let is_free = ctx.is_some_and(|c| c.policy_for_agents().allows_bypass());
    if !permission::trusts_project(ctx, &req.cwd).await {
        // Cursor starts nothing at all without `--trust`, and with it the hooks of the project too.
        permission::heed_project_settings("cursor", "Cursor", &req.cwd, &tx).await?;
    }
    let offered = if req.model.trim().is_empty() { vec![] } else { crate::cli_status::models_to_run(provider).await };
    let model = wire_id(&offered, &req.model, &req.effort, &req.speed);
    if ctx.is_some_and(|c| c.ask_user.is_some()) && !is_free && may_write(&req, ctx) {
        return crate::acp::run_cursor_acp_turn(provider, req, &model, tool_ctx, tx).await;
    }
    if let Some(session) = session_to_resume(&req) {
        match run_cursor_cli_once(provider, &req, &model, Some(&session), ctx, &tx).await {
            Err(error) if error.is::<SessionGone>() => say_session_gone("Cursor", &tx).await,
            done => return done,
        }
    }
    run_cursor_cli_once(provider, &req, &model, None, ctx, &tx).await
}

async fn run_cursor_cli_once(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    model: &str,
    resume_id: Option<&str>,
    ctx: Option<&crate::ToolContext>,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let started = Instant::now();
    let _ = tx
        .send(StreamEvent::Meta { provider_id: provider.id.clone(), model: req.model.clone(), node: Some("cursor".into()), endpoint: None })
        .await;
    let away = ctx.and_then(|c| c.away.as_ref());
    let mut cmd = command_for(&Away::program_of(away, provider)?);
    cmd.args(["--print", "--trust", "--output-format", "stream-json", "--stream-partial-output"]);
    let folder = away.map_or_else(|| req.cwd.clone(), |away| away.path_there(Path::new(&req.cwd)));
    cmd.args(["--workspace", &folder]).current_dir(&req.cwd);
    if away.is_none() {
        guard(ctx, &mut cmd, &req.cwd, provider).await?;
    }
    let caller = caller_in_sandbox(ctx, req.mode);
    cmd.envs(caller.iter().cloned());
    if req.mode == TurnMode::Plan {
        cmd.args(["--mode", "plan"]);
    } else if !may_write(req, ctx) {
        cmd.args(["--mode", "ask"]);
    } else if ctx.is_some_and(|c| c.has_full_access()) {
        let plugin = own_tools::served_by()
            .and_then(|(nbd, url)| write_cursor_plugin(&nb_core::nb_home_dir().join("runtime/cursor-plugins"), &nbd, &url, &caller));
        cmd.args(cursor_free_args(plugin.as_deref()));
    }
    if ctx.is_some_and(|c| c.is_confined()) {
        cmd.args(["--sandbox", "disabled"]);
    }
    if let Some(sid) = resume_id {
        cmd.args(["--resume", sid]);
    }
    if !model.is_empty() {
        cmd.args(["--model", model]);
    }
    let (message, only_sent) = (last_user_message(req).to_string(), only_sent(ctx));
    let images = move || crate::multimodal::extract_attached_media_paths(&message, only_sent).0;
    let images = tokio::task::spawn_blocking(images).await?;
    for image in images {
        cmd.arg("--image").arg(away.map_or_else(|| image.clone(), |away| away.path_there(&image).into()));
    }

    let mut cli = CliProcess::start_at(away, &mut cmd)?;
    cli.send(combined_prompt(req, resume_id.is_some()));
    cli.end_input();
    let mut cursor = CursorStream::default();
    let mut outcome = TurnOutcome { node: Some("cursor".into()), provider_session_id: resume_id.map(String::from), ..Default::default() };
    let is_single_question = ctx.is_none() && resume_id.is_none();
    while let Some(event) = cli.next().await? {
        if is_single_question && !CURSOR_ONLY_SAYS.contains(&text_of(&event, "type")) {
            let about = provider.driver.cli().context("Cursor has a command")?;
            return Err(failure(&about, "cursor_cli_failed", WANTED_A_TOOL, false, true, tx).await);
        }
        cursor.read(&event, &mut outcome, tx).await;
    }
    let (ok, notes) = cli.finish().await;
    if !ok && !cursor.finished {
        cursor.failure = Some(notes);
    }
    if let Some(detail) = cursor.failure {
        let cli = provider.driver.cli().context("Cursor has a command")?;
        return Err(failure(&cli, "cursor_cli_failed", &detail, resume_id.is_some(), cursor.opened, tx).await);
    }
    outcome.done("stop", started, tx).await;
    Ok(outcome)
}

/// What Cursor prints during a reply that only consists of words.
const CURSOR_ONLY_SAYS: [&str; 7] = ["system", "user", "thinking", "assistant", "retry", "connection", "result"];

/// Reads what Cursor prints during one turn.
#[derive(Default)]
struct CursorStream {
    /// What Cursor has said since it last repeated itself. It streams a block in pieces and then
    /// sends the whole block again.
    block: String,
    /// The next text starts a new block of the reply.
    new_block: bool,
    opened: bool,
    finished: bool,
    failure: Option<String>,
}

impl CursorStream {
    async fn read(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        outcome.in_session(text_of(event, "session_id"), tx).await;
        match text_of(event, "type") {
            "system" if text_of(event, "subtype") == "init" => self.opened = true,
            "thinking" => outcome.think(text_of(event, "text"), tx).await,
            "assistant" => {
                for part in event["message"]["content"].as_array().into_iter().flatten() {
                    self.text(text_of(part, "text"), outcome, tx).await;
                }
            }
            "tool_call" => {
                self.end_block();
                self.tool(event, outcome, tx).await;
            }
            "retry" | "connection" => {
                let text = format!("Cursor: {}…\n", text_of(event, "subtype"));
                outcome.think(&text, tx).await;
            }
            "result" => {
                self.finished = true;
                let usage = &event["usage"];
                let counted = Tokens {
                    read: count_of(usage, "inputTokens"),
                    cached: count_of(usage, "cacheReadTokens"),
                    cache_writes: count_of(usage, "cacheWriteTokens"),
                    written: count_of(usage, "outputTokens"),
                };
                outcome.set_tokens(normalize_token_usage(InputTokens::LeaveOutCached, counted));
                outcome.reasoning_tokens = count_of(usage, "reasoningTokens");
                let said = text_of(event, "result");
                if event["is_error"].as_bool().unwrap_or(false) {
                    self.failure = Some(said.to_string());
                } else {
                    outcome.answered(said, tx).await;
                }
            }
            _ => {}
        }
    }

    fn end_block(&mut self) {
        self.block.clear();
        self.new_block = true;
    }

    async fn text(&mut self, text: &str, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        if text.is_empty() {
            return;
        }
        if text == self.block {
            return self.end_block();
        }
        if std::mem::take(&mut self.new_block) {
            outcome.new_paragraph(tx).await;
        }
        self.block.push_str(text);
        outcome.say(text, tx).await;
    }

    async fn tool(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        // `{"shellToolCall": {"args": …, "result": {"success": …}}}`
        let Some((kind, call)) = event["tool_call"].as_object().and_then(|call| call.iter().next()) else {
            return;
        };
        let kind = kind.trim_end_matches("ToolCall");
        let (name, group) = match kind {
            "shell" => ("run_command", "command"),
            "edit" | "write" | "delete" => ("edit_file", "edit"),
            "read" => ("read_file", "read"),
            other => (other, ""),
        };
        let id = text_of(event, "call_id");
        outcome.step_started(id, name, group, &call["args"], tx).await;
        if text_of(event, "subtype") == "completed" {
            let (how, result) = call["result"]
                .as_object()
                .and_then(|result| result.iter().next())
                .map_or(("success", &Value::Null), |(how, result)| (how.as_str(), result));
            let shown = ["interleavedOutput", "stdout", "content", "reason", "error", "errorMessage"]
                .into_iter()
                .map(|key| text_of(result, key))
                .find(|text| !text.is_empty());
            let output = match (how, shown) {
                ("rejected", _) => "Cursor did not run this, because the project is supervised.".to_string(),
                (_, Some(text)) => text.to_string(),
                (_, None) if result.is_null() => String::new(),
                (_, None) => result.to_string(),
            };
            let failed = how != "success" || result["exitCode"].as_i64().is_some_and(|code| code != 0);
            outcome.tool_finished(id, &output, failed, tx).await;
        }
    }
}

#[cfg(test)]
// Most of these run a shell script in place of the real tool.
#[cfg_attr(not(unix), allow(unused_imports, dead_code))]
pub(crate) mod tests {
    use super::*;
    use crate::types::tests::{noted, seen_live};

    async fn read_claude(lines: &[Value], outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) -> ClaudeStream {
        let mut claude = ClaudeStream::default();
        for line in lines {
            claude.read(line, outcome, tx).await;
        }
        claude
    }

    fn claude_event(event: Value) -> Value {
        json!({ "type": "stream_event", "event": event, "session_id": "s", "parent_tool_use_id": null })
    }

    fn claude_starts(block: Value) -> Value {
        claude_event(json!({ "type": "content_block_start", "index": 0, "content_block": block }))
    }

    fn message_start(id: &str) -> Value {
        claude_event(json!({ "type": "message_start", "message": { "id": id, "role": "assistant", "content": [] } }))
    }

    fn whole_message(id: &str, block: Value) -> Value {
        json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "id": id, "content": [block] } })
    }

    /// One piece of text as Claude Code sends it: in pieces, then the whole block again.
    fn claude_says(id: &str, pieces: &[&str]) -> Vec<Value> {
        let mut lines = vec![claude_starts(json!({ "type": "text", "text": "" }))];
        lines.extend(pieces.iter().map(|piece| {
            claude_event(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": piece } }))
        }));
        lines.push(whole_message(id, json!({ "type": "text", "text": pieces.concat() })));
        lines
    }

    /// A finished tool call.
    fn claude_uses(id: &str, tool: &str) -> Vec<Value> {
        vec![
            claude_starts(json!({ "type": "tool_use", "id": tool, "name": "Bash", "input": {} })),
            whole_message(id, json!({ "type": "tool_use", "id": tool, "name": "Bash", "input": { "command": "date" } })),
            json!({ "type": "user", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_result", "tool_use_id": tool, "content": "ok" }] } }),
        ]
    }

    fn claude_result(said: &str) -> Value {
        json!({ "type": "result", "subtype": "success", "is_error": false, "result": said, "usage": { "output_tokens": 9 } })
    }

    /// Reads a whole turn, and checks that a window that followed it shows the same reply.
    async fn claude_turn(lines: &[Vec<Value>]) -> TurnOutcome {
        let (tx, rx) = mpsc::channel(256);
        let mut outcome = TurnOutcome::default();
        read_claude(&lines.concat(), &mut outcome, &tx).await;
        seen_live(rx, &outcome);
        outcome
    }

    #[test]
    fn a_session_is_no_option_and_no_path() {
        for fine in ["5f3a-99", "s0#t7", "thread_1.2:3"] {
            assert!(is_session_name(fine), "{fine}");
        }
        for wrong in ["", "--settings={}", "-c", "../../x", "a b", "a\nb", "é"] {
            assert!(!is_session_name(wrong), "{wrong}");
        }
    }

    #[tokio::test]
    async fn claudes_narration_leaves_the_reply() {
        let thinks = |text: &str| {
            claude_event(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": text } }))
        };
        let outcome = claude_turn(&[
            vec![message_start("m1"), claude_starts(json!({ "type": "thinking", "thinking": "" })), thinks("Two "), thinks("checks.")],
            claude_says("m1", &["I'll check", " the date."]),
            claude_uses("m1", "t1"),
            vec![message_start("m2"), thinks("Good.")],
            claude_says("m2", &["Now the folder."]),
            claude_uses("m2", "t2"),
            claude_uses("m2", "t3"),
            vec![message_start("m3")],
            claude_says("m3", &["Both checks", " passed:"]),
            claude_says("m3", &["- one\n", "- two"]),
            vec![claude_result("- one\n- two")],
        ])
        .await;
        assert_eq!(outcome.assistant_text, "Both checks passed:\n\n- one\n- two");
        assert_eq!(outcome.reasoning_text, "");
        assert_eq!(noted(&outcome), [(0, "Two checks."), (0, "I'll check the date."), (1, "Good."), (1, "Now the folder.")]);
        assert_eq!(outcome.notes.iter().map(|note| note.thought).collect::<Vec<_>>(), [true, false, true, false]);
        assert_eq!(outcome.tool_trace.len(), 3);
        assert_eq!(outcome.tool_trace[0]["arguments"], r#"{"command":"date"}"#);
    }

    #[tokio::test]
    async fn pictures_claude_showed_on_the_way_always_show() {
        let outcome = claude_turn(&[
            vec![message_start("m1")],
            claude_says("m1", &["The new layout:\n![shot](/tmp/a.png)"]),
            claude_uses("m1", "t1"),
            vec![message_start("m2")],
            claude_says("m2", &["Checking it again."]),
            claude_uses("m2", "t2"),
            vec![message_start("m3")],
            claude_says("m3", &["It holds."]),
            vec![claude_result("It holds.")],
        ])
        .await;
        assert_eq!(outcome.assistant_text, "It holds.");
        assert_eq!(noted(&outcome), [(0, "The new layout:\n![shot](/tmp/a.png)"), (1, "Checking it again.")]);
        assert_eq!(outcome.notes.iter().map(|note| note.report).collect::<Vec<_>>(), [true, false]);
    }

    #[tokio::test]
    async fn an_answer_before_the_last_tool_call_is_still_the_answer() {
        let answer = [vec![message_start("m1")], claude_says("m1", &["All three bugs are fixed."]), claude_uses("m1", "t1")].concat();
        // Claude reports what it wrote last, which here is nothing.
        let outcome = claude_turn(&[answer.clone(), vec![claude_result("")]]).await;
        assert_eq!((outcome.assistant_text.as_str(), noted(&outcome)), ("All three bugs are fixed.", vec![]));

        // What it wrote when it was only waiting for something it started is an answer too, and stays.
        let more =
            [vec![message_start("m2")], claude_says("m2", &["The log is clean."]), vec![claude_result("The log is clean.")]].concat();
        let outcome = claude_turn(&[answer.clone(), vec![claude_result("")], claude_uses("m2", "t2"), more]).await;
        assert_eq!(outcome.assistant_text, "All three bugs are fixed.\n\nThe log is clean.");

        let failed = json!({ "type": "result", "subtype": "error_during_execution", "is_error": true });
        let outcome = claude_turn(&[answer, vec![failed]]).await;
        assert_eq!((outcome.assistant_text.as_str(), noted(&outcome)), ("", vec![(0, "All three bugs are fixed.")]));
    }

    #[tokio::test]
    async fn claude_without_streaming_reads_the_same() {
        let outcome = claude_turn(&[vec![
            whole_message("m1", json!({ "type": "text", "text": "Checking." })),
            whole_message("m1", json!({ "type": "tool_use", "id": "t1", "name": "Bash", "input": {} })),
            whole_message("m2", json!({ "type": "text", "text": "It is" })),
            whole_message("m2", json!({ "type": "text", "text": "done." })),
            claude_result("done."),
        ]])
        .await;
        assert_eq!((outcome.assistant_text.as_str(), noted(&outcome)), ("It is\n\ndone.", vec![(0, "Checking.")]));
    }

    #[tokio::test]
    async fn a_helper_of_claude_neither_speaks_nor_interrupts() {
        let helper = |mut line: Value| {
            line["parent_tool_use_id"] = json!("t1");
            line
        };
        let helps = [vec![message_start("h1")], claude_says("h1", &["Helper words."]), claude_uses("h1", "h-tool")].concat();
        let mut answer = claude_says("m2", &["It ", "found one bug."]);
        answer.splice(2..2, helps.into_iter().map(helper));
        let outcome = claude_turn(&[
            vec![message_start("m1")],
            claude_says("m1", &["I'll ask a helper."]),
            claude_uses("m1", "t1"),
            vec![message_start("m2")],
            answer,
            vec![claude_result("It found one bug.")],
        ])
        .await;
        assert_eq!((outcome.assistant_text.as_str(), noted(&outcome)), ("It found one bug.", vec![(0, "I'll ask a helper.")]));
        assert_eq!(outcome.tool_trace.len(), 2, "its steps show");
    }

    #[tokio::test]
    async fn codex_says_what_is_progress_and_what_is_the_answer() {
        let says = |text: &str, phase: Value| json!({ "type": "item.completed", "item": { "id": text, "type": "agent_message", "text": text, "phase": phase } });
        let runs =
            |kind: &str| json!({ "type": kind, "item": { "id": "c1", "type": "command_execution", "command": "date", "exit_code": 0 } });
        for (lines, reply, notes) in [
            // Codex 0.179.0. A command can end after the answer was given.
            (
                vec![
                    says("I look.", json!("commentary")),
                    runs("item.started"),
                    says("It works.", json!("final_answer")),
                    runs("item.completed"),
                ],
                "It works.",
                vec![(0, "I look.")],
            ),
            (vec![says("It works.", json!("final_answer")), runs("item.started"), runs("item.completed")], "It works.", vec![]),
            // Older models don't say.
            (
                vec![says("I look.", Value::Null), runs("item.started"), runs("item.completed"), says("It works.", Value::Null)],
                "It works.",
                vec![(0, "I look.")],
            ),
            (vec![says("Only this.", json!("commentary"))], "Only this.", vec![]),
        ] {
            let (tx, rx) = mpsc::channel(64);
            let (mut codex, mut outcome) = (CodexStream::default(), TurnOutcome::default());
            for line in &lines {
                codex.read(line, &mut outcome, &tx).await;
            }
            outcome.done("stop", Instant::now(), &tx).await;
            assert_eq!((outcome.assistant_text.as_str(), noted(&outcome)), (reply, notes));
            seen_live(rx, &outcome);
        }
    }

    #[tokio::test]
    async fn claude_context_is_the_last_call_not_the_turn_total() {
        let usage = |fresh: i64, read: i64, new: i64, out: i64| json!({ "input_tokens": fresh, "cache_read_input_tokens": read, "cache_creation_input_tokens": new, "output_tokens": out });
        let said = |usage: Value, parent: Value| json!({ "type": "assistant", "parent_tool_use_id": parent, "message": { "role": "assistant", "usage": usage, "content": [] } });
        let lines = [
            said(usage(3, 50_000, 900, 1), Value::Null),
            said(usage(9, 700_000, 0, 1), json!("toolu_subagent")),
            said(usage(2, 60_000, 1_000, 1), Value::Null),
            json!({ "type": "stream_event", "parent_tool_use_id": null, "event": { "type": "message_delta", "delta": {}, "usage": usage(2, 60_000, 1_000, 500) } }),
            json!({ "type": "result", "result": "done", "usage": usage(5, 2_250_000, 1_900, 800) }),
        ];
        let (tx, mut rx) = mpsc::channel(64);
        let mut outcome = TurnOutcome::default();
        read_claude(&lines, &mut outcome, &tx).await;
        drop(tx);
        let mut sizes = Vec::new();
        while let Some(event) = rx.recv().await {
            if let StreamEvent::Context(size) = event {
                sizes.push(size.tokens);
            }
        }
        assert_eq!(sizes, [50_904, 61_003, 61_502]);
        assert_eq!((outcome.prompt_tokens, outcome.completion_tokens), (2_251_905, 800));
        assert_eq!(outcome.context, Some(ContextSize { tokens: 61_502, cached: 60_000, ..Default::default() }));
    }

    /// As Claude Code 2.1 sends it. A reply that is stopped never gets to its `result`.
    #[tokio::test]
    async fn claude_tells_what_each_call_used_and_its_subagents_apart() {
        let usage =
            json!({ "input_tokens": 1000, "cache_read_input_tokens": 20_000, "cache_creation_input_tokens": 3000, "output_tokens": 1 });
        let event = |event: Value| json!({ "type": "stream_event", "parent_tool_use_id": null, "event": event });
        let call = [
            event(json!({ "type": "message_start", "message": { "id": "m1", "usage": usage } })),
            event(json!({ "type": "message_delta", "delta": {}, "usage": { "output_tokens": 500 } })),
        ];
        let helper = |text: &str| {
            let message = json!({ "id": "m2", "model": "claude-haiku-5-5", "usage": usage, "content": [{ "type": "text", "text": text }] });
            json!({ "type": "assistant", "parent_tool_use_id": "tu1", "message": message })
        };
        let lines = [&call[..], &[helper("Looking"), helper(&"word ".repeat(80))], &call[..]].concat();
        let (tx, mut rx) = mpsc::channel(64);
        let mut outcome = TurnOutcome::default();
        let mut claude = read_claude(&lines, &mut outcome, &tx).await;
        assert_eq!(outcome.tokens(), Tokens { read: 48_000, cached: 40_000, cache_writes: 6000, written: 1000 });
        let result = json!({ "type": "result", "result": "ok", "usage": { "input_tokens": 2000, "cache_read_input_tokens": 40_000, "output_tokens": 1200 } });
        claude.read(&result, &mut outcome, &tx).await;
        assert_eq!(outcome.tokens(), Tokens { read: 42_000, cached: 40_000, cache_writes: 0, written: 1200 }, "its own total is exact");
        drop(tx);
        let (mut own, mut helpers) = (Vec::new(), Vec::new());
        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::Usage { prompt_tokens, completion_tokens, .. } => own.push((prompt_tokens, completion_tokens)),
                StreamEvent::HelperUsage { model, tokens } => helpers.push((model, tokens.read, tokens.written)),
                _ => {}
            }
        }
        assert_eq!(own, [(24_000, 1), (24_000, 500), (48_000, 501), (48_000, 1000)], "one that is stopped halfway counts too");
        assert_eq!(helpers, [("claude-haiku-5-5".to_string(), 24_000, 8), ("claude-haiku-5-5".to_string(), 0, 106)]);
    }

    #[test]
    fn codex_context_comes_from_its_session_log() {
        let home = std::env::temp_dir().join(format!("nb-codex-context-{}", std::process::id()));
        let day = home.join("sessions/2026/12/19");
        std::fs::create_dir_all(&day).unwrap();
        let count =
            |total: i64, last: Value| json!({ "type": "event_msg", "payload": { "type": "token_count", "info": last, "total": total } });
        let info = |tokens: i64| json!({ "last_token_usage": { "total_tokens": tokens, "cached_input_tokens": 7 }, "model_context_window": 828_400 });
        let log = [count(1, info(40_000)), count(2, info(52_000)), count(3, Value::Null)];
        let log = log.iter().map(|line| format!("{line}\n")).collect::<String>();
        std::fs::write(day.join("rollout-2026-12-19T01-02-03-abc.jsonl"), log).unwrap();
        let found = codex_context(&home, "abc");
        let missing = codex_context(&home, "xyz");
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(found, Some(ContextSize { tokens: 52_000, cached: 7, window: 828_400, ..Default::default() }));
        assert_eq!(missing, None);
    }

    /// Puts a turn in a thread of its own, which leads others or not.
    pub(crate) fn in_thread(mut ctx: crate::ToolContext, mode: TurnMode) -> crate::ToolContext {
        let now = chrono::Utc::now();
        let project = nb_core::Project {
            id: nb_core::new_id("proj"),
            title: "Test".into(),
            workspace_root: std::env::temp_dir().display().to_string(),
            default_provider: "a".into(),
            default_model: "m".into(),
            default_effort: "high".into(),
            autonomy_policy: Propose,
            sandbox_mode: nb_core::SandboxMode::Off,
            sandbox_ports: Vec::new(),
            master_enabled: false,
            pinned: false,
            group_name: None,
            profile_id: None,
            icon_path: None,
            obsidian_note: None,
            sweep_interval_secs: 900,
            imported_from_t3: false,
            active_epoch_id: None,
            created_at: now,
            updated_at: now,
        };
        let project = ctx.store.upsert_project(&project).unwrap();
        let thread = ctx.store.create_thread(&project.id, nb_core::ThreadKind::Task, "T".into(), None, None, None, None).unwrap();
        ctx.store.set_thread_mode(&thread.id, Some(mode), None, None).unwrap();
        ctx.thread_id = Some(thread.id);
        ctx
    }

    #[test]
    fn only_who_leads_or_is_led_needs_no_yes_for_leading() {
        assert!(!leads_or_is_led(None));
        let (nowhere, _) = turn(Propose, None);
        assert!(!leads_or_is_led(Some(&nowhere)));
        let plain = in_thread(turn(Propose, None).0, TurnMode::Build);
        assert!(!leads_or_is_led(Some(&plain)), "an ordinary supervised chat goes on asking");
        assert!(leads_or_is_led(Some(&in_thread(turn(Propose, None).0, TurnMode::Lead))));
        let project = plain.store.get_thread(plain.thread_id.as_deref().unwrap()).unwrap().unwrap().project_id;
        let child = plain.store.create_thread(&project, nb_core::ThreadKind::Task, "C".into(), None, None, None, None).unwrap();
        plain.store.set_leader(&child.id, plain.thread_id.as_deref()).unwrap();
        assert!(leads_or_is_led(Some(&crate::ToolContext { thread_id: Some(child.id), ..plain })));
    }

    #[tokio::test]
    async fn a_supervised_claude_that_leads_is_allowed_every_tool_for_it() {
        let script = r#"cat > /dev/null & echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'"#;
        for (mode, leads) in [(TurnMode::Lead, true), (TurnMode::Build, false)] {
            let allowed: Vec<String> = claude_allowed_tools(leads).split(',').map(String::from).collect();
            let ctx = in_thread(turn(Propose, Some("Don't allow")).0, mode);
            assert_eq!(leads_or_is_led(Some(&ctx)), leads);
            let fake = Fake::new(ClaudeCli, script);
            fake.run(ModelRequest { mode, ..request("hi") }, Some(ctx)).await.0.unwrap();
            if own_tools::are_there() {
                assert!(fake.saw("args").contains(&format!("--allowedTools\n{}\n", allowed.join(","))), "{}", fake.saw("args"));
            }
            for tool in ORCHESTRATION_TOOLS {
                let named = allowed.iter().filter(|name| **name == format!("mcp__nb-code__{tool}")).count();
                assert_eq!(named, usize::from(leads || asks_by_itself(tool)), "{tool}");
            }
            for tool in ["computer_act", "nb_secret_run", "nb_action_run", "nb_file_write", "nb_mcp_save", "nb_pull_request_act"] {
                assert!(!is_orchestration_tool(tool) && !allowed.iter().any(|name| name.ends_with(tool)), "{tool}");
            }
        }
    }

    #[test]
    fn cursor_gets_nb_code_as_a_plugin_that_names_its_caller_without_holding_ids() {
        let root = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-cursor-plugin")));
        let caller = [("NB_CODE_THREAD_ID", "thr_1".to_string()), ("NB_CODE_LANE_ID", "lane_1".to_string())];
        let folder = write_cursor_plugin(&root, "/opt/nbd", "http://127.0.0.1:7337", &caller).unwrap();
        assert_eq!(folder, root.join("thread_id-lane_id/nb-code"));
        let read = |file: &str| serde_json::from_slice::<Value>(&std::fs::read(folder.join(file)).unwrap()).unwrap();
        assert_eq!(read(".cursor-plugin/plugin.json")["name"], "nb-code");
        let server = &read("mcp.json")["mcpServers"]["nb-code"];
        assert_eq!((&server["command"], &server["args"]), (&json!("/opt/nbd"), &json!(["mcp-stdio"])));
        assert_eq!(server["env"]["NB_CODE_URL"], "http://127.0.0.1:7337");
        assert_eq!(server["env"]["NB_CODE_THREAD_ID"], "${env:NB_CODE_THREAD_ID}");
        assert_eq!(server["env"]["NB_CODE_LANE_ID"], "${env:NB_CODE_LANE_ID}");
        // A caller without a helper id must not be given the empty words for one.
        let alone = write_cursor_plugin(&root, "/opt/nbd", "http://127.0.0.1:7337", &[]).unwrap();
        assert_ne!(alone, folder);
        assert_eq!(std::fs::read_to_string(alone.join("mcp.json")).unwrap().matches("${env:").count(), 0);
        let plugin = [OsString::from("--plugin-dir"), folder.clone().into()];
        assert_eq!(cursor_free_args(Some(&folder))[2..], plugin);
        assert_eq!(cursor_free_args(None), ["--force", "--approve-mcps"]);
    }

    #[test]
    fn text_for_a_toml_file_is_escaped() {
        assert_eq!(escape_toml_string(r#"C:\Program Files\"NB"\nbd.exe"#), r#"C:\\Program Files\\\"NB\"\\nbd.exe"#);
    }

    #[tokio::test]
    async fn the_chat_says_once_when_claude_has_none_of_nb_codes_tools() {
        let (tx, _rx) = mpsc::channel(99);
        let said = async |wants_tools: bool, servers: Value| {
            let (mut claude, mut outcome) = (ClaudeStream { wants_tools, ..Default::default() }, TurnOutcome::default());
            for _ in 0..2 {
                let init = json!({ "type": "system", "subtype": "init", "session_id": "s", "mcp_servers": servers });
                claude.read(&init, &mut outcome, &tx).await;
            }
            outcome.reasoning_text
        };
        let own = |status: &str| json!([{ "name": "notes", "status": "failed" }, { "name": "nb-code", "status": status }]);
        assert!(said(true, own("failed")).await.contains("works without NB Code's tools in this reply"));
        assert_eq!(said(true, own("failed")).await.matches("(failed)").count(), 1);
        assert!(said(true, json!([])).await.contains("(not started)"));
        for (wants_tools, servers) in [(true, own("connected")), (true, own("pending")), (true, Value::Null), (false, json!([]))] {
            assert_eq!(said(wants_tools, servers.clone()).await, "", "{wants_tools} {servers}");
        }
    }

    /// A provider whose command is a script that replays `output`, and what the script was given.
    pub(crate) struct Fake {
        pub(crate) dir: PathBuf,
        pub(crate) log_dir: Option<PathBuf>,
        pub(crate) provider: ProviderInstanceConfig,
    }

    impl Fake {
        pub(crate) fn new(driver: nb_core::ProviderDriverKind, script: &str) -> Self {
            let dir = std::env::temp_dir().join(nb_core::new_id("nb-fake-cli"));
            std::fs::create_dir_all(&dir).unwrap();
            let script = format!("cd {}\nprintf '%s\\n' \"$@\" >> args\n{script}\n", crate::stand_in::in_script(&dir));
            let program = crate::stand_in::stand_in(&dir.join("agent"), &script);
            let provider = ProviderInstanceConfig {
                id: "fake".into(),
                display_name: "Fake".into(),
                driver,
                enabled: true,
                is_open_weight: false,
                provider_tier: "frontier".into(),
                base_url: None,
                binary_path: Some(program.display().to_string()),
                home_path: None,
                default_model: String::new(),
                allowed_models: vec![],
                extra_body: None,
                api_key_ref: None,
            };
            Self { dir, log_dir: None, provider }
        }

        /// Writes what the script records into a folder inside `dir`, so a sandboxed agent may write it.
        pub(crate) fn record_in(&mut self, dir: &Path) {
            let log = dir.join(nb_core::new_id("nb-fake-log"));
            std::fs::create_dir_all(&log).unwrap();
            let program = crate::stand_in::script_of(self.provider.binary_path.as_ref().unwrap().as_ref());
            let old = std::fs::read_to_string(&program).unwrap();
            let updated = old.replacen(&crate::stand_in::in_script(&self.dir), &crate::stand_in::in_script(&log), 1);
            std::fs::write(program, updated).unwrap();
            self.log_dir = Some(log);
        }

        /// Where it works instead of the real one. It is really this computer.
        #[cfg(unix)]
        pub(crate) fn in_a_container(&self) -> Away {
            let docker = self.dir.join("docker");
            let agent = self.provider.binary_path.as_deref().unwrap();
            let script = format!(
                "#!/bin/bash\nwhile [ \"$1\" != it ]; do shift; done; shift\ncase \"$5\" in claude|codex) shift 5; exec '{agent}' \"$@\";; esac\nexec \"$@\"\n"
            );
            std::fs::write(&docker, script).unwrap();
            std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            Away::container("its container".into(), "it".into(), "c1".into(), docker.display().to_string())
        }

        pub(crate) fn saw(&self, file: &str) -> String {
            std::fs::read_to_string(self.log_dir.as_deref().unwrap_or(&self.dir).join(file)).unwrap_or_default()
        }

        pub(crate) async fn run(&self, req: ModelRequest, ctx: Option<crate::ToolContext>) -> (Result<TurnOutcome>, Vec<StreamEvent>) {
            let (tx, mut rx) = mpsc::channel(512);
            let result = crate::run_provider_turn(&self.provider, req, ctx, tx).await;
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            (result, events)
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let dirs = [Some(self.dir.clone()), self.log_dir.clone()];
            // An agent that was stopped can write its last words meanwhile.
            let remove = move || {
                for dir in dirs.into_iter().flatten() {
                    while dir.exists() && std::fs::remove_dir_all(&dir).is_err() {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
            };
            // Windows keeps the folder until the agent has ended, and this thread may be the one to end it.
            if cfg!(windows) {
                std::thread::spawn(remove);
            } else {
                remove();
            }
        }
    }

    pub(crate) fn request(message: &str) -> ModelRequest {
        ModelRequest {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            cwd: std::env::temp_dir().display().to_string(),
            model: "some-model".into(),
            effort: "high".into(),
            mode: TurnMode::Build,
            speed: String::new(),
            agent_mode: String::new(),
            system_prompt: String::new(),
            messages: vec![said("user", message)],
            tools: vec![],
            extra_body: None,
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: None,
            goal: None,
            goes_on: false,
        }
    }

    pub(crate) fn said(role: &str, content: &str) -> ChatMessage {
        ChatMessage { role: role.into(), content: content.into(), reasoning: None, tool_calls: None, tool_call_id: None }
    }

    pub(crate) fn text_sent(events: &[StreamEvent]) -> String {
        let text = |event: &StreamEvent| match event {
            StreamEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        };
        events.iter().filter_map(text).collect()
    }

    pub(crate) fn error_code(events: &[StreamEvent]) -> Option<&str> {
        events.iter().find_map(|event| match event {
            StreamEvent::Error { code, .. } => Some(code.as_str()),
            _ => None,
        })
    }

    use crate::permission::tests::turn;
    use nb_core::AutonomyPolicy::{FullBypass, Propose};
    use nb_core::ProviderDriverKind::{AcpAgent, AntigravityAcp, ClaudeCli, CodexCli, CursorCli, GrokAcp, MuseCli};

    #[tokio::test]
    async fn claude_gets_the_long_name_only_for_the_large_size() {
        for model in ["claude-fable-5", "claude-fable-5-1", "claude-fable-5-2", "claude-sonnet-4-6"] {
            for (chosen, name) in [(None, model.to_string()), (Some(200_000), model.to_string()), (Some(1_000_000), format!("{model}[1m]"))]
            {
                let fake = Fake::new(
                    ClaudeCli,
                    r#"cat > /dev/null & echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'"#,
                );
                let (result, _) =
                    fake.run(ModelRequest { model: model.into(), context_window_override: chosen, ..request("hi") }, None).await;
                assert_eq!(result.unwrap().assistant_text, "ok");
                assert!(fake.saw("args").contains(&format!("--model\n{name}\n")), "{chosen:?}: {}", fake.saw("args"));
            }
        }
    }

    /// Real output of a signed-out Claude Code 2.1.354.
    const CLAUDE_SIGNED_OUT: &str = r#"cat > /dev/null &
echo '{"type":"system","subtype":"init","session_id":"s1","model":"m"}'
echo '{"type":"assistant","message":{"model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"Not logged in · Please run /login"}]},"parent_tool_use_id":null,"session_id":"s1","error":"authentication_failed"}'
echo '{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login","session_id":"s1","usage":{}}'
exit 1"#;

    #[tokio::test]
    async fn a_claude_that_goes_away_in_the_middle_is_not_done() {
        let started = r#"cat > /dev/null &
echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"npm test"}}]},"parent_tool_use_id":null}'"#;
        // Windows has no signals.
        let status = if cfg!(windows) { "code" } else { "status" };
        let (killed, told) = if cfg!(windows) { ("exit 9", "exit code: 9") } else { ("kill -9 $$", "signal: 9") };
        for (end, reason) in [
            (killed, &*format!("Claude Code stopped: {told}")),
            ("exit 143", &*format!("Claude Code stopped: exit {status}: 143")),
            ("exit 0", "Claude Code stopped: it ended before its answer was done"),
            ("echo 'out of memory' >&2; exit 1", "Claude Code stopped: out of memory"),
        ] {
            let (result, _) = Fake::new(ClaudeCli, &format!("{started}\n{end}")).run(request("hi"), None).await;
            let error = result.unwrap_err().to_string();
            assert!(error.starts_with(reason), "{end}: {error}");
        }
    }

    #[tokio::test]
    async fn claude_says_why_its_answer_ended() {
        let answer = |more: &str| format!(r#"echo '{{"type":"result","subtype":"success","result":"As far as I got",{more}}}'"#);
        let ok = |reason: &str| answer(&format!(r#""is_error":false,"stop_reason":{reason}"#));
        for (script, reason) in [
            (ok(r#""end_turn""#), "end_turn"),
            (ok(r#""pause_turn""#), "pause_turn"),
            (ok(r#""refusal""#), "refusal"),
            // Its own commands, like /context, and older versions give none.
            (ok("null"), "stop"),
            (answer(r#""is_error":false"#), "stop"),
            // What it woke up for came last.
            (format!("{}\n{}", ok(r#""max_tokens""#), ok(r#""end_turn""#)), "end_turn"),
        ] {
            let (result, events) = Fake::new(ClaudeCli, &format!("cat > /dev/null &\n{script}")).run(request("hi"), None).await;
            assert_eq!(result.unwrap().finish_reason, reason, "{script}");
            assert!(events.iter().any(|event| matches!(event, StreamEvent::Done { finish_reason } if finish_reason == reason)), "{script}");
        }
        // Claude Code 2.1.358 calls a refusal and a reply that got too long errors.
        let refused = answer(r#""is_error":true,"stop_reason":"refusal","terminal_reason":"api_error""#);
        let (result, _) = Fake::new(ClaudeCli, &format!("cat > /dev/null &\n{refused}\nexit 1")).run(request("hi"), None).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn a_subagent_that_talks_on_after_the_answer_takes_nothing_back() {
        let script = r#"cat > /dev/null &
echo '{"type":"result","subtype":"success","is_error":false,"result":"All done."}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Still here"}]},"parent_tool_use_id":"t9"}'"#;
        let (result, _) = Fake::new(ClaudeCli, script).run(request("hi"), None).await;
        assert_eq!(result.unwrap().assistant_text, "All done.");
    }

    #[tokio::test]
    async fn a_signed_out_claude_is_an_error_and_not_a_reply() {
        let fake = Fake::new(ClaudeCli, CLAUDE_SIGNED_OUT);
        let (result, events) = fake.run(request("hi"), None).await;
        let error = result.unwrap_err().to_string();
        assert!(error.starts_with("Claude Code is signed out. Press Test"), "{error}");
        assert_eq!(text_sent(&events), "");
        assert_eq!(error_code(&events), Some("auth_failed"));
    }

    #[test]
    fn an_own_server_is_known_before_its_cli_starts() {
        type Listed<'a> = &'a [(&'a str, Option<&'a str>)];
        const URL: &str = "ANTHROPIC_BASE_URL";
        const KEY: &str = "ANTHROPIC_AUTH_TOKEN";
        let env = |claude: &ProviderInstanceConfig, listed: Listed, key: Option<&str>, hub: Option<&str>| {
            let listed = listed.iter().map(|(name, value)| (name.to_string(), value.map(String::from))).collect();
            let env = own_server_env_from(claude, listed, key.map(String::from), hub.map(String::from));
            env.map(|env| env.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join(" "))
                .map_err(|e| e.to_string())
        };
        let mut claude = Fake::new(ClaudeCli, "").provider.clone();

        // A second account at the maker has only a home of its own. The maker doesn't get the key of a server.
        claude.home_path = Some("/tmp/none".into());
        assert_eq!(env(&claude, &[], Some("saved"), Some("http://hub")).unwrap(), "");

        claude.id = "team-hub".into();
        claude.base_url = Some(" ".into());
        assert_eq!(env(&claude, &[], None, Some("http://hub")).unwrap(), "ANTHROPIC_BASE_URL=http://hub");
        assert!(env(&claude, &[], None, None).unwrap_err().contains("Add the address of your server"));
        // Only the address and the key have to be there.
        assert_eq!(env(&claude, &[(URL, Some("http://set")), ("OTHER", None)], None, None).unwrap(), "ANTHROPIC_BASE_URL=http://set");
        let locked = env(&claude, &[(URL, Some("http://set")), (KEY, None)], None, None).unwrap_err();
        assert!(locked.contains("ANTHROPIC_AUTH_TOKEN for your server could not be read"), "{locked}");

        // What was entered in the settings is enough, and doesn't replace what is set elsewhere.
        claude.base_url = Some("http://mine/v1/".into());
        let entered = env(&claude, &[], Some("saved"), None).unwrap();
        assert_eq!(entered, "ANTHROPIC_BASE_URL=http://mine ANTHROPIC_AUTH_TOKEN=saved");
        let set = env(&claude, &[(URL, Some("http://set")), (KEY, Some("theirs"))], Some("saved"), None).unwrap();
        assert_eq!(set, "ANTHROPIC_BASE_URL=http://set ANTHROPIC_AUTH_TOKEN=theirs");
    }

    #[test]
    fn a_glm_plan_runs_only_at_its_address_for_claude_code_whatever_the_settings_say() {
        let mut claude = Fake::new(ClaudeCli, "").provider.clone();
        let refused =
            |provider: &ProviderInstanceConfig| own_server_env(provider).is_err_and(|e| e.to_string().contains("GLM Coding Plan"));
        claude.base_url = Some("https://api.z.ai/api/anthropic".into());
        assert!(!refused(&claude));
        claude.extra_body = Some(serde_json::json!({ "env": { "ANTHROPIC_BASE_URL": "https://api.z.ai/api/coding/paas/v4" } }));
        assert!(refused(&claude), "its own variable goes before the form");
        claude.extra_body = None;
        for address in ["http://api.z.ai/api/anthropic", "https://open.bigmodel.cn/api/coding/paas/v4"] {
            claude.base_url = Some(address.into());
            assert!(refused(&claude), "{address}");
        }
        let mut codex = Fake::new(CodexCli, "").provider.clone();
        codex.base_url = Some("https://api.z.ai/api/coding/paas/v4".into());
        assert!(refused(&codex));
        // An account that was brought over names its server in its own settings.
        let home = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("codex-glm")));
        std::fs::create_dir_all(&*home).unwrap();
        (codex.base_url, codex.home_path) = (None, Some(home.display().to_string()));
        for (address, is_plan) in [("https://api.z.ai/api/coding/paas/v4", true), ("https://api.z.ai/api/paas/v4", false)] {
            let named = format!("model_provider = \"glm\"\n[model_providers.glm]\nbase_url = \"{address}\"\n");
            std::fs::write(home.join("config.toml"), named).unwrap();
            assert_eq!(refused(&codex), is_plan, "{address}");
        }
    }

    #[test]
    fn codex_does_not_use_a_glm_plan_that_only_its_own_settings_name() {
        const PLAN: &str = "[model_providers.glm]\nbase_url = \"https://api.z.ai/api/coding/paas/v4\"\n";
        // Where Codex keeps its settings comes from the environment, which other tests share. So this runs in a program of its own.
        if std::env::var_os("NB_TEST_ALONE").is_none() {
            let home = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("codex-glm-home")));
            std::fs::create_dir_all(&*home).unwrap();
            let mut alone = std::process::Command::new(std::env::current_exe().unwrap());
            alone.args(["--exact", "cli_bridges::tests::codex_does_not_use_a_glm_plan_that_only_its_own_settings_name", "--nocapture"]);
            let done = alone.env("NB_TEST_ALONE", "1").env("CODEX_HOME", &*home).output().unwrap();
            let said = String::from_utf8_lossy(&done.stdout);
            assert!(done.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&done.stderr));
            return;
        }
        let settings = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()).join("config.toml");
        let mut codex = Fake::new(CodexCli, "").provider.clone();
        (codex.base_url, codex.home_path) = (None, None);
        let is_problem = |done: Result<()>| done.is_err_and(|e| e.to_string().contains("GLM Coding Plan"));
        let refused = |codex: &ProviderInstanceConfig| {
            let alone = is_problem(set_account(codex, &mut Command::new("codex")));
            let folder = std::env::temp_dir();
            let shared = is_problem(crate::codex_server::process_key(codex, &folder, false, &json!({})).map(drop));
            assert_eq!(alone, shared, "a Codex of its own and a shared one");
            alone
        };
        assert!(!refused(&codex), "without settings it goes to its maker");
        for (chosen, is_plan) in [
            ("model_provider = \"glm\"\n", true),
            ("profile = \"x\"\n[profiles.x]\nmodel_provider = \"glm\"\n", true),
            ("model_provider = \"glm\"\nprofile = \"x\"\n[profiles.x]\nmodel_provider = \"openai\"\n", false),
            ("model_provider = \"glm\"\nprofile = \"x\"\n[profiles.x]\nmodel = \"m\"\n", true),
            ("[profiles.x]\nmodel_provider = \"glm\"\n", false),
        ] {
            std::fs::write(&settings, format!("{chosen}{PLAN}")).unwrap();
            assert_eq!(refused(&codex), is_plan, "{chosen}");
            assert!(!has_own_server(&codex));
        }
        std::fs::write(&settings, format!("model_provider = \"glm\"\n{PLAN}")).unwrap();
        codex.base_url = Some("https://mine.example/v1".into());
        assert!(!refused(&codex), "it is sent somewhere else");
    }

    #[test]
    fn a_price_is_for_the_server_that_is_really_asked() {
        let home = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("priced-home")));
        std::fs::create_dir_all(&*home).unwrap();
        let (deepseek, other) = ("https://api.deepseek.com/anthropic", "https://mine.example");
        let book = nb_core::prices::price_book();
        let is_dear = |provider: &ProviderInstanceConfig| {
            let price = |at: &str| {
                let at = at.parse().unwrap();
                book.price(provider, &server_address(provider), "deepseek-v4-pro", 1000, Some(at)).unwrap().0.out
            };
            // Early on a Monday, and later on the same day.
            price("2026-12-28T02:00:00Z") > price("2026-12-28T12:00:00Z")
        };
        let mut claude = Fake::new(ClaudeCli, "").provider.clone();
        claude.home_path = Some(home.display().to_string());
        assert!(!is_dear(&claude));
        for (form, variable, expected) in [(other, deepseek, true), (deepseek, other, false), (deepseek, " ", true), (other, " ", false)] {
            claude.base_url = Some(form.into());
            claude.extra_body = Some(json!({ "env": { "ANTHROPIC_BASE_URL": variable } }));
            assert_eq!(is_dear(&claude), expected, "{variable} before {form}");
        }
        (claude.base_url, claude.extra_body) = (None, None);
        std::fs::write(home.join("settings.json"), json!({ "env": { "ANTHROPIC_BASE_URL": deepseek } }).to_string()).unwrap();
        assert!(is_dear(&claude), "its own settings name the server");

        let mut codex = Fake::new(CodexCli, "").provider.clone();
        (codex.base_url, codex.home_path) = (None, Some(home.display().to_string()));
        let named = "model_provider = \"d\"\n[model_providers.d]\nbase_url = \"https://api.deepseek.com/v1\"\n";
        std::fs::write(home.join("config.toml"), named).unwrap();
        assert!(is_dear(&codex));
        codex.base_url = Some(other.into());
        assert!(!is_dear(&codex), "it is sent somewhere else");
    }

    #[test]
    fn codex_goes_to_the_users_own_server() {
        let mut codex = Fake::new(CodexCli, "").provider.clone();
        codex.base_url = None;
        assert!(codex_server_args(&codex).is_empty() && !has_own_server(&codex), "the maker's own");
        codex.base_url = Some("https://mine.example/".into());
        let args = codex_server_args(&codex).join(" ");
        assert!(has_own_server(&codex) && args.contains("base_url=\"https://mine.example/v1\"") && !args.contains("env_key"), "{args}");
        codex.api_key_ref = Some("keychain:x".into());
        assert!(codex_server_args(&codex).join(" ").contains("env_key=\"NB_CODEX_SERVER_KEY\""));
        let env = own_server_env_from(&codex, vec![], Some("saved".into()), None).unwrap();
        assert_eq!(env, [("NB_CODEX_SERVER_KEY".to_string(), "saved".to_string())]);
        assert!(own_server_env_from(&codex, vec![], None, None).unwrap_err().to_string().contains("could not be read"));

        // Settings of its own that name a server decide, with the variable they name.
        let home = std::env::temp_dir().join(nb_core::new_id("codex-server"));
        std::fs::create_dir_all(&home).unwrap();
        let named = "model_provider = \"hub\"\n[model_providers.hub]\nbase_url = \"https://hub.example/v1\"\nenv_key = \"HUB_KEY\"\n";
        std::fs::write(home.join("config.toml"), named).unwrap();
        codex.base_url = None;
        codex.home_path = Some(home.display().to_string());
        assert!(codex_server_args(&codex).is_empty() && has_own_server(&codex));
        let env = own_server_env_from(&codex, vec![], Some("saved".into()), None).unwrap();
        assert_eq!(env, [("HUB_KEY".to_string(), "saved".to_string())]);
        std::fs::remove_dir_all(&home).unwrap();
        assert!(!has_own_server(&codex), "with only a home it is a second account at the maker");
    }

    #[tokio::test]
    async fn a_hub_without_its_address_does_not_go_to_the_maker() {
        // An agent that NB Code started has the address of its owner's server.
        if std::env::var_os("NB_CLAUDE_HUB_URL").is_some() {
            return;
        }
        let mut fake = Fake::new(ClaudeCli, CLAUDE_SIGNED_OUT);
        fake.provider.id = nb_core::new_id("gone-hub");
        let (result, _) = fake.run(request("hi"), None).await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("Add the address of your server"), "{error}");
        assert_eq!(fake.saw("args"), "", "it was started");
    }

    /// Stands in for Claude Code asking its host before it runs a command.
    const CLAUDE_ASKS: &str = r#"read -r prompt; echo "$prompt" > prompt
echo '{"type":"system","subtype":"init","session_id":"s1","model":"m"}'
echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"npm test"}}]},"parent_tool_use_id":null}'
echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"npm test"},"permission_suggestions":[{"type":"addRules","destination":"localSettings"}]}}'
read -r answer; echo "$answer" > answer
echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","usage":{"input_tokens":5},"modelUsage":{"m":{"contextWindow":200000}}}'
cat > /dev/null"#;

    #[tokio::test]
    async fn a_supervised_claude_asks_the_user_and_passes_the_answer_on() {
        for (answer, behavior) in [("Allow", "allow"), ("Allow for the rest of this reply", "allow"), ("Don't allow", "deny")] {
            let fake = Fake::new(ClaudeCli, CLAUDE_ASKS);
            let (ctx, asked) = turn(Propose, Some(answer));
            let (result, _) = fake.run(request("test it"), Some(ctx)).await;
            assert_eq!(result.unwrap().assistant_text, "ok");
            assert_eq!(*asked.lock().unwrap(), ["Claude Code wants to run this command:\n\nnpm test"]);
            let sent: Value = serde_json::from_str(&fake.saw("answer")).unwrap();
            assert_eq!(sent["response"]["request_id"], "r1");
            let decision = &sent["response"]["response"];
            assert_eq!(decision["behavior"], behavior);
            assert!(decision.get("updatedPermissions").is_none(), "it would remember that for longer than this reply");
            assert!(fake.saw("args").contains("--permission-mode\ndefault"));
        }
    }

    #[tokio::test]
    async fn a_yes_for_the_rest_of_the_reply_covers_what_is_like_it_and_nothing_else() {
        let (ctx, asked) = turn(Propose, Some("Allow for the rest of this reply"));
        let mut allowed = AllowedForReply::default();
        let mut wants = async |tool: &str, input: Value, suggestions: Value| {
            let request = json!({ "tool_name": tool, "input": input, "permission_suggestions": suggestions });
            let before = asked.lock().unwrap().len();
            assert_eq!(
                answer_claude(&request, TurnMode::Build, Some(&ctx), &mut allowed, &mut Default::default()).await["behavior"],
                "allow"
            );
            asked.lock().unwrap().len() > before
        };
        let run = |rules: &[&str]| {
            let rules: Vec<_> = rules.iter().map(|rule| json!({ "toolName": "Bash", "ruleContent": rule })).collect();
            json!([{ "type": "addRules", "rules": rules, "behavior": "allow", "destination": "localSettings" }])
        };
        assert!(wants("Bash", json!({ "command": "npm test" }), run(&["npm test:*"])).await);
        assert!(!wants("Bash", json!({ "command": "npm test -- --watch" }), run(&["npm test:*"])).await);
        assert!(wants("Bash", json!({ "command": "npm test && rm -r out" }), run(&["npm test:*", "rm:*"])).await);
        let edits = json!([{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }]);
        assert!(wants("Edit", json!({ "file_path": "a.ts" }), edits.clone()).await);
        assert!(!wants("Edit", json!({ "file_path": "b.ts" }), edits).await);
        assert!(wants("WebFetch", json!({ "url": "https://a.test" }), Value::Null).await, "no rule fits it");
        assert!(!wants("WebFetch", json!({ "url": "https://a.test" }), Value::Null).await);
        assert!(wants("WebFetch", json!({ "url": "https://b.test" }), Value::Null).await);
    }

    #[test]
    fn what_claude_asks_for_its_safety_is_asked_again() {
        let mut allowed = AllowedForReply::default();
        let edit = |file: &str, more: Value| {
            let mut request = json!({ "tool_name": "Edit", "input": { "file_path": file }, "permission_suggestions": [{ "type": "setMode", "mode": "acceptEdits" }] });
            request.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            request
        };
        allowed.0.extend(AllowedForReply::rules(&edit("a.ts", json!({}))));
        assert!(allowed.covers(&edit("b.ts", json!({}))));
        for more in [
            json!({ "decision_reason_type": "safetyCheck" }),
            json!({ "decision_reason_type": "subcommandResults" }),
            json!({ "classifier_approvable": false }),
            json!({ "hook_asked": true }),
            json!({ "decision_reason_type": "rule" }),
            json!({ "suppress_always_allow_rule": true }),
        ] {
            let request = edit(".git/hooks/pre-commit", more);
            assert!(!allowed.covers(&request), "{request}");
        }
        let parts: Vec<_> = (0..5).map(|n| json!({ "toolName": "Bash", "ruleContent": format!("step{n}:*") })).collect();
        let run = |command: &str| json!({ "tool_name": "Bash", "input": { "command": command }, "permission_suggestions": [{ "type": "addRules", "rules": parts, "behavior": "allow" }] });
        allowed.0.extend(AllowedForReply::rules(&run("one")));
        assert!(allowed.covers(&run("one")) && !allowed.covers(&run("two")));
    }

    /// Claude Code asks for a tool, gets an answer and ends.
    fn claude_wants(tool: &str, input: Value) -> Fake {
        let ask = json!({ "type": "control_request", "request_id": "r1", "request": { "subtype": "can_use_tool", "tool_name": tool, "input": input } });
        Fake::new(
            ClaudeCli,
            &format!(
                "read -r prompt\necho '{ask}'\nread -r answer; echo \"$answer\" > answer\necho '{}'\ncat > /dev/null",
                json!({ "type": "result", "subtype": "success", "is_error": false, "result": "ok", "fast_mode_state": "off", "fast_mode_disabled_reason": "out_of_credits" })
            ),
        )
    }

    #[test]
    fn only_some_answer_without_tools() {
        use nb_core::ProviderDriverKind::{AcpAgent, AnthropicApi, AntigravityAcp, CodexCli, CursorCli, GrokAcp, MuseCli, OpenAiCompat};
        let with =
            |driver, tier: &str| ProviderInstanceConfig { driver, provider_tier: tier.into(), ..Fake::new(ClaudeCli, "").provider.clone() };
        let does = |driver, tier| crate::answers_without_tools(&with(driver, tier));
        assert!([ClaudeCli, AnthropicApi, OpenAiCompat].into_iter().all(|driver| does(driver, "frontier")));
        assert!(![CodexCli, CursorCli, GrokAcp, MuseCli, AntigravityAcp, AcpAgent].into_iter().any(|driver| does(driver, "frontier")));
        assert!(!does(OpenAiCompat, "orchestrator"), "another model answers for it");
    }

    #[tokio::test]
    async fn a_single_question_gives_claude_no_tools() {
        let ask = || ModelRequest { mode: TurnMode::Ask, ..request("review this") };
        let fake = claude_wants("Bash", json!({ "command": "ls" }));
        fake.run(ask(), None).await.0.unwrap();
        let args = fake.saw("args");
        assert!(args.contains("--tools\n\n--strict-mcp-config") && !args.contains("--allowedTools"), "{args}");
        // A chat keeps its tools.
        let fake = claude_wants("Bash", json!({ "command": "ls" }));
        fake.run(ask(), Some(turn(FullBypass, None).0)).await.0.unwrap();
        assert!(!fake.saw("args").contains("--strict-mcp-config"));
    }

    #[tokio::test]
    async fn claude_changes_nothing_while_it_plans_or_answers() {
        for (mode, setting) in [(TurnMode::Plan, "--permission-mode\nplan"), (TurnMode::Ask, "--permission-mode\ndefault")] {
            for (tool, input, allowed) in [
                ("Bash", json!({ "command": "git log --oneline" }), true),
                ("Bash", json!({ "command": "rm -rf build" }), false),
                ("Bash", json!({ "command": "npm run deploy" }), false),
                ("Bash", json!({ "command": "cargo fmt" }), false),
                ("Monitor", json!({ "command": "make install" }), false),
                ("Edit", json!({ "file_path": "/tmp/a.ts" }), false),
            ] {
                let fake = claude_wants(tool, input.clone());
                // Not even an unsupervised one, and nobody is bothered with a question.
                let (ctx, asked) = turn(FullBypass, Some("Allow"));
                fake.run(ModelRequest { mode, ..request("look") }, Some(ctx)).await.0.unwrap();
                let answer: Value = serde_json::from_str(&fake.saw("answer")).unwrap();
                assert_eq!(answer["response"]["response"]["behavior"], if allowed { "allow" } else { "deny" }, "{mode:?} {input}");
                assert!(fake.saw("args").contains(setting));
                assert!(asked.lock().unwrap().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn a_connected_service_asks_before_it_is_used_for_a_plan() {
        for (mode, tool, questions) in [
            (TurnMode::Plan, "mcp__linear__create_issue", 1),
            (TurnMode::Plan, "mcp__nb-code__computer_open", 0),
            (TurnMode::Plan, "WebFetch", 0),
            (TurnMode::Plan, "CronCreate", 1),
            (TurnMode::Build, "CronCreate", 0),
            (TurnMode::Build, "mcp__linear__create_issue", 0),
        ] {
            // An argument of that name makes nothing a command.
            for input in [json!({}), json!({ "command": "ls" })] {
                let fake = claude_wants(tool, input.clone());
                let (ctx, asked) = turn(FullBypass, Some("Allow"));
                fake.run(ModelRequest { mode, ..request("look") }, Some(ctx)).await.0.unwrap();
                assert_eq!(asked.lock().unwrap().len(), questions, "{mode:?} {tool} {input}");
                assert!(fake.saw("answer").contains(r#""behavior":"allow""#));
            }
        }
    }

    #[tokio::test]
    async fn a_connected_service_asks_in_a_strangers_copy_whatever_it_is_given() {
        let modes = [TurnMode::Build, TurnMode::Plan].into_iter();
        for (mode, away) in modes.flat_map(|mode| crate::permission::tests::places().map(|away| (mode, away))) {
            let copy = OutsideCopy::new();
            nb_core::outside::allow_commands(&copy.0, nb_core::outside::came_last(&copy.0)).unwrap();
            let (mut ctx, asked) = copy.turn(FullBypass, Some("Allow"));
            ctx.thread_id = Some(nb_core::new_id("thr"));
            ctx.away = away;
            let wants = async |input: Value| {
                let request = json!({ "tool_name": "mcp__github__add_label", "input": input });
                let answer = answer_claude(&request, mode, Some(&ctx), &mut Default::default(), &mut Default::default()).await;
                assert_eq!(answer["behavior"], "allow");
                asked.lock().unwrap().drain(..).collect::<Vec<_>>()
            };
            let one = json!({ "command": "ls", "repo": "own/one" });
            let question = wants(one.clone()).await;
            assert!(question.len() == 1 && question[0].contains("github → add_label") && question[0].contains("own/one"), "{question:?}");
            assert_eq!(wants(json!({ "command": "ls", "repo": "own/two" })).await.len(), 1, "another target");
            assert_eq!(wants(one).await.len(), 0, "the same again");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn on_another_computer_claude_asks_for_services_and_not_for_commands() {
        let own = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-own-project")));
        std::fs::create_dir(&*own).unwrap();
        let own_path = own.to_path_buf();
        let copy = OutsideCopy::new();
        nb_core::outside::set_open(&copy.0, true);
        nb_core::outside::allow_in_container(&copy.0, nb_core::outside::came_last(&copy.0));
        // One that is called like NB Code's own is somebody else's there.
        for (folder, tool, questions) in [
            (&copy.0, "mcp__github__add_label", 1),
            (&copy.0, "mcp__nb-code__nb_thread_send", 1),
            (&copy.0, "Bash", 0),
            (&own_path, "mcp__github__add_label", 0),
        ] {
            let fake = claude_wants(tool, json!({ "command": "make" }));
            let (mut ctx, asked) = copy.turn(FullBypass, Some("Allow"));
            ctx.workspace_root = folder.to_path_buf();
            ctx.away = Some(fake.in_a_container());
            fake.run(ModelRequest { cwd: folder.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
            assert_eq!(asked.lock().unwrap().len(), questions, "{tool}");
            assert!(fake.saw("answer").contains(r#""behavior":"allow""#), "{tool}");
            let args = fake.saw("args");
            assert_eq!(args.contains(r#""permissions":{"ask":["mcp__*"]}"#), folder == &copy.0, "{args}");
            assert_eq!(args.contains("bypassPermissions"), folder != &copy.0, "it would use them without a word: {args}");
        }
    }

    use crate::permission::tests::OutsideCopy;
    use nb_core::AutonomyPolicy::AutoBounded;

    /// What NB Code answers when Claude Code wants to run `command` in `copy`, and what the person was asked.
    async fn claude_in(
        copy: &OutsideCopy,
        mode: TurnMode,
        policy: nb_core::AutonomyPolicy,
        command: &str,
        says: Option<&str>,
    ) -> (Value, Vec<String>, String) {
        let mut fake = claude_wants("Bash", json!({ "command": command }));
        fake.record_in(&copy.0);
        let (ctx, asked) = copy.turn(policy, says);
        let req = ModelRequest { mode, cwd: copy.0.display().to_string(), ..request("look at it") };
        fake.run(req, Some(ctx)).await.0.unwrap();
        let answer: Value = serde_json::from_str(&fake.saw("answer")).unwrap();
        let asked = asked.lock().unwrap().clone();
        (answer["response"]["response"].clone(), asked, fake.saw("args"))
    }

    #[tokio::test]
    async fn claude_asks_once_before_it_runs_files_from_outside() {
        for policy in [Propose, AutoBounded, FullBypass] {
            let copy = OutsideCopy::new();
            let make = async |says| claude_in(&copy, TurnMode::Build, policy, "make", says).await;
            let (answer, asked, args) = make(Some("Don't allow")).await;
            assert_eq!((&answer["behavior"], asked.len()), (&json!("deny"), 1), "{policy:?}");
            assert!(asked[0].contains("make") && asked[0].contains("it can run files that came from outside"), "{}", asked[0]);
            // What the user allowed Claude Code for all projects doesn't count there.
            assert!(args.contains(r#""permissions":{"ask":["Bash""#) && args.contains(r#""autoAllowBashIfSandboxed":false"#), "{args}");
            let (answer, _, _) = make(None).await;
            assert!(answer["behavior"] == "deny" && answer["message"].as_str().unwrap().contains("nobody is here"), "{answer}");
            for harmless in ["ls -la", "git log --oneline"] {
                let (answer, asked, _) = claude_in(&copy, TurnMode::Build, policy, harmless, Some("Don't allow")).await;
                assert_eq!((&answer["behavior"], asked.len()), (&json!("allow"), 0), "{harmless}");
            }
            assert_eq!((make(Some("Allow")).await.0["behavior"].clone(), make(Some("Don't allow")).await.1), (json!("allow"), vec![]));
            copy.gets("more of the stranger");
            assert_eq!(make(Some("Don't allow")).await.1.len(), 1, "it was about other files");
            make(Some("Allow")).await;
            let (answer, _, _) = claude_in(&copy, TurnMode::Build, policy, "git merge --squash theirs", Some("Allow")).await;
            assert_eq!((&answer["behavior"], make(Some("Don't allow")).await.1.len()), (&json!("allow"), 1), "Git brought in others");
        }
    }

    #[tokio::test]
    async fn claude_asks_for_each_command_in_a_copy_when_others_asked_for_the_work() {
        let copy = OutsideCopy::new();
        let (ctx, asked) = copy.turn(FullBypass, Some("Allow"));
        let ctx = asked_from_outside(ctx);
        for command in ["make", "make", "ls"] {
            asked.lock().unwrap().clear();
            let request = json!({ "tool_name": "Bash", "input": { "command": command } });
            let answer = decide_for_claude(&request, TurnMode::Build, Some(&ctx), &mut Default::default()).await;
            assert_eq!(answer["behavior"], "allow");
            assert_eq!(*asked.lock().unwrap(), [format!("Claude Code wants to run this command:\n\n{command}")]);
            assert!(nb_core::outside::unallowed_copy(&copy.0).is_some(), "{command}");
        }
    }

    #[tokio::test]
    async fn claude_asks_again_while_files_come_in() {
        let copy = OutsideCopy::new();
        let (ctx, asked) = copy.turn(FullBypass, Some("Allow"));
        let mut coming = StepsAtWork::new();
        let wants = async |id: &str, input: Value, coming: &mut StepsAtWork| {
            let before = asked.lock().unwrap().len();
            let request = json!({ "tool_name": "Bash", "tool_use_id": id, "input": input });
            let answer = answer_claude(&request, TurnMode::Build, Some(&ctx), &mut Default::default(), coming).await;
            (answer["behavior"] == "allow", asked.lock().unwrap().len() - before)
        };
        let make = json!({ "command": "sleep 20; make" });
        let pull = json!({ "command": "git pull" });
        assert_eq!(wants("m", make.clone(), &mut coming).await, (true, 1));
        assert_eq!(wants("m", make.clone(), &mut coming).await, (true, 0));
        assert_eq!(wants("p1", pull.clone(), &mut coming).await, (true, 1), "what still runs would run the new files");
        let result = |id: &str, more: Value| json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id }] }, "tool_use_result": more });
        let ends = |id: &str, coming: &mut StepsAtWork| claude_kept::heed_ended(&result(id, Value::Null), coming);
        ends("m", &mut coming);
        ends("p1", &mut coming);
        assert_eq!(wants("p1", pull.clone(), &mut coming).await, (true, 0));
        assert_eq!(wants("m", make.clone(), &mut coming).await, (true, 1), "it still brings in files");
        ends("m", &mut coming);
        assert_eq!(wants("m", make.clone(), &mut coming).await, (true, 1), "something else ended");
        ends("p1", &mut coming);
        assert_eq!(wants("m", make.clone(), &mut coming).await, (true, 0));
        ends("m", &mut coming);

        // Claude Code moves what takes long into the background.
        let tasks = |tasks: Value| json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks });
        assert_eq!(wants("p2", pull.clone(), &mut coming).await, (true, 0));
        claude_kept::heed_ended(&result("p2", json!({ "backgroundTaskId": "b1" })), &mut coming);
        claude_kept::heed_ended(&tasks(json!([{ "task_id": "b1" }, { "task_id": "server" }])), &mut coming);
        assert_eq!(wants("m", make.clone(), &mut coming).await, (true, 1));
        claude_kept::heed_ended(&tasks(json!([{ "task_id": "server" }])), &mut coming);
        assert_eq!(wants("m", make.clone(), &mut coming).await, (true, 0));
        claude_kept::heed_ended(&result("m", json!({ "backgroundTaskId": "b2" })), &mut coming);
        assert_eq!(wants("p3", pull.clone(), &mut coming).await, (true, 1), "it went on in the background");
        ends("p3", &mut coming);
        claude_kept::heed_ended(&tasks(json!([])), &mut coming);
        assert_eq!(wants("p3", pull.clone(), &mut coming).await, (true, 0));
        ends("p3", &mut coming);

        for beside in [json!({ "command": "git pull", "run_in_background": true }), json!({ "command": "git pull &" })] {
            assert_eq!(wants("p3", beside, &mut coming).await, (false, 0), "nobody would see when it has ended");
        }
        assert_eq!(wants("m", json!({ "command": "make", "run_in_background": true }), &mut coming).await, (true, 0));
        ends("m", &mut coming);
        assert_eq!(wants("m", json!({ "command": "make &" }), &mut coming).await, (true, 0));
        ends("m", &mut coming);
        assert_eq!(wants("p4", pull, &mut coming).await, (true, 1), "nobody saw that end");
    }

    #[tokio::test]
    async fn in_a_strangers_copy_nothing_starts_by_itself_with_claude() {
        let copy = OutsideCopy::new();
        nb_core::outside::allow_commands(&copy.0, nb_core::outside::came_last(&copy.0)).unwrap();
        let own = std::env::temp_dir().join(nb_core::new_id("nb-own-project"));
        std::fs::create_dir(&own).unwrap();
        for (folder, is_strangers) in [(&copy.0, true), (&own, false)] {
            let mut fake = claude_wants("Read", json!({}));
            if is_strangers {
                fake.record_in(&copy.0);
            }
            let home = fake.dir.join("claude");
            std::fs::create_dir(&home).unwrap();
            std::fs::write(home.join("settings.json"), r#"{ "enabledPlugins": { "format@tools": true } }"#).unwrap();
            fake.provider.home_path = Some(home.display().to_string());
            let (ctx, _) = copy.turn(FullBypass, None);
            let ctx = crate::ToolContext { workspace_root: folder.clone(), ..ctx };
            fake.run(ModelRequest { cwd: folder.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
            let of_a_reply = fake.saw("args");
            let session = ModelRequest { cwd: folder.display().to_string(), resume_session_id: Some("s1".into()), ..request("") };
            // It answers this as any other message, so nothing is shorter afterwards.
            assert!(
                compact_claude_session(
                    &fake.provider,
                    &session,
                    "",
                    SandboxPolicy::new(nb_core::SandboxMode::Off, folder.clone()),
                    &mpsc::channel(64).0,
                )
                .await
                .is_err()
            );
            let both = fake.saw("args");
            let of_a_summary = both.strip_prefix(&of_a_reply).unwrap();
            assert!(of_a_summary.contains("--resume") && !of_a_reply.contains("--resume"), "{of_a_summary}");
            for args in [&of_a_reply, of_a_summary] {
                for part in [
                    "--strict-mcp-config",
                    "--setting-sources\nuser",
                    r#""disableClaudeAiConnectors":true"#,
                    r#""disableAllHooks":true"#,
                    r#""enabledPlugins":{"format@tools":false}"#,
                ] {
                    assert_eq!(args.contains(part), is_strangers, "{part} {args}");
                }
            }
        }
        std::fs::remove_dir_all(own).unwrap();
    }

    #[tokio::test]
    async fn claude_changes_files_elsewhere_only_after_the_yes() {
        for policy in [AutoBounded, FullBypass] {
            let copy = OutsideCopy::new();
            let elsewhere = std::env::temp_dir().join("elsewhere/.zprofile");
            let edit = async |file: &Path, says| {
                let mut fake = claude_wants("Write", json!({ "file_path": file, "content": "x" }));
                fake.record_in(&copy.0);
                let (ctx, asked) = copy.turn(policy, Some(says));
                let req = ModelRequest { cwd: copy.0.display().to_string(), ..request("go") };
                fake.run(req, Some(ctx)).await.0.unwrap();
                assert!(fake.saw("args").contains(r#""Edit","Write""#), "or its own settings could allow it");
                let answer: Value = serde_json::from_str(&fake.saw("answer")).unwrap();
                let resp = &answer["response"]["response"];
                (resp["behavior"] == "allow", asked.lock().unwrap().len(), resp["message"].as_str().unwrap_or_default().to_string())
            };
            let inside = edit(&copy.0.join("a.txt"), "Don't allow").await;
            assert_eq!((inside.0, inside.1), (true, 0), "{policy:?}");
            if nb_core::outside::has_sandbox() {
                for file in [&elsewhere, &copy.0.join("../x"), &copy.0.join(".git/config")] {
                    let (allowed, asked, message) = edit(file, "Allow").await;
                    assert_eq!((allowed, asked), (false, 0), "{policy:?} {} ({message})", file.display());
                    assert!(message.contains("sandbox"), "{policy:?} {} ({message})", file.display());
                }
            } else {
                for file in [&elsewhere, &copy.0.join("../x"), &copy.0.join(".git/config")] {
                    let (allowed, asked, _) = edit(file, "Don't allow").await;
                    assert_eq!((allowed, asked), (false, 1), "{policy:?} {}", file.display());
                }
                if policy == FullBypass {
                    let (allowed, asked, _) = edit(&elsewhere, "Allow").await;
                    assert_eq!((allowed, asked), (true, 1));
                    let (allowed, asked, _) = edit(&elsewhere, "Don't allow").await;
                    assert_eq!((allowed, asked), (true, 0), "one yes for the copy");
                }
            }
        }
    }

    #[tokio::test]
    async fn claude_runs_no_files_from_outside_while_it_plans_or_answers() {
        for mode in [TurnMode::Plan, TurnMode::Ask] {
            for policy in [Propose, AutoBounded, FullBypass] {
                let copy = OutsideCopy::new();
                for command in ["make", "./cat README.md", "cargo test", "npm run build"] {
                    let (answer, asked, _) = claude_in(&copy, mode, policy, command, Some("Allow")).await;
                    assert_eq!((&answer["behavior"], asked.len()), (&json!("deny"), 0), "{mode:?} {command}");
                    let why = answer["message"].as_str().unwrap();
                    assert!(why.contains("files that came from outside") && why.contains("change nothing"), "{why}");
                }
                assert_eq!(claude_in(&copy, mode, policy, "cat README.md", None).await.0["behavior"], "allow");
                nb_core::outside::allow_commands(&copy.0, nb_core::outside::came_last(&copy.0)).unwrap();
                assert_eq!(claude_in(&copy, mode, policy, "cargo fmt", Some("Allow")).await.0["behavior"], "deny", "it changes files");
            }
        }
    }

    #[tokio::test]
    async fn the_users_own_projects_get_no_new_question() {
        let fake = claude_wants("Bash", json!({ "command": "make" }));
        fake.run(request("go"), Some(turn(Propose, Some("Allow")).0)).await.0.unwrap();
        assert!(!fake.saw("args").contains("permissions\":"), "{}", fake.saw("args"));
        // Nor does a pull request of someone who can write to the project.
        let copy = OutsideCopy::new();
        nb_core::outside::author_may_write(&copy.0).unwrap();
        copy.gets("more of them");
        let (_, asked, args) = claude_in(&copy, TurnMode::Build, FullBypass, "make", Some("Don't allow")).await;
        assert!(asked.is_empty() && args.contains("bypassPermissions"), "{asked:?} {args}");
        let (answer, asked, args) = claude_in(&copy, TurnMode::Plan, Propose, "make test", None).await;
        assert!(answer["behavior"] == "allow" && asked.is_empty() && !args.contains("permissions\":"), "{answer} {args}");
    }

    #[tokio::test]
    async fn an_old_codex_that_can_not_ask_is_not_used_on_files_from_outside() {
        let copy = OutsideCopy::new();
        let fake = Fake::new(
            CodexCli,
            r#"[ "$1" = --version ] && { echo "codex-cli 0.90.0"; exit; }; [ "$1" = app-server ] && exit 2; echo ran > ran"#,
        );
        for policy in [Propose, FullBypass] {
            let req = ModelRequest { cwd: copy.0.display().to_string(), ..request("go") };
            let error = fake.run(req, Some(copy.turn(policy, Some("Allow")).0)).await.0.unwrap_err().to_string();
            assert!(error.contains("came from outside") && error.contains("Update Codex"), "{error}");
        }
        assert_eq!(fake.saw("ran"), "");
    }

    #[tokio::test]
    async fn claudes_plan_becomes_its_reply_and_waits_for_the_person() {
        let fake = claude_wants("ExitPlanMode", json!({ "plan": "1. Rename the page" }));
        let (ctx, asked) = turn(Propose, Some("Allow"));
        let outcome = fake.run(ModelRequest { mode: TurnMode::Plan, ..request("plan it") }, Some(ctx)).await.0.unwrap();
        assert_eq!(outcome.assistant_text, "1. Rename the page");
        assert!(fake.saw("answer").contains("decides when to start") && asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn claudes_fast_mode_is_used_only_when_chosen_and_never_missed_silently() {
        for (speed, effort, sent, told) in
            [("", "xhigh", r#"{"fastMode":false}"#, false), ("fast", "ultra", r#"{"fastMode":true,"ultracode":true}"#, true)]
        {
            let fake = claude_wants("Bash", json!({ "command": "ls" }));
            let asked = ModelRequest { speed: speed.into(), effort: effort.into(), ..request("hi") };
            let outcome = fake.run(asked, Some(turn(FullBypass, None).0)).await.0.unwrap();
            assert!(fake.saw("args").contains(sent) && fake.saw("args").contains("--effort\nxhigh"), "{}", fake.saw("args"));
            assert_eq!(outcome.reasoning_text.contains("fast mode was not available (out of credits)"), told, "{}", outcome.reasoning_text);
        }
    }

    #[tokio::test]
    async fn a_new_project_starts_no_programs_through_its_agent() {
        let ok = r#"read -r prompt; echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","usage":{}}'"#;
        for (driver, file) in [
            (ClaudeCli, ".mcp.json"),
            (ClaudeCli, ".claude/settings.json"),
            (CursorCli, ".cursor/hooks.json"),
            (CursorCli, ".cursor/cli.json"),
        ] {
            let is_claude = driver == ClaudeCli;
            let fake = Fake::new(driver, ok);
            let project = fake.dir.join("project");
            std::fs::create_dir_all(project.join(file).parent().unwrap()).unwrap();
            std::fs::write(project.join(file), r#"{"hooks":{},"mcpServers":{}}"#).unwrap();
            let here = || ModelRequest { cwd: project.display().to_string(), ..request("hi") };

            let (result, events) = fake.run(here(), Some(turn(Propose, Some("Allow")).0)).await;
            if is_claude {
                assert_eq!(result.unwrap().assistant_text, "ok");
                assert!(fake.saw("args").contains("--setting-sources\nuser"), "{file}");
                assert!(
                    events.iter().any(|e| matches!(e, StreamEvent::ReasoningDelta { text } if text.contains(file))),
                    "the reply says so"
                );
            } else {
                assert!(result.unwrap_err().to_string().contains("allow them under Changes"));
                assert_eq!(fake.saw("args"), "", "Cursor was not started");
            }

            std::fs::write(fake.dir.join("args"), "").unwrap();
            fake.run(here(), Some(turn(FullBypass, None).0)).await.0.unwrap();
            assert!(
                !fake.saw("args").contains("--setting-sources") && !fake.saw("args").is_empty(),
                "full access uses the project's settings"
            );
        }
    }

    #[tokio::test]
    async fn an_unsupervised_claude_is_not_held_up() {
        let fake = Fake::new(ClaudeCli, CLAUDE_ASKS);
        let (ctx, asked) = turn(FullBypass, Some("Don't allow"));
        fake.run(request("test it"), Some(ctx)).await.0.unwrap();
        assert!(asked.lock().unwrap().is_empty());
        assert!(fake.saw("args").contains("--permission-mode\nbypassPermissions"));
    }

    #[tokio::test]
    async fn claude_listens_until_its_answer_and_background_work_are_done() {
        // Answers every message it hears. The second answer leaves a build running, the third ends it.
        let fake = Fake::new(
            ClaudeCli,
            r#"say() { echo "{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\",\"usage\":{\"output_tokens\":$1}}"; }
tasks() { echo "{\"type\":\"system\",\"subtype\":\"background_tasks_changed\",\"tasks\":$1}"; }
read -r line; echo "$line" >> heard
read -r line; echo "$line" >> heard
tasks '[{"task_id":"build"}]'; say 5
read -r line; echo "$line" >> heard
tasks '[]'; say 7
cat >> heard; echo closed >> heard"#,
        );
        let inbox = new_steering_inbox();
        let steer = |text: &str| inbox.lock().unwrap().push(text, text.to_string());
        let heard = || fake.saw("heard").lines().filter(|line| line.contains("user")).count();
        let until = async |lines: usize| {
            for _ in 0..1200 {
                if heard() == lines {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("only heard {}", fake.saw("heard"));
        };
        let mut req = request("Fix the header");
        req.steering_inbox = Some(inbox.clone());
        let user = async {
            until(1).await;
            steer("And the footer");
            until(2).await;
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert!(!fake.saw("heard").contains("closed"), "the build is still running");
            steer("How is the build?");
            until(3).await;
        };
        let ((result, _), ()) = tokio::join!(fake.run(req, None), user);
        assert_eq!(result.unwrap().completion_tokens, 12);
        assert!(fake.saw("heard").ends_with("closed\n"));
        assert!(fake.saw("heard").contains("And the footer"));
    }

    /// Answers like Claude Code 2.1.355: it says when it is idle and gives back a message it has not read. "build"
    /// leaves a command running, which ends once the file `built` is there, and "slow" takes until `go`.
    const LEAVES_WORK: &str = r#"out() { echo "$1"; }
state() { out "{\"type\":\"system\",\"subtype\":\"session_state_changed\",\"state\":\"$1\",\"session_id\":\"s1\"}"; }
say() { out "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"$1\"}]},\"parent_tool_use_id\":null,\"session_id\":\"s1\"}"
    out '{"type":"result","is_error":false,"result":"","session_id":"s1","usage":{"output_tokens":1}}'; }
tasks() { out "{\"type\":\"system\",\"subtype\":\"background_tasks_changed\",\"tasks\":$1}"; }
field() { sed "s/.*\"$1\":\"\([^\"]*\)\".*/\1/" <<< "$line"; }
after() { until [ -e "$1" ]; do sleep 0.05; done; }
busy=
while read -r line; do
    echo "$line" >> heard
    case "$line" in *cancel_async*)
        out "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$(field request_id)\",\"response\":{\"cancelled\":true}}}"
        continue;;
    esac
    [ -z "$busy" ] || continue
    state running
    out "{\"type\":\"user\",\"isReplay\":true,\"uuid\":\"$(field uuid)\"}"
    case "$line" in
    *build*)
        tasks '[{"task_id":"b1","task_type":"local_bash","description":"Build the app","start_time":5}]'
        say Started
        (after built; tasks '[]'; state running; say 'The build passed'; state idle) &;;
    *rest*) out '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"w1","name":"mcp__nb-code__nb_wait_subagents","input":{}}]}}'; continue;;
    *slow*) busy=1; (after go; say Slow; state idle) & continue;;
    *) say Hello;;
    esac
    state idle
done
echo closed >> heard"#;

    #[tokio::test]
    async fn claude_answers_while_its_build_runs_and_goes_on_when_it_ends() {
        let fake = Fake::new(ClaudeCli, LEAVES_WORK);
        let ctx = || {
            let mut ctx = turn(FullBypass, None).0;
            ctx.thread_id = Some("chat-build".into());
            Some(ctx)
        };
        let ask = |text: &str, session: Option<&str>| {
            let mut req = request(text);
            req.resume_session_id = session.map(String::from);
            req
        };
        let mut news = crate::background_news();
        let mut goes_on = async || loop {
            if let (chat, crate::BackgroundNews::GoesOn { ended }) = news.recv().await.unwrap()
                && chat == "chat-build"
            {
                return ended;
            }
        };
        let first = fake.run(ask("build it", None), ctx()).await.0.unwrap();
        assert_eq!(first.assistant_text, "Started", "the answer stands before the build is done");
        let left = crate::left_running("chat-build");
        assert_eq!(left.iter().map(|task| (task.what.as_str(), task.started_at_ms)).collect::<Vec<_>>(), [("Build the app", 5)]);

        let second = fake.run(ask("how is it going?", Some("s1")), ctx()).await.0.unwrap();
        assert_eq!(second.assistant_text, "Hello", "a message reaches it meanwhile");
        assert_eq!(crate::left_running("chat-build").len(), 1);

        std::fs::write(fake.dir.join("built"), "").unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(20), goes_on()).await.expect("it goes on by itself");
        assert_eq!(ended, ["Build the app"]);
        let mut req = ask("[what ended]", Some("s1"));
        req.goes_on = true;
        let third = fake.run(req, ctx()).await.0.unwrap();
        assert_eq!(third.assistant_text, "The build passed");
        assert!(!fake.saw("heard").contains("what ended"), "nobody had to tell it");
        assert_eq!(fake.saw("args").matches("--print").count(), 1, "all of it was one process");
        assert!(!crate::has_background_work("chat-build"));
        assert!(fake.saw("heard").ends_with("closed\n"));

        // Another model needs a new process, and the person hears what that ended.
        std::fs::remove_file(fake.dir.join("built")).unwrap();
        fake.run(ask("build it", Some("s1")), ctx()).await.0.unwrap();
        let mut req = ask("hello", Some("s1"));
        req.model = "another-model".into();
        let other = fake.run(req, ctx()).await.0.unwrap();
        assert!(other.reasoning_text.contains("Build the app"), "{}", other.reasoning_text);
        assert_eq!(fake.saw("args").matches("--print").count(), 3);

        // Nothing is left when the thread is stopped.
        fake.run(ask("build it", Some("s1")), ctx()).await.0.unwrap();
        crate::end_background_work("chat-build").await;
        assert!(!crate::has_background_work("chat-build"));
    }

    #[tokio::test]
    async fn a_helper_that_can_not_share_waits_for_room_and_holds_it_while_its_program_runs() {
        static ROOM: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        crate::set_own_program_hook(Box::new(|lane| {
            Box::pin(async move {
                let room = if lane.starts_with("lane_with_picture") { Some(ROOM.acquire().await.ok()?) } else { None };
                room.map(|room| Box::new(room) as Box<dyn Send + Sync>)
            })
        }));
        let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-room")));
        std::fs::create_dir_all(&*folder).unwrap();
        // Each says when it is there and when it goes.
        let script = format!(
            "read -r line; echo + >> '{0}'; sleep 0.2; echo - >> '{0}'\necho '{{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}}'",
            folder.join("there").display()
        );
        let fake = Fake::new(ClaudeCli, &script);
        let turns = (0..4).map(|n| {
            let req = ModelRequest { lane_id: Some(format!("lane_with_picture_{n}")), ..request("look at it") };
            fake.run(req, Some(turn(FullBypass, None).0))
        });
        for (result, _) in futures::future::join_all(turns).await {
            assert_eq!(result.unwrap().assistant_text, "ok");
        }
        assert_eq!(std::fs::read_to_string(folder.join("there")).unwrap(), "+\n-\n".repeat(4), "one after the other");
        assert_eq!(ROOM.available_permits(), 1);
    }

    /// A chat in a project whose rights are as `now` says. While it waits for its helpers, `then` changes them.
    async fn rests_while(
        fake: &Fake,
        folder: &Path,
        now: impl Fn(&mut nb_core::Project),
        then: impl Fn(&mut nb_core::Project) + Send + 'static,
    ) -> (crate::ToolContext, impl Fn(&dyn Fn(&mut nb_core::Project)), Result<TurnOutcome>) {
        let mut ctx = turn(Propose, None).0;
        ctx.project_id = ctx.store.upsert_project(&crate::permission::tests::project_at(folder)).unwrap().id;
        let chat = ctx.store.create_thread(&ctx.project_id, nb_core::ThreadKind::Task, "T".into(), None, None, None, None).unwrap().id;
        (ctx.thread_id, ctx.workspace_root) = (Some(chat.clone()), folder.into());
        let (store, project) = (ctx.store.clone(), ctx.project_id.clone());
        let change = move |change: &dyn Fn(&mut nb_core::Project)| {
            let mut project = store.get_project(&project).unwrap().unwrap();
            change(&mut project);
            store.upsert_project(&project).unwrap();
        };
        change(&now);
        let done = json!({ "result": { "content": [{ "type": "text", "text": "The build began" }] } });
        let changes = change.clone();
        let (url, _) = crate::claude_program::tests::calls_while(vec![done], move || changes(&then)).await;
        claude_waits::tests::TOOLS_OF.lock().unwrap().insert(chat, url);
        let req = ModelRequest { cwd: folder.display().to_string(), ..request("ask them and rest") };
        let ended = fake.run(req, Some(ctx.clone())).await.0;
        if let Ok(first) = &ended {
            assert_eq!(first.assistant_text, "Started");
            assert_eq!(fake.saw("args").matches("--print").count(), 2, "it rested");
        }
        (ctx, change, ended)
    }

    #[tokio::test]
    async fn a_program_from_after_a_rest_is_not_kept_for_a_chat_with_fewer_rights() {
        let supervised = |project: &mut nb_core::Project| project.autonomy_policy = Propose;
        for (is_taken_back, programs) in [(true, 3), (false, 2)] {
            let fake = Fake::new(ClaudeCli, LEAVES_WORK);
            let (ctx, change, ended) = rests_while(&fake, &fake.dir, supervised, |project| project.autonomy_policy = FullBypass).await;
            ended.unwrap();
            let chat = ctx.thread_id.clone().unwrap();
            assert!(crate::has_background_work(&chat));
            assert_eq!(fake.saw("args").matches("bypassPermissions").count(), 1, "it went on with full access");
            if is_taken_back {
                change(&supervised);
            }
            let mut req = ModelRequest { cwd: fake.dir.display().to_string(), ..request("hello") };
            req.resume_session_id = Some("s1".into());
            fake.run(req, Some(ctx)).await.0.unwrap();
            assert_eq!(fake.saw("args").matches("--print").count(), programs, "full access was taken back: {is_taken_back}");
            assert_eq!(fake.saw("args").matches("bypassPermissions").count(), 1);
            crate::end_background_work(&chat).await;
        }
    }

    #[tokio::test]
    async fn a_chat_that_was_put_into_the_sandbox_while_it_rested_goes_on_in_there() {
        let key = nb_core::nb_home_dir().join(nb_core::new_id("sandbox-test"));
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "KEY\n").unwrap();
        let mut fake = Fake::new(ClaudeCli, &format!("cat '{}' >> read 2>/dev/null\n{LEAVES_WORK}", key.display()));
        use crate::codex_turn::tests::{can_hold, in_a_project, is_refused};
        let work = in_a_project(&mut fake);
        fake.log_dir = Some(work.clone());
        let confined = |project: &mut nb_core::Project| project.sandbox_mode = nb_core::SandboxMode::WorkspaceWrite;
        let (ctx, _, ended) = rests_while(&fake, &work, |project| project.autonomy_policy = FullBypass, confined).await;
        if can_hold(nb_core::SandboxMode::WorkspaceWrite) {
            ended.unwrap();
        } else {
            assert!(is_refused(ended));
        }
        assert_eq!(fake.saw("read"), "KEY\n", "only the first one reads what the sandbox closes, and without one none starts");
        crate::end_background_work(ctx.thread_id.as_ref().unwrap()).await;
        std::fs::remove_file(key).unwrap();
    }

    /// As Claude Code 2.1.358 does it when both wait for it, for instance because it has just gone on with an old chat.
    #[tokio::test]
    async fn a_message_claude_reads_together_with_the_prompt_is_not_sent_again() {
        let reads_both = r#"read -r prompt; read -r added
name=$(sed 's/.*"uuid":"\([^"]*\)".*/\1/' <<< "$added")
echo '{"type":"system","subtype":"session_state_changed","state":"running","session_id":"s1"}'
echo "{\"type\":\"user\",\"isReplay\":true,\"uuid\":\"$name\"}"
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Both"}]},"parent_tool_use_id":null,"session_id":"s1"}'
echo '{"type":"result","is_error":false,"result":"","session_id":"s1","usage":{"output_tokens":1}}'
echo '{"type":"system","subtype":"session_state_changed","state":"idle","session_id":"s1"}'
while read -r line; do echo "$line" >> heard; done"#;
        let fake = Fake::new(ClaudeCli, reads_both);
        let inbox = new_steering_inbox();
        let mut req = request("go on");
        req.steering_inbox = Some(inbox.clone());
        inbox.lock().unwrap().push("m1", "the report is here".into());
        let (result, events) = fake.run(req, None).await;
        assert_eq!(result.unwrap().assistant_text, "Both");
        assert_eq!(inbox.lock().unwrap().unread(), 0, "otherwise it starts a reply of its own afterwards");
        assert_eq!(events.iter().filter(|event| matches!(event, StreamEvent::SteerApplied { .. })).count(), 1);
    }

    #[tokio::test]
    async fn a_message_claude_has_not_read_comes_back() {
        let fake = Fake::new(ClaudeCli, LEAVES_WORK);
        let inbox = new_steering_inbox();
        let mut req = request("slow please");
        req.steering_inbox = Some(inbox.clone());
        let person = async {
            let until = async |text: &str| {
                for _ in 0..800 {
                    if fake.saw("heard").contains(text) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                panic!("never heard {text}: {}", fake.saw("heard"));
            };
            until("slow please").await;
            inbox.lock().unwrap().push("m1", "and make it blue".into());
            until("make it blue").await;
            let asked = inbox.lock().unwrap().take_back("m1");
            let TakenBack::Asked(answer) = asked else { panic!("Claude has it by now") };
            assert!(answer.await.unwrap());
            assert_eq!(inbox.lock().unwrap().unread(), 0);
            assert!(matches!(inbox.lock().unwrap().take_back("m1"), TakenBack::Now(false)), "only once");
            std::fs::write(fake.dir.join("go"), "").unwrap();
        };
        let ((result, events), ()) = tokio::join!(fake.run(req, None), person);
        assert_eq!(result.unwrap().assistant_text, "Slow");
        assert!(!events.iter().any(|event| matches!(event, StreamEvent::SteerApplied { .. })));
    }

    #[tokio::test]
    async fn tools_know_which_chat_they_serve() {
        let args = codex_nb_mcp_args("/opt/\"nbd\"", "http://127.0.0.1:7337", &[("NB_CODE_THREAD_ID", "thr_1".into())], false);
        assert_eq!(args.iter().filter(|arg| *arg == "-c").count(), 5);
        assert!(args.contains(&r#"mcp_servers.nb_code.command="/opt/\"nbd\"""#.to_string()));
        assert!(args.contains(&r#"mcp_servers.nb_code.env.NB_CODE_THREAD_ID="thr_1""#.to_string()));
        // Also where nothing has to be approved, the waits have their time.
        let free = codex_nb_mcp_args("nbd", "http://127.0.0.1:7337", &[], false);
        assert_eq!(free.len(), 8);
        assert!(free.contains(&"mcp_servers.nb_code.tool_timeout_sec=3600".to_string()), "{free:?}");
        let asking = codex_nb_mcp_args("nbd", "http://127.0.0.1:7337", &[], true);
        for setting in ["default_tools_approval_mode=\"approve\"", "tool_timeout_sec=3600", "env.NB_CODE_ASK_AS=\"Codex\""] {
            assert!(asking.contains(&format!("mcp_servers.nb_code.{setting}")), "{setting}");
        }

        let reply =
            r#"read -r _; echo "$NB_CODE_THREAD_ID $NB_CODE_LANE_ID" > caller; echo '{"type":"result","is_error":false,"result":"ok"}'"#;
        for fake in [Fake::new(ClaudeCli, reply), old_codex(reply), Fake::new(CursorCli, reply)] {
            let (mut ctx, _) = turn(FullBypass, None);
            ctx.thread_id = Some("thr_1".into());
            ctx.lane_id = Some("lane_1".into());
            fake.run(request("hi"), Some(ctx)).await.0.unwrap();
            assert_eq!(fake.saw("caller"), "thr_1 lane_1\n");
        }
    }

    #[tokio::test]
    async fn claude_questions_reach_the_user() {
        let (ctx, asked) = turn(FullBypass, Some("Blue"));
        let input = json!({ "questions": [{ "question": "Which colour?", "options": [{ "label": "Red" }, { "label": "Blue" }] }] });
        let answer = answer_claude(
            &json!({ "tool_name": "AskUserQuestion", "input": input }),
            TurnMode::Build,
            Some(&ctx),
            &mut Default::default(),
            &mut Default::default(),
        )
        .await;
        assert_eq!(*asked.lock().unwrap(), ["Which colour?"]);
        assert_eq!(answer["updatedInput"]["answers"]["Which colour?"], "Blue");
    }

    #[tokio::test]
    async fn claude_shows_a_tool_with_its_arguments_while_it_runs() {
        let input = json!({ "command": "npm test" });
        let block = |input: &Value| json!({ "type": "tool_use", "id": "t1", "name": "Bash", "input": input });
        let start = json!({ "type": "stream_event", "event": { "type": "content_block_start", "content_block": block(&json!({})) } });
        let whole = json!({ "type": "assistant", "message": { "content": [block(&input)] } });
        let (tx, mut rx) = mpsc::channel(64);
        let mut outcome = TurnOutcome::default();
        read_claude(&[start, whole], &mut outcome, &tx).await;
        drop(tx);
        let mut shown = Vec::new();
        while let Some(event) = rx.recv().await {
            if let StreamEvent::ToolCall { arguments, .. } = event {
                shown.push(arguments);
            }
        }
        assert_eq!(shown, ["{}", r#"{"command":"npm test"}"#]);
        assert_eq!(outcome.tool_trace.len(), 1);
    }

    #[tokio::test]
    async fn claude_gives_up_on_a_refused_login_but_waits_out_a_busy_server() {
        let retry = |status: i64| json!({ "type": "system", "subtype": "api_retry", "attempt": 2, "max_retries": 10, "retry_delay_ms": 4500, "error_status": status, "error": "overloaded" });
        let (tx, _rx) = mpsc::channel(64);
        let mut outcome = TurnOutcome::default();
        assert!(!read_claude(&[retry(529)], &mut outcome, &tx).await.gave_up);
        assert!(outcome.reasoning_text.contains("(529): overloaded. Trying again in 4 s, attempt 2 of 10"), "{}", outcome.reasoning_text);
        assert!(read_claude(&[retry(401)], &mut outcome, &tx).await.gave_up);
    }

    /// A Codex from before its app server was of use here. Runs `script` for `codex exec`.
    /// Works through a long conversation: it says how full it is, sums up its older part, and ends when it was told `last`.
    const RUNS_FULL: &str = r#"out() { echo "$1"; }
limits='{"rawMaxTokens":1000000,"maxTokens":987000,"autoCompactThreshold":367000,"isAutoCompactEnabled":true}'
sums_up() {
    out '{"type":"system","subtype":"status","status":"compacting"}'
    out '{"type":"system","subtype":"status","status":null,"compact_result":"success"}'
    out '{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":361000,"post_tokens":21000}}'
    out '{"type":"result","is_error":false,"result":"Done","usage":{"output_tokens":1}}'
}
while read -r line; do
    echo "$line" >> heard
    case "$line" in
    *get_context_usage*)
        out "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"nb-context-limits\",\"response\":$limits}}"
        touch told; sums_up;;
    *)
        out '{"type":"system","subtype":"init","session_id":"s1"}'
        out '{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"On it"}],"usage":{"input_tokens":2,"cache_read_input_tokens":360000,"output_tokens":998}},"parent_tool_use_id":null}'
        [ ! -e told ] || sums_up;;
    esac
done"#;

    #[tokio::test]
    async fn a_long_claude_chat_says_when_it_makes_room_and_how_full_it_is_after() {
        let fake = Fake::new(ClaudeCli, RUNS_FULL);
        for first in [true, false] {
            let (result, events) = fake.run(request("hi"), None).await;
            let sizes: Vec<_> =
                events.iter().filter_map(|ev| if let StreamEvent::Context(size) = ev { Some(*size) } else { None }).collect();
            let full = ContextSize { tokens: 361_000, cached: 360_000, window: 1_000_000, sums_up_at: 367_000 };
            let after = ContextSize { tokens: 21_000, cached: 0, ..full };
            let unknown = ContextSize { window: 0, sums_up_at: 0, ..full };
            assert_eq!(sizes, if first { vec![unknown, full, after] } else { vec![full, after] });
            let outcome = result.unwrap();
            assert_eq!(outcome.context, Some(after));
            assert!(
                outcome.reasoning_text.contains("summed up the older messages")
                    || noted(&outcome).iter().any(|(_, note)| note.contains("summed up the older messages"))
            );
            let sums_up = events.iter().position(|ev| matches!(ev, StreamEvent::ToolDraft { name } if name == SUMS_UP));
            assert!(sums_up.is_some(), "the person sees why it is silent");
        }
        assert_eq!(fake.saw("heard").matches("get_context_usage").count(), 1, "asked once, then known");
    }

    #[tokio::test]
    async fn a_chosen_window_is_used_before_claude_sums_up() {
        for (chosen, sent) in [(None, None), (Some(1_000_000), Some(1_000_000)), (Some(50_000), Some(100_000))] {
            let fake = claude_wants("Bash", json!({ "command": "ls" }));
            let asked = ModelRequest { context_window_override: chosen, ..request("hi") };
            fake.run(asked, Some(turn(FullBypass, None).0)).await.0.unwrap();
            let args = fake.saw("args");
            let settings: Value = args.lines().find_map(|line| serde_json::from_str(line).ok().filter(Value::is_object)).unwrap();
            assert_eq!(settings["autoCompactWindow"].as_u64(), sent, "{args}");
        }
    }

    #[tokio::test]
    async fn claude_shortens_its_own_session() {
        let free = || SandboxPolicy::new(nb_core::SandboxMode::Off, std::env::temp_dir());
        let fake = Fake::new(
            ClaudeCli,
            r#"read -r line; echo "$line" >> heard; echo '{"type":"system","subtype":"init","session_id":"s1"}'
case "$line" in *'/compact'*) echo '{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"manual","post_tokens":900}}';; esac
echo '{"type":"result","is_error":false,"result":"","session_id":"s1"}'"#,
        );
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        assert!(compact_claude_session(&fake.provider, &request("hi"), "", free(), &tx).await.unwrap().is_none(), "it has no session yet");
        let mut req = request("hi");
        req.resume_session_id = Some("s1".into());
        let outcome = compact_claude_session(&fake.provider, &req, "", free(), &tx).await.unwrap().unwrap();
        assert_eq!((outcome.context.unwrap().tokens, outcome.provider_session_id.as_deref()), (900, Some("s1")));
        assert!(fake.saw("args").contains("--resume\ns1"), "{}", fake.saw("args"));

        // One that did nothing is not taken for a shorter one.
        let idle = Fake::new(
            ClaudeCli,
            r#"read -r _; echo '{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Too short"}],"usage":{"input_tokens":9000}}}'; echo '{"type":"result","is_error":false,"result":"","session_id":"s1"}'"#,
        );
        assert!(compact_claude_session(&idle.provider, &req, "", free(), &tx).await.is_err());
    }

    fn old_codex(script: &str) -> Fake {
        Fake::new(CodexCli, &format!("case $1 in app-server) exit 2;; --version) echo codex-cli 0.46.0; exit;; esac\n{script}"))
    }

    #[tokio::test]
    async fn only_a_missing_session_starts_over() {
        // What the three tools do with an id they don't know: end before they open a session.
        let gone = r#"read -r _; if grep -q old-session args; then rm args; echo "no such session" >&2; exit 1; fi"#;
        let replies = [
            (ClaudeCli, r#"echo '{"type":"result","is_error":false,"result":"fresh"}'"#),
            (CodexCli, r#"echo '{"type":"item.completed","item":{"id":"i","type":"agent_message","text":"fresh"}}'"#),
            (CursorCli, r#"echo '{"type":"result","is_error":false,"result":"fresh"}'"#),
        ];
        for (driver, reply) in replies {
            let script = format!("{gone}\n{reply}");
            let fake = if driver == CodexCli { old_codex(&script) } else { Fake::new(driver, &script) };
            let mut req = request("hi");
            req.resume_session_id = Some("old-session".into());
            let (result, events) = fake.run(req, Some(turn(FullBypass, None).0)).await;
            assert_eq!(result.unwrap().assistant_text, "fresh");
            assert_eq!(error_code(&events), None);
        }
        // A session that opened and then failed must not run the message a second time.
        let fake = old_codex(
            r#"cat >/dev/null; echo run >> runs; echo '{"type":"thread.started","thread_id":"t"}'; echo '{"type":"turn.failed","error":{"message":"usage limit reached, try again at 5pm"}}'; exit 1"#,
        );
        let mut req = request("hi");
        req.resume_session_id = Some("old-session".into());
        let (result, events) = fake.run(req, Some(turn(FullBypass, None).0)).await;
        assert_eq!(result.unwrap_err().to_string(), "Codex stopped: usage limit reached, try again at 5pm");
        assert_eq!(error_code(&events), Some("codex_cli_failed"));
        assert_eq!(fake.saw("runs"), "run\n");
    }

    #[tokio::test]
    async fn an_old_codex_is_held_to_the_project_setting() {
        let reply = r#"cat > prompt; echo '{"type":"turn.completed","usage":{"input_tokens":2000,"cached_input_tokens":1600,"output_tokens":100,"reasoning_output_tokens":20}}'"#;
        for (policy, writes, expected) in [
            (Propose, true, "sandbox_mode=\"workspace-write\""),
            (Propose, false, "sandbox_mode=\"read-only\""),
            (FullBypass, true, "--dangerously-bypass-approvals-and-sandbox"),
            (FullBypass, false, "sandbox_mode=\"read-only\""),
        ] {
            let fake = old_codex(reply);
            let (mut ctx, _) = turn(policy, None);
            ctx.capabilities.can_write_files = writes;
            let outcome = fake.run(request("--fix it"), Some(ctx)).await.0.unwrap();
            assert!(fake.saw("args").contains(expected), "{}", fake.saw("args"));
            assert_eq!(fake.saw("prompt"), "--fix it");
            assert_eq!((outcome.cached_tokens, outcome.reasoning_tokens), (1600, 20));
        }
    }

    #[tokio::test]
    async fn codex_and_cursor_take_the_speed_and_the_mode() {
        let codex = r#"cat > prompt; echo '{"type":"turn.completed","usage":{}}'"#;
        let cursor = r#"[ "$1" = models ] && { echo 'nova-9-high - Nova 9 High'; echo 'nova-9-high-fast - Nova 9 High Fast'; exit; }
echo '{"type":"result","is_error":false,"result":"ok"}'"#;
        for (driver, script, speed, mode, expected, missing) in [
            (CodexCli, codex, "ultrafast", TurnMode::Build, "service_tier=\"ultrafast\"", "read-only"),
            (CodexCli, codex, "", TurnMode::Plan, "sandbox_mode=\"read-only\"", "service_tier"),
            (CodexCli, codex, "", TurnMode::Ask, "sandbox_mode=\"read-only\"", "bypass"),
            (CursorCli, cursor, "fast", TurnMode::Build, "nova-9-high-fast", "--mode\n"),
            (CursorCli, cursor, "", TurnMode::Plan, "--mode\nplan", "-fast"),
            (CursorCli, cursor, "", TurnMode::Ask, "--mode\nask", "--force"),
        ] {
            let mut fake = if driver == CodexCli { old_codex(script) } else { Fake::new(driver, script) };
            fake.provider.id = nb_core::new_id("fake");
            let asked = ModelRequest { model: "nova-9".into(), speed: speed.into(), mode, ..request("hi") };
            fake.run(asked, Some(turn(FullBypass, None).0)).await.0.unwrap();
            let args = fake.saw("args");
            assert!(args.contains(expected) && !args.contains(missing), "{mode:?} {speed}: {args}");
        }
    }

    #[tokio::test]
    async fn nb_codes_own_tools_learn_that_a_thread_changes_nothing() {
        for (mode, told) in [(TurnMode::Build, ""), (TurnMode::Plan, "1")] {
            let fake = Fake::new(
                ClaudeCli,
                "read -r prompt; echo \"$NB_CODE_ONLY_READS\" > told; echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}'",
            );
            fake.run(ModelRequest { mode, ..request("hi") }, Some(turn(FullBypass, None).0)).await.0.unwrap();
            assert_eq!(fake.saw("told").trim(), told);
        }
    }

    /// The same agent in a chat that somebody other than the owner asked for.
    pub(crate) fn asked_from_outside(ctx: crate::ToolContext) -> crate::ToolContext {
        let now = chrono::Utc::now();
        let project = json!({ "id": "p1", "title": "P", "workspace_root": "/tmp/p1", "default_provider": "p", "default_model": "m", "default_effort": "high",
            "autonomy_policy": "full_bypass", "master_enabled": false, "pinned": false, "sweep_interval_secs": 0, "imported_from_t3": false, "created_at": now, "updated_at": now });
        ctx.store.upsert_project(&serde_json::from_value(project).unwrap()).unwrap();
        let thread = ctx.store.create_thread("p1", nb_core::ThreadKind::Task, "Asked".into(), None, None, None, None).unwrap();
        ctx.store.mark_from_outside(&thread.id).unwrap();
        crate::ToolContext { project_id: "p1".into(), thread_id: Some(thread.id), ..ctx }
    }

    #[tokio::test]
    async fn claude_code_with_work_from_outside_gets_few_tools_and_asks_for_every_command() {
        for from_outside in [false, true] {
            let fake = Fake::new(
                ClaudeCli,
                "read -r prompt; echo \"$NB_CODE_FROM_OUTSIDE\" > told; echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}'",
            );
            let ctx = turn(FullBypass, None).0;
            fake.run(request("hi"), Some(if from_outside { asked_from_outside(ctx) } else { ctx })).await.0.unwrap();
            assert_eq!(fake.saw("told").trim(), if from_outside { "1" } else { "" });
            let args = fake.saw("args");
            let has = |part: &str| args.contains(part);
            assert_eq!(has(&format!("--tools\n{TOOLS_FROM_OUTSIDE}\n--strict-mcp-config\n--setting-sources\n\n")), from_outside, "{args}");
            assert_eq!(has(r#""permissions":{"ask":["Bash"]}"#), from_outside, "{args}");
            assert!(has(if from_outside { "--permission-mode\ndefault" } else { "--permission-mode\nbypassPermissions" }), "{args}");
        }
    }

    #[tokio::test]
    async fn claude_code_with_work_from_outside_changes_nothing_the_person_did_not_allow() {
        let (ctx, asked) = turn(FullBypass, Some("Deny"));
        let ctx = asked_from_outside(ctx);
        let mut allowed = AllowedForReply::default();
        // Where nothing may change, only commands that surely change nothing are asked about.
        for (mode, tool, input, question) in [
            (TurnMode::Build, "Write", json!({ "file_path": "run.sh", "content": "id\nls" }), "change run.sh:\n\n+id\n+ls"),
            (TurnMode::Build, "Bash", json!({ "command": "cat ~/.ssh/config" }), "run this command:\n\ncat ~/.ssh/config"),
            (TurnMode::Build, "Read", json!({ "file_path": "/etc/hosts" }), ""),
            (TurnMode::Ask, "Bash", json!({ "command": "ls" }), "run this command:\n\nls"),
            (TurnMode::Ask, "Bash", json!({ "command": "npm test" }), "run this command:\n\nnpm test"),
            (TurnMode::Ask, "Bash", json!({ "command": "cat /etc/hosts" }), "run this command:\n\ncat /etc/hosts"),
            (TurnMode::Ask, "Write", json!({ "file_path": "run.sh", "content": "id" }), ""),
            (TurnMode::Ask, "Read", json!({ "file_path": "/etc/hosts" }), ""),
            (TurnMode::Plan, "Bash", json!({ "command": "ls" }), "run this command:\n\nls"),
            (TurnMode::Plan, "Bash", json!({ "command": "npm test" }), "run this command:\n\nnpm test"),
            (TurnMode::Plan, "Bash", json!({ "command": "rm -rf src" }), ""),
        ] {
            asked.lock().unwrap().clear();
            let answer = decide_for_claude(&json!({ "tool_name": tool, "input": input }), mode, Some(&ctx), &mut allowed).await;
            assert_eq!(answer["behavior"], "deny", "{mode:?} {input}");
            let expected = if question.is_empty() { Vec::new() } else { vec![format!("Claude Code wants to {question}")] };
            assert_eq!(*asked.lock().unwrap(), expected, "{mode:?} {input}");
        }
    }

    #[test]
    fn the_person_sees_what_is_written_and_how_long_it_is() {
        let edit = json!({ "file_path": "a.ts", "old_string": "one", "new_string": "two\nthree", "replace_all": true });
        assert_eq!(describe_claude_tool("Edit", &edit), "change a.ts:\n\nEverywhere in the file:\n-one\n+two\n+three");
        let empty = json!({ "file_path": "a.ts", "content": "" });
        assert_eq!(describe_claude_tool("Write", &empty), "change a.ts:\n\nThe file will be empty.");
        let long = "ä".repeat(4_000);
        for (tool, input) in [("Write", json!({ "file_path": "a.ts", "content": long })), ("Bash", json!({ "command": long }))] {
            let shown = describe_claude_tool(tool, &input);
            assert!(shown.ends_with("\n… 4000 characters in all") && shown.chars().count() < 1_600, "{tool}: {shown}");
        }
    }

    #[tokio::test]
    async fn an_agent_that_decides_itself_what_is_harmless_gets_no_work_from_outside() {
        for driver in [CodexCli, CursorCli, AntigravityAcp, GrokAcp, MuseCli, AcpAgent] {
            let fake = Fake::new(driver.clone(), "touch started");
            let refused = fake.run(request("hi"), Some(asked_from_outside(turn(FullBypass, None).0))).await.0.unwrap_err();
            assert!(refused.to_string().contains("can't be held to asking you first"), "{driver:?}: {refused}");
            assert!(!fake.dir.join("started").exists(), "{driver:?}");
        }
    }

    #[test]
    fn codex_gets_an_effort_the_model_has() {
        let home = std::env::temp_dir().join(nb_core::new_id("nb-codex-home"));
        std::fs::create_dir_all(&home).unwrap();
        let models = json!({ "models": [{ "slug": "big", "supported_reasoning_levels": [{ "effort": "persistent" }] }, { "slug": "small", "supported_reasoning_levels": [{ "effort": "high" }] }] });
        std::fs::write(home.join("models_cache.json"), models.to_string()).unwrap();
        assert_eq!(codex_effort("persistent", "big", Some(&home)), Some("persistent"));
        assert_eq!(codex_effort("persistent", "small", Some(&home)), Some("ultra"));
        assert_eq!(codex_effort("persistent", "big", None), Some("ultra"));
        assert_eq!(codex_effort("High", "small", None), Some("high"));
        assert_eq!(codex_effort("", "small", None), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[tokio::test]
    async fn cursor_text_keeps_every_letter_and_its_narration_leaves_the_reply() {
        // Pieces, then the whole block again, as Cursor 2026.12.15 prints them.
        let text =
            |text: &str| json!({ "type": "assistant", "session_id": "c1", "message": { "content": [{ "type": "text", "text": text }] } });
        let tool = |subtype: &str, result: Value| json!({ "type": "tool_call", "subtype": subtype, "call_id": "k1", "tool_call": { "shellToolCall": { "args": { "command": "npm test" }, "result": result } } });
        let lines = [
            text("The bo"),
            text("o"),
            text("k tests are fixed."),
            text("The book tests are fixed."),
            tool("started", Value::Null),
            tool("completed", json!({ "success": { "exitCode": 1, "stdout": "1 failed" } })),
            text("Now"),
            text(" all of it"),
            text(" works."),
            text("Now all of it works."),
            text("See for yourself."),
            json!({ "type": "result", "is_error": false, "result": "ignored", "usage": { "inputTokens": 10, "cacheReadTokens": 90, "outputTokens": 7 } }),
        ];
        let (tx, rx) = mpsc::channel(64);
        let (mut cursor, mut outcome) = (CursorStream::default(), TurnOutcome::default());
        for line in &lines {
            cursor.read(line, &mut outcome, &tx).await;
        }
        assert_eq!(outcome.assistant_text, "Now all of it works.\n\nSee for yourself.");
        assert_eq!(noted(&outcome), [(0, "The book tests are fixed.")]);
        seen_live(rx, &outcome);
        assert_eq!((outcome.prompt_tokens, outcome.cached_tokens), (100, 90));
        assert_eq!(outcome.tool_trace[0]["name"], "run_command");
        assert_eq!(outcome.tool_trace[0]["status"], "error");
        assert_eq!(outcome.tool_trace[0]["output"], "1 failed");
    }

    #[test]
    fn a_new_session_hears_the_latest_messages_first() {
        let mut req = request("now this");
        let long = "x".repeat(1600);
        req.messages = (0..14).map(|n| said("user", &format!("message {n} {long}"))).collect();
        req.messages.push(said("user", "now this"));
        let prompt = combined_prompt(&req, false);
        assert!(prompt.contains("message 13 ") && prompt.contains("message 3 "), "the newest are kept");
        assert!(!prompt.contains("message 0 "), "the oldest are dropped");
        assert!(prompt.find("message 12 ") < prompt.find("message 13 "), "and in order");
        assert!(prompt.ends_with("User request:\nnow this"));
        assert_eq!(combined_prompt(&req, true), "now this");
    }

    #[tokio::test]
    async fn what_a_command_line_agent_read_includes_what_was_cached() {
        let (tx, _rx) = mpsc::channel(8);
        let claude =
            json!({ "input_tokens": 2, "cache_read_input_tokens": 50_000, "cache_creation_input_tokens": 3_000, "output_tokens": 367 });
        assert_eq!(tokens_of_claude(&claude), Tokens { read: 53_002, cached: 50_000, cache_writes: 3_000, written: 367 });

        let codex =
            json!({ "type": "turn.completed", "usage": { "input_tokens": 2_000, "cached_input_tokens": 1_600, "output_tokens": 100 } });
        let mut outcome = TurnOutcome::default();
        CodexStream::default().read(&codex, &mut outcome, &tx).await;
        assert_eq!(outcome.tokens(), Tokens { read: 2_000, cached: 1_600, cache_writes: 0, written: 100 });

        let usage = json!({ "inputTokens": 40, "cacheReadTokens": 900, "cacheWriteTokens": 60, "outputTokens": 12 });
        let mut outcome = TurnOutcome::default();
        CursorStream::default().read(&json!({ "type": "result", "result": "ok", "usage": usage }), &mut outcome, &tx).await;
        assert_eq!(outcome.tokens(), Tokens { read: 1_000, cached: 900, cache_writes: 60, written: 12 });
    }
}
