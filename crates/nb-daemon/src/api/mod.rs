use crate::access::{AgentBrowser, ByAgent, SOCKET_PROTOCOL, Stranger};
use crate::environments::{Environment, Leaving, container};
use crate::fleet_harness;
use crate::git_diff::{DiffStatSummary, Use, cached_diff_stats, collect_workspace_diff};
use crate::in_sandbox::{Asker, of_project};
use crate::metering::{Whose, run_metered};
use crate::new_threads::{NewThread, Opener};
use crate::orchestrator::{
    AppState, build_master_pack, build_rollover_card, cancel_subagent_lane, cancel_subagent_lane_cascade, resume_approved_lane,
    retry_subagent_lane, run_project_sweep, send_lane_message, spawn_subagent_lane, sync_card_to_obsidian,
};
use crate::project_setup;
use crate::provider_models;
use crate::pty::{self, handle_pty_socket};
use crate::quota_router;
use crate::turn_failure::TurnFailure;
use crate::updater;
use anyhow::Context;
use axum::extract::ws::{Message as WsMessage, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use chrono::Utc;
use futures::{FutureExt, SinkExt, Stream, StreamExt};
use nb_context::hybrid_recall;
use nb_core::work_log::{STEPS_IN_FULL, StepKind};
use nb_core::{
    AcceptanceGate, AgentRole, AutonomyPolicy, Capability, FullImportReport, FullImportRequest, HarnessConfig, LocalNodeConfig,
    ModelGovernanceConfig, OrganizerReport, Project, ProjectCheckout, ProviderInstanceConfig, SandboxMode, SaveProviderReq, SubagentLane,
    TailscaleStatus, ThreadKind, TimelineItem, TurnMode, UpdatePreferences, UserSettingsPayload, WorkspaceProfile,
    active_browser_profile_id, clear_profile_cookies, create_browser_profile, delete_browser_profile, derive_project_group,
    discover_browser_profiles, discover_tailscale_status, import_t3_chats, import_t3_projects, infer_profile_id, load_user_settings,
    new_id, parse_driver_kind, preview_ecosystem_import, profile_cookie_summary, record_peer_sync_time, save_provider_keychain_secret,
    save_user_settings, scan_cluster_mirrors, scan_organizer, set_active_browser_profile, update_browser_profile,
};
use nb_providers::browser_desk::Agent;
use nb_providers::browser_live::{LiveEvent, LiveInput};
use nb_providers::permission::{ALLOW, DENY, OR_SAY};
use nb_providers::sandbox::SandboxPolicy;
use nb_providers::{
    Actor, AskFirst, BrowserActionReq, ChatMessage, ClusterAndSubStatus, ComputerActionReq, ModelRequest, ProviderBalance,
    RouteRecommendation, SaveMcpReq, SessionPoint, StreamEvent, ToolContext, TurnOutcome, fetch_live_status, fetch_provider_balances,
    recommend_route, resolve_frontier_orchestrator,
};
use nb_training::TrainingCaptureInput;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tower_http::services::{ServeDir, ServeFile};

mod caches;
#[allow(unused_imports)]
use caches::*;
pub(crate) use caches::{CutOffBy, fetch_live_status_cached, local_router_answers, resume_chat};
pub use caches::{fail, forget_skills, go_on_with_those_that_wait, resume_interrupted_update_runs, warm_caches};

mod status;
#[allow(unused_imports)]
use status::*;
pub(crate) use status::{canonical_provider_id, training_now};

mod threads;
pub use threads::SpawnedTurnMeta;
#[allow(unused_imports)]
use threads::*;
pub(crate) use threads::{hand_over, reroute, send_by_steer, steer_thread_api};
#[cfg(test)]
pub(crate) use threads::{route_by_limits, route_of_new_thread};

mod turns_queue;
#[allow(unused_imports)]
use turns_queue::*;
pub(crate) use turns_queue::{
    KEPT, SendingQueue, StoppedBy, is_stopped, next_message_goes_out, person_goes_on, queue_message, runs_on_an_old_codex, send_or_queue,
    stop_thread,
};
pub use turns_queue::{send_or_queue_shown, send_queued_later, start_shown, start_shown_with};

mod turns_spawn;
pub use turns_spawn::spawn_thread_turn;
#[allow(unused_imports)]
use turns_spawn::*;
pub(crate) use turns_spawn::{TurnMessage, spawn_thread_turn_with};

mod turns_pump;
pub use turns_pump::recover_interrupted_turns;
#[allow(unused_imports)]
use turns_pump::*;
pub(crate) use turns_pump::{save_cut_off_reply, saved_arguments};

mod secrets_projects;
#[allow(unused_imports)]
use secrets_projects::*;
pub use secrets_projects::{ThreadInputReq, ask_in_chat, last_reply_of, submit_thread_input_api};

mod mcp_browser_profiles;
pub use mcp_browser_profiles::MasterMessageReq;
#[allow(unused_imports)]
use mcp_browser_profiles::*;

mod lanes_fs;
#[allow(unused_imports)]
use lanes_fs::*;
pub(crate) use lanes_fs::{
    KEPT_FROM_AGENTS, folder_to_work_in, keep_keys, mime_for_path, new_attachment, normalize_local_fs_path, normalize_path,
    provider_driver_tag, resumable_session, said_context_window,
};

mod browser_computer;
pub(crate) use browser_computer::PageRequest;
#[allow(unused_imports)]
use browser_computer::*;
pub use browser_computer::{APPROVED, DecideApprovalReq, decide_approval};

mod organizer_storage;
pub(crate) use organizer_storage::is_live;
#[allow(unused_imports)]
use organizer_storage::*;

mod settings_providers;
pub(crate) use settings_providers::new_provider_id;
#[allow(unused_imports)]
use settings_providers::*;

mod team_swarm;
pub(crate) use team_swarm::is_listening;
#[allow(unused_imports)]
use team_swarm::*;

mod worktrees_git;
#[allow(unused_imports)]
use worktrees_git::*;
pub(crate) use worktrees_git::{
    RewindCheckpointReq, busy_neighbour, discard_worktree, resolve_git_target_root, rewind_thread_checkpoint_api,
};

#[cfg(test)]
mod tests;

fn what_the_person_does_with_git(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/threads/{thread_id}/checkpoints/{checkpoint_id}/rewind", post(rewind_thread_checkpoint_api))
        .route("/api/threads/{thread_id}/worktree/enable", post(thread_worktree_enable_api))
        .route("/api/threads/{thread_id}/worktree/merge", post(thread_worktree_merge_api))
        .route("/api/threads/{thread_id}/lanes/{lane_id}/merge", post(merge_for_chat_api))
        .route("/api/threads/{thread_id}/worktree/restore", post(thread_worktree_restore_api))
        .route("/api/threads/{thread_id}/worktree/discard", post(thread_worktree_discard_api))
        .route("/api/projects/{id}/lanes/{lane_id}/merge", post(lane_merge_api))
        .route("/api/projects/{id}/lanes/{lane_id}/discard", post(lane_discard_api))
        .route("/api/projects/{id}/git/stage", post(project_git_stage_api))
        .route("/api/projects/{id}/git/unstage", post(project_git_unstage_api))
        .route("/api/projects/{id}/git/discard", post(project_git_discard_api))
        .route("/api/projects/{id}/git/undo-discard", post(project_git_undo_discard_api))
        .route("/api/projects/{id}/git/commit", post(project_git_commit_api))
        .route("/api/projects/{id}/git/checkout", post(project_git_checkout_api))
        .merge(crate::hunk_actions::routes())
        .route("/api/projects/{id}/git/undo-commit", post(crate::commits::undo_api))
        .route("/api/projects/{id}/git/pr", post(project_git_pr_api))
        .route_layer(axum::middleware::from_fn_with_state(state, crate::in_sandbox::done_by_the_person))
}

pub fn router(state: Arc<AppState>) -> Router {
    let dist = state.web_dist_dir.clone();
    let index_file = dist.join("index.html");
    let web = state.web.clone();
    let gate = crate::access::Gate {
        web: web.clone(),
        devices: state.devices.clone(),
        account: crate::account::here(),
        events: state.events_tx.clone(),
    };

    // What these change is in the list, the status or the open thread of other windows too, and nothing else tells them.
    let in_every_window = Router::new()
        .route("/api/projects", post(create_project))
        .route("/api/projects/import-t3", post(import_from_t3))
        .route("/api/import/run", post(import_run_api))
        .route("/api/mcps", post(mcp_save_api))
        .route("/api/mcps/sync", post(mcp_sync_api))
        .route("/api/mcps/{name}", delete(mcp_delete_api))
        .route("/api/mcps/{name}/toggle", post(mcp_toggle_api))
        .route("/api/settings/onboarding", post(settings_onboarding_api))
        .route("/api/browser/profile", post(browser_profile_set_api))
        .route("/api/organizer/consolidate", post(organizer_consolidate_api))
        .route("/api/organizer/promote", post(organizer_promote_api))
        .route("/api/organizer/cluster-scan", post(organizer_cluster_scan_api))
        .route("/api/projects/{id}/archive", post(archive_project_api))
        .route("/api/settings/providers", post(settings_save_provider_api))
        .route("/api/settings/providers/{id}", delete(settings_delete_provider_api))
        .route("/api/settings/providers/{id}/enabled", post(settings_provider_enabled_api))
        .route("/api/settings/local-nodes", post(settings_save_local_node_api))
        .route("/api/settings/local-nodes/{id}", delete(settings_delete_local_node_api))
        .route("/api/settings/harness", put(settings_save_harness_api))
        .route("/api/settings/model-governance", put(settings_save_governance_api))
        .route("/api/settings/privacy", put(settings_save_privacy_api))
        .route("/api/profiles", post(profiles_save_api))
        .route("/api/profiles/active", put(profiles_set_active_api))
        .route("/api/profiles/auto-assign", post(profiles_auto_assign_api))
        .route("/api/profiles/{id}", delete(profiles_delete_api))
        .route("/api/projects/{id}/profile", put(project_set_profile_api))
        .route("/api/updates/models/apply", post(updates_models_apply_api))
        .route("/api/tailscale/config", put(tailscale_config_api))
        .route("/api/projects/{id}", delete(delete_project_api))
        .route("/api/projects/{id}/icon", post(set_project_icon_api).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)))
        .route("/api/projects/{id}/pin", post(pin_project))
        .route("/api/projects/{id}/title", put(rename_project))
        .route("/api/projects/{id}/master", post(set_master))
        .route("/api/projects/{id}/master/enable", post(enable_master))
        .route("/api/projects/{id}/master/disable", post(disable_master))
        .route("/api/threads/{thread_id}", delete(delete_thread_api))
        .route("/api/threads/{thread_id}/fork", post(crate::branching::fork_api))
        .route("/api/threads/{thread_id}/compare", post(crate::branching::compare_api))
        .route("/api/projects/{id}/sweep", post(trigger_sweep))
        .route("/api/projects/{id}/epoch/rollover", post(rollover_epoch))
        .route("/api/projects/{id}/board", put(put_board_api))
        .route("/api/thoughts/{id}", delete(delete_thought_api))
        .route("/api/findings/{id}/dismiss", post(dismiss_finding))
        .route("/api/approvals/{id}/decide", post(decide_approval))
        .route("/api/training/sync", post(training_sync_now))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), tell_every_window));
    let api = Router::new()
        .merge(in_every_window)
        .merge(crate::nbrouter_api::routes(web.clone()))
        .merge(crate::mcp_catalog_api::routes())
        .merge(crate::editor_links::routes())
        .route("/api/health", get(health))
        .route("/api/system/prepare-aqua-respawn", post(prepare_aqua_respawn_api))
        .route("/api/system/prepare-update-restart", post(prepare_update_restart_api))
        .route("/api/status", get(system_status))
        .route("/api/sandbox/status", get(sandbox_status_api))
        .route("/api/agents", get(list_agents))
        .route("/api/switchyard/route", post(switchyard_route_api))
        .route("/api/providers", get(list_providers))
        .route("/api/providers/{id}/models", get(list_provider_models))
        .route("/api/workspace/tree", get(workspace_tree))
        .route("/api/projects", get(list_projects))
        .route("/api/import/preview", get(import_preview_api))
        .route("/api/mcps", get(mcp_list_api))
        .route("/api/mcps/oauth/callback", get(mcp_oauth_callback_api))
        .route("/api/mcps/oauth/client-metadata.json", get(mcp_oauth_client_metadata_api))
        .route("/api/mcps/{name}/probe", post(mcp_probe_api))
        .route("/api/mcps/{name}/auth", post(mcp_auth_api))
        .route("/api/activity/live", get(activity_live_api))
        .route(crate::outside_agents::HELD_PATH, get(crate::outside_agents::held_api))
        .route(crate::outside_agents::NOTE_PATH, get(crate::outside_agents::note_api))
        .route("/api/mcp", post(mcp_endpoint_api).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)))
        .merge(crate::shared_mcp_api::routes())
        .route("/api/secrets", get(secrets_list_api).post(secret_store_api).delete(secret_delete_api))
        .route("/api/secrets/verify", post(secret_verify_api))
        .route("/api/secrets/run", post(secret_run_api))
        .route("/api/secrets/prompts", get(secret_prompts_list_api).post(secret_prompt_create_api))
        .route("/api/secrets/prompts/{id}/submit", post(secret_prompt_submit_api))
        .route("/api/secrets/prompts/{id}/cancel", post(secret_prompt_cancel_api))
        .route("/api/browser/profiles", get(browser_profiles_api).post(browser_create_profile_api))
        .route("/api/browser/profiles/{id}", patch(browser_update_profile_api).delete(browser_delete_profile_api))
        .route("/api/browser/profiles/{id}/cookies", get(browser_profile_cookies_api).delete(browser_clear_profile_cookies_api))
        .route("/api/organizer/scan", get(organizer_scan_api))
        .route("/api/storage", get(storage_api))
        .route("/api/storage/backup", post(storage_backup_api))
        .route("/api/storage/restore", post(storage_restore_api))
        .route("/api/settings", get(settings_get_api))
        .route("/api/settings/providers/{id}/test", post(settings_test_provider_api))
        .route("/api/settings/local-nodes/{id}/test", post(settings_test_local_node_api))
        .route("/api/profiles", get(profiles_list_api))
        .route("/api/updates/status", get(updates_status_api))
        .route("/api/updates/preferences", put(updates_preferences_api))
        .route("/api/updates/whats-new/ack", post(updates_whats_new_ack_api))
        .route("/api/updates/notice/dismiss", post(updates_notice_dismiss_api))
        .route("/api/updates/cli/{id}/update", post(updates_cli_run_api))
        .route("/api/updates/cli/update-all", post(updates_cli_run_all_api))
        .route("/api/updates/app/install", post(updates_app_install_api))
        .route("/api/updates/swap-status", get(updates_swap_status_api))
        .route("/api/voice/status", get(voice_status_api))
        .route("/api/voice/riku", get(voice_riku_api).post(voice_riku_download_api))
        .route("/api/voice/transcribe", post(voice_transcribe_api).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)))
        .route("/api/voice/speak", post(voice_speak_api))
        .route("/api/orchestrator/resolve", get(orchestrator_resolve_api))
        .route("/api/tailscale/status", get(tailscale_status_api))
        .route("/api/tailscale/bundle", get(tailscale_bundle_api))
        .route("/api/tailscale/apply", post(tailscale_apply_api))
        .route("/api/tailscale/sync", post(tailscale_sync_api))
        .route("/api/team/config", get(team_config_get_api).put(team_config_put_api))
        .route("/api/team/snapshot", get(team_snapshot_api))
        .route("/api/team/gossip", post(team_gossip_api))
        .route("/api/team/sync", post(team_sync_api))
        .route("/api/projects/{id}/team", get(project_team_state_api))
        .route("/api/projects/{id}/team/lease", post(project_team_lease_api))
        .route("/api/projects/{id}/team/handoff", post(project_team_handoff_api))
        .route("/api/projects/{id}/team/check-collision", post(project_team_check_collision_api))
        .route("/api/team/leases/{lease_id}", delete(team_release_lease_api))
        .route("/api/team/events/{event_id}/ack", post(team_ack_event_api))
        .route("/api/projects/{id}", patch(update_project))
        .route("/api/projects/{id}/contents", get(project_contents_api))
        .route("/api/projects/{id}/folder", get(project_folder_api))
        .route("/api/projects/{id}/sandbox-ports", put(save_sandbox_ports_api))
        .route("/api/projects/{id}/capabilities", get(project_capabilities_api).patch(save_project_capabilities_api))
        .route("/api/projects/apply-autonomy", post(apply_autonomy_all_api))
        .route("/api/projects/apply-sandbox", post(apply_sandbox_all_api))
        .route("/api/projects/{id}/icon/candidates", get(project_icon_candidates_api))
        .route("/api/projects/{id}/threads", get(list_project_threads).post(create_project_thread))
        .route("/api/events/ws", get(events_ws_api))
        .route("/api/threads/{thread_id}", patch(update_thread_api))
        .route("/api/threads/{thread_id}/contents", get(thread_contents_api))
        .route("/api/threads/{thread_id}/state", get(thread_state_api))
        .route("/api/threads/{thread_id}/wait", post(thread_wait_api))
        .route("/api/messages/{id}/tools", get(message_tools_api))
        .route("/api/threads/{thread_id}/send", post(thread_message_async))
        .route("/api/threads/{thread_id}/steer", post(steer_thread_api))
        .route("/api/threads/{thread_id}/messages/{message_id}/take-back", post(crate::background::take_back_api))
        .route("/api/threads/{thread_id}/input", post(submit_thread_input_api))
        .route("/api/threads/{thread_id}/ask", post(thread_ask_user_api))
        .route("/api/threads/{thread_id}/stop", post(stop_thread_api))
        .merge(crate::master_tree::routes())
        .route("/api/threads/{thread_id}/leader", put(crate::leading::lead_api))
        .route("/api/threads/{thread_id}/heard", post(crate::leading::heard_api))
        .route("/api/threads/{thread_id}/tell", post(crate::leading::tell_api))
        .route("/api/threads/{thread_id}/ack", post(ack_thread_attention_api))
        .route("/api/threads/{thread_id}/message", post(thread_message_sse))
        .route("/api/threads/{thread_id}/queue/send", post(send_queue_now_api))
        .route("/api/threads/{thread_id}/compact", post(crate::compaction::compact_api).delete(crate::compaction::cancel_compact_api))
        .route("/api/app/screenshot", post(crate::app_view::screenshot_api))
        .route("/api/agent-client", get(crate::app_view::client_api))
        .route("/api/notify", post(crate::app_view::notify_api))
        .merge(crate::alerts::routes())
        .merge(crate::code_api::routes())
        .merge(crate::phone::routes())
        .merge(crate::devices::routes())
        .merge(crate::keep_awake::routes())
        .merge(crate::browser_api::routes())
        .merge(crate::browser_pairs::routes())
        .merge(crate::private_preview::routes())
        .merge(crate::virtual_desktop::routes())
        .merge(crate::sign_in_api::routes())
        .merge(crate::automations::routes())
        .merge(crate::organize::routes())
        .merge(crate::no_project::routes())
        .merge(crate::thread_rules::routes())
        .merge(crate::memory_api::routes())
        .merge(crate::goals::routes())
        .merge(crate::loops::routes())
        .merge(crate::plan_mode::routes())
        .merge(crate::arena::routes())
        .merge(crate::webhooks::routes())
        .merge(crate::agent_history::routes())
        .merge(crate::jira::routes())
        .merge(crate::company::routes())
        .merge(crate::account::routes())
        .merge(crate::activity::routes())
        .merge(crate::pull_requests::routes())
        .merge(crate::retries::routes())
        .merge(crate::code_review::routes())
        .merge(crate::saved_prompts::routes())
        .merge(crate::skills::routes())
        .merge(crate::project_keys::routes())
        .merge(crate::crew::routes())
        .merge(crate::making_agents::routes())
        .merge(crate::sent_messages::routes())
        .merge(crate::directions::routes())
        .merge(crate::project_manager::routes())
        .merge(crate::environments::routes())
        .merge(crate::computers::routes())
        .merge(crate::stash::routes())
        .merge(crate::suggestions::routes())
        .merge(crate::project_actions::routes())
        .merge(crate::hooks::routes())
        .merge(crate::setup::routes())
        .merge(crate::ollama_download::routes())
        .merge(crate::usage_api::routes())
        .merge(crate::health::routes())
        .merge(crate::crashes::routes())
        .merge(crate::shortcuts_api::routes())
        .merge(crate::show::routes())
        .merge(crate::favorite_models::routes())
        .merge(crate::coding_agents::routes())
        .merge(crate::inline_edit::routes())
        .route("/api/threads/{thread_id}/btw", post(thread_btw_api))
        .route("/api/projects/{id}/swarm/mission", post(mission_api))
        .route("/api/projects/{id}/swarm", get(swarm_snapshot_api))
        .route("/api/projects/{id}/swarm/tools/{tool}", post(swarm_tool_api))
        .route("/api/projects/{id}/swarm/assign/{claim_id}", delete(swarm_free_api))
        .route("/api/projects/{id}/swarm/subtasks/{task_id}", patch(swarm_set_subtask_api))
        .route("/api/threads/{thread_id}/checkpoints", get(list_thread_checkpoints_api).post(create_thread_checkpoint_api))
        .route("/api/threads/{thread_id}/checkpoints/{checkpoint_id}/changes", get(checkpoint_changes_api))
        .route("/api/threads/{thread_id}/worktree", get(thread_worktree_status_api).delete(thread_worktree_discard_api))
        .route("/api/search", get(global_search_api))
        .route("/api/projects/{id}/state", get(project_state))
        .route("/api/projects/{id}/obsidian-card", put(save_obsidian_card))
        .route("/api/projects/{id}/board", get(get_board_api))
        .route("/api/projects/{id}/thoughts", post(enqueue_thought_api))
        .route("/api/projects/{id}/recall", post(recall_memory))
        .route("/api/projects/{id}/repowise", post(query_repowise))
        .route("/api/projects/{id}/repowise/reindex", post(reindex_repowise_api))
        .route("/api/projects/{id}/lanes", post(create_lane))
        .route("/api/lanes/wait", post(lanes_wait_api))
        .route("/api/projects/{id}/lanes/{lane_id}/timeline", get(lane_timeline))
        .route("/api/projects/{id}/lanes/{lane_id}/message", post(lane_message_api))
        .route("/api/projects/{id}/lanes/{lane_id}/cancel", post(lane_cancel_api))
        .route("/api/projects/{id}/lanes/{lane_id}/retry", post(lane_retry_api))
        .route(
            "/api/projects/{id}/file",
            get(crate::file_editor::read_api)
                .put(crate::file_editor::save_api)
                .layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)),
        )
        .route("/api/projects/{id}/changes", get(crate::changes::list_api))
        .route("/api/projects/{id}/changes/patches", post(crate::changes::patches_api))
        .route("/api/projects/{id}/changes/find", get(crate::changes::find_api))
        .route("/api/projects/{id}/changes/choices", get(crate::commits::choices_api))
        .route("/api/projects/{id}/git/allow-programs", post(project_git_allow_programs_api))
        .route("/api/projects/{id}/git/branches", get(project_git_branches_api))
        .route("/api/projects/{id}/git/draft-message", post(crate::commits::draft_api))
        .route("/api/projects/{id}/git/pr-draft", post(project_git_pr_draft_api))
        .route("/api/projects/{id}/dev-servers", get(project_dev_servers_api))
        .route("/api/projects/{id}/dev-servers/{pid}/stop", post(project_stop_dev_server_api))
        .route("/api/projects/{id}/terminal/ws", get(project_terminal_ws))
        .route("/api/projects/{id}/terminals", get(project_terminals_api))
        .route("/api/projects/{id}/terminals/{terminal_id}", delete(project_terminal_close_api))
        .route("/api/fs/open", post(fs_open_api))
        .route("/api/fs/copy", post(fs_copy_api))
        .route("/api/fs/list", get(fs_list_api))
        .route("/api/fs/search", get(crate::file_index::search_api))
        .route("/api/fs/attachments", post(fs_attachments_api).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)))
        .route("/api/fs/attach-paths", post(fs_attach_paths_api))
        .route("/api/fs/raw", get(fs_raw_api))
        .route("/api/visual", get(crate::delivery::visual_page))
        .route("/api/fs/archive", get(crate::archives::list_api))
        .route("/api/threads/{thread}/pages/{page}", get(thread_page_api).delete(close_thread_page_api))
        .route("/api/browser/sessions", get(browser_list_api).post(browser_create_api))
        .route("/api/browser/sessions/{id}", delete(browser_close_api))
        .route("/api/browser/sessions/{id}/state", get(browser_state_api))
        .route("/api/browser/sessions/{id}/act", post(browser_act_api))
        .route("/api/browser/sessions/{id}/live", get(browser_live_ws))
        .route("/api/browser/sessions/{id}/evaluate", post(browser_evaluate_api))
        .route("/api/computer/targets", get(computer_targets_api))
        .route("/api/computer/permissions", get(computer_permissions_api))
        .route("/api/computer/permissions/open-settings", post(computer_open_settings_api))
        .route("/api/computer/windows", get(computer_windows_api))
        .route("/api/computer/screen", post(computer_screen_api).delete(computer_screen_remove_api))
        .route("/api/computer/observe", post(computer_observe_api))
        .route("/api/computer/act", post(computer_act_api))
        .route("/api/fleet-harness/status", get(fleet_harness_status_api))
        .route("/api/fleet-harness/control-plane", get(fleet_harness_control_plane_api))
        .route("/api/fleet-harness/control/target", post(fleet_harness_control_target_api))
        .route("/api/fleet-harness/events", get(fleet_harness_events_sse_api))
        .route("/api/fleet-harness/workflow", post(fleet_harness_workflow_api))
        .route("/api/skills", get(skills_catalog_api))
        .route("/api/skills/expand", post(skills_expand_api))
        .route("/api/boat/status", get(boat_status_api))
        .route("/api/projects/{id}/machine", get(project_machine_api))
        .route("/api/boat/stop", post(boat_stop_api))
        .route("/api/approvals", get(list_approvals))
        .route("/api/training/status", get(training_status))
        .merge(what_the_person_does_with_git(state.clone()))
        .route("/api/{*rest}", axum::routing::any(api_not_found));
    let api = api.layer(axum::middleware::from_fn_with_state(state.clone(), crate::in_sandbox::without_hooks));
    let api = api.layer(axum::middleware::from_fn_with_state(state.clone(), crate::in_sandbox::stays_in_its_project));
    let api = crate::sent_once::layer(api, &state).layer(axum::middleware::from_fn(finish_what_was_started)).with_state(state.clone());

    let app = if dist.is_dir() && index_file.is_file() {
        let assets_dir = dist.join("assets");
        let base = if assets_dir.is_dir() {
            // Serve hashed JS/CSS assets strictly without SPA index.html fallback so stale chunks return clean 404 (never fake text/html)
            api.nest_service("/assets", ServeDir::new(assets_dir).precompressed_br())
        } else {
            api
        };
        let spa = ServeDir::new(dist).not_found_service(ServeFile::new(index_file));
        base.fallback_service(spa).layer(axum::middleware::from_fn(no_store_html_and_manifest))
    } else {
        tracing::warn!("There is no interface in {}. {BUILD_INTERFACE}", dist.display());
        api.fallback(|| async { (StatusCode::NOT_FOUND, BUILD_INTERFACE) })
    };

    let app = crate::delivery::layer(app)
        .layer(axum::middleware::from_fn_with_state(state, crate::outside_agents::guard))
        .layer(axum::middleware::from_fn_with_state(gate, crate::access::guard))
        .layer(axum::middleware::from_fn(crate::delivery::protect));
    // A layer of the router itself would run after it chose the route.
    Router::new().fallback_service(app).layer(axum::middleware::from_fn(crate::access::take_way_in))
}

