import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { api, errorText, jsonFetch } from "../api";
import { formatDriverLabel, formatModelLabel, formatProviderName } from "../modelLabels";
import type {
  ModelGovernanceConfig,
  DiscoveredModel,
  RouteRecommendation,
  FullImportReport,
  ImportPreview,
  KeychainEntrySummary,
  KeychainVerifyResult,
  McpProbeResult,
  SandboxMode,
  ThemeId,
  UpdatesSummaryPayload,
  WorkspaceProfile,
} from "../types";
import { keysHere } from "../shortcuts";
import { COMMANDS } from "../keyboard/keys";
import { AppearanceSettings } from "../appearance/AppearanceSettings";
import { useLook } from "../appearance/look";
import { OwnThemes } from "../appearance/OwnThemes";
import { ShortcutsSection } from "../keyboard/ShortcutsSection";
import { HealthSection } from "../health/HealthSection";
import { cancelInnermost, useModalDialog } from "../hooks/useModalDialog";
import { openAgents, useSignedIn } from "../codingAgents";
import { KeepAwakeRow } from "../notices/KeepAwakeRow";
import { NotificationSettings } from "../notices/NotificationSettings";
import { PhoneSetup } from "../notices/PhoneSetup";
import { SetUpAgent } from "./SetUpAgent";
import { ProviderLogo } from "./AgentLogo";
import { OllamaDownload } from "./OllamaDownload";
import { ModelIcon } from "./ModelIcon";
import { AgentShelf } from "./AgentShelf";
import { HooksSettingsSection } from "./HooksSettingsSection";
import { ConnectorsPanel } from "./ConnectorsPanel";
import { CompanySettings } from "../company/CompanySettings";
import { NorfBayMonogram } from "./NBCodeLogo";
import { ProfilesSettingsSection } from "./ProfilesSettingsSection";
import { threadMachines } from "../machines";
import { ConfirmButton, FIELD, PRIMARY, QUIET, SECONDARY, Segmented, SettingsGroup, SettingsRow, pendingUpdatesLabel } from "./SettingsRows";
import { SandboxSettings } from "./SandboxSettings";
import { EFFORT_DEFAULTS } from "../modelEfforts";
import { homeOf, isMistral, needsKey, PRESETS, presetNamed, type Preset } from "./providerPresets";
import { StorageSettingsSection } from "./StorageSettingsSection";
import { ShowAndTellSettings } from "./ShowAndTellSettings";
import { useShowAndTell } from "../show/showAndTell";
import { EnvironmentSettings } from "./EnvironmentPicker";
import { Switch } from "./Switch";
import { THREAD_RULES, ThreadRulesSettings } from "./ThreadRulesSettings";
import { TokenBudgetControl, formatWindowTokens } from "./TokenBudgetControl";
import { UpdatesPanel } from "./UpdatesPanel";
import { UsageSection } from "../usage/UsageSection";
import { memoryNote } from "../localModels";
import { untouchedSince } from "../untouched";
import {
  Building2,
  Activity,
  ArrowUpCircle,
  Bell,
  BookOpen,
  Keyboard,
  ChartColumn,
  Check,
  ChevronDown,
  ChevronRight,
  Eye,
  EyeOff,
  Globe2,
  KeyRound,
  Laptop,
  Layers,
  Loader2,
  Minus,
  Monitor,
  Network,
  Palette,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Server,
  ShieldCheck,
  SlidersHorizontal,
  Smartphone,
  Trash2,
  Webhook,
  X,
  Download,
} from "lucide-react";

export interface ProviderEntry {
  id: string;
  display_name: string;
  driver: string;
  enabled: boolean;
  is_open_weight: boolean;
  provider_tier?: "local" | "open_router" | "frontier" | "orchestrator";
  base_url?: string | null;
  default_model: string;
  allowed_models: string[];
  api_key_ref?: string | null;
  api_key?: string;
  /** One to save, or null to forget the one that is saved. */
  admin_key?: string | null;
}

export interface HarnessConfig {
  background_sweeps_enabled?: boolean;
  default_full_bypass?: boolean;
  keep_awake_while_open?: boolean;
  suggest_replies?: boolean;
  visual_replies?: boolean;
  failover_on_quota_limit?: boolean;
  auto_compact?: boolean;
  auto_compact_percent?: number;
  remember_corrections?: "suggest" | "save" | "off";
  share_programs?: boolean;
  keep_awake?: "off" | "on_power" | "always";
  doom_loop_guard: boolean;
  auto_verify_rollback: boolean;
  ephemeral_subagent_self_repair: boolean;
  second_look: boolean;
  canonical_workspace_lock: boolean;
  fleet_harness_dir: string;
  /** 0 for as many as the memory allows. */
  most_helpers: number;
  default_effort: string;
  default_sandbox_mode?: SandboxMode;
}

export interface TailscalePeer {
  hostname: string;
  dns_name: string;
  tailscale_ip: string;
  os: string;
  online: boolean;
  nb_code_reachable: boolean;
  nb_code_url: string;
  last_synced_at?: string | null;
}

export interface TailscaleStatus {
  installed: boolean;
  connected: boolean;
  self_hostname?: string | null;
  self_ip?: string | null;
  self_dns?: string | null;
  listen_port: number;
  tailscale_bind_enabled: boolean;
  default_thread_host?: string;
  peers: TailscalePeer[];
  manual_peers: string[];
}

export interface PrivacyConfig {
  external_telemetry: boolean;
  local_training_capture: boolean;
  google_drive_sync_enabled: boolean;
  rclone_remote: string;
  training_destination?: "local" | "folder" | "rclone" | "";
  local_export_folder?: string;
}

export interface TeamConfig {
  enabled: boolean;
  member_name: string;
  member_color: string;
  collision_policy: "advisory" | "strict_approval";
  share_active_claims: boolean;
  share_turn_receipts: boolean;
  auto_sync_interval_secs: number;
  lease_ttl_secs: number;
  execution_sovereignty: string;
}

export interface UserSettingsPayload {
  onboarding_completed?: boolean;
  providers: ProviderEntry[];
  /** The providers with an admin key, by their ids. */
  admin_keys?: string[];
  model_governance?: ModelGovernanceConfig;
  harness: HarnessConfig;
  tailscale: TailscaleStatus;
  team?: TeamConfig;
  privacy: PrivacyConfig;
  profiles?: WorkspaceProfile[];
  active_profile_id?: string | null;
  default_thread_host?: string;
}

let cachedSettings: UserSettingsPayload | null = null;

export type SettingsSection = "appearance" | "notifications" | "shortcuts" | "phone" | "profiles" | "integrations" | "connectors" | "skills" | "import" | "providers" | "local" | "harness" | "sandbox" | "tailscale" | "hooks" | "usage" | "health" | "updates" | "privacy" | "company";

const NAV: Array<{ heading: string; items: Array<[SettingsSection, string, typeof Server]> }> = [
  {
    heading: "General",
    items: [
      ["appearance", "Appearance", Palette],
      ["notifications", "Notifications", Bell],
      ["shortcuts", "Shortcuts", Keyboard],
      ["phone", "Phone and tablet", Smartphone],
      ["profiles", "Profiles", Layers],
      ["usage", "Usage", ChartColumn],
      ["updates", "Updates", ArrowUpCircle],
      ["health", "Health", Activity],
      ["privacy", "Privacy", ShieldCheck],
      ["company", "Company", Building2],
    ],
  },
  {
    heading: "Models",
    items: [
      ["providers", "Providers", Globe2],
      ["local", "Local models", Server],
      ["harness", "Behavior", SlidersHorizontal],
      ["sandbox", "Sandbox", ShieldCheck],
    ],
  },
  {
    heading: "Integrations",
    items: [
      ["integrations", "Integrations", Plug],
      ["skills", "Skills", BookOpen],
      ["import", "Import and sync", Download],
      ["tailscale", "Computers", Network],
      ["hooks", "Hooks", Webhook],
    ],
  },
];
const SECTIONS = NAV.flatMap((group) => group.items);

type BehaviorRow = [keyof HarnessConfig, string, string];
const BEHAVIOR: Array<[string, BehaviorRow[]]> = [
  ["Chats", [
    ["default_full_bypass", "Start new projects unsupervised", "Agents act without asking you first"],
    ["visual_replies", "Show answers as visuals", "Agents answer with charts, diagrams and previews where a picture says more than text"],
    ["suggest_replies", "Suggest the next message", "In gray in the empty message box, Tab takes it. One small request to a model after each reply"],
  ]],
  ["Agents", [
    ["auto_verify_rollback", "Check agents' work", "Runs the project's tests or type check after an agent changed something"],
    ["ephemeral_subagent_self_repair", "Let agents repair what fails", "Up to two more tries, in the same conversation"],
    ["second_look", "Have changes read by a second agent", "It knows only the task and the changes, and tries to prove them wrong. Uses more of your plan"],
    ["doom_loop_guard", "Stop agents that repeat themselves", "Ends a turn when the same step keeps failing. Works with API and local models"],
    ["canonical_workspace_lock", "Keep one copy of each project", "Tells every agent not to clone or copy the project"],
    ["background_sweeps_enabled", "Check projects in the background", "Every 10 minutes, for projects with a master"],
  ]],
];

/** What the search box finds: the section, the setting as it is written there, and other words for it. */
const SEARCHABLE: Array<[SettingsSection, string, string]> = [
  ["appearance", "Theme", "dark mode light colors"],
  ["appearance", "Your own colors", "colours custom theme import vs code vscode background"],
  ["appearance", "Accent", "colour color highlight buttons"],
  ["appearance", "Text size", "font bigger smaller messages"],
  ["appearance", "Density", "compact spacing room"],
  ["appearance", "Code font", "monospace terminal jetbrains fira"],
  ["appearance", "Zoom", "text font size bigger smaller"],
  ["appearance", "Panel sizes", "layout sidebar width reset"],
  ["notifications", "Notifications", "alerts push system desktop banner"],
  ["notifications", "Sound", "alerts chime mute volume"],
  ["notifications", "Approvals and questions", "alerts"],
  ["notifications", "Failed replies", "alerts errors"],
  ["notifications", "Things an agent watches for you", "alerts checks deploy"],
  ["notifications", "Finished replies", "alerts long runs done"],
  ["notifications", "Quiet hours", "alerts night do not disturb mute"],
  ["notifications", "Hide details", "alerts private lock screen content"],
  ["phone", "Phone and tablet", "iphone ipad android install app qr code home screen https"],
  ["appearance", "Setup", "onboarding welcome tour help agents folder"],
  ["profiles", "Profiles", "workspace groups"],
  ["usage", "Usage by day", "cost money spent price tokens time chart statistics"],
  ["usage", "What uses the most", "cost expensive threads projects agents models ranking export csv"],
  ["usage", "What is left", "subscription plan quota rate limit reset pace claude codex"],
  ["usage", "Spending limits", "budget money cost stop warn maximum day thread"],
  ["usage", "Prices", "cost per million tokens models.dev"],
  ["health", "Checks", "doctor status broken problem works diagnose report daemon database disk browser tailscale"],
  ["health", "Crashes and errors", "crash failed bug black window report fixed"],
  ["health", "Log", "logs errors warnings debug"],
  ["updates", "Automatic updates", "version upgrade release"],
  ["updates", "Release channel", "beta stable version"],
  ["company", "Company sign-in", "sso single sign-on okta entra azure google workspace openid oidc saml enterprise"],
  ["company", "Activity log", "audit log siem splunk compliance admin history who did what export"],
  ["privacy", "Secrets", "keychain password token api key"],
  ["privacy", "Save chats for training", "data history fine-tuning"],
  ["privacy", "Where copies go", "training data upload backup export folder drive google cloud rclone"],
  ["privacy", "Chats and backups", "restore undo delete history database size damaged"],
  ["providers", "Providers", "api key openai anthropic claude codex cursor gemini grok openrouter subscription model"],
  ["providers", "Coding agents", "opencode gemini goose qwen kiro copilot install add sign in"],
  ["providers", "Reasoning effort", "thinking level"],
  ["providers", "Local models for helpers", "agents subagents"],
  ["local", "Local models", "ollama lm studio llama.cpp vllm mlx server offline"],
  ...BEHAVIOR.flatMap(([, rows]) => rows.map(([, label, hint]): [SettingsSection, string, string] => ["harness", label, hint])),
  ["integrations", "Programs of agents", "mcp tool servers claude subagents share memory once each"],
  ["harness", "Compact automatically", "context window summarize auto compact threshold percent"],
  ["harness", "Keep this computer awake", "sleep battery power caffeinate mac"],
  ["harness", "When you correct an agent", "memory remember preferences always never"],
  ["harness", "Agents at once", "parallel limit subagents"],
  ["harness", "Show and tell", "draw circle screen recording shortcut picture dictate"],
  ["harness", "When a subscription is used up", "quota limit reset wait switch failover fallback auto"],
  ...THREAD_RULES.map(([, label, hint]): [SettingsSection, string, string] => ["harness", label, `${hint} title rename archive clean up worktree`]),
  ["harness", "Effort for new projects", "default thinking level"],
  ["harness", "Every project", "supervised unsupervised permission autonomy approval"],
  ["sandbox", "Sandbox", "sandbox isolation seatbelt bubblewrap security local ports database"],
  ["sandbox", "Sandbox for new projects", "sandbox workspace offline off isolation"],
  ["sandbox", "Sandbox of every project", "sandbox apply all projects workspace offline off"],
  ["integrations", "GitHub", "github pull request pr issues gh code host"],
  ["integrations", "GitLab", "gitlab merge request mr self-hosted token"],
  ["integrations", "Linear", "linear issues tickets team api key oauth"],
  ["integrations", "Jira", "atlassian issues tickets account token connect"],
  ["integrations", "Slack", "slack bot webhook channel allowlist supervised"],
  ["integrations", "Integrations", "connectors mcp tools servers oauth"],
  ["skills", "Skills", "skill.md install update add repository agents"],
  ["import", "Import and sync", "t3 code claude codex cursor move"],
  ["tailscale", "Use NB Code from your other devices", "phone remote tailscale tailnet browser serve"],
  ["tailscale", "Open another computer", "connect remote tailscale"],
  ["tailscale", "Let other devices and teammates find this one", "tailscale tailnet share"],
  ["tailscale", "Team presence", "teammates share"],
  ["tailscale", "Default computer for new threads", "machine remote"],
  ["tailscale", "Other devices", "tailscale peers sync"],
  ["hooks", "Hooks", "shell command script event automation"],
  ...COMMANDS.map((command): [SettingsSection, string, string] => ["shortcuts", command.label, "keys keyboard hotkey"]),
];

