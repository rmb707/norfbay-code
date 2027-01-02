import type { PageLook } from "./browser/SizeMenu";
import type { OwnModels } from "./modelLabels";
import type { Shared } from "./usage/total";
import type { WorkNote } from "./workLog";
export type AutonomyPolicy = "manual" | "propose" | "auto_bounded" | "full_bypass";
export type SandboxMode = "off" | "workspace_write" | "workspace_write_offline";
export type SandboxBackend = "seatbelt" | "bubblewrap" | "none";

export interface SandboxStatus {
  available: boolean;
  backend: SandboxBackend;
  backend_label: string;
  supports_network_offline: boolean;
  reason?: string | null;
}

export type AgentRole =
  | "steward"
  | "builder"
  | "reviewer"
  | "scout"
  | "operator"
  | "verifier"
  | "switchyard";

export interface CapabilitySet {
  can_read_files: boolean;
  can_write_files: boolean;
  can_run_shell: boolean;
  can_run_mutating_shell: boolean;
  can_web_search: boolean;
  can_dispatch_subagents: boolean;
  can_desktop_input: boolean;
  requires_worktree: boolean;
  requires_observation_binding: boolean;
  requires_evidence_gate: boolean;
}

export interface AgentProfile {
  role: AgentRole;
  name: string;
  tagline: string;
  default_provider: string;
  default_model: string;
  default_effort: string;
  capabilities: CapabilitySet;
}

export type ProviderTier = "orchestrator" | "local" | "open_router" | "frontier";

export interface ModelGovernanceConfig {
  disabled_models: string[];
  disabled_efforts: string[];
  frontier_orchestrator_priority: string[];
  orchestrator_local_subagents: boolean;
  max_output_tokens_by_model?: Record<string, number>;
}

export interface HarnessCapabilities {
  enforces_autonomy_policy: boolean;
  permission_mode_label?: string | null;
  permission_detail: string;
  tools_summary: string;
  subagent_runtime: "nb_lanes" | "native_plus_nb_mcp" | string;
}

export interface ProviderInstanceConfig {
  id: string;
  display_name: string;
  driver: string;
  enabled: boolean;
  is_open_weight: boolean;
  provider_tier?: ProviderTier;
  base_url?: string | null;
  default_model: string;
  allowed_models: string[];
  harness_capabilities?: HarnessCapabilities;
}

export interface EffortOption {
  id: string;
  label: string;
  description?: string;
}

/** A faster way to run a model, as its maker describes it. */
export interface ModelSpeed {
  id: string;
  name: string;
  description: string;
  /** Paid on top of the plan. */
  costs_extra?: boolean;
}

export type TurnMode = "build" | "plan" | "ask" | "lead";

/** A way of working only one agent has. */
export interface AgentMode {
  value: string;
  name: string;
  description: string;
}

export interface DiscoveredModel {
  /** The agent has custom agents to choose from, which depend on the project. */
  custom_agents?: boolean;
  id: string;
  name: string;
  context_window?: number | null;
  context_window_options?: number[];
  reasoning_efforts: string[];
  effort_options?: EffortOption[];
  speeds?: ModelSpeed[];
  /** The modes of its agent, besides building, planning and answering. */
  modes?: AgentMode[];
  /** Its agent has not said yet which levels and speeds it has. */
  undescribed?: boolean;
  supports_vision?: boolean;
  supports_audio?: boolean;
  supports_custom_max_tokens?: boolean;
  supports_persistent?: boolean;
  /** Only for a server on this computer. */
  memory?: ModelMemory;
  default_max_tokens?: number | null;
  preferred_pool?: string | null;
  remaining_percent?: number | null;
  /** The pool that `remaining_percent` is from, for an option of the orchestrator. */
  quota_pool?: string | null;
  status?: string | null;
  routed_via_harness?: boolean;
  protocol?: string | null;
}

export type ThemeId = "system" | "obsidian" | "graphite" | "t3-rose" | "midnight" | "light" | `own:${string}`;

export type ThreadKind = "master" | "task";

export interface WorkspaceProfile {
  id: string;
  name: string;
  icon: string;
  color: string;
  description: string;
  default_provider?: string | null;
  default_model?: string | null;
  sort_order: number;
}

export interface Project {
  id: string;
  title: string;
  workspace_root: string;
  default_provider: string;
  default_model: string;
  default_effort: string;
  autonomy_policy: AutonomyPolicy;
  sandbox_mode?: SandboxMode;
  /** Ports of this computer that agents may use from the sandbox. */
  sandbox_ports?: number[];
  master_enabled: boolean;
  pinned: boolean;
  group_name?: string | null;
  profile_id?: string | null;
  icon_path?: string | null;
  obsidian_note?: string | null;
  sweep_interval_secs: number;
  imported_from_t3: boolean;
  active_epoch_id?: string | null;
  created_at: string;
  updated_at: string;
}

export interface Thread {
  id: string;
  project_id: string;
  kind: ThreadKind;
  title: string;
  status: "active" | "completed" | "archived";
  provider_id: string;
  model: string;
  effort: string;
  active_epoch_id?: string | null;
  worktree_path?: string | null;
  branch?: string | null;
  worktree_base_branch?: string | null;
  context_window_override?: number | null;
  target_host?: string;
  /** Where its agent runs: `boat`, `container`, `ssh`, or nothing for this computer. */
  runs_on?: string;
  /** That place with its details, as JSON. */
  execution_env?: string | null;
  /** The thread that opened this one and leads it. */
  led_by?: string | null;
  /** The person stopped it. What others send waits until they go on with it. */
  stopped_by_person?: boolean;
  /** Its position among the pinned threads, the lowest first. */
  pinned?: number | null;
  /** A time, or `finished` for when the agent is done. */
  snoozed_until?: string | null;
  /** When it came back from a snooze, until somebody opens it. */
  woke_at?: string | null;
  named_by?: "person" | "app" | null;
  mode: TurnMode;
  /** One of the model's speeds, or empty for the usual one. */
  speed: string;
  /** One of the modes only its agent has, or empty for the usual one. */
  agent_mode: string;
  /** Per-thread sandbox override, or null/absent to inherit the project default. */
  sandbox_mode?: SandboxMode | null;
  created_at: string;
  updated_at: string;
}

/** What can be done with one thread or many. */
export type ThreadChange =
  | { action: "settle" | "reopen" | "archive" | "pin" | "unpin" | "wake" }
  | { action: "snooze"; until: string }
  | { action: "move"; project_id: string }
  | { action: "rename"; title: string };

/** A thread as it was before a change. Only handed back to the server to undo it. */
export type ThreadBefore = Pick<Thread, "id" | "project_id" | "title" | "status" | "pinned" | "snoozed_until" | "woke_at" | "named_by" | "updated_at">;

export type ThreadLiveStatus = "idle" | "working" | "input" | "approval" | "done" | "attention" | "error" | "waiting" | "update";

export interface ThreadTreeNode {
  thread: Thread;
  live_status: ThreadLiveStatus;
  live_detail?: string | null;
  /** The two above are about its helpers, because the thread does nothing itself. */
  live_from_helpers?: boolean;
  /** What its agent left running after the reply. */
  left_running?: string[];
  /** Work of it goes on besides its own reply: what its agent left running, its agents, or a thread it leads. */
  goes_on?: boolean;
  /** What a thread with a leader asks: in the middle of its turn, or with its last reply. */
  asks?: { request_id: string; question: string; options: string[]; placeholder?: string | null } | { id: string; reply: string } | null;
  lanes: SubagentLane[];
  lines_added?: number;
  lines_deleted?: number;
  changed_files?: number;
}

export interface ProjectCheckout {
  id: string;
  project_id: string;
  host: string;
  workspace_root: string;
  role: string;
  git_remote?: string | null;
  branch?: string | null;
  dirty_files: number;
  last_commit_ago?: string | null;
  last_seen_at: string;
}