const BUILD_INTERFACE: &str =
    "The interface of NB Code is not built yet. Run `bun install && bun run build` in apps/web, then restart NB Code.";

async fn tell_every_window(
    State(state): State<Arc<AppState>>,
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let done = next.run(req).await;
    if done.status().is_success() {
        state.list_changed();
    }
    done
}

/// Work on a chat, its files or its queue goes on when the window that asked for it goes away, and so does deleting. Dropped
/// halfway, it would lose the message, leave Git locked, or take a project's folder and not the project. Everything else
/// ends with its caller, such as an agent's question.
async fn finish_what_was_started(req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next) -> Response {
    const WORK: [&str; 41] = [
        "/take-back",
        "/broadcast",
        "/stop",
        "/send",
        "/steer",
        "/thoughts",
        "/message",
        "/decide",
        "/lanes",
        "/retry",
        "/fork",
        "/compare",
        "/compact",
        "/goal",
        "/rewind",
        "/worktree",
        "/enable",
        "/merge",
        "/discard",
        "/restore",
        "/pr",
        "/commit",
        "/checkout",
        "/undo-discard",
        "/stage",
        "/unstage",
        "-hunk",
        "/undo-commit",
        "/work-on",
        "/pull-requests/ask",
        "/pull-requests/act",
        "/answer",
        "/into-project",
        "/organize",
        "/put-back",
        "/threads/rules",
        "/actions/run",
        "/approve",
        "/revise",
        "/run-check",
        "/pick",
    ];
    let path = req.uri().path();
    let goes_on = req.method() == axum::http::Method::DELETE || WORK.iter().any(|end| path.ends_with(end));
    if req.method() == axum::http::Method::GET || !goes_on {
        return next.run(req).await;
    }
    let done = tokio::spawn(next.run(req)).await;
    done.unwrap_or_else(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "NB Code hit an internal error. Try again."))
}