const DRIVERS = ["open_ai_compat", "anthropic_api", "claude_cli", "codex_cli", "antigravity_acp", "muse_cli", "cursor_cli"];
const usesApi = (driver: string) => driver === "open_ai_compat" || driver === "anthropic_api";
/** Claude Code or Codex through the user's own server, which has an address and a key too. */
const runsCli = (driver: string) => driver === "claude_cli" || driver === "codex_cli";
/** The makers' own commands, which run in a terminal on the page. */
const SIGN_IN: Record<string, string> = { claude_cli: "claude auth login", codex_cli: "codex login", cursor_cli: "cursor-agent login", grok_acp: "grok login" };
/** The one found on this computer stays with its maker. Others can have a server or an account of their own. */
const canHaveServer = (p: ProviderEntry) => runsCli(p.driver) && p.id !== "claude-code" && p.id !== "codex";

const tiers = [
  { id: "frontier", label: "Native", icon: Globe2, hint: "Straight from the company that makes the model" },
  { id: "open_router", label: "Routers", icon: Network, hint: "One key for models from many companies" },
  { id: "local", label: "NB Harness", icon: Server, hint: "Models on your own computers" },
] as const;

type ProviderTier = typeof tiers[number]["id"];
const efforts = ["minimal", "turbo", "low", "medium", "high", "xhigh", "max", "ultra", "persistent"];
const defaultGovernance: ModelGovernanceConfig = {
  disabled_models: [],
  disabled_efforts: [],
  frontier_orchestrator_priority: ["antigravity", "claude-code", "codex", "muse", "cursor"],
  orchestrator_local_subagents: true,
  max_output_tokens_by_model: {},
};

/** Saved in place of a model the user left empty, until the provider says what it has. */
const FIRST_MODEL = "auto";
const SHOWN_MODELS = 60;

function tierOf(p: ProviderEntry): ProviderTier {
  const saved = tiers.find(({ id }) => id === p.provider_tier);
  if (saved) return saved.id;
  if (/^muse_?cli$/i.test(p.driver) || p.id === "muse") return "frontier";
  const url = p.base_url ?? "";
  if (/^(local-|fleet-local)|glimmer|gemma4|ollama|lmstudio|llamacpp|vllm|mlx/i.test(p.id)
    || /^(https?:\/\/)(localhost|127\.|100\.|192\.168\.|10\.|\[::1\])|:(4100|4000|8090|8093|11434|1234)\b/i.test(url)) {
    return "local";
  }
  const identity = [p.id, p.display_name, url].join(" ");
  if ((p.is_open_weight && url) || /trustedrouter|openrouter|together|fireworks|deepseek|moonshot|bigmodel|z\.ai|groq|mistral|baseten|cerebras|hyperbolic|novita|huggingface|chutes|nebius|deepinfra|parasail|sambanova|perplexity/i.test(identity)) {
    return "open_router";
  }
  return p.is_open_weight ? "local" : "frontier";
}

function segment(active: boolean) {
  return `rounded-full px-3 py-1.5 text-[11px] font-medium ${active
    ? "bg-[var(--surface-active)] text-[var(--fg)]"
    : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"}`;
}

const REMOVE = "inline-flex items-center justify-center rounded-lg p-1.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--danger)] disabled:opacity-40";
const CARD = "rounded-2xl border border-[var(--border)] bg-[var(--surface-elevated)]/70";

const emptyProvider: ProviderEntry = {
  id: "",
  display_name: "",
  driver: "open_ai_compat",
  enabled: true,
  is_open_weight: false,
  base_url: "",
  default_model: "",
  allowed_models: [],
  api_key: "",
};

function Field({
  label,
  hint,
  ...input
}: {
  label: string;
  hint?: string;
} & React.InputHTMLAttributes<HTMLInputElement>) {
  return (
    <label className="grid content-start gap-1 text-[11px] text-[var(--fg-muted)]">
      <span>{label}</span>
      <input {...input} className={FIELD} />
      {hint && <span className="text-[10.5px] text-[var(--fg-subtle)]">{hint}</span>}
    </label>
  );
}

/** Moves a slider freely and reports the value when it is let go, because a new zoom moves the slider itself. */
function ZoomSlider({ value, onCommit }: { value: number; onCommit: (percent: number) => void }) {
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);
  const commit = () => draft !== value && onCommit(draft);
  return (
    <input
      type="range"
      aria-label="Zoom"
      aria-valuetext={`${draft}%`}
      min={50}
      max={300}
      step={5}
      value={draft}
      onChange={(e) => setDraft(Number(e.target.value))}
      onPointerUp={commit}
      onKeyUp={commit}
      onBlur={commit}
      className="h-1.5 w-full cursor-pointer touch:h-11 accent-[var(--accent)]"
    />
  );
}