export interface ProjectTreeNode {
  project: Project;
  threads: ThreadTreeNode[];
  open_findings: number;
  running_lanes: number;
  active_threads: number;
  checkouts?: ProjectCheckout[];
  duplicate_count?: number;
  is_sprawl?: boolean;
  last_touched_at?: string;
}

export interface RouteRecommendation {
  provider_id: string;
  model: string;
  effort: string;
  tier: "local" | "frontier";
  reason: string;
}

export interface PendingUserInput {
  request_id: string;
  thread_id: string;
  question: string;
  options: string[];
  placeholder?: string | null;
  created_at_ms: number;
}

/** How much of the model's window its latest call used. */
export interface ContextSize {
  tokens: number;
  /** The part of `tokens` read from the provider's cache. */
  cached: number;
  /** 0 when the provider doesn't say. */
  window: number;
  /** At how many tokens the agent sums up older messages by itself, or 0 when it doesn't say. */
  sums_up_at?: number;
}

export interface ActiveRunSnapshot {
  thread_id: string;
  started_at_ms: number;
  provider_id: string;
  model: string;
  node?: string | null;
  reasoning: string;
  text: string;
  notes?: WorkNote[];
  older_steps?: string;
  drafting?: string;
  tools: Array<{
    id: string;
    name: string;
    arguments: string;
    output?: string | null;
    is_error: boolean;
    call_digest?: string | null;
    status: "running" | "done" | "error";
    duration_ms?: number | null;
  }>;
  plan: PlanStepEntry[];
  unread?: { id: string }[];
  pending_input?: PendingUserInput | null;
  context?: ContextSize | null;
  error?: string | null;
}

export interface TurnCheckpoint {
  id: string;
  thread_id: string;
  project_id: string;
  timeline_item_id?: string | null;
  workspace_path: string;
  tree_sha: string;
  head_sha: string;
  branch: string;
  dirty_files: number;
  label: string;
  created_at: string;
}

export type RewindMode = "code_and_chat" | "code_only" | "chat_only";

export interface GlobalSearchHit {
  item_id: string;
  project_id: string;
  project_title: string;
  thread_id?: string | null;
  thread_title?: string | null;
  role: string;
  snippet: string;
  created_at: string;
}

export interface ThreadUsageTotals {
  turns: number;
  tokens_in: number;
  tokens_out: number;
  cached_tokens: number;
}

export interface CompareTarget {
  provider_id: string;
  model: string;
  effort?: string;
}

export interface CompareResult {
  thread_id: string | null;
  provider_id: string;
  model: string;
  error: string | null;
}

export type AutomationSchedule =
  | { kind: "interval"; minutes: number }
  /** `days`: 0 is Sunday; empty means every day. `time` is this Mac's local time. */
  | { kind: "daily"; time: string; days: number[] }
  | { kind: "webhook"; signed: boolean; only_when: { field: string; is: string }[] }
  /** `everyone`: also those of people who can't write to the repository. */
  | { kind: "pull_request"; opened: boolean; new_commits: boolean; everyone: boolean }
  | { kind: "issue"; opened: boolean; changed: boolean; everyone: boolean }
  | { kind: "check_failed"; pull_requests: boolean; main_branch: boolean; everyone: boolean }
  | { kind: "files"; patterns: string[] }
  | { kind: "after"; automation_id: string; result: "ok" | "failed" | "any" };

/** What the same thread is told after the first prompt. */
export interface AutomationStep {
  prompt: string;
  ask_first: boolean;
}

export interface AutomationDraft {
  project_id: string;
  title: string;
  prompt: string;
  steps: AutomationStep[];
  schedule: AutomationSchedule;
  /** `copy`: in a new separate copy each time. */
  thread_mode: "new" | "continue" | "copy";
  provider_id: string | null;
  model: string | null;
  effort: string | null;
  enabled: boolean;
}

export interface AutomationRun {
  at: string;
  status: "running" | "waiting" | "ok" | "failed" | "stopped" | "skipped";
  error: string | null;
  thread_id: string | null;
  /** Why it started. Unknown for runs from before this was kept. */
  why: string | null;
  /** Counts from 0. */
  step: number;
}

export interface Automation extends AutomationDraft {
  id: string;
  next_run_at: string | null;
  last_run_at: string | null;
  last_status: AutomationRun["status"] | null;
  last_error: string | null;
  last_thread_id: string | null;
  /** Newest first. */
  runs: AutomationRun[];
  /** Why it can't start at the moment. */
  problem: string | null;
  created_at: string;
}

export type HookEvent =
  | "run_started"
  | "run_finished"
  | "run_failed"
  | "needs_input"
  | "lane_finished";

export interface HookConfig {
  id: string;
  event: HookEvent;
  command: string;
  project_id: string | null;
  enabled: boolean;
  timeout_s: number;
}

export interface Backup {
  path: string;
  created_at: string;
  bytes: number;
  /** `null` when the file can't be read. */
  chats: number | null;
  /** Holds what was there before another backup was restored. */
  before_restore: boolean;
}

export interface Deletion {
  contents: { threads: number; messages: number; automations: number; files: number };
  /** Files that agents changed in copies of their own and nobody added. */
  not_added: number;
  backups: number;
  kept_for_training: boolean;
}

/** What deleting a project's folder along with it would mean. */
export interface ProjectFolder {
  folder: string;
  /** Why it can't be deleted. */
  stays: string | null;
  /** Worktrees of its threads, which go with it. */
  worktrees: number;
  /**
   * What no remote has. `null` when Git has nothing of the folder, and a number is `null` when Git gave no answer. `ignored`
   * leaves out what a build makes again, and `elsewhere` are worktrees in other places.
   */
  git: { changes: number | null; stashes: number | null; commits: number | null; ignored: string[]; elsewhere: string[] } | null;
}

export interface StorageStatus {
  file: string | null;
  bytes: number | null;
  chats: number | null;
  /** Turns and subagents that run right now. */
  working: number;
  backups: Backup[];
  backup_problem: string | null;
  /** Set until the next start when the database was damaged. */
  recovery: { damaged_file: string; restored: Backup | null } | null;
  unread_settings: string[];
}

/** Something an agent left running after its reply, such as a build. */
export interface BackgroundTask {
  id: string;
  what: string;
  started_at_ms: number;
}

export interface ThreadStatePayload extends ProjectStatePayload {
  thread: Thread;
  has_more: boolean;
  usage?: ThreadUsageTotals;
  active_run?: ActiveRunSnapshot | null;
  background?: BackgroundTask[];
  /** What the thread does between two replies, such as waiting for its connection. */
  goes_on?: string | null;
  /** "Compact now" was requested while a reply or background work ran. */
  compact_pending?: boolean;
  checkpoints?: TurnCheckpoint[];
  goal?: Goal | null;
  /** The provider refused the last turn for now. NB Code goes on with it by itself at this time. */
  retry?: { at: string; reason: string; refused: number } | null;
  active_plan?: import("./components/PlanCard").ThreadPlan | null;
  arena_id?: string | null;
  /** From an earlier visit. The thread may have another model by now. */
  kept?: true;
}

/** What happens to a file when it goes back to an earlier state. */
export interface FileChange {
  path: string;
  change: "restored" | "removed" | "changed";
}

/** An unsent message put aside on the server. */
export interface StashedDraft {
  id: string;
  thread_title: string | null;
  draft: Partial<import("./composer/drafts").Draft>;
  created_at: string;
}

/** A prompt kept as a file, by NB Code, Claude Code or Codex. */
export interface SavedPrompt {
  name: string;
  description: string;
  hint: string;
  body: string;
  /** Saved from the message box, so it can be deleted there too. */
  own: boolean;
}

/** What a thread's agent works towards until a check says it is met. */
export interface Goal {
  project_revision?: number;
  id: string;
  text: string;
  status: "active" | "paused" | "met" | "impossible";
  /** What the last check said, or why it is paused. */
  note: string | null;
  /** Only the person can bring it further. */
  waiting: boolean;
  /** Turns and time count from when it was set or last resumed. */
  turns: number;
  max_turns: number;
  max_minutes: number;
  started_at: string;
  ended_at: string | null;
}

