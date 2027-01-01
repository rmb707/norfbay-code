nb_core::these_are_tests!();

pub mod acp;
pub mod acp_agents;
pub mod acp_install;
mod acp_kept;
mod acp_offers;
mod acp_questions;
mod acp_terminals;
mod acp_tools;
pub mod agent_home;
pub mod anthropic;
pub mod away;
pub mod browser;
mod browser_account;
mod browser_asks;
mod browser_by_hand;
mod browser_compare;
pub mod browser_desk;
mod browser_engine;
mod browser_guard;
mod browser_icons;
pub mod browser_live;
pub mod browser_look;
pub mod browser_notes;
mod browser_passkeys;
mod browser_pipe;
pub mod browser_places;
mod browser_problems;
mod browser_record;
mod browser_save;
mod browser_sign_in;
mod browser_source;
mod browser_steps;
mod browser_storage;
mod browser_studio;
mod browser_typed;
mod browser_video;
mod browser_window;
mod claude_goal;
mod claude_kept;
mod claude_limits;
mod claude_program;
pub mod claude_shared;
pub mod claude_waits;
pub mod cli_bridges;
mod cli_process;
mod cli_status;
mod code_tools;
mod codex_events;
mod codex_limits;
mod codex_questions;
mod codex_server;
mod codex_turn;
pub mod computer;
mod computer_tools;
mod copilot_limits;
mod cursor_models;
pub mod desk;
mod http;
mod local_ports;
mod machine_proof;
mod machine_seal;
mod makers;
#[cfg(all(test, unix))]
mod many_turns;
pub mod mcp;
pub mod mcp_catalog;
mod mcp_client;
mod mcp_of_claude;
mod mcp_of_codex;
pub mod mcp_shared;
pub mod multimodal;
mod muse_limits;
pub mod nb_browser;
pub mod nbrouter;
mod one_question;
pub mod openai_compat;
pub mod outside_commands;
mod outside_pages;
pub mod outside_tools;
mod own_settings;
pub mod own_tools;
mod paid_by;
pub mod permission;
mod plan_limits;
pub mod sandbox;
pub mod seal;
pub mod shell;
pub mod shell_policy;
pub use acp::CUT_OFF;
pub use cli_bridges::{KeptWentOn, compact_claude_session, is_session_name};
pub use http::says_too_long;
pub use one_question::OPEN_QUESTIONS;
pub use permission::is_permission_choice;
pub use plan_limits::plan_now;
#[cfg(test)]
#[path = "../../test-tools/git_settings.rs"]
mod git_settings;
#[cfg(test)]
#[path = "../../test-tools/stand_in.rs"]
mod stand_in;
pub mod still_running;
pub mod switchyard;
mod tool_rounds;
pub mod tools;
pub mod tools_ticket;
pub mod types;
pub mod usage;
#[cfg(windows)]
pub mod windows_processes;

pub use anthropic::{discover_anthropic_models, run_anthropic_turn};
pub use browser::{
    AGENT_BROWSER_MARK, Actor, AskFirst, BrowserActionReq, BrowserConsoleEntry, BrowserController, BrowserNetworkEntry, BrowserObservation,
    BrowserOpenOptions, BrowserSessionSummary, MAX_ELEMENTS, OWN_WINDOW_HEADER, QUESTION_OPEN, agent_key, discover_real_chrome_binary,
    is_singleton_lock_alive, not_open, own_window_pass,
};
pub use browser_pipe::read_said;
pub use browser_sign_in::{AuthGate, BrowserSignInReq, SignInCheckpoint};
pub use claude_kept::{BackgroundNews, BackgroundTask, background_news};

/// What the agent of this thread left running after its reply.
pub fn left_running(thread_id: &str) -> Vec<BackgroundTask> {
    let mut tasks = claude_kept::left_running(thread_id);
    tasks.extend(acp_kept::left_running(thread_id));
    tasks
}

/// The threads whose agent left something running.
pub fn threads_with_background_work() -> Vec<String> {
    let mut threads = claude_kept::threads_with_background_work();
    threads.extend(acp_kept::threads_with_background_work());
    threads
}
/// Kept background jobs must finish before their provider session can be replaced.
pub fn can_retire_session(thread_id: &str) -> bool {
    codex_server::works(thread_id) != Some(true) && !claude_kept::is_waiting(thread_id) && !acp_kept::is_waiting(thread_id)
}

/// An idle server must not reattach to a retired provider session.
pub fn release_idle_chat(thread_id: &str) {
    codex_server::release_idle_chat(thread_id);
}