export function SettingsModal({
  theme,
  onSelectTheme,
  zoom,
  onAdjustZoom,
  onSetZoom,
  onResetLayout,
  initialSection,
  initialSetting,
  usageThread,
  projectId,
  skillsSlot,
  routerSlot,
  remoteSlot,
  projects,
  updates,
  onUpdatesChanged,
  onOpenWhatsNew,
  onReplayOnboarding,
  onChanged,
  onNotify,
  onClose,
}: {
  theme: ThemeId;
  onSelectTheme: (theme: ThemeId) => void;
  zoom: number;
  onAdjustZoom: (delta: number | null) => void;
  onSetZoom: (factor: number) => void;
  onResetLayout: () => void;
  initialSection?: SettingsSection;
  /** The setting to jump to, as the search does, or the name of a provider to add. */
  initialSetting?: string;
  /** The thread that Usage starts with. */
  usageThread?: { id: string; title: string };
  projectId?: string | null;
  skillsSlot: ReactNode;
  routerSlot: ReactNode;
  remoteSlot: ReactNode;
  projects: Array<{ id: string; title: string }>;
  updates?: UpdatesSummaryPayload | null;
  onUpdatesChanged: (next: UpdatesSummaryPayload) => void;
  onOpenWhatsNew: (incoming?: boolean) => void;
  onReplayOnboarding: () => void;
  onChanged: () => Promise<void>;
  onNotify: (msg: string) => void;
  onClose: () => void;
}) {
  const normalizeSection = (s?: SettingsSection): SettingsSection => (s === "connectors" ? "integrations" : (s ?? "appearance"));
  const [section, setSection] = useState<SettingsSection>(() => normalizeSection(initialSection));
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<string | null>(initialSetting ?? null);
  const look = useLook();
  const showAndTell = useShowAndTell().status;
  const dialogRef = useModalDialog({
    onClose: () => {
      // An open popover closes itself.
      if (dialogRef.current?.querySelector('[role="dialog"], [role="menu"], [role="listbox"]')) return;
      if (!cancelInnermost(dialogRef.current)) onClose();
    },
  });
  const main = useRef<HTMLElement>(null);

  const [data, setData] = useState<UserSettingsPayload | null>(cachedSettings);
  // What is on screen, readable at once: React renders a change a moment later.
  const latest = useRef(data);
  const writes = useRef(Promise.resolve());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [gov, setGov] = useState<ModelGovernanceConfig>(data?.model_governance ?? defaultGovernance);
  const [orchPreview, setOrchPreview] = useState<RouteRecommendation | null>(null);
  const [modelsByProv, setModelsByProv] = useState<Record<string, DiscoveredModel[]>>({});
  /** Why a provider couldn’t say which models it has. */
  const [modelErrors, setModelErrors] = useState<Record<string, string | null | undefined>>({});
  const [expandedModels, setExpandedModels] = useState<Record<string, boolean>>({});
  const [modelFilter, setModelFilter] = useState<Record<string, string>>({});
  const fetching = useRef(new Map<string, Promise<DiscoveredModel[]>>());
  const previewVersion = useRef(0);
  const govSaveSeq = useRef(0);

  async function refreshPreview() {
    const version = ++previewVersion.current;
    try {
      const { resolved } = await api.resolveOrchestrator();
      if (version === previewVersion.current) setOrchPreview(resolved);
    } catch (e) {
      if (version === previewVersion.current) setError(errorText(e));
    }
  }

  useEffect(() => {
    if (section !== "providers" && section !== "local") return;
    void refreshPreview();
    // Fetched ahead, so the counts and lists are there when they are opened.
    for (const p of data?.providers ?? []) {
      if (p.provider_tier !== "orchestrator" && !modelsByProv[p.id]) void loadModels(p.id).catch(() => {});
    }
  }, [section, data?.providers.length]);

  function loadModels(id: string): Promise<DiscoveredModel[]> {
    const running = fetching.current.get(id);
    if (running) return running;
    const request = api
      .providerModels(id)
      .then(({ models, error }) => {
        setModelsByProv((prev) => ({ ...prev, [id]: models }));
        setModelErrors((prev) => ({ ...prev, [id]: error }));
        return models;
      })
      .finally(() => fetching.current.delete(id));
    fetching.current.set(id, request);
    return request;
  }

  async function toggleModels(id: string) {
    const open = !expandedModels[id];
    setExpandedModels((prev) => ({ ...prev, [id]: open }));
    if (!open || modelsByProv[id]) return;
    try {
      await loadModels(id);
    } catch (e) {
      setExpandedModels((prev) => ({ ...prev, [id]: false }));
      setError(errorText(e));
    }
  }

  function saveGovernance(next: ModelGovernanceConfig) {
    const saving = writeGovernance(next);
    writes.current = Promise.all([writes.current, saving]).then(() => {});
  }

  async function writeGovernance(next: ModelGovernanceConfig) {
    const seq = ++govSaveSeq.current;
    const prevGov = gov;
    setError("");
    setGov(next);
    try {
      const result = await api.saveModelGovernance(next);
      if (seq !== govSaveSeq.current) return;
      setGov(result.model_governance);
      put({ model_governance: result.model_governance });
      if (result.orchestrator_preview === undefined) void refreshPreview();
      else {
        ++previewVersion.current;
        setOrchPreview(result.orchestrator_preview);
      }
    } catch (e) {
      if (seq === govSaveSeq.current) {
        setGov(prevGov);
        setError(errorText(e));
      }
      return;
    }
    void onChanged().catch((e) => setError(errorText(e)));
  }

  function getModelTokenBudget(pid: string, mid: string): number | null {
    const key = `${pid}::${mid}`.toLowerCase();
    const saved = Object.entries(gov.max_output_tokens_by_model ?? {}).find(([k, v]) => k.toLowerCase() === key && v > 0);
    return saved ? saved[1] : null;
  }

  function setModelTokenBudget(pid: string, mid: string, nextTokens: number | null) {
    const key = `${pid}::${mid}`;
    const kept = Object.entries(gov.max_output_tokens_by_model ?? {}).filter(([k, v]) => k.toLowerCase() !== key.toLowerCase() && v > 0);
    if (nextTokens) kept.push([key, Math.round(nextTokens)]);
    saveGovernance({ ...gov, max_output_tokens_by_model: Object.fromEntries(kept) });
  }

  function resetProviderTokenBudgets(pid: string) {
    const prefix = `${pid}::`.toLowerCase();
    const kept = Object.entries(gov.max_output_tokens_by_model ?? {}).filter(([k, v]) => !k.toLowerCase().startsWith(prefix) && v > 0);
    saveGovernance({ ...gov, max_output_tokens_by_model: Object.fromEntries(kept) });
  }

  const [provider, setProvider] = useState<ProviderEntry>(emptyProvider);
  const signedIn = useSignedIn();
  const [testing, setTesting] = useState<string | null>(null);
  const [testResults, setTestResults] = useState<Record<string, { ok: boolean; text: string }>>({});
  /** The provider whose row comes into view, unless someone did something since they `pressed` the button. */
  const [reveal, setReveal] = useState<{ id: string; block: "center" | "nearest"; pressed: number } | null>(null);

  useEffect(() => {
    if (initialSection) setSection(normalizeSection(initialSection));
  }, [initialSection]);

  useLayoutEffect(() => {
    setError("");
    main.current?.scrollTo(0, 0);
    // On phones the sections are one scrolling strip, so bring the open one into view.
    dialogRef.current
      ?.querySelector(`[data-settings-tab="${section}"]`)
      ?.scrollIntoView({ block: "nearest", inline: "center" });
  }, [dialogRef, section, !data]);

  // Once what was said before it is on the page. A moment earlier, the row would grow out of view afterwards.
  useLayoutEffect(() => {
    if (reveal && untouchedSince(reveal.pressed))
      main.current?.querySelector(`li[data-provider="${CSS.escape(reveal.id)}"]`)?.scrollIntoView({ block: reveal.block });
  }, [reveal]);

  // Goes to the setting picked in the search once its section is on the page.
  useEffect(() => {
    if (!found) return;
    let row: HTMLElement | null | undefined;
    let timer = 0;
    const picked = performance.now();
    const look = () => {
      row = main.current?.querySelector<HTMLElement>(`[data-setting="${CSS.escape(found)}"]`);
      // Some settings are only there once the computer has said how it is set up.
      if (!row && performance.now() < picked + 4000) {
        timer = window.setTimeout(look, 100);
        return;
      }
      row?.classList.add("nb-setting-found");
      if (untouchedSince(picked)) {
        row?.scrollIntoView({ block: "center" });
        row?.querySelector<HTMLElement>("button, input, select")?.focus({ preventScroll: true });
      }
      timer = window.setTimeout(() => setFound(null), 1600);
    };
    look();
    return () => {
      window.clearTimeout(timer);
      row?.classList.remove("nb-setting-found");
    };
  }, [found]);

  const show = (next: UserSettingsPayload) => {
    latest.current = cachedSettings = next;
    setData(next);
  };
  const put = (patch: Partial<UserSettingsPayload>) => {
    if (latest.current) show({ ...latest.current, ...patch });
  };

  const reload = async () => {
    let fresh: UserSettingsPayload, before: Promise<void>;
    // An answer from before a change was saved would bring the old value back.
    do {
      before = writes.current;
      await before;
      fresh = await jsonFetch<UserSettingsPayload>("/api/settings");
    } while (before !== writes.current);
    show(fresh);
    setGov(fresh.model_governance ?? defaultGovernance);
  };

  const load = () => {
    setError("");
    reload().catch((e) => setError(errorText(e)));
  };
  useEffect(load, []);

  const run = async (fn: () => Promise<void>, message?: string) => {
    setBusy(true);
    setError("");
    try {
      await fn();
      await onChanged();
      await reload();
      if (message) onNotify(message);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  /** Shows a change at once and saves it. If that fails, the old value comes back with the reason. */
  const saveNow: SaveNow = (key, patch) => {
    const before = latest.current?.[key];
    if (!before) return;
    put({ [key]: { ...before, ...patch } });
    writes.current = writes.current.then(async () => {
      setError("");
      try {
        await jsonFetch(`/api/settings/${key}`, { method: "PUT", body: JSON.stringify(latest.current?.[key]) });
        await onChanged();
      } catch (e) {
        const old = Object.fromEntries(Object.keys(patch).map((name) => [name, before[name as keyof typeof before]]));
        put({ [key]: { ...latest.current?.[key], ...old } });
        setError(errorText(e));
      }
    });
  };

  const [filter, setFilter] = useState<ProviderTier | "all">("all");
  const [editing, setEditing] = useState(false);
  const editor = useRef<HTMLFormElement>(null);
  const tier = tierOf(provider);

  function openEditor(id: ProviderTier, preset?: Preset, existing = emptyProvider) {
    setProvider({ ...existing, ...preset, provider_tier: id, is_open_weight: id !== "frontier", api_key: "" });
    setError("");
    setEditing(true);
    requestAnimationFrame(() => {
      editor.current?.scrollIntoView({ block: "nearest" });
      editor.current?.querySelector<HTMLInputElement>(preset && id !== "local" ? 'input[type="password"]' : "input")?.focus();
    });
  }

  // Setup already asked which one.
  const wanted = useRef(initialSection === "providers" ? presetNamed(initialSetting) : null);
  useEffect(() => {
    if (!data || !wanted.current) return;
    openEditor(wanted.current.tier, wanted.current.preset);
    wanted.current = null;
  }, [!data]);

  function closeEditor() {
    setEditing(false);
    setProvider(emptyProvider);
  }

  if (!data) {
    return (
      <div className="nb-overlay grid place-items-center p-4">
        <div
          ref={dialogRef}
          role="dialog"
          aria-modal="true"
          aria-label="Settings"
          tabIndex={-1}
          className="max-w-sm rounded-xl border border-[var(--border-strong)] bg-[var(--surface-modal)] px-5 py-4 text-xs text-[var(--fg-muted)] focus:outline-none"
        >
          {error ? (
            <>
              <p role="alert">The settings did not load. {error}</p>
              <div className="mt-3 flex justify-end gap-2">
                <button type="button" onClick={onClose} className={SECONDARY}>Close</button>
                <button type="button" onClick={load} className={PRIMARY}>Try again</button>
              </div>
            </>
          ) : (
            <p role="status">Loading settings…</p>
          )}
        </div>
      </div>
    );
  }

  const pendingUpdates = pendingUpdatesLabel(updates);
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const results = SEARCHABLE.filter(([id, label, other]) => {
    if (label === "Show and tell" && !showAndTell) return false;
    const text = `${SECTIONS.find((s) => s[0] === id)?.[1]} ${label} ${other}`.toLowerCase();
    return words.every((word) => text.includes(word));
  });
  const openResult = ([id, label]: (typeof SEARCHABLE)[number]) => {
    setQuery("");
    setSection(id);
    setFound(label);
  };

  // By name, so a provider stays where it is when it is turned off.
  const providers = data.providers
    .filter((p) => p.id !== "frontier-orchestrator")
    .sort((a, b) => a.display_name.localeCompare(b.display_name) || a.id.localeCompare(b.id));
  const groups = tiers.map((group) => ({ ...group, entries: providers.filter((p) => tierOf(p) === group.id) }));

  function quickFill(id: ProviderTier, draft?: ProviderEntry) {
    const target = draft?.id ? { ...emptyProvider, id: draft.id, enabled: draft.enabled } : emptyProvider;
    const chip = "rounded-full border border-[var(--border)] bg-[var(--surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--fg-muted)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40";
    return (
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="text-[11px] font-medium text-[var(--fg-subtle)]">{draft ? "Fill in for:" : "Add:"}</span>
        {PRESETS[id].map((pr) => (
          <button key={pr.display_name} type="button" disabled={busy} onClick={() => openEditor(id, pr, target)} className={chip}>
            {pr.display_name}
          </button>
        ))}
        <button type="button" disabled={busy} onClick={() => openEditor(id, undefined, target)} className={chip}>
          Other
        </button>
      </div>
    );
  }

  const postProvider = (p: ProviderEntry) =>
    jsonFetch<{ provider: ProviderEntry }>("/api/settings/providers", {
      method: "POST",
      body: JSON.stringify({
        id: p.id || undefined,
        display_name: p.display_name.trim(),
        driver: p.driver,
        base_url: p.base_url?.trim() || undefined,
        default_model: p.default_model,
        allowed_models: Array.from(new Set([...p.allowed_models, p.default_model])),
        enabled: p.enabled,
        provider_tier: tierOf(p),
        is_open_weight: tierOf(p) !== "frontier",
        api_key: p.api_key?.trim() || undefined,
        admin_key: p.admin_key === null ? "" : p.admin_key?.trim() || undefined,
      }),
    });

  const saveProvider = async () => {
    const pressed = performance.now();
    let saved: ProviderEntry | null = null;
    await run(async () => {
      if (!provider.display_name.trim()) throw new Error("Give the provider a name.");
      if (usesApi(provider.driver) && !provider.base_url?.trim()) throw new Error("Enter the base URL of the provider.");
      if (needsKey(provider.base_url) && !provider.api_key?.trim() && !provider.api_key_ref) throw new Error(`Paste your API key. ${provider.display_name.trim()} doesn't work without one.`);
      const typed = provider.default_model.trim();
      saved = (await postProvider({ ...provider, default_model: typed || FIRST_MODEL })).provider;
      if (filter !== "all") setFilter(tier);
      closeEditor();
    });
    if (!saved) return;
    // Its row can be far below the form, and the result of the test shows there.
    const { id } = saved as ProviderEntry;
    setReveal({ id, block: "center", pressed });
    await testProvider(saved);
    // The reason why a test failed can take a few lines.
    setReveal({ id, block: "nearest", pressed });
  };

  /** Checks the connection, lists the models, and picks the first one when the user left that open. */
  const testProvider = async (p: ProviderEntry) => {
    const report = (ok: boolean, text: string) => setTestResults((prev) => ({ ...prev, [p.id]: { ok, text } }));
    setTesting(p.id);
    try {
      const result = await jsonFetch<{ ok: boolean; message: string }>(
        `/api/settings/providers/${encodeURIComponent(p.id)}/test`,
        { method: "POST" },
      );
      report(result.ok, result.message);
      if (!result.ok) return;
      const models = await loadModels(p.id);
      if (!usesApi(p.driver) || !models.length || models.some((m) => m.id === p.default_model)) return;
      if (p.default_model === FIRST_MODEL) {
        await run(async () => {
          await postProvider({ ...p, default_model: models[0].id, allowed_models: [] });
        });
        report(true, `Connected · it starts with ${formatModelLabel(models[0].id, models[0].name)}`);
      } else {
        report(false, `Connected, but it has no model called "${p.default_model}". Pick one of its models under Edit.`);
      }
    } catch (e) {
      report(false, errorText(e));
    } finally {
      setTesting(null);
    }
  };

  const removeProvider = (p: ProviderEntry) =>
    void run(async () => {
      const name = formatProviderName(p.id, p.display_name);
      const { removed, key_error } = await jsonFetch<{ removed: boolean; key_error: string | null }>(
        `/api/settings/providers/${encodeURIComponent(p.id)}`,
        { method: "DELETE" },
      );
      void refreshPreview();
      if (key_error) throw new Error(`${name} was removed, but its key is still saved. ${key_error}`);
      onNotify(removed ? `${name} removed` : `${name} was found on this computer, so it is turned off instead`);
    });

  function providerEditor(current: ProviderTier | null) {
    const api_ = usesApi(provider.driver) || canHaveServer(provider);
    const known = modelsByProv[provider.id] ?? [];
    const home = api_ ? homeOf(provider.base_url) : null;
    const hasAdminKey = provider.admin_key !== null && !!data?.admin_keys?.includes(provider.id);
    return (
      <form
        ref={editor}
        data-provider-editor="true"
        aria-label={provider.id ? `Edit ${provider.display_name}` : "Add provider"}
        onSubmit={(e) => {
          e.preventDefault();
          void saveProvider();
        }}
        className="space-y-3 rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] p-4"
      >
        <div className="flex items-center justify-between gap-2">
          <h2 className="truncate font-semibold text-[var(--fg)]">
            {provider.id ? `Edit ${provider.display_name}` : current === "local" ? "Add a local server" : "Add provider"}
          </h2>
          <button type="button" data-escape disabled={busy} onClick={closeEditor} className={QUIET}>
            Cancel
          </button>
        </div>
        {!current && (
          <div className="space-y-1.5">
            <Segmented
              label="Kind of provider"
              value={tier}
              options={tiers.map(({ id, label }) => [id, label] as const)}
              onChange={(id) => setProvider({ ...provider, provider_tier: id, is_open_weight: id !== "frontier" })}
            />
            <p className="text-[11px] text-[var(--fg-subtle)]">{tiers.find(({ id }) => id === tier)?.hint}</p>
          </div>
        )}
        {!provider.id && quickFill(tier, provider)}
        <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,220px),1fr))] gap-3">
          <Field
            label="Name"
            value={provider.display_name}
            placeholder="How it shows in the model picker"
            onChange={(e) => setProvider((p) => ({ ...p, display_name: e.target.value }))}
          />
          {current !== "local" && (
            <label className="grid content-start gap-1 text-[11px] text-[var(--fg-muted)]">
              <span>Connects through</span>
              <select
                value={provider.driver}
                onChange={(e) => setProvider((p) => ({ ...p, driver: e.target.value }))}
                className={FIELD}
              >
                {Array.from(new Set([...DRIVERS, provider.driver])).map((d) => (
                  <option key={d} value={d}>{formatDriverLabel(d)}</option>
                ))}
              </select>
            </label>
          )}
          {api_ && (
            <Field
              label="Base URL"
              type="url"
              value={provider.base_url ?? ""}
              placeholder={tier === "local" ? "http://127.0.0.1:8080/v1" : "https://api.example.com/v1"}
              spellCheck={false}
              autoCapitalize="off"
              onChange={(e) => setProvider((p) => ({ ...p, base_url: e.target.value }))}
            />
          )}
          <Field
            label="Default model"
            value={provider.default_model === FIRST_MODEL ? "" : provider.default_model}
            placeholder="The first one it offers"
            list={known.length ? "nb-provider-models" : undefined}
            spellCheck={false}
            autoCapitalize="off"
            onChange={(e) => setProvider((p) => ({ ...p, default_model: e.target.value }))}
          />
          {known.length > 0 && (
            <datalist id="nb-provider-models">
              {known.map((m) => <option key={m.id} value={m.id} />)}
            </datalist>
          )}
          {api_ && (
            <div className="col-span-full">
              <Field
                label="API key"
                type="password"
                autoComplete="off"
                value={provider.api_key ?? ""}
                placeholder={provider.api_key_ref ? "Leave empty to keep the saved key" : tier === "local" ? "Most local servers need none" : "Paste your key"}
                hint="Stored securely on this computer. It is never shown again."
                onChange={(e) => setProvider((p) => ({ ...p, api_key: e.target.value }))}
              />
            </div>
          )}
          {isMistral(provider.base_url) && (
            <div className="col-span-full">
              <Field
                label="Admin key, if you have one"
                type="password"
                autoComplete="off"
                value={provider.admin_key ?? ""}
                placeholder={hasAdminKey ? "Leave empty to keep the saved key" : "Only on Mistral's Enterprise plan"}
                hint="Shows what this month cost against your limit. Without it you see the limits of your key, or NB Code's own count."
                onChange={(e) => setProvider((p) => ({ ...p, admin_key: e.target.value }))}
              />
              {hasAdminKey && (
                <button type="button" onClick={() => setProvider((p) => ({ ...p, admin_key: null }))} className={`${QUIET} mt-1`}>
                  Remove the admin key when I save
                </button>
              )}
              {provider.admin_key === null && <p role="status" className="mt-1 text-[10.5px] text-[var(--fg-subtle)]">It is removed when you save.</p>}
            </div>
          )}
        </div>
        {home && (
          <div className="flex flex-wrap items-center gap-x-3 gap-y-2 text-[11px] leading-relaxed text-[var(--fg-subtle)]">
            <Segmented
              label="Where the account is"
              value={home.region}
              options={[["overseas", "Overseas"], ["china", "China"]]}
              onChange={(region) => setProvider((p) => ({ ...p, base_url: home[region] }))}
            />
            <p className="min-w-0 flex-[1_1_260px]">
              {home.note} A key only works where it was made.{" "}
              <a href={home.key} target="_blank" rel="noreferrer" className="text-[var(--accent)] hover:underline">Get a key</a>
            </p>
          </div>
        )}
        {canHaveServer(provider) && !home && (
          <p className="text-[11px] leading-relaxed text-[var(--fg-subtle)]">
            {provider.driver === "claude_cli" ? "Claude Code" : "Codex"} runs through the server at this address, such as a proxy for your subscriptions. Leave
            the address empty to use another account: you sign in to it after saving, and it stays apart from the first one.
          </p>
        )}
        <button type="submit" disabled={busy} className={PRIMARY}>
          {busy ? "Saving…" : "Save and test"}
        </button>
      </form>
    );
  }

  function modelList(p: ProviderEntry, id: ProviderTier) {
    const models = modelsByProv[p.id];
    if (!models) return <p role="status">Loading models…</p>;
    if (!models.length) return <p>No models found. Test the connection to see why.</p>;
    const isOff = (m: DiscoveredModel) => gov.disabled_models.includes(`${p.id}::${m.id}`);
    const others = gov.disabled_models.filter((entry) => !entry.startsWith(`${p.id}::`));
    const typed = (modelFilter[p.id] ?? "").trim().toLowerCase();
    const matching = models.filter((m) => `${m.id} ${formatModelLabel(m.id, m.name)}`.toLowerCase().includes(typed));
    const limited = models.some((m) => getModelTokenBudget(p.id, m.id) != null);
    const allOn = !models.some(isOff);
    return (
      <>
        {modelErrors[p.id] && (
          <p className="select-text [overflow-wrap:anywhere] text-[11px] text-[var(--danger)]">
            This list may be out of date: {modelErrors[p.id]}
          </p>
        )}
        <div className="flex flex-wrap items-center gap-2">
          {models.length > 8 && (
            <input
              type="search"
              aria-label={`Find a model in ${p.display_name}`}
              placeholder="Find a model"
              value={modelFilter[p.id] ?? ""}
              onChange={(e) => setModelFilter((prev) => ({ ...prev, [p.id]: e.target.value }))}
              className={`${FIELD} flex-1 basis-40`}
            />
          )}
          <button
            type="button"
            disabled={busy}
            onClick={() => saveGovernance({ ...gov, disabled_models: allOn ? [...others, ...models.map((m) => `${p.id}::${m.id}`)] : others })}
            className={`${QUIET} ml-auto`}
          >
            {allOn ? "Turn all off" : "Turn all on"}
          </button>
          {limited && (
            <button type="button" disabled={busy} data-reset-token-budgets={p.id} onClick={() => resetProviderTokenBudgets(p.id)} className={QUIET}>
              Remove all reply limits
            </button>
          )}
        </div>
        <ul className="divide-y divide-[var(--border)]">
          {matching.slice(0, SHOWN_MODELS).map((m) => {
            const key = `${p.id}::${m.id}`;
            const name = formatModelLabel(m.id, m.name);
            const off = isOff(m);
            return (
              <li key={key} data-model-toggle={key} className="flex min-h-9 items-center gap-2.5 py-1">
                <Switch
                  label={name}
                  disabled={busy}
                  value={!off}
                  onChange={(on) => saveGovernance({
                    ...gov,
                    disabled_models: on ? gov.disabled_models.filter((entry) => entry !== key) : [...gov.disabled_models, key],
                  })}
                />
                <ModelIcon model={m.id} provider={p} className={`size-3.5 ${off ? "opacity-50" : ""}`} />
                <span className="min-w-0 flex-1">
                  <span title={m.id} className={`block truncate text-[11.5px] ${off ? "text-[var(--fg-subtle)]" : "text-[var(--fg)]"}`}>{name}</span>
                  {m.memory && (
                    <span data-model-memory={m.memory.fit} className={`block text-[10.5px] ${m.memory.fit === "too_large" ? "text-[var(--danger)]" : "text-[var(--fg-subtle)]"}`}>
                      {memoryNote(m.memory)}
                    </span>
                  )}
                </span>
                {m.context_window ? (
                  <span title="How much it can read at once, in tokens" className="shrink-0 text-[10.5px] tabular-nums text-[var(--fg-subtle)]">
                    {formatWindowTokens(m.context_window)}
                  </span>
                ) : null}
                {(id !== "frontier" || m.supports_custom_max_tokens) && (
                  <TokenBudgetControl
                    disabled={busy || off}
                    value={getModelTokenBudget(p.id, m.id)}
                    contextWindow={m.context_window}
                    tier={id === "local" ? "local" : "open_router"}
                    modelLabel={name}
                    dataKey={key}
                    onChange={(next) => setModelTokenBudget(p.id, m.id, next)}
                  />
                )}
              </li>
            );
          })}
        </ul>
        {matching.length > SHOWN_MODELS && (
          <p>Showing {SHOWN_MODELS} of {matching.length}. Type a name to find the others.</p>
        )}
        {!matching.length && <p>No model matches "{typed}".</p>}
      </>
    );
  }

  function providerRow(p: ProviderEntry, id: ProviderTier) {
    const tr = testResults[p.id];
    const open = !!expandedModels[p.id];
    const models = modelsByProv[p.id];
    const name = formatProviderName(p.id, p.display_name);
    const builtIn = p.provider_tier === "orchestrator";
    return (
      <li key={p.id} data-provider={p.id} className="flex flex-wrap items-center gap-3 px-4 py-3">
        <Switch
          label={name}
          disabled={busy}
          value={p.enabled}
          onChange={(enabled) =>
            void run(async () => {
              await jsonFetch(`/api/settings/providers/${encodeURIComponent(p.id)}/enabled`, {
                method: "POST",
                body: JSON.stringify({ enabled }),
              });
              void refreshPreview();
            })
          }
        />
        <div className="min-w-0 flex-[1_1_140px]">
          <div className="flex flex-wrap items-center gap-1.5">
            <ProviderLogo provider={p} className="size-3.5 text-[var(--fg-muted)]" />
            <span className="truncate text-[12.5px] font-medium text-[var(--fg)]">{name}</span>
            {p.api_key_ref && (
              <span className="inline-flex items-center gap-1 rounded-full bg-[var(--surface)] px-2 py-0.5 text-[10px] text-[var(--success)]">
                <KeyRound size={10} aria-hidden /> Key saved
              </span>
            )}
          </div>
          <div className="mt-0.5 truncate text-[11px] text-[var(--fg-subtle)]">
            {builtIn
              ? "Hands work to your local and router models until it is done"
              : [formatDriverLabel(p.driver), p.default_model !== FIRST_MODEL && formatModelLabel(p.default_model), p.base_url?.replace(/^https?:\/\//, "")].filter(Boolean).join(" · ")}
          </div>
          <div role="status" className={`text-[11px] ${tr?.ok ? "text-[var(--success)]" : "text-[var(--danger)]"}`}>
            {testing !== p.id && tr?.text}
          </div>
        </div>
        {!builtIn && (
          <div className="flex flex-wrap items-center gap-1">
            <button
              type="button"
              aria-expanded={open}
              data-provider-models={p.id}
              onClick={() => void toggleModels(p.id)}
              className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] aria-expanded:bg-[var(--accent-soft)] aria-expanded:text-[var(--accent)]"
            >
              {open ? <ChevronDown size={12} aria-hidden /> : <ChevronRight size={12} aria-hidden />}
              Models
              {models && models.length > 0 && (
                <span className="text-[10px] tabular-nums">
                  {models.filter((m) => !gov.disabled_models.includes(`${p.id}::${m.id}`)).length}/{models.length}
                </span>
              )}
            </button>
            <button type="button" disabled={busy} onClick={() => (p.driver === "acp_agent" ? openAgents(p.id) : openEditor(id, undefined, p))} aria-label={`Edit ${name}`} className={`${QUIET} inline-flex items-center gap-1`}>
              <Pencil size={12} aria-hidden /> Edit
            </button>
            <button type="button" disabled={busy || testing !== null} onClick={() => void testProvider(p)} aria-label={`Test ${name}`} className={`${QUIET} inline-flex items-center gap-1`}>
              {testing === p.id && <Loader2 size={12} aria-hidden className="animate-spin" />} Test
            </button>
            {p.driver !== "acp_agent" && !["antigravity", "claude-code", "codex", "cursor", "muse", "fleet-local"].includes(p.id) && (
              <ConfirmButton
                label={`Remove ${name}`}
                question={p.api_key_ref ? "Remove it and its key?" : "Remove it?"}
                disabled={busy}
                onConfirm={() => removeProvider(p)}
                className={REMOVE}
              >
                <Trash2 size={13} aria-hidden />
              </ConfirmButton>
            )}
          </div>
        )}
        {SIGN_IN[p.driver] && !p.base_url && !p.id.includes("-hub") && (tr ? !tr.ok : p.enabled && signedIn[p.id] === false) && (
          <div className="basis-full">
            <SetUpAgent id={p.id} name={name} step="sign_in" command={SIGN_IN[p.driver]} onDone={() => testProvider(p)} />
          </div>
        )}
        {open && (
          <div className="flex basis-full flex-col gap-2 border-t border-[var(--border)] pt-2.5 text-[11px] text-[var(--fg-muted)]">
            {modelList(p, id)}
            {id === "local" && <OllamaDownload providerId={p.id} onDone={() => void loadModels(p.id).catch(() => {})} />}
          </div>
        )}
      </li>
    );
  }

  const list = (entries: ProviderEntry[], id: ProviderTier) =>
    entries.length > 0 && <ul className={`divide-y divide-[var(--border)] ${CARD}`}>{entries.map((p) => providerRow(p, id))}</ul>;

  const themes: Array<{ id: ThemeId; label: string; colors: [string, string, string, string] }> = [
    { id: "system", label: "System", colors: ["linear-gradient(105deg, #ffffff 50%, #09090c 50%)", "transparent", "#649fff", "#8e909d"] },
    { id: "obsidian", label: "Obsidian", colors: ["#09090c", "#141419", "#649fff", "#f5f5f7"] },
    { id: "graphite", label: "Graphite", colors: ["#131417", "#1f2025", "#90b0ff", "#f4f4f6"] },
    { id: "t3-rose", label: "Rose Quartz", colors: ["#120d11", "#21171f", "#ff8cc3", "#f9eff4"] },
    { id: "midnight", label: "Midnight", colors: ["#080e16", "#131d2b", "#38bdf8", "#eef5fc"] },
    { id: "light", label: "Light", colors: ["#f7f8fa", "#ffffff", "#0057af", "#0f172a"] },
    ...look.own.map((own) => ({ id: `own:${own.id}` as const, label: own.name, colors: [own.background, own.sidebar, own.accent, own.text] as [string, string, string, string] })),
  ];

  return (
    <div
      data-settings-backdrop="true"
      className="nb-overlay flex items-center justify-center p-4 max-sm:p-0"
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label="Settings"
        data-settings-modal="true"
        tabIndex={-1}
        style={{ boxShadow: "var(--shadow-popover)" }}
        className="nb-pop nb-settings flex overflow-hidden border border-[var(--border-strong)] bg-[var(--surface-modal)] text-xs focus:outline-none max-sm:flex-col sm:h-[min(720px,88vh)] sm:w-[min(980px,95vw)] sm:rounded-[20px]"
      >
        <aside className="flex w-52 shrink-0 flex-col border-r border-[var(--border)] bg-[var(--sidebar)] p-3 max-sm:w-full max-sm:border-r-0 max-sm:border-b max-sm:p-2">
          <div className="mb-3 max-sm:hidden flex items-center gap-2.5 px-2 pt-1 text-[13.5px] font-semibold tracking-[-0.01em] text-[var(--fg)]">
            <span className="grid h-7 w-7 place-items-center rounded-lg border border-[var(--border)] bg-[var(--surface-elevated)] text-[var(--accent)]"><NorfBayMonogram className="h-4 w-5" /></span>
            Settings
          </div>
          <div className="relative mb-3 max-sm:mb-2">
            <Search size={13} aria-hidden className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-[var(--fg-subtle)]" />
            <input
              type="search"
              aria-label="Search settings"
              placeholder="Search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && words.length && results[0]) openResult(results[0]);
              }}
              className={`${FIELD} w-full pr-8 pl-7`}
            />
            {query && (
              <button type="button" data-escape aria-label="Clear search" title="Clear search" onClick={() => setQuery("")}
                className="absolute top-1/2 right-1 grid -translate-y-1/2 place-items-center rounded-md p-1 text-[var(--fg-subtle)] hover:text-[var(--fg)]">
                <X size={12} />
              </button>
            )}
          </div>
          {words.length > 0 ? (
            <ul aria-label="Search results" className="min-h-0 flex-1 space-y-0.5 overflow-y-auto max-sm:max-h-[50vh]">
              {results.map((result) => (
                <li key={`${result[0]}-${result[1]}`}>
                  <button type="button" onClick={() => openResult(result)} className="block w-full rounded-lg px-2.5 py-1.5 text-left hover:bg-[var(--surface-hover)]">
                    <span className="block text-[12px] text-[var(--fg)]">{result[1]}</span>
                    <span className="block text-[10.5px] text-[var(--fg-subtle)]">{SECTIONS.find((s) => s[0] === result[0])?.[1]}</span>
                  </button>
                </li>
              ))}
              {!results.length && <li role="status" className="px-2.5 py-1.5 text-[var(--fg-subtle)]">Nothing found.</li>}
            </ul>
          ) : (
            <nav aria-label="Settings sections" className="nb-no-scrollbar min-h-0 space-y-3.5 overflow-y-auto max-sm:flex max-sm:space-y-0 max-sm:overflow-x-auto">
              {NAV.map((group) => (
                <div key={group.heading} className="max-sm:shrink-0">
                  <div className="mb-1 px-2.5 text-[11px] font-semibold text-[var(--fg-subtle)] max-sm:hidden">
                    {group.heading}
                  </div>
                  <div className="space-y-0.5 max-sm:flex max-sm:space-y-0 max-sm:whitespace-nowrap">
                    {group.items.map(([id, label, Icon]) => (
                      <button
                        key={id}
                        type="button"
                        data-settings-tab={id}
                        aria-current={section === id ? "page" : undefined}
                        onClick={() => setSection(id)}
                        className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-[12.5px] font-medium transition max-sm:w-auto ${
                          section === id
                            ? "bg-[var(--accent-soft)] text-[var(--fg)]"
                            : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                        }`}
                      >
                        <Icon size={14} aria-hidden className={`shrink-0 ${section === id ? "text-[var(--accent)]" : "opacity-75"}`} />
                        <span>{label}</span>
                        {id === "updates" && pendingUpdates && (
                          <span role="img" aria-label={pendingUpdates} title={pendingUpdates} className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--accent)]" />
                        )}
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </nav>
          )}
        </aside>

        <main ref={main} className="min-w-0 flex-1 scroll-pt-16 overflow-y-auto px-6 pb-6 max-sm:px-4">
          <header className="sticky top-0 z-10 -mx-6 mb-5 border-b border-[var(--border)] bg-[var(--surface-modal)]/95 px-6 pt-4.5 pb-3 backdrop-blur-sm max-sm:-mx-4 max-sm:px-4 max-sm:pt-3">
            <div className="flex min-h-7.5 items-center gap-3">
              <h1 className="mr-auto text-base font-semibold text-[var(--fg)]">
                {SECTIONS.find((s) => s[0] === section)?.[1]}
              </h1>
              {section === "providers" && pendingUpdates && (
                <button
                  type="button"
                  onClick={() => setSection("updates")}
                  className="rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--accent)] transition hover:bg-[var(--accent-soft)]"
                >
                  {pendingUpdates}
                </button>
              )}
              {(section === "providers" || section === "local") && !editing && (
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => openEditor(section === "local" ? "local" : filter === "all" ? "frontier" : filter)}
                  className={PRIMARY}
                >
                  {section === "local" ? "Add server" : "Add provider"}
                </button>
              )}
              <button
                type="button"
                onClick={onClose}
                aria-label="Close settings"
                title="Close settings"
                className="rounded-md p-1 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              >
                <X size={16} />
              </button>
            </div>
            {error && (
              <p role="alert" className="mt-3 rounded-lg border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] break-words text-[var(--danger)]">
                {error}
              </p>
            )}
          </header>

          {section === "appearance" && (
            <div className="space-y-6">
              <section data-setting="Theme">
                <h2 id="nb-theme-heading" className="mb-3 px-1 text-[13px] font-semibold text-[var(--fg)]">Theme</h2>
                <div role="group" aria-labelledby="nb-theme-heading" className="grid grid-cols-[repeat(auto-fit,minmax(88px,1fr))] gap-2.5">
                  {themes.map((t) => (
                    <button
                      key={t.id}
                      type="button"
                      data-theme-option={t.id}
                      aria-pressed={theme === t.id}
                      onClick={() => onSelectTheme(t.id)}
                      className={`rounded-xl border p-2 text-left transition ${
                        theme === t.id
                          ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/25"
                          : "border-[var(--border)] hover:border-[var(--border-strong)]"
                      }`}
                    >
                      <div className="mb-2 h-12 overflow-hidden rounded-md border border-black/15" style={{ background: t.colors[0] }}>
                        <div className="h-3" style={{ background: t.colors[1] }} />
                        <div className="mx-2 mt-2 h-1.5 w-8 rounded" style={{ background: t.colors[2] }} />
                        <div className="mx-2 mt-1 h-1 w-11 rounded opacity-75" style={{ background: t.colors[3] }} />
                      </div>
                      <div className="flex items-center justify-between text-[11px] font-medium text-[var(--fg)]">
                        <span className="min-w-0 truncate">{t.label}</span>
                        {theme === t.id && <Check size={12} aria-hidden className="text-[var(--accent)]" />}
                      </div>
                    </button>
                  ))}
                </div>
                <OwnThemes theme={theme} onSelectTheme={onSelectTheme} />
              </section>

              <AppearanceSettings theme={theme} />

              <SettingsGroup title="Size">
                <div data-setting="Zoom" className="space-y-2.5 px-3.5 py-3">
                  <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
                    <div>
                      <div className="text-[12.5px] text-[var(--fg)]">Zoom</div>
                      <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)] touch:hidden">{keysHere("⌘+ and ⌘− to change it, ⌘0 to reset")}</div>
                    </div>
                    <div className="flex items-center gap-1.5">
                      <button type="button" aria-label="Zoom out" title="Zoom out" className={SECONDARY} onClick={() => onAdjustZoom(-0.1)}>
                        <Minus size={13} />
                      </button>
                      <button
                        type="button"
                        onClick={() => onAdjustZoom(null)}
                        className={`${SECONDARY} min-w-14 text-center tabular-nums`}
                        title="Reset zoom to 100%"
                      >
                        {Math.round(zoom * 100)}%
                      </button>
                      <button type="button" aria-label="Zoom in" title="Zoom in" className={SECONDARY} onClick={() => onAdjustZoom(0.1)}>
                        <Plus size={13} />
                      </button>
                    </div>
                  </div>
                  <ZoomSlider value={Math.round(zoom * 100)} onCommit={(percent) => onSetZoom(percent / 100)} />
                </div>
                <SettingsRow label="Panel sizes" hint="Widths of the sidebar and the side panel">
                  <button
                    type="button"
                    onClick={() => {
                      onResetLayout();
                      onNotify("Panel sizes reset");
                    }}
                    className={`${SECONDARY} inline-flex items-center gap-1.5`}
                  >
                    <RotateCcw size={12} aria-hidden /> Reset
                  </button>
                </SettingsRow>
              </SettingsGroup>

              <SettingsGroup title="Help">
                <SettingsRow label="Setup" hint="Find agents and choose a folder again">
                  <button type="button" onClick={onReplayOnboarding} className={SECONDARY}>Start</button>
                </SettingsRow>
              </SettingsGroup>
            </div>
          )}

          {section === "profiles" && (
            <ProfilesSettingsSection
              profiles={data.profiles ?? []}
              providers={data.providers}
              activeProfileId={data.active_profile_id ?? null}
              onChanged={async () => {
                await reload();
                await onChanged();
              }}
              onNotify={onNotify}
            />
          )}

          {section === "shortcuts" && <ShortcutsSection find={found} />}
          {section === "health" && <HealthSection find={found} onOpenSection={setSection} onNotify={onNotify} />}

          {section === "usage" && (
            <UsageSection
              thread={usageThread}
              find={found}
              onOpenThread={(threadId) => {
                onClose();
                window.dispatchEvent(new CustomEvent("nb-open-thread", { detail: { threadId } }));
              }}
              onOpenProviders={() => setSection("providers")}
              onNotify={onNotify}
            />
          )}

          {section === "skills" && skillsSlot}

          {section === "import" && (
            <ImportSyncSection
              onImported={async () => {
                await onChanged();
                await reload();
              }}
              onNotify={onNotify}
            />
          )}

          {section === "providers" && (
            <div className="space-y-5">
              {editing && providerEditor(null)}

              <section className={`space-y-3 p-4 ${CARD}`}>
                <div>
                  <h2 className="font-semibold text-[var(--fg)]">What agents can use</h2>
                  <p className="mt-1 text-[var(--fg-muted)]">
                    Anything you turn off leaves the model picker, and agents can't use it. Frontier Orchestrator picks one of your
                    Native providers for each message, the one with the most room left.
                  </p>
                </div>
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <span className="font-medium">Frontier Orchestrator uses</span>
                    <span role="status" className="rounded-2xl bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-medium break-words text-[var(--accent)]">
                      {orchPreview
                        ? `${formatProviderName(orchPreview.provider_id, data.providers.find((p) => p.id === orchPreview.provider_id)?.display_name)} · ${formatModelLabel(orchPreview.model)}`
                        : "Nothing yet. Add a provider under Native"}
                    </span>
                  </div>
                  <div data-setting="Local models for helpers" className="flex items-center gap-2">
                    Local models for helpers
                    <Switch label="Local models for helpers" disabled={busy} value={gov.orchestrator_local_subagents}
                      onChange={(value) => saveGovernance({ ...gov, orchestrator_local_subagents: value })} />
                  </div>
                </div>
                <div data-setting="Reasoning effort" role="group" aria-label="Reasoning effort" className="flex flex-wrap items-center gap-2 border-t border-[var(--border)] pt-3">
                  <span className="mr-1 font-medium">Reasoning effort</span>
                  {efforts.map((level) => {
                    const on = !gov.disabled_efforts.includes(level);
                    const last = on && efforts.every((other) => other === level || gov.disabled_efforts.includes(other));
                    return (
                      <button key={level} type="button" aria-pressed={on} disabled={busy || last}
                        data-effort-toggle={level}
                        title={last ? "Keep at least one on" : EFFORT_DEFAULTS[level].hint}
                        onClick={() => saveGovernance({
                          ...gov, disabled_efforts: on ? [...gov.disabled_efforts, level] : gov.disabled_efforts.filter((other) => other !== level),
                        })}
                        className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1.5 text-[11px] font-medium transition enabled:hover:border-[var(--accent)] ${on
                          ? "border-[var(--accent-soft)] bg-[var(--accent-soft)] text-[var(--fg)]"
                          : "border-[var(--border)] text-[var(--fg-muted)]"}`}>
                        {on
                          ? <Check size={13} aria-hidden className="rounded-full bg-[var(--accent)] p-0.5 text-[var(--accent-fg)]" />
                          : <span className="size-[13px] rounded-full border border-[var(--fg-subtle)]" />}
                        {EFFORT_DEFAULTS[level].label}
                      </button>
                    );
                  })}
                </div>
              </section>

              <div role="group" aria-label="Show" className="flex w-fit flex-wrap gap-1 rounded-2xl border border-[var(--border)] bg-[var(--bg)] p-1">
                {[{ id: "all" as const, label: "All", entries: providers }, ...groups].map(({ id, label, entries }) => (
                  <button key={id} type="button" aria-pressed={filter === id} onClick={() => setFilter(id)} className={segment(filter === id)}>
                    {label} <span className="ml-1 tabular-nums text-[var(--fg-muted)]">{entries.length}</span>
                  </button>
                ))}
              </div>

              {groups.filter(({ id }) => filter === "all" || filter === id).map(({ id, label, hint, icon: Icon, entries }) => (
                <section key={id} className="space-y-2">
                  <div className="px-1">
                    <h2 className="flex items-center gap-2 text-[12.5px] font-semibold tracking-[-0.01em] text-[var(--fg)]">
                      <Icon size={14} aria-hidden className="text-[var(--fg-muted)]" /> {label}
                    </h2>
                    <p className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">{hint}</p>
                  </div>
                  {list(entries, id)}
                  {id === "frontier" && <AgentShelf added={entries.map((p) => p.id)} />}
                  {!editing && <div className="px-1 pt-0.5">{quickFill(id)}</div>}
                  {id === "open_router" && routerSlot}
                </section>
              ))}
            </div>
          )}

          {section === "local" && (
            <div className="space-y-4">
              <p className="text-[11.5px] leading-relaxed text-[var(--fg-muted)]">
                Run models on your own computers with Ollama, LM Studio, llama.cpp, vLLM, MLX or any server with an
                OpenAI-compatible address. Start the server, then add it here.
              </p>
              {editing ? providerEditor("local") : quickFill("local")}
              {list(providers.filter((p) => tierOf(p) === "local" && p.provider_tier !== "orchestrator"), "local")}
            </div>
          )}

          {section === "sandbox" && <SandboxSettings harness={data.harness} busy={busy} run={run} save={(patch) => saveNow("harness", patch)} />}
          {section === "harness" && <HarnessEditor harness={data.harness} projects={projects} busy={busy} run={run} save={(patch) => saveNow("harness", patch)} />}
          {section === "harness" && (
            <div className="mt-6">
              <ShowAndTellSettings />
            </div>
          )}
          {section === "integrations" && (
            <>
              <ConnectorsPanel projects={projects} projectId={projectId} initialFocus={found} onNotify={onNotify} />
              <div className="mt-6">
                <SettingsGroup title="Memory">
                  <SettingsRow label="Programs of agents" hint="Claude subagents with the same project, account and rights work in one program, and tool servers that can work for several agents run once. Applies from the next reply on">
                    <Segmented
                      label="Programs of agents"
                      value={data.harness.share_programs === false ? "separate" : "shared"}
                      options={[["shared", "Shared"], ["separate", "One for each agent"]]}
                      onChange={(choice) => void saveNow("harness", { share_programs: choice === "shared" })}
                    />
                  </SettingsRow>
                </SettingsGroup>
              </div>
            </>
          )}
          {section === "hooks" && <HooksSettingsSection projects={projects} />}
          {section === "tailscale" && (
            <TailscaleEditor
              remoteSlot={remoteSlot}
              data={data}
              busy={busy}
              run={run}
              onError={setError}
              onStatusRefreshed={(tailscale) => put({ tailscale })}
            />
          )}
          {section === "updates" && (
            <UpdatesPanel
              updates={updates ?? null}
              onUpdated={onUpdatesChanged}
              onOpenWhatsNew={(incoming) => {
                onClose();
                onOpenWhatsNew(incoming);
              }}
              onNotify={onNotify}
              onCatalogChanged={async () => {
                setModelsByProv({});
                await onChanged();
                await reload();
              }}
            />
          )}
          {section === "notifications" && <NotificationSettings onError={setError} onSetUpPhone={() => setSection("phone")} />}
          {section === "phone" && <PhoneSetup onError={setError} onOpenNotifications={() => setSection("notifications")} />}
          {section === "company" && <CompanySettings onNotify={onNotify} />}
          {section === "privacy" && (
            <PrivacyEditor privacy={data.privacy} save={(patch) => saveNow("privacy", patch)} onNotify={onNotify} />
          )}
          {section === "privacy" && (
            <div className="mt-6">
              <StorageSettingsSection />
            </div>
          )}
        </main>
      </div>
    </div>
  );
}