export interface Epoch {
  id: string;
  project_id: string;
  epoch_number: number;
  status: string;
  token_estimate: number;
  prefix_hash: string;
  summary_card?: string | null;
  created_at: string;
  compacted_at?: string | null;
}

export interface TimelineItem {
  id: string;
  project_id: string;
  epoch_id: string;
  lane_id?: string | null;
  thread_id?: string | null;
  role: string;
  content: string;
  metadata_json: string;
  tokens_in: number;
  tokens_out: number;
  cached_tokens: number;
  provider_id?: string | null;
  model?: string | null;
  node?: string | null;
  latency_ms?: number | null;
  created_at: string;
}

export interface Finding {
  id: string;
  project_id: string;
  source: string;
  severity: "info" | "warn" | "critical";
  title: string;
  detail: string;
  suggested_role: AgentRole;
  suggested_prompt: string;
  status: string;
  lane_id?: string | null;
  created_at: string;
}

export interface AcceptanceGate {
  name: string;
  kind: string;
  command?: string | null;
  passed?: boolean | null;
  evidence?: string | null;
}

export interface LaneReceipt {
  status: string;
  summary: string;
  changed_files: string[];
  commits: string[];
  checks: string[];
  blocker?: string | null;
  next_step?: string | null;
  tokens_in: number;
  tokens_out: number;
  elapsed_ms: number;
}

export interface SubagentLane {
  id: string;
  project_id: string;
  parent_epoch_id: string;
  parent_thread_id?: string | null;
  parent_lane_id?: string | null;
  depth?: number;
  /** The agent of the person that does it, if it is one of theirs. */
  crew_id?: string | null;
  agent_role: AgentRole;
  title: string;
  prompt: string;
  provider_id: string;
  model: string;
  effort: string;
  worktree_path?: string | null;
  branch?: string | null;
  status: string;
  activity_detail?: string | null;
  gates: AcceptanceGate[];
  receipt?: LaneReceipt | null;
  created_at: string;
  updated_at: string;
}

export interface ApprovalRequest {
  id: string;
  project_id: string;
  thread_id?: string | null;
  lane_id?: string | null;
  tool_name: string;
  canonical_args_json: string;
  observation_digest?: string | null;
  call_digest: string;
  reason: string;
  status: string;
  created_at: string;
}

export interface ObsidianCard {
  path: string;
  thread_key: string;
  project: string;
  updated: string;
  markdown: string;
  exists: boolean;
}

export interface ProjectRadar {
  project_id: string;
  workspace_root: string;
  scanned_at: string;
  git: {
    is_git_repo: boolean;
    branch: string;
    head_sha: string;
    dirty_count: number;
    untracked_count: number;
    dirty_sample: string[];
    ahead: number;
    behind: number;
    has_network_remote: boolean;
    worktrees: string[];
    lines_added?: number;
    lines_deleted?: number;
    changed_files?: number;
  };
  repowise: {
    binary_available: boolean;
    indexed: boolean;
    index_age_secs?: number | null;
    health_summary: string;
    doc_drift_summary: string;
    events_summary: string;
  };
  obsidian_card?: ObsidianCard | null;
}

export interface CompiledContextPack {
  static_prefix: string;
  prefix_hash: string;
  dynamic_tail: string;
  estimated_prefix_tokens: number;
  estimated_dynamic_tokens: number;
  should_rollover_epoch: boolean;
  epoch_number: number;
}

export interface MasterBoard {
  project_id: string;
  focus: string;
  thoughts: string[];
  next_up: string[];
  learned: string[];
  updated_at: string;
}

export interface SwarmAnnounceEntry {
  id: string;
  author: string;
  kind: string;
  message: string;
  created_at: string;
}

export interface SwarmAssignEntry {
  id: string;
  scope: string;
  owner: string;
  lane_id?: string;
  note?: string;
  updated_at: string;
  expires_at: string;
}

/** Whether another agent checked an entry. */
export interface SwarmReview {
  verdict?: "confirmed" | "refuted";
  reviewer?: string;
  review?: string;
}

export interface SwarmNoteEntry extends SwarmReview {
  id: string;
  topic: string;
  author: string;
  content: string;
  created_at: string;
}

export interface SwarmSubtaskEntry {
  id: string;
  parent_scope?: string;
  title: string;
  assignee?: string;
  lane_id?: string;
  status: string;
  priority: number;
  depends_on?: string;
  verify_cmd?: string;
  created_at: string;
  updated_at: string;
}

export interface SwarmLandedEntry extends SwarmReview {
  id: string;
  author: string;
  lane_id?: string;
  commit_sha?: string;
  files: string[];
  summary: string;
  verified: boolean;
  created_at: string;
}

export type DirectionView = "current" | "messages" | "history";
export type DirectionKind = "general" | "vision" | "design" | "rules" | "architecture" | "lore";

export interface DirectionSummary {
  total: number;
  pinned: number;
  by_kind: Partial<Record<DirectionKind, number>>;
}

export type ProjectBotRole = "manager" | "terry" | "director" | "qa" | "builder" | "scout" | "ops" | "custom";
export type ProjectBotAvatar = "bot" | "terry" | "director" | "sentinel" | "spark" | "ops";
export type ProjectBotMood = "focused" | "working" | "satisfied" | "alert" | "paused";

export interface BotMemoryFact {
  key: string;
  content: string;
  updated_at: string;
}

export interface BotDiaryEntry {
  content: string;
  mood: ProjectBotMood | string;
  updated_at: string;
}

export interface ProjectBotSnapshot {
  id: string;
  project_id: string;
  thread_id: string;
  name: string;
  role: ProjectBotRole | string;
  avatar: ProjectBotAvatar | string;
  mandate: string;
  provider_id: string;
  model: string;
  effort: string;
  cadence_minutes: number;
  auto_adopt: boolean;
  enabled: boolean;
  mood: ProjectBotMood | string;
  last_checkin_at?: string | null;
  created_at: string;
  updated_at: string;
  thread_active: boolean;
  live_status: string;
  live_detail: string;
  managed_count: number;
  working_count: number;
  needs_input_count: number;
  errored_count: number;
  facts: BotMemoryFact[];
  diary: BotDiaryEntry[];
}

export interface ProjectBotPreset {
  id: string;
  name: string;
  role: ProjectBotRole | string;
  avatar: ProjectBotAvatar | string;
  cadence_minutes: number;
  auto_adopt: boolean;
  mandate: string;
}

export interface ProjectManagerConfig {
  project_id: string;
  thread_id: string;
  provider_id: string;
  model: string;
  effort: string;
  auto_adopt: boolean;
  enabled: boolean;
  updated_at: string;
}

export interface ProjectManagerThreadRow {
  id: string;
  title: string;
  kind: string;
  led_by?: string | null;
  bot_id?: string | null;
  bot_name?: string | null;
  managed: boolean;
  unled: boolean;
  live_status: string;
  live_detail: string;
  provider_id: string;
  model: string;
  branch?: string | null;
  updated_at: string;
}

export interface ProjectManagerStatus {
  manager: ProjectManagerConfig | null;
  thread_active: boolean;
  bots?: ProjectBotSnapshot[];
  bot_count?: number;
  active_bot_count?: number;
  presets?: ProjectBotPreset[];
  managed_count: number;
  unled_count: number;
  working_count: number;
  needs_input_count: number;
  errored_count: number;
  total_threads: number;
  threads: ProjectManagerThreadRow[];
  available_providers: { id: string; display_name: string; default_model: string; models: string[] }[];
  adopted?: string[];
  started?: boolean;
  bot_id?: string;
}

export interface ProjectDirection {
  id: string;
  title: string;
  body: string;
  kind?: DirectionKind;
  pinned?: boolean;
  references?: string[];
  thread?: string;
  created_at: string;
  source_time?: string | null;
  source_message?: string | null;
  source_thread?: string | null;
  retired_at?: string | null;
  replaces?: string | null;
}

