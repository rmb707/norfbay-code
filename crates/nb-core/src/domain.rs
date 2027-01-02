use crate::fleet::fleet;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use uuid::Uuid;

/// Per-project autonomy mode for the persistent Project Master ("Steward") and thread tool execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum AutonomyPolicy {
    /// Master runs sweeps and dispatches subagents only when triggered by the user.
    Manual,
    /// Master runs event-driven / scheduled sweeps, surfaces Findings, and awaits 1-click dispatch.
    #[default]
    Propose,
    /// Master runs sweeps and automatically spawns bounded local/read-only subagents with limited rights.
    AutoBounded,
    /// Bypass exact-call shell approval prompts (mirrors Claude `--permission-mode bypassPermissions` / Antigravity full bypass).
    FullBypass,
}

impl AutonomyPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Propose => "propose",
            Self::AutoBounded => "auto_bounded",
            Self::FullBypass => "full_bypass",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "manual" => Self::Manual,
            "auto_bounded" => Self::AutoBounded,
            "full_bypass" | "bypass" | "bypass_permissions" => Self::FullBypass,
            _ => Self::Propose,
        }
    }

    pub fn allows_bypass(&self) -> bool {
        matches!(self, Self::FullBypass)
    }

    pub fn allows_mutating_shell(&self) -> bool {
        matches!(self, Self::AutoBounded | Self::FullBypass)
    }

    /// Whether agents may do something here without asking that they have to ask for there.
    pub fn asks_less_than(self, other: Self) -> bool {
        let freedom = |policy: Self| u8::from(policy.allows_mutating_shell()) + u8::from(policy.allows_bypass());
        freedom(self) > freedom(other)
    }
}

/// OS-level sandbox enforcement mode for agent shell and command execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    /// No OS-level workspace, credential, or network sandbox.
    #[default]
    Off,
    /// Writes limited to workspace, private temp dir, and safe caches; sensitive credential dirs hidden.
    WorkspaceWrite,
    /// Same as `WorkspaceWrite`, plus outbound network blocked at the OS layer.
    WorkspaceWriteOffline,
}

impl SandboxMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::WorkspaceWrite => "workspace_write",
            Self::WorkspaceWriteOffline => "workspace_write_offline",
        }
    }

    pub fn from_str_strict(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "workspace_write" => Some(Self::WorkspaceWrite),
            "workspace_write_offline" => Some(Self::WorkspaceWriteOffline),
            _ => None,
        }
    }

    /// One that this version doesn't know is still a sandbox.
    pub fn from_str_lossy(s: &str) -> Self {
        Self::from_str_strict(s).unwrap_or(Self::WorkspaceWrite)
    }

    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Off)
    }

    pub fn is_offline(&self) -> bool {
        matches!(self, Self::WorkspaceWriteOffline)
    }
}

impl std::fmt::Display for SandboxMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// First-party shipped agents in NB Code, each held to its limits by the code, not by the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Steward,
    Builder,
    Reviewer,
    Scout,
    Operator,
    Verifier,
    Switchyard,
}

impl AgentRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Steward => "steward",
            Self::Builder => "builder",
            Self::Reviewer => "reviewer",
            Self::Scout => "scout",
            Self::Operator => "operator",
            Self::Verifier => "verifier",
            Self::Switchyard => "switchyard",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "steward" => Self::Steward,
            "builder" => Self::Builder,
            "reviewer" => Self::Reviewer,
            "scout" => Self::Scout,
            "operator" => Self::Operator,
            "verifier" => Self::Verifier,
            "switchyard" => Self::Switchyard,
            _ => Self::Scout,
        }
    }
}