type SaveNow = <K extends "harness" | "privacy">(key: K, patch: Partial<UserSettingsPayload[K]>) => void;
export type Run = (fn: () => Promise<void>, message?: string) => Promise<void>;

function HarnessEditor({
  harness,
  projects,
  busy,
  run,
  save,
}: {
  harness: HarnessConfig;
  projects: { id: string; title: string }[];
  busy: boolean;
  run: Run;
  save: (patch: Partial<HarnessConfig>) => void;
}) {
  const applyToAll = (policy: "full_bypass" | "propose", message: string) =>
    void run(async () => {
      await jsonFetch("/api/projects/apply-autonomy", { method: "POST", body: JSON.stringify({ policy }) });
    }, message);

  return (
    <div className="space-y-6">
      {BEHAVIOR.map(([title, rows]) => (
        <SettingsGroup key={title} title={title}>
          {rows.map(([key, label, hint]) => (
            <SettingsRow key={key} label={label} hint={hint}>
              <Switch label={label} value={Boolean(harness[key])} onChange={(on) => save({ [key]: on })} />
            </SettingsRow>
          ))}
          {title === "Chats" && (
            <SettingsRow
              label="Compact automatically"
              hint="Sums up older messages after a reply once a conversation reaches this much of the model's context"
            >
              {(harness.auto_compact ?? true) && (
                <select
                  aria-label="Compact automatically at"
                  value={Math.max(50, Math.min(90, harness.auto_compact_percent ?? 80))}
                  onChange={(e) => save({ auto_compact_percent: Number(e.target.value) })}
                  className={`${FIELD} tabular-nums`}
                >
                  {Array.from(
                    new Set([50, 55, 60, 65, 70, 75, 80, 85, 90, Math.max(50, Math.min(90, harness.auto_compact_percent ?? 80))]),
                  )
                    .sort((a, b) => a - b)
                    .map((n) => (
                      <option key={n} value={n}>
                        {n}%
                      </option>
                    ))}
                </select>
              )}
              <Switch
                label="Compact automatically"
                value={harness.auto_compact ?? true}
                onChange={(on) => save({ auto_compact: on })}
              />
            </SettingsRow>
          )}
          {title === "Chats" && <KeepAwakeRow harness={harness} save={save} />}
          {title === "Chats" && (
            <SettingsRow label="When you correct an agent" hint="Such as “always use pnpm”. Later chats know it too. Your memories are in the Insights panel">
              <select
                aria-label="When you correct an agent"
                value={harness.remember_corrections ?? "suggest"}
                onChange={(e) => save({ remember_corrections: e.target.value as HarnessConfig["remember_corrections"] })}
                className={FIELD}
              >
                <option value="suggest">Ask me before it is remembered</option>
                <option value="save">Remember it</option>
                <option value="off">Don't remember it</option>
              </select>
            </SettingsRow>
          )}
          {title === "Agents" && (
            <>
              <SettingsRow label="When a subscription is used up" hint="Applies to helpers and new threads whose provider NB Code picked. All other work waits">
                <Segmented
                  label="When a subscription is used up"
                  value={harness.failover_on_quota_limit ? "go_on" : "wait"}
                  options={[["wait", "Wait"], ["go_on", "Go on with another one"]]}
                  onChange={(choice) => save({ failover_on_quota_limit: choice === "go_on" })}
                />
              </SettingsRow>
              <SettingsRow label="Agents at once" hint="More of them finish sooner and use your limits faster">
                <select
                  aria-label="Agents at once"
                  value={harness.most_helpers}
                  onChange={(e) => save({ most_helpers: Number(e.target.value) })}
                  className={`${FIELD} tabular-nums`}
                >
                  <option value={0}>As many as the memory allows</option>
                  {[...Array.from({ length: 61 }, (_, i) => i + 4), 128, 256, 512, 1024, 2048, 4096].map((n) => (
                    <option key={n} value={n}>{n}</option>
                  ))}
                </select>
              </SettingsRow>
            </>
          )}
        </SettingsGroup>
      ))}
      <ThreadRulesSettings fieldClass={FIELD} />
      <SettingsGroup title="Projects">
        <SettingsRow label="Effort for new projects" hint="How long a model thinks before it answers">
          <Segmented
            label="Effort for new projects"
            value={harness.default_effort}
            options={[["low", "Low"], ["medium", "Medium"], ["high", "High"], ["xhigh", "Extra high"]]}
            onChange={(default_effort) => save({ default_effort })}
          />
        </SettingsRow>
        <SettingsRow label="Every project" hint="Changes all the projects you have now. Unsupervised agents act without asking you">
          <button
            type="button"
            disabled={busy}
            onClick={() => applyToAll("propose", "Every project is now supervised")}
            className={SECONDARY}
          >
            Ask first
          </button>
          <ConfirmButton
            label="Make every project unsupervised"
            question="Let agents act without asking, in every project?"
            confirm="Allow"
            disabled={busy}
            onConfirm={() => applyToAll("full_bypass", "Every project is now unsupervised")}
            className={`${SECONDARY} text-[var(--danger)]`}
          >
            Unsupervised
          </ConfirmButton>
        </SettingsRow>
      </SettingsGroup>
      <EnvironmentSettings projects={projects} />
    </div>
  );
}