export interface ProjectMission {
  work_goal: string;
  revision: number;
  vision: string;
  milestone: string;
  acceptance: string;
  accepted?: string;
  capacity: number;
  used: number;
  done: number;
  tasks: (SwarmSubtaskEntry & {
    waiting_for?: string[];
    agent?: string;
    reviewer_agent?: string;
    reviewer?: string;
    review_note?: string;
    review_round?: number;
    landed_id?: string;
    stage: "reviewing" | "changes" | "review_blocked" | "integrate" | "open" | "assigned" | "waiting" | "starting" | "active" | "review" | "blocked" | "done";
    worker?: string;
    result?: string;
    commit_sha?: string;
    review?: string;
    evidence?: string;
  })[];
}

export interface SwarmSnapshot {
  mission?: ProjectMission;
  project_id: string;
  counts: {
    announce: number;
    assign: number;
    notes: number;
    subtasks: number;
    landed: number;
  };
  announce: SwarmAnnounceEntry[];
  assign: SwarmAssignEntry[];
  notes: SwarmNoteEntry[];
  subtasks: SwarmSubtaskEntry[];
  landed: SwarmLandedEntry[];
}

export interface QueuedThought {
  id: string;
  project_id: string;
  thread_id: string;
  content: string;
  status: string;
  created_at: string;
}

export interface ProjectStatePayload {
  project: Project;
  active_epoch: Epoch;
  epochs: Epoch[];
  timeline: TimelineItem[];
  findings: Finding[];
  lanes: SubagentLane[];
  radar: ProjectRadar;
  context_pack: CompiledContextPack;
  approvals: ApprovalRequest[];
  board?: MasterBoard | null;
  queued_thoughts?: QueuedThought[];
}

export interface DriveSyncStatus {
  capture_enabled: boolean;
  upload_enabled: boolean;
  destination?: "local" | "folder" | "rclone";
  local_dir: string;
  local_export_folder?: string;
  remote_target: string;
  rclone_available: boolean;
  rclone_remotes?: string[];
  total_records: number;
  synced_records: number;
  pending_records: number;
  open_weight_trainable: number;
  frontier_eval_only: number;
  shard_count: number;
  local_bytes: number;
  last_sync_at?: string | null;
  last_sync_ok: boolean;
  last_message?: string | null;
}

export interface QuotaWindowSummary {
  id: string;
  label: string;
  model?: string | null;
  used_percent: number;
  left_percent: number;
  duration_minutes: number;
  resets_at_utc?: string | null;
  resets_at_pacific?: string | null;
  time_remaining_secs?: number | null;
  elapsed_percent?: number | null;
  expected_left_percent?: number | null;
  pace_ratio?: number | null;
  will_deplete_before_reset: boolean;
  projected_depletion_secs?: number | null;
  shortfall_secs?: number | null;
  pace_state: string;
}

/** One of the subscriptions that a hub shares out. */
export interface Subscription {
  name: string;
  /** False when someone took it out of use in the hub. */
  on: boolean;
  left_percent?: number | null;
  windows: QuotaWindowSummary[];
  /** Why it is off, and when it is back, as the hub says it. */
  disabled_reason?: string | null;
  resets_at?: string | null;
}

export interface ProviderBalance {
  provider_id: string;
  display_name: string;
  currency: string;
  available?: number | null;
  total_credits?: number | null;
  total_usage?: number | null;
  usage_daily?: number | null;
  usage_weekly?: number | null;
  limit?: number | null;
  limit_remaining?: number | null;
  is_free_tier?: boolean | null;
  remaining_percent?: number | null;
  status: string;
  source: string;
  observed_at: string;
}

export interface SystemStatusPayload {
  /** The user rents cloud machines with their own script. */
  boat_configured?: boolean;
  /** The user runs a model router of their own. */
  router_configured?: boolean;
  /** Models someone marked, in the order they did. */
  favorite_models?: { provider_id: string; model: string }[];
  /** It knows a message that arrives twice. Those before 0.12 don't. */
  takes_messages_once?: boolean;
  /** Not there until it is known, like `provider_balances` and `orchestrator_preview`. */
  cluster?: {
    observed_pacific?: string | null;
    pools: Array<{
      pool: string;
      left_percent?: number | null;
      healthy_accounts?: number | null;
      total_accounts?: number | null;
      reset_pacific?: string | null;
      status: string;
      avg_left_percent?: number | null;
      used_percent?: number | null;
      elapsed_percent?: number | null;
      expected_left_percent?: number | null;
      pace_ratio?: number | null;
      will_deplete_before_reset?: boolean;
      projected_depletion_secs?: number | null;
      shortfall_secs?: number | null;
      pace_state?: string;
      resets_at_utc?: string | null;
      window_label?: string | null;
      duration_minutes?: number | null;
      weekly_window?: QuotaWindowSummary | null;
      windows?: QuotaWindowSummary[];
      /** The names of limits it has, but that could not be read. */
      missing?: string[];
      /** Every subscription of a hub, the one with the most left first. What is above is about that one. */
      subscriptions?: Subscription[];
    }>;
    local_router_ok: boolean;
    local_models_count: number;
    local_nodes: Array<{
      name: string;
      endpoint: string;
      ok: boolean;
      slots: number;
      context_window: string;
      detail: string;
    }>;
  };
  training: DriveSyncStatus;
  providers: ProviderInstanceConfig[];
  model_names: Record<string, string>;
  own_models?: OwnModels | null;
  provider_balances?: ProviderBalance[];
  model_governance?: ModelGovernanceConfig;
  auto_compact?: boolean;
  auto_compact_percent?: number;
  orchestrator_preview?: RouteRecommendation | null;
  roster: AgentProfile[];
  pending_approvals: number;
  obsidian_vault?: string | null;
  repowise_available: boolean;
  browser_available?: boolean;
  active_browser_sessions?: number;
  /** Threads with a turn under way. */
  active_thread_ids?: string[];
  /** Its events say whatever changes. Those up to 0.13 have to be asked while something is at work. */
  tells_changes?: boolean;
  browser_checkpoints?: SignInCheckpoint[];
  pending_secret_prompts?: SecretPromptRequest[];
  active_browser_profile_id?: string;
  computer_available?: boolean;
  computer_targets?: ClusterTarget[];
  mcp_total?: number;
  mcp_enabled?: number;
  sandbox?: SandboxStatus;
}

export interface PlanStepEntry {
  content: string;
  status: string;
}

export type StreamEvent =
  | {
      type: "meta";
      provider_id: string;
      model: string;
      node?: string;
      endpoint?: string;
      /** Set once, on the first event of a run. */
      started?: boolean;
    }
  | { type: "reasoning_delta"; text: string }
  | { type: "text_delta"; text: string }
  /** The end of the reply was a note about the work, and `reply` is what is left of it. A `thought` leaves the reasoning instead. */
  | { type: "note"; text: string; thought?: boolean; note?: WorkNote; reply?: string }
  | { type: "tool_draft"; name: string }
  | { type: "tool_call"; id: string; name: string; arguments: string }
  | {
      type: "tool_result";
      call_id: string;
      name: string;
      output: string;
      is_error: boolean;
      call_digest: string;
      observation_digest?: string;
    }
  | { type: "plan_update"; entries: PlanStepEntry[] }
  | ({ type: "context" } & ContextSize)
  | { type: "steer_queued"; message: TimelineItem }
  | { type: "told"; message: TimelineItem }
  /** The agent read the first `messages` of what was sent meanwhile. `parts` is what it had thought and written before, now saved above those messages. */
  | { type: "steer_applied"; parts?: TimelineItem[]; messages: number; restarted?: boolean }
  | { type: "approval_required"; approval: ApprovalRequest }
  | {
      type: "user_input_required";
      request_id: string;
      question: string;
      options?: string[];
      placeholder?: string | null;
    }
  | { type: "user_input_resolved"; request_id: string; message?: TimelineItem | null; parts?: TimelineItem[] | null }
  | {
      type: "usage";
      prompt_tokens: number;
      completion_tokens: number;
      cached_tokens: number;
      reasoning_tokens: number;
      latency_ms: number;
    }
  | { type: "done"; finish_reason: string }
  | { type: "error"; code: string; message: string; retryable: boolean };