pub use cli_process::{all_ended, end_group, keep_notes};
#[cfg(windows)]
pub use cli_process::{groups, start_group};
pub use cli_status::{check_provider, forget_cli_models, list_cli_models, signed_in};
pub use code_tools::DiagnosticsFn;
pub use codex_server::codex_takes_messages_while_it_works;
pub use codex_turn::{codex_turn_will_share, compact_codex_session};
pub use computer::{
    AccessibilityElement, AxElement, ClusterTarget, ComputerActionReq, ComputerController, ComputerObservation, DesktopWindow,
    MacPermissionsStatus, Pointed, Way,
};
pub use computer_tools::{computer_tools, renamed};
pub use mcp::{McpConnectorCard, McpManager, McpOAuthStartResult, McpProbeResult, SaveMcpReq};
pub use openai_compat::{context_window, discover_openai_models, run_openai_turn};
pub use paid_by::paid_by;
pub use switchyard::{RouteRecommendation, candidate_models_for, recommend_route, resolve_frontier_orchestrator};
pub use tools::{
    AskUserFn, CancelLaneFn, MergeLaneFn, SpawnLaneFn, ToolContext, builtin_tool_defs, builtin_tool_defs_for, check_screen_args,
    describe_media, execute_tool, file_to_upload, is_page_error, object_arguments, tools_json_len,
};
pub use types::*;
pub use usage::{
    ClusterAndSubStatus, PoolQuota, ProviderBalance, QuotaWindowSummary, Subscription, fetch_live_status, fetch_provider_balances,
    local_router_answers,
};

use futures::future::BoxFuture;
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use std::sync::OnceLock;
use tokio::sync::mpsc;

/// What NB Code does before a helper starts a program of its own, by its lane. A helper that was counted as one in a shared program
/// waits there for room, and holds it with what this returns.
pub type OwnProgramHook = Box<dyn Fn(String) -> BoxFuture<'static, Option<Box<dyn Send + Sync>>> + Send + Sync>;

static OWN_PROGRAM_HOOK: OnceLock<OwnProgramHook> = OnceLock::new();

pub fn set_own_program_hook(hook: OwnProgramHook) {
    let _ = OWN_PROGRAM_HOOK.set(hook);
}

pub(crate) async fn room_for_own_program(lane: Option<&str>) -> Option<Box<dyn Send + Sync>> {
    OWN_PROGRAM_HOOK.get().zip(lane).map(|(hook, lane)| hook(lane.into()))?.await
}

/// Optional daemon-installed hook invoked while an agent turn pauses inside `wait_subagents`,
/// returning an RAII guard that temporarily yields its standalone-process permit until children finish.
pub type HelperWaitHook = Box<dyn Fn(Option<&str>, Option<&str>) -> Option<Box<dyn Send + Sync>> + Send + Sync>;

static HELPER_WAIT_HOOK: OnceLock<HelperWaitHook> = OnceLock::new();

pub fn set_helper_wait_hook(hook: HelperWaitHook) {
    let _ = HELPER_WAIT_HOOK.set(hook);
}

pub(crate) fn enter_helper_wait(lane_id: Option<&str>, thread_id: Option<&str>) -> Option<Box<dyn Send + Sync>> {
    HELPER_WAIT_HOOK.get().and_then(|hook| hook(lane_id, thread_id))
}

/// The turns that one program carries together with this one, and how many it takes. `None` for one with a program of its own.
pub async fn share_group(provider: &ProviderInstanceConfig, req: &ModelRequest, ctx: Option<&ToolContext>) -> Option<(String, usize)> {
    match provider.driver {
        ProviderDriverKind::CodexCli => {
            Some((codex_turn::codex_share_group(provider, req, ctx).await?, codex_server::CODEX_CHATS_PER_SERVER))
        }
        ProviderDriverKind::ClaudeCli => Some((claude_shared::share_group(provider, req, ctx).await?, claude_program::MOST)),
        _ => acp::pool::share_group(provider, req, ctx),
    }
}

/// Whether a helper may get into such a group, as far as that is known before it starts.
pub fn may_share(provider: &ProviderInstanceConfig, project: &nb_core::Project, thread: Option<&nb_core::Thread>) -> bool {
    provider.driver == ProviderDriverKind::CodexCli || claude_shared::may_share(provider, project, thread) || acp::pool::may_share(provider)
}

/// Whether something the agent of this thread started may still run after its reply, such as a dev server.
pub fn has_background_work(thread_id: &str) -> bool {
    codex_server::has_codex_server(thread_id) || claude_kept::is_waiting(thread_id) || acp_kept::is_waiting(thread_id)
}

/// Whether an ACP agent (Muse, Antigravity, Grok...) currently keeps a process alive for background work.
pub fn has_acp_background_work(thread_id: &str) -> bool {
    acp_kept::is_waiting(thread_id)
}

/// Ends what the agent of this thread left running, with the process that waits for its next message.
pub async fn end_background_work(thread_id: &str) {
    tokio::join!(codex_server::end_codex_server(thread_id), claude_kept::end(thread_id), acp_kept::end(thread_id));
}