/// What an agent may do. The code checks it, not the model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilitySet {
    pub can_read_files: bool,
    pub can_write_files: bool,
    pub can_run_shell: bool,
    pub can_run_mutating_shell: bool,
    pub can_web_search: bool,
    pub can_dispatch_subagents: bool,
    pub can_desktop_input: bool,
    pub requires_worktree: bool,
    pub requires_observation_binding: bool,
    pub requires_evidence_gate: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfile {
    pub role: AgentRole,
    pub name: String,
    pub tagline: String,
    pub default_provider: String,
    pub default_model: String,
    pub default_effort: String,
    pub capabilities: CapabilitySet,
    pub system_preamble: String,
}

/// How deep agents may hand work on. The code checks it, not the model.
/// Depth 0 = Lead Subagent spawned by a Master/Task thread; Depth 1 = its helper, which can lead too; Depth 2 = Leaf Helper.
pub const MAX_SUBAGENT_DEPTH: u8 = 3;

/// Maximum concurrent active direct children per parent (Master thread or Lead Subagent).
/// Default per-parent fanout cap when the person chose a low number of helpers (it grows with that number).
pub const MAX_ACTIVE_CHILDREN_PER_PARENT: usize = 16;

/// Returns whether a role is allowed to organize helpers of its own, above the deepest level.
pub fn role_can_lead_subagents(role: AgentRole) -> bool {
    matches!(role, AgentRole::Steward | AgentRole::Builder | AgentRole::Scout)
}

/// Returns whether a parent lane of `parent_role` is allowed to spawn a child of `child_role`
/// so that no agent gets more rights than the one that started it.
pub fn is_child_role_allowed(parent_role: AgentRole, child_role: AgentRole) -> bool {
    match (parent_role, child_role) {
        (_, AgentRole::Steward | AgentRole::Switchyard) => false,
        (AgentRole::Builder, AgentRole::Scout | AgentRole::Reviewer | AgentRole::Verifier | AgentRole::Builder) => true,
        (AgentRole::Scout, AgentRole::Scout | AgentRole::Reviewer | AgentRole::Verifier) => true,
        (AgentRole::Steward, AgentRole::Builder | AgentRole::Reviewer | AgentRole::Scout | AgentRole::Operator | AgentRole::Verifier) => {
            true
        }
        _ => false,
    }
}