export interface DiffFileEntry {
  path: string;
  status: string;
  staged?: boolean;
  unstaged?: boolean;
  additions: number;
  deletions: number;
  patch: string;
  hunks?: DiffHunk[];
  /** The name before a rename. */
  old_path?: string | null;
  /** Both sides of a merge changed it and nobody has chosen yet. */
  conflict?: boolean;
  binary?: boolean;
  /** Part of the change is left out because it is large. */
  truncated?: boolean;
}

export interface DiffHunk {
  hunk_index: number;
  header: string;
  staged: boolean;
  patch_text: string;
}

/** A changed file without the text of the change. */
export interface ChangedFile {
  path: string;
  /** The name before a rename. */
  old_path: string | null;
  status: string;
  staged: boolean;
  unstaged: boolean;
  /** Both sides of a merge changed it and nobody has chosen yet. */
  conflict: boolean;
  binary: boolean;
  additions: number;
  deletions: number;
}

/** A part that was taken out of its file and can go back. */
export interface UndonePart {
  id: string;
  path: string;
  patch: string;
  staged: boolean;
}

export interface ChangeList {
  /** Top folder of the repository. File paths are relative to it. */
  root: string;
  /** The project's folder in the repository, ending in a slash. Empty at the top. */
  folder: string;
  branch: string;
  head_sha: string;
  /** What a branch is compared with. */
  base: string | null;
  total_additions: number;
  total_deletions: number;
  staged_count: number;
  unstaged_count: number;
  files: ChangedFile[];
  /** Why the changes could not be read. */
  problem: string | null;
  not_a_repo: boolean;
  /** A merge waits for its commit. */
  merging: boolean;
  /** Programs that the project's own Git settings name and that stay off until the user allows them. */
  left_out: string[];
  /** What Git's own ones among them do. */
  question: GitProgramsQuestion | null;
  /** Stands for the settings for agents among them as they are now. */
  settings: string | null;
  /** Where NB Code didn't go, because the project's settings lead there only since an agent works in the sandbox. */
  way: { text: string; digest: string } | null;
}

export interface GitProgramsQuestion {
  programs: string[];
  /** Those of them that a yes doesn't let run, because an agent works in the sandbox here. */
  stay_off: string[];
  /** Whether the others run in the sandbox. */
  sandboxed: boolean;
  /** What they do, or what is different about that since the user allowed them. */
  text: string;
  changed: boolean;
  digest: string;
}

export interface GitBranchesPayload {
  current: string;
  branches: string[];
  /** The branch pull requests go into, when it can be told. */
  default_branch?: string | null;
}

export interface PullRequestDraft {
  title: string;
  body: string;
  base_branch: string;
  /** Null when no local model answered and the text comes from the commits. */
  model: string | null;
  critic: { verdict: string; summary?: string; findings?: string[] } | null;
}

export interface PullRequestResult {
  ok: boolean;
  url?: string | null;
  output: string;
  /** Why the review the project wants first didn't finish. */
  review_note?: string;
}

export interface BoatHostEntry {
  task: string;
  sandbox: string;
  size: string;
  phase: string;
  provider_state: string;
  auto_stop_pt: string;
  idle_minutes: number;
  lanes: string;
  disk: string;
  project: string;
}

export interface LaneStats {
  working_dir: string;
  host: string;
  tokens_in: number;
  tokens_out: number;
  cached_tokens: number;
  context_tokens: number;
  context_window: number;
  is_active: boolean;
}

export interface LaneDetailPayload {
  lane: SubagentLane;
  parent_lane?: SubagentLane | null;
  child_lanes?: SubagentLane[];
  timeline: TimelineItem[];
  stats: LaneStats;
}

export interface FsDirEntry {
  name: string;
  path: string;
}

export interface FsListPayload {
  path: string;
  parent: string | null;
  dirs: FsDirEntry[];
  /** Folders left out because there are too many. */
  more: number;
  is_git: boolean;
  file_count: number;
  /** Only when asked for. */
  files: FsDirEntry[];
}

export interface FleetHarnessReceipt {
  recordedAt?: string;
  targetId?: string;
  routeKind?: string;
  servedModel?: string;
  effort?: string;
  ttftMs?: number;
  decodeMs?: number;
  totalMs?: number;
  promptTokens?: number;
  cachedTokens?: number;
  completionTokens?: number;
}

export interface FleetControlPlaneTarget {
  id: string;
  kind: "local" | "remote" | "subscription" | string;
  protocol?: string;
  model: string;
  /** What the user calls it, from fleet.json. */
  name?: string;
  priority?: number;
  enabled: boolean;
  slots?: number;
  maxInputTokens?: number;
  privacyTier?: string;
  healthy: boolean;
  cooldownRemainingMs?: number;
  served?: number;
  failures?: number;
  ewmaLatencyMs?: number;
}

export interface FleetControlPlaneFrontierOption {
  id: string;
  label?: string;
  providerId?: string;
  model?: string;
  remainingPercent?: number | null;
  status?: string;
  routedViaHarness?: boolean;
}

export interface FleetControlPlanePersistentJob {
  id: string;
  status: string;
  goal: string;
  plannerModel?: string;
  workerModel?: string;
  milestonesDone?: number;
  milestonesTotal?: number;
  costUsd?: number;
  updatedAt?: string;
}

export interface FleetControlPlaneSnapshot {
  ok: boolean;
  /** false when the user has no model router. */
  configured?: boolean;
  offline?: boolean;
  error?: string;
  version?: string;
  observedAt?: string;
  uptimeMs?: number;
  privacyInvariants?: {
    trustedRouterConfidentialZdrLocked?: boolean;
  };
  tiers?: {
    local?: FleetControlPlaneTarget[];
    remote?: FleetControlPlaneTarget[];
    subscription?: FleetControlPlaneTarget[];
  };
  frontierOptions?: FleetControlPlaneFrontierOption[];
  persistentJobs?: FleetControlPlanePersistentJob[];
  stats?: {
    sampleSize?: number;
    totalCycles?: number;
    totalFailures?: number;
    totalCostUsd?: number;
  };
}

export interface FleetControlPlaneEvent {
  type: string;
  at?: string;
  data?: Record<string, unknown>;
}

export interface FleetHarnessStatus {
  available: boolean;
  repo_dir?: string | null;
  config_path: string;
  config_found: boolean;
  proxy_alive: boolean;
  proxy_url: string;
  targets: Array<{
    id?: string;
    kind?: string;
    model?: string;
    priority?: number;
    slots?: number;
    maxInputTokens?: number;
    vision?: boolean;
    aliases?: string[];
  }>;
  workflows: Array<{
    file: string;
    name: string;
    description: string;
    steps: number;
  }>;
  recent_receipts: FleetHarnessReceipt[];
}