/// The same for every thread, before the app goes away.
pub async fn end_all_background_work() {
    let kept = async {
        for thread in threads_with_background_work() {
            tokio::join!(claude_kept::end(&thread), acp_kept::end(&thread));
        }
    };
    tokio::join!(codex_server::end_codex_servers(), kept);
}

/// Reclaims idle kept CLI processes (Claude, Codex, ACP/Muse) with no active background tasks
/// when the host approaches memory or CPU pressure.
pub async fn evict_idle_kept_processes(aggressive: bool) -> usize {
    let (a, b, c) =
        tokio::join!(claude_kept::evict_idle(aggressive), codex_server::evict_idle(aggressive), acp_kept::evict_idle(aggressive),);
    a + b + c
}

/// Whether an agent can be held to asking the owner before every change and command, and to its own copy of the project.
/// The others decide themselves what is harmless: Codex reads any file without asking.
pub fn takes_work_from_outside(driver: &ProviderDriverKind) -> bool {
    matches!(driver, ProviderDriverKind::OpenAiCompat | ProviderDriverKind::AnthropicApi | ProviderDriverKind::ClaudeCli)
}

/// Whether a provider answers a single question (a turn without a `ToolContext`) without any tool, so that text from strangers can't
/// talk it into anything. An agent that only reads isn't enough: it can still read other files and open addresses. A driver counts
/// only once it is named here, and an orchestrator never does, because another model answers for it.
pub fn answers_without_tools(provider: &ProviderInstanceConfig) -> bool {
    use ProviderDriverKind::{AnthropicApi, ClaudeCli, OpenAiCompat};
    provider.provider_tier != "orchestrator" && matches!(provider.driver, AnthropicApi | ClaudeCli | OpenAiCompat)
}

/// Unified single-seam dispatch for EVERY provider (local models, TrustedRouter,
/// Antigravity, Grok, Claude Code, Codex, Cursor, Muse).
pub async fn run_provider_turn(
    provider: &ProviderInstanceConfig,
    mut req: ModelRequest,
    tool_ctx: Option<ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> anyhow::Result<TurnOutcome> {
    if !takes_work_from_outside(&provider.driver) && tool_ctx.as_ref().is_some_and(ToolContext::is_from_outside) {
        anyhow::bail!(
            "Somebody else asked for this work, and {} can't be held to asking you first. Choose Claude Code or a model with an API key.",
            provider.display_name
        );
    }
    if let Some(ctx) = &tool_ctx {
        // NB Code reads the files itself for a model without an agent.
        if !matches!(provider.driver, ProviderDriverKind::OpenAiCompat | ProviderDriverKind::AnthropicApi) {
            agent_home::bring_along(provider, ctx, &mut req);
        }
    } else {
        // Nothing could run them, and what a single question quotes can be a stranger's.
        req.tools.clear();
    }
    let is_single_question = tool_ctx.is_none() && req.resume_session_id.is_none();
    let is_without_tools = is_single_question && matches!(provider.driver, ProviderDriverKind::GrokAcp | ProviderDriverKind::MuseCli);
    if !is_without_tools {
        outside_commands::ask_before_reply(provider, std::path::Path::new(&req.cwd), tool_ctx.as_ref(), &tx).await?;
    }
    // Two agents in one conversation would get in each other's way.
    if req.lane_id.is_none()
        && let Some(thread) = tool_ctx.as_ref().and_then(|ctx| ctx.thread_id.as_deref())
    {
        if provider.driver != ProviderDriverKind::ClaudeCli {
            claude_kept::end(thread).await;
        }
        if provider.driver != ProviderDriverKind::MuseCli {
            acp_kept::end_workflows(thread).await;
        }
        acp::pool::close_chat_sessions_except(thread, &provider.id).await;
    }
    match provider.driver {
        _ if is_without_tools => one_question::ask(provider, &req, &tx).await,
        ProviderDriverKind::OpenAiCompat => openai_compat::run_openai_turn(provider, req, tool_ctx, tx).await,
        ProviderDriverKind::AnthropicApi => anthropic::run_anthropic_turn(provider, req, tool_ctx, tx).await,
        ProviderDriverKind::AntigravityAcp | ProviderDriverKind::GrokAcp | ProviderDriverKind::MuseCli => {
            acp::run_built_in_turn(provider, req, tool_ctx, tx).await
        }
        ProviderDriverKind::ClaudeCli => cli_bridges::run_claude_cli_turn(provider, req, tool_ctx, tx).await,
        ProviderDriverKind::CodexCli => codex_turn::run_codex_turn(provider, req, tool_ctx, tx).await,
        ProviderDriverKind::CursorCli => cli_bridges::run_cursor_cli_turn(provider, req, tool_ctx, tx).await,
        ProviderDriverKind::AcpAgent => acp_agents::run_added_agent_turn(provider, req, tool_ctx, tx).await,
    }
}