const TEAM_COLORS: Array<[string, string]> = [
  ["#60a5fa", "Blue"],
  ["#a78bfa", "Violet"],
  ["#34d399", "Green"],
  ["#f59e0b", "Amber"],
  ["#f472b6", "Pink"],
  ["#38bdf8", "Sky"],
];

function TailscaleEditor({
  remoteSlot,
  data,
  busy,
  run,
  onError,
  onStatusRefreshed,
}: {
  remoteSlot: ReactNode;
  data: UserSettingsPayload;
  busy: boolean;
  run: Run;
  onError: (msg: string) => void;
  onStatusRefreshed: (status: TailscaleStatus) => void;
}) {
  const t = data.tailscale;
  const team: TeamConfig = data.team ?? {
    enabled: false,
    member_name: t.self_hostname || "",
    member_color: "#60a5fa",
    collision_policy: "advisory",
    share_active_claims: true,
    share_turn_receipts: true,
    auto_sync_interval_secs: 10,
    lease_ttl_secs: 900,
    execution_sovereignty: "strict_byo_seat",
  };
  const [memberName, setMemberName] = useState(team.member_name);
  const [address, setAddress] = useState("");
  const [refreshing, setRefreshing] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const reachable = t.peers.filter((p) => p.online && p.nb_code_reachable);
  // A network also has printers, servers and phones that never had NB Code.
  const known = t.peers.filter((p) => p.nb_code_reachable || p.last_synced_at);
  const others = t.peers.length - known.length;
  const defaultHost = (t.default_thread_host || data.default_thread_host || "mac").toLowerCase();

  const refresh = async () => {
    setRefreshing(true);
    onError("");
    try {
      onStatusRefreshed(await jsonFetch<TailscaleStatus>("/api/tailscale/status?refresh=1"));
    } catch (e) {
      onError(errorText(e));
    } finally {
      setRefreshing(false);
    }
  };
  const configure = (body: object, message?: string) =>
    run(async () => {
      await jsonFetch("/api/tailscale/config", { method: "PUT", body: JSON.stringify(body) });
    }, message);
  const saveTeam = (patch: Partial<TeamConfig>, message?: string) =>
    void run(async () => {
      await jsonFetch("/api/team/config", { method: "PUT", body: JSON.stringify(patch) });
    }, message);
  const saveName = () => {
    const name = memberName.trim();
    if (!name) setMemberName(team.member_name);
    else if (name !== team.member_name) saveTeam({ member_name: name }, "Name saved");
  };
  const sync = (peers: TailscalePeer[], message: string) =>
    void run(async () => {
      for (const peer of peers) {
        await jsonFetch("/api/tailscale/sync", { method: "POST", body: JSON.stringify({ peer_url: peer.nb_code_url }) });
      }
    }, message);

  return (
    <div className="space-y-6">
      <SettingsGroup>
        <SettingsRow
          label={
            <span className="flex items-center gap-2 font-medium">
              <span aria-hidden className={`size-2 rounded-full ${t.connected ? "bg-[var(--success)]" : "bg-[var(--fg-subtle)]"}`} />
              {t.connected ? "Tailscale is connected" : t.installed ? "Tailscale is not connected" : "Tailscale is not installed"}
            </span>
          }
          hint={t.connected
            ? <span className="tabular-nums">{[t.self_hostname, t.self_ip].filter(Boolean).join(" · ")}</span>
            : "Tailscale is a free app that links your own devices in a private network. NB Code uses it to reach them"}
        />
        <SettingsRow
          label="Let other devices and teammates find this one"
          hint="Shares your list of projects and who is working on what, inside your private network. Applies the next time NB Code starts"
        >
          <Switch
            label="Let other devices and teammates find this one"
            disabled={busy}
            value={t.tailscale_bind_enabled}
            onChange={(on) => void configure({ tailscale_bind_enabled: on }, "Restart NB Code to apply this")}
          />
        </SettingsRow>
      </SettingsGroup>

      {remoteSlot}

      <section data-setting="Default computer for new threads" data-default-thread-host-card="true">
        <h2 id="nb-default-machine" className="px-1 text-[13px] font-semibold text-[var(--fg)]">Default computer for new threads</h2>
        <p className="mt-0.5 mb-2 px-1 text-[11px] text-[var(--fg-subtle)]">You can still pick another one for each thread.</p>
        <div role="group" aria-labelledby="nb-default-machine" className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
          {threadMachines(t).filter((m) => m.online || m.id === defaultHost).map((machine) => {
            const selected = defaultHost === machine.id;
            const Icon = machine.isLocal ? Laptop : Monitor;
            return (
              <button
                key={machine.id}
                type="button"
                disabled={busy}
                data-default-host-option={machine.id}
                aria-pressed={selected}
                onClick={() => void configure({ default_thread_host: machine.id })}
                className={`flex items-center gap-2.5 rounded-xl border px-3 py-2 text-left transition ${
                  selected
                    ? "border-[var(--accent)] bg-[var(--accent-soft)]"
                    : "border-[var(--border)] bg-[var(--surface)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]"
                }`}
              >
                <Icon size={14} aria-hidden className={`shrink-0 ${selected ? "text-[var(--accent)]" : "text-[var(--fg-subtle)]"}`} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-[12px] font-medium text-[var(--fg)]">{machine.label}</span>
                  <span className="block text-[10.5px] text-[var(--fg-muted)]">
                    {machine.isLocal ? "Where NB Code runs" : `${machine.os} · ${machine.online ? "Online" : "Offline"}`}
                  </span>
                </span>
                {selected && <Check size={13} aria-hidden className="shrink-0 text-[var(--accent)]" />}
              </button>
            );
          })}
        </div>
      </section>

      <SettingsGroup
        title="Other devices"
        hint="Sync shares the list of projects, where each one is stored, and connectors, in both directions. Your files and chats stay where they are."
        action={
          <div className="flex items-center gap-1.5">
            <button type="button" disabled={busy || refreshing} onClick={() => void refresh()} className={`${QUIET} inline-flex items-center gap-1`}>
              <RefreshCw size={12} aria-hidden className={refreshing ? "animate-spin" : ""} /> Refresh
            </button>
            {reachable.length > 1 && (
              <button type="button" disabled={busy} onClick={() => sync(reachable, `Synced ${reachable.length} devices`)} className={SECONDARY}>
                Sync all
              </button>
            )}
          </div>
        }
      >
        {(showAll ? t.peers : known).map((p) => (
          <SettingsRow
            key={p.nb_code_url}
            label={<span className="font-medium">{p.hostname}</span>}
            hint={
              <span className="tabular-nums">
                {[
                  p.nb_code_reachable ? "NB Code is running" : p.online ? "Online, but NB Code does not answer" : "Offline",
                  p.tailscale_ip,
                  p.last_synced_at && `Synced ${new Date(p.last_synced_at).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}`,
                ].filter(Boolean).join(" · ")}
              </span>
            }
          >
            {p.nb_code_reachable && (
              <button type="button" disabled={busy} aria-label={`Sync ${p.hostname}`} onClick={() => sync([p], `Synced ${p.hostname}`)} className={SECONDARY}>
                Sync
              </button>
            )}
          </SettingsRow>
        ))}
        {!t.peers.length && <p className="px-3.5 py-3 text-[11.5px] text-[var(--fg-subtle)]">No other devices found.</p>}
        {others > 0 && (
          <button
            type="button"
            aria-expanded={showAll}
            onClick={() => setShowAll(!showAll)}
            className="flex w-full items-center gap-1.5 px-3.5 py-2.5 text-left text-[11.5px] text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
          >
            <ChevronRight size={12} aria-hidden className={`transition-transform ${showAll ? "rotate-90" : ""}`} />
            {`${others} ${others === 1 ? "device" : "devices"} without NB Code`}
          </button>
        )}
        {t.manual_peers.map((peer) => (
          <SettingsRow key={peer} label={<span className="font-mono text-[11.5px]">{peer}</span>} hint="Added by you">
            <ConfirmButton
              label={`Remove ${peer}`}
              question="Remove it?"
              disabled={busy}
              onConfirm={() => void configure({ manual_peers: t.manual_peers.filter((other) => other !== peer) })}
              className={REMOVE}
            >
              <Trash2 size={13} aria-hidden />
            </ConfirmButton>
          </SettingsRow>
        ))}
        <form
          className="flex gap-2 px-3.5 py-2.5"
          onSubmit={(e) => {
            e.preventDefault();
            const peer = address.trim();
            if (peer) void configure({ manual_peers: [...t.manual_peers.filter((other) => other !== peer), peer] }, "Device added").then(() => setAddress(""));
          }}
        >
          <input
            aria-label="Address of another device"
            value={address}
            onChange={(e) => setAddress(e.target.value)}
            placeholder="Add a device by address, like 100.64.0.5:7337"
            spellCheck={false}
            autoCapitalize="off"
            className={`${FIELD} flex-1`}
          />
          <button type="submit" disabled={busy || !address.trim()} className={SECONDARY}>Add</button>
        </form>
      </SettingsGroup>

      <div data-team-mesh-settings-card="true">
        <SettingsGroup title="Team" hint="Teammates in your private network see which branches and files you are working on. They can't run anything here.">
          <SettingsRow label="Team presence" hint="See who is working on what">
            <Switch label="Team presence" disabled={busy} value={team.enabled} onChange={(enabled) => saveTeam({ enabled })} />
          </SettingsRow>
          {team.enabled && (
            <>
              <SettingsRow label="Your name">
                <input
                  aria-label="Your name"
                  value={memberName}
                  onChange={(e) => setMemberName(e.target.value)}
                  onBlur={saveName}
                  onKeyDown={(e) => e.key === "Enter" && saveName()}
                  className={`${FIELD} w-44`}
                />
              </SettingsRow>
              <SettingsRow label="Your color">
                <div role="group" aria-label="Your color" className="flex flex-wrap justify-end gap-2">
                  {TEAM_COLORS.map(([hex, name]) => (
                    <button
                      key={hex}
                      type="button"
                      aria-label={name}
                      title={name}
                      aria-pressed={team.member_color === hex}
                      disabled={busy}
                      onClick={() => saveTeam({ member_color: hex })}
                      className="grid size-6 place-items-center rounded-full text-black"
                      style={{ backgroundColor: hex }}
                    >
                      {team.member_color === hex && <Check size={13} strokeWidth={3} aria-hidden />}
                    </button>
                  ))}
                </div>
              </SettingsRow>
              <SettingsRow label="When a teammate is editing the same file" hint="What your agents do">
                <Segmented
                  label="When a teammate is editing the same file"
                  value={team.collision_policy}
                  options={[["advisory", "Warn me"], ["strict_approval", "Ask first"]]}
                  disabled={busy}
                  onChange={(collision_policy) => saveTeam({ collision_policy })}
                />
              </SettingsRow>
              <SettingsRow label="Share what I'm editing" hint="Branch and file names. They disappear on their own when you stop">
                <Switch label="Share what I'm editing" disabled={busy} value={team.share_active_claims} onChange={(share_active_claims) => saveTeam({ share_active_claims })} />
              </SettingsRow>
              <SettingsRow label="Share summaries of finished work" hint="Never the conversation itself">
                <Switch label="Share summaries of finished work" disabled={busy} value={team.share_turn_receipts} onChange={(share_turn_receipts) => saveTeam({ share_turn_receipts })} />
              </SettingsRow>
            </>
          )}
        </SettingsGroup>
      </div>
    </div>
  );
}