export interface BrowserElement {
  index: number;
  tag: string;
  role: string;
  text: string;
  placeholder: string;
  href: string;
  input_type: string;
  value: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface BrowserConsoleEntry {
  level: string;
  text: string;
  timestamp: string;
}

export interface BrowserNetworkEntry {
  url: string;
  method: string;
  status?: number | null;
  resource_type: string;
  ok: boolean;
  error?: string | null;
  set_cookie?: boolean;
  timestamp: string;
}

export interface ProfileCookieDomainSummary {
  domain: string;
  count: number;
  http_only: number;
  secure: number;
  session: number;
}

export interface MacPermissionsStatus {
  accessibility: boolean;
  post_event: boolean;
  screen_recording: boolean;
  all_granted: boolean;
  macuse_found: boolean;
  macuse_path?: string | null;
  daemon_pid: number;
  daemon_ppid: number;
  launched_by_app_bundle: boolean;
  signing_identity?: string | null;
  app_bundle_path?: string | null;
  guidance: string;
  accessibility_settings_url: string;
  screen_recording_settings_url: string;
}

/** A password or passkey that agents can sign in with once its owner agrees. */
export interface SavedSignIn {
  id: string;
  kind: "password" | "passkey";
  site: string;
  account: string;
  /** NB Code also enters the code of an authenticator app. */
  has_code?: boolean;
  /** The site did not take this password when it was typed. */
  untested?: boolean;
  /** Agents can sign in on this exact site without asking each time. */
  hands_free?: boolean;
  last_used_at?: string | null;
}

/** A password that an earlier version kept in the Keychain, where agents can no longer use it. */
export type OlderPassword = Pick<SavedSignIn, "site" | "account">;

/** What a page wants its owner for. */
export interface AuthGate {
  kind: "login_form" | "signup_form" | "code" | "human_verification" | "passkey" | "other_step";
  domain: string;
  reason: string;
  /** What NB Code can sign in with here. */
  sign_ins: SavedSignIn[];
}

export interface SignInCheckpoint {
  session_id: string;
  profile_id: string;
  lane_id?: string | null;
  requested_by?: string;
  url: string;
  title: string;
  gate: AuthGate;
  /** An agent waits for the answer to this. */
  ask?: {
    id: string;
    /** `by_hand`: nothing is saved, so it waits until its owner signed in some other way. */
    wants: "sign_in" | "new_passkey" | "own_passkey" | "by_hand";
    /** The site of the page. */
    site: string;
    account: string;
    /** Where it was saved, when that is another site of the same owner. */
    saved_for?: string | null;
    /** Saved sign-in being asked about, so the owner can allow it hands-free in one step. */
    sign_in_id?: string | null;
    /** The computer asks for the fingerprint. */
    by_fingerprint: boolean;
  } | null;
  detected_at: string;
}

export interface SecretPromptField {
  key: string;
  label: string;
  service: string;
  account: string;
  env_var?: string | null;
  placeholder?: string | null;
  is_secret?: boolean;
}

export interface SecretPromptRequest {
  id: string;
  service: string;
  account: string;
  label: string;
  reason: string;
  portal_url?: string | null;
  env_var?: string | null;
  requested_by?: string;
  thread_id?: string | null;
  project_id?: string | null;
  fields?: SecretPromptField[];
  /** Set when the keys belong to that project, whose own commands get them too. */
  for_project?: string | null;
  project_title?: string | null;
  created_at_ms: number;
}

export interface KeychainEntrySummary {
  service: string;
  account: string;
  label: string;
  env_var?: string | null;
  reason?: string | null;
  portal_url?: string | null;
  stored: boolean;
  verified_bytes: number;
  updated_at: string;
}

export interface KeychainVerifyResult {
  ok: boolean;
  stored: boolean;
  service: string;
  account: string;
  verified_bytes: number;
  sha256_prefix?: string | null;
  updated_at?: string | null;
  message?: string;
}

export interface McpServerConfig {
  name: string;
  sources: string[];
  enabled: boolean;
  transport: string;
  command?: string | null;
  args: string[];
  url?: string | null;
  env_keys: string[];
  header_keys: string[];
  auth_mode: string;
  auth_note: string;
}

export interface McpProbeResult {
  name: string;
  transport: string;
  ok: boolean;
  needs_auth: boolean;
  tool_count: number;
  tools: string[];
  message: string;
}

export interface BrowserProfileInfo {
  id: string;
  name: string;
  source: string;
  path: string;
  active: boolean;
  note: string;
  color?: string;
  cookie_count?: number;
  domains?: string[];
  is_custom?: boolean;
  last_used_at?: string | null;
}

export interface SystemChromeProfileHint {
  directory: string;
  name: string;
  gaia_name?: string | null;
  email?: string | null;
}

export interface SubscriptionImportInfo {
  id: string;
  display_name: string;
  driver: string;
  is_open_weight: boolean;
  default_model: string;
  base_url?: string | null;
  auth_source: string;
}

export interface SetupAgent {
  id: string;
  name: string;
  installed: boolean;
  /** null when there is no way to tell. */
  signed_in: boolean | null;
  install: string | null;
  sign_in: string | null;
  /** It is here, but has to be added before it can be used. */
  to_add: boolean;
}

/** Whether this computer has the memory for a model. The sizes are in bytes, and null when they aren't known. */
export interface ModelMemory {
  fit: "loaded" | "fits" | "tight" | "too_large" | "unknown";
  size: number | null;
  /** What this computer has in all. */
  all: number | null;
}

export interface SetupServer {
  name: string;
  base_url: string;
  models: string[];
  /** Of the models whose size the server gives. */
  memory: Record<string, ModelMemory>;
}

/** What the first-run screen found on this computer. */
export interface ComputerSetup {
  agents: SetupAgent[];
  servers: SetupServer[];
  /** Git repositories in the usual places, last used first. */
  folders: { name: string; path: string }[];
  /** What is wrong with the Git here, and the command that puts it right. */
  git_problem: { what: string; command: string } | null;
}

export interface ImportPreview {
  t3_db_found: boolean;
  t3_settings_found: boolean;
  projects_available: number;
  chats_available: number;
  messages_available: number;
  mcps_discovered: McpServerConfig[];
  subscriptions_discovered: SubscriptionImportInfo[];
  browser_profiles: BrowserProfileInfo[];
  active_browser_profile_id: string;
}

export interface FullImportRequest {
  projects: boolean;
  deduplicate_projects?: boolean;
  chats: boolean;
  max_chats_per_project: number;
  mcps: boolean;
  subscriptions: boolean;
  browser_profile_id?: string | null;
}

export interface FullImportReport {
  projects?: {
    scanned: number;
    imported: number;
    skipped_missing_root: number;
    skipped_archived: number;
  } | null;
  chats?: {
    threads_scanned: number;
    threads_imported: number;
    threads_updated: number;
    messages_imported: number;
    projects_matched: number;
  } | null;
  mcps_imported: number;
  mcps_enabled: number;
  subscriptions_synced: number;
  active_browser_profile_id: string;
}

export interface ClusterTarget {
  id: string;
  label: string;
  os: string;
  transport: string;
  available: boolean;
  role?: string;
  status_note?: string;
  latency_ms?: number | null;
  permissions_ok?: boolean | null;
  /** What to do about NB Code Screen on a Windows PC. */
  screen_setup?: "install" | "update" | null;
}

export interface BrowserSessionSummary {
  session_id: string;
  label: string;
  url: string;
  title: string;
  state_id: string;
  viewport_w: number;
  viewport_h: number;
  element_count: number;
  console_errors: number;
  network_errors?: number;
  profile_id?: string;
  mode?: "real_chrome" | "headless" | string;
  /** The session this one is shown beside, in another size. */
  beside?: string | null;
  /** Its pages, when a link or script opened more than one. */
  tabs?: BrowserTab[];
  /** The address of the picture for its tab. */
  icon?: string | null;
  /** A person opened it, not an agent. */
  by_person?: boolean;
  /** It opens again at its last address once someone looks at it. */
  asleep?: boolean;
  auth_gate?: AuthGate | null;
  created_at: string;
  updated_at: string;
}

/** A page someone was on, or keeps. */
export interface Place {
  url: string;
  title: string;
  visits: number;
  /** In milliseconds. */
  last_visit: number | null;
  bookmarked: boolean;
}

export interface Bookmark {
  url: string;
  title: string;
  /** The folder it is in, such as "Work / Clients". */
  folder: string;
  /** The picture that a file with bookmarks brings along. */
  icon?: string;
}

export interface BrowserTab {
  id: string;
  title: string;
  url: string;
  current: boolean;
}

export interface BrowserObservation {
  session_id: string;
  label: string;
  state_id: string;
  url: string;
  title: string;
  viewport_w: number;
  viewport_h: number;
  elements: BrowserElement[];
  page_text: string;
  console: BrowserConsoleEntry[];
  network?: BrowserNetworkEntry[];
  profile_id?: string;
  mode?: "real_chrome" | "headless" | string;
  auth_gate?: AuthGate | null;
  /** Why the address didn't load. The page shown is then the browser's own error page. */
  load_error?: string | null;
  screenshot_jpeg_base64?: string | null;
  look?: PageLook | null;
  /** How many different things went wrong since this page opened. */
  errors?: number;
  /** When a picture of the page was kept to compare it with later. */
  kept_at?: string | null;
  /** What an action gave besides the page, such as the file it saved. */
  result?: unknown;
  captured_at: string;
}

export interface DesktopWindow {
  host: string;
  window_id: string;
  pid?: number | null;
  app: string;
  title: string;
  bounds: string;
  status: string;
}

export interface AccessibilityElement {
  index: number;
  role: string;
  label: string;
  center_x?: number | null;
  center_y?: number | null;
  raw: string;
}

export interface ComputerObservation {
  state_id: string;
  target_host: string;
  app: string;
  window_id?: string | null;
  window_title?: string | null;
  elements: AccessibilityElement[];
  screenshot_jpeg_base64?: string | null;
  captured_at: string;
  expires_at: string;
}

export interface BoatStatusPayload {
  available: boolean;
  error?: string;
  list?: {
    hosts?: BoatHostEntry[];
    error?: string;
  };
  limits?: {
    remainingHours?: number;
    includedHours?: number;
    usedLast24h?: number;
  };
}

export interface McpConnectorCard {
  /** The name in the form that counts as the same: lower case, dashes. */
  id: string;
  name: string;
  display_name: string;
  category: string;
  description: string;
  sources: string[];
  enabled: boolean;
  transport: string;
  command?: string | null;
  args: string[];
  url?: string | null;
  auth_mode: string;
  auth_note: string;
  auth_standard?: "stdio_local" | "open_mcp" | "oauth2_dcr" | "oauth2_cimd" | "api_key" | string;
  key_portal_url?: string | null;
  keychain_connected: boolean;
  status: "connected" | "native_ready" | "needs_auth" | "disabled" | string;
  problem?: string | null;
  cached_tool_count: number;
  cached_tools: string[];
}

export interface LiveActivityItem {
  kind: "thread" | "subagent" | "browser";
  id: string;
  project_id?: string | null;
  project_title: string;
  title: string;
  role: string;
  status: string;
  detail: string;
  provider: string;
  model: string;
  elapsed_secs: number;
}

export interface LiveActivityPayload {
  active_count: number;
  items: LiveActivityItem[];
}

export type ChangeBadgeKind = "NEW" | "HARNESS" | "IMPROVED" | "SECURITY" | "FIX";

export interface ReleaseHighlight {
  badge: ChangeBadgeKind;
  title: string;
  summary: string;
  action_section?: string | null;
}

export interface ReleaseEntry {
  version: string;
  released_at: string;
  channel: string;
  headline: string;
  summary: string;
  html_url?: string | null;
  download_url?: string | null;
  sha256?: string | null;
  git_commit?: string | null;
  highlights: ReleaseHighlight[];
}

export interface UpdatePreferences {
  auto_check_enabled: boolean;
  check_interval_hours: number;
  channel: "stable" | "beta" | string;
  custom_feed_url: string;
  show_whats_new_popups: boolean;
  auto_add_models: boolean;
  last_seen_version?: string | null;
  dismissed_notice_version?: string | null;
}

export interface CliToolStatus {
  id: string;
  provider_id: string;
  name: string;
  installed: boolean;
  binary_path?: string | null;
  installed_version?: string | null;
  latest_version?: string | null;
  update_available: boolean;
  can_auto_update: boolean;
  update_command_preview: string;
  source_label: string;
  status_note?: string | null;
  last_checked_at: string;
}

export interface FrontierModelOffer {
  provider_id: string;
  provider_name: string;
  model_id: string;
  display_name: string;
  source: string;
  context_window?: number | null;
  recommended: boolean;
  /** Released since the last check, not an older model that was never added. */
  is_new?: boolean;
}

export interface AppUpdateStatus {
  current_version: string;
  /** Unknown until a check succeeds. */
  latest_version: string | null;
  error?: string | null;
  update_available: boolean;
  commits_ahead: number;
  source: "custom_feed" | "github_release" | "git_source" | "current" | string;
  install_mode: "release_bundle" | "source_rebuild" | "manual" | string;
  can_install: boolean;
  git_dirty: boolean;
  channel: string;
  feed_url?: string | null;
  download_url?: string | null;
  sha256?: string | null;
  html_url?: string | null;
  incoming_release?: ReleaseEntry | null;
  status_note?: string | null;
}

export interface UpdatesSummaryPayload {
  checked_at: string;
  checking: boolean;
  preferences: UpdatePreferences;
  app: AppUpdateStatus;
  clis: CliToolStatus[];
  model_offers: FrontierModelOffer[];
  current_release?: ReleaseEntry | null;
  changelog: ReleaseEntry[];
  should_show_whats_new: boolean;
  pending_badge_count: number;
  recently_added_models: Record<string, string>;
  /** How the last installation of an update went. */
  last_install?: { ok: boolean; rolled_back: boolean; message: string; updated_at: string } | null;
}

export interface CliUpdateExecution {
  id: string;
  name: string;
  ok: boolean;
  previous_version?: string | null;
  new_version?: string | null;
  command: string;
  output: string;
  new_models_discovered: number;
}

export interface AppInstallResult {
  ok: boolean;
  mode: string;
  target_version: string;
  restarting: boolean;
  message: string;
  log: string;
}

// ============================================================================
// Team: what others in the tailnet are working on
// ============================================================================

export type TeamCollisionPolicy = "advisory" | "strict_approval";

export interface TeamConfig {
  enabled: boolean;
  member_name: string;
  member_color: string;
  collision_policy: TeamCollisionPolicy;
  share_active_claims: boolean;
  share_turn_receipts: boolean;
  auto_sync_interval_secs: number;
  lease_ttl_secs: number;
  execution_sovereignty: string;
}

export interface TeamPresence {
  peer_id: string;
  member_name: string;
  member_color: string;
  repo_slug: string;
  branch: string;
  base_sha: string;
  behind_count: number;
  status: string;
  active_intent: string;
  engine_label: string;
  is_local: boolean;
  updated_at: string;
}

export interface TeamIntentLease {
  id: string;
  peer_id: string;
  member_name: string;
  member_color: string;
  repo_slug: string;
  branch: string;
  file_paths: string[];
  symbols: string[];
  intent: string;
  lane_id?: string | null;
  is_local: boolean;
  created_at: string;
  expires_at: string;
}

export interface TeamEvent {
  id: string;
  kind: "turn_receipt" | "handoff" | "note" | string;
  peer_id: string;
  member_name: string;
  member_color: string;
  repo_slug: string;
  branch: string;
  commit_sha?: string | null;
  engine_label: string;
  summary: string;
  files_changed: string[];
  lines_added: number;
  lines_deleted: number;
  verify_passed?: boolean | null;
  target_member?: string | null;
  acknowledged: boolean;
  is_local: boolean;
  created_at: string;
}

export interface TeamCollisionHit {
  lease_id: string;
  peer_id: string;
  member_name: string;
  branch: string;
  intent: string;
  overlap_kind: "direct_file" | "symbol_overlap" | "blast_radius_1hop" | string;
  matched_on: string;
  expires_at: string;
}

export interface TeamCollisionCheck {
  has_conflict: boolean;
  policy: TeamCollisionPolicy;
  file_path: string;
  conflicts: TeamCollisionHit[];
}

export interface TeamProjectState {
  repo_slug: string;
  sovereignty_mode: string;
  tailscale_only_privacy: boolean;
  self_peer_id: string;
  config: TeamConfig;
  presence: TeamPresence[];
  leases: TeamIntentLease[];
  events: TeamEvent[];
  unacked_handoffs: number;
  active_collisions: TeamCollisionHit[];
  collision_checks: TeamCollisionCheck[];
}

export interface TeamSyncResult {
  ok: boolean;
  peers_probed: number;
  peers_synced: number;
  presence_ingested: number;
  leases_ingested: number;
  events_ingested: number;
  errors: string[];
}

export interface DevServer {
  pid: number;
  port: number;
  url: string;
  process: string;
  command: string;
  cwd: string | null;
  uptime: string;
  matches_project: boolean;
}

/** A file that a page in the browser gave out. */
export interface Download {
  name: string;
  /** Where it is, once it is there. */
  path: string | null;
  state: "running" | "done" | "failed";
}

/** One thread of a Master's tree, with its agents and the threads under it. */
export interface MasterTreeNode {
  thread_id: string;
  title: string;
  kind: ThreadKind;
  mode: TurnMode;
  led_by?: string | null;
  status: Thread["status"];
  live_status: ThreadLiveStatus;
  provider_id: string;
  model: string;
  effort: string;
  branch?: string | null;
  worktree_path?: string | null;
  elapsed_secs?: number | null;
  added_lines?: number;
  removed_lines?: number;
  tokens_in?: number;
  tokens_out?: number;
  price_usd?: number | null;
  latest_reply?: string | null;
  needs_input?: { kind: "question" | "approval"; id: string; summary: string } | null;
  subagents: Array<{ lane_id: string; elapsed_secs?: number | null; tokens_in?: number; tokens_out?: number; summary?: string | null }>;
  children: MasterTreeNode[];
}

export interface MasterTreeResponse {
  root: MasterTreeNode;
  totals: { tokens_in: number; tokens_out: number; price_usd?: number | null };
}

export interface HeadroomWindow {
  label: string;
  model?: string | null;
  remaining_pct: number | null;
  reset_at?: string | null;
}

/** How much a plan has left. */
export interface ProviderHeadroom {
  provider_id: string;
  name: string;
  signed_in?: boolean;
  status: "available" | "low" | "exhausted" | "unknown";
  remaining_pct: number | null;
  reset_at?: string | null;
  windows: HeadroomWindow[];
  /** Every account of a hub, for what all of them have left. The figures above are those of the best one. */
  subscriptions?: Shared[];
}

/** What became of one message or change of model to many threads. */
export interface BroadcastResult {
  thread_id: string;
  title: string;
  status: "delivered" | "queued" | "steered" | "rerouted" | "error";
  error?: string | null;
}

export type MemoryScope = "user" | "project";
export type MemoryKind = "preference" | "convention" | "architecture" | "pitfall" | "feedback";
export type MemoryStatus = "active" | "pending_review" | "forgotten";

export interface MemoryItem {
  id: string;
  scope: MemoryScope;
  project_id: string | null;
  kind: MemoryKind;
  title: string;
  content: string;
  globs: string | null;
  source_thread_id: string | null;
  pinned: boolean;
  status: MemoryStatus;
  helped_count: number;
  created_at: string;
  updated_at: string;
  /** An agent suggested it, and not the person. */
  by_agent: boolean;
}

export interface SavedMemory {
  memory: MemoryItem;
  /** Titles of the older ones about the same thing, which are forgotten now. */
  replaced: string[];
}

export interface MemoryCounts {
  active: number;
  pending_review: number;
  pinned: number;
  forgotten: number;
}

export type RuleSource = "nb_rule" | "cursor_rule" | "agents_md" | "claude_md" | "copilot_instructions";
export type RuleScope = "always" | "glob" | "manual";

export interface DiscoveredRule {
  id: string;
  source: RuleSource;
  path: string;
  title: string;
  description: string | null;
  always_apply: boolean;
  globs: string[];
  scope: RuleScope;
  body: string;
  raw_content: string;
  editable: boolean;
}

export interface RuleMatch {
  rule: DiscoveredRule;
  reason: string;
  matched_files: string[];
}

/** What an agent was given for a reply. */
export interface Guidance {
  rules: { path: string; reason: string; in_full: boolean }[];
  memories: { id: string; title: string }[];
}

/** A connector to choose from the directory. */
export interface CatalogServer {
  id: string;
  name: string;
  category: string;
  description: string;
  /** What it starts on this computer. */
  command: string | null;
  args: string[];
  /** Where it is on the web. */
  url: string | null;
  /** What it needs before it starts. */
  required_env_vars: string[];
  docs_url: string;
  /** The user's connector for it. */
  installed: string | null;
}

export interface SkillRepo {
  name: string;
  repo: string;
  description: string;
}

export interface EditorChoice {
  editor: string;
  editors: { id: string; name: string }[];
}

export interface BotContextHealth {
  used_tokens: number;
  window_tokens: number;
  percent: number;
  turns_since_rollover: number;
  auto_rollover_percent: number;
  shield_enabled: boolean;
}

export interface BotSettings {
  bot_id: string;
  fallback_provider_id: string;
  fallback_model: string;
  auto_rollover_percent: number;
  react_on_error: boolean;
  react_on_review: boolean;
  last_event_at?: string | null;
  updated_at: string;
}

export interface BotRoutine {
  id: string;
  bot_id: string;
  name: string;
  prompt: string;
  interval_minutes: number;
  enabled: boolean;
  last_run_at?: string | null;
  created_at: string;
}

export interface BotReminder {
  id: string;
  bot_id: string;
  note: string;
  due_at: string;
  status: string;
  created_at: string;
  fired_at?: string | null;
}

export interface BotActivityEntry {
  ts: string;
  kind: string;
  title: string;
  detail: string;
  mood: string;
  thread_id?: string | null;
  target_bot?: string | null;
}

export interface BotBrainFiles {
  dir: string;
  soul: string;
  heartbeat: string;
  memory: string;
}

export interface GlobalBotRow {
  id: string;
  project_id: string;
  project_title: string;
  thread_id: string;
  name: string;
  role: string;
  avatar: string;
  mandate: string;
  provider_id: string;
  model: string;
  cadence_minutes: number;
  auto_adopt: boolean;
  enabled: boolean;
  mood: string;
  thread_active: boolean;
  live_status: string;
  live_detail: string;
  managed_count: number;
  routines_count: number;
  pending_reminders_count: number;
  context_health: BotContextHealth;
  settings: BotSettings;
  latest_activity?: BotActivityEntry | null;
  last_checkin_at?: string | null;
}

export interface AllBotsSnapshot {
  bots: GlobalBotRow[];
  projects: { id: string; title: string }[];
  presets: ProjectBotPreset[];
  available_providers: ProjectManagerStatus["available_providers"];
  summary: {
    total: number;
    active: number;
    working: number;
    errored: number;
    routines_count: number;
    pending_reminders: number;
  };
}

export interface BotBrainSnapshot {
  bot: {
    id: string;
    project_id: string;
    project_title: string;
    thread_id: string;
    name: string;
    role: string;
    avatar: string;
    mandate: string;
    provider_id: string;
    model: string;
    effort: string;
    cadence_minutes: number;
    auto_adopt: boolean;
    enabled: boolean;
    mood: string;
    thread_active: boolean;
    live_status: string;
    live_detail: string;
    last_checkin_at?: string | null;
  };
  brain: BotBrainFiles;
  activity: BotActivityEntry[];
  routines: BotRoutine[];
  reminders: BotReminder[];
  settings: BotSettings;
  context_health: BotContextHealth;
  facts: { key: string; content: string; updated_at: string }[];
  peers: { id: string; name: string; role: string; avatar: string; model: string; enabled: boolean }[];
  threads: ProjectManagerStatus["threads"];
  available_providers: ProjectManagerStatus["available_providers"];
  presets: ProjectBotPreset[];
}
