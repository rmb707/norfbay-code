import type { ActionRun } from "./actions/actions";
import type { AutomationExample } from "./automations/automations";
import type { Area, Origin, Spot } from "./browser/pageNotes";
import type { PageLook } from "./browser/SizeMenu";
import { isHostedWebOrigin } from "./daemonTransport";
import type { OwnModels } from "./modelLabels";
import { giveAnswer } from "./answers";
import type { Once } from "./outbox";
import type { WorkToolStep } from "./workLog";
import type { Draft } from "./composer/drafts";
import type {
  AcceptanceGate,
  AgentRole,
  AppInstallResult,
  Automation,
  AutomationDraft,
  AutonomyPolicy,
  BoatStatusPayload,
  Bookmark,
  BrowserObservation,
  BrowserProfileInfo,
  BrowserSessionSummary,
  CliUpdateExecution,
  ClusterTarget,
  CompareResult,
  CompareTarget,
  ComputerObservation,
  ComputerSetup,
  Deletion,
  ProjectFolder,
  DesktopWindow,
  DevServer,
  DiscoveredModel,
  DiscoveredRule,
  DriveSyncStatus,
  FileChange,
  FleetControlPlaneSnapshot,
  FleetHarnessStatus,
  FsListPayload,
  FullImportReport,
  FullImportRequest,
  Goal,
  HookConfig,
  StorageStatus,
  ImportPreview,
  KeychainEntrySummary,
  KeychainVerifyResult,
  LaneDetailPayload,
  LiveActivityPayload,
  MacPermissionsStatus,
  MasterBoard,
  McpConnectorCard,
  McpProbeResult,
  McpServerConfig,
  MemoryCounts,
  MemoryItem,
  SavedMemory,
  ModelGovernanceConfig,
  OlderPassword,
  Place,
  ProfileCookieDomainSummary,
  Project,
  ProjectStatePayload,
  ProjectTreeNode,
  ProviderInstanceConfig,
  QueuedThought,
  RouteRecommendation,
  RuleMatch,
  RuleSource,
  SandboxMode,
  SandboxStatus,
  SavedPrompt,
  SecretPromptRequest,
  StashedDraft,
  SavedSignIn,
  SubagentLane,
  SwarmSnapshot,
  DirectionKind,
  DirectionSummary,
  DirectionView,
  ProjectDirection,
  AllBotsSnapshot,
  BotBrainSnapshot,
  ProjectManagerStatus,
  SystemStatusPayload,
  TeamEvent,
  TeamIntentLease,
  TeamProjectState,
  TeamSyncResult,
  Thread,
  ThreadBefore,
  ThreadChange,
  ThreadKind,
  ThreadStatePayload,
  TimelineItem,
  TurnMode,
  UpdatePreferences,
  UpdatesSummaryPayload,
  ChangeList,
  UndonePart,
  GitBranchesPayload,
  PullRequestDraft,
  PullRequestResult,
  WorkspaceProfile,
  CatalogServer,
  EditorChoice,
  SkillRepo,
} from "./types";

export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
    /** The daemon has no such route: it is older than this interface. */
    readonly missingRoute: boolean,
    /** Everything else the daemon said about it. */
    readonly body: unknown = null,
  ) {
    super(message);
  }
}

/** Sent when the daemon asks for a company sign-in first. */
export const COMPANY_CLOSED = "nb-company-closed";

/** What was saved, and which older memories made way for it. They can be restored from the forgotten ones. */
export function inPlaceOf(saved: string, replaced: string[]): string {
  return replaced.length ? `${saved}, in place of: ${replaced.join("; ")}` : saved;
}

/** A short, readable message for anything thrown by an API call. */
export function errorText(err: unknown): string {
  if (err instanceof ApiError && err.missingRoute) return "Update NB Code to use this";
  // What Chrome, Safari and Firefox say when nothing answered.
  if (err instanceof TypeError && /Failed to fetch|Load failed|NetworkError/.test(err.message)) {
    return "NB Code doesn't answer. Check your connection and that it is still running.";
  }
  return err instanceof Error ? err.message : String(err);
}

/** The newest answer from an address, kept so the daemon can say "unchanged" instead of sending it again. */
const lastAnswer = new Map<string, { tag: string; body: unknown }>();
const ANSWERS_KEPT = 6;

/** On another device the browser keeps the answers too, to show at the next start. On this computer that would only wear out the disk. */
const browserKeeps = () =>
  !/^(?:|localhost|127\.0\.0\.1|\[::1\]|tauri\.localhost)$/.test(window.location.hostname) && !isHostedWebOrigin();

/** Like `jsonFetch`, for large answers that rarely change. Gives back the same object when nothing did. */
async function jsonFetchIfChanged<T>(url: string, init?: RequestInit): Promise<T> {
  const known = lastAnswer.get(url);
  // A tag sent by hand keeps the browser from storing what comes back. It has its own.
  const res = await fetch(
    url,
    browserKeeps() ? { ...init, cache: "no-cache" } : { ...init, headers: known ? { "If-None-Match": known.tag } : undefined },
  );
  const tag = res.headers.get("ETag");
  if (known && (res.status === 304 || (res.ok && tag === known.tag))) {
    void res.body?.cancel();
    return known.body as T;
  }
  const body = await readJson<T>(res);
  lastAnswer.delete(url);
  if (tag) {
    lastAnswer.set(url, { tag, body });
    const oldest = lastAnswer.keys().next().value;
    if (lastAnswer.size > ANSWERS_KEPT && oldest) lastAnswer.delete(oldest);
  }
  return body;
}

/** What the browser still has of an earlier answer, however old. Asks nobody. */
async function keptAnswer<T>(url: string): Promise<T | null> {
  if (!browserKeeps()) return null;
  try {
    const res = await fetch(url, { cache: "only-if-cached", mode: "same-origin" });
    return res.ok ? ((await res.json()) as T) : null;
  } catch {
    return null;
  }
}

export async function jsonFetch<T>(url: string, init?: RequestInit): Promise<T> {
  return readJson<T>(
    await fetch(url, {
      ...init,
      headers: {
        "Content-Type": "application/json",
        ...(init?.headers ?? {}),
      },
    }),
  );
}

async function readJson<T>(res: Response): Promise<T> {
  if (!res.ok) {
    const txt = await res.text();
    let message = txt || `HTTP ${res.status}`;
    let body: { error?: unknown; code?: unknown } | null = null;
    try {
      body = JSON.parse(txt) as { error?: unknown; code?: unknown };
      if (body.code === "company_sign_in") window.dispatchEvent(new Event(COMPANY_CLOSED));
      if (typeof body.error === "string" && body.error) message = body.error;
    } catch {
      // Not JSON: show the body as it came.
    }
    const missingRoute =
      res.status === 405 || (res.status === 404 && message === "API route not found");
    throw new ApiError(message, res.status, missingRoute, body);
  }
  return res.json() as Promise<T>;
}

export interface WorkspaceTree {
  nodes: ProjectTreeNode[];
  profiles?: WorkspaceProfile[];
  active_profile_id?: string | null;
  default_thread_host?: string;
  project_sort?: string | null;
  project_order?: string[];
  model_names?: Record<string, string>;
  own_models?: OwnModels | null;
}

const TREE_URL = "/api/workspace/tree";

/** NB Code takes a message with a name once, however often it arrives. */
const named = (once?: Once) => (once ? `?once=${once.once}` : "");

/** Tool output is most of a long thread and rarely read: `messageTools` has it. */
function stateUrl(threadId: string, limit: number, before?: string): string {
  const params = new URLSearchParams({ limit: String(limit), tools: "brief" });
  if (before) params.set("before", before);
  return `/api/threads/${encodeURIComponent(threadId)}/state?${params.toString()}`;
}

export interface OrganizedThreads {
  before: ThreadBefore[];
  /** Those that were left alone, and why. */
  failed: { id: string; title: string | null; error: string }[];
}

export interface ThreadRules {
  name_threads: boolean;
  /** Off without a number. */
  settle_after_days: number | null;
  tidy_worktrees: boolean;
}

export interface RuleRun {
  id: string;
  rule: "settled" | "tidied";
  /** Ids and titles. */
  threads: [string, string][];
  at: string;
  told: boolean;
}

export interface ThreadRulesState {
  rules: ThreadRules;
  /** The latest first. */
  runs: RuleRun[];
}

export interface SidebarSettings {
  project_sort: string | null;
  project_order: string[];
}