async fn no_store_html_and_manifest(req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next) -> axum::response::Response {
    let is_manifest = req.uri().path() == "/nb-build.json";
    let mut resp = next.run(req).await;
    let is_html = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| ct.starts_with("text/html"))
        .unwrap_or(false);
    if is_manifest || is_html {
        let headers = resp.headers_mut();
        headers.insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store, no-cache, must-revalidate"));
        headers.insert(axum::http::header::PRAGMA, axum::http::HeaderValue::from_static("no-cache"));
        headers.insert(axum::http::header::EXPIRES, axum::http::HeaderValue::from_static("0"));
    }
    resp
}

/// What other computers in the tailnet can reach directly. They can exchange who works on what: presence,
/// claims on files, notes about finished work and names of projects, all without secrets.
/// No route here runs anything: no threads, agents, terminals, browser, desktops or settings.
/// The project and MCP bundle (`/api/tailscale/*`) is only for the owner's own devices.
pub fn tailscale_peer_router(state: Arc<AppState>) -> Router {
    let gate = crate::access::Gate {
        web: state.web.clone(),
        devices: state.devices.clone(),
        account: crate::account::here(),
        events: state.events_tx.clone(),
    };
    Router::new()
        // The full answer names folders and running threads. Peers only ask whether NB Code is here.
        .route("/api/health", get(|| async { Json(json!({ "ok": true })) }))
        .route("/api/tailscale/bundle", get(tailscale_bundle_api))
        .route("/api/tailscale/apply", post(tailscale_apply_api))
        .route("/api/team/snapshot", get(team_snapshot_api))
        .route("/api/team/gossip", post(team_gossip_api))
        .with_state(state)
        .layer(axum::middleware::from_fn_with_state(gate, crate::access::peer_guard))
        .layer(axum::middleware::from_fn(crate::delivery::protect))
}