interface TrainingStatus {
  local_dir: string;
  destination?: "local" | "folder" | "rclone";
  upload_enabled?: boolean;
  rclone_available: boolean;
  rclone_remotes?: string[];
  total_records?: number;
  synced_records?: number;
  pending_records?: number;
  last_sync_at?: string | null;
  last_sync_ok?: boolean;
  last_message?: string | null;
}

type Destination = "local" | "folder" | "rclone";

function currentDestination(privacy: PrivacyConfig): Destination {
  if (privacy.training_destination === "folder" || privacy.training_destination === "rclone" || privacy.training_destination === "local") {
    return privacy.training_destination;
  }
  return privacy.google_drive_sync_enabled ? "rclone" : "local";
}

function PrivacyEditor({
  privacy,
  save,
  onNotify,
}: {
  privacy: PrivacyConfig;
  save: (patch: Partial<PrivacyConfig>) => void;
  onNotify: (msg: string) => void;
}) {
  const destination = currentDestination(privacy);
  const [remote, setRemote] = useState(privacy.rclone_remote);
  const [folder, setFolder] = useState(privacy.local_export_folder ?? "");
  const [training, setTraining] = useState<TrainingStatus | null>(null);
  const [copying, setCopying] = useState(false);
  const [copyError, setCopyError] = useState("");
  // Another place has its own count of what is still to come.
  useEffect(() => {
    jsonFetch<TrainingStatus>("/api/training/status").then(setTraining, () => {});
  }, [destination, privacy.rclone_remote, privacy.local_export_folder]);
  const saveRemote = (next = remote) => {
    const trimmed = next.trim();
    if (trimmed !== privacy.rclone_remote) save({ rclone_remote: trimmed });
  };
  const saveFolder = () => {
    const trimmed = folder.trim();
    if (trimmed !== (privacy.local_export_folder ?? "")) save({ local_export_folder: trimmed });
  };
  const pickDestination = (next: Destination) => {
    save({ training_destination: next, google_drive_sync_enabled: next === "rclone" });
  };
  const copyNow = async () => {
    setCopying(true);
    setCopyError("");
    try {
      const updated = await api.syncDrive();
      setTraining(updated);
      if (updated.last_sync_ok) onNotify(updated.last_message ?? "Copied");
    } catch (e) {
      setCopyError(errorText(e));
    } finally {
      setCopying(false);
    }
  };
  const remotes = training?.rclone_remotes ?? [];
  const warning =
    destination === "rclone"
      ? training?.rclone_available === false
        ? "Install rclone and connect it to your Drive first."
        : !remote.trim()
          ? "Enter a folder to start copying."
          : ""
      : destination === "folder" && !folder.trim()
        ? "Enter a folder to start copying."
        : "";
  const saved = training?.total_records ?? 0;
  const count = `${saved.toLocaleString()} ${saved === 1 ? "reply" : "replies"} saved`;
  const problem = copyError || (training?.last_sync_ok === false && training.last_message) || "";
  const lastCopy = training?.last_sync_at ? `${training.last_message ?? "Copied"} · ${new Date(training.last_sync_at).toLocaleString()}` : undefined;

  return (
    <div className="space-y-6">
      <p className="flex items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/70 px-3.5 py-3 text-[12.5px] text-[var(--fg)]">
        <ShieldCheck size={15} aria-hidden className="shrink-0 text-[var(--success)]" />
        NB Code sends no usage data and needs no account.
      </p>

      <SecretsEditor onNotify={onNotify} />

      <SettingsGroup title="Training data">
        <SettingsRow
          label="Save chats for training"
          hint={`Keeps a copy of your messages, the replies and tool results in ${training?.local_dir ?? "a folder"} on this computer. Known kinds of keys and passwords are removed first.`}
        >
          <Switch label="Save chats for training" value={privacy.local_training_capture} onChange={(on) => save({ local_training_capture: on })} />
        </SettingsRow>
        <SettingsRow
          label="Where copies go"
          hint={destination === "local" ? "They stay in that folder." : "New ones are copied every 30 minutes. Nothing is ever deleted there."}
        >
          <Segmented
            label="Where copies go"
            value={destination}
            onChange={(value) => pickDestination(value)}
            options={[
              ["local", "This computer"],
              ["folder", "A folder"],
              ["rclone", "Google Drive or cloud"],
            ]}
          />
        </SettingsRow>
        {destination === "folder" && (
          <div className="px-3.5 py-3">
            <Field
              label="Folder"
              value={folder}
              placeholder="/Volumes/Backup/nb-code"
              spellCheck={false}
              autoCapitalize="off"
              onChange={(e) => setFolder(e.target.value)}
              onBlur={saveFolder}
              onKeyDown={(e) => e.key === "Enter" && saveFolder()}
            />
            <p className="mt-1 text-[11px] text-[var(--fg-muted)]">
              This can be on another drive, or in a folder that Google Drive, Dropbox or iCloud keeps in sync.
            </p>
            {warning && <p role="status" className="mt-1 text-[11px] text-[var(--warning)]">{warning}</p>}
          </div>
        )}
        {destination === "rclone" && (
          <div className="space-y-2 px-3.5 py-3">
            <Field
              label="Folder there"
              value={remote}
              placeholder="gdrive:nb-code/training"
              spellCheck={false}
              autoCapitalize="off"
              onChange={(e) => setRemote(e.target.value)}
              onBlur={() => saveRemote()}
              onKeyDown={(e) => e.key === "Enter" && saveRemote()}
            />
            {remotes.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                <span className="text-[var(--fg-muted)]">Set up in rclone:</span>
                {remotes.map((name) => (
                  <button
                    key={name}
                    type="button"
                    aria-label={`Copy to ${name}nb-code/training`}
                    onClick={() => {
                      const next = `${name}nb-code/training`;
                      setRemote(next);
                      saveRemote(next);
                    }}
                    className="rounded-md border border-[var(--border)] px-2 py-1 font-mono text-[var(--fg)] hover:bg-[var(--surface-elevated)]"
                  >
                    {name}
                  </button>
                ))}
              </div>
            )}
            {warning && <p role="status" className="text-[11px] text-[var(--warning)]">{warning}</p>}
          </div>
        )}
        {training && (
          <SettingsRow label={destination === "local" ? count : `${count}, ${(training.pending_records ?? 0).toLocaleString()} still to copy`} hint={problem ? undefined : lastCopy}>
            {destination !== "local" && (
              <button type="button" disabled={!!warning || copying} onClick={() => void copyNow()} className={SECONDARY}>
                {copying ? "Copying…" : "Copy now"}
              </button>
            )}
          </SettingsRow>
        )}
        {problem && <p role="alert" className="px-3.5 py-3 text-[11px] text-[var(--danger)]">{problem}</p>}
      </SettingsGroup>
    </div>
  );
}