export const api = {
  sandboxStatus: () => jsonFetch<SandboxStatus>("/api/sandbox/status"),
  /** Right after NB Code started, without what is left of the subscriptions. Asking for that takes seconds. */
  status: (signal?: AbortSignal) => jsonFetch<SystemStatusPayload>("/api/status?at_once=true", { signal }),
  notify: (title: string, body: string) =>
    jsonFetch<{ ok: boolean }>("/api/notify", { method: "POST", body: JSON.stringify({ title, body }) }),
  workspaceTree: (signal?: AbortSignal) => jsonFetchIfChanged<WorkspaceTree>(TREE_URL, { signal }),
  keptWorkspaceTree: () => keptAnswer<WorkspaceTree>(TREE_URL),
  organizeThreads: (thread_ids: string[], change: ThreadChange) =>
    jsonFetch<OrganizedThreads>("/api/threads/organize", { method: "POST", body: JSON.stringify({ thread_ids, ...change }) }),
  putThreadsBack: (before: ThreadBefore[], change: ThreadChange) =>
    jsonFetch<OrganizedThreads>("/api/threads/put-back", { method: "POST", body: JSON.stringify({ before, ...change }) }),
  orderPinnedThreads: (thread_ids: string[]) =>
    jsonFetch<{ ok: boolean }>("/api/threads/pinned-order", { method: "PUT", body: JSON.stringify({ thread_ids }) }),
  threadRules: () => jsonFetch<ThreadRulesState>("/api/threads/rules"),
  saveThreadRules: (changes: Partial<ThreadRules>) =>
    jsonFetch<ThreadRulesState>("/api/threads/rules", { method: "PUT", body: JSON.stringify(changes) }),
  /** The messages about what the rules did have been shown. */
  ruleRunsTold: () => jsonFetch("/api/threads/rules/told", { method: "POST" }),
  undoRuleRun: (id: string) => jsonFetch<{ reopened: number }>(`/api/threads/rules/runs/${encodeURIComponent(id)}/undo`, { method: "POST" }),
  saveSidebar: (changes: Partial<SidebarSettings>) =>
    jsonFetch<SidebarSettings>("/api/sidebar", { method: "PUT", body: JSON.stringify(changes) }),
  saveProfile: (body: {
    id?: string;
    name: string;
    icon?: string;
    color?: string;
    description?: string;
    default_provider?: string | null;
    default_model?: string | null;
  }) =>
    jsonFetch<{
      ok: boolean;
      profile: WorkspaceProfile;
      profiles: WorkspaceProfile[];
      active_profile_id: string | null;
    }>("/api/profiles", { method: "POST", body: JSON.stringify(body) }),
  deleteProfile: (id: string) =>
    jsonFetch<{
      ok: boolean;
      unassigned_projects: number;
      profiles: WorkspaceProfile[];
      active_profile_id: string | null;
    }>(`/api/profiles/${encodeURIComponent(id)}`, { method: "DELETE" }),
  setActiveProfile: (profile_id: string | null) =>
    jsonFetch<{ ok: boolean; active_profile_id: string | null }>("/api/profiles/active", {
      method: "PUT",
      body: JSON.stringify({ profile_id }),
    }),
  autoAssignProfiles: () =>
    jsonFetch<{ ok: boolean; assigned: number; profiles: WorkspaceProfile[] }>(
      "/api/profiles/auto-assign",
      { method: "POST" },
    ),
  setProjectProfile: (projectId: string, profile_id: string | null) =>
    jsonFetch<{ ok: boolean; project_id: string; profile_id: string | null }>(
      `/api/projects/${encodeURIComponent(projectId)}/profile`,
      { method: "PUT", body: JSON.stringify({ profile_id }) },
    ),
  projects: () => jsonFetch<{ projects: Project[] }>("/api/projects"),
  /** Moves a thread without a project there, with its files. `left` names those the folder already had. */
  intoProject: (threadId: string, project_id: string) =>
    jsonFetch<{ moved: number; left: string[] }>(`/api/threads/${encodeURIComponent(threadId)}/into-project`, { method: "POST", body: JSON.stringify({ project_id }) }),
  createProject: (body: {
    title: string;
    workspace_root: string;
    default_provider?: string;
    default_model?: string;
    autonomy_policy?: AutonomyPolicy;
    sandbox_mode?: SandboxMode;
    master_enabled?: boolean;
    pinned?: boolean;
    profile_id?: string | null;
    create_dir?: boolean;
    init_git?: boolean;
    clone_url?: string;
    target_host?: string | null;
  }, signal?: AbortSignal) =>
    jsonFetch<{
      project: Project;
      /** The folder was already a project, which is now open again with its own settings. */
      existing?: boolean;
      git_error?: string | null;
      created_folder?: boolean;
      git_initialized?: boolean;
    }>("/api/projects", { method: "POST", body: JSON.stringify(body), signal }),
  tailscaleStatus: (refresh = false) =>
    jsonFetch<{
      installed: boolean;
      connected: boolean;
      self_hostname?: string | null;
      self_ip?: string | null;
      self_dns?: string | null;
      self_os?: string;
      listen_port: number;
      tailscale_bind_enabled: boolean;
      default_thread_host?: string;
      peers: Array<{
        hostname: string;
        dns_name: string;
        tailscale_ip: string;
        os: string;
        online: boolean;
        nb_code_reachable: boolean;
        nb_code_url: string;
      }>;
    }>(`/api/tailscale/status?refresh=${refresh ? "true" : "false"}`),
  setDefaultThreadHost: (default_thread_host: string) =>
    jsonFetch<{
      default_thread_host?: string;
      self_hostname?: string | null;
      peers: Array<{ hostname: string; os: string; online: boolean }>;
    }>("/api/tailscale/config", {
      method: "PUT",
      body: JSON.stringify({ default_thread_host }),
    }),
  pinProject: (id: string, pinned: boolean) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${id}/pin`, { method: "POST", body: JSON.stringify({ pinned }) }),
  renameProject: (id: string, title: string) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${id}/title`, { method: "PUT", body: JSON.stringify({ title }) }),
  hideProject: (id: string, archived: boolean) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${id}/archive`, { method: "POST", body: JSON.stringify({ archived }) }),
  hiddenProjects: () => jsonFetch<{ projects: Project[] }>("/api/projects?hidden=true"),
  enableMaster: (id: string) =>
    jsonFetch<{ thread: Thread }>(`/api/projects/${id}/master/enable`, { method: "POST" }),
  disableMaster: (id: string) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${id}/master/disable`, { method: "POST" }),
  createThread: (
    projectId: string,
    body: {
      kind?: ThreadKind;
      title?: string;
      provider_id?: string;
      model?: string;
      effort?: string;
      target_host?: string;
      workspace_mode?: "local" | "worktree";
      base_branch?: string;
      mode?: TurnMode;
      agent_mode?: string;
      speed?: string;
      /** The thread that leads the new one. */
      led_by?: string;
      task_id?: string;
    },
  ) =>
    jsonFetch<{ thread: Thread }>(`/api/projects/${projectId}/threads`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  btwThread: (
    threadId: string,
    body: { question: string; provider_id?: string; model?: string },
  ) =>
    jsonFetch<{
      ok: boolean;
      btw_id: string;
      question: string;
      model: string;
      provider_id: string;
    }>(`/api/threads/${encodeURIComponent(threadId)}/btw`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  createCheckpoint: (threadId: string, label?: string) =>
    jsonFetch<{ ok: boolean; checkpoint: import("./types").TurnCheckpoint }>(
      `/api/threads/${encodeURIComponent(threadId)}/checkpoints`,
      { method: "POST", body: JSON.stringify({ label }) },
    ),
  rewindCheckpoint: (
    threadId: string,
    checkpointId: string,
    mode: import("./types").RewindMode,
  ) =>
    jsonFetch<{
      ok: boolean;
      mode: string;
      files_restored: number;
      untracked_removed: number;
      deleted_items: number;
      restored_prompt?: string | null;
      safety_checkpoint_id?: string | null;
    }>(
      `/api/threads/${encodeURIComponent(threadId)}/checkpoints/${encodeURIComponent(checkpointId)}/rewind`,
      { method: "POST", body: JSON.stringify({ mode }) },
    ),
  /** What a rewind to this checkpoint would do to the files as they are now. */
  checkpointChanges: (threadId: string, checkpointId: string) =>
    jsonFetch<{ files: FileChange[] }>(
      `/api/threads/${encodeURIComponent(threadId)}/checkpoints/${encodeURIComponent(checkpointId)}/changes`,
    ),
  enableThreadWorktree: (threadId: string, options: { base_branch?: string; runs_on?: string } = {}) =>
    jsonFetch<{ ok: boolean; thread: Thread }>(
      `/api/threads/${encodeURIComponent(threadId)}/worktree/enable`,
      { method: "POST", body: JSON.stringify(options) },
    ),
  /** The rented machine that the project's chats work on. */
  projectMachine: (projectId: string) =>
    jsonFetch<import("./components/BoatPlace").Machine | null>(`/api/projects/${encodeURIComponent(projectId)}/machine`),
  threadWorktreeStatus: (threadId: string) =>
    jsonFetch<{
      ok: boolean;
      status: import("./components/ThreadWorktreeBar").ThreadWorktreeStatus | null;
    }>(`/api/threads/${encodeURIComponent(threadId)}/worktree`),
  mergeThreadWorktree: (
    threadId: string,
    body: { squash?: boolean; commit_message?: string; cleanup?: boolean; anyway?: boolean },
  ) =>
    jsonFetch<import("./components/ThreadWorktreeBar").ThreadWorktreeMergeResult>(
      `/api/threads/${encodeURIComponent(threadId)}/worktree/merge`,
      { method: "POST", body: JSON.stringify(body) },
    ),
  restoreThreadWorktree: ({ id, worktree_path, branch, worktree_base_branch }: Thread) =>
    jsonFetch<{ ok: boolean }>(`/api/threads/${encodeURIComponent(id)}/worktree/restore`, {
      method: "POST",
      body: JSON.stringify({ worktree_path, branch, base_branch: worktree_base_branch ?? "HEAD" }),
    }),
  discardThreadWorktree: (threadId: string, anyway: boolean) =>
    jsonFetch<{ ok: boolean; thread?: Thread | null }>(
      `/api/threads/${encodeURIComponent(threadId)}/worktree/discard?anyway=${anyway}`,
      { method: "POST" },
    ),
  globalSearch: (q: string, projectId?: string | null, role?: string | null, limit = 40) => {
    const params = new URLSearchParams({ q, limit: String(limit) });
    if (projectId) params.set("project_id", projectId);
    if (role && role !== "all") params.set("role", role);
    return jsonFetch<{ ok: boolean; hits: import("./types").GlobalSearchHit[]; indexing?: boolean }>(
      `/api/search?${params.toString()}`,
    );
  },
  updateThread: (
    threadId: string,
    body: {
      title?: string;
      status?: string;
      provider_id?: string;
      model?: string;
      effort?: string;
      target_host?: string;
      context_window_override?: number;
      mode?: TurnMode;
      agent_mode?: string;
      speed?: string;
      runs_on?: string;
      sandbox_mode?: SandboxMode | "";
    },
  ) =>
    jsonFetch<{ thread: Thread }>(`/api/threads/${encodeURIComponent(threadId)}`, {
      method: "PATCH",
      body: JSON.stringify(body),
    }),
  /** The newest `limit` messages, or the ones just older than `before`. */
  threadState: (threadId: string, limit: number, signal?: AbortSignal, before?: string) => {
    const url = stateUrl(threadId, limit, before);
    // Older pages are read once, so there is no point in keeping them.
    return (before ? jsonFetch : jsonFetchIfChanged)<ThreadStatePayload>(url, signal ? { signal } : undefined);
  },
  keptThreadState: (threadId: string, limit: number) => keptAnswer<ThreadStatePayload>(stateUrl(threadId, limit)),
  messageTools: (messageId: string) =>
    jsonFetch<{ tools: WorkToolStep[] }>(`/api/messages/${encodeURIComponent(messageId)}/tools`),
  compactThread: (threadId: string) =>
    jsonFetch<{ ok: boolean; queued?: boolean; pending?: boolean; summary_chars?: number; compacted_messages?: number }>(
      `/api/threads/${encodeURIComponent(threadId)}/compact`,
      { method: "POST" },
    ),
  cancelCompactThread: (threadId: string) =>
    jsonFetch<{ ok: boolean; cancelled: boolean }>(
      `/api/threads/${encodeURIComponent(threadId)}/compact`,
      { method: "DELETE" },
    ),
  compareModels: (threadId: string, content: string, targets: CompareTarget[], verifyCmd?: string) =>
    jsonFetch<{ arena_id?: string | null; threads: CompareResult[] }>(
      `/api/threads/${encodeURIComponent(threadId)}/compare`,
      { method: "POST", body: JSON.stringify({ content, targets, ...(verifyCmd ? { verify_cmd: verifyCmd } : {}) }) },
    ),
  updatePlan: (
    threadId: string,
    planId: string,
    patch: {
      title?: string;
      steps?: import("./components/PlanCard").PlanStep[];
      checks?: string[];
    },
  ) =>
    jsonFetch<{ ok: boolean; plan: import("./components/PlanCard").ThreadPlan }>(
      `/api/threads/${encodeURIComponent(threadId)}/plans/${encodeURIComponent(planId)}`,
      { method: "PATCH", body: JSON.stringify(patch) },
    ),
  setPlanStepStatus: (threadId: string, planId: string, stepId: string, status: import("./components/PlanCard").PlanStepStatus) =>
    jsonFetch<{ ok: boolean; plan: import("./components/PlanCard").ThreadPlan }>(
      `/api/threads/${encodeURIComponent(threadId)}/plans/${encodeURIComponent(planId)}/steps/${encodeURIComponent(stepId)}`,
      { method: "PATCH", body: JSON.stringify({ status }) },
    ),
  approvePlan: (
    threadId: string,
    planId: string,
    body: {
      note?: string;
      steps?: import("./components/PlanCard").PlanStep[];
      checks?: string[];
    },
  ) =>
    giveAnswer<{ ok: boolean; plan: import("./components/PlanCard").ThreadPlan }>(
      `/api/threads/${encodeURIComponent(threadId)}/plans/${encodeURIComponent(planId)}/approve`,
      body,
      // The website can be newer than the NB Code that takes it, and an older one would start the plan twice.
      !isHostedWebOrigin(),
    ),
  revisePlan: (threadId: string, planId: string, feedback: string) =>
    jsonFetch<{ ok: boolean; plan: import("./components/PlanCard").ThreadPlan }>(
      `/api/threads/${encodeURIComponent(threadId)}/plans/${encodeURIComponent(planId)}/revise`,
      { method: "POST", body: JSON.stringify({ feedback }) },
    ),
  getArena: (arenaId: string) =>
    jsonFetch<import("./components/CompareArena").ArenaMatrix>(
      `/api/arenas/${encodeURIComponent(arenaId)}`,
    ),
  runArenaCheck: (arenaId: string, verifyCmd?: string, threadId?: string, digest?: string) =>
    jsonFetch<{ ok: boolean; results: unknown[] }>(
      `/api/arenas/${encodeURIComponent(arenaId)}/run-check`,
      {
        method: "POST",
        body: JSON.stringify({
          ...(verifyCmd ? { verify_cmd: verifyCmd } : {}),
          ...(threadId ? { thread_id: threadId } : {}),
          ...(digest ? { digest } : {}),
        }),
      },
    ),
  /** A merge that doesn't fit is answered with 409 and the files in the way, in the error's `body`. */
  pickArenaWinner: (
    arenaId: string,
    body: { winner_thread_id: string; merge_into_source: boolean; cleanup_losers: boolean; outside_into?: string; anyway: boolean },
  ) =>
    jsonFetch<import("./components/CompareArena").ArenaPickResult>(`/api/arenas/${encodeURIComponent(arenaId)}/pick`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  archivedThreads: (projectId: string) =>
    jsonFetch<{ threads: Thread[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/threads?status=archived`,
    ),
  automations: () => jsonFetch<{ automations: Automation[]; waiting: Record<string, number>; utc_offset_minutes: number }>("/api/automations"),
  createAutomation: (body: AutomationDraft) =>
    jsonFetch<{ automation: Automation }>("/api/automations", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  updateAutomation: (id: string, body: Partial<AutomationDraft>) =>
    jsonFetch<{ automation: Automation }>(`/api/automations/${encodeURIComponent(id)}`, {
      method: "PUT",
      body: JSON.stringify(body),
    }),
  deleteAutomation: (id: string) =>
    jsonFetch<{ ok: boolean }>(`/api/automations/${encodeURIComponent(id)}`, { method: "DELETE" }),
  /** `again`: when the run started that is to be done again. */
  runAutomation: (id: string, as: { again?: string; example?: AutomationExample } = {}) =>
    jsonFetch<{ ok: boolean; thread_id: string }>(
      `/api/automations/${encodeURIComponent(id)}/run`,
      { method: "POST", body: JSON.stringify(as) },
    ),
  deletion: (of: "threads" | "projects", id: string) =>
    jsonFetch<Deletion>(`/api/${of}/${encodeURIComponent(id)}/contents`),
  /** `anyway` is a yes to what `orLose` asks, here and wherever else it is. */
  deleteThread: (id: string, anyway: boolean) =>
    jsonFetch<{ ok: boolean }>(`/api/threads/${encodeURIComponent(id)}?anyway=${anyway}`, { method: "DELETE" }),
  projectFolder: (id: string) => jsonFetch<ProjectFolder>(`/api/projects/${encodeURIComponent(id)}/folder`),
  /** `left`: worktrees that could not go to the Trash with the folder. */
  deleteProject: (id: string, fromDisk: boolean, anyway: boolean) =>
    jsonFetch<{ ok: boolean; left: string[] }>(`/api/projects/${encodeURIComponent(id)}?from_disk=${fromDisk}&anyway=${anyway}`, { method: "DELETE" }),
  storage: () => jsonFetch<StorageStatus>("/api/storage"),
  backUpNow: () => jsonFetch<unknown>("/api/storage/backup", { method: "POST" }),
  restoreBackup: (backup: string, stopWork: boolean) =>
    jsonFetch<unknown>("/api/storage/restore", { method: "POST", body: JSON.stringify({ backup, stop_work: stopWork }) }),
  hooks: () => jsonFetch<{ hooks: HookConfig[] }>("/api/hooks"),
  saveHooks: (hooks: HookConfig[]) =>
    jsonFetch<{ hooks: HookConfig[] }>("/api/hooks", {
      method: "PUT",
      body: JSON.stringify({ hooks }),
    }),
  testHook: (id: string) =>
    jsonFetch<{ ok: boolean; exit_code: number; output: string }>(
      `/api/hooks/${encodeURIComponent(id)}/test`,
      { method: "POST" },
    ),
  sendThreadMessage: (
    threadId: string,
    body: {
      content: string;
      /** The words of an agent, which don't count as the person's own. */
      by_agent?: boolean;
      provider_id?: string;
      model?: string;
      effort?: string;
      max_output_tokens?: number | null;
    },
    once?: Once,
  ) =>
    jsonFetch<{
      ok: boolean;
      started?: boolean;
      /** Another turn runs on this thread, so the message waits for it. */
      queued?: boolean;
      thread_id: string;
      project_id: string;
      provider_id: string;
      model: string;
      effort: string;
    }>(`/api/threads/${encodeURIComponent(threadId)}/send${named(once)}`, {
      signal: once?.signal,
      method: "POST",
      body: JSON.stringify(body),
    }),
  changeGoal: (threadId: string, change: { status?: "paused" | "active"; max_turns?: number; max_minutes?: number }) =>
    jsonFetch<{ goal: Goal | null }>(`/api/threads/${encodeURIComponent(threadId)}/goal`, {
      method: "PATCH",
      body: JSON.stringify(change),
    }),
  clearGoal: (threadId: string) =>
    jsonFetch<{ goal: null }>(`/api/threads/${encodeURIComponent(threadId)}/goal`, { method: "DELETE" }),
  stashedDrafts: () => jsonFetch<{ drafts: StashedDraft[] }>("/api/stash"),
  /** Puts a draft aside on the server. `key` is the thread it was written in, or a project's home. */
  stashDraft: (key: string, draft: Draft) =>
    jsonFetch<{ id: string }>("/api/stash", {
      method: "POST",
      body: JSON.stringify({ thread_id: key.startsWith("proj:") ? null : key, draft }),
    }),
  deleteStashedDraft: (id: string) =>
    jsonFetch<{ deleted: boolean }>(`/api/stash/${encodeURIComponent(id)}`, { method: "DELETE" }),
  /** The messages sent in a thread, newest first, from before one of them when `before` is given. */
  sentMessages: (threadId: string, before?: string) =>
    jsonFetch<{ messages: TimelineItem[] }>(
      `/api/threads/${encodeURIComponent(threadId)}/messages${before ? `?before=${encodeURIComponent(before)}` : ""}`,
    ),
  /** What going back to a sent message would delete, and which files could be put back. */
  previewRewind: (threadId: string, messageId: string) =>
    jsonFetch<{ later: number; files: { changes: FileChange[]; blocked: string | null } | null }>(
      `/api/threads/${encodeURIComponent(threadId)}/messages/${encodeURIComponent(messageId)}/rewind`,
    ),
  rewindToMessage: (threadId: string, messageId: string, files: boolean) =>
    jsonFetch<{ ok: boolean; safety_checkpoint_id?: string | null }>(
      `/api/threads/${encodeURIComponent(threadId)}/messages/${encodeURIComponent(messageId)}/rewind`,
      { method: "POST", body: JSON.stringify({ files }) },
    ),
  savedPrompts: (cwd?: string) =>
    jsonFetch<{ prompts: SavedPrompt[] }>(`/api/prompts${cwd ? `?cwd=${encodeURIComponent(cwd)}` : ""}`),
  savePrompt: (text: string) =>
    jsonFetch<{ name: string }>("/api/prompts", { method: "POST", body: JSON.stringify({ text }) }),
  deletePrompt: (name: string) => jsonFetch<{ ok: boolean }>(`/api/prompts/${encodeURIComponent(name)}`, { method: "DELETE" }),
  /** Takes back a message the agent at work has not read yet. Fails when it has. */
  takeBack: (threadId: string, messageId: string) =>
    jsonFetch<{ ok: boolean; content: string }>(
      `/api/threads/${encodeURIComponent(threadId)}/messages/${encodeURIComponent(messageId)}/take-back`,
      { method: "POST" },
    ),
  stopThread: (threadId: string) =>
    jsonFetch<{ ok: boolean; thread_id: string; stopped: boolean }>(
      `/api/threads/${encodeURIComponent(threadId)}/stop`,
      { method: "POST" },
    ),
  /** Goes on now with a turn that waits for another try. */
  tryNow: (threadId: string) => jsonFetch<{ ok: boolean }>(`/api/threads/${encodeURIComponent(threadId)}/retry`, { method: "POST" }),
  stopTrying: (threadId: string) =>
    jsonFetch<{ ok: boolean; stopped: boolean }>(`/api/threads/${encodeURIComponent(threadId)}/retry`, { method: "DELETE" }),
  /** Sends what is queued: as the next message, or to the agent at work. */
  sendQueue: (
    threadId: string,
    body: { provider_id: string; model: string; effort: string; max_output_tokens: number | null },
  ) =>
    jsonFetch<{ mode: "live_inject" | "checkpoint_handoff" | "started" | "queued" }>(
      `/api/threads/${encodeURIComponent(threadId)}/queue/send`,
      { method: "POST", body: JSON.stringify(body) },
    ),
  steerThread: (
    threadId: string,
    body: {
      content: string;
      provider_id?: string;
      model?: string;
      effort?: string;
      max_output_tokens?: number | null;
    },
    once?: Once,
  ) =>
    jsonFetch<{
      ok: boolean;
      mode: "live_inject" | "checkpoint_handoff" | "started" | "queued";
      /** Why it waits instead of reaching the agent now. */
      why?: string;
      thread_id: string;
      project_id: string;
      provider_id?: string;
      model?: string;
    }>(`/api/threads/${encodeURIComponent(threadId)}/steer${named(once)}`, {
      signal: once?.signal,
      method: "POST",
      body: JSON.stringify(body),
    }),
  suggestReply: (threadId: string) =>
    jsonFetch<{ text: string | null }>(`/api/threads/${encodeURIComponent(threadId)}/predict-reply`, { method: "POST" }),
  setMission: (projectId: string, data: Record<string, string | number>) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${encodeURIComponent(projectId)}/swarm/mission`, {
      method: "POST", body: JSON.stringify(data),
    }),
  projectDirections: (projectId: string, view: DirectionView, q: string, before?: string, kind?: DirectionKind | "") =>
    jsonFetch<{items: ProjectDirection[]; next_before: string | null; summary?: DirectionSummary}>(
      `/api/projects/${encodeURIComponent(projectId)}/directions?${new URLSearchParams({ view, q, ...(before && { before }), ...(kind && { kind }) })}`
    ),
  projectDirection: (projectId: string, view: DirectionView, id: string) =>
    jsonFetch<ProjectDirection>(`/api/projects/${encodeURIComponent(projectId)}/directions?${new URLSearchParams({ view, id })}`),
  changeDirection: (
    projectId: string,
    change:
      | { action: "save"; title: string; source_message?: string; body?: string; replaces?: string; kind?: DirectionKind; pinned?: boolean; references?: string[] }
      | { action: "pin"; id: string; pinned: boolean }
      | { action: "retire"; id: string }
  ) =>
    jsonFetch<{id: string}>(`/api/projects/${encodeURIComponent(projectId)}/directions`, { method: "POST", body: JSON.stringify(change) }),
  projectManager: (projectId: string) =>
    jsonFetch<ProjectManagerStatus>(`/api/projects/${encodeURIComponent(projectId)}/manager`),
  changeProjectManager: (
    projectId: string,
    action:
      | {
          action: "configure";
          bot_id?: string;
          name?: string;
          role?: string;
          avatar?: string;
          mandate?: string;
          provider_id: string;
          model: string;
          effort?: string;
          cadence_minutes?: number;
          auto_adopt?: boolean;
          enabled?: boolean;
        }
      | {
          action: "create_bot";
          name: string;
          role?: string;
          avatar?: string;
          mandate?: string;
          provider_id: string;
          model: string;
          effort?: string;
          cadence_minutes?: number;
          auto_adopt?: boolean;
          enabled?: boolean;
        }
      | {
          action: "update_bot";
          bot_id: string;
          name?: string;
          role?: string;
          avatar?: string;
          mandate?: string;
          provider_id?: string;
          model?: string;
          effort?: string;
          cadence_minutes?: number;
          auto_adopt?: boolean;
          enabled?: boolean;
        }
      | { action: "delete_bot"; bot_id: string }
      | { action: "adopt_all"; bot_id?: string }
      | { action: "assign_thread"; bot_id: string; thread_id: string }
      | { action: "check_in"; bot_id?: string; note?: string }
      | { action: "pause"; bot_id?: string }
      | { action: "resume"; bot_id?: string }
      | { action: "remember"; bot_id: string; key: string; value: string }
  ) =>
    jsonFetch<ProjectManagerStatus>(`/api/projects/${encodeURIComponent(projectId)}/manager`, {
      method: "POST",
      body: JSON.stringify(action),
    }),
  allBots: (signal?: AbortSignal) => jsonFetch<AllBotsSnapshot>("/api/bots", { signal, cache: "no-store" }),
  botBrain: (botId: string, signal?: AbortSignal) =>
    jsonFetch<BotBrainSnapshot>(`/api/bots/${encodeURIComponent(botId)}/brain`, { signal, cache: "no-store" }),
  changeBotBrain: (
    botId: string,
    action:
      | { action: "save_file"; file: "soul" | "heartbeat" | "memory"; content: string }
      | {
          action: "save_settings";
          fallback_provider_id?: string;
          fallback_model?: string;
          auto_rollover_percent?: number;
          react_on_error?: boolean;
          react_on_review?: boolean;
        }
      | { action: "add_routine"; name: string; prompt: string; interval_minutes: number }
      | { action: "toggle_routine"; routine_id: string; enabled: boolean }
      | { action: "delete_routine"; routine_id: string }
      | { action: "add_reminder"; note: string; in_minutes: number }
      | { action: "cancel_reminder"; reminder_id: string }
      | { action: "handoff"; target_bot_id: string; message: string }
      | { action: "rollover_now" }
      | { action: "send_prompt"; prompt: string },
  ) =>
    jsonFetch<BotBrainSnapshot>(`/api/bots/${encodeURIComponent(botId)}/brain`, {
      method: "POST",
      body: JSON.stringify(action),
    }),
  swarmSnapshot: (projectId: string) =>
    jsonFetch<SwarmSnapshot>(`/api/projects/${encodeURIComponent(projectId)}/swarm`),
  /** Uses one of the tools agents have for the board. */
  swarmTool: (projectId: string, tool: "nb_swarm_announce" | "nb_swarm_note" | "nb_swarm_claim", args: Record<string, string>) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${encodeURIComponent(projectId)}/swarm/tools/${tool}`, {
      method: "POST",
      body: JSON.stringify({ args }),
    }),
  swarmFree: (projectId: string, claimId: string) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${encodeURIComponent(projectId)}/swarm/assign/${encodeURIComponent(claimId)}`, { method: "DELETE" }),
  swarmSetTask: (projectId: string, taskId: string, status: string) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${encodeURIComponent(projectId)}/swarm/subtasks/${encodeURIComponent(taskId)}`, {
      method: "PATCH",
      body: JSON.stringify({ status }),
    }),
  submitThreadInput: (
    threadId: string,
    body: { answer: string; request_id?: string; reply_id?: string },
  ) =>
    giveAnswer<{ ok: boolean; mode: "same_turn_input" | "reply_turn"; request_id?: string }>(
      `/api/threads/${encodeURIComponent(threadId)}/input`,
      body,
      // Without a question's id it is a next message. The website can be newer than the NB Code that takes it.
      Boolean(body.request_id) || !isHostedWebOrigin(),
    ),
  /** Puts a thread under another one, or on its own again. */
  leadThread: (threadId: string, leaderId: string | null) =>
    jsonFetch<{ thread: Thread }>(`/api/threads/${encodeURIComponent(threadId)}/leader`, { method: "PUT", body: JSON.stringify({ led_by: leaderId }) }),
  ackThread: (threadId: string, clearInput = false) =>
    jsonFetch<{ ok: boolean; thread_id: string; cleared: boolean }>(
      `/api/threads/${encodeURIComponent(threadId)}/ack${clearInput ? "?clear_input=1" : ""}`,
      { method: "POST" },
    ),
  voiceStatus: () =>
    jsonFetch<{
      ok: boolean;
      on_device: boolean;
      idle_ram_mb: number;
      stt_ready: boolean;
      stt_engine: string;
      stt_model: string;
      tts_ready: boolean;
      tts_engine: string;
      tts_model: string;
      ffmpeg_ready: boolean;
      stt_missing: string | null;
      tts_missing: string | null;
      riku_ready?: boolean;
      has_recognizer?: boolean;
    }>("/api/voice/status"),
  /** The Riku on this computer, and a newer one that could be downloaded. */
  voiceRiku: (signal?: AbortSignal) =>
    jsonFetch<{ ok: boolean; installed: number | null; other: boolean; offer: { version: number; bytes: number } | null; problem?: string }>(
      "/api/voice/riku",
      { signal },
    ),
  voiceRikuDownload: (signal?: AbortSignal) => jsonFetch<{ ok: boolean; installed: number }>("/api/voice/riku", { method: "POST", signal }),
  voiceTranscribe: (body: { audio_base64: string; mime_type?: string; language?: string }, signal?: AbortSignal) =>
    jsonFetch<{
      ok: boolean;
      text: string;
      engine: string;
      model: string;
      on_device: boolean;
      latency_ms: number;
    }>("/api/voice/transcribe", {
      method: "POST",
      body: JSON.stringify(body),
      signal,
    }),
  projectIconCandidates: (projectId: string) =>
    jsonFetch<{ project_id: string; candidates: Array<{ label: string; path: string }> }>(
      `/api/projects/${encodeURIComponent(projectId)}/icon/candidates`,
    ),
  setProjectIcon: (
    projectId: string,
    body: { data_url?: string; filename?: string; path?: string; clear?: boolean },
  ) =>
    jsonFetch<{ ok: boolean; project_id: string; icon_path: string | null }>(
      `/api/projects/${encodeURIComponent(projectId)}/icon`,
      { method: "POST", body: JSON.stringify(body) },
    ),
  speak: (text: string, signal: AbortSignal) =>
    jsonFetch<{ audio_base64: string; mime_type: string }>("/api/voice/speak", { method: "POST", body: JSON.stringify({ text }), signal }),
  searchWorkspaceFiles: (root: string, q: string, limit = 24, folders = false) =>
    jsonFetch<{
      ok: boolean;
      root: string;
      files: Array<{ name: string; rel_path: string; abs_path: string; dir: string }>;
      /** How many files match. `files` can be shorter. */
      total: number;
    }>(
      `/api/fs/search?root=${encodeURIComponent(root)}&q=${encodeURIComponent(q)}&limit=${limit}${folders ? "&folders=true" : ""}`,
    ),
  uploadAttachment: (body: { filename?: string; mime_type?: string; data_base64: string }) =>
    jsonFetch<{
      ok: boolean;
      path: string;
      filename: string;
      mime_type: string;
      size_bytes: number;
      is_image: boolean;
      preview_url: string;
    }>("/api/fs/attachments", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  attachPaths: (paths: string[]) =>
    jsonFetch<{
      ok: boolean;
      attachments: Array<{
        path: string;
        filename: string;
        mime_type: string;
        size_bytes: number;
        is_image: boolean;
        is_pdf?: boolean;
        is_dir?: boolean;
        preview_url: string;
      }>;
    }>("/api/fs/attach-paths", {
      method: "POST",
      body: JSON.stringify({ paths }),
    }),
  updateProject: (
    id: string,
    body: {
      default_provider: string;
      default_model: string;
      default_effort: string;
      autonomy_policy: AutonomyPolicy;
      sandbox_mode?: SandboxMode;
    },
  ) => jsonFetch<{ ok: boolean }>(`/api/projects/${id}`, { method: "PATCH", body: JSON.stringify(body) }),
  saveSandboxPorts: (id: string, ports: number[]) =>
    jsonFetch<{ ports: number[] }>(`/api/projects/${id}/sandbox-ports`, { method: "PUT", body: JSON.stringify(ports) }),
  applySandboxAll: (mode: SandboxMode) =>
    jsonFetch<{ ok: boolean; mode: SandboxMode; updated: number }>("/api/projects/apply-sandbox", {
      method: "POST",
      body: JSON.stringify({ mode }),
    }),
  setup: () => jsonFetch<ComputerSetup>("/api/setup"),
  saveProvider: (body: Omit<ProviderInstanceConfig, "enabled"> & { base_url: string }) =>
    jsonFetch<unknown>("/api/settings/providers", { method: "POST", body: JSON.stringify(body) }),
  importPreview: () => jsonFetch<ImportPreview>("/api/import/preview"),
  importRun: (body: FullImportRequest) =>
    jsonFetch<{ report: FullImportReport }>("/api/import/run", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  mcpList: () =>
    jsonFetch<{
      servers: McpServerConfig[];
      connectors: McpConnectorCard[];
      total: number;
      enabled: number;
    }>("/api/mcps"),
  mcpSync: () =>
    jsonFetch<{
      servers: McpServerConfig[];
      connectors: McpConnectorCard[];
      total: number;
      enabled: number;
    }>("/api/mcps/sync", {
      method: "POST",
    }),
  mcpSave: (body: {
    name: string;
    transport: "stdio" | "http";
    command?: string;
    args?: string[];
    url?: string;
    enabled?: boolean;
    bearer_token?: string;
    env?: Record<string, string>;
  }) =>
    jsonFetch<{ server: McpServerConfig; connectors: McpConnectorCard[] }>("/api/mcps", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  mcpDelete: (name: string) =>
    jsonFetch<{ ok: boolean; connectors: McpConnectorCard[] }>(
      `/api/mcps/${encodeURIComponent(name)}`,
      { method: "DELETE" },
    ),
  mcpAuth: (
    name: string,
    body: {
      bearer_token?: string;
      clear?: boolean;
      open_browser?: boolean;
      dry_run?: boolean;
      use_official_stdio?: boolean;
    },
  ) =>
    jsonFetch<{
      ok: boolean;
      mode?: string;
      opened_external?: boolean;
      authorization_url?: string | null;
      key_portal_url?: string | null;
      url?: string;
      message?: string;
      probe?: McpProbeResult;
      connectors?: McpConnectorCard[];
    }>(
      `/api/mcps/${encodeURIComponent(name)}/auth`,
      { method: "POST", body: JSON.stringify(body) },
    ),
  mcpToggle: (name: string, enabled: boolean) =>
    jsonFetch<{ server: McpServerConfig }>(`/api/mcps/${encodeURIComponent(name)}/toggle`, {
      method: "POST",
      body: JSON.stringify({ enabled }),
    }),
  mcpProbe: (name: string) =>
    jsonFetch<McpProbeResult>(`/api/mcps/${encodeURIComponent(name)}/probe`, {
      method: "POST",
    }),
  activityLive: () => jsonFetch<LiveActivityPayload>("/api/activity/live"),
  setOnboardingCompleted: (completed: boolean) =>
    jsonFetch<{ ok: boolean; onboarding_completed: boolean }>("/api/settings/onboarding", {
      method: "POST",
      body: JSON.stringify({ completed }),
    }),
  saveModelGovernance: (gov: ModelGovernanceConfig) =>
    jsonFetch<{
      ok: boolean;
      model_governance: ModelGovernanceConfig;
      orchestrator_preview?: RouteRecommendation | null;
    }>("/api/settings/model-governance", {
      method: "PUT",
      body: JSON.stringify(gov),
    }),
  resolveOrchestrator: () =>
    jsonFetch<{ ok: boolean; resolved: RouteRecommendation | null; error?: string }>(
      "/api/orchestrator/resolve",
    ),
  updatesStatus: (force = false) =>
    jsonFetch<UpdatesSummaryPayload>(`/api/updates/status${force ? "?force=true" : ""}`),
  saveUpdatePreferences: (prefs: UpdatePreferences) =>
    jsonFetch<{ ok: boolean; preferences: UpdatePreferences; summary: UpdatesSummaryPayload }>(
      "/api/updates/preferences",
      { method: "PUT", body: JSON.stringify(prefs) },
    ),
  ackWhatsNew: (version?: string) =>
    jsonFetch<{ ok: boolean; preferences: UpdatePreferences; summary: UpdatesSummaryPayload }>(
      "/api/updates/whats-new/ack",
      { method: "POST", body: JSON.stringify({ version: version ?? null }) },
    ),
  dismissUpdateNotice: (version: string) =>
    jsonFetch<{ ok: boolean; preferences: UpdatePreferences; summary: UpdatesSummaryPayload }>(
      "/api/updates/notice/dismiss",
      { method: "POST", body: JSON.stringify({ version }) },
    ),
  runCliUpdate: (id: string) =>
    jsonFetch<{ ok: boolean; execution?: CliUpdateExecution; summary?: UpdatesSummaryPayload; error?: string }>(
      `/api/updates/cli/${encodeURIComponent(id)}/update`,
      { method: "POST" },
    ),
  runAllCliUpdates: () =>
    jsonFetch<{ ok: boolean; executions: CliUpdateExecution[]; summary: UpdatesSummaryPayload }>(
      "/api/updates/cli/update-all",
      { method: "POST" },
    ),
  applyModelOffers: (models: Array<{ provider_id: string; model_id: string }>) =>
    jsonFetch<{ ok: boolean; added: number; summary: UpdatesSummaryPayload }>(
      "/api/updates/models/apply",
      { method: "POST", body: JSON.stringify({ models }) },
    ),
  installAppUpdate: () =>
    jsonFetch<AppInstallResult>("/api/updates/app/install", { method: "POST" }),
  browserProfiles: () =>
    jsonFetch<{
      profiles: BrowserProfileInfo[];
      active_profile_id: string;
      chrome_profiles?: import("./types").SystemChromeProfileHint[];
    }>("/api/browser/profiles"),
  browserSetProfile: (profile_id: string) =>
    jsonFetch<{ ok: boolean; active_profile_id: string }>("/api/browser/profile", {
      method: "POST",
      body: JSON.stringify({ profile_id }),
    }),
  browserCreateProfile: (body: { name: string; color?: string }) =>
    jsonFetch<{ profile: BrowserProfileInfo }>("/api/browser/profiles", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  browserDeleteProfile: (id: string) =>
    jsonFetch<{ ok: boolean }>(`/api/browser/profiles/${encodeURIComponent(id)}`, {
      method: "DELETE",
    }),
  browserProfileCookies: (id: string) =>
    jsonFetch<{ profile_id: string; domains: ProfileCookieDomainSummary[] }>(
      `/api/browser/profiles/${encodeURIComponent(id)}/cookies`,
    ),
  browserClearProfileCookies: (id: string) =>
    jsonFetch<{ ok: boolean; cleared: number }>(
      `/api/browser/profiles/${encodeURIComponent(id)}/cookies`,
      { method: "DELETE" },
    ),
  /** Opens a separate page with this profile's sign-ins. */
  browserWindow: (profileId: string, url: string) =>
    jsonFetch<{ session_id: string; mode: string }>(`/api/browser/profiles/${encodeURIComponent(profileId)}/window`, { method: "POST", body: JSON.stringify({ url }) }),
  /** Closes that window. The pages without one are then signed in too. */
  browserWindowDone: (sessionId: string) =>
    jsonFetch<{ ok: boolean }>(`/api/browser/sessions/${encodeURIComponent(sessionId)}/window-done`, { method: "POST" }),
  /** With `describe`, an agent that hasn't said what this model of its can do is asked first. */
  providerModels: (providerId: string, describe?: string) =>
    jsonFetch<{ provider_id: string; live: boolean; models: DiscoveredModel[]; error?: string | null }>(
      `/api/providers/${encodeURIComponent(providerId)}/models${describe ? `?describe=${encodeURIComponent(describe)}` : ""}`,
    ),
  projectState: (id: string, signal?: AbortSignal) =>
    jsonFetch<ProjectStatePayload>(
      `/api/projects/${encodeURIComponent(id)}/state`,
      signal ? { signal } : undefined,
    ),
  sweep: (id: string) => jsonFetch<unknown>(`/api/projects/${id}/sweep`, { method: "POST" }),
  rolloverEpoch: (id: string, summary_card?: string) =>
    jsonFetch<unknown>(`/api/projects/${id}/epoch/rollover`, {
      method: "POST",
      body: JSON.stringify({ summary_card }),
    }),
  saveObsidianCard: (id: string, markdown: string) =>
    jsonFetch<unknown>(`/api/projects/${id}/obsidian-card`, {
      method: "PUT",
      body: JSON.stringify({ markdown }),
    }),
  getBoard: (projectId: string) =>
    jsonFetch<{ board: MasterBoard | null; queued_thoughts: QueuedThought[] }>(
      `/api/projects/${projectId}/board`,
    ),
  saveBoard: (
    projectId: string,
    body: { focus: string; thoughts: string[]; next_up: string[]; learned: string[] },
  ) =>
    jsonFetch<{ board: MasterBoard }>(`/api/projects/${projectId}/board`, {
      method: "PUT",
      body: JSON.stringify(body),
    }),
  /** Without a `thought` it had arrived before. */
  enqueueThought: (projectId: string, threadId: string, content: string, once?: Once) =>
    jsonFetch<{ thought?: QueuedThought }>(`/api/projects/${encodeURIComponent(projectId)}/thoughts${named(once)}`, {
      signal: once?.signal,
      method: "POST",
      body: JSON.stringify({ thread_id: threadId, content }),
    }),
  /** `removed` is false when the message was sent, or taken out elsewhere, before. */
  deleteThought: (thoughtId: string) =>
    jsonFetch<{ ok: boolean; removed: boolean }>(`/api/thoughts/${encodeURIComponent(thoughtId)}`, { method: "DELETE" }),
  recall: (id: string, query: string) =>
    jsonFetch<{
      query: string;
      reranked: boolean;
      backend: string;
      hits: Array<{ source: string; path_or_id: string; snippet: string; score: number }>;
    }>(`/api/projects/${id}/recall`, { method: "POST", body: JSON.stringify({ query, limit: 8 }) }),
  repowise: (id: string, query: string) =>
    jsonFetch<{ query: string; output: string }>(`/api/projects/${id}/repowise`, {
      method: "POST",
      body: JSON.stringify({ query }),
    }),
  repowiseReindex: (id: string) =>
    jsonFetch<{ ok: boolean; output?: string; error?: string }>(`/api/projects/${id}/repowise/reindex`, {
      method: "POST",
    }),
  forkThread: (threadId: string, body: { up_to_item_id?: string; title?: string } = {}) =>
    jsonFetch<{ ok: boolean; thread: Thread; cloned_items: number }>(`/api/threads/${threadId}/fork`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  spawnLane: (
    projectId: string,
    body: {
      role: AgentRole;
      title: string;
      prompt: string;
      parent_thread_id?: string | null;
      provider_id?: string;
      model?: string;
      effort?: string;
      finding_id?: string;
      gates?: AcceptanceGate[];
    },
  ) =>
    jsonFetch<{ lane: SubagentLane }>(`/api/projects/${projectId}/lanes`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  laneTimeline: (projectId: string, laneId: string, signal?: AbortSignal) =>
    jsonFetch<LaneDetailPayload>(`/api/projects/${projectId}/lanes/${laneId}/timeline`, { signal }),
  sendLaneMessage: (
    projectId: string,
    laneId: string,
    body: { content: string; provider_id?: string; model?: string; effort?: string },
  ) =>
    jsonFetch<{ lane: SubagentLane }>(`/api/projects/${projectId}/lanes/${laneId}/message`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  cancelLane: (projectId: string, laneId: string) =>
    jsonFetch<{ ok: boolean; lane?: SubagentLane }>(
      `/api/projects/${projectId}/lanes/${laneId}/cancel`,
      { method: "POST" },
    ),
  retryLane: (projectId: string, laneId: string, escalate = false) =>
    jsonFetch<{ lane: SubagentLane }>(`/api/projects/${projectId}/lanes/${laneId}/retry`, {
      method: "POST",
      body: JSON.stringify({ escalate }),
    }),
  mergeLane: (projectId: string, laneId: string) =>
    jsonFetch<{ ok: boolean; merged: boolean; branch?: string; message?: string }>(
      `/api/projects/${projectId}/lanes/${laneId}/merge`,
      { method: "POST" },
    ),
  discardLane: (projectId: string, laneId: string) =>
    jsonFetch<{ ok: boolean; discarded: boolean; message?: string }>(
      `/api/projects/${projectId}/lanes/${laneId}/discard`,
      { method: "POST" },
    ),
  openPath: (path: string, reveal = false, app?: string) =>
    jsonFetch<{ ok: boolean; path: string; revealed: boolean }>("/api/fs/open", {
      method: "POST",
      body: JSON.stringify({ path, reveal, app }),
    }),
  /** Puts the file itself on the clipboard. */
  copyFile: (path: string) => jsonFetch<{ ok: boolean }>("/api/fs/copy", { method: "POST", body: JSON.stringify({ path }) }),
  listDir: (path: string, files = false) =>
    jsonFetch<FsListPayload>(`/api/fs/list?path=${encodeURIComponent(path)}&files=${files}`),
  fleetHarnessStatus: () => jsonFetch<FleetHarnessStatus>("/api/fleet-harness/status"),
  fleetControlPlane: () => jsonFetch<FleetControlPlaneSnapshot>("/api/fleet-harness/control-plane"),
  browserSessions: () =>
    jsonFetch<{ available: boolean; binary?: string | null; sessions: BrowserSessionSummary[] }>(
      "/api/browser/sessions",
    ),
  browserCreate: (body: { label?: string; url?: string; profile_id?: string; width?: number; height?: number; mobile?: boolean; beside?: string }, thread?: string | null) =>
    jsonFetch<{ observation: BrowserObservation }>(thread ? `/api/browser/sessions?thread=${encodeURIComponent(thread)}` : "/api/browser/sessions", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  browserClose: (sessionId: string) =>
    jsonFetch<{ ok: boolean }>(`/api/browser/sessions/${encodeURIComponent(sessionId)}`, {
      method: "DELETE",
    }),
  /** The pages someone may mean who types this. For nothing typed, those of the sites they use most. */
  browserPlaces: (account: string, find: string) => jsonFetch<{ places: Place[] }>(`/api/browser/places?${new URLSearchParams({ account, find })}`),
  /** The newest first. `before` gives the next part. */
  browserHistory: (account: string, find: string, before?: number) =>
    jsonFetch<{ places: Place[] }>(`/api/browser/places/history?${new URLSearchParams({ account, find, ...(before && { before: String(before) }) })}`),
  /** One page, or all without `url`. */
  browserForget: (account: string, url?: string) => jsonFetch<{ ok: boolean }>(`/api/browser/places/history?${new URLSearchParams({ account, ...(url && { url }) })}`, { method: "DELETE" }),
  browserBookmarks: () => jsonFetch<{ bookmarks: Bookmark[] }>("/api/browser/places/bookmarks"),
  browserKeep: (bookmark: Bookmark) => jsonFetch<{ new: number }>("/api/browser/places/bookmarks", { method: "POST", body: JSON.stringify(bookmark) }),
  browserUnkeep: (url: string) => jsonFetch<{ ok: boolean }>(`/api/browser/places/bookmarks?of=${encodeURIComponent(url)}`, { method: "DELETE" }),
  /** Takes over what another browser has: a profile of Chrome on NB Code's computer, or what was in a file. */
  browserImport: (from: { chrome: { folder: string; account: string } } | { bookmarks: Bookmark[] }) =>
    jsonFetch<{ bookmarks: number; pages: number }>("/api/browser/places/import", { method: "POST", body: JSON.stringify(from) }),
  /** A picture of something on a page, and where in the project it was written. */
  browserCloser: (sessionId: string, body: { spot: Spot; project_id: string; thread_id: string | null }) =>
    jsonFetch<Origin & { picture: string; shown: Area }>(`/api/browser/sessions/${encodeURIComponent(sessionId)}/closer`, { method: "POST", body: JSON.stringify(body) }),
  browserState: (sessionId: string) =>
    jsonFetch<{ observation: BrowserObservation }>(
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/state`,
    ),
  browserEvaluate: (sessionId: string, script: string) =>
    jsonFetch<{ result: { ok: boolean; type?: string; value?: unknown; error?: string } }>(
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/evaluate`,
      { method: "POST", body: JSON.stringify({ script }) },
    ),
  /** The errors of a page, with the lines of the project they come from. */
  browserProblems: (sessionId: string, body: { project_id: string; thread_id: string | null }) =>
    jsonFetch<{ problems: string[] }>(`/api/browser/sessions/${encodeURIComponent(sessionId)}/problems`, { method: "POST", body: JSON.stringify(body) }),
  /** Brings a file from this device to the computer of the browser, for a page that asked for one. */
  browserFile: (sessionId: string, file: File) =>
    jsonFetch<{ path: string }>(`/api/browser/sessions/${encodeURIComponent(sessionId)}/files?name=${encodeURIComponent(file.name)}`, { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: file }),
  browserAct: (
    sessionId: string,
    body: Partial<PageLook> & {
      action: string;
      url?: string;
      index?: number;
      tab?: string;
      text?: string;
      key?: string;
      x?: number;
      y?: number;
      dy?: number;
      expression?: string;
      script?: string;
      clear_first?: boolean;
      submit?: boolean;
      expected_state_id?: string;
      accept_dialog?: boolean;
    },
  ) =>
    jsonFetch<{ observation: BrowserObservation }>(
      `/api/browser/sessions/${encodeURIComponent(sessionId)}/act`,
      { method: "POST", body: JSON.stringify(body) },
    ),
  /** With a saved sign-in, with a password typed now, or after signing in on the page itself (`done`). */
  browserSignIn: (sessionId: string, body: { url?: string; sign_in_id?: string; account?: string; password?: string; code?: string; save?: boolean; hands_free?: boolean; done?: boolean }) =>
    jsonFetch<{ observation: BrowserObservation }>(`/api/browser/sessions/${encodeURIComponent(sessionId)}/sign-in`, { method: "POST", body: JSON.stringify(body) }),
  /** Says yes or no to what a page asks its owner for. */
  browserAnswer: (askId: string, yes: boolean, always = false) =>
    jsonFetch<{ ok: boolean }>(`/api/browser/asks/${encodeURIComponent(askId)}`, { method: "POST", body: JSON.stringify({ yes, always }) }),
  /** `can_save` is false on a computer that can neither ask for a fingerprint nor keep a local secret store. */
  signIns: () => jsonFetch<{ sign_ins: SavedSignIn[]; reconnect?: SavedSignIn[]; by_fingerprint: boolean; can_save: boolean; site_keychain?: boolean }>("/api/sign-ins"),
  connectAutoFill: (site: string, account: string, password: string) =>
    jsonFetch<{ sign_in: SavedSignIn }>("/api/sign-ins/autofill", { method: "POST", body: JSON.stringify({ site, account, password }) }),
  keychainAccounts: (site: string) =>
    jsonFetch<{ site: string; accounts: string[] }>("/api/sign-ins/keychain/accounts", { method: "POST", body: JSON.stringify({ site }) }),
  connectKeychain: (site: string, account: string) =>
    jsonFetch<{ sign_in: SavedSignIn }>("/api/sign-ins/keychain/connect", { method: "POST", body: JSON.stringify({ site, account }) }),
  signInSave: (body: { site: string; account: string; password: string; code_key?: string; hands_free?: boolean }) =>
    jsonFetch<{ sign_in: SavedSignIn }>("/api/sign-ins", { method: "POST", body: JSON.stringify(body) }),
  signInSetHandsFree: (id: string, hands_free: boolean) =>
    jsonFetch<{ sign_in: SavedSignIn }>(`/api/sign-ins/${encodeURIComponent(id)}`, { method: "PATCH", body: JSON.stringify({ hands_free }) }),
  /** Takes the list of passwords that a browser or a password app exported. */
  signInsImport: (table: string) =>
    jsonFetch<{ saved: number; skipped: number }>("/api/sign-ins/import", { method: "POST", headers: { "Content-Type": "text/csv" }, body: table }),
  signInRemove: (id: string) => jsonFetch<{ ok: boolean }>(`/api/sign-ins/${encodeURIComponent(id)}`, { method: "DELETE" }),
  olderPasswords: () => jsonFetch<{ older: OlderPassword[] }>("/api/sign-ins/older"),
  olderPasswordMove: (one: OlderPassword) => jsonFetch<{ sign_in: SavedSignIn }>("/api/sign-ins/older", { method: "POST", body: JSON.stringify(one) }),
  olderPasswordRemove: (one: OlderPassword) => jsonFetch<{ ok: boolean }>("/api/sign-ins/older", { method: "DELETE", body: JSON.stringify(one) }),
  secretsList: (prefix?: string) =>
    jsonFetch<{ entries: KeychainEntrySummary[]; store: string }>(
      prefix ? `/api/secrets?prefix=${encodeURIComponent(prefix)}` : "/api/secrets",
    ),
  secretStore: (body: {
    service: string;
    account?: string;
    secret: string;
    label?: string;
    env_var?: string;
    reason?: string;
    portal_url?: string;
  }) =>
    jsonFetch<KeychainVerifyResult>("/api/secrets", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  secretVerify: (service: string, account?: string) =>
    jsonFetch<KeychainVerifyResult>("/api/secrets/verify", {
      method: "POST",
      body: JSON.stringify({ service, account: account || "default" }),
    }),
  secretDelete: (service: string, account?: string) =>
    jsonFetch<{ ok: boolean }>(
      `/api/secrets?service=${encodeURIComponent(service)}&account=${encodeURIComponent(account || "default")}`,
      { method: "DELETE" },
    ),
  secretPromptsList: () =>
    jsonFetch<{ prompts: SecretPromptRequest[] }>("/api/secrets/prompts"),
  submitSecretPrompt: (id: string, values: Record<string, string>) =>
    jsonFetch<{ ok: boolean; status: string; verified_bytes: number; usage_hint?: string }>(
      `/api/secrets/prompts/${encodeURIComponent(id)}/submit`,
      { method: "POST", body: JSON.stringify({ values }) },
    ),
  cancelSecretPrompt: (id: string, reason?: string) =>
    jsonFetch<{ ok: boolean }>(
      `/api/secrets/prompts/${encodeURIComponent(id)}/cancel`,
      { method: "POST", body: JSON.stringify({ reason }) },
    ),
  computerTargets: (probe = false) =>
    jsonFetch<{ available: boolean; targets: ClusterTarget[] }>(
      probe ? "/api/computer/targets?probe=1" : "/api/computer/targets",
    ),
  computerPermissions: () => jsonFetch<MacPermissionsStatus>("/api/computer/permissions"),
  computerOpenSettings: (pane: "accessibility" | "screen_recording") =>
    jsonFetch<{ ok: boolean; message: string }>("/api/computer/permissions/open-settings", {
      method: "POST",
      body: JSON.stringify({ pane }),
    }),
  /** Puts NB Code Screen on a Windows PC or updates it there, or takes it off again. */
  computerScreen: (host: string, method: "POST" | "DELETE") =>
    jsonFetch<{ ok: boolean }>("/api/computer/screen", { method, body: JSON.stringify({ host }) }),
  computerWindows: (host = "mac") =>
    jsonFetch<{ available: boolean; host: string; windows: DesktopWindow[] }>(
      `/api/computer/windows?host=${encodeURIComponent(host)}`,
    ),
  computerObserve: (body: {
    host?: string;
    app: string;
    window_id?: string;
    pid?: number;
    window_title?: string;
    with_screenshot?: boolean;
  }) =>
    jsonFetch<{ observation: ComputerObservation }>("/api/computer/observe", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  computerAct: (body: {
    state_id: string;
    action: string;
    label?: string;
    value?: string;
    x?: number;
    y?: number;
    x2?: number;
    y2?: number;
    app?: string;
    host?: string;
    window_id?: string;
    text?: string;
    key?: string;
    dy?: number;
  }) =>
    jsonFetch<{ ok: boolean; result: string }>("/api/computer/act", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  runFleetWorkflow: (body: {
    workflow: string;
    project_id?: string;
    task?: string;
    dry_run?: boolean;
  }) =>
    jsonFetch<{
      ok: boolean;
      exit_code?: number;
      workflow: string;
      dry_run: boolean;
      stdout: string;
      stderr: string;
    }>("/api/fleet-harness/workflow", { method: "POST", body: JSON.stringify(body) }),
  dismissFinding: (findingId: string) =>
    jsonFetch<{ ok: boolean }>(`/api/findings/${findingId}/dismiss`, { method: "POST" }),
  decideApproval: (approvalId: string, approved: boolean) =>
    giveAnswer<unknown>(`/api/approvals/${approvalId}/decide`, { approved }),
  syncDrive: () => jsonFetch<DriveSyncStatus>("/api/training/sync", { method: "POST" }),
  devServers: (projectId: string, worktree?: string | null) =>
    jsonFetch<{ servers: DevServer[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/dev-servers${worktree ? `?worktree=${encodeURIComponent(worktree)}` : ""}`,
    ),
  stopDevServer: (projectId: string, pid: number) =>
    jsonFetch<unknown>(`/api/projects/${encodeURIComponent(projectId)}/dev-servers/${pid}/stop`, { method: "POST" }),
  terminals: (projectId: string) =>
    jsonFetch<{ terminals: { id: string; cwd: string; running: string | null; run: ActionRun | null }[] }>(
      `/api/projects/${projectId}/terminals`,
    ),
  closeTerminal: (projectId: string, id: string) =>
    jsonFetch<{ ok: boolean }>(`/api/projects/${projectId}/terminals/${encodeURIComponent(id)}`, {
      method: "DELETE",
    }),
  gitStage: (projectId: string, paths: string[] = [], threadId?: string) =>
    jsonFetch<{ ok: boolean; diff: ChangeList }>(`/api/projects/${projectId}/git/stage`, {
      method: "POST",
      body: JSON.stringify({ paths, thread_id: threadId }),
    }),
  gitUnstage: (projectId: string, paths: string[] = [], threadId?: string) =>
    jsonFetch<{ ok: boolean; diff: ChangeList }>(`/api/projects/${projectId}/git/unstage`, {
      method: "POST",
      body: JSON.stringify({ paths, thread_id: threadId }),
    }),
  gitDiscard: (projectId: string, paths: string[], threadId?: string) =>
    jsonFetch<{ snapshot: string; diff: ChangeList }>(`/api/projects/${projectId}/git/discard`, {
      method: "POST",
      body: JSON.stringify({ paths, thread_id: threadId }),
    }),
  gitUndoDiscard: (projectId: string, snapshot: string, paths: string[], threadId?: string) =>
    jsonFetch<{ diff: ChangeList }>(`/api/projects/${projectId}/git/undo-discard`, {
      method: "POST",
      body: JSON.stringify({ snapshot, paths, thread_id: threadId }),
    }),
  stageHunk: (projectId: string, part: { path: string; patch: string; unstage: boolean }, threadId?: string) =>
    jsonFetch<{ diff: ChangeList }>(`/api/projects/${projectId}/git/stage-hunk`, {
      method: "POST",
      body: JSON.stringify({ thread_id: threadId, ...part }),
    }),
  /** Takes a part out of the file and puts it on the list of undone parts. */
  revertHunk: (projectId: string, part: { path: string; patch: string; staged: boolean }, threadId?: string) =>
    jsonFetch<{ diff: ChangeList; undone: UndonePart[] }>(`/api/projects/${projectId}/git/revert-hunk`, {
      method: "POST",
      body: JSON.stringify({ thread_id: threadId, ...part }),
    }),
  undoneHunks: (projectId: string, threadId?: string) =>
    jsonFetch<{ undone: UndonePart[] }>(`/api/projects/${projectId}/git/undone-hunks${threadId ? `?thread_id=${encodeURIComponent(threadId)}` : ""}`),
  /** Puts an undone part back. `staged` says whether it is staged again. */
  restoreHunk: (projectId: string, id: string, threadId?: string) =>
    jsonFetch<{ diff: ChangeList; undone: UndonePart[]; staged: boolean }>(`/api/projects/${projectId}/git/restore-hunk`, {
      method: "POST",
      body: JSON.stringify({ thread_id: threadId, id }),
    }),
  pullRequestDraft: (projectId: string, base: string, review: boolean, threadId?: string) =>
    jsonFetch<PullRequestDraft>(`/api/projects/${projectId}/git/pr-draft`, {
      method: "POST",
      body: JSON.stringify({ base, include_critic: review, thread_id: threadId }),
    }),
  createPullRequest: (
    projectId: string,
    request: { title: string; body: string; base: string; draft: boolean },
    threadId?: string,
  ) =>
    jsonFetch<PullRequestResult>(`/api/projects/${projectId}/git/pr`, {
      method: "POST",
      body: JSON.stringify({ ...request, thread_id: threadId }),
    }),
  gitCommit: (projectId: string, message: string, threadId?: string) =>
    jsonFetch<{ ok: boolean; sha: string; diff: ChangeList }>(`/api/projects/${projectId}/git/commit`, {
      method: "POST",
      body: JSON.stringify({ message, thread_id: threadId }),
    }),
  gitBranches: (projectId: string, threadId?: string) =>
    jsonFetch<GitBranchesPayload>(
      `/api/projects/${projectId}/git/branches${threadId ? `?thread_id=${encodeURIComponent(threadId)}` : ""}`,
    ),
  gitAllowPrograms: (projectId: string, threadId?: string, digest?: string, settings?: string | null) =>
    jsonFetch<{ diff: ChangeList }>(`/api/projects/${projectId}/git/allow-programs`, {
      method: "POST",
      body: JSON.stringify({ thread_id: threadId, digest, settings }),
    }),
  gitAllowAddress: (projectId: string, way: string, threadId?: string) =>
    jsonFetch<{ diff: ChangeList }>(`/api/projects/${projectId}/git/allow-programs`, {
      method: "POST",
      body: JSON.stringify({ thread_id: threadId, way }),
    }),
  gitCheckout: (projectId: string, branch: string, create = false, threadId?: string) =>
    jsonFetch<{
      ok: boolean;
      branch: string;
      branches?: { current: string; branches: string[] } | null;
      diff: ChangeList;
    }>(`/api/projects/${projectId}/git/checkout`, {
      method: "POST",
      body: JSON.stringify({ branch, create, thread_id: threadId }),
    }),
  skillsCatalog: (cwd?: string, q?: string) => {
    const params = new URLSearchParams();
    if (cwd) params.set("cwd", cwd);
    if (q) params.set("q", q);
    const qs = params.toString();
    return jsonFetch<{
      ok: boolean;
      totalSkills?: number;
      commands: Array<{
        name: string;
        description: string;
        hint?: string;
        category?: string;
        readOnly?: boolean;
      }>;
      skills: Array<{
        name: string;
        description: string;
        source?: string;
        scope?: string;
        path?: string;
        filePath?: string;
        baseDir?: string;
        hint?: string;
        disableModelInvocation?: boolean;
      }>;
    }>(`/api/skills${qs ? `?${qs}` : ""}`);
  },
  boatStatus: () => jsonFetch<BoatStatusPayload>("/api/boat/status"),
  boatStop: (task: string) =>
    jsonFetch<unknown>("/api/boat/stop", { method: "POST", body: JSON.stringify({ task }) }),

  projectTeamState: (projectId: string) =>
    jsonFetch<TeamProjectState>(`/api/projects/${encodeURIComponent(projectId)}/team`),
  createTeamLease: (
    projectId: string,
    body: { file_paths: string[]; symbols?: string[]; intent: string; ttl_secs?: number },
  ) =>
    jsonFetch<TeamIntentLease>(`/api/projects/${encodeURIComponent(projectId)}/team/lease`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  releaseTeamLease: (leaseId: string) =>
    jsonFetch<{ ok: boolean }>(`/api/team/leases/${encodeURIComponent(leaseId)}`, {
      method: "DELETE",
    }),
  postTeamHandoff: (
    projectId: string,
    body: {
      kind?: "handoff" | "note" | "turn_receipt";
      summary: string;
      target_member?: string;
      files_changed?: string[];
      commit_sha?: string;
    },
  ) =>
    jsonFetch<TeamEvent>(`/api/projects/${encodeURIComponent(projectId)}/team/handoff`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  ackTeamEvent: (eventId: string) =>
    jsonFetch<{ ok: boolean }>(`/api/team/events/${encodeURIComponent(eventId)}/ack`, {
      method: "POST",
    }),
  syncTeamMesh: (peerUrl?: string) =>
    jsonFetch<TeamSyncResult>("/api/team/sync", {
      method: "POST",
      body: JSON.stringify(peerUrl ? { peer_url: peerUrl } : {}),
    }),
  listMemories: (projectId: string, q: string, includeForgotten: boolean) =>
    jsonFetch<{ memories: MemoryItem[]; counts: MemoryCounts; threads: Record<string, string> }>(
      `/api/memories?${new URLSearchParams({ project_id: projectId, q, include_forgotten: String(includeForgotten) })}`,
    ),
  saveMemory: (body: Pick<MemoryItem, "scope" | "project_id" | "kind" | "title" | "content" | "globs" | "pinned">) =>
    jsonFetch<SavedMemory>("/api/memories", { method: "POST", body: JSON.stringify(body) }),
  /** An empty `globs` takes the patterns away. */
  updateMemory: (id: string, body: Partial<Pick<MemoryItem, "title" | "content" | "kind" | "globs" | "pinned" | "status">>) =>
    jsonFetch<SavedMemory>(`/api/memories/${encodeURIComponent(id)}`, { method: "PATCH", body: JSON.stringify(body) }),
  forgetMemory: (id: string) => jsonFetch<{ ok: boolean }>(`/api/memories/${encodeURIComponent(id)}/forget`, { method: "POST" }),
  deleteMemory: (id: string) => jsonFetch<{ ok: boolean }>(`/api/memories/${encodeURIComponent(id)}`, { method: "DELETE" }),
  listProjectRules: (projectId: string) =>
    jsonFetch<{ rules: DiscoveredRule[]; sources: Record<RuleSource, number>; left_out: number }>(`/api/projects/${encodeURIComponent(projectId)}/rules`),
  saveNbRule: (
    projectId: string,
    body: { new: boolean; filename: string; description: string; always_apply: boolean; globs: string; body: string },
  ) =>
    jsonFetch<{ rule: DiscoveredRule }>(`/api/projects/${encodeURIComponent(projectId)}/rules/nb`, {
      method: "PUT",
      body: JSON.stringify(body),
    }),
  testProjectRules: (projectId: string, path: string) =>
    jsonFetch<{ matches: RuleMatch[]; path: string }>(`/api/projects/${encodeURIComponent(projectId)}/rules/test`, {
      method: "POST",
      body: JSON.stringify({ path }),
    }),
  connectorCatalog: () => jsonFetch<{ servers: CatalogServer[]; skills: SkillRepo[] }>("/api/mcps/catalog"),
  addFromCatalog: (id: string, env: Record<string, string>) =>
    jsonFetch<{ name: string; connectors: McpConnectorCard[] }>(`/api/mcps/catalog/${encodeURIComponent(id)}/install`, {
      method: "POST",
      body: JSON.stringify({ env }),
    }),
  /** The ids of the connectors a project leaves out. */
  leftOutConnectors: (projectId: string) => jsonFetch<{ left_out: string[] }>(`/api/projects/${encodeURIComponent(projectId)}/connectors`),
  useConnectorInProject: (projectId: string, name: string, on: boolean) =>
    jsonFetch<{ left_out: string[] }>(`/api/projects/${encodeURIComponent(projectId)}/connectors`, {
      method: "PATCH",
      body: JSON.stringify({ name, on }),
    }),
  editorChoice: () => jsonFetch<EditorChoice>("/api/editor"),
  chooseEditor: (editor: string) => jsonFetch<EditorChoice>("/api/editor", { method: "PUT", body: JSON.stringify({ editor }) }),
  /** `from_repository`: the path starts at the top of the repository, as in a list of changes. */
  openInEditor: (file: { project_id: string; thread_id?: string | null; path: string; from_repository?: boolean; line?: number }) =>
    jsonFetch<{ opened_in: string }>("/api/editor/open", { method: "POST", body: JSON.stringify(file) }),
};