/// Returns the built-in shipped agent roster enforced by NB Code's runtime.
pub fn shipped_agent_roster() -> Vec<AgentProfile> {
    let page = |job: &str| crate::playbooks::find(job).map_or_else(String::new, |job| job.text.into());
    vec![
        AgentProfile {
            role: AgentRole::Steward,
            name: "Overview".into(),
            tagline: "Knows how the project stands, and hands out the work.".into(),
            default_provider: "fleet-local".into(),
            default_model: "local-coder".into(),
            default_effort: "xhigh".into(),
            capabilities: CapabilitySet {
                can_read_files: true,
                can_write_files: false,
                can_run_shell: true,
                can_run_mutating_shell: false,
                can_web_search: true,
                can_dispatch_subagents: true,
                can_desktop_input: false,
                requires_worktree: false,
                requires_observation_binding: true,
                requires_evidence_gate: false,
            },
            system_preamble: crate::playbooks::MASTER.into(),
        },
        AgentProfile {
            role: AgentRole::Builder,
            name: "Builder".into(),
            tagline: "Changes files in a copy of its own, and checks its work.".into(),
            default_provider: "fleet-local".into(),
            default_model: "local-coder".into(),
            default_effort: "xhigh".into(),
            capabilities: CapabilitySet {
                can_read_files: true,
                can_write_files: true,
                can_run_shell: true,
                can_run_mutating_shell: true,
                can_web_search: true,
                can_dispatch_subagents: false,
                can_desktop_input: false,
                requires_worktree: true,
                requires_observation_binding: true,
                requires_evidence_gate: true,
            },
            system_preamble: page("build"),
        },
        AgentProfile {
            role: AgentRole::Reviewer,
            name: "Reviewer".into(),
            tagline: "Reads changes and says what will go wrong. Changes nothing.".into(),
            default_provider: "fleet-local".into(),
            default_model: "local-coder".into(),
            default_effort: "xhigh".into(),
            capabilities: CapabilitySet {
                can_read_files: true,
                can_write_files: false,
                can_run_shell: true,
                can_run_mutating_shell: false,
                can_web_search: false,
                can_dispatch_subagents: false,
                can_desktop_input: false,
                requires_worktree: false,
                requires_observation_binding: false,
                requires_evidence_gate: true,
            },
            system_preamble: page("review"),
        },
        AgentProfile {
            role: AgentRole::Scout,
            name: "Scout".into(),
            tagline: "Finds things out in the code and on the web. Changes nothing.".into(),
            default_provider: "fleet-local".into(),
            default_model: "local-coder".into(),
            default_effort: "high".into(),
            capabilities: CapabilitySet {
                can_read_files: true,
                can_write_files: false,
                can_run_shell: true,
                can_run_mutating_shell: false,
                can_web_search: true,
                can_dispatch_subagents: false,
                can_desktop_input: false,
                requires_worktree: false,
                requires_observation_binding: false,
                requires_evidence_gate: false,
            },
            system_preamble: page("scout"),
        },
        AgentProfile {
            role: AgentRole::Operator,
            name: "Tester".into(),
            tagline: "Uses a browser and screens like a person, and says what happened.".into(),
            default_provider: "fleet-local".into(),
            default_model: "local-auto".into(),
            default_effort: "high".into(),
            capabilities: CapabilitySet {
                can_read_files: true,
                can_write_files: false,
                can_run_shell: true,
                can_run_mutating_shell: false,
                can_web_search: true,
                can_dispatch_subagents: false,
                can_desktop_input: true,
                requires_worktree: false,
                requires_observation_binding: true,
                requires_evidence_gate: true,
            },
            system_preamble: page("tester"),
        },
        AgentProfile {
            role: AgentRole::Verifier,
            name: "Checker".into(),
            tagline: "Runs builds, tests and checks, and says how they ended.".into(),
            default_provider: "fleet-local".into(),
            default_model: "local-fast".into(),
            default_effort: "low".into(),
            capabilities: CapabilitySet {
                can_read_files: true,
                can_write_files: false,
                can_run_shell: true,
                can_run_mutating_shell: false,
                can_web_search: false,
                can_dispatch_subagents: false,
                can_desktop_input: false,
                requires_worktree: false,
                requires_observation_binding: false,
                requires_evidence_gate: true,
            },
            system_preamble: crate::playbooks::VERIFY.into(),
        },
        AgentProfile {
            role: AgentRole::Switchyard,
            name: "Dispatcher".into(),
            tagline: "Picks a model that fits the size of a task.".into(),
            default_provider: "fleet-local".into(),
            default_model: "local-fast".into(),
            default_effort: "low".into(),
            capabilities: CapabilitySet {
                can_read_files: true,
                can_write_files: false,
                can_run_shell: false,
                can_run_mutating_shell: false,
                can_web_search: false,
                can_dispatch_subagents: false,
                can_desktop_input: false,
                requires_worktree: false,
                requires_observation_binding: false,
                requires_evidence_gate: false,
            },
            system_preamble: "You pick the model for a task. A local model does bounded work that a command can check. A frontier model does what spans many files, is unclear, or is hard to check. Never pick one that is used up. Answer with the choice and one reason.".into(),
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub workspace_root: String,
    pub default_provider: String,
    pub default_model: String,
    pub default_effort: String,
    pub autonomy_policy: AutonomyPolicy,
    #[serde(default)]
    pub sandbox_mode: SandboxMode,
    /// Ports of this computer that agents reach from the sandbox though another program listens there.
    #[serde(default)]
    pub sandbox_ports: Vec<u16>,
    pub master_enabled: bool,
    pub pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub obsidian_note: Option<String>,
    pub sweep_interval_secs: u64,
    pub imported_from_t3: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_epoch_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Project {
    pub fn effective_sandbox_mode(&self, thread: Option<&Thread>) -> SandboxMode {
        let chosen = thread.and_then(|t| t.sandbox_mode).unwrap_or(self.sandbox_mode);
        let folder = thread.and_then(|t| t.worktree_path.as_deref()).unwrap_or(&self.workspace_root);
        let is_strangers = crate::outside::is_strangers(std::path::Path::new(folder));
        if is_strangers && crate::outside::has_sandbox() { chosen.max(SandboxMode::WorkspaceWrite) } else { chosen }
    }
}

/// The profile a new project belongs in, by the `profile_keywords` in `fleet.json`.
pub fn infer_profile_id(title: &str, workspace_root: &str) -> Option<String> {
    let hay = format!("{title} {workspace_root}").to_lowercase();
    if hay.contains("no project") || hay.contains("/scratch") {
        return None;
    }
    let matches = |words: &Vec<String>| words.iter().any(|word| hay.contains(word.as_str()));
    fleet().profile_keywords.iter().find(|(_, words)| matches(words)).map(|(id, _)| id.clone())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadKind {
    Master,
    #[default]
    Task,
}

impl ThreadKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Task => "task",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "master" => Self::Master,
            _ => Self::Task,
        }
    }
}

fn default_thread_host() -> String {
    "mac".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub project_id: String,
    pub kind: ThreadKind,
    pub title: String,
    pub status: String, // "active" | "completed" | "archived"
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_epoch_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_branch: Option<String>,
    /// Optional explicit per-thread context window override (e.g. 200_000 vs 1_000_000 / 1_007_997).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_override: Option<usize>,
    #[serde(default)]
    pub mode: crate::TurnMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_mode: Option<SandboxMode>,
    /// The model's faster speed that was chosen, by its own name. Empty for the usual speed.
    #[serde(default)]
    pub speed: String,
    /// One of the modes only its agent has, by its own name. Empty for the agent's usual one.
    #[serde(default)]
    pub agent_mode: String,
    #[serde(default = "default_thread_host")]
    pub target_host: String,
    /// Where its agent runs: `boat`, `container`, `ssh`, or empty for this computer.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub runs_on: String,
    /// Structured execution environment config JSON (`local`, `worktree`, `container`, `ssh`, `boat`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_env: Option<String>,
    /// The thread whose agent opened this one, and hears what becomes of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub led_by: Option<String>,
    /// The person stopped it. Only they set it going again, and what others send waits until then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped_by_person: bool,
    /// Native upstream provider conversation/session ID (Antigravity conversationId, Claude session_id,
    /// Codex thread_id, Cursor chatId, Muse sessionId) to go on with the same conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    /// Driver tag that owns `provider_session_id` (prevents passing e.g. Antigravity ID to Claude on provider switch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_driver: Option<String>,
    #[serde(flatten)]
    pub place: crate::organize::ThreadPlace,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadTreeNode {
    pub thread: Thread,
    pub live_status: String, // "idle" | "working" | "approval" | "error"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_detail: Option<String>,
    /// The two above are about its helpers, because the thread does nothing itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live_from_helpers: bool,
    /// What its agent left running after the reply, such as a build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_running: Vec<String>,
    /// Work of it goes on besides its own reply: what its agent left running, its helpers, or a thread it leads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goes_on: bool,
    /// What a thread with a leader asks the person: `request_id`, `question`, `options` and `placeholder`, or `reply` with the
    /// words that end in a question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<serde_json::Value>,
    pub lanes: Vec<SubagentLane>,
    #[serde(default)]
    pub lines_added: usize,
    #[serde(default)]
    pub lines_deleted: usize,
    #[serde(default)]
    pub changed_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectTreeNode {
    pub project: Project,
    pub threads: Vec<ThreadTreeNode>,
    pub open_findings: usize,
    pub running_lanes: usize,
    pub active_threads: usize,
    #[serde(default)]
    pub checkouts: Vec<crate::organizer::ProjectCheckout>,
    #[serde(default)]
    pub duplicate_count: usize,
    #[serde(default)]
    pub is_sprawl: bool,
    pub last_touched_at: DateTime<Utc>,
}

/// The group a project gets in the sidebar: a well-known folder on its path, or the folder it is in.
pub fn derive_project_group(workspace_root: &str) -> Option<String> {
    let parts: Vec<&str> = workspace_root.split('/').filter(|s| !s.is_empty()).collect();
    for marker in ["GameDev", "YouTube", "Developer", "Projects", "Documents", "Dev.nosync"] {
        if let Some(p) = parts.iter().find(|seg| seg.eq_ignore_ascii_case(marker) || seg.starts_with(&format!("{marker}."))) {
            let clean = p.split('.').next().unwrap_or(p);
            return Some(clean.to_string());
        }
    }
    if parts.len() >= 2 {
        return Some(parts[parts.len() - 2].to_string());
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Epoch {
    pub id: String,
    pub project_id: String,
    pub epoch_number: i64,
    pub status: String, // "active" | "compacted"
    pub token_estimate: i64,
    pub prefix_hash: String,
    pub summary_card: Option<String>,
    pub created_at: DateTime<Utc>,
    pub compacted_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnCheckpoint {
    pub id: String,
    pub thread_id: String,
    pub project_id: String,
    pub timeline_item_id: Option<String>,
    pub workspace_path: String,
    pub tree_sha: String,
    pub head_sha: String,
    pub branch: String,
    pub dirty_files: usize,
    pub label: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalSearchHit {
    pub item_id: String,
    pub project_id: String,
    pub project_title: String,
    pub thread_id: Option<String>,
    pub thread_title: Option<String>,
    pub role: String,
    pub snippet: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineItem {
    pub id: String,
    pub project_id: String,
    pub epoch_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane_id: Option<String>,
    pub role: String, // "user" | "assistant" | "reasoning" | "tool_call" | "tool_result" | "finding" | "receipt" | "epoch_divider" | "system"
    pub content: String,
    pub metadata_json: String,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub cached_tokens: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<i64>,
    pub created_at: DateTime<Utc>,
}

impl TimelineItem {
    /// What it says to whoever reads the conversation, with the reports of a long reply.
    pub fn told(&self) -> std::borrow::Cow<'_, str> {
        crate::work_log::told(&self.content, &self.metadata_json)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub project_id: String,
    pub source: String,   // "git" | "repowise" | "obsidian" | "sweep"
    pub severity: String, // "info" | "warn" | "critical"
    pub title: String,
    pub detail: String,
    pub suggested_role: AgentRole,
    pub suggested_prompt: String,
    pub status: String, // "open" | "dispatched" | "resolved" | "dismissed"
    pub lane_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// A check that has to pass before a lane counts as done.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcceptanceGate {
    pub name: String,
    pub kind: String, // "command_exit_zero" | "clean_git_commit" | "non_empty_diff" | "review_verdict_pass"
    pub command: Option<String>,
    pub passed: Option<bool>,
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentLane {
    pub id: String,
    pub project_id: String,
    pub parent_epoch_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<String>,
    /// Optional parent subagent lane ID when this lane was spawned by a depth-0 Lead Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_lane_id: Option<String>,
    /// Nesting depth: 0 = direct child of Master/Task thread, 1 and 2 = helpers below a Lead Subagent.
    #[serde(default)]
    pub depth: u8,
    /// The named agent whose task this is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_id: Option<String>,
    /// Another agent called it, and not the person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_agent: bool,
    pub agent_role: AgentRole,
    pub title: String,
    pub prompt: String,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// What the copy started with, when that was not committed: a commit of it that is on no branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_commit: Option<String>,
    /// The files before it touched them, as a tree or a commit in git. It stays while the same work goes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_tree: Option<String>,
    pub status: String, // "queued" | "running" | "awaiting_approval" | "needs_verification" | "completed" | "failed" | "cancelled"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity_detail: Option<String>,
    pub gates: Vec<AcceptanceGate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<LaneReceipt>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl SubagentLane {
    /// Whether it still works, or will once the person has answered.
    pub fn is_at_work(&self) -> bool {
        matches!(self.status.as_str(), "running" | "queued" | "awaiting_approval")
    }

    /// The folder with what it changed, while that is nowhere else and it isn't at work there.
    pub fn waits_in_copy(&self) -> Option<&str> {
        let is_at_rest = !matches!(self.status.as_str(), "running" | "queued" | "awaiting_approval");
        let changed = self.receipt.as_ref().is_some_and(|receipt| !receipt.changed_files.is_empty());
        self.worktree_path.as_deref().filter(|_| is_at_rest && changed && self.branch.is_some())
    }

    /// Where its copy is written down: `worktree_path`, `branch`, `own_folder` and `own_branch`. A version of NB Code from
    /// before named agents would merge the branch of a whole thread for one, so theirs are where it doesn't look.
    pub(crate) fn copy_columns(&self) -> [Option<&str>; 4] {
        let (folder, branch) = (self.worktree_path.as_deref(), self.branch.as_deref());
        if self.crew_id.is_some() { [None, None, folder, branch] } else { [folder, branch, None, None] }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaneReceipt {
    pub status: String,
    pub summary: String,
    pub changed_files: Vec<String>,
    pub commits: Vec<String>,
    pub checks: Vec<String>,
    pub blocker: Option<String>,
    pub next_step: Option<String>,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub elapsed_ms: i64,
}

/// An action that was started, and what became of it, so that it isn't done twice after a restart.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionJournalEntry {
    pub action_id: String,
    pub project_id: String,
    pub lane_id: Option<String>,
    pub tool_name: String,
    pub canonical_args_json: String,
    pub observation_digest: Option<String>,
    pub call_digest: String,
    pub state: String, // "pending" | "running" | "uncertain" | "reconciled_ok" | "reconciled_failed" | "denied"
    pub result_summary: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A yes to one exact call, named by its `call_digest`. Any other call needs its own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub project_id: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    pub lane_id: Option<String>,
    pub tool_name: String,
    pub canonical_args_json: String,
    pub observation_digest: Option<String>,
    pub call_digest: String,
    pub reason: String,
    pub status: String, // "pending" | "approved" | "denied"
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderDriverKind {
    OpenAiCompat,
    AnthropicApi,
    AntigravityAcp,
    GrokAcp,
    ClaudeCli,
    CodexCli,
    CursorCli,
    MuseCli,
    /// An agent the user added, which speaks the Agent Client Protocol. See `agents`.
    AcpAgent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasterBoard {
    pub project_id: String,
    pub focus: String,
    pub thoughts: Vec<String>,
    pub next_up: Vec<String>,
    pub learned: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedThought {
    /// Authorship stays with the queued item, even when other messages are batched with it.
    #[serde(skip)]
    pub by_agent: bool,
    pub id: String,
    pub project_id: String,
    pub thread_id: String,
    pub content: String,
    pub status: String, // "queued" | "starting" (see `take_queued_thought`) | "absorbed"
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInstanceConfig {
    pub id: String,
    pub display_name: String,
    pub driver: ProviderDriverKind,
    pub enabled: bool,
    pub is_open_weight: bool,
    /// Explicit 3-tier classification: "local" | "open_router" | "frontier"
    #[serde(default)]
    pub provider_tier: String,
    pub base_url: Option<String>,
    pub binary_path: Option<String>,
    pub home_path: Option<String>,
    pub default_model: String,
    pub allowed_models: Vec<String>,
    pub extra_body: Option<serde_json::Value>,
    /// Name of env var or T3 settings key to look up key at runtime; NEVER stores raw secret on disk.
    pub api_key_ref: Option<String>,
}

/// The SHA-256 that names a tool call: its arguments, and what the agent had seen before it.
pub fn compute_call_digest(tool_name: &str, canonical_args_json: &str, observation_digest: Option<&str>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(tool_name.as_bytes());
    hasher.update(b"\n");
    hasher.update(canonical_args_json.as_bytes());
    hasher.update(b"\n");
    hasher.update(observation_digest.unwrap_or("none").as_bytes());
    hex::encode(hasher.finalize())
}

// ============================================================================
// Team: what others in the tailnet are working on. Nobody can start anything on another computer.
// ============================================================================

/// How NB Code reacts when a local agent tries to edit a file/symbol claimed by a Tailscale peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum TeamCollisionPolicy {
    /// Warns the local agent with conflict details & suggests isolated worktree without blocking.
    #[default]
    Advisory,
    /// Pauses mutating tool execution and asks the person at this computer.
    StrictApproval,
}

impl TeamCollisionPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Advisory => "advisory",
            Self::StrictApproval => "strict_approval",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "strict_approval" | "strict" | "pause" => Self::StrictApproval,
            _ => Self::Advisory,
        }
    }
}

/// Live teammate presence frame synced over private Tailscale P2P (read-only awareness; zero remote triggers).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamPresence {
    pub peer_id: String,
    pub member_name: String,
    pub member_color: String,
    pub repo_slug: String,
    pub branch: String,
    pub base_sha: String,
    #[serde(default)]
    pub behind_count: usize,
    /// "idle" | "planning" | "editing" | "verifying"
    pub status: String,
    pub active_intent: String,
    /// The kind of model, such as "Local model" or "Own Frontier Seat". Never an account or a token.
    pub engine_label: String,
    #[serde(default)]
    pub is_local: bool,
    pub updated_at: DateTime<Utc>,
}

/// Auto-expiring soft claim on files and AST symbols before/during agent edits to prevent overwrites.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamIntentLease {
    pub id: String,
    pub peer_id: String,
    pub member_name: String,
    pub member_color: String,
    pub repo_slug: String,
    pub branch: String,
    #[serde(default)]
    pub file_paths: Vec<String>,
    #[serde(default)]
    pub symbols: Vec<String>,
    pub intent: String,
    #[serde(default)]
    pub lane_id: Option<String>,
    #[serde(default)]
    pub is_local: bool,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// Something shared with the team, without secrets: a finished turn, a handoff or a note.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamEvent {
    pub id: String,
    /// "turn_receipt" | "handoff" | "note"
    pub kind: String,
    pub peer_id: String,
    pub member_name: String,
    pub member_color: String,
    pub repo_slug: String,
    pub branch: String,
    #[serde(default)]
    pub commit_sha: Option<String>,
    pub engine_label: String,
    pub summary: String,
    #[serde(default)]
    pub files_changed: Vec<String>,
    #[serde(default)]
    pub lines_added: usize,
    #[serde(default)]
    pub lines_deleted: usize,
    #[serde(default)]
    pub verify_passed: Option<bool>,
    #[serde(default)]
    pub target_member: Option<String>,
    #[serde(default)]
    pub acknowledged: bool,
    #[serde(default)]
    pub is_local: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamCollisionHit {
    pub lease_id: String,
    pub peer_id: String,
    pub member_name: String,
    pub branch: String,
    pub intent: String,
    /// "direct_file" | "symbol_overlap" | "blast_radius_1hop"
    pub overlap_kind: String,
    pub matched_on: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamCollisionCheck {
    pub has_conflict: bool,
    pub policy: TeamCollisionPolicy,
    pub file_path: String,
    pub conflicts: Vec<TeamCollisionHit>,
}

/// The ONLY wire payload exchanged over Tailscale P2P (`/api/team/snapshot` & `/api/team/gossip`).
/// Strictly passive, redacted state — zero remote execution, zero credentials, zero raw transcripts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamPeerSnapshot {
    pub protocol_version: u32,
    pub sovereignty_mode: String,
    pub peer_id: String,
    pub member_name: String,
    pub member_color: String,
    pub generated_at: DateTime<Utc>,
    #[serde(default)]
    pub presence: Vec<TeamPresence>,
    #[serde(default)]
    pub leases: Vec<TeamIntentLease>,
    #[serde(default)]
    pub events: Vec<TeamEvent>,
}

/// Normalizes any OS file path into a canonical forward-slash workspace-relative path
/// so macOS, Linux, and Windows Tailscale teammates always match claims identically.
pub fn normalize_team_rel_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    while let Some(rest) = s.strip_prefix('/') {
        s = rest.to_string();
    }
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    s
}

/// Computes a cross-machine canonical repository slug (`owner/repo` from git remote, or normalized title)
/// so teammates with different local workspace folders coordinate seamlessly on the same repo.
pub fn canonical_repo_slug(title: &str, git_remote: Option<&str>) -> String {
    if let Some(remote) = git_remote {
        let mut r = remote.trim().to_lowercase();
        r = r.trim_end_matches('/').trim_end_matches(".git").to_string();
        if let Some(idx) = r.find("github.com") {
            let after = &r[idx + "github.com".len()..];
            let clean = after.trim_start_matches([':', '/']);
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
        if let Some(idx) = r.find("://") {
            let after = &r[idx + 3..];
            if let Some(slash) = after.find('/') {
                let path = after[slash + 1..].trim_matches('/');
                if !path.is_empty() {
                    return path.to_string();
                }
            }
        }
        if let Some(colon) = r.rfind(':') {
            let path = r[colon + 1..].trim_matches('/');
            if !path.is_empty() {
                return path.to_string();
            }
        }
    }
    let slug: String = title.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let collapsed = slug.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if collapsed.is_empty() { "workspace".into() } else { collapsed }
}

/// SHA-256 of a file's exact bytes. An edit names the one it was made for, so a file that changed since isn't overwritten.
pub fn file_sha256(path: &Path) -> anyhow::Result<String> {
    let bytes = crate::inside::read(path)?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hex::encode(hasher.finalize()))
}

pub fn new_id(prefix: &str) -> String {
    format!("{}_{}", prefix, Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_digest_binds_tool_args_and_observation() {
        let d1 = compute_call_digest("edit_file", r#"{"path":"a.rs"}"#, Some("abc"));
        let d2 = compute_call_digest("edit_file", r#"{"path":"a.rs"}"#, Some("abc"));
        let d3 = compute_call_digest("edit_file", r#"{"path":"b.rs"}"#, Some("abc"));
        let d4 = compute_call_digest("edit_file", r#"{"path":"a.rs"}"#, Some("def"));
        assert_eq!(d1, d2);
        assert_ne!(d1, d3);
        assert_ne!(d1, d4);
    }

    #[test]
    fn shipped_roster_enforces_readonly_separation_of_authority() {
        let roster = shipped_agent_roster();
        let reviewer = roster.iter().find(|a| a.role == AgentRole::Reviewer).unwrap();
        assert!(!reviewer.capabilities.can_write_files);
        assert!(!reviewer.capabilities.can_run_mutating_shell);
        let scout = roster.iter().find(|a| a.role == AgentRole::Scout).unwrap();
        assert!(!scout.capabilities.can_write_files);
        let builder = roster.iter().find(|a| a.role == AgentRole::Builder).unwrap();
        assert!(builder.capabilities.requires_worktree);
        assert!(builder.capabilities.requires_observation_binding);
        assert!(builder.capabilities.requires_evidence_gate);
    }
}
