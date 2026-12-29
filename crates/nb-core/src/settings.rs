use crate::domain::{AutonomyPolicy, ProviderDriverKind, ProviderInstanceConfig, SandboxMode, TeamCollisionPolicy};
use crate::nb_home_dir;
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::SystemTime;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceProfile {
    pub id: String,
    pub name: String,
    /// Icon slug: "gamepad" | "briefcase" | "cpu" | "code" | "video" | "rocket" | "sparkles" | "globe" | "folder"
    #[serde(default = "default_profile_icon")]
    pub icon: String,
    /// Accent hex color (e.g. "#a78bfa", "#60a5fa", "#34d399")
    #[serde(default = "default_profile_color")]
    pub color: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_provider: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
}

fn default_profile_icon() -> String {
    "folder".into()
}

fn default_profile_color() -> String {
    "#60a5fa".into()
}

pub fn default_workspace_profiles() -> Vec<WorkspaceProfile> {
    crate::fleet().profiles.clone()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalNodeConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub context_window: usize,
    pub slots: usize,
    pub kv_quant: String,
    pub default_effort: String,
    pub enabled: bool,
    pub priority: i32,
}

/// For settings files from before a switch was added, when the app did this without asking. New
/// installations start from `HarnessConfig::default` instead.
fn default_harness_true() -> bool {
    true
}

pub const MIN_AUTO_COMPACT_PERCENT: u8 = 50;
pub const MAX_AUTO_COMPACT_PERCENT: u8 = 90;
pub const DEFAULT_AUTO_COMPACT_PERCENT: u8 = 80;

fn default_auto_compact_percent() -> u8 {
    DEFAULT_AUTO_COMPACT_PERCENT
}

/// Keeps the automatic compaction threshold within 50..=90%.
pub fn sanitize_auto_compact_percent(raw: u8) -> u8 {
    raw.clamp(MIN_AUTO_COMPACT_PERCENT, MAX_AUTO_COMPACT_PERCENT)
}

/// Whether the computer may sleep while agents work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepAwake {
    #[default]
    Off,
    OnPower,
    Always,
}

/// What happens when the person tells an agent how things are always or never done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Remembering {
    /// It waits for the person's approval, as does what agents want to remember.
    #[default]
    Suggest,
    Save,
    Off,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessConfig {
    pub doom_loop_guard: bool,
    pub auto_verify_rollback: bool,
    pub ephemeral_subagent_self_repair: bool,
    /// A second agent reads what a helper changed, or tries to disprove what it found.
    #[serde(default = "default_harness_true")]
    pub second_look: bool,
    pub canonical_workspace_lock: bool,
    #[serde(default)]
    pub background_sweeps_enabled: bool,
    /// When true, newly created or imported projects/chats start in FullBypass (`Unsupervised`).
    #[serde(default = "default_harness_true")]
    pub default_full_bypass: bool,
    /// Default OS-level sandbox mode for newly created or imported projects.
    #[serde(default)]
    pub default_sandbox_mode: SandboxMode,
    /// When true, `NB Code.app` prevents macOS display/system sleep via `caffeinate -d -i -w <pid>`.
    #[serde(default = "default_harness_true")]
    pub keep_awake_while_open: bool,
    #[serde(default)]
    pub keep_awake: KeepAwake,
    /// Shows a likely next message in the empty message box. That is one request for each reply. `None` until
    /// `load_user_settings` has looked at what a version before this setting did.
    #[serde(default)]
    pub suggest_replies: Option<bool>,
    /// Agents are asked to answer with charts, diagrams and previews where those say more than text.
    #[serde(default = "default_harness_true")]
    pub visual_replies: bool,
    /// Work that a subscription refuses goes on with another one, where NB Code picked the first. Otherwise it waits.
    #[serde(default)]
    pub failover_on_quota_limit: bool,
    /// Automatically compacts older messages after a reply once measured context reaches `auto_compact_percent`.
    #[serde(default = "default_harness_true")]
    pub auto_compact: bool,
    /// Percent of the model's context window (50..=90, default 80) that triggers automatic compaction.
    #[serde(default = "default_auto_compact_percent")]
    pub auto_compact_percent: u8,
    #[serde(default)]
    pub remember_corrections: Remembering,
    /// Tool servers that can work for several agents run once, and NB Code's own tools need no program for each agent.
    /// Subagents on Claude with the same project, account and rights work in one Claude Code, and a chat that waits for them
    /// has none meanwhile.
    #[serde(default = "default_harness_true")]
    pub share_programs: bool,
    pub fleet_harness_dir: String,
    /// How many helpers of a project worked at once before `most_helpers`. It is kept for the version that a failed update
    /// goes back to, and does nothing here.
    pub max_concurrent_lanes: usize,
    /// How many of them work at once at most, or 0 for as many as the memory has room for. Settings from before have none.
    #[serde(default)]
    pub most_helpers: Option<usize>,
    pub default_effort: String,
    /// What other versions keep here. Some of them can't read the settings at all without it, and an update
    /// that fails goes back to one of those.
    #[serde(flatten)]
    pub others: serde_json::Map<String, serde_json::Value>,
}

/// So many helpers of a project can work at once when the memory decides, or when the person chooses the highest number.
const ALL_HELPERS: usize = 4096;
/// What `max_concurrent_lanes` was for everybody who chose nothing.
const USUAL_LANES: [usize; 3] = [6, 12, 24];

/// What `max_concurrent_lanes` says for an earlier version. Each helper had a program of its own there.
fn default_lanes_for_ram_gb(ram_gb: Option<u64>) -> usize {
    match ram_gb {
        None | Some(..=16) => 6,
        Some(17..=48) => 12,
        Some(49..) => 24,
    }
}

impl HarnessConfig {
    /// `chat_predictions` used to be on for everybody, but did something only with a model router, for free.
    /// Those keep it. Nobody else starts to pay for it.
    fn keep_earlier_suggestions(&mut self, has_router: bool) {
        let was_on = self.others.get("chat_predictions").is_none_or(|on| on == true);
        self.suggest_replies.get_or_insert(was_on && has_router);
    }

    /// A number that nobody chose no longer holds: a helper only starts while there is memory for it.
    fn keep_earlier_limit(&mut self) {
        let was = self.max_concurrent_lanes;
        self.most_helpers.get_or_insert(if USUAL_LANES.contains(&was) { 0 } else { was });
    }

    /// How many helpers of a project can work at once.
    pub fn helpers_at_once(&self) -> usize {
        self.most_helpers.filter(|most| *most > 0).map_or(ALL_HELPERS, |most| most.clamp(4, ALL_HELPERS))
    }

    pub fn default_autonomy_policy(&self) -> AutonomyPolicy {
        if self.default_full_bypass { AutonomyPolicy::FullBypass } else { AutonomyPolicy::Propose }
    }
}