const emptySecret = { label: "", service: "", account: "", env_var: "", secret: "" };

/** Shows the names of the saved secrets. Their values never reach the page. */
function SecretsEditor({ onNotify }: { onNotify: (msg: string) => void }) {
  const [entries, setEntries] = useState<KeychainEntrySummary[] | null>(null);
  const [store, setStore] = useState("this computer's keychain");
  const [error, setError] = useState("");
  const [working, setWorking] = useState<string | null>(null);
  const [checked, setChecked] = useState<Record<string, KeychainVerifyResult>>({});
  const [adding, setAdding] = useState(false);
  const [draft, setDraft] = useState(emptySecret);
  const [visible, setVisible] = useState(false);
  const field = (key: keyof typeof emptySecret) => ({
    value: draft[key],
    spellCheck: false,
    autoCapitalize: "off",
    onChange: (e: React.ChangeEvent<HTMLInputElement>) => setDraft((prev) => ({ ...prev, [key]: e.target.value })),
  });

  const load = async () => {
    const res = await api.secretsList();
    setEntries(res.entries ?? []);
    if (res.store) setStore(res.store);
  };
  const act = async (key: string, fn: () => Promise<void>) => {
    setWorking(key);
    setError("");
    try {
      await fn();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setWorking(null);
    }
  };
  useEffect(() => void act("list", load), []);

  const closeForm = () => {
    setAdding(false);
    setVisible(false);
    setDraft(emptySecret);
  };
  const add = () =>
    act("add", async () => {
      const name = draft.label.trim() || draft.service.trim();
      await api.secretStore({
        service: draft.service.trim(),
        account: draft.account.trim() || "default",
        secret: draft.secret.trim(),
        label: name,
        env_var: draft.env_var.trim() || undefined,
      });
      closeForm();
      onNotify(`${name} saved`);
      await load();
    });

  return (
    <div data-keychain-vault-card="true">
      <SettingsGroup
        title="Secrets"
        hint={`Passwords and keys your agents may use. They are saved in ${store}. NB Code shows their names, never their values.`}
        action={!adding && <button type="button" onClick={() => setAdding(true)} className={SECONDARY}>Add secret</button>}
      >
        {error && <p role="alert" className="px-3.5 py-2.5 text-[11.5px] break-words text-[var(--danger)]">{error}</p>}
        {adding && (
          <form
            aria-label="Add secret"
            onSubmit={(e) => {
              e.preventDefault();
              void add();
            }}
            className="space-y-3 px-3.5 py-3"
          >
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field label="Name" autoFocus placeholder="Cloudflare token" {...field("label")} />
              <Field label="Service" required placeholder="cloudflare" hint="What agents ask for it by" {...field("service")} />
              <Field label="Account (optional)" placeholder="default" {...field("account")} />
              <Field label="Environment variable (optional)" placeholder="CLOUDFLARE_API_TOKEN" {...field("env_var")} />
              <div className="relative col-span-full">
                <Field label="Secret" required type={visible ? "text" : "password"} autoComplete="off" {...field("secret")} />
                <button
                  type="button"
                  aria-label={visible ? "Hide the secret" : "Show the secret"}
                  title={visible ? "Hide the secret" : "Show the secret"}
                  onClick={() => setVisible(!visible)}
                  className="absolute right-1 bottom-1 grid size-6 place-items-center rounded-md bg-[var(--bg)] text-[var(--fg-subtle)] hover:text-[var(--fg)]"
                >
                  {visible ? <EyeOff size={13} /> : <Eye size={13} />}
                </button>
              </div>
            </div>
            <div className="flex justify-end gap-2">
              <button type="button" data-escape disabled={working === "add"} onClick={closeForm} className={QUIET}>Cancel</button>
              <button type="submit" disabled={working === "add"} className={PRIMARY}>{working === "add" ? "Saving…" : "Save"}</button>
            </div>
          </form>
        )}
        {!entries && !error && <p role="status" className="px-3.5 py-3 text-[11.5px] text-[var(--fg-subtle)]">Loading…</p>}
        {entries?.length === 0 && !adding && (
          <p className="px-3.5 py-3 text-[11.5px] text-[var(--fg-subtle)]">No secrets yet. Add one, or let an agent ask you for one.</p>
        )}
        {entries?.map((entry) => {
          const key = `${entry.service}::${entry.account}`;
          const name = entry.label || entry.service;
          const result = checked[key];
          const stored = result?.stored ?? entry.stored;
          return (
            <SettingsRow
              key={key}
              label={
                <span className="flex flex-wrap items-center gap-1.5">
                  <span className="font-medium">{name}</span>
                  {!stored && <span className="rounded-full bg-[var(--warning)]/12 px-2 py-0.5 text-[10px] font-medium text-[var(--warning)]">Missing</span>}
                  {entry.env_var && <span className="font-mono text-[10.5px] text-[var(--fg-muted)]">{entry.env_var}</span>}
                </span>
              }
              hint={
                <>
                  {entry.service}{entry.account && entry.account !== "default" && ` · ${entry.account}`}
                  <span role="status">{result && (result.stored ? " · Found" : " · Not found")}</span>
                </>
              }
            >
              <button
                type="button"
                disabled={working !== null}
                aria-label={`Check ${name}`}
                onClick={() => void act(key, async () => {
                  const res = await api.secretVerify(entry.service, entry.account);
                  setChecked((prev) => ({ ...prev, [key]: res }));
                })}
                className={QUIET}
              >
                Check
              </button>
              <ConfirmButton
                label={`Delete ${name}`}
                question="Delete it?"
                confirm="Delete"
                disabled={working !== null}
                onConfirm={() => void act(key, async () => {
                  await api.secretDelete(entry.service, entry.account);
                  onNotify(`${name} deleted`);
                  await load();
                })}
                className={REMOVE}
              >
                <Trash2 size={13} aria-hidden />
              </ConfirmButton>
            </SettingsRow>
          );
        })}
      </SettingsGroup>
    </div>
  );
}