async fn api_not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "API route not found" })))
}

fn read_web_dist_build_sha(dist_dir: &std::path::Path) -> Option<String> {
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant, SystemTime};
    type Stamp = (PathBuf, Option<SystemTime>, u64);
    static SHA_CACHE: LazyLock<Mutex<Option<(Instant, Stamp, Option<String>)>>> = LazyLock::new(Mutex::default);
    let path = dist_dir.join("nb-build.json");
    if let Ok(guard) = SHA_CACHE.lock()
        && let Some((at, (cached_path, _, _), val)) = guard.as_ref()
        && *cached_path == path
        && at.elapsed() < Duration::from_secs(5)
    {
        return val.clone();
    }
    let meta = std::fs::metadata(&path).ok();
    let stamp = (path.clone(), meta.as_ref().and_then(|m| m.modified().ok()), meta.as_ref().map(|m| m.len()).unwrap_or(0));
    if let Ok(mut guard) = SHA_CACHE.lock()
        && let Some((at, cached_stamp, val)) = guard.as_mut()
        && *cached_stamp == stamp
    {
        *at = Instant::now();
        return val.clone();
    }
    let parsed = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|val| val.get("sha").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
    if let Ok(mut guard) = SHA_CACHE.lock() {
        *guard = Some((Instant::now(), stamp, parsed.clone()));
    }
    parsed
}