impl Default for HarnessConfig {
    fn default() -> Self {
        Self {
            doom_loop_guard: true,
            auto_verify_rollback: true,
            ephemeral_subagent_self_repair: true,
            second_look: true,
            canonical_workspace_lock: true,
            background_sweeps_enabled: false,
            default_full_bypass: false,
            default_sandbox_mode: SandboxMode::Off,
            keep_awake_while_open: false,
            keep_awake: KeepAwake::Off,
            suggest_replies: Some(false),
            visual_replies: true,
            failover_on_quota_limit: false,
            auto_compact: true,
            auto_compact_percent: DEFAULT_AUTO_COMPACT_PERCENT,
            remember_corrections: Remembering::Suggest,
            share_programs: true,
            fleet_harness_dir: String::new(),
            max_concurrent_lanes: default_lanes_for_ram_gb(crate::machine::all_memory().map(|bytes| bytes >> 30)),
            most_helpers: Some(0),
            default_effort: "xhigh".into(),
            others: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PrivacyConfig {
    /// Always false — NB Code ships with zero external telemetry and requires no account.
    pub external_telemetry: bool,
    pub local_training_capture: bool,
    /// Kept for compatibility with earlier settings files; mirrors `training_destination == "rclone"`.
    pub google_drive_sync_enabled: bool,
    pub rclone_remote: String,
    /// "local" (default), "folder" (local/mounted path), or "rclone" (Google Drive or other cloud remote).
    #[serde(default)]
    pub training_destination: String,
    /// Destination path when `training_destination == "folder"`.
    #[serde(default)]
    pub local_export_folder: String,
}

impl PrivacyConfig {
    pub fn effective_destination(&self) -> &str {
        match self.training_destination.trim() {
            "folder" => "folder",
            "rclone" => "rclone",
            "local" => "local",
            _ if self.google_drive_sync_enabled => "rclone",
            _ => "local",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TailscalePeerInfo {
    pub hostname: String,
    pub dns_name: String,
    pub tailscale_ip: String,
    pub os: String,
    pub online: bool,
    /// Whether it belongs to this computer's Tailscale user. A tailnet can hold other people's devices.
    pub same_owner: bool,
    pub nb_code_reachable: bool,
    pub nb_code_url: String,
    pub last_synced_at: Option<String>,
}

fn default_thread_host_setting() -> String {
    "mac".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TailscaleStatus {
    pub installed: bool,
    pub connected: bool,
    pub self_hostname: Option<String>,
    pub self_ip: Option<String>,
    pub self_dns: Option<String>,
    /// "macos", "linux" or "windows".
    #[serde(default)]
    pub self_os: String,
    pub listen_port: u16,
    pub tailscale_bind_enabled: bool,
    #[serde(default = "default_thread_host_setting")]
    pub default_thread_host: String,
    pub peers: Vec<TailscalePeerInfo>,
    pub manual_peers: Vec<String>,
}

pub const MIN_CUSTOM_MAX_TOKENS: u32 = 64;
pub const MAX_CUSTOM_MAX_TOKENS: u32 = 1_000_000;

/// Sanitizes an optional custom max-output-token budget.
/// `None` or `Some(0)` means Unlimited (`None`). Any positive value clamps to `[64, 1_000_000]`.
pub fn sanitize_max_tokens(raw: Option<u32>) -> Option<u32> {
    raw.filter(|&v| v > 0).map(|v| v.clamp(MIN_CUSTOM_MAX_TOKENS, MAX_CUSTOM_MAX_TOKENS))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelGovernanceConfig {
    /// Disabled models ("provider_id::model_id" or bare "model_id"). Blocked from UI AND all orchestrators.
    #[serde(default)]
    pub disabled_models: Vec<String>,
    /// Disabled reasoning effort levels ("low" | "medium" | "high" | "xhigh"). Blocked from UI AND all orchestrators.
    #[serde(default)]
    pub disabled_efforts: Vec<String>,
    /// Preferred provider priority order for Frontier Orchestrator.
    #[serde(default = "default_frontier_priority")]
    pub frontier_orchestrator_priority: Vec<String>,
    /// When true, Frontier Orchestrator spawns bounded subagents on Local Cluster first.
    #[serde(default = "default_true")]
    pub orchestrator_local_subagents: bool,
    /// Per-model custom output token budget ("provider_id::model_id" -> positive integer).
    /// Absent or 0 means Unlimited (zero artificial cap on local GPUs; full window on routed APIs).
    #[serde(default)]
    pub max_output_tokens_by_model: HashMap<String, u32>,
}

fn default_frontier_priority() -> Vec<String> {
    vec!["antigravity".into(), "claude-code".into(), "codex".into(), "muse".into(), "cursor".into()]
}

/// The maker's own name of a model. A server of your own that answers for several accounts may put a prefix
/// before it, as in `t3-oauth-claude-fable-5-2` or `t3-oauth-codex-gpt-6.1-sol`. Settings and conversations
/// contain such names, so they have to keep working.
pub fn sanitize_model_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("t3-oauth-claude-claude-") {
        return format!("claude-{rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("t3-oauth-claude-") {
        return if rest.starts_with("claude-") { rest.to_string() } else { format!("claude-{rest}") };
    }
    if let Some(rest) = trimmed.strip_prefix("t3-oauth-codex-") {
        return rest.to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("t3-oauth-xai-") {
        return rest.to_string();
    }
    trimmed.to_string()
}

impl Default for ModelGovernanceConfig {
    fn default() -> Self {
        Self {
            disabled_models: vec![],
            disabled_efforts: vec![],
            frontier_orchestrator_priority: default_frontier_priority(),
            orchestrator_local_subagents: true,
            max_output_tokens_by_model: HashMap::new(),
        }
    }
}

impl ModelGovernanceConfig {
    pub fn max_output_tokens_for(&self, provider_id: &str, model_id: &str) -> Option<u32> {
        let p = provider_id.trim().to_lowercase();
        let m = sanitize_model_id(model_id).trim().to_lowercase();
        let scoped = format!("{p}::{m}");
        let wildcard = format!("{p}::*");
        for (k, &v) in &self.max_output_tokens_by_model {
            if k.trim().to_lowercase() == scoped {
                return sanitize_max_tokens(Some(v));
            }
        }
        for (k, &v) in &self.max_output_tokens_by_model {
            if k.trim().to_lowercase() == wildcard {
                return sanitize_max_tokens(Some(v));
            }
        }
        None
    }
    pub fn is_model_enabled(&self, provider_id: &str, model_id: &str) -> bool {
        let p = provider_id.trim().to_lowercase();
        let m = model_id.trim().to_lowercase();
        let scoped = format!("{p}::{m}");
        !self.disabled_models.iter().any(|entry| {
            let e = entry.trim().to_lowercase();
            e == scoped || e == m
        })
    }

    pub fn is_effort_enabled(&self, effort: &str) -> bool {
        let e = effort.trim().to_lowercase();
        !self.disabled_efforts.iter().any(|d| d.trim().to_lowercase() == e)
    }

    pub fn resolve_effort(&self, requested: &str) -> String {
        let req = requested.trim().to_lowercase();
        if !req.is_empty() && self.is_effort_enabled(&req) {
            return req;
        }
        for candidate in ["high", "xhigh", "max", "ultra", "persistent", "medium", "low", "turbo"] {
            if self.is_effort_enabled(candidate) {
                return candidate.into();
            }
        }
        "high".into()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePreferences {
    #[serde(default = "default_true")]
    pub auto_check_enabled: bool,
    #[serde(default = "default_check_interval_hours")]
    pub check_interval_hours: u64,
    #[serde(default = "default_update_channel")]
    pub channel: String,
    #[serde(default)]
    pub custom_feed_url: String,
    #[serde(default = "default_true")]
    pub show_whats_new_popups: bool,
    /// Puts newly released models in the model picker without asking.
    #[serde(default = "default_true")]
    pub auto_add_models: bool,
    #[serde(default)]
    pub last_seen_version: Option<String>,
    #[serde(default)]
    pub dismissed_notice_version: Option<String>,
}

fn default_check_interval_hours() -> u64 {
    6
}

fn default_update_channel() -> String {
    "stable".into()
}

impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            auto_check_enabled: true,
            check_interval_hours: 6,
            channel: "stable".into(),
            custom_feed_url: String::new(),
            show_whats_new_popups: true,
            auto_add_models: true,
            last_seen_version: None,
            dismissed_notice_version: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_team_member_name")]
    pub member_name: String,
    #[serde(default = "default_team_member_color")]
    pub member_color: String,
    #[serde(default)]
    pub collision_policy: TeamCollisionPolicy,
    #[serde(default = "default_true")]
    pub share_active_claims: bool,
    #[serde(default = "default_true")]
    pub share_turn_receipts: bool,
    #[serde(default = "default_team_sync_interval")]
    pub auto_sync_interval_secs: u64,
    #[serde(default = "default_team_lease_ttl")]
    pub lease_ttl_secs: u64,
    /// Always "strict_byo_seat": nobody can use the agents of another computer. `tailscale_peer_router` sees to that.
    #[serde(default = "default_sovereignty_mode")]
    pub execution_sovereignty: String,
}

fn default_team_member_name() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "dev".into())
}

fn default_team_member_color() -> String {
    "#60a5fa".into()
}

fn default_team_sync_interval() -> u64 {
    10
}

fn default_team_lease_ttl() -> u64 {
    900
}

fn default_sovereignty_mode() -> String {
    "strict_byo_seat".into()
}

/// Sharing with a tailnet starts when the owner turns it on. Settings saved before that rule, which
/// say nothing about teams, belong to someone for whom it was already on.
fn team_already_on() -> TeamConfig {
    TeamConfig { enabled: true, ..TeamConfig::default() }
}

impl Default for TeamConfig {
    fn default() -> Self {
        Self {
            // Looks for NB Code on every computer in the user's Tailscale network and shares summaries
            // of replies with those it finds, so it waits for the user to turn it on.
            enabled: false,
            member_name: default_team_member_name(),
            member_color: default_team_member_color(),
            collision_policy: TeamCollisionPolicy::Advisory,
            share_active_claims: true,
            share_turn_receipts: true,
            auto_sync_interval_secs: default_team_sync_interval(),
            lease_ttl_secs: default_team_lease_ttl(),
            execution_sovereignty: default_sovereignty_mode(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedUserSettings {
    #[serde(default)]
    pub custom_providers: Vec<ProviderInstanceConfig>,
    #[serde(default)]
    pub disabled_provider_ids: Vec<String>,
    #[serde(default)]
    pub local_nodes: Vec<LocalNodeConfig>,
    #[serde(default)]
    pub harness: HarnessConfig,
    #[serde(default)]
    pub model_governance: ModelGovernanceConfig,
    #[serde(default)]
    pub privacy: PrivacyConfig,
    #[serde(default)]
    pub updates: UpdatePreferences,
    #[serde(default = "team_already_on")]
    pub team: TeamConfig,
    #[serde(default)]
    pub tailscale_bind_enabled: bool,
    #[serde(default = "default_thread_host_setting")]
    pub default_thread_host: String,
    #[serde(default)]
    pub manual_peers: Vec<String>,
    #[serde(default)]
    pub peer_sync_timestamps: HashMap<String, String>,
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default = "default_workspace_profiles")]
    pub profiles: Vec<WorkspaceProfile>,
    #[serde(default)]
    pub active_profile_id: Option<String>,
    #[serde(default)]
    pub spending: crate::usage_log::SpendingLimits,
    #[serde(default)]
    pub sidebar: SidebarConfig,
    #[serde(default)]
    pub thread_rules: ThreadRules,
    /// In the order they were added.
    #[serde(default)]
    pub favorite_models: Vec<FavoriteModel>,
    /// What T3 Code had was taken over, so NB Code doesn't look there any more.
    #[serde(default)]
    pub left_t3: bool,
    /// Somebody new who didn't import anything: what is signed in at T3 Code stays there.
    #[serde(default)]
    pub t3_not_asked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_models: Option<OwnModels>,
    /// A program of the person's own that says what is left of their accounts, with its arguments. None runs without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_command: Option<String>,
    /// What to call the plans that program tells of and that are no provider here, by their id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub usage_labels: BTreeMap<String, String>,
    /// Where a second key of a provider is, by its id: one that may read the account's spending, and sends no message.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub admin_key_refs: BTreeMap<String, String>,
    #[serde(default)]
    pub show_and_tell: ShowAndTell,
}

/// The small chat over other apps, in which the person draws around what they mean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShowAndTell {
    /// Off until the person turns it on, because macOS then asks for permissions.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_show_shortcut")]
    pub shortcut: String,
    /// The thread it talks to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}

fn default_show_shortcut() -> String {
    "ctrl+alt+s".into()
}

impl Default for ShowAndTell {
    fn default() -> Self {
        Self { enabled: false, shortcut: default_show_shortcut(), thread: None }
    }
}

/// The keys that `Hotkey.swift` knows besides letters, digits and F1 to F12.
const SHOW_KEYS: [&str; 25] = [
    "=",
    "-",
    "]",
    "[",
    "'",
    ";",
    "\\",
    ",",
    "/",
    ".",
    "`",
    "space",
    "enter",
    "tab",
    "escape",
    "backspace",
    "delete",
    "home",
    "end",
    "pageup",
    "pagedown",
    "left",
    "right",
    "up",
    "down",
];

impl ShowAndTell {
    /// A shortcut as it is saved, such as `ctrl+alt+s`, or what is wrong with it.
    pub fn shortcut_from(typed: &str) -> Result<String, &'static str> {
        const MODIFIERS: [&str; 4] = ["ctrl", "alt", "shift", "cmd"];
        let mut held = [false; 4];
        let mut key = None;
        for part in typed.to_ascii_lowercase().split('+').map(str::trim) {
            let part = match part {
                "control" => "ctrl",
                "opt" | "option" => "alt",
                "command" | "meta" | "super" => "cmd",
                "return" => "enter",
                "esc" => "escape",
                part => part,
            };
            if let Some(at) = MODIFIERS.iter().position(|modifier| *modifier == part) {
                held[at] = true;
            } else if !is_show_key(part) {
                return Err("This shortcut has a key that can't be used.");
            } else if key.replace(part.to_owned()).is_some() {
                return Err("Use one key together with ⌃, ⌥, ⇧ or ⌘.");
            }
        }
        let key = key.ok_or("A shortcut needs a key besides ⌃, ⌥, ⇧ or ⌘.")?;
        if held == [false; 4] {
            return Err("A shortcut needs ⌃, ⌥ or ⌘, or it would go off while you type.");
        }
        // It works in every app, so ⇧S would take the capital S away from all of them.
        if held == [false, false, true, false] && !(key.len() > 1 && key.starts_with('f')) {
            return Err("⇧ alone is for typing. Add ⌃, ⌥ or ⌘.");
        }
        let held = MODIFIERS.into_iter().zip(held).filter_map(|(modifier, held)| held.then_some(modifier));
        Ok(held.chain([key.as_str()]).collect::<Vec<_>>().join("+"))
    }
}

fn is_show_key(key: &str) -> bool {
    (1..=12).any(|number| key == format!("f{number}"))
        || SHOW_KEYS.contains(&key)
        || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric())
}

/// A model the person wants at hand, with the provider it runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteModel {
    pub provider_id: String,
    pub model: String,
}

/// Something with which an agent acts as the person outside a project's folder. Having it doesn't mean that nobody is
/// asked: that is up to the tool and to how much the project is supervised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// The mouse and keyboard of a computer.
    Computer,
    /// The person's saved logins.
    SignIn,
}

impl Capability {
    pub const ALL: [Self; 2] = [Self::Computer, Self::SignIn];

    pub fn is_on(self, project_id: &str) -> bool {
        self.is_on_in(&nb_home_dir(), project_id)
    }

    fn is_on_in(self, home: &Path, project_id: &str) -> bool {
        ProjectCapabilities::read(home).0.get(project_id).and_then(|chosen| chosen.get(&self)) != Some(&false)
    }

    /// Turns those that are named on or off for a project.
    pub fn choose(project_id: &str, chosen: BTreeMap<Self, bool>) -> Result<()> {
        Self::choose_in(&nb_home_dir(), project_id, chosen)
    }

    fn choose_in(home: &Path, project_id: &str, chosen: BTreeMap<Self, bool>) -> Result<()> {
        static TURN: Mutex<()> = Mutex::new(());
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all = ProjectCapabilities::read(home);
        all.0.entry(project_id.into()).or_default().extend(chosen);
        crate::files::write(&home.join(CAPABILITIES_FILE), &all)
    }

    /// What an agent hears where it is off.
    pub fn refusal(self) -> String {
        let what = match self {
            Self::Computer => "use the mouse and keyboard of a computer",
            Self::SignIn => "sign in with the person's saved logins",
        };
        format!(
            "Agents in this project may not {what}. Only the person can change that. Go on without it and say in your reply what you could not do"
        )
    }
}

/// Not part of the settings: an older version leaves out what it doesn't know when it saves those, and everything
/// would be on again.
const CAPABILITIES_FILE: &str = "project-capabilities.json";

/// What the person has turned off or on, by project ID. What isn't there is on.
#[derive(Default, Serialize, Deserialize)]
struct ProjectCapabilities(HashMap<String, BTreeMap<Capability, bool>>);

impl ProjectCapabilities {
    fn read(home: &Path) -> Self {
        let file = home.join(CAPABILITIES_FILE);
        if file.exists() { crate::files::read(&file) } else { Self::in_settings(home) }
    }

    /// Where they were at first.
    fn in_settings(home: &Path) -> Self {
        #[derive(Default, Serialize, Deserialize)]
        struct Settings {
            #[serde(default)]
            project_capabilities: ProjectCapabilities,
        }
        crate::files::read::<Settings>(&home.join("settings.json")).project_capabilities
    }
}

/// Takes over what an earlier version kept in the settings, before one that doesn't know it saves them.
pub fn move_project_capabilities() -> Result<()> {
    move_project_capabilities_in(&nb_home_dir())
}

fn move_project_capabilities_in(home: &Path) -> Result<()> {
    let file = home.join(CAPABILITIES_FILE);
    let found = ProjectCapabilities::in_settings(home);
    if file.exists() || found.0.is_empty() {
        return Ok(());
    }
    crate::files::write(&file, &found)
}

/// How the list of projects and threads is kept, the same in every window and on every device.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarConfig {
    /// Missing until somebody chose one.
    pub project_sort: Option<String>,
    /// The projects a person put in order, by id.
    pub project_order: Vec<String>,
}

/// What NB Code does with threads by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThreadRules {
    /// Names threads from what is said in them, and never over a name a person chose.
    pub name_threads: bool,
    /// Settles finished threads nobody touched for this many days.
    pub settle_after_days: Option<u32>,
    /// Removes the folders of settled threads that work in a separate copy. Their branches stay.
    pub tidy_worktrees: bool,
}

impl Default for ThreadRules {
    fn default() -> Self {
        Self { name_threads: true, settle_after_days: None, tidy_worktrees: false }
    }
}

/// Models the owner trained, which the menus show with a mark and a badge of their own. Set in `settings.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnModels {
    /// What their names start with, such as `acme-`.
    pub prefix: String,
    /// A few letters beside the name.
    pub badge: String,
    /// Whose they are, such as "Acme's own model".
    pub title: String,
}

impl OwnModels {
    pub fn include(&self, model: &str) -> bool {
        !self.prefix.is_empty() && model.get(..self.prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(&self.prefix))
    }

    /// `Acme-30b-tuned` is shown as "ACME 30B Tuned".
    pub fn name(&self, model: &str) -> Option<String> {
        let prefix = self.prefix.trim_end_matches('-');
        let words = model.split('-').filter(|word| !word.is_empty()).map(|word| {
            let size = word.len() > 1 && word.ends_with(['b', 'B']) && word[..word.len() - 1].bytes().all(|c| c.is_ascii_digit());
            if size || word.eq_ignore_ascii_case(prefix) { word.to_uppercase() } else { capitalized(word) }
        });
        self.include(model).then(|| words.collect::<Vec<_>>().join(" "))
    }
}

fn capitalized(word: &str) -> String {
    let version = word.strip_prefix(['v', 'V']).is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    match word.chars().next() {
        Some(first) if !version => first.to_uppercase().chain(word.chars().skip(1)).collect(),
        _ => word.to_lowercase(),
    }
}

/// The owner's own models, or some that include none.
pub fn own_models() -> OwnModels {
    load_user_settings().own_models.unwrap_or_default()
}

impl Default for PersistedUserSettings {
    fn default() -> Self {
        Self {
            custom_providers: vec![],
            disabled_provider_ids: vec![],
            local_nodes: default_local_nodes(),
            harness: HarnessConfig::default(),
            model_governance: ModelGovernanceConfig::default(),
            privacy: PrivacyConfig::default(),
            updates: UpdatePreferences::default(),
            team: TeamConfig::default(),
            tailscale_bind_enabled: false,
            default_thread_host: default_thread_host_setting(),
            manual_peers: vec![],
            peer_sync_timestamps: HashMap::new(),
            onboarding_completed: false,
            profiles: default_workspace_profiles(),
            active_profile_id: None,
            spending: Default::default(),
            sidebar: SidebarConfig::default(),
            thread_rules: ThreadRules::default(),
            favorite_models: vec![],
            left_t3: false,
            t3_not_asked: false,
            own_models: None,
            usage_command: None,
            usage_labels: BTreeMap::new(),
            admin_key_refs: BTreeMap::new(),
            show_and_tell: ShowAndTell::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserSettingsPayload {
    pub providers: Vec<ProviderInstanceConfig>,
    pub local_nodes: Vec<LocalNodeConfig>,
    pub harness: HarnessConfig,
    pub model_governance: ModelGovernanceConfig,
    pub tailscale: TailscaleStatus,
    #[serde(default)]
    pub team: TeamConfig,
    pub privacy: PrivacyConfig,
    pub updates: UpdatePreferences,
    pub onboarding_completed: bool,
    pub profiles: Vec<WorkspaceProfile>,
    pub active_profile_id: Option<String>,
    #[serde(default = "default_thread_host_setting")]
    pub default_thread_host: String,
    /// The providers with an admin key, by their ids.
    pub admin_keys: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveProviderReq {
    pub id: Option<String>,
    pub display_name: String,
    pub driver: String,
    pub base_url: Option<String>,
    pub default_model: String,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub is_open_weight: bool,
    /// Explicit 3-tier category: "frontier" | "open_router" | "local"
    pub provider_tier: Option<String>,
    /// Kept in `keychain` as `dev.nbcode.provider.<id>`, never in the settings file.
    pub api_key: Option<String>,
    /// Kept beside it as `dev.nbcode.provider.<id>.admin`. An empty one forgets what is saved.
    pub admin_key: Option<String>,
}

fn default_true() -> bool {
    true
}

pub fn default_local_nodes() -> Vec<LocalNodeConfig> {
    crate::fleet().local_nodes.clone()
}

pub fn user_settings_path() -> PathBuf {
    nb_home_dir().join("settings.json")
}

/// The settings while one change is made. Whoever wants to change them next waits, so no change is lost.
pub struct SettingsEdit {
    settings: PersistedUserSettings,
    _turn: MutexGuard<'static, ()>,
}

pub fn edit_user_settings() -> SettingsEdit {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    SettingsEdit { settings: load_user_settings(), _turn: turn }
}

impl SettingsEdit {
    /// Lets the next one in.
    pub fn finish(self) -> PersistedUserSettings {
        self.settings
    }
}

impl Deref for SettingsEdit {
    type Target = PersistedUserSettings;

    fn deref(&self) -> &PersistedUserSettings {
        &self.settings
    }
}

impl DerefMut for SettingsEdit {
    fn deref_mut(&mut self) -> &mut PersistedUserSettings {
        &mut self.settings
    }
}

/// Copies of settings files that could not be read in full, newest first.
pub fn unread_settings() -> Vec<PathBuf> {
    crate::files::damaged(&user_settings_path())
}

struct CachedSettings {
    path: PathBuf,
    stamp: Option<(Option<SystemTime>, u64)>,
    has_router: bool,
    settings: Arc<PersistedUserSettings>,
}

static SETTINGS_CACHE: LazyLock<RwLock<Option<CachedSettings>>> = LazyLock::new(RwLock::default);
static SETTINGS_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Monotonic version bumped whenever `settings.json` reloads or is saved (for cheap API response cache keys).
pub fn settings_version() -> u64 {
    SETTINGS_VERSION.load(std::sync::atomic::Ordering::Acquire)
}

fn settings_stamp(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

pub fn load_user_settings() -> PersistedUserSettings {
    let path = user_settings_path();
    let stamp = settings_stamp(&path);
    let has_router = crate::fleet_proxy_origin().is_some();
    if let Some(cached) = SETTINGS_CACHE.read().unwrap_or_else(PoisonError::into_inner).as_ref()
        && cached.path == path
        && cached.stamp == stamp
        && cached.has_router == has_router
    {
        return (*cached.settings).clone();
    }
    let mut cfg: PersistedUserSettings = crate::files::read(&path);
    if cfg.local_nodes.is_empty() {
        cfg.local_nodes = default_local_nodes();
    }
    for required in ["claude-code", "codex", "muse"] {
        if !cfg.model_governance.frontier_orchestrator_priority.iter().any(|x| x == required) {
            cfg.model_governance.frontier_orchestrator_priority.push(required.into());
        }
    }
    cfg.model_governance.disabled_models =
        cfg.model_governance
            .disabled_models
            .into_iter()
            .map(|entry| {
                if let Some((p, m)) = entry.split_once("::") { format!("{p}::{}", sanitize_model_id(m)) } else { sanitize_model_id(&entry) }
            })
            .collect();
    cfg.privacy.external_telemetry = false;
    cfg.harness.auto_compact_percent = sanitize_auto_compact_percent(cfg.harness.auto_compact_percent);
    cfg.harness.keep_earlier_suggestions(has_router);
    cfg.harness.keep_earlier_limit();
    let arc = Arc::new(cfg.clone());
    *SETTINGS_CACHE.write().unwrap_or_else(PoisonError::into_inner) = Some(CachedSettings { path, stamp, has_router, settings: arc });
    SETTINGS_VERSION.fetch_add(1, std::sync::atomic::Ordering::Release);
    cfg
}

pub fn save_user_settings(settings: &PersistedUserSettings) -> Result<()> {
    let mut clean = settings.clone();
    clean.privacy.external_telemetry = false;
    clean.harness.auto_compact_percent = sanitize_auto_compact_percent(clean.harness.auto_compact_percent);
    let path = user_settings_path();
    let res = crate::files::write(&path, &clean);
    *SETTINGS_CACHE.write().unwrap_or_else(PoisonError::into_inner) = None;
    SETTINGS_VERSION.fetch_add(1, std::sync::atomic::Ordering::Release);
    res
}

pub fn parse_driver_kind(raw: &str) -> ProviderDriverKind {
    match raw.trim().to_lowercase().replace('_', "").as_str() {
        "anthropicapi" | "anthropic" => ProviderDriverKind::AnthropicApi,
        "openaicompat" | "openai" | "local" | "custom" => ProviderDriverKind::OpenAiCompat,
        "antigravityacp" | "antigravity" => ProviderDriverKind::AntigravityAcp,
        "grokacp" | "grok" => ProviderDriverKind::GrokAcp,
        "claudecli" | "claude" | "claudeagent" => ProviderDriverKind::ClaudeCli,
        "codexcli" | "codex" => ProviderDriverKind::CodexCli,
        "cursorcli" | "cursor" => ProviderDriverKind::CursorCli,
        "musecli" | "muse" => ProviderDriverKind::MuseCli,
        "acpagent" => ProviderDriverKind::AcpAgent,
        _ => ProviderDriverKind::OpenAiCompat,
    }
}

pub fn save_provider_keychain_secret(provider_id: &str, api_key: &str) -> Result<()> {
    crate::keychain::write(&format!("dev.nbcode.provider.{provider_id}"), provider_id, api_key)
}

pub fn infer_provider_tier(p: &ProviderInstanceConfig) -> String {
    match p.provider_tier.trim().to_lowercase().as_str() {
        "orchestrator" => return "orchestrator".into(),
        "local" => return "local".into(),
        "open_router" => return "open_router".into(),
        "frontier" => return "frontier".into(),
        _ => {}
    }
    let id = p.id.to_lowercase();
    if id == "frontier-orchestrator" || id == "persistent-orchestrator" {
        return "orchestrator".into();
    }
    let name = p.display_name.to_lowercase();
    let url = p.base_url.as_deref().unwrap_or("").to_lowercase();

    let is_local_url = url.contains("127.0.0.1")
        || url.contains("localhost")
        || url.contains("http://100.")
        || url.contains("http://192.168.")
        || url.contains("http://10.")
        || crate::fleet::is_at_port(&url, &[4100, 4000, 8090, 8093, 11434, 1234]);
    let is_local_name = id.starts_with("local-")
        || id == "fleet-local"
        || id.contains("glimmer")
        || id.contains("gemma4")
        || id.contains("ollama")
        || id.contains("lmstudio")
        || id.contains("llamacpp")
        || id.contains("vllm")
        || id.contains("mlx");
    if matches!(p.driver, ProviderDriverKind::MuseCli) {
        return "frontier".into();
    }
    if is_local_url || is_local_name {
        return "local".into();
    }

    let is_router = [
        "nbrouter",
        "trustedrouter",
        "openrouter",
        "together",
        "fireworks",
        "deepseek",
        "groq",
        "mistral",
        "baseten",
        "cerebras",
        "hyperbolic",
        "novita",
        "huggingface",
        "chutes",
        "nebius",
        "deepinfra",
        "parasail",
        "sambanova",
        "perplexity",
    ]
    .iter()
    .any(|kw| id.contains(kw) || name.contains(kw) || url.contains(kw));
    if is_router || (p.is_open_weight && !url.is_empty()) {
        return "open_router".into();
    }
    if p.is_open_weight { "local".into() } else { "frontier".into() }
}

/// Applies user's persisted custom providers, enable/disable overrides, and clean cluster
/// consolidation on top of those found on this computer.
/// Never surfaces single-PC hardware nodes as separate chat providers — `fleet-local` ("Local Cluster")
/// stands for all of them, behind the user's own model router.
pub fn merge_providers_with_settings(base: Vec<ProviderInstanceConfig>, settings: &PersistedUserSettings) -> Vec<ProviderInstanceConfig> {
    let mut map: HashMap<String, ProviderInstanceConfig> = HashMap::new();
    let has_cursor = base.iter().any(|p| p.id == "cursor") || settings.custom_providers.iter().any(|p| p.id == "cursor");

    for mut p in base {
        // One computer of the local cluster isn't a choice of its own.
        if crate::fleet().is_local_alias(&p.id) || (p.id == "grok" && has_cursor) {
            continue;
        }
        p.default_model = sanitize_model_id(&p.default_model);
        p.allowed_models = {
            let mut dedup = Vec::new();
            for m in p.allowed_models {
                let clean = sanitize_model_id(&m);
                if !clean.is_empty() && !dedup.contains(&clean) {
                    dedup.push(clean);
                }
            }
            dedup
        };
        match p.id.as_str() {
            "fleet-local" => {
                p.display_name = "Local Cluster".into();
                p.provider_tier = "local".into();
                p.default_model = "local-coder".into();
                p.allowed_models = vec!["local-auto".into(), "local-coder".into(), "local-fast".into(), "local-audio".into()];
            }
            "claude-code" => {
                p.display_name = "Claude Code".into();
                p.provider_tier = "frontier".into();
                if p.default_model.is_empty() || p.default_model.starts_with("t3-oauth-") {
                    p.default_model = "claude-fable-5-2".into();
                }
            }
            "codex" => {
                p.display_name = "OpenAI Codex".into();
                p.provider_tier = "frontier".into();
                if p.default_model.is_empty() {
                    p.default_model = "gpt-6.3-astra".into();
                }
            }
            "antigravity" => {
                p.display_name = "Antigravity".into();
                p.provider_tier = "frontier".into();
                if p.default_model.is_empty() {
                    p.default_model = "gemini-4-neon".into();
                }
            }
            "muse" => {
                p.display_name = "Muse Code".into();
                p.provider_tier = "frontier".into();
                p.is_open_weight = false;
                if p.default_model.is_empty() || p.default_model.contains("glimmer") {
                    p.default_model = "muse-wonder-1.0".into();
                }
            }
            "cursor" => {
                p.display_name = "Cursor".into();
                p.provider_tier = "frontier".into();
                if p.default_model.is_empty() || p.default_model == "grok-4.7-high" {
                    p.default_model = "grok-4.7".into();
                }
            }
            "fleet-trustedrouter" => {
                p.display_name = "TrustedRouter".into();
                p.provider_tier = "open_router".into();
                if p.default_model.is_empty() || p.default_model == "deepseek-v4.1-flash" {
                    p.default_model = "benthecarman/deepseek-v4.1-flash-1214-uncensored".into();
                }
            }
            _ => {}
        }
        if settings.disabled_provider_ids.contains(&p.id) {
            p.enabled = false;
        }
        map.insert(p.id.clone(), p);
    }

    // First-class Frontier Orchestrator (auto-picks best healthy enabled Frontier model + spawns Local Cluster subagents)
    let orch_enabled = !settings.disabled_provider_ids.iter().any(|id| id == "frontier-orchestrator");
    map.insert(
        "frontier-orchestrator".into(),
        ProviderInstanceConfig {
            id: "frontier-orchestrator".into(),
            display_name: "Frontier Orchestrator".into(),
            driver: ProviderDriverKind::OpenAiCompat,
            enabled: orch_enabled,
            is_open_weight: false,
            provider_tier: "orchestrator".into(),
            base_url: None,
            binary_path: None,
            home_path: None,
            default_model: "auto".into(),
            allowed_models: vec!["auto".into()],
            extra_body: None,
            api_key_ref: None,
        },
    );

    // Add any custom/user-edited providers (skipping legacy auto-created single-PC aliases unless custom)
    for p in &settings.custom_providers {
        let mut p = p.clone();
        // A second account is saved before anyone can ask for its models. These two have none called "auto".
        let first = match p.driver {
            ProviderDriverKind::ClaudeCli => Some("claude-fable-5-2"),
            ProviderDriverKind::CodexCli => Some("gpt-6.3-astra"),
            _ => None,
        };
        if let Some(first) = first {
            let no_model = |model: &str| ["", "auto"].contains(&model.trim());
            p.allowed_models.retain(|model| !no_model(model));
            if no_model(&p.default_model) {
                p.default_model = first.into();
            }
        }
        map.insert(p.id.clone(), p);
    }

    // First-class Persistent Orchestrator (∞ Local Cluster × TrustedRouter). It has no models of its own.
    let persistent_enabled = !settings.disabled_provider_ids.iter().any(|id| id == "persistent-orchestrator");
    if ["fleet-local", "fleet-trustedrouter"].iter().any(|id| map.contains_key(*id)) {
        map.entry("persistent-orchestrator".into()).or_insert_with(|| ProviderInstanceConfig {
            id: "persistent-orchestrator".into(),
            display_name: "Persistent Orchestrator (∞)".into(),
            driver: ProviderDriverKind::OpenAiCompat,
            enabled: persistent_enabled,
            is_open_weight: true,
            provider_tier: "orchestrator".into(),
            base_url: None,
            binary_path: None,
            home_path: None,
            default_model: "open-router".into(),
            allowed_models: vec!["open-router".into()],
            extra_body: None,
            api_key_ref: None,
        });
    }

    let mut list: Vec<ProviderInstanceConfig> = map
        .into_values()
        .map(|mut p| {
            p.provider_tier = infer_provider_tier(&p);
            p
        })
        .collect();
    let tier_rank = |p: &ProviderInstanceConfig| match (p.id.as_str(), p.provider_tier.as_str()) {
        ("fleet-local", _) => 0,
        ("frontier-orchestrator", _) | ("persistent-orchestrator", _) | (_, "orchestrator") => 1,
        (_, "local") => 2,
        (_, "open_router") => 3,
        _ => 4,
    };
    list.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| tier_rank(a).cmp(&tier_rank(b)))
            .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
    list
}

/// The Mac app brings its own program, which isn't on the path.
pub fn tailscale_program() -> &'static str {
    ["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale", "tailscale"]
        .into_iter()
        .find(|p| *p == "tailscale" || Path::new(p).is_file())
        .unwrap_or("tailscale")
}

/// Raw `tailscale status --json` for this Mac, or `None` when Tailscale is missing or slow.
pub async fn tailscale_status_json() -> Option<Value> {
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio::process::Command::new(tailscale_program()).args(["status", "--json"]).output(),
    )
    .await;
    let output = out.ok()?.ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

/// Discovers this device's Tailscale identity and peers via `tailscale status --json`
/// and concurrently probes whether NB Code (`:7337/api/health`) is reachable on online peers.
pub async fn discover_tailscale_status(settings: &PersistedUserSettings, listen_port: u16) -> TailscaleStatus {
    let mut installed = false;
    let mut connected = false;
    let mut self_hostname = None;
    let mut self_ip = None;
    let mut self_dns = None;
    let mut raw_peers: Vec<TailscalePeerInfo> = Vec::new();

    if let Some(val) = tailscale_status_json().await {
        installed = true;
        connected = val["BackendState"].as_str() == Some("Running");
        if let Some(s) = val.get("Self") {
            self_hostname = s["HostName"].as_str().map(String::from);
            self_dns = s["DNSName"].as_str().map(|d| d.trim_end_matches('.').to_string());
            self_ip = s["TailscaleIPs"].as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).map(String::from);
        }
        if let Some(peers_obj) = val.get("Peer").and_then(|v| v.as_object()) {
            for (_k, p) in peers_obj {
                let ip = p["TailscaleIPs"].as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).unwrap_or("").to_string();
                if ip.is_empty() {
                    continue;
                }
                let hostname = p["HostName"].as_str().unwrap_or(&ip).to_string();
                let dns_name = p["DNSName"].as_str().unwrap_or("").trim_end_matches('.').to_string();
                let os = p["OS"].as_str().unwrap_or("unknown").to_string();
                let online = p["Online"].as_bool().unwrap_or(false);
                let nb_url = format!("http://{ip}:{listen_port}");
                let last_synced_at = settings.peer_sync_timestamps.get(&nb_url).cloned();
                raw_peers.push(TailscalePeerInfo {
                    hostname,
                    dns_name,
                    tailscale_ip: ip,
                    os,
                    online,
                    same_owner: p["UserID"].is_u64() && p["UserID"] == val["Self"]["UserID"],
                    nb_code_reachable: false,
                    nb_code_url: nb_url,
                    last_synced_at,
                });
            }
        }
    }

    // Add manual peers if not already in discovered peers
    for m in &settings.manual_peers {
        let trimmed = m.trim().trim_end_matches('/').to_string();
        if trimmed.is_empty() {
            continue;
        }
        let nb_url = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            trimmed
        } else if trimmed.contains(':') {
            format!("http://{trimmed}")
        } else {
            format!("http://{trimmed}:{listen_port}")
        };
        if !raw_peers.iter().any(|p| p.nb_code_url == nb_url) {
            raw_peers.push(TailscalePeerInfo {
                hostname: nb_url.replace("http://", "").replace("https://", ""),
                dns_name: String::new(),
                tailscale_ip: nb_url.clone(),
                os: "manual".into(),
                online: true,
                same_owner: true,
                nb_code_reachable: false,
                nb_code_url: nb_url.clone(),
                last_synced_at: settings.peer_sync_timestamps.get(&nb_url).cloned(),
            });
        }
    }

    // Concurrently probe online peers for NB Code `/api/health` (900ms timeout)
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_millis(900)).build().unwrap_or_default();

    let mut handles = Vec::new();
    for mut p in raw_peers {
        let cli = client.clone();
        handles.push(tokio::spawn(async move {
            if p.online {
                let url = format!("{}/api/health", p.nb_code_url.trim_end_matches('/'));
                if let Ok(resp) = cli.get(&url).send().await
                    && resp.status().is_success()
                {
                    p.nb_code_reachable = true;
                }
            }
            p
        }));
    }

    let mut peers = Vec::new();
    for h in handles {
        if let Ok(p) = h.await {
            peers.push(p);
        }
    }
    peers.sort_by(|a, b| {
        b.nb_code_reachable
            .cmp(&a.nb_code_reachable)
            .then_with(|| b.online.cmp(&a.online))
            .then_with(|| a.hostname.to_lowercase().cmp(&b.hostname.to_lowercase()))
    });

    TailscaleStatus {
        installed,
        connected,
        self_hostname,
        self_ip,
        self_dns,
        self_os: std::env::consts::OS.into(),
        listen_port,
        tailscale_bind_enabled: settings.tailscale_bind_enabled,
        default_thread_host: settings.default_thread_host.clone(),
        peers,
        manual_peers: settings.manual_peers.clone(),
    }
}

pub fn record_peer_sync_time(peer_url: &str) {
    let mut cfg = edit_user_settings();
    cfg.peer_sync_timestamps.insert(peer_url.trim_end_matches('/').to_string(), Utc::now().to_rfc3339());
    let _ = save_user_settings(&cfg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_account_starts_with_a_model_that_exists() {
        let account = |driver: &str, model: &str| -> ProviderInstanceConfig {
            serde_json::from_value(
                serde_json::json!({ "id": format!("custom-{driver}"), "display_name": "Second", "driver": driver, "enabled": true,
                "is_open_weight": false, "default_model": model, "allowed_models": [model] }),
            )
            .unwrap()
        };
        let listed = |driver: &str, model: &str| {
            let settings = PersistedUserSettings { custom_providers: vec![account(driver, model)], ..Default::default() };
            let all = merge_providers_with_settings(vec![], &settings);
            let one = all.into_iter().find(|p| p.id == format!("custom-{driver}")).unwrap();
            (one.default_model, one.allowed_models)
        };
        assert_eq!(listed("claude_cli", "auto"), ("claude-fable-5-2".into(), vec![]));
        assert_eq!(listed("codex_cli", ""), ("gpt-6.3-astra".into(), vec![]));
        assert_eq!(listed("codex_cli", "gpt-6-sol"), ("gpt-6-sol".into(), vec!["gpt-6-sol".to_string()]));
        assert_eq!(listed("cursor_cli", "auto").0, "auto", "Cursor chooses by itself");
    }

    #[test]
    fn sharing_with_a_tailnet_is_off_until_chosen_but_stays_on_for_those_who_had_it() {
        assert!(!PersistedUserSettings::default().team.enabled, "a new install");
        let saved = |json: &str| serde_json::from_str::<PersistedUserSettings>(json).unwrap().team.enabled;
        assert!(saved("{}"), "saved by a version that shared without saying so");
        assert!(saved(r#"{"team":{"member_name":"Sam"}}"#));
        assert!(saved(r#"{"team":{"enabled":true}}"#));
        assert!(!saved(r#"{"team":{"enabled":false}}"#));
        let new_install = serde_json::to_string(&PersistedUserSettings::default()).unwrap();
        assert!(!saved(&new_install), "still off after the first save");
    }

    #[test]
    fn suggestions_stay_only_for_those_who_had_them_for_free() {
        let after_update = |saved: serde_json::Value, has_router: bool| {
            let mut harness = serde_json::to_value(HarnessConfig::default()).unwrap();
            harness.as_object_mut().unwrap().remove("suggest_replies");
            harness.as_object_mut().unwrap().extend(saved.as_object().unwrap().clone());
            let mut harness: HarnessConfig = serde_json::from_value(harness).unwrap();
            harness.keep_earlier_suggestions(has_router);
            harness
        };
        let json = |value: &str| serde_json::from_str(value).unwrap();
        assert_eq!(after_update(json(r#"{"chat_predictions":true}"#), true).suggest_replies, Some(true));
        assert_eq!(after_update(json(r#"{"chat_predictions":true}"#), false).suggest_replies, Some(false));
        assert_eq!(after_update(json(r#"{"chat_predictions":false}"#), true).suggest_replies, Some(false));
        assert_eq!(after_update(json(r#"{"suggest_replies":false,"chat_predictions":true}"#), true).suggest_replies, Some(false));
        assert_eq!(HarnessConfig::default().suggest_replies, Some(false), "a new installation");
        let kept = after_update(json(r#"{"chat_predictions":true}"#), true);
        assert_eq!(serde_json::to_value(kept).unwrap()["chat_predictions"], true, "for a version that is gone back to");
    }

    #[test]
    fn a_shortcut_over_all_apps_needs_a_key_that_is_held_and_one_that_is_pressed() {
        for (typed, saved) in [
            ("ctrl+alt+s", "ctrl+alt+s"),
            ("Option + Control + S", "ctrl+alt+s"),
            ("cmd+shift+esc", "shift+cmd+escape"),
            ("shift+f5", "shift+f5"),
            ("ctrl+/", "ctrl+/"),
            ("cmd+return", "cmd+enter"),
        ] {
            assert_eq!(ShowAndTell::shortcut_from(typed).as_deref(), Ok(saved), "{typed}");
        }
        for typed in
            ["", "s", "f5", "ctrl", "ctrl+alt", "shift+s", "shift+space", "ctrl+s+d", "ctrl+f13", "ctrl+f01", "ctrl+", "ctrl++", "ctrl+é"]
        {
            assert!(ShowAndTell::shortcut_from(typed).is_err(), "{typed}");
        }
        assert_eq!(ShowAndTell::shortcut_from(&default_show_shortcut()), Ok(default_show_shortcut()));
    }

    #[test]
    fn as_many_agents_work_at_once_as_the_memory_has_room_for_or_the_person_chose() {
        assert_eq!(HarnessConfig::default().helpers_at_once(), 4096, "a new installation, on every computer");
        let after_update = |lanes: usize, more: serde_json::Value| {
            let mut saved = serde_json::to_value(HarnessConfig::default()).unwrap();
            saved.as_object_mut().unwrap().remove("most_helpers");
            saved["max_concurrent_lanes"] = lanes.into();
            saved.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let mut read: HarnessConfig = serde_json::from_value(saved).unwrap();
            read.keep_earlier_limit();
            assert_eq!(read.max_concurrent_lanes, lanes, "for a version that is gone back to");
            read.helpers_at_once()
        };
        for ram_gb in [None, Some(8), Some(16), Some(17), Some(48), Some(49), Some(128)] {
            assert_eq!(after_update(default_lanes_for_ram_gb(ram_gb), serde_json::json!({})), 4096, "nobody chose it: {ram_gb:?}");
        }
        assert_eq!([4, 5, 64].map(|lanes| after_update(lanes, serde_json::json!({}))), [4, 5, 64], "someone chose it");
        let chosen = [6, 1, 9999].map(|most| after_update(6, serde_json::json!({ "most_helpers": most })));
        assert_eq!(chosen, [6, 4, 4096], "chosen here");
    }

    #[test]
    fn a_new_installation_asks_first_and_shares_nothing() {
        let new = PersistedUserSettings::default();
        assert!(!new.show_and_tell.enabled, "macOS asks for nothing before the person turned it on");
        let saved: PersistedUserSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(saved.show_and_tell, ShowAndTell::default(), "saved by a version without it");
        assert_eq!(new.harness.default_autonomy_policy(), AutonomyPolicy::Propose);
        assert!(!new.harness.keep_awake_while_open);
        assert!(!new.team.enabled);
        assert!(!new.tailscale_bind_enabled);
        // Only what this computer's own fleet.json lists, which is nothing without one.
        assert_eq!(new.local_nodes.len(), crate::fleet().local_nodes.len());
        assert_eq!(new.profiles.len(), crate::fleet().profiles.len());
    }

    /// Defaults became careful for new installations. Someone whose settings were saved before a switch
    /// existed keeps what the app did for them until then.
    #[test]
    fn settings_saved_before_a_switch_existed_keep_their_behaviour() {
        let mut saved = serde_json::to_value(PersistedUserSettings::default()).unwrap();
        saved.as_object_mut().unwrap().remove("team");
        let harness = saved["harness"].as_object_mut().unwrap();
        harness.remove("default_full_bypass");
        harness.remove("keep_awake_while_open");

        let old: PersistedUserSettings = serde_json::from_value(saved).unwrap();
        assert_eq!(old.harness.default_autonomy_policy(), AutonomyPolicy::FullBypass);
        assert!(old.harness.keep_awake_while_open && old.harness.keep_awake == KeepAwake::Off);
        assert!(old.team.enabled);
    }

    #[test]
    fn auto_compact_defaults_for_old_settings_and_clamps_threshold() {
        let mut saved = serde_json::to_value(PersistedUserSettings::default()).unwrap();
        let harness = saved["harness"].as_object_mut().unwrap();
        harness.remove("auto_compact");
        harness.remove("auto_compact_percent");
        let old: PersistedUserSettings = serde_json::from_value(saved).unwrap();
        assert!(old.harness.auto_compact);
        assert_eq!(old.harness.auto_compact_percent, DEFAULT_AUTO_COMPACT_PERCENT);
        assert_eq!(sanitize_auto_compact_percent(0), MIN_AUTO_COMPACT_PERCENT);
        assert_eq!(sanitize_auto_compact_percent(49), MIN_AUTO_COMPACT_PERCENT);
        assert_eq!(sanitize_auto_compact_percent(75), 75);
        assert_eq!(sanitize_auto_compact_percent(91), MAX_AUTO_COMPACT_PERCENT);
    }

    /// 0.8.0 and older refuse the whole file without these three, which no longer do anything.
    #[test]
    fn an_older_version_can_still_read_settings_saved_by_this_one() {
        let mut saved = serde_json::to_value(PersistedUserSettings::default()).unwrap();
        assert!(!saved.to_string().contains("local_first_routing"), "a new installation doesn't get them");
        for name in ["hashline_anchor_edit", "lazy_sweep_masking", "local_first_routing"] {
            saved["harness"][name] = false.into();
        }
        let read: PersistedUserSettings = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap()["harness"], saved["harness"]);
    }

    #[test]
    fn model_governance_token_budget_defaults_and_clamping() {
        let mut gov = ModelGovernanceConfig::default();
        assert_eq!(gov.max_output_tokens_for("fleet-local", "local-coder"), None);
        assert_eq!(sanitize_max_tokens(None), None);
        assert_eq!(sanitize_max_tokens(Some(0)), None);
        assert_eq!(sanitize_max_tokens(Some(10)), Some(MIN_CUSTOM_MAX_TOKENS));
        assert_eq!(sanitize_max_tokens(Some(16384)), Some(16384));

        gov.max_output_tokens_by_model.insert("fleet-local::local-coder".into(), 16384);
        gov.max_output_tokens_by_model.insert("fleet-trustedrouter::*".into(), 8192);
        gov.max_output_tokens_by_model.insert("fleet-local::local-fast".into(), 0);

        assert_eq!(gov.max_output_tokens_for("fleet-local", "local-coder"), Some(16384));
        assert_eq!(gov.max_output_tokens_for("fleet-local", "local-fast"), None);
        assert_eq!(gov.max_output_tokens_for("fleet-trustedrouter", "benthecarman/deepseek-v4.1-flash-1214-uncensored"), Some(8192));
    }

    #[test]
    fn a_driver_survives_being_sent_to_the_settings_page_and_back() {
        for driver in [
            ProviderDriverKind::OpenAiCompat,
            ProviderDriverKind::AnthropicApi,
            ProviderDriverKind::AntigravityAcp,
            ProviderDriverKind::GrokAcp,
            ProviderDriverKind::ClaudeCli,
            ProviderDriverKind::CodexCli,
            ProviderDriverKind::CursorCli,
            ProviderDriverKind::MuseCli,
            ProviderDriverKind::AcpAgent,
        ] {
            let sent = serde_json::to_value(&driver).unwrap();
            assert_eq!(parse_driver_kind(sent.as_str().unwrap()), driver);
        }
    }

    #[test]
    fn providers_with_the_same_name_keep_their_order() {
        let named = |id: &str| ProviderInstanceConfig {
            id: id.into(),
            display_name: "Acme".into(),
            driver: ProviderDriverKind::OpenAiCompat,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: None,
            home_path: None,
            default_model: "m".into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        };
        let ids = ["acme-1", "acme-2", "acme-3", "acme-4", "acme-5"];
        let settings = PersistedUserSettings { custom_providers: ids.iter().rev().map(|id| named(id)).collect(), ..Default::default() };
        let listed = merge_providers_with_settings(vec![], &settings);
        let listed: Vec<_> = listed.iter().map(|p| p.id.as_str()).filter(|id| id.starts_with("acme")).collect();
        assert_eq!(listed, ids);
    }

    #[test]
    fn the_persistent_orchestrator_is_offered_only_where_it_has_models() {
        let listed = |custom: Vec<ProviderInstanceConfig>| {
            let settings = PersistedUserSettings { custom_providers: custom, ..Default::default() };
            merge_providers_with_settings(vec![], &settings).iter().any(|p| p.id == "persistent-orchestrator")
        };
        assert!(!listed(vec![]));
        let mut cluster = merge_providers_with_settings(vec![], &PersistedUserSettings::default()).remove(0);
        cluster.id = "fleet-local".into();
        assert!(listed(vec![cluster]));
    }

    #[test]
    fn a_capability_stays_off_when_an_older_version_saves_the_settings() {
        let folder = crate::store::tests::Folder::new();
        let (home, settings) = (&folder.0, folder.0.join("settings.json"));
        let on = |capability: Capability, project: &str| capability.is_on_in(home, project);
        assert!(Capability::ALL.iter().all(|capability| on(*capability, "careful")), "on until it is turned off");

        // The first place for them, and what is there counts from the start.
        std::fs::write(&settings, r#"{ "project_capabilities": { "careful": { "computer": false, "sign_in": true } } }"#).unwrap();
        assert!(!on(Capability::Computer, "careful") && on(Capability::SignIn, "careful") && on(Capability::Computer, "other"));
        move_project_capabilities_in(home).unwrap();
        // This version is the first to drop them there, as one that never knew them would.
        let known: PersistedUserSettings = crate::files::read(&settings);
        crate::files::write(&settings, &known).unwrap();
        assert!(!std::fs::read_to_string(&settings).unwrap().contains("project_capabilities"));
        assert!(!on(Capability::Computer, "careful"));

        Capability::choose_in(home, "other", [(Capability::SignIn, false)].into()).unwrap();
        std::fs::write(&settings, r#"{ "project_capabilities": { "careful": { "computer": true } } }"#).unwrap();
        move_project_capabilities_in(home).unwrap();
        assert!(!on(Capability::Computer, "careful") && !on(Capability::SignIn, "other"), "they are taken over once");
        Capability::choose_in(home, "careful", [(Capability::Computer, true)].into()).unwrap();
        assert!(on(Capability::Computer, "careful") && !on(Capability::SignIn, "other"));
    }

    #[test]
    fn new_projects_start_without_the_sandbox_until_the_person_chooses_it() {
        let mut saved = serde_json::to_value(PersistedUserSettings::default()).unwrap();
        saved["harness"].as_object_mut().unwrap().remove("default_sandbox_mode");
        let old: PersistedUserSettings = serde_json::from_value(saved).unwrap();
        assert_eq!((old.harness.default_sandbox_mode, HarnessConfig::default().default_sandbox_mode), (SandboxMode::Off, SandboxMode::Off));

        for (raw, expected) in
            [("workspace_write", SandboxMode::WorkspaceWrite), ("workspace_write_offline", SandboxMode::WorkspaceWriteOffline)]
        {
            let mut val = serde_json::to_value(PersistedUserSettings::default()).unwrap();
            val["harness"]["default_sandbox_mode"] = serde_json::json!(raw);
            let parsed: PersistedUserSettings = serde_json::from_value(val).unwrap();
            assert_eq!(parsed.harness.default_sandbox_mode, expected);
            let back = serde_json::to_value(&parsed).unwrap();
            assert_eq!(back["harness"]["default_sandbox_mode"], raw);
        }
    }

    #[test]
    fn nobody_has_a_usage_command_until_they_write_one() {
        let fresh = PersistedUserSettings::default();
        assert!(fresh.usage_command.is_none() && fresh.usage_labels.is_empty());
        let saved = serde_json::to_value(&fresh).unwrap();
        assert!(saved.get("usage_command").is_none() && saved.get("usage_labels").is_none(), "{saved}");
        let written = serde_json::json!({ "usage_command": "~/bin/plans --json", "usage_labels": { "extra": "Spare accounts" } });
        let read: PersistedUserSettings = serde_json::from_value(written.clone()).unwrap();
        let again = serde_json::to_value(&read).unwrap();
        assert_eq!((&again["usage_command"], &again["usage_labels"]), (&written["usage_command"], &written["usage_labels"]));
    }

    #[test]
    fn own_models_have_a_readable_name() {
        let own = OwnModels { prefix: "acme-".into(), ..Default::default() };
        for (id, name) in
            [("Acme-30b-Unleashed", "ACME 30B Unleashed"), ("acme-30b-v2", "ACME 30B v2"), ("acme-9B-game-dev", "ACME 9B Game Dev")]
        {
            assert_eq!(own.name(id).as_deref(), Some(name));
        }
        assert!(!own.include("acmeology-1") && !own.include("local-coder") && !own.include("día") && !own.include(""));
        assert!(!OwnModels::default().include("acme-30b") && !OwnModels::default().include(""), "nobody has any at first");
    }
}