const count = (n: number, one: string) => `${n.toLocaleString()} ${one}${n === 1 ? "" : "s"}`;

function ImportSyncSection({
  onImported,
  onNotify,
}: {
  onImported: () => Promise<void>;
  onNotify: (msg: string) => void;
}) {
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [loading, setLoading] = useState(true);
  const [running, setRunning] = useState(false);
  const [report, setReport] = useState<FullImportReport | null>(null);
  const [error, setError] = useState("");
  const [wanted, setWanted] = useState({ projects: true, chats: true, mcps: true, subscriptions: true });
  const [dedupe, setDedupe] = useState(true);
  const [maxChats, setMaxChats] = useState(12);
  const [browserProfile, setBrowserProfile] = useState("nb-default");
  const [showConnectors, setShowConnectors] = useState(false);
  const [probing, setProbing] = useState<string | null>(null);
  const [probes, setProbes] = useState<Record<string, McpProbeResult>>({});

  const scan = async () => {
    setLoading(true);
    setError("");
    try {
      const found = await api.importPreview();
      setPreview(found);
      setBrowserProfile(found.active_browser_profile_id || "nb-default");
    } catch (e) {
      setError(errorText(e));
    } finally {
      setLoading(false);
    }
  };
  useEffect(() => void scan(), []);

  const importNow = async () => {
    setRunning(true);
    setError("");
    try {
      const { report } = await api.importRun({
        ...wanted,
        deduplicate_projects: wanted.projects && dedupe,
        max_chats_per_project: maxChats,
        browser_profile_id: browserProfile,
      });
      setReport(report);
      await onImported();
      await scan();
      onNotify("Import complete");
    } catch (e) {
      setError(errorText(e));
    } finally {
      setRunning(false);
    }
  };

  const toggleConnector = async (name: string, enabled: boolean) => {
    setError("");
    try {
      await api.mcpToggle(name, enabled);
      setPreview((prev) => prev && {
        ...prev,
        mcps_discovered: prev.mcps_discovered.map((m) => (m.name === name ? { ...m, enabled } : m)),
      });
    } catch (e) {
      setError(errorText(e));
    }
  };

  const testConnector = async (name: string) => {
    setProbing(name);
    setError("");
    try {
      const result = await api.mcpProbe(name);
      setProbes((prev) => ({ ...prev, [name]: result }));
    } catch (e) {
      setError(errorText(e));
    } finally {
      setProbing(null);
    }
  };

  const alert = error && (
    <p role="alert" className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] break-words text-[var(--danger)]">
      {error}
    </p>
  );
  const rescan = (
    <button type="button" disabled={loading || running} onClick={() => void scan()} className={`${SECONDARY} inline-flex items-center gap-1.5`}>
      <RefreshCw size={12} aria-hidden className={loading ? "animate-spin" : ""} /> Look again
    </button>
  );

  if (!preview) {
    return (
      <div className="space-y-3">
        {alert}
        {loading ? (
          <p role="status" className="flex items-center gap-2 text-[12px] text-[var(--fg-muted)]">
            <Loader2 size={14} aria-hidden className="animate-spin text-[var(--accent)]" />
            Looking for T3 Code, Claude, Codex and Cursor…
          </p>
        ) : rescan}
      </div>
    );
  }

  const rows: Array<[keyof typeof wanted, string, string, number]> = [
    ["projects", "Projects", `${count(preview.projects_available, "project")} from T3 Code, with their pinned order`, preview.projects_available],
    ["chats", "Chats", `${count(preview.chats_available, "chat")} from T3 Code`, preview.chats_available],
    ["mcps", "Connectors", `${count(preview.mcps_discovered.length, "connector")} from T3 Code, Claude, Codex and Cursor`, preview.mcps_discovered.length],
    ["subscriptions", "Subscriptions", `${count(preview.subscriptions_discovered.length, "account")} your tools are signed in to`, preview.subscriptions_discovered.length],
  ];
  const nothing = rows.every(([, , , found]) => found === 0);

  return (
    <div className="space-y-5">
      {alert}
      {report && (
        <div role="status" className="rounded-xl border border-[var(--success)]/40 bg-[var(--success)]/10 px-3.5 py-2.5 text-[11.5px] text-[var(--fg)]">
          <span className="flex items-center gap-1.5 font-medium"><Check size={13} aria-hidden className="text-[var(--success)]" /> Import complete</span>
          <span className="tabular-nums text-[var(--fg-muted)]">
            {[
              report.projects && count(report.projects.imported, "project"),
              report.projects?.skipped_missing_root ? `${count(report.projects.skipped_missing_root, "project")} skipped, because the folder is gone` : "",
              report.chats && `${count(report.chats.threads_imported, "new chat")} with ${count(report.chats.messages_imported, "message")}`,
              wanted.mcps && count(report.mcps_imported, "connector"),
              wanted.subscriptions && count(report.subscriptions_synced, "subscription"),
            ].filter(Boolean).join(" · ")}
          </span>
        </div>
      )}
      {nothing ? (
        <p className="rounded-xl border border-dashed border-[var(--border-strong)] px-3.5 py-6 text-center text-[12px] text-[var(--fg-muted)]">
          Nothing to import. NB Code looked for T3 Code, Claude, Codex and Cursor on this computer.
        </p>
      ) : (
        <SettingsGroup title="What to import" hint="Your other apps keep everything. NB Code only copies it.">
          {rows.map(([key, label, hint, found]) => (
            <SettingsRow key={key} label={label} hint={<span className="tabular-nums">{hint}</span>}>
              {key === "chats" && wanted.chats && found > 0 && (
                <select
                  aria-label="How many chats of each project"
                  value={maxChats}
                  onChange={(e) => setMaxChats(Number(e.target.value))}
                  className={`${FIELD} tabular-nums`}
                >
                  {[8, 12, 25, 50].map((n) => <option key={n} value={n}>Last {n} of each project</option>)}
                </select>
              )}
              {key === "mcps" && found > 0 && (
                <button type="button" aria-expanded={showConnectors} onClick={() => setShowConnectors(!showConnectors)} className={`${QUIET} inline-flex items-center gap-1`}>
                  {showConnectors ? <ChevronDown size={12} aria-hidden /> : <ChevronRight size={12} aria-hidden />} Show
                </button>
              )}
              <Switch label={`Import ${label.toLowerCase()}`} disabled={!found} value={wanted[key] && found > 0} onChange={(on) => setWanted((prev) => ({ ...prev, [key]: on }))} />
            </SettingsRow>
          ))}
          {wanted.projects && preview.projects_available > 0 && (
            <SettingsRow label="Combine copies of the same project" hint="Folders that share a repository become one project">
              <Switch label="Combine copies of the same project" value={dedupe} onChange={setDedupe} />
            </SettingsRow>
          )}
        </SettingsGroup>
      )}
      {showConnectors && (
        <SettingsGroup title="Connectors that were found">
          {preview.mcps_discovered.map((m) => (
            <SettingsRow
              key={m.name}
              label={m.name}
              hint={<>{m.sources.join(", ")}<span role="status">{probes[m.name] && ` · ${probes[m.name].message}`}</span></>}
            >
              <button type="button" disabled={probing !== null} aria-label={`Test ${m.name}`} onClick={() => void testConnector(m.name)} className={QUIET}>
                {probing === m.name ? "Testing…" : "Test"}
              </button>
              <Switch label={m.name} value={m.enabled} onChange={(on) => void toggleConnector(m.name, on)} />
            </SettingsRow>
          ))}
        </SettingsGroup>
      )}
      {preview.browser_profiles.length > 1 && (
        <SettingsGroup title="Browser profile" hint="The signed-in sites that the built-in browser starts with.">
          {preview.browser_profiles.map((bp) => (
            <label key={bp.id} className="flex cursor-pointer items-center gap-3 px-3.5 py-2.5">
              <input type="radio" name="settings-browser-profile" checked={browserProfile === bp.id} onChange={() => setBrowserProfile(bp.id)} className="accent-[var(--accent)]" />
              <span className="min-w-0">
                <span className="block text-[12.5px] text-[var(--fg)]">{bp.name}</span>
                <span className="block truncate font-mono text-[10.5px] text-[var(--fg-subtle)]">{bp.path}</span>
              </span>
            </label>
          ))}
        </SettingsGroup>
      )}
      <div className="flex items-center justify-between">
        {rescan}
        <button type="button" disabled={running || loading || nothing || !Object.values(wanted).some(Boolean)} onClick={() => void importNow()} className={PRIMARY}>
          {running ? "Importing…" : "Import"}
        </button>
      </div>
    </div>
  );
}
