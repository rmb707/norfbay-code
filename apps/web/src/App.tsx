import { DeviceRequest, devicesChanged } from "./notices/Devices";
import { REVIEWS_CHANGED } from "./review/aiReview";
import {
  lazy, memo, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState, type ReactNode,
} from "react";
import {
  Bot,
  Brain,
  CheckCircle2,
  ChevronRight,
  CloudUpload,
  Compass,
  CornerDownLeft,
  Database,
  GitBranch,
  GitFork,
  KeyRound,
  Loader2,
  Lock,
  PanelLeft,
  PanelRight,
  Play,
  RefreshCw,
  PencilLine,
  RotateCcw,
  Shuffle,
  Send,
  ShieldAlert,
  Target,
  Users,
  X,
} from "lucide-react";
import type { ActionRun } from "./actions/actions";
import { ActionsHost } from "./actions/ActionsHost";
import { api, ApiError, errorText, inPlaceOf, jsonFetch, type SidebarSettings, type WorkspaceTree } from "./api";
import type { BrowserTask } from "./components/BrowserPane";
import type { BtwSideItem } from "./components/BtwSideCard";
import { RewindDialog } from "./components/CheckpointRewindBar";
import { deleteProject } from "./components/DeleteForGood";
import { LoseAnyway, orLose } from "./components/LoseAnyway";
import { EditFromHere } from "./components/EditFromHere";
import { SelectionBar } from "./components/SelectionBar";
import { SentMessage } from "./components/SentMessage";
import { TryAgain } from "./components/TryAgain";
import { copyText as copyToClipboard } from "./components/CopyButton";
import { CommandPalette } from "./components/CommandPalette";
import { uncover } from "./components/FullWindow";
import { inAPause } from "./hooks/useModalDialog";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { installAppUpdate } from "./appUpdate";
import { openAgents, useShownAgent } from "./codingAgents";
import { installBuildAutoRefresh } from "./buildAutoRefresh";
import {
  MAX_SPLIT_PANES,
  buildDeepLink,
  hostWindow,
  landingThread,
  openInMainWindow,
  parseDeepLink,
  splitIds,
  threadUrl,
  windowIsWatched,
  type LinkPanel,
  type OpenThreadRequest,
} from "./deepLinks";
import { keepAddress, openAddress } from "./backButton";
import { watchEscapeLayers } from "./escapeLayers";
import { openEventSocket } from "./eventSocket";
import {
  applyEvent,
  partialTurn,
  turnFromSnapshot,
  turnOnScreen,
  type StreamingTurn,
} from "./liveTurn";
import { KEYS, MAC } from "./shortcuts";
import { showTheme } from "./appearance/look";
import { runningThreads } from "./threadStatus";
import { loadShortcuts } from "./keyboard/keys";
import { useKeyboard } from "./keyboard/listen";
import { isPutOff } from "./snooze";
import { PaneHeader } from "./components/PaneHeader";
import { SplitView } from "./components/SplitView";
import {
  STEER_MARKER_RE,
  STOP_MARKER_RE,
  firstLine,
  hasOlderMessages,
  loadOlderPage,
  loadWholeThread,
  mergeThreadState,
  prependPage,
  withMessage,
  writtenByPerson,
} from "./threadTimeline";
import { ComposerDock, type ComposerContextStats, type WorkspaceMode } from "./components/ComposerDock";
import { GoalDivider, GoalLine } from "./components/Goal";
import { actOnGoal, goalCommand } from "./composer/goal";
import { ApprovalReason, approvedCall } from "./components/ApprovalReason";
import { BackgroundWork } from "./composer/BackgroundWork";
import { QueuedMessages } from "./composer/QueuedMessages";
import { UnsentMessages } from "./composer/UnsentMessages";
import { threadAsKept, treeAsKept } from "./keptState";
import { arrived, dropUnsent, sendOrKeep, startOutbox, useUnsent, type Once, type Unsent } from "./outbox";
import { hasContent, isFromAgent, shortMessage, toDraft } from "./composer/message";
import { quote, selectedInReply } from "./composer/quotes";
import type { ModelRoute } from "./modelChoices";
import { addToDraft, editInBox, moveDraft } from "./composer/useDraft";
import { useQuotes } from "./composer/useQuotes";
import { useSuggestion } from "./composer/useSuggestion";
import { keepsSizeToItself, makesOwnRoom, savedContext } from "./contextSize";
import { exceedsWindow, windowSizes } from "./contextWindows";
import { GlobalSearchModal } from "./components/GlobalSearchModal";
import { NoProjectStage } from "./components/NoProjectStage";
import type { NewProjectMode } from "./components/CreateProjectModal";
import { LedPanel } from "./components/LedPanel";
import { FlowLines } from "./components/master/FlowLines";
import type { ModelCatalog } from "./components/ModelRouteSelect";
import type { ProjectRowHandlers } from "./components/SidebarProject";
import { LiveActivityPill } from "./components/LiveActivityPill";
import { pendingUpdatesLabel } from "./components/SettingsRows";
import { threadMachines, type Machine } from "./machines";
import { SidePanelHeader, type SidePanelView } from "./components/SidePanelHeader";
import { AnswerDraft, MarkdownView, WorkspaceRoot } from "./components/MarkdownView";
import { MasterBoardStrip } from "./components/MasterBoardStrip";
import { PathBreadcrumb } from "./components/PathBreadcrumb";
import { ProjectHomeStage } from "./components/ProjectHomeStage";
import { ProjectIcon } from "./components/ProjectIcon";
import { Notices, type Toast } from "./components/Notices";
import { useOrganizeThreads } from "./hooks/useOrganizeThreads";
import { ProjectIconModal } from "./components/ProjectIconModal";
import { ShortcutSheet } from "./components/ShortcutSheet";
import { CopyButton } from "./components/CopyButton";
import { TurnFailureNotice, type Waiting } from "./components/TurnFailureNotice";
import { UnsavedNotice } from "./components/UnsavedNotice";
import { readTurnMeta, splitTurnFailure, type TurnFix } from "./turnFailure";
import { SHOWN_AT_FIRST, useShownPart } from "./hooks/useShownPart";
import { useNearScreen, useTimelineScroll } from "./hooks/useTimelineScroll";
import { BetweenReplies, SummaryDivider } from "./components/SummaryDivider";
import { extractQuestionsFromMessage } from "./composer/questions";
import type { OpenQuestion } from "./composer/useQuestion";
import { ResizeHandle } from "./components/ResizeHandle";
import type { SettingsSection } from "./components/SettingsModal";
import { OpenLine } from "./components/openLine";
import { isHostedWebOrigin, isOnThisComputer, WALLET_CHANGED } from "./daemonTransport";
import { Sidebar } from "./components/Sidebar";
import { SubagentList, SubagentPanel } from "./components/SubagentPanel";
import { ROLES } from "./crew/roles";
import { callInto, callsCrew, crewMovedOn, linkCalls, loadCrew, showCrewForm, useCrewForm, type AgentName } from "./crew/crew";
import { DraftNote } from "./crew/DraftNote";
import { CrewAtWork, CrewReply } from "./crew/CrewReply";
import { ThreadFindBar } from "./components/ThreadFindBar";
import { ON_BOAT } from "./components/BoatPlace";
import { chooseEnvironment, environmentChanged, environmentOf, type Environment } from "./components/EnvironmentPicker";
import { DiscardWorktreeDialog, PlaceBar, ThreadWorktreeBar, type ThreadWorktreeStatus } from "./components/ThreadWorktreeBar";
import { TimelineMinimap } from "./components/TimelineMinimap";
import { RunNote } from "./actions/RunNote";
import { useSettingUp } from "./actions/settingUp";
import { AutomationNote } from "./automations/AutomationNote";
import { UpdateNote } from "./components/UpdateNote";
import { ThreadHostChip, type ThreadHostChoice } from "./components/ThreadHost";
import { TitleMenu } from "./components/TitleMenu";
import { PullRequestChip } from "./pulls/PullRequestChip";
import { PullRequestNote } from "./pulls/PullRequestNote";
import { openPullRequest, pickedPullIn, type ListTab, type PickedPull, type ToOpen } from "./pulls/pulls";
import { useThreadPulls } from "./pulls/useThreadPulls";
import { Tooltip } from "./components/Tooltip";
import {
  VoiceReadbackButton,
  speakMessageText,
  stopVoiceReadback,
} from "./components/VoiceReadbackButton";
import { WorkActivityRail } from "./components/WorkActivityRail";
import { TurnActivity } from "./components/WorkLog";
import { doingNow, draftWords, SUMS_UP } from "./components/WorkStep";
import { foldsThoughts, isWentOn, replyParts, rowsOf, told } from "./workLog";
import type { Place } from "./files/fileApi";
import { closeLarge, largeNow, openFile, openLarge, useLarge, type FileTarget, type LargeFile } from "./files/openFiles";
import type { GlobalSearchHit, Goal, RewindMode, TurnCheckpoint } from "./types";
import { PlanCard, type PlanStep, type PlanStepStatus, type ThreadPlan } from "./components/PlanCard";
import type { ArenaMatrix } from "./components/CompareArena";

/** How long a list of models is good for before opening the picker asks for it again. */
const MODELS_FRESH_MS = 5 * 60_000;

/** Keeps the page marked as loading while a side panel's code arrives. */
const PANEL_LOADING = <p data-nb-loading="true" className="px-2 py-2 text-[12px] text-[var(--fg-muted)]">Loading…</p>;

const QuickOpen = lazy(() => import("./files/QuickOpen").then((m) => ({ default: m.QuickOpen })));
const FileLinkMenu = lazy(() => import("./files/FileLinkMenu").then((m) => ({ default: m.FileLinkMenu })));
const FileWindow = lazy(() =>
  import("./files/FileWindow").then((m) => ({ default: m.FileWindow })),
);

// Code-split heavy on-demand drawers & modals (keeps startup bundle fast & lean!)
const AutomationsPanel = lazy(() => import("./components/AutomationsPanel").then((m) => ({ default: m.AutomationsPanel })));
const BoatPanel = lazy(() => import("./components/BoatPanel").then((m) => ({ default: m.BoatPanel })));
const CodemapView = lazy(() => import("./components/CodemapView").then((m) => ({ default: m.CodemapView })));
const ControlPane = lazy(() => import("./components/ControlPane").then((m) => ({ default: m.ControlPane })));
const CompareModelsDialog = lazy(() =>
  import("./components/CompareModelsDialog").then((m) => ({ default: m.CompareModelsDialog })),
);
const CompareArena = lazy(() =>
  import("./components/CompareArena").then((m) => ({ default: m.CompareArena })),
);
const CreateProjectModal = lazy(() => import("./components/CreateProjectModal").then((m) => ({ default: m.CreateProjectModal })));
const DiffInspector = lazy(() => import("./components/DiffInspector").then((m) => ({ default: m.DiffInspector })));
const FilesPanel = lazy(() => import("./components/FilesPanel").then((m) => ({ default: m.FilesPanel })));
const HarnessPanel = lazy(() => import("./components/HarnessPanel").then((m) => ({ default: m.HarnessPanel })));
const MemoryRulesPanel = lazy(() => import("./components/MemoryRulesPanel").then((m) => ({ default: m.MemoryRulesPanel })));
const KeychainPromptSheet = lazy(() =>
  import("./components/KeychainPromptSheet").then((m) => ({ default: m.KeychainPromptSheet })),
);
const OnboardingWizard = lazy(() => import("./components/OnboardingWizard").then((m) => ({ default: m.OnboardingWizard })));
const SkillsSection = lazy(() => import("./skills/SkillsSection").then((m) => ({ default: m.SkillsSection })));
const PrivateRouter = lazy(() => import("./components/NBRouterSettingsSection").then((m) => ({ default: m.PrivateRouter })));
const RemoteAccess = lazy(() => import("./components/NBRouterSettingsSection").then((m) => ({ default: m.RemoteAccess })));
const TailscaleConnectModal = lazy(() => import("./components/TailscaleConnectModal").then((m) => ({ default: m.TailscaleConnectModal })));
const JiraDialog = lazy(() => import("./jira/JiraDialog").then((m) => ({ default: m.JiraDialog })));
const PastConversations = lazy(() => import("./components/PastConversations").then((m) => ({ default: m.PastConversations })));
const PullRequestList = lazy(() => import("./pulls/PullRequestList").then((m) => ({ default: m.PullRequestList })));
const PullRequestPanel = lazy(() => import("./pulls/PullRequestPanel").then((m) => ({ default: m.PullRequestPanel })));
const SettingsModal = lazy(() => import("./components/SettingsModal").then((m) => ({ default: m.SettingsModal })));
const SignInSheet = lazy(() => import("./components/SignInSheet").then((m) => ({ default: m.SignInSheet })));
const TeamPanel = lazy(() => import("./components/TeamPanel").then((m) => ({ default: m.TeamPanel })));
const TelemetryPopover = lazy(() => import("./components/TelemetryPopover").then((m) => ({ default: m.TelemetryPopover })));
const TerminalPane = lazy(() => import("./components/TerminalPane").then((m) => ({ default: m.TerminalPane })));
const WhatsNewModal = lazy(() => import("./components/WhatsNewModal").then((m) => ({ default: m.WhatsNewModal })));
const CrewRoster = lazy(() => import("./crew/CrewRoster").then((m) => ({ default: m.CrewRoster })));
const CrewForm = lazy(() => import("./crew/CrewForm").then((m) => ({ default: m.CrewForm })));
const AgentsDialog = lazy(() => import("./components/AgentsDialog").then((m) => ({ default: m.AgentsDialog })));
const WorkspaceOrganizer = lazy(() => import("./components/WorkspaceOrganizer").then((m) => ({ default: m.WorkspaceOrganizer })));
import { speedForModel } from "./modelEfforts";
import { learnFavoriteModels, type FavoriteModel } from "./favoriteModels";
import { ModelIcon } from "./components/ModelIcon";
import { askedByLed, feedItems, isNews, isQuietReply, isTold, leads, setLed, useFeedLevel, useLed } from "./led";
import { promoteProjectMaster } from "./masterApi";
import { formatDuration, formatModelLabel, formatProviderName, learnModelNames, learnOwnModels, projectName, sanitizeModelId, useModelNames } from "./modelLabels";
import { useDrawer } from "./hooks/useDrawer";
import { useDropOnThread } from "./hooks/useDropOnThread";
import { NO_PROJECT } from "./noProject";
import { tellRuleRuns } from "./threadRules";
import { isEmptyDraft, loadDraft } from "./composer/drafts";
import { useStableHandlers, type HandlerProps } from "./hooks/useStableHandlers";
import { LiveNews } from "./liveNews";
import { AnswerOrder } from "./utils/answerOrder";
import { coalesce } from "./utils/coalesce";
import { reuse } from "./utils/reuse";
import { useKeyboardInset } from "./hooks/useKeyboardInset";
import { PANEL_MIN, SIDEBAR_MIN, useColumns } from "./hooks/useColumns";
import { formatTimeFull, formatTimeShort, saveMarkdown, threadAsMarkdown } from "./utils/notifications";
import { isMuted, mutedNow, useAlerts } from "./notices/alerts";
import { useNotices } from "./notices/useNotices";
import type {
  Automation,
  BackgroundTask,
  AutonomyPolicy,
  CompareResult,
  CompareTarget,
  DiscoveredModel,
  LaneDetailPayload,
  Project,
  ProjectStatePayload,
  ProjectTreeNode,
  QueuedThought,
  SandboxMode,
  SecretPromptRequest,
  StreamEvent,
  SubagentLane,
  SystemStatusPayload,
  TeamProjectState,
  ThemeId,
  Thread,
  ThreadLiveStatus,
  ThreadStatePayload,
  ThreadTreeNode,
  TurnMode,
  TimelineItem,
  UpdatesSummaryPayload,
  WorkspaceProfile,
} from "./types";

type PanelTab = "browser" | "terminal" | "agents" | "workspace";
type WorkspaceSubTab = "pull" | "diff" | "files" | "team" | "harness" | "radar" | "context";
const VIEW_BY_SUBTAB = {
  pull: "pull_request",
  diff: "changes",
  files: "files",
  team: "team",
  harness: "system",
  radar: "insights",
  context: "insights",
} as const;
const SUBTAB_BY_VIEW = {
  pull_request: "pull",
  changes: "diff",
  files: "files",
  team: "team",
  system: "harness",
  insights: "radar",
} as const;

const THEMES: ThemeId[] = ["system", "obsidian", "graphite", "t3-rose", "midnight", "light"];

function normalizeTheme(raw: string | null): ThemeId {
  if (raw === "zinc") return "graphite";
  if (raw === "ocean") return "midnight";
  if (raw === "paper") return "light";
  if (raw && (THEMES.includes(raw as ThemeId) || raw.startsWith("own:"))) return raw as ThemeId;
  return "obsidian";
}

/** Shortcuts a pane handles itself; everything else belongs to the window around it. */
function isPaneShortcut(e: KeyboardEvent): boolean {
  const key = e.key.toLowerCase();
  if (!e.metaKey && !e.ctrlKey) return key === "escape";
  if (e.altKey) return false;
  return (e.shiftKey ? ["c", "e", "s"] : ["f", "p"]).includes(key);
}

/** A large file or picture lies over the app, so nobody sees what happens in the thread or the side panel. */
const isCovered = () => document.querySelector("[data-covers-app]") !== null;

/** Shortcuts that open something over it, or change the size of everything. */
function worksWhenCovered(e: KeyboardEvent): boolean {
  if (!e.metaKey && !e.ctrlKey) return e.key === "Escape" || e.key === "?";
  return (e.shiftKey ? /^[f+?/]$/i : /^[kp,/=0-]$/i).test(e.key);
}

/** Replay a key press in the split view's window. True when it was used there. */
function forwardToHost(e: KeyboardEvent): boolean {
  const host = hostWindow() as (Window & typeof globalThis) | null;
  const isShortcut = e.metaKey || e.ctrlKey;
  if (!host || !isShortcut || e.defaultPrevented) return false;
  const { key, code, metaKey, ctrlKey, shiftKey, altKey } = e;
  return !host.dispatchEvent(
    new host.KeyboardEvent("keydown", {
      key, code, metaKey, ctrlKey, shiftKey, altKey, bubbles: true, cancelable: true,
    }),
  );
}

/** This page's place among the history entries the app made, so its own shortcuts never leave the app. */
const historyEntry = (): number => window.history.state?.nbEntry ?? 0;

/** Browser storage can be full or switched off. The app works without it, only forgetting more. */
function readSetting(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}
function saveSetting(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {}
}

const LINK = parseDeepLink(window.location.search);
/** Said when an agent had to stop to read a message. */
const HANDED_OVER = "This model can't be steered mid-turn, so it's continuing with your message";
/** This window shows one thread and nothing else. */
const PANE = LINK.pane;
/** Each thread beside the main one is NB Code in a frame, and no page may put the public website in one. */
const CAN_SPLIT = !isHostedWebOrigin();
/** …inside another window's split view, which already raises alerts and asks for secrets. */
const EMBEDDED = PANE && hostWindow() !== null;

/** The view to open first: the address wins over the last one used. */
function initialSelection(): { projectId: string | null; threadId: string | null; split: string[] } {
  if (LINK.threadId || LINK.projectId) {
    return { projectId: LINK.projectId, threadId: LINK.threadId, split: PANE ? [] : LINK.split };
  }
  try {
    const saved = JSON.parse(localStorage.getItem("nb-code:last-selection") || "null");
    const threadId = typeof saved?.threadId === "string" ? saved.threadId : null;
    const split = Array.isArray(saved?.split) ? saved.split.filter((x: unknown) => typeof x === "string") : [];
    return {
      projectId: typeof saved?.projectId === "string" ? saved.projectId : null,
      threadId,
      split: splitIds(split, threadId),
    };
  } catch {
    return { projectId: null, threadId: null, split: [] };
  }
}

function isNativeTauriDesktop(): boolean {
  return (
    typeof window !== "undefined" &&
    (Boolean(window.__nbNativeZoomEnabled) || Boolean(window.__TAURI_INTERNALS__?.invoke))
  );
}

declare global {
  interface Window {
    __nbNativeZoom?: number;
    __nbNativeZoomEnabled?: boolean;
    /** Set by a desktop app that shows notices itself. */
    __nbShowsNotices?: boolean;
    __TAURI_INTERNALS__?: {
      invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
    };
  }
}

const anyTurnLive = (turns: Record<string, StreamingTurn>) => Object.values(turns).some((t) => !t.over);

/** How long a refresh may take. Without a limit, one that hangs would hold up the next ones. */
const BACKGROUND_MS = 30_000;
/** How many messages a thread opens with. */
const NEWEST_PAGE = 60;

function isLaneActive(l: SubagentLane): boolean {
  return (
    l.status === "running" ||
    l.status === "queued" ||
    l.status === "awaiting_approval"
  );
}

export default function App() {
  const [theme, setTheme] = useState<ThemeId>(() => normalizeTheme(readSetting("nb-code-theme")));
  const [zoom, setZoom] = useState<number>(() => {
    if (typeof window !== "undefined" && typeof window.__nbNativeZoom === "number") {
      return window.__nbNativeZoom;
    }
    const saved = Number.parseFloat(readSetting("nb-code-zoom") || "1");
    return Number.isFinite(saved) ? Math.min(3.0, Math.max(0.5, saved)) : 1.0;
  });

  const [sys, setSys] = useState<SystemStatusPayload | null>(null);
  const [tree, setTree] = useState<ProjectTreeNode[]>([]);
  const [arrangement, setArrangement] = useState<SidebarSettings>({ project_sort: null, project_order: NONE });
  const [profiles, setProfiles] = useState<WorkspaceProfile[]>([]);
  const [activeProfileId, setActiveProfileId] = useState<string | null>(null);
  const [defaultThreadHost, setDefaultThreadHost] = useState<string>("mac");
  const [clusterDevices, setClusterDevices] = useState<Machine[]>([
    { id: "mac", label: "This computer", os: "", online: true, isLocal: true },
  ]);
  const [firstSelection] = useState(initialSelection);
  /** Set once the first view has its data (or failed to load it). */
  const [viewLoaded, setViewLoaded] = useState(false);
  const [treeLoaded, setTreeLoaded] = useState(false);
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(firstSelection.projectId);
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(firstSelection.threadId);
  const selectedProjectIdRef = useRef<string | null>(selectedProjectId);
  const selectedThreadIdRef = useRef<string | null>(selectedThreadId);
  /** Counts what was opened. Who waits for an answer sees from it that the person went elsewhere meanwhile. */
  const selectionEpochRef = useRef(0);
  const hasInitializedSelectionRef = useRef(false);
  selectedProjectIdRef.current = selectedProjectId;
  selectedThreadIdRef.current = selectedThreadId;

  const [selectedLaneId, setSelectedLaneId] = useState<string | null>(LINK.laneId);
  const selectedLaneIdRef = useRef<string | null>(selectedLaneId);
  selectedLaneIdRef.current = selectedLaneId;
  const [loadedLane, setLoadedLane] = useState<LaneDetailPayload | null>(null);
  const activeLaneData = loadedLane?.lane.id === selectedLaneId ? loadedLane : null;
  // What was loaded last may belong to the view before this one. Only the selected one is shown.
  const [loadedThread, setLoadedThread] = useState<ThreadStatePayload | null>(null);
  const [loadedProject, setLoadedProject] = useState<ProjectStatePayload | null>(null);
  const threadState = loadedThread?.thread.id === selectedThreadId ? loadedThread : null;
  const projectOnlyState =
    !selectedThreadId && loadedProject?.project.id === selectedProjectId ? loadedProject : null;
  const [loadError, setLoadError] = useState<string | null>(null);
  const [modelsByProvider, setModelsByProvider] = useState<Record<string, DiscoveredModel[]>>({});

  /** For the thread that the next message starts, while none is open. */
  const [nextThread, setNextThread] = useState<typeof USUAL>(USUAL);

  // Layout panels — Unified Apple-HIG Right Workbench Side Panel
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [boardExpanded, setBoardExpanded] = useState(false);
  const [panelOpen, setPanelOpen] = useState(!PANE && (LINK.panel !== null || LINK.laneId !== null));
  /** The page whose sign-in is open, by its session. */
  const [activeSignIn, setActiveSignIn] = useState<string | null>(null);
  /** Questions of pages that were shown once, so they don't open by themselves again. */
  const shownAsks = useRef(new Set<string>());
  const [activeSecretPrompt, setActiveSecretPrompt] = useState<SecretPromptRequest | null>(null);
  /** Answered or put off, so they don't open by themselves again. */
  const closedSecretPrompts = useRef(new Set<string>());
  const [panelTab, setPanelTab] = useState<PanelTab>(() =>
    LINK.laneId !== null
      ? "agents"
      : LINK.panel === null || LINK.panel === "diff" || LINK.panel === "files"
        ? "workspace"
        : LINK.panel,
  );
  const [terminalMounted, setTerminalMounted] = useState(false);
  const [teamState, setTeamState] = useState<TeamProjectState | null>(null);
  /** Add text to a thread's message box, after whatever is already typed there. */
  const insertIntoComposer = (text: string, draftKey = composerKey()) => {
    if (draftKey) addToDraft(draftKey, toDraft(text));
    // On a small screen the message box is behind the panel the text came from.
    if (!panelBeside) setPanelOpen(false);
  };
  const composerKey = () =>
    selectedThreadIdRef.current ??
    (selectedProjectIdRef.current ? `proj:${selectedProjectIdRef.current}` : undefined);
  const [repowiseReindexing, setRepowiseReindexing] = useState(false);
  const [wsSubTab, setWsSubTab] = useState<WorkspaceSubTab>(LINK.panel === "files" ? "files" : "diff");
  const [showTelemetry, setShowTelemetry] = useState(false);
  const [showCmdK, setShowCmdK] = useState(false);
  const [showOrganizer, setShowOrganizer] = useState(false);
  const [compactingThreads, setCompactingThreads] = useState<ReadonlySet<string>>(new Set());
  const [showShortcuts, setShowShortcuts] = useState(false);
  const [showAutomations, setShowAutomations] = useState(false);
  /** The agent whose form is open. */
  const crewForm = useCrewForm();
  const [compareRequest, setCompareRequest] = useState<{ text: string; onSent: () => void } | null>(null);
  const [activeArenaId, setActiveArenaId] = useState<string | null>(null);
  const activeArenaIdRef = useRef<string | null>(null);
  activeArenaIdRef.current = activeArenaId;
  const [arenaMatrix, setArenaMatrix] = useState<ArenaMatrix | null>(null);
  const [arenaLoading, setArenaLoading] = useState(false);
  const [planBusy, setPlanBusy] = useState(false);
  const [showOnboarding, setShowOnboarding] = useState(false);
  /** Setup sent the user to Settings for an API key, so it comes back when they close Settings. */
  const [setupAfterSettings, setSetupAfterSettings] = useState(false);
  const [showSettings, setShowSettings] = useState(LINK.settings !== null);
  const [showConnect, setShowConnect] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsSection>(LINK.settings ?? "appearance");
  const [usageThread, setUsageThread] = useState<{ id: string; title: string }>();
  const [settingToShow, setSettingToShow] = useState<string>();
  const [iconPickerProject, setIconPickerProject] = useState<Project | null>(null);
  const [updates, setUpdates] = useState<UpdatesSummaryPayload | null>(null);
  const [showWhatsNew, setShowWhatsNew] = useState(false);
  const [whatsNewIncoming, setWhatsNewIncoming] = useState(false);
  const [installingAppUpdate, setInstallingAppUpdate] = useState(false);
  const [noticeDismissedLocal, setNoticeDismissedLocal] = useState(false);

  // Threads shown beside the main one.
  const [splitPanes, setSplitPanes] = useState<string[]>(firstSelection.split);

  const {
    compact, pageWidth, sidebarBeside, panelBeside, sidebarWidth, panelWidth, sidebarMax, panelMax, setSidebarWidth, setPanelWidth,
  } = useColumns({ sidebarOpen, panelOpen, split: CAN_SPLIT && splitPanes.length > 0 });
  const alone = compact || !CAN_SPLIT;

  const resetLayout = () => {
    setSidebarWidth();
    setPanelWidth();
  };

  useEffect(() => {
    if (EMBEDDED) return;
    return installBuildAutoRefresh(() => notify("NB Code was updated. Loading the new version…", { tone: "accent" }));
  }, []);

  useEffect(() => {
    if (panelOpen && panelTab === "terminal") {
      setTerminalMounted(true);
    }
  }, [panelOpen, panelTab]);

  // The sidebar is a column on wide screens and a drawer (navOpen) on small ones.
  const [navOpen, setNavOpen] = useState(false);
  const navIsDrawer = !PANE && !sidebarBeside;
  const sidebarInline = !PANE && !navIsDrawer && sidebarOpen;
  /** No room in the header for the thread's title and words about its state. */
  const tightHeader = pageWidth - (sidebarInline ? sidebarWidth : 0) < 720;
  const panelShown = !PANE && panelOpen;
  const agentsShown = panelShown && panelTab === "agents";
  const navDrawerRef = useDrawer<HTMLDivElement>(navIsDrawer && navOpen, () => setNavOpen(false));
  const panelDrawerRef = useDrawer<HTMLElement>(panelShown && !panelBeside, () => setPanelOpen(false));

  // There is only room for one thread on a small screen.
  const splitShown = useMemo(() => (PANE || alone ? [] : splitPanes), [alone, splitPanes]);
  const splitShownRef = useRef<string[]>(splitShown);
  splitShownRef.current = splitShown;

  // Tell a waiting screenshotter that the sidebar, the first view, its panel and its panes are all drawn.
  const workspaceLoaded = sys !== null && treeLoaded;
  useEffect(() => {
    if (!viewLoaded || !workspaceLoaded) return;
    const timer = window.setInterval(() => {
      if (document.querySelector("[data-nb-loading]")) return;
      window.clearInterval(timer);
      window.requestAnimationFrame(() => {
        document.documentElement.dataset.nbReady = "1";
      });
    }, 60);
    return () => window.clearInterval(timer);
  }, [viewLoaded, workspaceLoaded]);

  const lastEntryRef = useRef(historyEntry());
  // Remember the view, and keep the address pointing at it so it can be copied or reloaded.
  const linkPanel: LinkPanel | null = !panelOpen
    ? null
    : panelTab !== "workspace"
      ? panelTab
      : wsSubTab === "diff" || wsSubTab === "files"
        ? wsSubTab
        : null;
  useEffect(() => {
    if (PANE || (!selectedProjectId && !selectedThreadId)) return;
    saveSetting(
      "nb-code:last-selection",
      JSON.stringify({ projectId: selectedProjectId, threadId: selectedThreadId, split: splitPanes }),
    );
    const url = buildDeepLink({
      projectId: selectedProjectId,
      threadId: selectedThreadId,
      panel: linkPanel,
      split: splitPanes,
    });
    // Another thread or project is a new entry, so the browser's Back returns to this one.
    const shown = parseDeepLink(window.location.search);
    const shownView = shown.threadId ?? shown.projectId;
    // A link to a project only leads on to its latest thread, and Back must not return to it. With something typed there
    // it stays open, so that is a page to return to.
    const ledOn = !shown.threadId && shown.projectId === selectedProjectId && !hasContent(loadDraft(`proj:${selectedProjectId}`));
    if (shownView && !ledOn && shownView !== (selectedThreadId ?? selectedProjectId)) {
      lastEntryRef.current = historyEntry() + 1;
      openAddress({ nbEntry: lastEntryRef.current }, url);
    } else {
      keepAddress({ ...window.history.state, nbEntry: historyEntry() }, url);
    }
  }, [selectedProjectId, selectedThreadId, linkPanel, splitPanes]);

  useEffect(() => {
    if (PANE) return;
    const onPopState = () => {
      const { threadId, projectId, split } = parseDeepLink(window.location.search);
      setSplitPanes(split);
      if (threadId) openById(threadId);
      // Only a start page that was open is among these addresses.
      else if (projectId) openStartPage(projectId);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  const showFile = (target: FileTarget) => {
    const place = filePlaceRef.current;
    if (!place) return;
    const file: LargeFile = { place, target, draft: composerKey() ?? "", from: window };
    // A split pane is too small to read in, so the app around it shows the file.
    const host = hostWindow();
    if (host) host.dispatchEvent(new CustomEvent("nb-large-file", { detail: file }));
    else openLarge(file);
  };
  /** A link inside a large file is about the project and the message of that file. */
  const followLink = (target: FileTarget) => {
    const around = largeNow();
    if (around) openLarge({ ...around, target });
    else showFile(target);
  };

  const openPanel = (panel: LinkPanel) => {
    if (panel === "diff" || panel === "files") {
      setWsSubTab(panel);
      setPanelTab("workspace");
    } else {
      setPanelTab(panel);
    }
    setPanelOpen(true);
  };

  const toggleSidebar = () => {
    if (navIsDrawer) setNavOpen((v) => !v);
    else setSidebarOpen((v) => !v);
  };

  const toggleSidePanelTab = (tab: PanelTab) => {
    window.dispatchEvent(new CustomEvent("nb-close-popovers"));
    if (panelOpen && panelTab === tab) {
      setPanelOpen(false);
    } else {
      setPanelTab(tab);
      setPanelOpen(true);
    }
  };

  const panelView: SidePanelView =
    panelTab === "browser"
      ? "live"
      : panelTab === "terminal" || panelTab === "agents"
        ? panelTab
        : VIEW_BY_SUBTAB[wsSubTab];

  const showPanelView = (view: SidePanelView) => {
    if (view === "live") setPanelTab("browser");
    else if (view === "terminal" || view === "agents") setPanelTab(view);
    else {
      setPanelTab("workspace");
      setWsSubTab(SUBTAB_BY_VIEW[view]);
      if (view === "team" && selectedProjectId) void refreshTeamState(selectedProjectId);
    }
  };

  const openSettingsTab = (tab: SettingsSection = "appearance", thread?: Thread, setting?: string) => {
    setSettingsTab(tab);
    setUsageThread(thread);
    setSettingToShow(setting);
    setShowSettings(true);
  };

  const shownAgent = useShownAgent();
  /** Has an agent answer in what is open. */
  const chooseAgent = (id: string, itsModel: string) => {
    openAgents(null);
    setShowSettings(false);
    if (!selectedProjectIdRef.current) return notify("Open a project, then choose it below the message box.");
    void handleRouteChange(id, itsModel || (sys?.providers.find((p) => p.id === id)?.default_model ?? ""), effort);
  };
  const isAddedAgent = (id: string) => sys?.providers.some((p) => p.id === id && p.driver === "acp_agent");

  // Async actions (draft state isolated inside memoized ComposerDock for 0ms keystroke latency)
  // The running turn of every thread. Only the one on screen is worth a redraw.
  const turnsRef = useRef<Record<string, StreamingTurn>>({});
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const setTurn = (tid: string, turn: StreamingTurn | null) => {
    const wasLive = anyTurnLive(turnsRef.current);
    if (turn) turnsRef.current[tid] = turn;
    else delete turnsRef.current[tid];
    if (tid === selectedThreadIdRef.current || wasLive !== anyTurnLive(turnsRef.current)) redraw();
  };
  /** The model is done with this turn. `saved` says that the daemon has the reply in the thread. */
  const endTurn = (tid: string, saved: boolean) => {
    const run = threadStateRef.current?.active_run;
    const turn = turnsRef.current[tid] ?? (run?.thread_id === tid ? turnFromSnapshot(run) : null);
    if (!turn) return;
    if (saved && tid !== selectedThreadIdRef.current) setTurn(tid, null);
    else setTurn(tid, { ...turn, over: true, replaceSince: saved ? Date.now() : undefined });
  };
  // Parallel /btw side-question subagent cards (non-blocking, works even mid-turn)
  const [btwByThread, setBtwByThread] = useState<Record<string, BtwSideItem[]>>({});
  // Isolated worktree status per thread + checkpoint rewind state
  const [worktreeStatusByThread, setWorktreeStatusByThread] = useState<Record<string, ThreadWorktreeStatus | null>>({});
  const [worktreeStatusLoading, setWorktreeStatusLoading] = useState(false);
  const [worktreeToDiscard, setWorktreeToDiscard] = useState<Thread | null>(null);
  const [rewindTarget, setRewindTarget] = useState<TurnCheckpoint | null>(null);
  const [editTarget, setEditTarget] = useState<TimelineItem | null>(null);
  /** The reply to get again from another model. */
  const [tryAgainTarget, setTryAgainTarget] = useState<string | null>(null);
  /** What the message search starts with, or null while it is closed. */
  const [globalSearch, setGlobalSearch] = useState<string | null>(null);
  const [browserInitialUrl, setBrowserInitialUrl] = useState<string | null>(null);
  const [browserSession, setBrowserSession] = useState<string | null>(null);
  const [browserTask, setBrowserTask] = useState<BrowserTask | null>(null);
  const [autoReadVoice] = useState(() => readSetting("nb-code-voice-autoread") === "1");
  const autoReadVoiceRef = useRef(autoReadVoice);
  autoReadVoiceRef.current = autoReadVoice;
  const lastSpokenAssistantIdRef = useRef<string | null>(null);
  const [searchJump, setSearchJump] = useState<{ threadId: string; itemId: string } | null>(null);
  const largeFile = useLarge();
  const [showQuickOpen, setShowQuickOpen] = useState(false);
  const [loadingOlderMessages, setLoadingOlderMessages] = useState(false);
  // 40-thread in-memory LRU cache + hover prefetch + abortable nav for 0ms unstuck chat switching!
  const threadStateCacheRef = useRef<Map<string, ThreadStatePayload>>(new Map());
  const prefetchTimerRef = useRef<number | null>(null);
  const inflightPrefetchRef = useRef<Set<string>>(new Set());
  const [answers] = useState(() => new AnswerOrder());
  const [news] = useState(() => new LiveNews());

  const threadStateRef = useRef<ThreadStatePayload | null>(threadState);
  threadStateRef.current = threadState;

  const cacheThreadState = (st: ThreadStatePayload) => {
    const cache = threadStateCacheRef.current;
    cache.delete(st.thread.id);
    cache.set(st.thread.id, st);
    if (cache.size > 40) {
      const oldest = cache.keys().next().value;
      if (oldest) cache.delete(oldest);
    }
  };

  const showThreadState = (st: ThreadStatePayload) => {
    cacheThreadState(st);
    if (selectedThreadIdRef.current !== st.thread.id) return;
    threadStateRef.current = st;
    setLoadedThread(st);
  };

  const editThreadState = (tid: string, edit: (st: ThreadStatePayload) => ThreadStatePayload) => {
    const shown = threadStateRef.current;
    const st = shown?.thread.id === tid ? shown : threadStateCacheRef.current.get(tid);
    if (st) showThreadState(edit(st));
  };

  /** Put messages that were just saved where they belong, without waiting for the next refresh. */
  const addSavedMessages = (tid: string, saved: Array<TimelineItem | null | undefined>) => {
    for (const item of saved) {
      if (!item) continue;
      news.message(tid, item.id, answers.ask(), item);
      editThreadState(tid, (st) => ({ ...st, timeline: withMessage(st.timeline, item) }));
    }
  };

  /** A message that was taken back is not part of the conversation. */
  const dropMessage = (tid: string, id: string) => {
    news.message(tid, id, answers.ask(), null);
    editThreadState(tid, (st) => ({ ...st, timeline: st.timeline.filter((item) => item.id !== id) }));
    const turn = turnsRef.current[tid];
    if (turn) setTurn(tid, { ...turn, unread: turn.unread.filter((other) => other !== id) });
  };

  const editTreeThread = (tid: string, patch: Partial<ThreadTreeNode>) =>
    setTree((prev) =>
      prev.map((node) =>
        node.threads.some((tn) => tn.thread.id === tid)
          ? { ...node, threads: node.threads.map((tn) => (tn.thread.id === tid ? { ...tn, ...patch } : tn)) }
          : node,
      ),
    );

  /** Change a thread's own fields everywhere it is shown. */
  const editThread = (tid: string, patch: Partial<Thread>) => {
    const tn = treeRef.current.flatMap((n) => n.threads).find((x) => x.thread.id === tid);
    if (tn) editTreeThread(tid, { thread: { ...tn.thread, ...patch } });
    editThreadState(tid, (st) => ({ ...st, thread: { ...st.thread, ...patch } }));
  };

  /** Change a project's own fields everywhere it is shown. */
  const editProject = (pid: string, patch: Partial<Project>) => {
    const edit = <T extends { project: Project }>(x: T): T =>
      x.project.id === pid ? { ...x, project: { ...x.project, ...patch } } : x;
    setTree((prev) => prev.map(edit));
    setLoadedProject((prev) => prev && edit(prev));
    setLoadedThread((prev) => prev && edit(prev));
    for (const [tid, st] of threadStateCacheRef.current) threadStateCacheRef.current.set(tid, edit(st));
  };

  /** Show a change at once, save it, and take it back if that fails. */
  const change = async <T,>(show: () => void, save: () => Promise<T>): Promise<T> => {
    const before = { tree: treeRef.current, thread: threadStateRef.current, project: loadedProject };
    const saved = answers.startChange();
    show();
    try {
      return await save();
    } catch (err) {
      setTree(before.tree);
      setLoadedProject(before.project);
      if (before.thread) showThreadState(before.thread);
      throw err;
    } finally {
      saved();
      void refreshNow();
    }
  };

  /** Load a thread. An answer that something newer has overtaken is dropped. */
  const fetchThread = async (tid: string, signal?: AbortSignal, limit = NEWEST_PAGE) => {
    const asked = answers.ask();
    const answer = await api.threadState(tid, limit, signal);
    const st = { ...news.state(answer, asked), timeline: news.timeline(tid, answer.timeline, asked) };
    const shown = threadStateRef.current?.thread.id === tid ? threadStateRef.current : null;
    // Just after a reply ends, an answer can have neither the run nor the saved reply.
    const turn = turnsRef.current[tid];
    // What an agent says in between is not its reply.
    const lastOf = (items?: TimelineItem[]) => items?.findLast((item) => !isTold(item));
    const last = lastOf(st.timeline);
    const hasReply = last?.role === "assistant" && last.id !== lastOf(shown?.timeline)?.id;
    if (shown && turn?.over && !turn.replaceSince && !hasReply) return;
    if (!answers.accept(tid, asked)) return;
    const before = shown ?? threadStateCacheRef.current.get(tid);
    showThreadState(reuse(before, mergeThreadState(before, st)));
    if (turn?.over || turn?.replaceSince) setTurn(tid, null);
    if (selectedThreadIdRef.current !== tid) return;
    selectedProjectIdRef.current = st.project.id;
    setSelectedProjectId(st.project.id);
  };

  const fetchProject = async (pid: string, signal?: AbortSignal) => {
    const asked = answers.ask();
    const st = await api.projectState(pid, signal);
    // Its messages are those of all its threads, one after the other. A conversation is only ever shown for one thread.
    if (answers.accept(pid, asked)) setLoadedProject((prev) => reuse(prev, { ...st, timeline: [], queued_thoughts: [] }));
  };

  const select = (projectId: string | null, threadId: string | null) => {
    if (PANE) {
      // A pane stays on its own thread. Others open in the main window.
      if (threadId && threadId !== LINK.threadId) openInMainWindow({ threadId });
      return;
    }
    selectionEpochRef.current++;
    selectedProjectIdRef.current = projectId;
    selectedThreadIdRef.current = threadId;
    setSelectedProjectId(projectId);
    setSelectedThreadId(threadId);
    const cached = (threadId && threadStateCacheRef.current.get(threadId)) || null;
    threadStateRef.current = cached;
    if (cached) setLoadedThread(cached);
  };

  /** Load the messages before the oldest one on screen. False when there are none. */
  const loadOlder = async (limit: number): Promise<boolean> => {
    const st = threadStateRef.current;
    if (!st || !hasOlderMessages(st)) return false;
    const older = await loadOlderPage(st, limit);
    const current = threadStateRef.current;
    if (!current || current.thread.id !== st.thread.id) return false;
    const next = prependPage(current, older);
    showThreadState(next);
    return next.timeline.length > st.timeline.length;
  };

  const loadingOlderRef = useRef(false);
  const handleLoadEarlier = async () => {
    const st = threadStateRef.current;
    if (!st || loadingOlderRef.current) return;
    if (st.timeline.length > visibleTimelineCount) {
      scroll.hold();
      setVisibleTimelineCount(visibleTimelineCount + 40);
      return;
    }
    if (!hasOlderMessages(st)) return;
    loadingOlderRef.current = true;
    setLoadingOlderMessages(true);
    try {
      if (await loadOlder(100)) {
        scroll.hold();
        setVisibleTimelineCount((c) => c + 40);
      }
    } catch (err) {
      notify(`Could not load earlier messages: ${errorText(err)}`, { tone: "danger" });
    } finally {
      loadingOlderRef.current = false;
      setLoadingOlderMessages(false);
    }
  };

  const prefetchThread = (tid: string) => {
    if (!tid || tid === selectedThreadIdRef.current) return;
    if (threadStateCacheRef.current.has(tid) || inflightPrefetchRef.current.has(tid)) return;
    if (prefetchTimerRef.current !== null) window.clearTimeout(prefetchTimerRef.current);
    prefetchTimerRef.current = window.setTimeout(() => {
      prefetchTimerRef.current = null;
      if (threadStateCacheRef.current.has(tid) || inflightPrefetchRef.current.has(tid)) return;
      inflightPrefetchRef.current.add(tid);
      fetchThread(tid)
        .catch(() => {})
        .finally(() => inflightPrefetchRef.current.delete(tid));
    }, 65);
  };

  useEffect(() => {
    const onOpenFile = (e: Event) => {
      const { path, lineStart, lineEnd } = (e as CustomEvent<{ path: string; lineStart?: number; lineEnd?: number }>).detail;
      if (path) followLink({ path, from: lineStart, to: lineEnd });
    };
    const onLargeFile = (e: Event) => openLarge((e as CustomEvent<LargeFile>).detail);
    const onFileWaits = (e: Event) => {
      const name = (e as CustomEvent<string>).detail.split(/[/\\]/).pop();
      notify(`${name} isn’t saved yet. It waits under Files in the side panel.`, { tone: "danger" });
    };
    const onSelectThreadEvent = (e: Event) => {
      const id = (e as CustomEvent<{ threadId?: string }>).detail?.threadId?.trim();
      if (id) openById(id);
    };
    // From a split pane: show its thread here, with a side panel if it asked for one.
    const onOpenThreadRequest = (e: Event) => {
      const { threadId, panel } = (e as CustomEvent<OpenThreadRequest>).detail;
      openById(threadId);
      if (panel) openPanel(panel);
    };
    const onPaneClose = (e: Event) =>
      closePane((e as CustomEvent<{ threadId: string }>).detail.threadId);
    const openPath = (path: string) => {
      const { threadId, laneId } = parseDeepLink(new URL(path, window.location.origin).search);
      if (!threadId) return;
      openById(threadId);
      if (!laneId) return;
      setSelectedLaneId(laneId);
      openPanel("agents");
    };
    const onNotificationTap = (e: MessageEvent<{ openPath?: string }>) => e.data.openPath && openPath(e.data.openPath);
    const onOpenPath = (e: Event) => openPath((e as CustomEvent<string>).detail);
    const onOpenJira = (e: Event) => {
      setPullListOf(null);
      setJiraOf((e as CustomEvent<{ projectId: string }>).detail.projectId);
    };
    const onOpenPast = (e: Event) => setPastOf((e as CustomEvent<string>).detail);
    window.addEventListener("nb-open-file", onOpenFile);
    window.addEventListener("nb-large-file", onLargeFile);
    window.addEventListener("nb-file-waits", onFileWaits);
    window.addEventListener("nb-select-thread", onSelectThreadEvent);
    window.addEventListener("nb-open-thread", onOpenThreadRequest);
    window.addEventListener("nb-pane-close", onPaneClose);
    // From the desktop app's notifications and menu bar item.
    window.addEventListener("nb-open-path", onOpenPath);
    window.addEventListener("nb-open-past-conversations", onOpenPast);
    window.addEventListener("nb-open-jira", onOpenJira);
    // A notification was opened while this page was there.
    navigator.serviceWorker?.addEventListener("message", onNotificationTap);
    return () => {
      window.removeEventListener("nb-open-file", onOpenFile);
      window.removeEventListener("nb-large-file", onLargeFile);
      window.removeEventListener("nb-file-waits", onFileWaits);
      window.removeEventListener("nb-select-thread", onSelectThreadEvent);
      window.removeEventListener("nb-open-thread", onOpenThreadRequest);
      window.removeEventListener("nb-pane-close", onPaneClose);
      window.removeEventListener("nb-open-path", onOpenPath);
      window.removeEventListener("nb-open-past-conversations", onOpenPast);
      window.removeEventListener("nb-open-jira", onOpenJira);
      navigator.serviceWorker?.removeEventListener("message", onNotificationTap);
    };
  }, []);
  const [sweeping, setSweeping] = useState(false);
  const [syncingDrive, setSyncingDrive] = useState(false);
  const [toast, setToast] = useState<Toast | null>(null);
  useEffect(() => {
    // It was about what came before, and would lie over the first field. One that offers something, like Undo, stays.
    const clear = () => setToast((now) => (now?.onAction ? now : null));
    window.addEventListener("nb-dialog-opened", clear);
    return () => window.removeEventListener("nb-dialog-opened", clear);
  }, []);
  const [viewportItemId, setViewportItemId] = useState<string | null>(null);
  const [recallLoading, setRecallLoading] = useState(false);
  const [recallError, setRecallError] = useState<string | null>(null);
  const [rwLoading, setRwLoading] = useState(false);
  const [rwError, setRwError] = useState<string | null>(null);
  const treeRef = useRef<ProjectTreeNode[]>(tree);
  treeRef.current = tree;

  // Workspace Context Inspector tools
  /** The project note as edited here. Null while it is untouched. */
  const [cardDraft, setCardDraft] = useState<string | null>(null);
  const [savingCard, setSavingCard] = useState(false);
  const [recallQ, setRecallQ] = useState("");
  const [recallOut, setRecallOut] = useState<{
    backend: string;
    reranked: boolean;
    hits: Array<{ source: string; path_or_id: string; snippet: string; score: number }>;
  } | null>(null);
  const [rwQ, setRwQ] = useState("");
  const [rwOut, setRwOut] = useState<string | null>(null);

  // Modals
  /** How the dialog for adding a project starts, or null while it is closed. */
  const [addProject, setAddProject] = useState<NewProjectMode | null>(null);
  /** The thread without a project that the dialog makes one for. */
  const [intoProject, setIntoProject] = useState<Thread | null>(null);
  const [showCrew, setShowCrew] = useState(false);

  /** Threads by when they were last opened, newest first. */
  const visitedRef = useRef<string[]>([]);
  const activeState = threadState ?? projectOnlyState;
  const activeThread = threadState?.thread ?? null;
  const activeEnvironment = useMemo(() => environmentOf(activeThread), [activeThread?.execution_env, activeThread?.runs_on, activeThread?.worktree_path]);
  const threadPulls = useThreadPulls(PANE ? null : (activeThread?.id ?? null));
  const [pickedPull, setPickedPull] = useState<PickedPull | null>(null);
  const shownPull = pickedPullIn(pickedPull, selectedProjectId, activeThread?.id ?? null);
  /** The project whose pull requests and issues are listed. */
  const [pullListOf, setPullListOf] = useState<{ projectId: string; tab: ListTab } | null>(null);
  /** Jira is open, for this project or only for the account. */
  const [jiraOf, setJiraOf] = useState<string | null>(null);
  /** The project whose earlier conversations with agents are listed. */
  const [pastOf, setPastOf] = useState<string | null>(null);
  const filePlace: Place | null = activeState && {
    projectId: activeState.project.id,
    threadId: activeThread?.worktree_path ? activeThread.id : undefined,
    root: activeThread?.worktree_path || activeState.project.workspace_root,
  };
  const filePlaceRef = useRef(filePlace);
  filePlaceRef.current = filePlace;
  const activeStageKey = activeThread?.id ?? activeState?.project.id ?? null;
  const scroll = useTimelineScroll(activeStageKey, () => void handleLoadEarlier());
  const isMasterView = activeThread?.kind === "master";
  const localStreaming = activeThread ? (turnsRef.current[activeThread.id] ?? null) : null;
  // Hydrate server-side live runs too so clicking ANY running thread (even across reloads or other clients)
  // IMMEDIATELY renders the full Live Work Activity Rail!
  useLayoutEffect(() => setLed(tree), [tree]);
  const led = useLed(selectedThreadId);
  const [feedLevel, showFeed] = useFeedLevel(selectedThreadId);
  /** A master's chat has what it says to the person. Its steps and what its threads write to it show on request. */
  const feed = activeThread && leads(activeThread) ? feedLevel : "full";
  const isQuiet = feed !== "full";
  const backendActiveRun = threadState?.active_run ?? null;
  const activeStreaming = useMemo(
    () => turnOnScreen(activeThread?.id ?? null, localStreaming, backendActiveRun),
    [localStreaming, backendActiveRun, activeThread?.id],
  );
  const turnRunning = Boolean(activeStreaming && !activeStreaming.over);
  /** What it does until its next reply. Stop ends that too. */
  const between = turnRunning ? null : (threadState?.goes_on ?? null);
  /** The conversation without the messages the agent hasn't read yet. Those stand below what it is writing. */
  const readTimeline = useMemo(() => {
    const entries = activeState?.timeline ?? NONE;
    const unread = activeStreaming?.unread ?? NONE;
    const read = unread.length > 0 ? entries.filter((item) => !unread.includes(item.id)) : entries;
    return feedItems(read, feed);
  }, [activeState?.timeline, activeStreaming?.unread, feed]);
  const [visibleTimelineCount, setVisibleTimelineCount] = useShownPart(activeStageKey, readTimeline, scroll.isFollowing);
  const activeThreadTreeNode = useMemo(
    () => tree.flatMap((n) => n.threads).find((tn) => tn.thread.id === selectedThreadId) ?? null,
    [tree, selectedThreadId],
  );
  const routeThread = activeThread ?? activeThreadTreeNode?.thread;
  const leader = useMemo(
    () => (routeThread?.led_by && tree.flatMap((n) => n.threads).find((tn) => tn.thread.id === routeThread.led_by)?.thread) || null,
    [tree, routeThread?.led_by],
  );
  const chatName = isMasterView ? "Master" : (activeThread?.title ?? "");
  const leaderName = leader?.kind === "master" ? "Master" : (leader?.title ?? "");
  const routeProject =
    activeState?.project ?? tree.find((n) => n.project.id === selectedProjectId)?.project;
  const providerId = routeThread?.provider_id ?? routeProject?.default_provider ?? "fleet-local";
  /** Before anything is open nobody has chosen a model, so the daemon does. */
  const hasRoute = Boolean(routeThread ?? routeProject);
  const model = routeThread?.model ?? routeProject?.default_model ?? "local-coder";
  const effort = routeThread?.effort ?? routeProject?.default_effort ?? "xhigh";
  const { mode, agent_mode: agentMode, speed } = routeThread ?? nextThread;
  const policy = routeProject?.autonomy_policy ?? "propose";
  const projectSandboxMode: SandboxMode = routeProject?.sandbox_mode ?? "off";
  const threadSandboxOverride: SandboxMode | null = routeThread?.sandbox_mode || null;
  /** What is being opened, in words, while its contents are on the way. */
  const openingName = [
    routeProject && projectName(routeProject.title),
    routeThread && (routeThread.kind === "master" ? "Master" : routeThread.title),
  ]
    .filter(Boolean)
    .join(" · ");
  /** The last question the person closed or answered. */
  const [closedQuestion, setClosedQuestion] = useState<string | null>(null);
  /** The same for the threads under this one, and which of their questions shows. */
  const [answeredLed, setAnsweredLed] = useState<ReadonlySet<string>>(new Set());
  const [ledAt, setLedAt] = useState(0);
  const [findOpen, setFindOpen] = useState(false);
  const [findItemId, setFindItemId] = useState<string | null>(null);
  const [findWords, setFindWords] = useState<RegExp>();

  useEffect(() => setFindOpen(false), [selectedThreadId]);

  const jumpToTimelineItem = (itemId: string) => {
    const items = threadStateRef.current?.timeline ?? activeState?.timeline ?? [];
    const at = items.findIndex((it) => it.id === itemId);
    if (at < 0) return;
    if (isQuiet && !readTimeline.some((item) => item.id === itemId)) showFeed("full");
    setVisibleTimelineCount((c) => Math.max(c, items.length - at + 6));
    scroll.showRow(items[at].role === "reasoning" && foldsThoughts(items[at + 1]) ? items[at + 1].id : itemId);
  };
  const isAnyStreaming = anyTurnLive(turnsRef.current) || Boolean(backendActiveRun);
  const unsent = useUnsent();
  const unsentHere = useMemo(() => unsent.filter((message) => message.threadId === selectedThreadId), [unsent, selectedThreadId]);
  const queuedThoughts = useMemo(() => {
    const all = activeState?.queued_thoughts ?? [];
    if (!activeThread || activeThread.kind === "master") return all;
    return all.filter((q) => q.thread_id === activeThread.id);
  }, [activeState?.queued_thoughts, activeThread?.id, activeThread?.kind]);

  /** Read out by screen readers. Cleared first, so the same words are read again. */
  const [announcement, setAnnouncement] = useState("");
  const readOut = (text: string) => {
    setAnnouncement("");
    window.setTimeout(() => setAnnouncement(text), 50);
  };

  const notify = (
    msg: string,
    opts?: {
      tone?: Toast["tone"];
      actionLabel?: string;
      onAction?: () => void;
      durationMs?: number;
    },
  ) => {
    const id = Date.now() + Math.random();
    readOut(msg);
    setToast({
      id,
      message: msg,
      tone: opts?.tone ?? "default",
      actionLabel: opts?.actionLabel,
      onAction: opts?.onAction,
    });
    window.setTimeout(
      () => setToast((cur) => (cur?.id === id ? null : cur)),
      // Longer messages stay up long enough to be read.
      opts?.durationMs ?? Math.min(10_000, Math.max(opts?.actionLabel ? 6500 : 3400, msg.length * 70)),
    );
  };

  // The same function for good, or every line of the changes would be drawn again.
  const [openLine] = useState(() => {
    if (!isOnThisComputer()) return null;
    return (path: string, line: number) => {
      const place = filePlaceRef.current;
      if (!place) return;
      api.openInEditor({ project_id: place.projectId, thread_id: place.threadId, path, from_repository: true, line })
        .then(({ opened_in }) => notify(`Opened in ${opened_in}`), (err) => notify(errorText(err), { tone: "danger" }));
    };
  });

  // Keep browser/macOS window title synced with live Needs-Me attention count!
  const alerts = useAlerts();
  const attentionCountGlobal = useMemo(() => {
    let count = 0;
    for (const node of tree) {
      for (const tn of node.threads) {
        if (isMuted(alerts, tn.thread.id, node.project.id)) continue;
        if (
          tn.live_status === "approval" ||
          tn.live_status === "input" ||
          tn.live_status === "attention" ||
          tn.live_status === "error" ||
          tn.lanes.some((l) => l.status === "awaiting_approval")
        ) {
          count++;
        }
      }
    }
    return count;
  }, [tree, alerts]);

  useEffect(() => {
    const name = PANE ? (activeThread?.title ?? "NB Code") : "NB Code";
    document.title = attentionCountGlobal > 0 && !PANE ? `(${attentionCountGlobal}) ${name}` : name;
    // The number on the icon of an installed app. Not every browser has one, or may use it.
    if (!PANE) void navigator.setAppBadge?.(attentionCountGlobal).catch(() => {});
  }, [attentionCountGlobal, activeThread?.title]);

  const jumpToNextAttentionThread = () => {
    const rank = (k: string) =>
      k === "approval" ? 0 : k === "input" || k === "attention" ? 1 : k === "error" ? 2 : 3;
    const candidates: Array<{ thread: Thread; rank: number }> = [];
    for (const node of treeRef.current) {
      for (const tn of node.threads) {
        const hasApp = tn.lanes.some((l) => l.status === "awaiting_approval");
        if (tn.live_status === "approval" || hasApp) {
          candidates.push({ thread: tn.thread, rank: 0 });
        } else if (tn.live_status === "input" || tn.live_status === "attention") {
          candidates.push({ thread: tn.thread, rank: 1 });
        } else if (tn.live_status === "error") {
          candidates.push({ thread: tn.thread, rank: 2 });
        } else if (tn.live_status === "done") {
          candidates.push({ thread: tn.thread, rank: 3 });
        }
      }
    }
    candidates.sort((a, b) => a.rank - b.rank || rank(a.thread.status) - rank(b.thread.status));
    if (candidates.length === 0) {
      notify("All clear — no threads waiting on you");
      return;
    }
    const curIdx = candidates.findIndex((c) => c.thread.id === selectedThreadIdRef.current);
    openThread(candidates[(curIdx + 1) % candidates.length].thread);
  };

  const handleExportThread = async (targetThread?: Thread | null) => {
    const t = targetThread ?? activeThread;
    if (t) await handleExportThreads([t.id]);
    else notify("Select a thread to export");
  };

  /** One file, also for several threads: a browser asks before it saves more than one. */
  const handleExportThreads = async (ids: string[]) => {
    try {
      const parts: string[] = [];
      let title = `${ids.length} threads`;
      for (const id of ids) {
        const st = await loadWholeThread(id);
        const own = st.thread.kind === "master" ? "Master" : st.thread.title;
        parts.push(
          threadAsMarkdown({
            projectTitle: st.project.title,
            threadTitle: own,
            branch: st.radar.git.is_git_repo ? st.radar.git.branch : undefined,
            model: st.thread.model,
            timeline: st.timeline,
          }),
        );
        if (ids.length === 1) title = `${st.project.title}-${own}`;
      }
      saveMarkdown(title, parts.join("\n\n"));
      notify(ids.length === 1 ? "Exported as Markdown" : `${ids.length} threads exported as one Markdown file`, { tone: "success" });
    } catch (e) {
      notify(`Export failed: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleForkThread = async (targetThread?: Thread | null, upToItemId?: string) => {
    const t = targetThread ?? activeThread;
    if (!t) {
      notify("Select a thread to fork");
      return;
    }
    const epoch = selectionEpochRef.current;
    try {
      const res = await api.forkThread(t.id, { up_to_item_id: upToItemId });
      if (selectionEpochRef.current === epoch) openThread(res.thread);
      void refreshAll();
      notify(
        upToItemId
          ? `Forked up to that message: “${res.thread.title}”`
          : `Forked: “${res.thread.title}”`,
        { tone: "accent" },
      );
    } catch (e) {
      notify(`Could not fork the thread: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const refreshThreadWorktreeStatus = async (tid: string) => {
    setWorktreeStatusLoading(true);
    try {
      const res = await api.threadWorktreeStatus(tid);
      setWorktreeStatusByThread((prev) => ({ ...prev, [tid]: res.status ?? null }));
    } catch {
      // ignore transient status errors
    } finally {
      setWorktreeStatusLoading(false);
    }
  };

  const handleBtw = async (question: string) => {
    const t = activeThread;
    if (!t) {
      notify("Select a thread to ask a /btw side question", { tone: "warning" });
      return;
    }
    const cleanQ = question.trim();
    if (!cleanQ) return;
    try {
      const res = await api.btwThread(t.id, { question: cleanQ });
      setBtwByThread((prev) => {
        const list = prev[t.id] ?? [];
        if (list.some((x) => x.id === res.btw_id)) return prev;
        return {
          ...prev,
          [t.id]: [
            ...list,
            {
              id: res.btw_id,
              question: res.question,
              status: "running",
              answer: "",
              model: res.model,
              startedAt: Date.now(),
            },
          ],
        };
      });
    } catch (err) {
      insertIntoComposer(`/btw ${cleanQ}`, t.id);
      notify(`Could not ask the side question: ${errorText(err)}`, { tone: "danger" });
    }
  };

  const handleCreateCheckpoint = async () => {
    const t = activeThread;
    if (!t) return;
    const res = await api.createCheckpoint(t.id, "Saved by you");
    editThreadState(t.id, (st) => ({ ...st, checkpoints: [res.checkpoint, ...(st.checkpoints ?? [])] }));
  };

  const rewindCheckpoint = async (cp: TurnCheckpoint, mode: RewindMode) => {
    const t = activeThread;
    if (!t) return;
    const res = await api.rewindCheckpoint(t.id, cp.id, mode);
    await reloadThread(t.id);
    if (t.worktree_path) void refreshThreadWorktreeStatus(t.id);
    if (res.restored_prompt) insertIntoComposer(res.restored_prompt, t.id);
    notify(mode === "chat_only" ? "The chat is back at that point" : "Your files are back as they were", {
      tone: "success",
      ...undoForFiles(t.id, res.safety_checkpoint_id),
    });
  };

  /** Offers to put the files back as they were before a rewind. */
  const undoForFiles = (tid: string, checkpointId?: string | null) =>
    checkpointId
      ? {
          actionLabel: "Undo for files",
          onAction: () =>
            void api.rewindCheckpoint(tid, checkpointId, "code_only").then(
              async () => {
                await reloadThread(tid);
                notify("Your files are as they were before the rewind", { tone: "success" });
              },
              (err) => notify(`That could not be undone: ${errorText(err)}`, { tone: "danger" }),
            ),
          durationMs: 20_000,
        }
      : {};

  /** Goes back to a sent message, with its words in the message box again. */
  const editFromHere = async (t: Thread, message: TimelineItem, files: boolean) => {
    const { safety_checkpoint_id } = await api.rewindToMessage(t.id, message.id, files);
    await reloadThread(t.id);
    if (t.worktree_path) void refreshThreadWorktreeStatus(t.id);
    const aside = await editInBox(t.id, toDraft(message.content));
    const done = [files && "Your files are back as they were.", aside].filter(Boolean).join(" ");
    if (done) notify(done, undoForFiles(t.id, safety_checkpoint_id));
  };

  const handleToggleWorkspaceMode = async (mode: WorkspaceMode) => {
    const t = activeThread;
    if (!t || t.kind === "master") return;
    try {
      const place = mode === "boat" ? ON_BOAT : "";
      if (t.runs_on && !t.worktree_path) {
        // It has a place without a copy, since that was merged or discarded.
        await workIn(t, { kind: mode });
      } else if (mode !== "local" && t.worktree_path) {
        await moveThread(t, place);
      } else if (mode !== "local") {
        await api.enableThreadWorktree(t.id, { runs_on: place });
        await reloadThread(t.id);
        void refreshThreadWorktreeStatus(t.id);
        notify(place ? "This thread works on Boat, in its own copy of the project" : "This thread now works in its own copy of the project", { tone: "accent" });
      } else if (t.worktree_path) {
        void refreshThreadWorktreeStatus(t.id);
        setWorktreeToDiscard(t);
      }
    } catch (err) {
      notify(`The worktree could not be made: ${errorText(err)}`, { tone: "danger" });
    }
  };

  /** From its next reply on. */
  const moveThread = async (t: Thread, runs_on: string) => {
    try {
      await change(
        () => editThread(t.id, { runs_on }),
        () => api.updateThread(t.id, { runs_on }),
      );
      notify(runs_on ? "This thread works on Boat from your next message on" : "This thread works on this computer from your next message on", { tone: "accent" });
    } catch (err) {
      notify(errorText(err), { tone: "danger" });
    }
    await reloadThread(t.id);
  };

  /** The page that asked shows why it didn't work. */
  const workIn = async (t: Thread, place: Environment) => {
    await orLose((anyway) => chooseEnvironment(t.id, place, anyway));
    await reloadThread(t.id);
    void refreshThreadWorktreeStatus(t.id);
    const where = place.kind === "container" ? "in a container" : place.kind === "ssh" ? `on ${place.host}` : place.kind === "boat" ? "on Boat" : "on this computer";
    notify(`This thread works ${where} from your next message on`, { tone: "accent" });
  };

  /** The daemon changed this thread. They may be looking at another one by now. */
  const reloadThread = async (tid: string) => {
    answers.outdate(tid);
    if (tid !== selectedThreadIdRef.current) threadStateCacheRef.current.delete(tid);
    await refreshNow();
  };

  const restoreWorktree = async (t: Thread) => {
    try {
      await api.restoreThreadWorktree(t);
      await reloadThread(t.id);
      void refreshThreadWorktreeStatus(t.id);
      notify("The worktree is back", { tone: "success" });
    } catch (err) {
      notify(errorText(err), { tone: "danger" });
    }
  };

  /** Takes the threads that were not chosen out of the archive, each with its copy. */
  const bringBack = async (threads: Thread[]) => {
    for (const t of threads) {
      try {
        await api.updateThread(t.id, { status: "active" });
      } catch (err) {
        notify(errorText(err), { tone: "danger" });
        continue;
      }
      await restoreWorktree(t);
    }
    await refreshAll();
  };

  const discardWorktree = async (t: Thread) => {
    await orLose((anyway) => api.discardThreadWorktree(t.id, anyway));
    setWorktreeStatusByThread((prev) => ({ ...prev, [t.id]: null }));
    await reloadThread(t.id);
    notify(`Worktree discarded. The thread goes on in ${t.runs_on ? "a new one" : "the project folder"}.`, {
      actionLabel: "Undo",
      onAction: () => void restoreWorktree(t),
      durationMs: 20_000,
    });
  };

  useEffect(() => {
    setRewindTarget(null);
    setEditTarget(null);
    setTryAgainTarget(null);
    stopVoiceReadback();
    if (!activeThread?.id || !activeThread.worktree_path) return;
    void refreshThreadWorktreeStatus(activeThread.id);
    const onDone = (e: Event) => {
      const d = (e as CustomEvent<{ threadId?: string }>).detail;
      if (d?.threadId === activeThread.id) {
        void refreshThreadWorktreeStatus(activeThread.id);
      }
    };
    window.addEventListener("nb-turn-complete", onDone);
    return () => window.removeEventListener("nb-turn-complete", onDone);
  }, [activeThread?.id, activeThread?.worktree_path]);

  // Listen for DiffInspector inline review comments or external draft inserts
  useEffect(() => {
    const onInsert = (e: Event) => {
      const text = (e as CustomEvent<{ text?: string }>).detail?.text;
      if (text?.trim()) insertIntoComposer(text.trim());
    };
    window.addEventListener("nb-composer-insert", onInsert);
    return () => window.removeEventListener("nb-composer-insert", onInsert);
  }, [panelBeside]);

  useQuotes({
    threadId: activeThread?.id ?? null,
    openMessage: (threadId, itemId) => {
      if (threadId !== selectedThreadIdRef.current) openById(threadId);
      setSearchJump({ threadId, itemId });
    },
    show: scroll.show,
  });

  // Scroll to a search hit, loading older messages until it is there.
  useEffect(() => {
    if (!searchJump || threadState?.thread.id !== searchJump.threadId) return;
    const { threadId, itemId } = searchJump;
    let cancelled = false;
    const isLoaded = () =>
      threadStateRef.current?.thread.id === threadId &&
      threadStateRef.current.timeline.some((x) => x.id === itemId);
    const jump = async () => {
      while (!isLoaded() && !cancelled && (await loadOlder(200)));
      if (!isLoaded() && !cancelled) {
        // The page on screen may come from the cache; look at the newest messages once.
        await fetchThread(threadId, undefined, 200);
      }
      if (cancelled) return;
      setSearchJump(null);
      if (!isLoaded()) {
        notify("That message is no longer in this thread", { tone: "warning" });
        return;
      }
      jumpToTimelineItem(itemId);
    };
    jump().catch((err) => {
      if (cancelled) return;
      setSearchJump(null);
      notify(`Could not load that message: ${errorText(err)}`, { tone: "danger" });
    });
    return () => {
      cancelled = true;
    };
  }, [searchJump, threadState?.thread.id]);

  // Optional Hands-Free Voice Auto-Read on completed assistant turns for the active thread
  useEffect(() => {
    if (EMBEDDED || !autoReadVoice || !threadState || turnRunning) return;
    const latest = [...threadState.timeline].reverse().find((x) => x.role === "assistant" && x.content.trim());
    if (!latest) return;
    if (lastSpokenAssistantIdRef.current === null) {
      lastSpokenAssistantIdRef.current = latest.id;
      return;
    }
    if (latest.id !== lastSpokenAssistantIdRef.current) {
      lastSpokenAssistantIdRef.current = latest.id;
      void speakMessageText(latest.id, latest.content).catch(() => {});
    }
  }, [autoReadVoice, threadState?.timeline, turnRunning]);

  const handleContextWindowChange = async (nextCtx: number | null) => {
    const t = activeThread;
    if (!t) return;
    try {
      await change(
        () => editThread(t.id, { context_window_override: nextCtx }),
        () => api.updateThread(t.id, { context_window_override: nextCtx ?? 0 }),
      );
      notify(
        nextCtx
          ? `Context window set to ${nextCtx >= 950_000 ? "1M" : `${Math.round(nextCtx / 1000)}K`}`
          : "Context window reset to model default",
        { tone: "accent" },
      );
    } catch (err) {
      notify(`Could not change the context window: ${errorText(err)}`, { tone: "danger" });
    }
  };

  const handleSelectGlobalSearchHit = (hit: GlobalSearchHit) => {
    setGlobalSearch(null);
    uncover();
    if (hit.thread_id) {
      openById(hit.thread_id);
      setSearchJump({ threadId: hit.thread_id, itemId: hit.item_id });
    } else {
      openProject(hit.project_id);
    }
  };

  useEffect(() => {
    if (!PANE) saveSetting("nb-code-theme", theme);
    return showTheme(theme);
  }, [theme]);

  useKeyboardInset();

  // A pane follows the theme and zoom of the app it belongs to.
  useEffect(() => {
    if (!PANE) return;
    const onStorage = (e: StorageEvent) => {
      if (e.key === "nb-code-theme") setTheme(normalizeTheme(e.newValue));
      if (e.key === "nb-code-zoom" && !EMBEDDED) setZoom(Number.parseFloat(e.newValue ?? "") || 1);
    };
    // Browsers differ on whether a zoomed page also scales the frames inside it. Compare the
    // frame's width as each side measures it and make up the difference.
    const matchFrame = () => {
      const outer = window.frameElement?.clientWidth;
      if (outer) setZoom(Math.round((window.innerWidth / outer) * 100) / 100);
    };
    window.addEventListener("storage", onStorage);
    if (EMBEDDED) {
      matchFrame();
      window.addEventListener("resize", matchFrame);
    }
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener("resize", matchFrame);
    };
  }, []);

  useEffect(() => {
    if (!PANE) saveSetting("nb-code-zoom", zoom.toFixed(2));
    if (isNativeTauriDesktop()) {
      // Native WKWebView zoom handles scaling cleanly with 100% viewport fill; never double-zoom via CSS!
      document.documentElement.style.zoom = "";
      document.documentElement.style.removeProperty("--nb-zoom");
    } else {
      // Standard CSS Zoom Level 1 scales viewport & 100% flex boxes cleanly (50%–300%) with zero shrinkage!
      document.documentElement.style.zoom = String(zoom);
      document.documentElement.style.setProperty("--nb-zoom", String(zoom));
    }
  }, [zoom]);

  useEffect(() => {
    if (PANE) return;
    if (sessionStorage.getItem("nb-code-chats-restored")) {
      sessionStorage.removeItem("nb-code-chats-restored");
      notify("Backup restored", { tone: "success", actionLabel: "Details", onAction: () => openSettingsTab("privacy") });
    }
    // Settings say more. Without them there is nothing to announce either.
    api.storage().then(({ recovery }) => {
      if (!recovery || localStorage.getItem("nb-code-recovery-seen") === recovery.damaged_file) return;
      localStorage.setItem("nb-code-recovery-seen", recovery.damaged_file);
      notify(
        // Short, because a phone shows one line of about 30 letters.
        recovery.restored ? "Chats restored from a backup" : "The chats file was damaged",
        { tone: "warning", actionLabel: "Details", onAction: () => openSettingsTab("privacy"), durationMs: 60_000 },
      );
    }, () => {});
  }, []);

  useEffect(() => {
    const onNativeZoom = (e: Event) => {
      const detail = (e as CustomEvent<number>).detail;
      if (typeof detail === "number" && Number.isFinite(detail)) {
        document.documentElement.style.zoom = "";
        document.documentElement.style.removeProperty("--nb-zoom");
        setZoom(detail);
        notify(`Zoom ${Math.round(detail * 100)}%`);
      }
    };
    const onNativeOpenUpdates = () => openSettingsTab("updates");
    const onNativeOpenWhatsNew = () => {
      setWhatsNewIncoming(false);
      setShowWhatsNew(true);
    };
    window.addEventListener("nb-zoom", onNativeZoom);
    window.addEventListener("nb-open-updates", onNativeOpenUpdates);
    window.addEventListener("nb-open-whats-new", onNativeOpenWhatsNew);
    return () => {
      window.removeEventListener("nb-zoom", onNativeZoom);
      window.removeEventListener("nb-open-updates", onNativeOpenUpdates);
      window.removeEventListener("nb-open-whats-new", onNativeOpenWhatsNew);
    };
  }, []);

  const setZoomLevel = (target: number) => {
    const clamped = Math.min(3.0, Math.max(0.5, Math.round(target * 20) / 20));
    if (isNativeTauriDesktop() && window.__TAURI_INTERNALS__?.invoke) {
      document.documentElement.style.zoom = "";
      document.documentElement.style.removeProperty("--nb-zoom");
      void window.__TAURI_INTERNALS__.invoke("set_native_zoom", { factor: clamped }).catch(() => {
        setZoom(clamped);
        notify(`Zoom ${Math.round(clamped * 100)}%`);
      });
      return;
    }
    setZoom(clamped);
    notify(`Zoom ${Math.round(clamped * 100)}%`);
  };

  const adjustBrowserZoom = (delta: number | null) => {
    const target = delta === null ? 1.0 : zoom + delta;
    setZoomLevel(target);
  };

  /** When each provider was last asked for its models. Not kept after an error, so that the next look asks again. */
  const modelsAskedAt = useRef(new Map<string, number>());
  const ensureModels = (pid: string, describe?: string) => {
    const asked = describe ? `${pid} ${describe}` : pid;
    if (!pid || Date.now() - (modelsAskedAt.current.get(asked) ?? 0) < MODELS_FRESH_MS) return;
    modelsAskedAt.current.set(asked, Date.now());
    api
      .providerModels(pid, describe)
      .then((res) => {
        if (res.error) modelsAskedAt.current.delete(asked);
        setModelsByProvider((prev) => (res.error && prev[pid] ? prev : reuse(prev, { ...prev, [pid]: res.models })));
      })
      .catch(() => modelsAskedAt.current.delete(asked));
  };

  const refreshClusterDevices = async () => {
    try {
      const ts = await api.tailscaleStatus(false);
      if (ts.default_thread_host) setDefaultThreadHost(ts.default_thread_host);
      setClusterDevices(threadMachines(ts));
    } catch {
      // keep local Mac fallback
    }
  };

  useEffect(() => {
    void refreshClusterDevices();
    void loadCrew().catch(() => {});
  }, []);

  const refreshStatusNow = async () => {
    const asked = answers.ask();
    try {
      const s = await api.status(AbortSignal.timeout(BACKGROUND_MS));
      if (!s.cluster) refreshAllSoon();
      if (!answers.accept("status", asked)) return;
      learnModelNames(s.model_names);
      learnOwnModels(s.own_models);
      learnFavoriteModels(s.favorite_models);
      // What an answer leaves out is still being found out. A daemon that was put back to an older one leaves this out for good.
      setSys((prev) => reuse(prev, { ...prev, ...s, tells_changes: s.tells_changes }));
    } catch {
      // The next refresh catches up.
    }
  };

  const showWorkspace = (w: WorkspaceTree) => {
    if (w.model_names) learnModelNames(w.model_names);
    if (w.own_models !== undefined) learnOwnModels(w.own_models);
    setTree((prev) => reuse(prev, w.nodes));
    if (w.profiles) setProfiles((prev) => reuse(prev, w.profiles!));
    if (w.active_profile_id !== undefined) setActiveProfileId(w.active_profile_id ?? null);
    if (w.default_thread_host) setDefaultThreadHost(w.default_thread_host);
    setArrangement((prev) => reuse(prev, { project_sort: w.project_sort ?? null, project_order: w.project_order ?? NONE }));
  };

  /** On another device: what was here last time, until the answers arrive. Which thread opens is left to those. */
  const showKept = async () => {
    const asked = answers.ask();
    const tid = selectedThreadIdRef.current;
    const [w, st] = await Promise.all([api.keptWorkspaceTree(), tid ? api.keptThreadState(tid, NEWEST_PAGE) : null]);
    if (w && answers.accept("workspace", asked)) showWorkspace({ ...w, nodes: treeAsKept(w.nodes) });
    if (tid && st && answers.accept(tid, asked)) showThreadState(threadAsKept(st));
  };

  const refreshThreadsNow = async () => {
    const asked = answers.ask();
    try {
      const answer = await api.workspaceTree(AbortSignal.timeout(BACKGROUND_MS));
      // A copy: the answer itself is kept, and given again when the daemon says that nothing changed.
      const w = { ...answer, nodes: news.nodes(answer.nodes, asked) };
      if (!answers.accept("workspace", asked)) return;
      showWorkspace(w);
      setTreeLoaded(true);

      // Select an initial project/thread ONLY ONCE on first boot (never auto-swap away from user's active chat!)
      if (w.nodes.length === 0) {
        if (!selectedThreadIdRef.current) select(null, null);
        setViewLoaded(true);
      }
      if (!hasInitializedSelectionRef.current && w.nodes.length > 0) {
        hasInitializedSelectionRef.current = true;
        const curPid = selectedProjectIdRef.current;
        const curTid = selectedThreadIdRef.current;
        // A linked thread may be archived, so it isn't in the tree. Loading it decides.
        const savedTidValid =
          Boolean(curTid) &&
          (curTid === LINK.threadId ||
            w.nodes.some((n) => n.threads.some((t) => t.thread.id === curTid)));
        const savedPidValid = Boolean(curPid) && w.nodes.some((n) => n.project.id === curPid);
        if (!savedTidValid && !savedPidValid) {
          const firstWithThread = w.nodes.find((n) => n.threads.length > 0);
          if (firstWithThread) select(firstWithThread.project.id, firstWithThread.threads[0].thread.id);
          else select(w.nodes[0].project.id, null);
        } else if (!curTid) {
          const latest = curPid && landingIn(w.nodes, curPid);
          if (latest) select(curPid, latest.id);
          else loadAgain();
        }
      }
    } catch {
      // The connection banner says so, and the next refresh catches up.
    }
  };

  const refreshThreadsRef = useRef(refreshThreadsNow);
  refreshThreadsRef.current = refreshThreadsNow;
  const [refreshAll] = useState(() => {
    const status = coalesce(refreshStatusNow);
    const threads = coalesce(() => refreshThreadsRef.current());
    // The status asks computers and providers, which can take seconds, so the threads don't wait for it.
    return async () => {
      await Promise.all([status(), threads()]);
    };
  });
  // Agents on every project report changes. Take those in at most about once a second.
  const refreshSoonTimer = useRef<number | null>(null);
  const refreshAllSoon = () => {
    refreshSoonTimer.current ??= window.setTimeout(() => {
      refreshSoonTimer.current = null;
      void refreshAll();
    }, 900);
  };

  const refreshShownNow = async () => {
    const [pid, tid, lid] = [selectedProjectIdRef.current, selectedThreadIdRef.current, selectedLaneIdRef.current];
    const signal = AbortSignal.timeout(BACKGROUND_MS);
    // Not waited for: one that never answers would hold up every later refresh of the thread.
    if (pid && lid) void refreshLane(pid, lid);
    try {
      if (tid) await fetchThread(tid, signal);
      else if (pid) await fetchProject(pid, signal);
    } catch {
      // Keep what is on screen. The connection banner explains a lost connection.
    }
  };
  const refreshShownRef = useRef(refreshShownNow);
  refreshShownRef.current = refreshShownNow;
  /** Bring the thread or project on screen up to date, with the helper that is open in it. */
  const [refreshShown] = useState(() => coalesce(() => refreshShownRef.current()));
  const refreshNow = async () => {
    await Promise.all([refreshShown(), refreshAll()]);
  };

  /** Load the view that was just selected. */
  const openSelected = async (signal: AbortSignal) => {
    const [pid, tid] = [selectedProjectIdRef.current, selectedThreadIdRef.current];
    if (!tid && !pid) return;
    // Which thread a link to a project opens is only known once the list of threads is here.
    if (!tid && !hasInitializedSelectionRef.current) return;
    setLoadError(null);
    try {
      if (tid) await fetchThread(tid, signal);
      else if (pid) await fetchProject(pid, signal);
    } catch (err) {
      if (signal.aborted) return;
      if (tid && err instanceof ApiError && err.status === 404) {
        notify("That thread no longer exists", { tone: "warning" });
        if (!PANE) {
          // The start page of its project. Some other thread instead would look like the one that was asked for.
          const known = treeRef.current.some((node) => node.project.id === pid);
          // On a fresh start nothing is known yet, and the first thread opens.
          if (!known) hasInitializedSelectionRef.current = false;
          select(known ? pid : null, null);
          void refreshAll();
          return;
        }
      }
      setLoadError(errorText(err));
    }
    setViewLoaded(true);
  };

  const withNews = (shown: LaneDetailPayload, asked: number): LaneDetailPayload => {
    const [lane] = news.lanes([shown.lane], asked);
    const child_lanes = shown.child_lanes && news.lanes(shown.child_lanes, asked);
    return lane === shown.lane && child_lanes === shown.child_lanes ? shown : { ...shown, lane, child_lanes };
  };
  const newsTimer = useRef<number | null>(null);
  const newsShownAt = useRef(0);
  /** Put what events said on screen. Many come together, and each time the list is drawn again. */
  const showNewsSoon = () => {
    newsTimer.current ??= window.setTimeout(() => {
      newsTimer.current = null;
      const shown = newsShownAt.current;
      newsShownAt.current = answers.ask();
      setTree((prev) => news.nodes(prev, shown));
      setLoadedProject((prev) => prev && news.state(prev, shown));
      setLoadedLane((prev) => prev && withNews(prev, shown));
      const open = threadStateRef.current;
      const st = open && news.state(open, shown);
      if (st && st !== open) showThreadState(st);
    }, 450);
  };

  const refreshLane = async (pid: string, lid: string) => {
    const asked = answers.ask();
    try {
      const res = await api.laneTimeline(pid, lid, AbortSignal.timeout(BACKGROUND_MS));
      if (answers.accept(lid, asked)) setLoadedLane((prev) => reuse(prev, withNews(res, asked)));
    } catch {}
  };

  // Clear cross-project search state when switching projects
  useEffect(() => {
    setRecallQ("");
    setRecallOut(null);
    setRecallError(null);
    setRwQ("");
    setRwOut(null);
    setRwError(null);
  }, [selectedProjectId]);

  // Auto-open integrated terminal inside Workbench Side Panel whenever user clicks "Run" on a shell code block
  const terminalCommands = useRef<string[]>([]);
  useEffect(() => {
    const onRun = (e: Event) => {
      if (PANE && LINK.threadId) openInMainWindow({ threadId: LINK.threadId, panel: "terminal" });
      else {
        // The terminal may still have to load: it takes its commands from here once it can run them.
        terminalCommands.current.push((e as CustomEvent<{ command: string }>).detail.command);
        openPanel("terminal");
      }
    };
    window.addEventListener("nb-terminal-run", onRun);
    return () => window.removeEventListener("nb-terminal-run", onRun);
  }, []);

  useEffect(() => {
    const onWalletChanged = () => void refreshAll();
    window.addEventListener(WALLET_CHANGED, onWalletChanged);
    return () => window.removeEventListener(WALLET_CHANGED, onWalletChanged);
  }, [refreshAll]);

  useEffect(() => {
    void showKept();
    void refreshAll();
    if (PANE) {
      const timer = window.setInterval(() => void refreshNow(), 30_000);
      return () => window.clearInterval(timer);
    }
    // Load live update status (non-blocking SWR) without auto-popping blocking modals over chat
    fetch("/api/settings")
      .then((r) => (r.ok ? r.json() : null))
      .then((cfg: { onboarding_completed?: boolean } | null) => {
        if (cfg && cfg.onboarding_completed === false) {
          setShowOnboarding(true);
        }
      })
      .catch(() => {})
      .finally(() => {
        api
          .updatesStatus(false)
          .then((u) => {
            // Never slam a blocking release-notes modal over the user's workspace on startup;
            // surface quietly via the sidebar Updates/Version badge so the user opens it when ready.
            setUpdates(u);
          })
          .catch(() => {});
      });
    // Events say what changes. This is for one that got lost, and for what changes outside NB Code.
    const timer = window.setInterval(() => void refreshNow(), 30_000);
    const updatePoll = window.setInterval(() => {
      api
        .updatesStatus(false)
        .then((u) => setUpdates(u))
        .catch(() => {});
    }, 300_000);
    return () => {
      window.clearInterval(timer);
      window.clearInterval(updatePoll);
    };
  }, []);

  const threadIsOpen = (tid: string) =>
    selectedThreadIdRef.current === tid || splitShownRef.current.includes(tid);
  const threadIsWatched = (tid: string) => threadIsOpen(tid) && windowIsWatched();
  /** The host window speaks for its panes; a popped-out pane only for its own thread. */
  const alertsBelongElsewhere = (tid: string) =>
    PANE && (hostWindow() !== null || tid !== LINK.threadId);
  const notices = useNotices({
    threads: () => [selectedThreadIdRef.current, ...splitShownRef.current].filter((id) => id !== null),
    send: (text) => eventSocketRef.current?.send(text),
    say: (text, failed) => notify(text, { tone: failed ? "danger" : "default" }),
  });

  /** Mark a thread in the sidebar and say so in this window. The daemon tells people who look elsewhere. */
  const announce = (
    tid: string,
    status: "input" | "approval" | "done" | "attention" | "error",
    detail: string,
    alert: { headline: string; body: string; action: string; durationSecs?: number },
    isNew = false,
  ) => {
    const node = treeRef.current.find((n) => n.threads.some((tn) => tn.thread.id === tid));
    if (!isNew) editTreeThread(tid, { live_status: status, live_detail: detail });
    if (alertsBelongElsewhere(tid)) return;
    // A thread that was just opened: the list has it in a moment, and says whose it is and whether this still holds.
    if (!node && !isNew) return void window.setTimeout(() => announce(tid, status, detail, alert, true), 1500);
    if (isNew && node?.threads.find((tn) => tn.thread.id === tid)?.live_status !== status) return;
    const thread = node?.threads.find((tn) => tn.thread.id === tid)?.thread;
    const label = thread ? `${projectName(node!.project.title)} / ${thread.title}` : "A thread";
    if (threadIsOpen(tid)) {
      readOut(`The agent ${alert.headline}. ${alert.body}`);
      return;
    }
    // Its question shows in the message box of the thread that leads it.
    if (status === "input" && led.some((tn) => tn.thread.id === tid)) return;
    if ((status === "done" && ((alert.durationSecs ?? 0) < 15 || isPutOff(thread))) || mutedNow(tid, node?.project.id ?? "")) return;
    notify(`${label} ${alert.headline}`, {
      tone: status === "error" ? "danger" : status === "done" ? "success" : "warning",
      actionLabel: alert.action,
      onAction: () => openById(tid),
    });
  };

  const pendingEventsRef = useRef(new Map<string, StreamEvent[]>());
  /** Threads whose stream has ended, but whose `turn_complete` is still to come. */
  const endingRef = useRef(new Set<string>());
  const flushTimersRef = useRef<{ shown?: number; others?: number }>({});
  /** Take in the stream events that arrived, for the thread on screen or for all. */
  const flushEvents = (which: "shown" | "others") => {
    window.clearTimeout(flushTimersRef.current[which]);
    flushTimersRef.current[which] = undefined;
    for (const [tid, events] of pendingEventsRef.current) {
      if (which === "shown" && tid !== selectedThreadIdRef.current) continue;
      const turn = turnsRef.current[tid];
      // A new run waits a moment for the last reply to be on screen as a saved message.
      if (turn?.replaceSince && Date.now() - turn.replaceSince < 3000) {
        flushSoon("shown");
        continue;
      }
      pendingEventsRef.current.delete(tid);
      setTurn(tid, events.reduce(applyEvent, turn ?? partialTurn(tid)));
    }
  };
  // Text is taken in a few times a second. Every event on its own would redraw far too often.
  const flushSoon = (which: "shown" | "others") => {
    flushTimersRef.current[which] ??= window.setTimeout(() => flushEvents(which), which === "shown" ? 65 : 450);
  };

  /** Events were missed. What the daemon has now replaces every running turn. */
  const catchUp = () => {
    pendingEventsRef.current.clear();
    endingRef.current.clear();
    for (const [tid, turn] of Object.entries(turnsRef.current)) {
      setTurn(tid, tid === selectedThreadIdRef.current ? { ...turn, replaceSince: Date.now() } : null);
    }
    void refreshNow();
    void loadCrew().catch(() => {});
    devicesChanged();
  };

  const onEventMessage = (data: string) => {
    const env = JSON.parse(data) as {
      thread_id?: string;
      project_id?: string;
      event?:
        | StreamEvent
        | {
            type:
              | "stopped"
              | "turn_complete"
              | "question_closed"
              | "queue_updated"
              | "thread_updated"
              | "thread_woke"
              | "rule_ran"
              | "resync"
              | "chats_restored"
              | "pull_requests_changed"
              | "code_reviews_changed"
              | "lane_updated"
              | "crew_updated"
              | "devices_changed"
              | "environment"
              | "crew_answered"
              | "btw_started"
              | "btw_delta"
              | "btw_done"
              | "btw_error"
              | "secret_prompt_requested"
              | "secret_prompt_resolved"
              | "sign_ins_changed"
              | "spending_warning"
              | "shortcuts_changed"
              | "favorite_models_changed"
              | "swarm_updated"
              | "memories_changed"
              | "workspace_diff_updated"
              | "thread_compacted"
              | "settings_updated"
              | "approval_decided"
              | "goal_updated"
              | "plan_updated"
              | "arena_updated"
              | "goal_checking"
              | "turn_waits"
              | "background_changed"
              | "activity"
              | "list_changed"
              | "message_taken_back"
              | "automation_updated"
              | "watched"
              | "action_run_changed";
            automation?: Automation;
            tasks?: BackgroundTask[];
            favorite_models?: FavoriteModel[];
            suggested?: { id: string; title: string }[];
            goal?: Goal | null;
            plan?: ThreadPlan | null;
            arena_id?: string;
            id?: string;
            run?: ActionRun;
            prompt_id?: string;
            ok?: boolean;
            lane_id?: string;
            of?: string;
            status?: string;
            live_activity?: string;
            provider_id?: string;
            root?: string;
            additions?: number;
            deletions?: number;
            files?: number;
            btw_id?: string;
            question?: string;
            answer?: string;
            title?: string;
            text?: string;
            model?: string;
            error?: string;
            name?: string;
            failed?: boolean;
            awaiting_approval?: boolean;
            needs_input?: boolean;
            attention?: "input" | "approval" | "done" | "attention" | "error";
            detail?: string;
            timed?: boolean;
          };
    };
    const tid = env.thread_id || "";
    const ev = env.event;
    if (!ev || notices.take(ev)) return;

    if (ev.type === "watched") {
      const thread = treeRef.current.flatMap((node) => node.threads).find((tn) => tn.thread.id === tid)?.thread;
      if (threadIsWatched(tid) || alertsBelongElsewhere(tid) || isPutOff(thread) || mutedNow(tid, env.project_id ?? "")) return;
      notify(ev.title!, { actionLabel: "Open", onAction: () => openById(tid) });
      return;
    }

    if (ev.type === "btw_started" && tid && ev.btw_id) {
      const bid = ev.btw_id;
      setBtwByThread((prev) => {
        const list = prev[tid] ?? [];
        if (list.some((x) => x.id === bid)) return prev;
        return {
          ...prev,
          [tid]: [
            ...list,
            {
              id: bid,
              question: ev.question ?? "",
              status: "running",
              answer: "",
              model: ev.model,
              startedAt: Date.now(),
            },
          ],
        };
      });
      return;
    }
    if (ev.type === "btw_delta" && tid && ev.btw_id) {
      const bid = ev.btw_id;
      const chunk = ev.text ?? "";
      if (chunk) {
        setBtwByThread((prev) => ({
          ...prev,
          [tid]: (prev[tid] ?? []).map((x) =>
            x.id === bid ? { ...x, answer: x.answer + chunk } : x,
          ),
        }));
      }
      return;
    }
    if (ev.type === "btw_done" && tid && ev.btw_id) {
      const bid = ev.btw_id;
      setBtwByThread((prev) => ({
        ...prev,
        [tid]: (prev[tid] ?? []).map((x) =>
          x.id === bid
            ? {
                ...x,
                status: "done",
                answer: ev.answer || x.answer,
                model: ev.model || x.model,
                finishedAt: Date.now(),
              }
            : x,
        ),
      }));
      return;
    }
    if (ev.type === "btw_error" && tid && ev.btw_id) {
      const bid = ev.btw_id;
      setBtwByThread((prev) => ({
        ...prev,
        [tid]: (prev[tid] ?? []).map((x) =>
          x.id === bid
            ? {
                ...x,
                status: "error",
                error: ev.error || "Side question failed",
                finishedAt: Date.now(),
              }
            : x,
        ),
      }));
      return;
    }

    if (ev.type === "environment") {
      if (env.thread_id) environmentChanged(env.thread_id);
      return;
    }

    if (ev.type === "devices_changed") {
      devicesChanged();
      return;
    }

    if (ev.type === "crew_updated") {
      void loadCrew().catch(() => {});
      return;
    }

    if (ev.type === "crew_answered") {
      if (threadIsOpen(tid)) readOut(`${ev.name} ${ev.failed ? "could not finish" : "answered"}`);
      else if (!alertsBelongElsewhere(tid) && !mutedNow(tid, env.project_id ?? "")) {
        notify(`${ev.name} ${ev.failed ? "could not finish" : "answered"} in “${threadTitle(tid)}”`, {
          tone: ev.failed ? "danger" : "success",
          actionLabel: "Open",
          onAction: () => openById(tid),
        });
      }
      return;
    }

    if (ev.type === "activity") {
      // Whoever sees a reply end has read it. Its "turn_complete" tells the daemon so.
      const read = ev.status === "done" && threadIsWatched(ev.of!);
      news.thread(ev.of!, answers.ask(), read || !ev.status ? null : (ev.status as ThreadLiveStatus), ev.detail ?? null);
      showNewsSoon();
      return;
    }

    if (ev.type === "lane_updated") {
      crewMovedOn(ev);
      const id = ev.lane_id!;
      // With a model it begins something. Otherwise a helper at work only says what it does now.
      if (ev.status === "running" && ev.live_activity && !ev.provider_id) {
        const isListed = treeRef.current.some((node) => node.threads.some((tn) => tn.lanes.some((lane) => lane.id === id && lane.status === "running")));
        const wasHeardOf = news.helper(id, answers.ask(), ev.live_activity);
        showNewsSoon();
        // The answer that should have brought it into the open thread can get lost.
        const shown = threadStateRef.current;
        const isMissing = shown?.thread.id === tid && !shown.lanes.some((lane) => lane.id === id);
        if (!isMissing && (isListed || wasHeardOf)) return;
      } else {
        news.forgetHelper(id);
      }
      refreshAllSoon();
      void refreshShown();
      return;
    }

    if (ev.type === "list_changed") {
      refreshAllSoon();
      void refreshShown();
      return;
    }

    if (ev.type === "swarm_updated") {
      window.dispatchEvent(
        new CustomEvent("nb-swarm-updated", {
          detail: { project_id: env.project_id },
        }),
      );
      return;
    }

    if (ev.type === "memories_changed") {
      window.dispatchEvent(new CustomEvent("nb-memories-changed"));
      const [memory] = ev.suggested ?? [];
      if (memory && tid === selectedThreadIdRef.current && !EMBEDDED) {
        notify(`Should agents remember this? ${memory.title}`, {
          durationMs: 10_000,
          actionLabel: "Remember",
          onAction: () =>
            void api.updateMemory(memory.id, { status: "active" }).then(
              ({ replaced }) => notify(inPlaceOf("Remembered", replaced)),
              (e) => notify(`Could not remember it: ${errorText(e)}`, { tone: "danger" }),
            ),
        });
      }
      return;
    }

    if (ev.type === "automation_updated") {
      window.dispatchEvent(new CustomEvent("nb-automation-updated", { detail: ev.automation }));
      return;
    }

    if (ev.type === "rule_ran") {
      void refreshAll();
      if (!PANE) void tellRuleRuns(notify).catch(() => {});
      return;
    }

    if (ev.type === "thread_woke") {
      void refreshAll();
      if (ev.timed && !alertsBelongElsewhere(tid) && !mutedNow(tid, env.project_id ?? "")) {
        notify(`“${ev.title}” is back from snooze`, { tone: "accent", actionLabel: "Open", onAction: () => openById(tid) });
      }
      return;
    }

    if (ev.type === "action_run_changed") {
      window.dispatchEvent(new CustomEvent("nb-action-run", { detail: ev.run }));
      return;
    }

    if (ev.type === "settings_updated") {
      void refreshStatusNow();
      return;
    }

    if (ev.type === "thread_updated" || ev.type === "approval_decided") refreshAllSoon();
    if (ev.type === "thread_updated" || ev.type === "thread_compacted" || ev.type === "queue_updated" || ev.type === "approval_decided") {
      if (tid && selectedThreadIdRef.current === tid) void refreshShown();
      else threadStateCacheRef.current.delete(tid);
      return;
    }

    if (ev.type === "goal_updated") {
      editThreadState(tid, (st) => ({ ...st, goal: ev.goal }));
      return;
    }

    if (ev.type === "plan_updated" && tid && ev.plan) {
      const updatedPlan = ev.plan;
      editThreadState(tid, (st) => ({
        ...st,
        active_plan: updatedPlan,
      }));
      return;
    }

    if (ev.type === "arena_updated") {
      if (ev.arena_id && ev.arena_id === activeArenaIdRef.current) {
        void loadArena(ev.arena_id, true);
      }
      refreshAllSoon();
      return;
    }

    if (ev.type === "workspace_diff_updated") {
      news.folder(ev.root!, answers.ask(), { lines_added: ev.additions, lines_deleted: ev.deletions, changed_files: ev.files });
      showNewsSoon();
      return;
    }

    if (ev.type === "resync") {
      catchUp();
      return;
    }

    // Everything on the page may be another chat now, or none.
    if (ev.type === "chats_restored") {
      if (EMBEDDED) return;
      sessionStorage.setItem("nb-code-chats-restored", "1");
      window.location.reload();
      return;
    }

    if (ev.type === "code_reviews_changed") {
      window.dispatchEvent(new CustomEvent(REVIEWS_CHANGED, { detail: { projectId: env.project_id } }));
      return;
    }

    if (ev.type === "pull_requests_changed") {
      window.dispatchEvent(new CustomEvent("nb-pull-requests-changed", { detail: { threadId: tid } }));
      return;
    }

    if (ev.type === "spending_warning" && ev.text && !EMBEDDED) {
      notify(ev.text, { tone: "warning", actionLabel: "Limits", onAction: () => openSettingsTab("usage", undefined, "Spending limits"), durationMs: 20_000 });
      return;
    }
    if (ev.type === "shortcuts_changed") {
      if (!EMBEDDED) void loadShortcuts().catch(() => {});
      return;
    }
    if (ev.type === "favorite_models_changed") {
      answers.outdate("workspace");
      learnFavoriteModels(ev.favorite_models);
      return;
    }
    if (ev.type === "sign_ins_changed") {
      void refreshAll();
      return;
    }

    // A status that was asked for earlier doesn't know of this yet. It would open or close the window wrongly.
    if (ev.type === "secret_prompt_requested" || ev.type === "secret_prompt_resolved") answers.outdate("status");

    if (ev.type === "secret_prompt_requested" && !EMBEDDED) {
      void api
        .secretPromptsList()
        .then((res) => {
          const prompts = res.prompts ?? [];
          setSys((prev) =>
            prev ? { ...prev, pending_secret_prompts: prompts } : prev,
          );
        })
        .catch(() => {});
      void refreshAll();
      return;
    }

    if (ev.type === "secret_prompt_resolved") {
      closeSecretPrompt(ev.prompt_id!);
      setSys((prev) =>
        prev ? { ...prev, pending_secret_prompts: prev.pending_secret_prompts?.filter((p) => p.id !== ev.prompt_id) } : prev,
      );
      void refreshAll();
      return;
    }
    // "question_closed": a question from outside, in a chat where no reply is running.
    // "goal_checking": the turn ended, and a check decides whether the agent goes on.
    // "turn_waits": it ended and needs nobody: its work goes on, or it only said how things stand.
    const quiet = ev.type === "question_closed" || ev.type === "goal_checking" || ev.type === "turn_waits";
    if (quiet || ev.type === "stopped" || ev.type === "turn_complete") {
      if (!tid) return;
      // Read before the turn is put away: a joined run began before our first event.
      const run = threadStateRef.current?.active_run;
      const startedAt =
        (run?.thread_id === tid ? run.started_at_ms : 0) || turnsRef.current[tid]?.startedAt;
      flushEvents(tid === selectedThreadIdRef.current ? "shown" : "others");
      pendingEventsRef.current.delete(tid);
      // The daemon looks at the changed files before it reports the end. The next turn may be
      // under way by then, and this is not its end.
      const late = (ev.type === "turn_complete" || ev.type === "goal_checking" || ev.type === "turn_waits") && endingRef.current.delete(tid);
      const turn = turnsRef.current[tid];
      if (!(late && turn && !turn.over)) endTurn(tid, true);
      answers.outdate(tid);
      if (tid === selectedThreadIdRef.current) void refreshShown();
      else threadStateCacheRef.current.delete(tid);
      if (!quiet && threadIsWatched(tid)) {
        readOut(
          ev.type === "stopped" ? "Stopped"
            : ev.attention === "input" || ev.attention === "approval" ? "The agent needs your answer"
            : ev.ok === false ? "The reply failed"
            : "Reply finished",
        );
      }
      // One that tries again by itself goes on saying so.
      if (ev.type === "turn_waits" && (ev.attention as ThreadLiveStatus | undefined) !== "waiting" && threadIsWatched(tid)) {
        editTreeThread(tid, { live_status: "idle", live_detail: null });
        void api.ackThread(tid).catch(() => {});
      }
      if (ev.type === "turn_complete") {
        const status = ev.attention ?? (ev.ok === false ? "error" : "done");
        const detail =
          ev.detail ??
          {
            input: "Needs your input",
            approval: "Needs approval",
            attention: "Needs you",
            error: "The turn failed",
            done: "Reply ready",
          }[status];
        if (!threadIsWatched(tid)) {
          announce(tid, status, detail, {
            headline: status === "error" ? "failed" : status === "done" ? "finished" : "needs you",
            body: detail,
            action: "Open",
            durationSecs: startedAt ? (Date.now() - startedAt) / 1000 : undefined,
          });
        } else {
          if (status === "done") {
            editTreeThread(tid, { live_status: "idle", live_detail: null });
            void api.ackThread(tid).catch(() => {});
          } else {
            editTreeThread(tid, { live_status: status, live_detail: detail });
          }
        }
        window.dispatchEvent(
          new CustomEvent("nb-turn-complete", {
            detail: { projectId: env.project_id, threadId: tid },
          }),
        );
      }
      void refreshAll();
      return;
    }

    if (!tid) return;
    if (ev.type === "background_changed") {
      const tasks = ev.tasks ?? [];
      editThreadState(tid, (st) => ({ ...st, background: tasks }));
      editTreeThread(tid, { left_running: tasks.map((task) => task.what) });
      return;
    }
    if (ev.type === "message_taken_back") {
      dropMessage(tid, ev.id!);
      return;
    }
    if (ev.type === "meta" && ev.started) {
      // Another window, an automation or an agent may have sent the message, and in a new thread.
      refreshAllSoon();
      if (tid === selectedThreadIdRef.current) void refreshShown();
    }
    // The list also has the question of a thread that another one leads.
    if (ev.type === "user_input_required" || ev.type === "user_input_resolved") refreshAllSoon();
    // Whichever thread is open shows what waits for an approval anywhere.
    if (ev.type === "approval_required") void refreshShown();
    if (ev.type === "done") endingRef.current.add(tid);
    // It is no part of a turn, so none begins with it.
    if (ev.type === "told") return addSavedMessages(tid, [ev.message]);
    if (ev.type === "steer_queued") addSavedMessages(tid, [ev.message]);
    if (ev.type === "steer_applied") addSavedMessages(tid, ev.parts ?? []);
    if (ev.type === "user_input_resolved") addSavedMessages(tid, [...(ev.parts ?? []), ev.message]);
    const queue = pendingEventsRef.current.get(tid) ?? [];
    queue.push(ev as StreamEvent);
    pendingEventsRef.current.set(tid, queue);
    const which = tid === selectedThreadIdRef.current ? "shown" : "others";
    // Text can wait for the next batch. Steps, questions and endings show at once.
    if (/_delta$|^(meta|usage|context|plan_update|note)$/.test(ev.type)) flushSoon(which);
    else flushEvents(which);
    if (ev.type === "user_input_required") {
      announce(tid, "input", "Needs your input", {
        headline: "needs your input",
        body: ev.question.slice(0, 120),
        action: "Answer",
      });
    } else if (ev.type === "approval_required") {
      announce(tid, "approval", `Approve ${ev.approval.tool_name}`, {
        headline: "needs approval",
        body: ev.approval.reason || ev.approval.tool_name,
        action: "Review",
      });
    } else if (ev.type === "steer_queued" || ev.type === "steer_applied") {
      if (which === "shown") void refreshShown();
      else threadStateCacheRef.current.delete(tid);
    }
  };

  const [offline, setOffline] = useState(false);
  const connectedOnceRef = useRef(false);
  const eventSocketRef = useRef<ReturnType<typeof openEventSocket> | null>(null);
  const onEventSocket = useStableHandlers({
    onMessage: onEventMessage,
    onUp: () => {
      setOffline(false);
      outboxRef.current?.now();
      notices.connected();
      if (!connectedOnceRef.current) {
        connectedOnceRef.current = true;
        return;
      }
      window.dispatchEvent(new CustomEvent("nb-daemon-reconnected"));
      catchUp();
    },
    onDown: () => setOffline(true),
  });
  // One socket carries the events of every thread and project.
  useEffect(() => {
    const socket = openEventSocket(onEventSocket);
    eventSocketRef.current = socket;
    return () => {
      socket.close();
      window.clearTimeout(flushTimersRef.current.shown);
      window.clearTimeout(flushTimersRef.current.others);
    };
  }, []);

  // A thread knows its project, which may only be learned from the answer.
  const openedProjectId = selectedThreadId ? null : selectedProjectId;
  const [loadAttempt, loadAgain] = useReducer((n: number) => n + 1, 0);
  useEffect(() => {
    const ctrl = new AbortController();
    void openSelected(ctrl.signal);
    return () => ctrl.abort();
  }, [openedProjectId, selectedThreadId, loadAttempt]);

  useEffect(() => ensureModels(providerId), [providerId]);

  useEffect(() => setCardDraft(null), [selectedProjectId]);
  // Another thread was chosen, so it is the one to see.
  useEffect(() => void uncover(), [selectedThreadId]);

  useEffect(() => {
    if (selectedLaneId && selectedProjectId) void refreshLane(selectedProjectId, selectedLaneId);
  }, [selectedLaneId, selectedProjectId]);

  const running = useMemo(() => runningThreads(tree, sys?.active_thread_ids), [tree, sys?.active_thread_ids]);
  const hasAnyLiveWork = useMemo(
    () =>
      isAnyStreaming ||
      running.length > 0 ||
      tree.some((n) => n.active_threads > 0 || n.running_lanes > 0) ||
      (sys?.active_browser_sessions ?? 0) > 0 ||
      (sys?.browser_checkpoints?.length ?? 0) > 0 ||
      (sys?.pending_secret_prompts?.length ?? 0) > 0,
    [
      tree,
      running,
      isAnyStreaming,
      sys?.active_browser_sessions,
      sys?.browser_checkpoints?.length,
      sys?.pending_secret_prompts?.length,
    ],
  );

  const waitingPages = sys?.browser_checkpoints ?? [];
  const signInPage = waitingPages.find((page) => page.session_id === activeSignIn);
  // What an agent waits for opens by itself, and closes once it is answered anywhere.
  useEffect(() => {
    if (!sys || EMBEDDED) return;
    if (activeSignIn) {
      if (!signInPage) setActiveSignIn(null);
      return;
    }
    const asked = waitingPages.find((page) => page.ask && !page.ask.by_fingerprint && !shownAsks.current.has(page.ask.id));
    if (!asked) return;
    return inAPause(() => {
      shownAsks.current.add(asked.ask!.id);
      setActiveSignIn(asked.session_id);
    });
  }, [activeSignIn, sys]);

  /** Closes this request only. The next one may have opened while this one was being saved. */
  const closeSecretPrompt = (id: string) => {
    closedSecretPrompts.current.add(id);
    setActiveSecretPrompt((cur) => (cur?.id === id ? null : cur));
  };

  // A request for a key opens by itself, one at a time, and closes once it is no longer waiting.
  useEffect(() => {
    if (!sys || EMBEDDED) return;
    const pending = sys.pending_secret_prompts ?? [];
    if (!activeSecretPrompt) {
      const next = pending.find((p) => !closedSecretPrompts.current.has(p.id));
      return next && inAPause(() => setActiveSecretPrompt(next));
    }
    if (!pending.some((p) => p.id === activeSecretPrompt.id)) setActiveSecretPrompt(null);
  }, [activeSecretPrompt, sys]);

  // The website can be newer than the daemon it shows.
  const hasToAsk = hasAnyLiveWork && sys !== null && !sys.tells_changes;
  useEffect(() => {
    if (!hasToAsk) return;
    const t = window.setInterval(() => {
      if (!document.hidden) void refreshNow();
    }, 2000);
    return () => window.clearInterval(t);
  }, [hasToAsk]);

  // A phone stops a page that nobody sees. Its connection can be gone long before that shows.
  useEffect(() => {
    const onVisible = () => {
      if (!document.hidden) void refreshNow();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, []);

  useEffect(() => {
    if (!selectedThreadId) return;
    visitedRef.current = [selectedThreadId, ...visitedRef.current.filter((x) => x !== selectedThreadId)].slice(0, 50);
  }, [selectedThreadId]);

  useLayoutEffect(() => {
    const items = threadStateRef.current?.timeline ?? [];
    const place = activeStageKey ? scroll.placeIn(activeStageKey) : undefined;
    const at = place ? items.findIndex((it) => it.id === place) : -1;
    setVisibleTimelineCount(at < 0 ? SHOWN_AT_FIRST : Math.max(SHOWN_AT_FIRST, items.length - at + 6));
  }, [activeStageKey]);

  const escapeLayersRef = useRef<ReturnType<typeof watchEscapeLayers> | null>(null);
  useEffect(() => {
    const layers = watchEscapeLayers();
    escapeLayersRef.current = layers;
    return layers.stop;
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const targetEl = e.target instanceof Element ? e.target : null;
      const inTerminal = Boolean(targetEl?.closest(".xterm"));
      const inTextField = Boolean(
        targetEl?.closest("input, textarea, select, [contenteditable='true']"),
      );
      if (PANE && !isPaneShortcut(e)) {
        // The rest of the app lives in the window around this pane.
        if (forwardToHost(e)) e.preventDefault();
        return;
      }
      if (isCovered() && !worksWhenCovered(e)) {
        // The browser would open its downloads or bookmarks instead, or go back.
        if ((e.metaKey || e.ctrlKey) && /^[bdj[\]]$/i.test(e.key)) e.preventDefault();
        return;
      }

      if (e.key === "Escape" && !e.defaultPrevented) {
        if (findOpen) setFindOpen(false);
        else if (iconPickerProject) setIconPickerProject(null);
        else if (activeSecretPrompt) closeSecretPrompt(activeSecretPrompt.id);
        else if (activeSignIn) setActiveSignIn(null);
        else if (showCmdK) setShowCmdK(false);
        else if (addProject) setAddProject(null);
        else if (showCrew) setShowCrew(false);
        else if (showWhatsNew) {
          if (updates) {
            void api.ackWhatsNew(updates.app.current_version).then((r) => setUpdates(r.summary)).catch(() => {});
          }
          setShowWhatsNew(false);
        } else if (showSettings) setShowSettings(false);
        else if (showOrganizer) setShowOrganizer(false);
        else if (showTelemetry) setShowTelemetry(false);
        // An instruction being written to an agent would go with the panel.
        else if (agentsShown && !inTerminal && !targetEl?.closest("[data-agents-panel] textarea:not(:placeholder-shown)")) setPanelOpen(false);
        else if (!inTerminal && activeThread && (turnRunning || between) && !e.repeat) {
          // Single-Escape stop ONLY when composer is empty (accident-proof, matching T3 Code!)
          const ta = document.querySelector("[data-composer-shell] textarea") as HTMLTextAreaElement | null;
          const composerEmpty = !ta || ta.value.trim().length === 0;
          if (composerEmpty && (!inTextField || targetEl === ta)) {
            const tid = activeThread.id;
            // Let menus and popovers react first. If one of them closed, this Escape was theirs.
            window.setTimeout(() => {
              if (!escapeLayersRef.current?.claimed(e)) void handleStopThread(tid);
            }, 0);
          }
        }
      } else if ((e.metaKey || e.ctrlKey) && e.key === ",") {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setShowSettings((v) => !v);
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setShowCmdK((v) => !v);
      } else if (
        (e.metaKey || e.ctrlKey) &&
        !e.altKey &&
        ((!e.shiftKey && e.key.toLowerCase() === "n") || (e.shiftKey && e.key.toLowerCase() === "o"))
      ) {
        const pid = selectedProjectIdRef.current ?? tree[0]?.project.id;
        if (pid) {
          e.preventDefault();
          window.dispatchEvent(new CustomEvent("nb-close-popovers"));
          void handleNewThread(pid);
        }
      } else if ((MAC ? e.metaKey : e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "p" && !inTerminal && filePlaceRef.current) {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setShowQuickOpen((v) => !v);
      } else if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "d" && !inTerminal) {
        e.preventDefault();
        if (panelOpen && panelTab === "workspace" && wsSubTab === "diff") {
          setPanelOpen(false);
        } else {
          openDiffInspector();
        }
      } else if (e.key === "F2" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        const isEditable =
          targetEl instanceof HTMLElement &&
          (targetEl.tagName === "INPUT" ||
            targetEl.tagName === "TEXTAREA" ||
            targetEl.isContentEditable);
        if (!isEditable && activeThread && activeThread.kind !== "master") {
          e.preventDefault();
          startRename();
        }
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "c") {
        const hasSelection = Boolean(window.getSelection()?.toString().trim());
        if (!hasSelection && activeThread && activeState) {
          e.preventDefault();
          const refText = `[${activeState.project.title} / ${activeThread.title}](nb-thread://${activeThread.id})`;
          void copyText(refText, "Copied thread link");
        }
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "s") {
        if (activeThread && activeThread.kind !== "master") {
          e.preventDefault();
          void handleSettleThread(activeThread.id, activeThread.status !== "completed");
        }
      } else if ((e.metaKey || e.ctrlKey) && !e.altKey && (e.code === "BracketLeft" || e.code === "BracketRight")) {
        if (e.shiftKey) {
          // ⌘⇧[ / ⌘⇧]: Previous / Next active thread in sidebar
          e.preventDefault();
          const allActive = tree.flatMap((n) =>
            n.threads.filter((tn) => tn.thread.status === "active").map((tn) => tn.thread),
          );
          if (allActive.length > 1) {
            const idx = allActive.findIndex((t) => t.id === selectedThreadIdRef.current);
            const delta = e.code === "BracketLeft" ? -1 : 1;
            openThread(allActive[(idx < 0 ? 0 : idx + delta + allActive.length) % allActive.length]);
          }
        } else {
          e.preventDefault();
          if (e.code === "BracketLeft" && historyEntry() > 0) window.history.back();
          if (e.code === "BracketRight" && historyEntry() < lastEntryRef.current) window.history.forward();
        }
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "j") {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        jumpToNextAttentionThread();
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "e") {
        e.preventDefault();
        void handleExportThread(activeThread);
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setGlobalSearch((v) => (v === null ? "" : null));
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f") {
        e.preventDefault();
        setFindOpen(true);
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "j") {
        e.preventDefault();
        toggleSidePanelTab("terminal");
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "b") {
        e.preventDefault();
        toggleSidePanelTab("browser");
      } else if ((e.metaKey || e.ctrlKey) && e.altKey && /^Digit\d$/.test(e.code)) {
        // On a Mac, Option turns the digit itself into another character.
        e.preventDefault();
        const digit = Number(e.code.slice(5));
        if (digit === 0) {
          void handleSelectProfile(null);
        } else {
          const idx = digit - 1;
          if (profiles[idx]) void handleSelectProfile(profiles[idx].id);
        }
      } else if ((e.metaKey || e.ctrlKey) && !e.altKey && e.code === "Backslash") {
        e.preventDefault();
        if (e.shiftKey) toggleSidebar();
        else splitWithLastThread();
      } else if (
        ((e.metaKey || e.ctrlKey) && !e.altKey && e.key === "/") ||
        (e.key === "?" && !e.metaKey && !e.ctrlKey && !e.altKey && !inTextField && !inTerminal)
      ) {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setShowShortcuts((v) => !v);
      } else if (!isNativeTauriDesktop() && (e.metaKey || e.ctrlKey)) {
        if (e.key === "+" || e.key === "=" || e.code === "Equal" || e.code === "NumpadAdd") {
          e.preventDefault();
          adjustBrowserZoom(0.1);
        } else if (e.key === "-" || e.code === "Minus" || e.code === "NumpadSubtract") {
          e.preventDefault();
          adjustBrowserZoom(-0.1);
        } else if (e.key === "0" || e.code === "Digit0" || e.code === "Numpad0") {
          e.preventDefault();
          adjustBrowserZoom(null);
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // Set again on every render: the shortcuts use nearly everything above, and none of it may be out of date.
  });

  useKeyboard(
    {
      archive: activeThread && activeThread.kind !== "master" ? () => void (isCovered() || organizing.organize([activeThread.id], { action: "archive" })) : undefined,
      snooze: activeThread && activeThread.kind !== "master" ? () => void (isCovered() || organizing.openSnooze([activeThread.id])) : undefined,
      fork: activeThread ? () => void (isCovered() || handleForkThread(activeThread)) : undefined,
      ...(!PANE && {
        automations: () => setShowAutomations((v) => !v),
        usage: () => openSettingsTab("usage"),
        health: () => openSettingsTab("health"),
        connectors: () => openSettingsTab("connectors"),
      }),
    },
    PANE,
  );

  const handleSelectProfile = async (profileId: string | null) => {
    try {
      await change(
        () => setActiveProfileId(profileId),
        () => api.setActiveProfile(profileId),
      );
    } catch (e) {
      setActiveProfileId(activeProfileId);
      notify(`Could not switch the profile: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleMoveProjectProfile = async (projectId: string, profileId: string | null) => {
    try {
      await change(
        () => editProject(projectId, { profile_id: profileId }),
        () => api.setProjectProfile(projectId, profileId),
      );
      const label = profileId
        ? profiles.find((p) => p.id === profileId)?.name ?? profileId
        : "Unassigned";
      notify(`Moved project to ${label}`);
    } catch (e) {
      notify(`Could not move the project: ${errorText(e)}`, { tone: "danger" });
    }
  };

  // Selecting a subagent opens the interactive Subagent Control Side Panel without touching Master!
  const handleSelectLane = (lane: SubagentLane) => {
    // Open the chat that asked for it, which isn't always in the project the helper works on.
    const asker = lane.parent_thread_id;
    const home = asker
      ? treeRef.current.find((n) => n.threads.some((t) => t.thread.id === asker))?.project.id
      : lane.project_id;
    if (home && (home !== selectedProjectId || (asker && asker !== activeThread?.id))) {
      select(home, asker ?? null);
    }
    setSelectedLaneId(lane.id);
    openPanel("agents");
  };

  const landingIn = (nodes: ProjectTreeNode[], pid: string) =>
    landingThread(nodes.find((n) => n.project.id === pid)?.threads, hasContent(loadDraft(`proj:${pid}`)));

  /** Opens a project at its latest thread, or at its start page when it has none or something typed there waits. */
  const openProject = (pid: string) => {
    const latest = landingIn(treeRef.current, pid);
    if (latest) openThread(latest);
    else openStartPage(pid);
  };

  const openStartPage = (pid: string) => {
    setNavOpen(false);
    setSelectedLaneId(null);
    setShowOrganizer(false);
    select(pid, null);
  };

  // Clear the unread done/error highlight (approval and input requests stay until answered).
  const markThreadRead = (tid: string) => {
    void api.ackThread(tid).catch(() => {});
    const tn = treeRef.current.flatMap((n) => n.threads).find((it) => it.thread.id === tid);
    if (tn?.thread.woke_at) editThread(tid, { woke_at: null });
    const status = tn?.live_status;
    if (!status || !["done", "attention", "error", "update"].includes(status)) return;
    answers.outdate("workspace");
    editTreeThread(tid, { live_status: "idle", live_detail: null });
  };

  const openThread = (t: Thread) => {
    if (PANE) {
      openInMainWindow({ threadId: t.id });
      return;
    }
    setNavOpen(false);
    setSelectedLaneId(null);
    setShowOrganizer(false);
    markThreadRead(t.id);
    select(t.project_id, t.id);
  };

  const threadTitle = (tid: string) => {
    for (const node of treeRef.current) {
      const hit = node.threads.find((tn) => tn.thread.id === tid)?.thread;
      if (hit) return hit.kind === "master" ? `${node.project.title} master` : hit.title;
    }
    return "Thread";
  };

  const openInSplit = (tid: string) => {
    const main = selectedThreadIdRef.current;
    if (alone || !main) {
      openById(tid);
      return;
    }
    if (tid === main || splitPanes.includes(tid)) {
      notify("That thread is already open");
      return;
    }
    if (splitPanes.length >= MAX_SPLIT_PANES) {
      notify(`Split view holds ${MAX_SPLIT_PANES + 1} threads. Close one first.`);
      return;
    }
    setNavOpen(false);
    setSplitPanes([...splitPanes, tid]);
  };

  const closePane = (tid: string) => setSplitPanes((prev) => prev.filter((id) => id !== tid));

  /** Close the main pane: the next one takes its place. */
  const closeMainPane = () => {
    const [next, ...rest] = splitPanes;
    setSplitPanes(rest);
    if (next) openById(next);
  };

  const splitWithLastThread = () => {
    if (alone) return;
    const open = new Set([selectedThreadIdRef.current, ...splitPanes]);
    const byActivity = treeRef.current
      .flatMap((n) => n.threads.map((tn) => tn.thread))
      .filter((t) => t.status === "active")
      .sort((x, y) => y.updated_at.localeCompare(x.updated_at))
      .map((t) => t.id);
    const next = [...visitedRef.current, ...byActivity].find((tid) => !open.has(tid));
    if (next) openInSplit(next);
    else notify("No other thread to show");
  };

  // Choosing a thread that is already open in a pane swaps it with the main one.
  const mainThreadRef = useRef(selectedThreadId);
  useEffect(() => {
    const before = mainThreadRef.current;
    mainThreadRef.current = selectedThreadId;
    if (!selectedThreadId) return;
    setSplitPanes((prev) => {
      if (!prev.includes(selectedThreadId)) return prev;
      const swapped = before && !prev.includes(before);
      return swapped
        ? prev.map((id) => (id === selectedThreadId ? before : id))
        : prev.filter((id) => id !== selectedThreadId);
    });
  }, [selectedThreadId]);

  /** Open a thread that may not be in the sidebar (archived, or just created). */
  const openById = (id: string) => {
    const hit = treeRef.current
      .flatMap((n) => n.threads)
      .find((tn) => tn.thread.id === id || tn.thread.id === `t3_${id}`);
    if (hit) openThread(hit.thread);
    else select(null, id);
  };

  // A thread that finished while nobody was looking counts as read once its window has focus again.
  useEffect(() => {
    const onReturn = () => {
      if (!windowIsWatched()) return;
      for (const node of treeRef.current) {
        for (const tn of node.threads) {
          if ((tn.live_status === "done" || tn.live_status === "update") && threadIsOpen(tn.thread.id)) markThreadRead(tn.thread.id);
        }
      }
    };
    window.addEventListener("focus", onReturn);
    document.addEventListener("visibilitychange", onReturn);
    return () => {
      window.removeEventListener("focus", onReturn);
      document.removeEventListener("visibilitychange", onReturn);
    };
  }, []);

  // While the window was hidden the daemon counted changed lines less often. It hears first that the window is back.
  useEffect(() => {
    const onVisible = () => {
      if (!document.hidden) refreshAllSoon();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, []);

  /** What costs extra is chosen anew for each thread, and so is a mode. */
  const chosenForNextThread = () => {
    if (!selectedThreadIdRef.current) return nextThread;
    const speeds = modelsByProvider[providerId]?.find((m) => sanitizeModelId(m.id) === sanitizeModelId(model))?.speeds;
    return { ...USUAL, speed: speedForModel(speed, [], speeds) };
  };

  const startThread = async (pid: string, targetHost?: string, title = "New thread") => {
    const host = targetHost || defaultThreadHost || "mac";
    const epoch = selectionEpochRef.current;
    const { thread } = await api.createThread(pid, {
      kind: "task",
      title,
      ...(hasRoute && { provider_id: providerId, model, effort }),
      target_host: host,
      ...chosenForNextThread(),
    });
    setNextThread(USUAL);
    // An empty thread looks the same in any thread of its project, so it can open at once.
    const like = [threadStateRef.current, projectOnlyState, ...threadStateCacheRef.current.values()].find(
      (st) => st?.project.id === pid,
    );
    if (like) {
      cacheThreadState({
        ...like,
        thread,
        timeline: [],
        has_more: false,
        lanes: [],
        approvals: [],
        queued_thoughts: [],
        checkpoints: [],
        active_run: null,
        usage: undefined,
      });
    }
    // What was typed on the project's start page is for a new thread. It goes along before the box changes over.
    moveDraft(`proj:${pid}`, thread.id);
    if (selectionEpochRef.current === epoch) openThread(thread);
    void refreshAll();
    if (host !== "mac") notify(`New thread works on ${host}`);
    return thread;
  };

  const turnIntoProject = (thread: Thread) => {
    setIntoProject(thread);
    setAddProject("create");
  };

  const startingThreadRef = useRef(false);
  const handleNewThread = async (pid: string, targetHost?: string) => {
    if (startingThreadRef.current) return;
    // One that is still empty does: nobody needs five of them.
    const host = targetHost || defaultThreadHost || "mac";
    const chosen = chosenForNextThread();
    const empty = treeRef.current
      .find((node) => node.project.id === pid)
      ?.threads.find(({ thread: t }) =>
        t.title === "New thread" && t.created_at === t.updated_at && !t.named_by && !t.worktree_path && t.status === "active" &&
        (!hasRoute || (t.provider_id === providerId && t.model === model && t.effort === effort)) && t.mode === chosen.mode && t.speed === chosen.speed &&
        t.target_host === host && isEmptyDraft(t.id));
    if (empty) {
      moveDraft(`proj:${pid}`, empty.thread.id);
      openThread(empty.thread);
      document.querySelector<HTMLElement>("[data-composer-shell] textarea")?.focus();
      return;
    }
    startingThreadRef.current = true;
    try {
      await startThread(pid, targetHost);
    } catch (e) {
      notify(`Could not start a thread: ${errorText(e)}`, { tone: "danger" });
    } finally {
      startingThreadRef.current = false;
    }
  };

  const handleChangeThreadHost = async (tid: string, nextHost: string) => {
    try {
      await change(
        () => editThread(tid, { target_host: nextHost }),
        () => api.updateThread(tid, { target_host: nextHost }),
      );
      notify(`This thread now works on ${nextHost === "mac" ? "this computer" : nextHost}`);
    } catch (e) {
      notify(`Could not change the computer: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleSetDefaultThreadHost = async (host: string) => {
    try {
      await api.setDefaultThreadHost(host);
      setDefaultThreadHost(host);
      await refreshAll();
      notify(`New threads start on ${host === "mac" ? "this computer" : host}`);
    } catch (e) {
      notify(`Could not change where new threads start: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const openInBrowser = (url: string) => {
    setBrowserInitialUrl(url);
    openPanel("browser");
  };

  const openDiffInspector = () => {
    // A pane has no side panel of its own.
    if (PANE && LINK.threadId) return openInMainWindow({ threadId: LINK.threadId, panel: "diff" });
    setPanelOpen(true);
    setPanelTab("workspace");
    setWsSubTab("diff");
  };

  /** Without an address, the one of the open thread. */
  const showPullRequest = (url: string | null) => {
    setPickedPull(url ? { url, projectId: selectedProjectIdRef.current, threadId: selectedThreadIdRef.current } : null);
    setPanelOpen(true);
    setPanelTab("workspace");
    setWsSubTab("pull");
  };
  useEffect(() => {
    const onOpen = (e: Event) => {
      const { projectId = selectedProjectIdRef.current, url, tab = "pulls" } = (e as CustomEvent<ToOpen>).detail;
      if (url) return showPullRequest(url);
      setJiraOf(null);
      setPullListOf(projectId ? { projectId, tab } : null);
    };
    window.addEventListener("nb-open-pull-request", onOpen);
    return () => window.removeEventListener("nb-open-pull-request", onOpen);
  }, []);

  const openTeamInspector = () => {
    setPanelOpen(true);
    setPanelTab("workspace");
    setWsSubTab("team");
    if (selectedProjectId) {
      void api.projectTeamState(selectedProjectId).then(setTeamState).catch(() => {});
    }
  };

  const refreshTeamState = async (pid = selectedProjectId) => {
    if (!pid) {
      setTeamState(null);
      return;
    }
    try {
      const next = await api.projectTeamState(pid);
      setTeamState(next);
    } catch {
      // non-blocking
    }
  };

  useEffect(() => {
    if (!selectedProjectId) {
      setTeamState(null);
      return;
    }
    let alive = true;
    const load = () => {
      void api
        .projectTeamState(selectedProjectId)
        .then((next) => {
          if (alive) setTeamState((prev) => reuse(prev, next));
        })
        .catch(() => {});
    };
    load();
    const timer = window.setInterval(load, 12_000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [selectedProjectId]);

  const handleToggleMaster = async (pid: string, enable: boolean) => {
    const epoch = selectionEpochRef.current;
    try {
      if (enable) {
        const res = await api.enableMaster(pid);
        if (selectionEpochRef.current === epoch) openThread(res.thread);
        void refreshAll();
        notify("Master agent turned on");
      } else {
        await api.disableMaster(pid);
        if (selectionEpochRef.current === epoch && activeThread?.project_id === pid && activeThread.kind === "master") {
          select(pid, null);
        }
        await refreshAll();
        notify("Master agent turned off. Its thread is kept.");
      }
    } catch (e) {
      notify(`Could not turn Master ${enable ? "on" : "off"}: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Makes a thread the project's Master, or opens the one that the project has or gets. */
  const handleMakeMaster = async (pid: string, thread?: Thread) => {
    const before = treeRef.current.find((n) => n.project.id === pid)?.threads.find((tn) => tn.thread.kind === "master")?.thread;
    const epoch = selectionEpochRef.current;
    try {
      const { thread: master, leadsOnly } = await promoteProjectMaster(pid, thread?.id);
      if (selectionEpochRef.current === epoch) openThread(master);
      void refreshAll();
      if (leadsOnly) return notify(`“${master.title}” leads other threads now. Update NB Code to make it the project's Master.`);
      notify(thread ? `“${master.title}” is the Master of this project now` : "This project has a Master now", {
        ...(before && before.id !== master.id && { actionLabel: "Undo", onAction: () => void handleMakeMaster(pid, before) }),
      });
    } catch (e) {
      notify(`Could not make it the Master: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleTogglePin = async (pid: string, pinned: boolean) => {
    try {
      await change(
        () => editProject(pid, { pinned }),
        () => api.pinProject(pid, pinned),
      );
    } catch (e) {
      notify(`Could not ${pinned ? "pin" : "unpin"} the project: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleRenameProject = async (pid: string, title: string) => {
    try {
      await change(
        () => editProject(pid, { title }),
        () => api.renameProject(pid, title),
      );
    } catch (e) {
      notify(`Could not rename the project: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleHideProject = async (project: Project) => {
    const busy = tree.find((n) => n.project.id === project.id)?.threads.some((tn) => tn.live_status === "working");
    if (busy) {
      notify("An agent is still working in this project. Stop it first, then hide the project.");
      return;
    }
    const setHidden = async (hidden: boolean) => {
      try {
        await api.hideProject(project.id, hidden);
      } catch (e) {
        notify(`Could not ${hidden ? "hide" : "show"} the project: ${errorText(e)}`);
        return false;
      }
      if (hidden && selectedProjectIdRef.current === project.id) select(null, null);
      await refreshAll();
      return true;
    };
    if (await setHidden(true)) {
      notify(`${projectName(project.title)} is hidden. Organize projects brings it back.`, {
        actionLabel: "Undo",
        onAction: () => void setHidden(false),
      });
    }
  };

  const handleDeleteProject = async (project: Project, fromDisk: boolean) => {
    const threads = treeRef.current.find((n) => n.project.id === project.id)?.threads ?? [];
    const done = await deleteProject(project, fromDisk);
    threads.forEach((tn) => closePane(tn.thread.id));
    if (selectedProjectIdRef.current === project.id) {
      select(null, null);
      // Nothing leads back to it when the window is opened again.
      saveSetting("nb-code:last-selection", "null");
      keepAddress(window.history.state, buildDeepLink({}));
    }
    await refreshAll();
    notify(done);
  };

  // What the rules did while no window was open.
  useEffect(() => {
    if (!PANE) void tellRuleRuns(notify).catch(() => {});
  }, []);

  useDropOnThread({ chosen: selectedThreadId, loaded: activeThread?.id ?? null, onOpen: openById });

  const organizing = useOrganizeThreads({
    tree: treeRef,
    nodes: tree,
    setTree,
    onEdit: (id, fields) => editThreadState(id, (st) => ({ ...st, thread: { ...st.thread, ...fields } })),
    change,
    notify,
    refreshAll,
    arrangement,
    setArrangement,
    onHide: (ids) => {
      ids.forEach(closePane);
      const open = selectedThreadIdRef.current;
      if (!open || !ids.includes(open)) return null;
      select(selectedProjectIdRef.current, null);
      return open;
    },
    onOpen: openById,
  });

  const [editingHeaderTitle, setEditingHeaderTitle] = useState(false);
  const [headerTitleDraft, setHeaderTitleDraft] = useState("");
  const headerRenameRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setEditingHeaderTitle(false);
  }, [selectedThreadId]);

  useEffect(() => {
    if (!editingHeaderTitle) return;
    const el = headerRenameRef.current;
    if (el) {
      el.focus();
      el.select();
    }
  }, [editingHeaderTitle]);

  const startRename = () => {
    if (!activeThread) return;
    setHeaderTitleDraft(activeThread.title);
    setEditingHeaderTitle(true);
  };

  const handleRenameThread = async (tid: string, nextTitle: string) => {
    const title = nextTitle.trim();
    if (title && title !== threadTitle(tid)) await organizing.organize([tid], { action: "rename", title });
  };

  const handleSettleThread = (tid: string, settled: boolean) => organizing.organize([tid], { action: settled ? "settle" : "reopen" });

  const handleRestoreThread = async (tid: string) => {
    await api.updateThread(tid, { status: "active" });
    await refreshAll();
    notify("Thread restored", { actionLabel: "Open", onAction: () => openById(tid) });
  };

  const handleDeleteThread = async (tid: string) => {
    await orLose((anyway) => api.deleteThread(tid, anyway));
    if (selectedThreadIdRef.current === tid) setSelectedThreadId(null);
    closePane(tid);
    await refreshAll();
    notify("Thread deleted");
  };

  const copyText = async (text: string, done: string) => {
    if (await copyToClipboard(text)) notify(done);
    else notify("Your browser did not allow copying here", { tone: "warning" });
  };

  /** `quiet` when nobody asked for it just now. */
  const loadArena = useCallback(async (id: string, quiet = false) => {
    if (!quiet) setArenaLoading(true);
    try {
      const data = await api.getArena(id);
      if (activeArenaIdRef.current === id) setArenaMatrix(data);
    } catch (e) {
      if (!quiet) notify(`Could not load the comparison: ${errorText(e)}`, { tone: "danger" });
    } finally {
      if (!quiet) setArenaLoading(false);
    }
  }, []);

  useEffect(() => {
    setArenaMatrix(null);
    if (activeArenaId) void loadArena(activeArenaId);
  }, [activeArenaId, loadArena]);

  const arenaAtWork = !!activeArenaId && !!arenaMatrix?.candidates.some((c) => c.live_status === "working" || c.check.status === "running");
  useEffect(() => {
    if (!arenaAtWork || !activeArenaId) return;
    const timer = window.setInterval(() => void loadArena(activeArenaId, true), 4000);
    return () => window.clearInterval(timer);
  }, [arenaAtWork, activeArenaId, loadArena]);

  /** Send one prompt to several models. Each works in its own copy of the thread. */
  const handleCompare = async (text: string, targets: CompareTarget[], verifyCmd?: string) => {
    if (!compareRequest || !selectedProjectId) return;
    const { onSent } = compareRequest;
    // On a project home there is no thread to copy yet: make an empty one and put it away after.
    const base =
      selectedThreadId ??
      (await api.createThread(selectedProjectId, { kind: "task", title: "Compare", provider_id: providerId, model, effort }))
        .thread.id;
    let results: CompareResult[];
    try {
      results = (await api.compareModels(base, text, targets, verifyCmd)).threads;
    } finally {
      if (!selectedThreadId) await api.updateThread(base, { status: "archived" }).catch(() => {});
    }
    const started = results.flatMap((r) => (r.thread_id && !r.error ? [r.thread_id] : []));
    const failed = results
      .filter((r) => r.error)
      .map((r) => `${formatModelLabel(r.model)}: ${r.error}`)
      .join("\n");
    if (!started.length) throw new Error(failed || "No model started.");
    setCompareRequest(null);
    onSent();
    await refreshAll();
    openById(started[0]);
    setSplitPanes(alone ? [] : started.slice(1));
    if (failed) notify(failed, { tone: "danger", durationMs: 9000 });
    else if (alone) notify(`${started.length} runs started. The others are in the sidebar.`);
  };

  /** The changes to a plan on their way to the daemon, one after the other. */
  const planSaves = useRef<{ planId: string; done: Promise<void> }>({ planId: "", done: Promise.resolve() });

  const handleUpdatePlan = async (
    planId: string,
    patch: { title?: string; steps?: PlanStep[]; checks?: string[] },
  ) => {
    // The thread of the plan, which isn't always the open one: a field is saved when it is left, also for another thread.
    const tid = plan?.thread_id;
    if (!tid) return;
    const before = planSaves.current.planId === planId ? planSaves.current.done.catch(() => {}) : Promise.resolve();
    const done = before.then(async () => {
      const saved = await api.updatePlan(tid, planId, patch);
      editThreadState(tid, (st) => ({ ...st, active_plan: saved.plan }));
    });
    planSaves.current = { planId, done };
    await done;
  };

  const handleApprovePlan = async (
    planId: string,
    payload: { steps?: PlanStep[]; checks?: string[]; note?: string },
  ) => {
    const tid = plan?.thread_id;
    if (!tid) return;
    setPlanBusy(true);
    try {
      // Without steps of its own it builds what is saved, so a change that could not be saved stops it.
      if (planSaves.current.planId === planId) await planSaves.current.done.catch((e) => { if (!payload.steps) throw e; });
      const { plan } = await api.approvePlan(tid, planId, payload);
      editThreadState(tid, (st) => ({
        ...st,
        thread: { ...st.thread, mode: "build", agent_mode: "" },
        active_plan: plan,
        }));
      await refreshShown();
    } finally {
      setPlanBusy(false);
    }
  };

  const handleRevisePlan = async (planId: string, feedback: string) => {
    const tid = plan?.thread_id;
    if (!tid) return;
    setPlanBusy(true);
    try {
      if (planSaves.current.planId === planId) await planSaves.current.done.catch(() => {});
      const { plan } = await api.revisePlan(tid, planId, feedback);
      editThreadState(tid, (st) => ({
        ...st,
        thread: { ...st.thread, mode: "plan", agent_mode: "" },
        active_plan: plan,
        }));
      await refreshShown();
    } finally {
      setPlanBusy(false);
    }
  };

  const handlePlanStepStatus = async (planId: string, stepId: string, status: PlanStepStatus) => {
    const tid = plan?.thread_id;
    if (!tid) return;
    const saved = await api.setPlanStepStatus(tid, planId, stepId, status);
    editThreadState(tid, (st) => ({ ...st, active_plan: saved.plan }));
  };

  const handleModeChange = async (next: TurnMode, own = ""): Promise<boolean> => {
    const tid = selectedThreadIdRef.current;
    if (!tid) {
      setNextThread((prev) => ({ ...prev, mode: next, agent_mode: own }));
      return true;
    }
    try {
      await change(
        () => editThread(tid, { mode: next, agent_mode: own }),
        () => api.updateThread(tid, { mode: next, agent_mode: own }),
      );
      if (turnRunning) notify("The running reply goes on as it started. The new mode is for your next message.");
      return true;
    } catch (e) {
      notify(`Could not change the mode: ${errorText(e)}`, { tone: "danger" });
      return false;
    }
  };

  const handleStartBuilding = async (note: string) => {
    if (plan && plan.state !== "completed") {
      const [threadId, projectId] = [selectedThreadIdRef.current, selectedProjectIdRef.current];
      try {
        await handleApprovePlan(plan.id, note ? { note } : {});
      } catch (e) {
        if (threadId && projectId) giveBack({ threadId, projectId, content: note }, e, "Could not start the plan");
      }
      return;
    }
    if (await handleModeChange("build")) await handleSend(["Go ahead with the plan.", note].filter(Boolean).join("\n\n"));
  };

  const handleRouteChange = async (provider_id: string, model: string, effort: string, speed = ""): Promise<boolean> => {
    const [pid, tid] = [selectedProjectIdRef.current, selectedThreadIdRef.current];
    if (!tid) setNextThread((prev) => ({ ...prev, speed, agent_mode: provider_id === providerId ? prev.agent_mode : "" }));
    try {
      if (tid) {
        const route = { provider_id, model, effort, speed };
        const next = modelsByProvider[provider_id]?.find((m) => sanitizeModelId(m.id) === sanitizeModelId(model));
        const tooLarge = exceedsWindow(threadStateRef.current?.thread.context_window_override, next);
        await change(
          () => editThread(tid, { ...route, ...(tooLarge && { context_window_override: null }) }),
          () => api.updateThread(tid, { ...route, ...(tooLarge && { context_window_override: 0 }) }),
        );
      } else if (pid) {
        const defaults = { default_provider: provider_id, default_model: model, default_effort: effort };
        await change(
          () => editProject(pid, defaults),
          () => api.updateProject(pid, { ...defaults, autonomy_policy: policy }),
        );
      }
      return true;
    } catch (e) {
      notify(`Could not change the model: ${errorText(e)}`, { tone: "danger" });
      return false;
    }
  };

  const handlePolicyChange = async (nextPolicy: AutonomyPolicy) => {
    if (!routeProject) return;
    // In a thread the picker shows the thread's model. The project keeps its own default.
    const { id, default_provider, default_model, default_effort } = routeProject;
    try {
      await change(
        () => editProject(id, { autonomy_policy: nextPolicy }),
        () =>
          api.updateProject(id, {
            default_provider,
            default_model,
            default_effort,
            autonomy_policy: nextPolicy,
          }),
      );
    } catch (e) {
      notify(`Could not change what the agent may do: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleProjectSandboxChange = async (nextMode: SandboxMode) => {
    if (!routeProject) return;
    const { id, default_provider, default_model, default_effort, autonomy_policy } = routeProject;
    try {
      await change(
        () => editProject(id, { sandbox_mode: nextMode }),
        () =>
          api.updateProject(id, {
            default_provider,
            default_model,
            default_effort,
            autonomy_policy,
            sandbox_mode: nextMode,
          }),
      );
      if (turnRunning) notify("The running reply goes on as it started. The new sandbox applies to the next command.");
    } catch (e) {
      notify(`Could not change the sandbox: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleSandboxPortsChange = async (ports: number[]) => {
    if (!routeProject) return;
    const { id } = routeProject;
    try {
      await change(
        () => editProject(id, { sandbox_ports: ports }),
        () => api.saveSandboxPorts(id, ports),
      );
    } catch (e) {
      notify(`Could not change the local ports: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleThreadSandboxChange = async (nextMode: SandboxMode | null) => {
    const tid = selectedThreadIdRef.current;
    if (!tid) return;
    try {
      await change(
        () => editThread(tid, { sandbox_mode: nextMode }),
        () => api.updateThread(tid, { sandbox_mode: nextMode ?? "" }),
      );
      if (turnRunning) notify("The running reply goes on as it started. The new sandbox applies to the next command.");
    } catch (e) {
      notify(`Could not change the sandbox of this chat: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleMaxTokensChange = async (pid: string, mid: string, nextTokens: number | null) => {
    const baseGov = sys?.model_governance ?? {
      disabled_models: [],
      disabled_efforts: [],
      frontier_orchestrator_priority: [
        "antigravity",
        "claude-code",
        "codex",
        "muse",
        "cursor",
      ],
      orchestrator_local_subagents: true,
      max_output_tokens_by_model: {},
    };
    const key = `${pid}::${mid}`;
    const nextMap: Record<string, number> = {};
    for (const [k, v] of Object.entries(baseGov.max_output_tokens_by_model ?? {})) {
      if (k.toLowerCase() !== key.toLowerCase() && v > 0) {
        nextMap[k] = v;
      }
    }
    if (nextTokens != null && nextTokens > 0) {
      nextMap[key] = Math.round(nextTokens);
    }
    const nextGov = { ...baseGov, max_output_tokens_by_model: nextMap };
    setSys((prev) => (prev ? { ...prev, model_governance: nextGov } : prev));
    try {
      const saved = await api.saveModelGovernance(nextGov);
      setSys((prev) =>
        prev
          ? {
              ...prev,
              model_governance: saved.model_governance,
              orchestrator_preview:
                saved.orchestrator_preview !== undefined
                  ? saved.orchestrator_preview
                  : prev.orchestrator_preview,
            }
          : prev,
      );
      notify(
        nextTokens && nextTokens > 0
          ? `Output limit for ${mid}: ${nextTokens.toLocaleString()} tokens`
          : `No limit on output tokens for ${mid}`,
      );
    } catch (e) {
      setSys((prev) => (prev ? { ...prev, model_governance: baseGov } : prev));
      notify(`Could not save the token limit: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** The limit on reply length set for a model, if any. */
  const maxOutputTokens = (route = { provider_id: providerId, model }) => {
    const key = `${route.provider_id}::${route.model}`.toLowerCase();
    const limits = Object.entries(sys?.model_governance?.max_output_tokens_by_model ?? {});
    return limits.find(([k, v]) => k.toLowerCase() === key && v > 0)?.[1] ?? null;
  };

  /** Its model may have been changed elsewhere since. A message from here leaves that to the thread. */
  const isKept = (tid: string) => threadStateRef.current?.thread.id === tid && Boolean(threadStateRef.current.kept);

  /** Puts the text of a message that NB Code didn't take back into its box. */
  const giveBack = ({ threadId, projectId, content }: Pick<Unsent, "threadId" | "projectId" | "content">, err: unknown, what = "", more: Parameters<typeof notify>[1] = {}) => {
    // The box of a thread that was deleted meanwhile never opens again.
    const isGone = err instanceof ApiError && err.status === 404;
    insertIntoComposer(content, isGone ? `proj:${projectId}` : threadId);
    const said = isGone ? "The thread of this message was deleted. Its text is in the project's message box" : [what, errorText(err)].filter(Boolean).join(": ");
    notify(said, { tone: "danger", durationMs: 8000, ...more });
  };

  const openModelPicker = () => document.querySelector<HTMLElement>("[data-model-picker-trigger]")?.click();

  const runDirectMessage = async (pid: string, tid: string, content: string, route: ModelRoute = { provider_id: providerId, model, effort }) => {
    if (selectedThreadIdRef.current === tid) scroll.follow();
    const how = isKept(tid) ? {} : { ...route, max_output_tokens: maxOutputTokens(route) };
    const before = turnsRef.current[tid] ?? null;
    let shown: StreamingTurn | null = null;
    /** What was there before the message. The last reply may not be saved yet, and a turn that really began stays. */
    const takeBack = () => {
      if (shown && turnsRef.current[tid] === shown) setTurn(tid, before);
    };
    try {
      // The reply arrives over the event socket, so sending holds no connection open.
      const sent = await sendOrKeep({ threadId: tid, projectId: pid, how: "send", content, route: how }, (once) =>
        change(
          () => {
            if (activeThread?.status === "completed") editThread(tid, { status: "active" });
            // What the last reply asked is answered, so the thread doesn't wait for input any more.
            editTreeThread(tid, { live_status: "working", live_detail: null });
            editThreadState(tid, (st) => ({
              ...st,
              timeline: [...st.timeline, unsentMessage(pid, content)],
            }));
            shown = { ...partialTurn(tid), provider_id: route.provider_id, model: route.model, partial: false };
            setTurn(tid, shown);
          },
          () => api.sendThreadMessage(tid, { content, ...how }, once),
        ),
      );
      if (!sent) return takeBack();
      if (sent.queued) {
        // A turn was already running, started from another window: show that one instead.
        setTurn(tid, null);
        notify("Queued. This thread is still answering another message.");
      }
    } catch (e) {
      takeBack();
      const hasAgent = sys?.providers.some((p) => p.enabled && p.provider_tier !== "orchestrator");
      const next = !hasAgent
        ? { actionLabel: "Set up an agent", onAction: () => setShowOnboarding(true) }
        : route.provider_id === "frontier-orchestrator" && sys?.orchestrator_preview === null
          ? { actionLabel: "Choose a model", onAction: openModelPicker }
          : {};
      giveBack({ threadId: tid, projectId: pid, content }, e, "Could not send", next);
    }
  };

  const handleStopThread = async (tid: string): Promise<boolean> => {
    const before = turnsRef.current[tid] ?? null;
    endTurn(tid, false);
    try {
      await arrived(tid);
      await api.stopThread(tid);
      endTurn(tid, true);
      answers.outdate(tid);
      notify("Stopped");
      return true;
    } catch (e) {
      setTurn(tid, before);
      notify(`Could not stop it: ${errorText(e)}`, { tone: "danger" });
      return false;
    } finally {
      await refreshShown();
      void refreshAll();
    }
  };

  /** Puts a thread under another one, which hears of it from then on, or on its own again. */
  const handleLead = async (thread: Thread, leader: Thread | null) => {
    const before = thread.led_by ?? null;
    const put = async (id: string | null) => {
      editThread(thread.id, { led_by: id });
      try {
        await api.leadThread(thread.id, id);
        return true;
      } catch (e) {
        editThread(thread.id, { led_by: before });
        notify(`Could not move it: ${errorText(e)}`, { tone: "danger" });
        return false;
      }
    };
    if (!(await put(leader?.id ?? null))) return;
    const words = leader ? `“${thread.title}” is now under “${leader.kind === "master" ? "Master" : leader.title}”` : `“${thread.title}” stands on its own`;
    notify(words, { actionLabel: "Undo", onAction: () => void put(before) });
  };

  /** Moves a thread to another model from the chat of the one that leads it. */
  const handleRouteOfLed = async (thread: Thread, route: ModelRoute) => {
    const next = modelsByProvider[route.provider_id]?.find((m) => sanitizeModelId(m.id) === sanitizeModelId(route.model));
    const tooLarge = exceedsWindow(thread.context_window_override, next);
    try {
      await change(
        () => editThread(thread.id, { ...route, ...(tooLarge && { context_window_override: null }) }),
        () => api.updateThread(thread.id, { ...route, ...(tooLarge && { context_window_override: 0 }) }),
      );
      notify(`“${thread.title}” goes on with ${formatModelLabel(route.model)}`);
    } catch (e) {
      notify(`Could not change the model: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Ends what the agent left running after its reply. */
  const handleStopBackground = async (tid: string) => {
    try {
      await api.stopThread(tid);
      editThreadState(tid, (st) => ({ ...st, background: [] }));
      notify("Stopped what was still running");
    } catch (e) {
      notify(`Could not stop it: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Start another agent on a task. Null, with the reason shown, when that fails. */
  const spawnAgent = async (pid: string, body: Parameters<typeof api.spawnLane>[1]) => {
    try {
      const { lane } = await api.spawnLane(pid, { parent_thread_id: selectedThreadIdRef.current, ...body });
      void refreshNow();
      return lane;
    } catch (e) {
      notify(`Could not start the agent: ${errorText(e)}`, { tone: "danger" });
      return null;
    }
  };

  /** Opens a thread for a task of the board, led by the open Master. */
  const handleDispatchThread = async (task: string) => {
    if (!activeThread) return;
    let thread: Thread | undefined;
    const open = { actionLabel: "Open", onAction: () => thread && openById(thread.id) };
    try {
      ({ thread } = await api.createThread(activeThread.project_id, { title: shortMessage(task, 52), provider_id: providerId, model, effort, led_by: activeThread.id }));
      await api.sendThreadMessage(thread.id, { content: task });
      notify(`“${thread.title}” works on it`, open);
    } catch (e) {
      if (!thread) return notify(`Could not start a thread: ${errorText(e)}`, { tone: "danger" });
      addToDraft(thread.id, toDraft(task));
      notify(`The task is in the message box of “${thread.title}”, but could not be sent: ${errorText(e)}`, { tone: "danger", ...open });
    }
    void refreshAll();
  };

  /** Gives a message to an agent instead of the thread's own: to whom it names, or else to a helper on the model that helpers use. */
  const handleDispatchSubagent = async (text: string) => {
    const content = text.trim();
    const pid = selectedProjectIdRef.current;
    if (!content || !pid) return;
    if (callsCrew(content)) return handleSend(content);
    const key = composerKey();
    const lane = await spawnAgent(pid, { role: "builder", title: shortMessage(content) || "Subagent task", prompt: content });
    if (lane) notify(`${lane.title}: a helper works on it with ${formatModelLabel(lane.model)}`);
    else insertIntoComposer(content, key);
  };

  /** Take messages out of the queue on screen while `save` does so in the daemon. */
  const removeQueued = <T,>(gone: (q: QueuedThought) => boolean, save: () => Promise<T>) =>
    change(() => {
      const without = <S extends ProjectStatePayload>(st: S): S => ({
        ...st,
        queued_thoughts: (st.queued_thoughts ?? []).filter((q) => !gone(q)),
      });
      const tid = selectedThreadIdRef.current;
      if (tid) editThreadState(tid, without);
      else setLoadedProject((prev) => prev && without(prev));
    }, save);

  const handleDeleteThought = async (id: string) => {
    try {
      await removeQueued((q) => q.id === id, () => api.deleteThought(id));
    } catch (e) {
      notify(`Could not remove the queued message: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Takes a message out of the queue to edit it. */
  const handleEditQueued = async (message: QueuedThought) => {
    const key = message.thread_id ?? composerKey();
    if (!key) return;
    try {
      const { removed } = await removeQueued((q) => q.id === message.id, () => api.deleteThought(message.id));
      const aside = removed ? await editInBox(key, { ...toDraft(message.content), queued: true }) : "It was sent already";
      if (aside) notify(aside);
    } catch (e) {
      notify(`Could not take it out of the queue: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Takes back a message the agent has not read yet, to write it anew or to drop it. */
  const handleTakeBack = async (item: TimelineItem, edit: boolean) => {
    const tid = item.thread_id;
    if (!tid) return;
    try {
      const { content } = await api.takeBack(tid, item.id);
      dropMessage(tid, item.id);
      const aside = edit ? await editInBox(tid, toDraft(content)) : "Taken back. The agent never read it";
      if (aside) notify(aside);
    } catch (e) {
      notify(errorText(e), { tone: "danger" });
    }
  };

  const handleDispatchQueuedThought = async (qt: QueuedThought) => {
    await handleDeleteThought(qt.id);
    await handleDispatchSubagent(qt.content);
  };

  const outboxRef = useRef<ReturnType<typeof startOutbox> | null>(null);
  const onOutbox = useStableHandlers({
    send: async ({ threadId, projectId, how, content, route }: Unsent, once: Once) => {
      if (how === "queue") await api.enqueueThought(projectId, threadId, content, once);
      else if (how === "steer") await api.steerThread(threadId, { content, ...route }, once);
      else await api.sendThreadMessage(threadId, { content, ...route }, once);
      void refreshNow();
    },
    refused: (message: Unsent, err: unknown) => giveBack(message, err, "Could not send"),
    // The app and the NB Code it came from are of the same version. The website's can be newer.
    takesOnce: () => !isHostedWebOrigin() || Boolean(sys?.takes_messages_once),
  });
  useEffect(() => {
    const outbox = startOutbox(onOutbox.send, onOutbox.refused, onOutbox.takesOnce);
    outboxRef.current = outbox;
    return outbox.stop;
  }, []);
  const takesOnce = sys?.takes_messages_once;
  useEffect(() => {
    if (takesOnce) outboxRef.current?.now();
  }, [takesOnce]);
  const takeOutUnsent = ({ id, tried }: Unsent): boolean => {
    const isOut = dropUnsent(id);
    if (!isOut) notify("It was sent already");
    else if (tried) notify("It may have arrived already. The thread shows it once the connection is back", { durationMs: 8000 });
    return isOut;
  };
  const handleEditUnsent = async (message: Unsent) => {
    const aside = takeOutUnsent(message) && (await editInBox(message.threadId, toDraft(message.content)));
    if (aside) notify(aside);
  };

  const handleQueueMessage = async (customText: string) => {
    const content = customText.trim();
    const pid = selectedProjectIdRef.current;
    const targetThreadId = selectedThreadIdRef.current;
    if (!content || !pid) return;
    const goal = goalCommand(content);
    if (!targetThreadId || (goal && goal !== "set")) {
      // Nothing is running on a project's home, so there is nothing to wait for.
      await handleSend(content);
      return;
    }
    scroll.follow();
    try {
      const res = await sendOrKeep({ threadId: targetThreadId, projectId: pid, how: "queue", content, route: {} }, (once) =>
        api.enqueueThought(pid, targetThreadId, content, once),
      );
      if (!res) return;
      const { thought } = res;
      if (!thought) return void refreshShown();
      editThreadState(targetThreadId, (st) => ({
        ...st,
        queued_thoughts: [...(st.queued_thoughts ?? []).filter((q) => q.id !== thought.id), thought],
      }));
    } catch (e) {
      giveBack({ threadId: targetThreadId, projectId: pid, content }, e, "Could not queue");
    }
  };

  const handleSteerThread = async (customText: string) => {
    const content = customText.trim();
    const pid = selectedProjectIdRef.current;
    const tid = selectedThreadIdRef.current;
    if (!content || !pid || !tid) return;
    // A goal starts with a turn of its own.
    if (goalCommand(content)) return handleQueueMessage(content);
    scroll.follow();

    const message = unsentMessage(pid, content);
    const route = isKept(tid) ? {} : { provider_id: providerId, model, effort, max_output_tokens: maxOutputTokens() };
    try {
      const res = await sendOrKeep({ threadId: tid, projectId: pid, how: "steer", content, route }, (once) =>
        change(
          () => {
            editThreadState(tid, (st) => ({ ...st, timeline: [...st.timeline, message] }));
            const turn = turnsRef.current[tid];
            if (turn) setTurn(tid, { ...turn, unread: [...turn.unread, message.id] });
          },
          () => api.steerThread(tid, { content, ...route }, once),
        ),
      );
      if (!res) return;
      if (res.mode === "checkpoint_handoff") notify(HANDED_OVER);
      if (res.why) notify(res.why);
      void refreshShown();
    } catch (e) {
      giveBack({ threadId: tid, projectId: pid, content }, e, "Could not steer");
    }
  };

  /** Calls the agents a message begins with. They answer in the thread next to whatever runs there. */
  /** Sends a message that NB Code takes care of itself, so no reply is on its way. */
  const sendAside = async (pid: string, tid: string, content: string) => {
    if (selectedThreadIdRef.current === tid) scroll.follow();
    const route = isKept(tid) ? {} : { provider_id: providerId, model, effort, max_output_tokens: maxOutputTokens() };
    try {
      await sendOrKeep({ threadId: tid, projectId: pid, how: "steer", content, route }, (once) =>
        change(
          () => editThreadState(tid, (st) => ({ ...st, timeline: [...st.timeline, unsentMessage(pid, content)] })),
          () => api.steerThread(tid, { content, ...route }, once),
        ),
      );
    } catch (e) {
      giveBack({ threadId: tid, projectId: pid, content }, e);
    }
    void refreshShown();
  };

  /** Puts an agent in front of the open message, which then is a task for it. */
  const askAgent = (agent: AgentName) => {
    const key = composerKey();
    if (!key) return notify("Open a thread or a project first");
    callInto(key, agent);
    window.requestAnimationFrame(() => {
      const box = document.querySelector<HTMLTextAreaElement>("[data-composer-shell] textarea");
      box?.focus();
      box?.setSelectionRange(box.value.length, box.value.length);
    });
  };

  /** The daemon takes the queue and sends it in one step, so a lost connection can't lose it on the way. */
  const handleSendQueuedNow = async () => {
    const pid = selectedProjectIdRef.current;
    const tid = selectedThreadIdRef.current;
    const waiting = (threadStateRef.current?.queued_thoughts ?? []).filter((q) => q.thread_id === tid);
    if (!pid || !tid || !waiting.length) return;
    const turn = turnsRef.current[tid];
    const running = turn && !turn.over;
    // A goal starts with a turn of its own.
    const goalAt = waiting.findIndex((q) => goalCommand(q.content));
    const next = goalAt < 0 ? waiting : waiting.slice(0, running ? goalAt : Math.max(1, goalAt));
    if (!next.length) return notify("The goal starts when this reply is done");
    scroll.follow();
    const message = unsentMessage(pid, next.map((q) => q.content).join("\n\n"));
    try {
      const { mode } = await change(
        () => {
          editThreadState(tid, (st) => ({
            ...st,
            timeline: [...st.timeline, message],
            queued_thoughts: (st.queued_thoughts ?? []).filter((q) => !next.some(({ id }) => id === q.id)),
          }));
          setTurn(
            tid,
            running
              ? { ...turn, unread: [...turn.unread, message.id] }
              : { ...partialTurn(tid), provider_id: providerId, model, partial: false },
          );
        },
        () =>
          api.sendQueue(tid, {
            provider_id: providerId,
            model,
            effort,
            max_output_tokens: maxOutputTokens(),
          }),
      );
      if (mode === "checkpoint_handoff") notify(HANDED_OVER);
      if (mode === "queued" && !running) setTurn(tid, null);
    } catch (e) {
      if (!running) setTurn(tid, turn ?? null);
      notify(`Could not send the queued messages: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleStopAndSend = async (text: string) => {
    const pid = selectedProjectIdRef.current;
    const tid = selectedThreadIdRef.current;
    if (!pid || !tid) return;
    if (!(await handleStopThread(tid))) {
      if (text) insertIntoComposer(text, tid);
    } else if (text) {
      await runDirectMessage(pid, tid, text);
    } else {
      await handleSendQueuedNow();
    }
  };

  const handleCompactThread = async () => {
    const t = activeThread;
    if (!t || compactingThreads.has(t.id)) return;
    setCompactingThreads((prev) => new Set(prev).add(t.id));
    try {
      const res = await api.compactThread(t.id);
      if (res.queued || res.pending) {
        editThreadState(t.id, (st) => ({ ...st, compact_pending: true }));
        notify("Compacts when this reply ends");
      } else {
        if (selectedThreadIdRef.current === t.id) await refreshShown();
        const count = res.compacted_messages ?? 0;
        notify(`Summarised ${count} earlier message${count === 1 ? "" : "s"}`, { tone: "success" });
      }
    } catch (e) {
      notify(`Could not compact: ${errorText(e)}`, { tone: "danger", durationMs: 8000 });
    } finally {
      setCompactingThreads((prev) => new Set([...prev].filter((id) => id !== t.id)));
    }
  };

  const handleCancelCompactThread = async () => {
    const t = activeThread;
    if (!t) return;
    try {
      await api.cancelCompactThread(t.id);
      editThreadState(t.id, (st) => ({ ...st, compact_pending: false }));
    } catch (e) {
      notify(`Could not cancel: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleToggleAutoCompact = async (on: boolean) => {
    const prev = sys?.auto_compact ?? true;
    setSys((cur) => (cur ? { ...cur, auto_compact: on } : cur));
    try {
      const current = await jsonFetch<{ harness: Record<string, unknown> }>("/api/settings");
      await jsonFetch("/api/settings/harness", {
        method: "PUT",
        body: JSON.stringify({ ...current.harness, auto_compact: on }),
      });
      void refreshStatusNow();
    } catch (e) {
      setSys((cur) => (cur ? { ...cur, auto_compact: prev } : cur));
      notify(`Could not save setting: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleGoal = async (tid: string | null, what: "pause" | "resume" | "clear") => {
    if (!tid) return notify("There is no goal here yet. Set one with /goal and what should be true.");
    try {
      const goal = await actOnGoal(tid, what);
      editThreadState(tid, (st) => ({ ...st, goal }));
      if (what === "clear") notify("Goal cleared");
    } catch (e) {
      notify(`Could not ${what} the goal: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleGoalLimit = async (tid: string, limit: { max_turns?: number; max_minutes?: number }) => {
    try {
      const { goal } = await api.changeGoal(tid, limit);
      editThreadState(tid, (st) => ({ ...st, goal }));
    } catch (e) {
      notify(`Could not change the limit: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const lastReply = () => timeline.findLast((item) => item.role === "assistant" && item.content.trim());
  /** What the agent asks now: in the middle of its turn, or at the end of its last reply. */
  const questionFor = (thread: typeof activeThread): OpenQuestion | null => {
    if (!thread) return null;
    const asked = turnRunning ? activeStreaming?.pending_input : null;
    if (asked) {
      const { request_id, question, options, placeholder } = asked;
      const key = `turn:${request_id}`;
      if (key === closedQuestion) return null;
      // A question with set answers, such as an agent's request to run a command, is shown as it came.
      const several = options.length > 0 ? [] : extractQuestionsFromMessage(question);
      return {
        key,
        questions: several.length > 1 ? several : [{ id: request_id, prompt: question, options, placeholder }],
        onClose: () => setClosedQuestion(key),
        onAnswer: (answer) => answerTurn(thread.id, request_id, answer),
      };
    }
    const reply = turnRunning || activeThreadTreeNode?.live_status !== "input" ? null : lastReply();
    const questions = reply ? extractQuestionsFromMessage(reply.content) : [];
    const key = `reply:${reply?.id}`;
    if (questions.length === 0 || key === closedQuestion) return questionOfLed();
    return {
      key,
      questions,
      onClose: () => {
        setClosedQuestion(key);
        composerOn.onDismissNeedsInput?.();
      },
      onAnswer: async (answer) => {
        setClosedQuestion(key);
        await handleSend(answer);
        return true;
      },
    };
  };

  /** What the threads under this one ask, one after the other. */
  const questionOfLed = (): OpenQuestion | null => {
    const waiting = askedByLed(led).filter(({ key }) => !answeredLed.has(key));
    const at = Math.min(ledAt, waiting.length - 1);
    if (at < 0) return null;
    const { key, thread, questions, requestId } = waiting[at];
    const settle = (done: boolean) => setAnsweredLed((before) => new Set(done ? [...before, key] : [...before].filter((other) => other !== key)));
    return {
      key,
      questions,
      from: { title: thread.title, onOpen: () => openById(thread.id) },
      among: { at, of: waiting.length, go: (step) => setLedAt(at + step) },
      onClose: () => settle(true),
      onAnswer: async (answer) => {
        settle(true);
        const arrived = await answerTurn(thread.id, requestId, answer);
        if (!arrived) settle(false);
        return arrived;
      },
    };
  };

  /** Hands an answer to an agent that waits for it in the middle of its turn, or with its next message. */
  const answerTurn = async (threadId: string, requestId: string | undefined, answer: string): Promise<boolean> => {
    try {
      await api.submitThreadInput(threadId, { answer, request_id: requestId });
      const turn = turnsRef.current[threadId];
      if (turn?.pending_input && turn.pending_input.request_id === requestId) setTurn(threadId, { ...turn, pending_input: null });
      editTreeThread(threadId, { live_status: "working", live_detail: "Continuing with your answer…" });
      return true;
    } catch (e) {
      notify(`Could not send the answer: ${errorText(e)}`, { tone: "danger" });
      return false;
    } finally {
      void refreshShown();
    }
  };

  // Always-Live Composer: Enter sends immediately when idle, or steers live without losing context when busy!
  const handleSend = async (customText: string) => {
    const content = customText.trim();
    const pid = selectedProjectIdRef.current;
    if (!content || !pid) return;
    let targetThreadId = selectedThreadIdRef.current;
    const goal = goalCommand(content);
    if (goal === "show") {
      insertIntoComposer("/goal ", targetThreadId ?? `proj:${pid}`);
      return notify("Say what should be true when it's done, for example: /goal all tests pass");
    }
    if (goal && goal !== "set") return handleGoal(targetThreadId, goal);
    scroll.follow();

    // Neither a call to an agent nor `/remember` starts a turn of this thread.
    const aside = callsCrew(content) || /^\/remember(\s|$)/.test(content);
    if (targetThreadId && turnRunning && !aside) {
      await handleSteerThread(content);
      return;
    }

    if (!targetThreadId) {
      try {
        targetThreadId = (await startThread(pid, undefined, shortMessage(content, 52))).id;
      } catch (e) {
        insertIntoComposer(content, `proj:${pid}`);
        notify(`Could not start a thread: ${errorText(e)}`, { tone: "danger" });
        return;
      }
    }
    await (aside ? sendAside(pid, targetThreadId, linkCalls(content)) : runDirectMessage(pid, targetThreadId, content));
  };

  const handleSweep = async () => {
    if (!selectedProjectId || sweeping) return;
    setSweeping(true);
    try {
      await api.sweep(selectedProjectId);
      await refreshNow();
      setPanelTab("workspace");
      setWsSubTab("radar");
      setPanelOpen(true);
    } catch (e) {
      notify(`Could not check the project: ${errorText(e)}`, { tone: "danger" });
    } finally {
      setSweeping(false);
    }
  };

  const handleRollover = async () => {
    if (!selectedProjectId) return;
    try {
      await api.rolloverEpoch(selectedProjectId);
      await refreshShown();
      notify("Started fresh. Your notes are saved.");
    } catch (e) {
      notify(`Could not start fresh: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleSyncDrive = async () => {
    setSyncingDrive(true);
    try {
      const res = await api.syncDrive();
      await refreshAll();
      notify(res.last_message ?? "Copied");
    } catch (e) {
      notify(`Could not copy the training data: ${errorText(e)}`, { tone: "danger" });
    } finally {
      setSyncingDrive(false);
    }
  };

  const handleSaveCard = async () => {
    if (!selectedProjectId || cardDraft === null) return;
    setSavingCard(true);
    try {
      await api.saveObsidianCard(selectedProjectId, cardDraft);
      await refreshShown();
      setCardDraft(null);
      notify("Obsidian card saved");
    } catch (e) {
      notify(`Could not save the card: ${errorText(e)}`, { tone: "danger" });
    } finally {
      setSavingCard(false);
    }
  };

  const handleChangeBoard: Parameters<typeof MasterBoardStrip>[0]["onChangeBoard"] = async (edit) => {
    if (!selectedProjectId) return false;
    try {
      // Agents write to the board too, so change it as it is now, not as it was last drawn.
      const { board } = await api.getBoard(selectedProjectId);
      const { focus, thoughts, next_up, learned } = edit(board ?? { focus: "", thoughts: [], next_up: [], learned: [] });
      await api.saveBoard(selectedProjectId, { focus, thoughts, next_up, learned });
    } catch (e) {
      notify(`Could not save the board: ${errorText(e)}`, { tone: "danger" });
      return false;
    }
    await refreshShown();
    return true;
  };

  const handleDecideApproval = async (id: string, approve: boolean) => {
    try {
      await api.decideApproval(id, approve);
      notify(approve ? "Approved. The agent carries on." : "Denied. Tell the agent what to do instead.");
    } catch (e) {
      notify(`Could not ${approve ? "approve" : "deny"} it: ${errorText(e)}`, { tone: "danger" });
    }
    await refreshNow();
  };

  const handleDismissFinding = async (id: string) => {
    try {
      await api.dismissFinding(id);
      await refreshShown();
    } catch (e) {
      notify(`Could not dismiss it: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleDispatchFinding = async (f: ProjectStatePayload["findings"][number]) => {
    if (!selectedProjectId) return;
    const lane = await spawnAgent(selectedProjectId, {
      role: f.suggested_role,
      title: f.title,
      prompt: f.suggested_prompt,
      finding_id: f.id,
    });
    if (!lane) return;
    handleSelectLane(lane);
    notify(`Started: ${ROLES[f.suggested_role]}`);
  };

  const handleQuickCreateProfile = async (body: { name: string; icon: string; color: string }) => {
    try {
      const res = await api.saveProfile(body);
      setProfiles(res.profiles);
      setActiveProfileId(res.profile.id);
      await api.setActiveProfile(res.profile.id);
      notify(`Created profile "${res.profile.name}"`);
    } catch (e) {
      notify(`Could not create the profile: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const cardText = cardDraft ?? activeState?.radar.obsidian_card?.markdown ?? "";
  const openFindings = useMemo(
    () => (activeState?.findings ?? []).filter((f) => f.status === "open"),
    [activeState?.findings],
  );
  const pendingApprovals = activeState?.approvals ?? [];
  const timeline = activeState?.timeline ?? [];

  // Zero-layout-thrash IntersectionObserver tracking topmost visible timeline item for minimap tick
  useEffect(() => {
    const root = scroll.element.current;
    if (!root || timeline.length === 0) return;
    const visible = new Set<string>();
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const id = entry.target.getAttribute("data-timeline-item-id");
          if (!id) continue;
          if (entry.isIntersecting) visible.add(id);
          else visible.delete(id);
        }
        if (visible.size > 0) {
          for (const it of timeline) {
            if (visible.has(it.id)) {
              setViewportItemId(it.id);
              break;
            }
          }
        }
      },
      { root, rootMargin: "-64px 0px -60% 0px", threshold: 0 },
    );
    const nodes = root.querySelectorAll<HTMLElement>("[data-timeline-item-id]");
    nodes.forEach((n) => io.observe(n));
    return () => io.disconnect();
  }, [activeStageKey, timeline, visibleTimelineCount]);
  // Only the helpers this chat asked for. Ones nobody asked for by name belong to the project's main chat.
  const [activeLanes, finishedLanes] = useMemo(() => {
    const mine = (activeState?.lanes ?? []).filter(
      (lane) => !activeThread || (lane.parent_thread_id ? lane.parent_thread_id === activeThread.id : isMasterView),
    );
    const finished = mine.filter((lane) => !isLaneActive(lane)).sort((a, b) => b.updated_at.localeCompare(a.updated_at));
    return [mine.filter(isLaneActive), finished.slice(0, 12)];
  }, [activeState?.lanes, activeThread?.id, isMasterView]);
  /** The task of each named agent, by the last answer to it: what it changed can be added from there. */
  const taskAnswered = useMemo(() => {
    const last = new Map(timeline.filter((item) => item.role === "receipt").map((item) => [readTurnMeta(item.metadata_json).lane_id, item.id]));
    return new Map((activeState?.lanes ?? []).filter((lane) => lane.crew_id && last.has(lane.id)).map((lane) => [last.get(lane.id)!, lane]));
  }, [timeline, activeState?.lanes]);
  const viewedLane = selectedLaneId ? activeLaneData?.lane ?? null : null;
  const laneApprovals = viewedLane
    ? pendingApprovals.filter((a) => a.lane_id === viewedLane.id)
    : [];

  const measuredContext = useMemo(
    () => activeStreaming?.context ?? savedContext(activeState?.timeline ?? NONE),
    [activeStreaming?.context, activeState?.timeline],
  );
  const isReplying = Boolean(activeStreaming);
  const contextStats = useMemo<ComposerContextStats | null>(() => {
    if (!activeState) return null;
    const mdl = activeThread?.model ?? activeState.project.default_model;
    const provider = sys?.providers.find((p) => p.id === providerId);
    const discovered = modelsByProvider[providerId]?.find((m) => m.id === mdl || m.id === mdl.replace(/^[^/]+\//, ""));
    const threadCtxOverride = activeThread?.context_window_override;
    const wholeWindow =
      threadCtxOverride && threadCtxOverride >= 4096
        ? threadCtxOverride
        : measuredContext && measuredContext.window >= 4096
          ? measuredContext.window
          : (discovered?.context_window ?? 0); // Nothing is shown for a size nobody told us.
    // Claude Code sums up a conversation long before a window of a million tokens is full. That is when it is full for the person.
    const sumsUpAt = measuredContext?.sums_up_at ?? 0;
    const sumsUpEarly = sumsUpAt > 0 && (wholeWindow === 0 || sumsUpAt < wholeWindow);
    const contextWindow = sumsUpEarly ? sumsUpAt : wholeWindow;
    const tokensUsed = measuredContext?.tokens ?? 0;
    const pack = activeState.context_pack;
    const instructionTokens = Math.min(
      tokensUsed,
      Math.max(0, pack.estimated_prefix_tokens ?? 0) + Math.max(0, pack.estimated_dynamic_tokens ?? 0),
    );
    return {
      tokensUsed,
      instructionTokens,
      cachedTokens: measuredContext?.cached ?? 0,
      contextWindow,
      largerWindow: sumsUpEarly && wholeWindow > 0 ? wholeWindow : undefined,
      offersMore: windowSizes(discovered, provider).some((size) => size > contextWindow * 1.2 && size !== threadCtxOverride),
      makesOwnRoom: makesOwnRoom(provider?.driver),
      keepsSizeToItself: !measuredContext && !isReplying && keepsSizeToItself(activeState.timeline),
    };
  }, [activeState, activeThread, measuredContext, isReplying, modelsByProvider, providerId, sys?.providers]);

  const projectChoices = useMemo(() => tree.map((n) => ({ id: n.project.id, title: projectName(n.project.title) })), [tree]);
  const modelCatalog = {
    providers: sys?.providers ?? [],
    modelsByProvider,
    governance: sys?.model_governance,
    onEnsureModels: ensureModels,
  };

  /** Leave the sidebar drawer behind when something from it opens. */
  const leaveNav = (run: () => void) => {
    setNavOpen(false);
    run();
  };

  /** For the rows. The sidebar hands on what it doesn't use itself. */
  const masterOn = useStableHandlers<Required<Pick<ProjectRowHandlers, "onMakeMaster">>>({
    onMakeMaster: (pid, thread) => leaveNav(() => void handleMakeMaster(pid, thread)),
  });
  const sidebarOn = useStableHandlers<HandlerProps<typeof Sidebar>>({
    onResetZoom: () => adjustBrowserZoom(null),
    onOpenFolder: (p) =>
        void api
          .openPath(p)
          .then(() => notify("Folder opened"))
          .catch((e) => notify(`Could not open the folder: ${errorText(e)}`, { tone: "danger" })),
    onCopyPath: (p) => void copyText(p, "Folder path copied"),
    onSearchMessages: (query) => leaveNav(() => setGlobalSearch(query)),
    onOpenCommandPalette: () => leaveNav(() => setShowCmdK(true)),
    onOpenTelemetry: () => leaveNav(() => setShowTelemetry((v) => !v)),
    onAddProject: () => leaveNav(() => setAddProject("create")),
    onSelectProfile: (pid) => void handleSelectProfile(pid),
    onCreateProfile: handleQuickCreateProfile,
    onMoveProjectProfile: (projId, profId) => void handleMoveProjectProfile(projId, profId),
    onManageProfiles: () => leaveNav(() => openSettingsTab("profiles")),
    onSetDefaultThreadHost: (host) => void handleSetDefaultThreadHost(host),
    onSelectProject: openProject,
    onSelectThread: openThread,
    onPrefetchThread: prefetchThread,
    onSelectLane: (lane) => leaveNav(() => handleSelectLane(lane)),
    onNewThread: (pid, host) => leaveNav(() => void handleNewThread(pid, host)),
    onToggleMaster: (pid, enable) => void handleToggleMaster(pid, enable),
    onTogglePin: (pid, pinned) => void handleTogglePin(pid, pinned),
    onRenameProject: (pid, title) => void handleRenameProject(pid, title),
    onHideProject: (project) => void handleHideProject(project),
    onDeleteProject: (project, fromDisk) => handleDeleteProject(project, fromDisk),
    onOrganize: (ids, wanted) => void organizing.organize(ids, wanted, ids.length === 1 && wanted.action === "pin"),
    onSnoozeThreads: organizing.openSnooze,
    onMoveThreads: organizing.openMove,
    onTurnIntoProject: turnIntoProject,
    onOrderPinned: (ids) => void organizing.orderPinned(ids),
    onArrangeProjects: (changes) => void organizing.arrange(changes),
    onStopThreads: (ids) => ids.forEach((id) => void handleStopThread(id)),
    onExportThreads: (ids) => void handleExportThreads(ids),
    onStopThread: (tid) => void handleStopThread(tid),
    onRestoreThread: (tid) => handleRestoreThread(tid),
    onDeleteThread: (tid) => handleDeleteThread(tid),
    onCopyThreadLink: (tid) => void copyText(threadUrl(tid), "Link copied"),
    onOpenInSplit: alone ? undefined : (t) => openInSplit(t.id),
    onLead: (t, leader) => void handleLead(t, leader),
    onForkThread: (t) => void handleForkThread(t),
    onExportThread: (t) => void handleExportThread(t),
    onOpenOrganizer: () => leaveNav(() => setShowOrganizer(true)),
    onOpenAutomations: () => leaveNav(() => setShowAutomations(true)),
    onOpenUpdates: () => leaveNav(() => openSettingsTab("updates")),
    onOpenSettings: () => leaveNav(() => openSettingsTab("appearance")),
    onCollapseSidebar: toggleSidebar,
    onEditProjectIcon: (proj) => setIconPickerProject(proj),
  });

  const git = activeState?.radar.git;
  const ownCopy = activeThread?.worktree_path ? (worktreeStatusByThread[activeThread.id] ?? null) : undefined;
  const diffStats = useMemo(() => {
    // The numbers of the project folder say nothing about a thread that works in its own copy.
    if (ownCopy !== undefined) {
      return ownCopy?.changed_files.length
        ? { filesChanged: ownCopy.changed_files.length, additions: ownCopy.lines_added, deletions: ownCopy.lines_deleted, branch: ownCopy.branch }
        : null;
    }
    if (!git?.is_git_repo) return null;
    const filesChanged = git.changed_files ?? git.dirty_count;
    const additions = git.lines_added ?? 0;
    const deletions = git.lines_deleted ?? 0;
    if (!(filesChanged > 0 || additions > 0 || deletions > 0)) return null;
    return { filesChanged, additions, deletions, branch: git.branch || undefined };
  }, [git, ownCopy]);
  /** The message that a reply answers. */
  const promptOf = (replyId: string) => {
    const at = timeline.findIndex((x) => x.id === replyId);
    return timeline.slice(0, at).findLast(writtenByPerson)?.content.trim();
  };
  const rowOn = useStableHandlers<HandlerProps<typeof TimelineRow>>({
    onInspectLane: async (laneId) => {
      if (!activeState) return;
      try {
        const res = await api.laneTimeline(activeState.project.id, laneId);
        handleSelectLane(res.lane);
      } catch (err) {
        notify(`Could not open that agent: ${errorText(err)}`, { tone: "danger" });
      }
    },
    onReusePrompt: insertIntoComposer,
    onAnswerAgent: askAgent,
    onForkHere: activeThread ? (itemId) => void handleForkThread(activeThread, itemId) : undefined,
    onEditHere: turnRunning || !activeThread ? undefined : setEditTarget,
    onTakeBack: (item, edit) => void handleTakeBack(item, edit),
    onRegenerate: turnRunning
      ? undefined
      : (itemId) => {
          const prompt = promptOf(itemId);
          if (prompt) void handleSend(prompt);
        },
    onOtherModel: turnRunning || !activeThread ? undefined : setTryAgainTarget,
    onFixTurn: (fix) => {
      if (fix === "compact") void handleCompactThread();
      else if (fix === "changes") openPanel("diff");
      else if (fix === "model") openModelPicker();
      else if (fix === "providers" && isAddedAgent(providerId)) openAgents(providerId);
      else openSettingsTab(fix, undefined, fix === "usage" ? "Spending limits" : undefined);
    },
    onNotify: (message) => notify(message, { tone: "danger" }),
  });
  const retry = turnRunning ? null : threadState?.retry;
  const retryOn = useStableHandlers({
    onNow: () => {
      if (activeThread) void api.tryNow(activeThread.id).catch((err) => notify(`It could not go on: ${errorText(err)}`, { tone: "danger" })).finally(() => void refreshShown());
    },
    onStop: () => {
      if (activeThread) void api.stopTrying(activeThread.id).catch((err) => notify(`It could not be stopped: ${errorText(err)}`, { tone: "danger" })).finally(() => void refreshShown());
    },
  });
  const waiting = useMemo(() => retry ? { retry, ...retryOn } : undefined, [retry?.at, retry?.reason]);
  const composerOn = useStableHandlers<HandlerProps<typeof ComposerDock>>({
    onScrollTimelinePage: (dir) => {
      const el = scroll.element.current;
      if (!el) return;
      scroll.hold();
      const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      el.scrollBy({ top: dir * Math.max(240, el.clientHeight * 0.72), behavior: calm ? "auto" : "smooth" });
    },
    onDismissNeedsInput: activeThread
        ? () => {
            void api.ackThread(activeThread.id, true).catch(() => {});
            setTree((prev) =>
              prev.map((node) => ({
                ...node,
                threads: node.threads.map((tn) =>
                  tn.thread.id === activeThread.id
                    ? { ...tn, live_status: "idle", live_detail: null }
                    : tn,
                ),
              })),
            );
          }
        : undefined,
    onPolicyChange: (p) => void handlePolicyChange(p),
    // The sandbox is on this computer.
    onProjectSandboxChange: activeThread?.runs_on ? undefined : (m) => void handleProjectSandboxChange(m),
    onSandboxPortsChange: (ports) => void handleSandboxPortsChange(ports),
    onThreadSandboxChange: activeThread ? (m) => void handleThreadSandboxChange(m) : undefined,
    onOpenDiff: openDiffInspector,
    onRolloverEpoch: isMasterView ? () => void handleRollover() : undefined,
    onNewThread: selectedProjectId ? () => void handleNewThread(selectedProjectId) : undefined,
    onJumpBottom: scroll.follow,
    onNotify: notify,
    onOpenProviders: () => openSettingsTab("providers"),
    onEnsureModels: ensureModels,
    onRouteChange: (p, m, e, s) => void handleRouteChange(p, m, e, s),
    onModeChange: (next, own) => void handleModeChange(next, own),
    onStartBuilding: (note) => void handleStartBuilding(note),
    onMaxTokensChange: (p, m, t) => void handleMaxTokensChange(p, m, t),
    onContextWindowChange: activeThread ? (ctx) => void handleContextWindowChange(ctx) : undefined,
    onSubmit: (text) => handleSend(text),
    onBtw: (question) => handleBtw(question),
    onDismissBtw: (btwId) => {
      if (!activeThread) return;
      setBtwByThread((prev) => ({
        ...prev,
        [activeThread.id]: (prev[activeThread.id] ?? []).filter((x) => x.id !== btwId),
      }));
    },
    onDismissAllBtw: () => {
      if (!activeThread) return;
      setBtwByThread((prev) => ({ ...prev, [activeThread.id]: [] }));
    },
    onWorkspaceModeChange: (mode) => void handleToggleWorkspaceMode(mode),
    onEnvironmentChange: async (place) => {
      if (activeThread) await workIn(activeThread, place);
    },
    onSteer: (text) => handleSteerThread(text),
    onQueue: (text) => handleQueueMessage(text),
    onStop: activeThread ? () => void handleStopThread(activeThread.id) : undefined,
    onDispatchSubagent: handleDispatchSubagent,
    onShowAgents: () => setShowCrew(true),
    onOpenSettings: (section: SettingsSection, setting?: string) => openSettingsTab(section, undefined, setting),
    onEditQueued: (message) => void handleEditQueued(message),
    onListThreads: () =>
      tree.flatMap(({ project, threads }) =>
        threads
          .filter(({ thread }) => thread.id !== selectedThreadId)
          .map(({ thread }) => ({
            id: thread.id,
            title: thread.title,
            project: projectName(project.title),
            here: project.id === selectedProjectId,
            updatedAt: thread.updated_at,
          })),
      ),
    onStopAndSend: (text) => handleStopAndSend(text),
    onCompare: (text, onSent) => setCompareRequest({ text, onSent }),
    onCompact: activeThread ? () => void handleCompactThread() : undefined,
    onCancelCompact: activeThread ? () => void handleCancelCompactThread() : undefined,
    onToggleAutoCompact: (on) => void handleToggleAutoCompact(on),
  });

  const goal = threadState?.goal;
  const lastPlan = threadState?.active_plan;
  const wentOn = !!lastPlan && timeline.some((item) => item.role === "user" && Date.parse(item.created_at) > Date.parse(lastPlan.updated_at));
  /** The plan, for as long as it is what the conversation is about. */
  const plan = lastPlan && (!wentOn || lastPlan.state === "executing" || (lastPlan.state !== "completed" && mode === "plan")) ? lastPlan : null;
  const lastItem = timeline.findLast((item) => (item.role === "assistant" || item.role === "user") && item.content.trim());
  const lastMeta = useMemo(() => (lastItem?.role === "assistant" ? readTurnMeta(lastItem.metadata_json) : null), [lastItem]);
  const planReady = !turnRunning && lastMeta?.mode === "plan" && !lastMeta.failure && !lastMeta.interrupted;
  const isFree = !turnRunning && !between && !planReady && queuedThoughts.length === 0 && goal?.status !== "active" && activeThreadTreeNode?.live_status !== "input";
  const suggestion = useSuggestion(activeThread?.id ?? null, isFree && lastItem?.role === "assistant" ? lastItem.id : null);
  const ledOn = useStableHandlers<HandlerProps<typeof LedPanel>>({
    onFeed: showFeed,
    onOpen: (thread) => openById(thread.id),
    onStop: (ids) => ids.forEach((id) => void handleStopThread(id)),
    onAnswer: answerTurn,
    onDecide: handleDecideApproval,
    onRoute: (thread, route) => void handleRouteOfLed(thread, route),
    onRelease: (thread) => void handleLead(thread, null),
    onSelectLane: handleSelectLane,
    onNotify: notify,
  });
  const ledCatalog = useMemo<ModelCatalog>(
    () => ({ providers: sys?.providers ?? NONE, modelsByProvider, governance: sys?.model_governance, onEnsureModels: ensureModels }),
    [sys?.providers, sys?.model_governance, modelsByProvider],
  );
  const goalOn = useStableHandlers<HandlerProps<typeof GoalLine>>({
    onAct: (what) => void handleGoal(selectedThreadId, what),
    onLimit: (limit) => void (selectedThreadId && handleGoalLimit(selectedThreadId, limit)),
    onEdit: () => insertIntoComposer(`/goal ${goal?.text}`),
  });
  // Kept as it is while a reply streams in, so the message box is not drawn again for every word.
  const goalLine = useMemo(() => goal && <GoalLine key={goal.id} goal={goal} running={turnRunning} {...goalOn} />, [goal, turnRunning]);
  const noteInSidebar = sidebarInline || navIsDrawer;
  const updateKind = (() => {
    if (!updates || noticeDismissedLocal || showSettings || showOnboarding || showWhatsNew || showOrganizer) return null;
    const { latest_version: latest, update_available: newer } = updates.app;
    if (newer && latest && updates.preferences.dismissed_notice_version !== `app:${latest}`) return "available";
    return updates.should_show_whats_new ? "installed" : null;
  })();
  const updateNote = useMemo(() => {
    if (!updates || !updateKind) return undefined;
    const { current_version: current, latest_version: latest } = updates.app;
    const isOffer = updateKind === "available";
    return (
      <UpdateNote
        kind={updateKind}
        version={(isOffer && latest) || current}
        floating={!noteInSidebar}
        onShow={() => {
          setWhatsNewIncoming(isOffer);
          setShowWhatsNew(true);
        }}
        onDismiss={() => {
          setNoticeDismissedLocal(true);
          void (isOffer ? api.dismissUpdateNotice(`app:${latest}`) : api.ackWhatsNew(current))
            .then((r) => setUpdates(r.summary))
            .catch(() => {});
        }}
      />
    );
  }, [updates, updateKind, noteInSidebar]);

  /** Its Merge is for one thread only, so in a split view it stands above that thread. */
  const placeOf = (thread: Thread) => ({
    thread,
    canRent: Boolean(sys?.boat_configured),
    onMove: (to: string) => moveThread(thread, to),
    onChooseEnvironment: (place: Environment) => workIn(thread, place),
    onError: (error: string) => notify(error, { tone: "danger" }),
  });
  const worktreeBar = activeThread?.runs_on && !activeThread.worktree_path ? (
    <PlaceBar key={activeThread.id} {...placeOf(activeThread)} />
  ) : activeThread?.worktree_path && activeThread.branch && (
    <ThreadWorktreeBar
      {...placeOf(activeThread)}
      key={`${activeThread.id}:${activeThread.branch}`}
      status={worktreeStatusByThread[activeThread.id] ?? null}
      loadingStatus={worktreeStatusLoading}
      pullRequestUrl={threadPulls.find((pull) => !["merged", "closed"].includes(pull.status))?.url}
      onRefresh={() => void refreshThreadWorktreeStatus(activeThread.id)}
      onOpenDiff={() => openDiffInspector()}
      onMerge={async (req) => {
        const res = await orLose((anyway) => api.mergeThreadWorktree(activeThread.id, { ...req, anyway }));
        await reloadThread(activeThread.id);
        if (res.ok) notify(res.summary, { tone: "success" });
        if (!res.cleaned_up) void refreshThreadWorktreeStatus(activeThread.id);
        return res;
      }}
      onRestore={() => restoreWorktree(activeThread)}
      onDiscard={() => {
        void refreshThreadWorktreeStatus(activeThread.id);
        setWorktreeToDiscard(activeThread);
      }}
    />
  );

  const sidebar = PANE ? null : (
    <ErrorBoundary scope="panel" label="The sidebar" resetKey={selectedThreadId}>
    <Sidebar
      nodes={tree}
      profiles={profiles}
      activeProfileId={activeProfileId}
      clusterDevices={clusterDevices}
      defaultThreadHost={defaultThreadHost}
      sys={sys}
      loaded={workspaceLoaded}
      selectedThreadId={selectedThreadId}
      selectedProjectId={selectedProjectId}
      selectedLaneId={selectedLaneId}
      arrangement={arrangement}
      width={sidebarWidth}
      zoom={zoom}
      pendingUpdates={pendingUpdatesLabel(updates)}
      note={noteInSidebar ? updateNote : undefined}
      {...sidebarOn}
      {...masterOn}
    />
    </ErrorBoundary>
  );

  const needsOwner =
    pendingApprovals.length > 0 || waitingPages.length > 0 || Boolean(sys?.pending_secret_prompts?.length);
  const threadHost: ThreadHostChoice | undefined = activeThread && !isMasterView && clusterDevices.length > 1
    ? {
        machines: clusterDevices,
        current: activeThread.target_host || "mac",
        usual: defaultThreadHost,
        onChoose: (host) => void handleChangeThreadHost(activeThread.id, host),
        onMakeUsual: (host) => void handleSetDefaultThreadHost(host),
        onManage: () => openSettingsTab("tailscale"),
      }
    : undefined;
  const projectMaster = tree.find((n) => n.project.id === activeThread?.project_id)?.threads.find((tn) => tn.thread.kind === "master")?.thread;
  const titleMenu = (title: string, icon?: ReactNode) => (
    <TitleMenu
      key={activeThread?.id ?? selectedProjectId}
      title={title}
      icon={icon}
      projectId={activeState!.project.id}
      worktreePath={activeThread?.worktree_path}
      thread={
        activeThread && !isMasterView
          ? {
              id: activeThread.id,
              settled: activeThread.status === "completed",
              onRename: startRename,
              onSettle: () => void handleSettleThread(activeThread.id, activeThread.status !== "completed"),
              onSnooze: (anchor) => organizing.openSnooze([activeThread.id], anchor),
              onMove: (anchor) => organizing.openMove([activeThread.id], anchor),
              onTurnIntoProject: activeThread.project_id === NO_PROJECT ? () => turnIntoProject(activeThread) : undefined,
            }
          : undefined
      }
      master={
        activeThread && !isMasterView && activeThread.project_id !== NO_PROJECT
          ? {
              open: projectMaster && (() => openThread(projectMaster)),
              make: () => void handleMakeMaster(activeThread.project_id, activeThread),
            }
          : undefined
      }
      board={isMasterView ? { open: boardExpanded, onToggle: () => setBoardExpanded((v) => !v) } : undefined}
      checkpoints={
        activeThread && activeState!.radar.git.is_git_repo
          ? {
              list: threadState?.checkpoints ?? NONE,
              busy: turnRunning,
              onRewind: setRewindTarget,
              onCreate: handleCreateCheckpoint,
            }
          : undefined
      }
      host={threadHost}
      onSplit={alone || !activeThread ? undefined : splitWithLastThread}
      onFind={activeThread ? () => setFindOpen(true) : undefined}
      onSearchAll={() => setGlobalSearch("")}
      onUsage={activeThread ? () => openSettingsTab("usage", activeThread) : undefined}
      onOpenInBrowser={openInBrowser}
      onNotify={notify}
    />
  );

  return (
    <div
      data-app-shell="full-fill"
      className="flex h-full w-full overflow-hidden bg-[var(--bg)] text-[var(--fg)]"
    >
      {/* LEFT SIDEBAR: ACTIVE PROJECTS > MASTER/THREADS > EPHEMERAL LIVE SUBAGENTS */}
      {sidebarInline && (
        <>
          {sidebar}
          <ResizeHandle
            label="Resize sidebar"
            value={sidebarWidth}
            min={SIDEBAR_MIN}
            max={sidebarMax}
            onChange={setSidebarWidth}
            onReset={() => setSidebarWidth()}
            onClose={() => setSidebarOpen(false)}
          />
        </>
      )}

      {navIsDrawer && navOpen && (
        <>
          <div className="nb-scrim" data-drawer-scrim="nav" onClick={() => setNavOpen(false)} />
          <div
            ref={navDrawerRef}
            role="dialog"
            aria-modal="true"
            aria-label="Projects and threads"
            tabIndex={-1}
            data-drawer="nav"
            className="nb-drawer nb-drawer-left border-r border-[var(--border)]"
          >
            {sidebar}
          </div>
        </>
      )}

      {/* MAIN STAGE */}
      <div inert={navIsDrawer && navOpen} className="flex min-w-0 flex-1 flex-col bg-[var(--bg)]">
        {PANE && (
          <PaneHeader
            title={activeThread ? (isMasterView ? "Master" : activeThread.title) : (activeThreadTreeNode?.thread.title ?? "Thread")}
            project={activeState?.project.title ?? ""}
            model={activeThread?.model ?? ""}
            running={turnRunning}
            onOpenFull={() => LINK.threadId && openInMainWindow({ threadId: LINK.threadId })}
            onClose={
              EMBEDDED
                ? () =>
                    hostWindow()?.dispatchEvent(
                      new CustomEvent("nb-pane-close", { detail: { threadId: LINK.threadId } }),
                    )
                : undefined
            }
          />
        )}
        {/* UNIFIED TRANSLUCENT 48px MACOS TOOLBAR */}
        {!PANE && (
        <header className="nb-toolbar-glass nb-header-cq nb-app-header z-20 has-[[aria-expanded=true]]:z-40 flex h-12 shrink-0 items-center justify-between gap-3 px-3 sm:px-4">
          <div className="flex min-w-0 flex-1 items-center gap-2 overflow-x-clip has-[[aria-expanded=true]]:overflow-visible">
            {!sidebarInline && (
              <Tooltip label="Show sidebar" shortcut={KEYS.sidebar} side="bottom">
                <button
                  type="button"
                  data-show-sidebar-btn="true"
                  aria-expanded={navIsDrawer ? navOpen : undefined}
                  onClick={toggleSidebar}
                  className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-95"
                  aria-label="Show sidebar"
                >
                  <PanelLeft className="h-4 w-4" />
                </button>
              </Tooltip>
            )}

            {activeState && (() => {
              const projProfile = profiles.find((pr) => pr.id === activeState.project.profile_id);
              return (
              <div className="flex min-w-0 items-center gap-1.5 text-[13px]">
                {!(compact && activeThread) && (
                  <>
                    <Tooltip label="Change project icon" hint="Assign an image or app icon" side="bottom">
                      <button
                        type="button"
                        aria-label="Change project icon"
                        data-header-project-icon="true"
                        onClick={() => setIconPickerProject(activeState.project)}
                        className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md transition hover:bg-[var(--surface-hover)] active:scale-95"
                      >
                        <ProjectIcon
                          iconPath={activeState.project.icon_path}
                          title={activeState.project.title}
                          color={projProfile?.color}
                          size={18}
                        />
                      </button>
                    </Tooltip>
                    {activeThread ? (
                      <span className="max-w-[160px] shrink-0 truncate font-semibold tracking-[-0.01em] text-[var(--fg)] lg:max-w-[200px]">
                        {projectName(activeState.project.title)}
                      </span>
                    ) : (
                      titleMenu(projectName(activeState.project.title))
                    )}
                  </>
                )}

                {activeThread && (
                  <>
                    {!compact && <span aria-hidden className="shrink-0 text-[var(--fg-subtle)]/50">/</span>}
                    {leader && (
                      <Tooltip label={`Back to “${leaderName}”`} hint="The thread that leads this one" side="bottom">
                        <button
                          type="button"
                          data-open-leader={leader.id}
                          aria-label={`Back to “${leaderName}”`}
                          onClick={() => openById(leader.id)}
                          className="inline-flex max-w-[180px] shrink-0 items-center gap-1 rounded-md px-1 py-0.5 text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
                        >
                          <Compass className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
                          {!compact && <span className="truncate">{leaderName}</span>}
                        </button>
                      </Tooltip>
                    )}
                    {leader && <span aria-hidden className="shrink-0 text-[var(--fg-subtle)]/50">/</span>}
                    {isMasterView ? (
                      titleMenu("Master", <Compass className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />)
                    ) : editingHeaderTitle ? (
                      <input
                        ref={headerRenameRef}
                        data-header-rename-input="true"
                        aria-label="Rename active thread"
                        value={headerTitleDraft}
                        onChange={(e) => setHeaderTitleDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.preventDefault();
                            setEditingHeaderTitle(false);
                            void handleRenameThread(activeThread.id, headerTitleDraft);
                          } else if (e.key === "Escape") {
                            e.preventDefault();
                            setEditingHeaderTitle(false);
                          }
                        }}
                        onBlur={() => {
                          setEditingHeaderTitle(false);
                          void handleRenameThread(activeThread.id, headerTitleDraft);
                        }}
                        className="w-48 max-w-[260px] rounded-md border border-[var(--accent)]/60 bg-[var(--surface)] px-2 py-0.5 text-[13px] font-medium text-[var(--fg)] focus:outline-none"
                      />
                    ) : (
                      titleMenu(activeThread.title)
                    )}
                    {activeStreaming && turnRunning && <TurnStatus turn={activeStreaming} dotOnly={tightHeader} />}
                    {threadPulls[0] && (
                      <PullRequestChip
                        pull={threadPulls[0]}
                        small={tightHeader}
                        open={panelOpen && panelView === "pull_request"}
                        onOpen={() => (panelOpen && panelView === "pull_request" ? setPanelOpen(false) : showPullRequest(null))}
                      />
                    )}
                  </>
                )}

                {activeState.radar.git.is_git_repo && (
                  <span className="nb-h-hide-960 hidden min-w-0 max-w-[140px] items-center gap-1 pl-1 text-[11px] text-[var(--fg-subtle)] md:inline-flex">
                    <GitBranch className="h-2.5 w-2.5 shrink-0 opacity-70" />
                    <span className="truncate">{activeState.radar.git.branch}</span>
                  </span>
                )}

                {threadHost && threadHost.current !== "mac" && <ThreadHostChip {...threadHost} />}

                {(() => {
                  const remotePeerCount = (teamState?.presence ?? []).filter((p) => !p.is_local).length;
                  const remoteLeaseCount = (teamState?.leases ?? []).filter((l) => !l.is_local).length;
                  const collisionCount = (teamState?.active_collisions ?? []).length;
                  const unackedCount = teamState?.unacked_handoffs ?? 0;
                  const hasAlert = collisionCount > 0;
                  const hasActivity = remotePeerCount > 0 || remoteLeaseCount > 0 || unackedCount > 0;
                  // Whisper-quiet topbar: surface Team pill only when teammates or collisions are live (otherwise reachable via Side Panel)
                  if (!hasAlert && !hasActivity) return null;
                  return (
                    <Tooltip
                      label={
                        hasAlert
                          ? `A teammate is editing the same file${collisionCount > 1 ? "s" : ""} (${collisionCount})`
                          : `Team: ${remotePeerCount} online, ${remoteLeaseCount} file${remoteLeaseCount === 1 ? "" : "s"} in use`
                      }
                      hint="See what teammates are working on"
                      tone={hasAlert ? "warning" : "accent"}
                      side="bottom"
                    >
                      <button
                        type="button"
                        data-topbar-team-pill="true"
                        onClick={openTeamInspector}
                        className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full border px-2 py-0.5 tabular-nums text-[10px] transition active:scale-95 ${
                          hasAlert
                            ? "border-[var(--warning)]/50 bg-[var(--warning)]/15 text-[var(--warning)]"
                            : "hidden border-[var(--accent)]/35 bg-[var(--accent-soft)] text-[var(--accent)] md:inline-flex"
                        }`}
                      >
                        <Users className="h-2.5 w-2.5 shrink-0" />
                        <span className="nb-h-hide-780">
                          {hasAlert ? `${collisionCount} overlap` : `Team · ${remotePeerCount}`}
                        </span>
                        {hasAlert && <span className="hidden">{collisionCount}</span>}
                        {unackedCount > 0 && (
                          <span className="rounded-full bg-[var(--accent)] px-1 text-[10px] font-semibold text-[var(--accent-fg)]">
                            {unackedCount}
                          </span>
                        )}
                      </button>
                    </Tooltip>
                  );
                })()}
              </div>
              );
            })()}
          </div>

          {/* Only the side panel button lives here. The rest comes and goes with something that needs the owner or is under way. */}
          {activeState && (
            <div className="flex shrink-0 items-center gap-1">
              {/* An open sidebar shows this already. A phone has no room for all of them, and what needs the owner goes first. */}
              {!sidebarInline && !(compact && needsOwner) && (
                <LiveActivityPill
                  running={running}
                  dotOnly={tightHeader}
                  hasHintActive={hasAnyLiveWork}
                  onJumpToThread={(_pid, tid) => {
                    openById(tid);
                  }}
                  onJumpToLane={async (pid, lid) => {
                    try {
                      handleSelectLane((await api.laneTimeline(pid, lid)).lane);
                    } catch (e) {
                      notify(`Could not open the agent: ${errorText(e)}`, { tone: "danger" });
                    }
                  }}
                  onOpenBrowser={() => {
                    setPanelTab("browser");
                    setPanelOpen(true);
                  }}
                  onNotify={notify}
                />
              )}

              {pendingApprovals.length > 0 && (
                <button
                  onClick={() => {
                    const first = pendingApprovals[0];
                    if (first?.lane_id) {
                      const matched = activeState.lanes.find((l) => l.id === first.lane_id);
                      if (matched) {
                        handleSelectLane(matched);
                        return;
                      }
                    }
                    setPanelTab("workspace");
                    setWsSubTab("radar");
                    setPanelOpen(true);
                  }}
                  className="nb-tool-btn bg-[var(--warning)]/15 text-[var(--warning)]"
                  title="Review what waits for your approval"
                  aria-label={`${pendingApprovals.length} waiting for your approval`}
                >
                  <ShieldAlert className="h-3.5 w-3.5" />
                  {pendingApprovals.length}
                </button>
              )}

              {waitingPages.length > 0 && (
                <Tooltip label="A page needs you to sign in" hint={waitingPages[0].url} tone="accent" side="bottom">
                  <button
                    type="button"
                    data-topbar-sign-in-pill="true"
                    onClick={() => setActiveSignIn(waitingPages[0].session_id)}
                    className="nb-tool-btn max-w-[155px] bg-[var(--accent-soft)] text-[var(--accent)]"
                  >
                    <KeyRound className="h-3.5 w-3.5 shrink-0" />
                    <span className="nb-h-hide-960 truncate">
                      Sign in · {waitingPages[0].ask?.site || waitingPages[0].gate.domain}
                    </span>
                  </button>
                </Tooltip>
              )}

              {(sys?.pending_secret_prompts?.length ?? 0) > 0 && (
                <Tooltip
                  label={sys!.pending_secret_prompts!.length > 1 ? "Agents need keys from you" : "An agent needs a key from you"}
                  tone="accent"
                  side="bottom"
                >
                  <button
                    type="button"
                    data-topbar-secret-pill="true"
                    aria-label={`Enter ${sys!.pending_secret_prompts![0].label || sys!.pending_secret_prompts![0].service}`}
                    onClick={() => setActiveSecretPrompt(sys!.pending_secret_prompts![0])}
                    className="nb-tool-btn max-w-[165px] bg-[var(--warning)]/15 text-[var(--warning)]"
                  >
                    <Lock className="h-3.5 w-3.5 shrink-0" />
                    <span className="nb-h-hide-960 truncate">
                      Key · {sys!.pending_secret_prompts![0].label || sys!.pending_secret_prompts![0].service}
                    </span>
                    {sys!.pending_secret_prompts!.length > 1 && (
                      <span className="shrink-0 rounded-full bg-[var(--warning)]/20 px-1 tabular-nums text-[10px]">
                        {sys!.pending_secret_prompts!.length}
                      </span>
                    )}
                  </button>
                </Tooltip>
              )}

              <Tooltip label="Side panel" hint="Changes ⌘D, browser ⌘B, terminal ⌘J" side="bottom">
                <button
                  type="button"
                  data-topbar-sidepanel-btn="true"
                  onClick={() => {
                    window.dispatchEvent(new CustomEvent("nb-close-popovers"));
                    setPanelOpen((v) => !v);
                  }}
                  aria-label="Toggle side panel"
                  aria-pressed={panelOpen}
                  className="nb-tool-btn"
                >
                  <PanelRight className="h-4 w-4" />
                  {activeLanes.length > 0 && (
                    <span className="rounded-full bg-[var(--accent)] px-1.5 tabular-nums text-[10px] font-semibold text-[var(--accent-fg)]">
                      {activeLanes.length}
                    </span>
                  )}
                  {activeLanes.length === 0 && (sys?.active_browser_sessions ?? 0) > 0 && (
                    <span className="h-1.5 w-1.5 rounded-full bg-[var(--accent)]" aria-hidden="true" />
                  )}
                </button>
              </Tooltip>
            </div>
          )}
        </header>
        )}

        {/* Show compact workspace breadcrumb + Master Focus strip ONLY on Master view (saves 32px vertical height on every task chat!) */}
        {!PANE && activeState && isMasterView && (
          <PathBreadcrumb
            path={activeState.project.workspace_root}
            checkouts={tree.find((n) => n.project.id === activeState.project.id)?.checkouts}
            onOpenOrganizer={() => setShowOrganizer(true)}
            onNotify={notify}
            rightSlot={
              isMasterView ? (
                <Tooltip
                  label="Focus and board"
                  hint="What the master agent works on, and what it has learned"
                  tone="accent"
                  side="bottom"
                >
                  <button
                    type="button"
                    aria-expanded={boardExpanded}
                    onClick={() => setBoardExpanded((v) => !v)}
                    className={`inline-flex max-w-[300px] items-center max-sm:hidden gap-1.5 rounded-full px-2.5 py-0.5 text-[11px] font-medium transition active:scale-[0.98] ${
                      boardExpanded
                        ? "bg-[var(--accent-soft)] text-[var(--accent)] ring-1 ring-[var(--accent)]/35"
                        : "bg-[var(--accent-soft)]/55 text-[var(--fg-muted)] hover:bg-[var(--accent-soft)] hover:text-[var(--accent)]"
                    }`}
                  >
                    <Target className="h-3 w-3 shrink-0 text-[var(--accent)]" />
                    <span className="truncate">
                      {activeState.board?.focus?.trim() || "Focus"}
                    </span>
                    {queuedThoughts.length > 0 && (
                      <span className="shrink-0 rounded-full bg-[var(--warning)]/20 px-1.5 tabular-nums text-[10px] text-[var(--warning)]">
                        {queuedThoughts.length}
                      </span>
                    )}
                  </button>
                </Tooltip>
              ) : undefined
            }
          />
        )}

        {/* MASTER ORGANIZATION BOARD & LEARN LOOP STRIP */}
        {!PANE && activeState && isMasterView && boardExpanded && (
          <MasterBoardStrip
            key={activeState.project.id}
            projectId={activeState.project.id}
            board={activeState.board}
            queuedThoughts={queuedThoughts}
            epochNumber={activeState.active_epoch.epoch_number}
            policy={policy}
            sweeping={sweeping}
            onPolicyChange={(p) => void handlePolicyChange(p)}
            onSweep={() => void handleSweep()}
            onRollover={() => void handleRollover()}
            onDeleteThought={(id) => void handleDeleteThought(id)}
            onSendQueuedNow={() => void handleSendQueuedNow()}
            onDispatchTask={(task) => void handleDispatchSubagent(task)}
            onDispatchThread={(task) => void handleDispatchThread(task)}
            onChangeBoard={handleChangeBoard}
          />
        )}

        {splitShown.length === 0 && worktreeBar}
        {worktreeToDiscard && (
          <DiscardWorktreeDialog
            thread={worktreeToDiscard}
            status={worktreeStatusByThread[worktreeToDiscard.id] ?? null}
            onDiscard={() => discardWorktree(worktreeToDiscard)}
            onClose={() => setWorktreeToDiscard(null)}
          />
        )}

        {/* CENTER MASTER/THREAD CANVAS + STREAMLINED 3-TAB RIGHT SIDE PANEL */}
        <div className="flex min-h-0 flex-1 overflow-hidden">
          <SplitView
            panes={splitShown}
            titleFor={threadTitle}
            mainTitle={
              selectedThreadId ? threadTitle(selectedThreadId) : (activeState?.project.title ?? "Project")
            }
            onCloseMain={closeMainPane}
          >
            {splitShown.length > 0 && worktreeBar}
          <div className="nb-stage-cq relative flex min-h-0 min-w-0 flex-1 flex-col">
            <ErrorBoundary scope="panel" label="This view" resetKey={activeStageKey}>
            {activeState ? (() => {
              const isEmptyHeroStage = timeline.length === 0 && unsentHere.length === 0 && !activeStreaming;
              const unread = activeStreaming ? timeline.filter((item) => activeStreaming.unread.includes(item.id)) : NONE;
              const openQuestion = questionFor(activeThread);
              const renderComposer = (centeredMode: boolean) => (
                <ErrorBoundary scope="panel" label="The message box" resetKey={selectedThreadId}>
                <ComposerDock
                  threadKey={activeThread?.id ?? `proj:${activeState.project.id}`}
                  projectId={activeState.project.id}
                  projectTitle={activeState.project.id === NO_PROJECT ? "" : projectName(activeState.project.title)}
                  workspaceRoot={activeThread?.worktree_path || activeState.project.workspace_root}
                  isMasterView={isMasterView}
                  streaming={turnRunning}
                  timeline={timeline}
                  needsInput={Boolean(
                    !turnRunning &&
                      activeThreadTreeNode?.live_status === "input" &&
                      !openQuestion &&
                      closedQuestion !== `reply:${lastReply()?.id}`,
                  )}
                  queuedThoughts={queuedThoughts}
                  providers={sys?.providers ?? NONE}
                  modelsByProvider={modelsByProvider}
                  sys={sys}
                  providerId={providerId}
                  model={model}
                  effort={effort}
                  speed={speed}
                  mode={mode}
                  agentMode={agentMode}
                  planReady={planReady}
                  policy={policy}
                  projectSandboxMode={projectSandboxMode}
                  threadSandboxOverride={threadSandboxOverride}
                  sandboxStatus={sys?.sandbox ?? null}
                  sandboxPorts={routeProject?.sandbox_ports}
                  contextStats={contextStats}
                  diffStats={diffStats}
                  showJumpBottom={scroll.away}
                  floating={!centeredMode}
                  centered={centeredMode}
                  suggestion={suggestion}
                  contextWindowOverride={activeThread?.context_window_override ?? null}
                  question={centeredMode ? null : openQuestion}
                  btwItems={(activeThread && btwByThread[activeThread.id]) || NONE}
                  canToggleWorktree={Boolean(
                    activeThread &&
                      activeThread.kind !== "master" &&
                      timeline.length === 0 &&
                      activeState.project.id !== NO_PROJECT &&
                      activeState.radar.git.is_git_repo,
                  )}
                  environment={activeEnvironment}
                  canRent={Boolean(sys?.boat_configured)}
                  compacting={between !== null || (!!activeThread && compactingThreads.has(activeThread.id))}
                  compactPending={Boolean(threadState?.compact_pending)}
                  between={between !== null}
                  threadUsage={threadState?.usage}
                  above={goalLine}
                  worksIn={activeThread?.runs_on || undefined}
                  {...composerOn}
                />
                </ErrorBoundary>
              );

              return (
              <WorkspaceRoot.Provider value={activeThread?.worktree_path || activeState.project.workspace_root}>
              <AnswerDraft.Provider value={composerKey() ?? null}>
                {findOpen && (
                  <ThreadFindBar
                    items={isQuiet ? readTimeline : timeline}
                    scroller={scroll.element}
                    hasOlder={threadState !== null && hasOlderMessages(threadState)}
                    loadOlder={loadOlder}
                    onFind={(itemId, words) => {
                      setFindItemId(itemId);
                      setFindWords(words);
                      if (itemId) jumpToTimelineItem(itemId);
                    }}
                    onShow={scroll.show}
                    onClose={() => setFindOpen(false)}
                  />
                )}
                {activeThread && (led.length > 0 || leads(activeThread)) && !isEmptyHeroStage && (
                  <LedPanel key={selectedThreadId} leader={activeThread} led={led} lanes={activeThreadTreeNode?.lanes ?? NONE} catalog={ledCatalog} feed={leads(activeThread) ? feed : undefined} {...ledOn} />
                )}
                <TimelineMinimap
                  items={isQuiet ? readTimeline : timeline}
                  activeItemId={findItemId}
                  viewportItemId={viewportItemId}
                  streaming={turnRunning}
                  onJumpTo={jumpToTimelineItem}
                />

                {/* Subtle top scroll fade mask so scrolled text dissolves gracefully under header */}
                {!isEmptyHeroStage && (
                  <div
                    aria-hidden="true"
                    className="nb-timeline-top-fade pointer-events-none absolute inset-x-0 top-0 z-10 h-4"
                  />
                )}

                {/* EDGE-TO-EDGE FULL-WIDTH TIMELINE STREAM (zero wasted horizontal margins, clears TimelineMinimap via nb-stage-has-minimap!) */}
                <div
                  ref={scroll.attach}
                  data-timeline-scroll="true"
                  role="region"
                  aria-label="Conversation"
                  tabIndex={0}
                  style={{ scrollbarGutter: "stable", overflowAnchor: "none", paddingBottom: isEmptyHeroStage ? undefined : "calc(var(--dock-height, 220px) - 24px)" }}
                  onScroll={scroll.onScroll}
                  onClickCapture={scroll.onClickCapture}
                  className={`flex-1 overflow-y-auto px-3.5 pt-5 sm:px-5 ${
                    isEmptyHeroStage
                      ? "flex flex-col justify-center pb-8"
                      : // Room for the panel of a leader, which is wider than what index.css leaves free.
                        "nb-stage-has-minimap [.nb-stage-cq:has([data-led-panel=beside])_&]:pr-[388px]!"
                  }`}
                >
                  <div data-timeline-width="edge-to-edge" className="w-full space-y-5">
                    {timeline.length === 0 && !activeStreaming && (
                      <ProjectHomeStage
                        projectTitle={projectName(activeState.project.title)}
                        workspaceRoot={activeState.project.id === NO_PROJECT ? undefined : activeState.project.workspace_root}
                        threadTitle={activeThread?.title}
                        isMasterView={isMasterView}
                        masterEnabled={activeState.project.master_enabled}
                        branch={activeState.radar.git.is_git_repo ? activeState.radar.git.branch : undefined}
                        dirtyCount={diffStats?.filesChanged ?? 0}
                        composerSlot={isEmptyHeroStage ? renderComposer(true) : undefined}
                        onEnableMaster={() => void handleToggleMaster(activeState.project.id, true)}
                        onSweep={() => void handleSweep()}
                        onOpenDiff={() => {
                          setPanelTab("workspace");
                          setWsSubTab("diff");
                          setPanelOpen(true);
                        }}
                        onOpenConnectors={() => openSettingsTab("connectors")}
                      />
                    )}

                    {(() => {
                      const hiddenInMemory = Math.max(0, readTimeline.length - visibleTimelineCount);
                      const hasMoreRemote = threadState !== null && hasOlderMessages(threadState);
                      const rows = rowsOf(hiddenInMemory > 0 ? readTimeline.slice(hiddenInMemory) : readTimeline, findOpen ? findItemId : null);
                      return (
                        <>
                          {(hiddenInMemory > 0 || hasMoreRemote) && (
                            <div className="flex justify-center pb-1">
                              <button
                                type="button"
                                data-load-earlier="true"
                                disabled={loadingOlderMessages}
                                onClick={() => void handleLoadEarlier()}
                                className="nb-glass-chip inline-flex items-center gap-1.5 rounded-full px-3.5 py-1 text-[11px] font-medium text-[var(--fg-muted)] transition hover:text-[var(--fg)]"
                              >
                                {loadingOlderMessages ? "Loading earlier messages…" : "Show earlier messages"}
                              </button>
                            </div>
                          )}
                          {rows.map(({ item, thoughts, goesOn }, i) => {
                            const isActiveMatch = findOpen && item.id === findItemId;
                            return (
                              <div
                                key={item.id}
                                data-timeline-item-id={item.id}
                                className={isActiveMatch ? "nb-find-active" : undefined}
                              >
                                <ErrorBoundary scope="row" label="This message" resetKey={item.content}>
                                {feed === "compact" && isTold(item) && (
                                  <div data-told-by={item.thread_id ?? ""} className="mb-1 text-[11px] font-medium text-[var(--fg-subtle)]">{chatName} › you</div>
                                )}
                                {feed === "compact" && isNews(item) ? <FlowLines content={item.content} leader={chatName} led={led} onOpen={openById} /> : <TimelineRow
                                  item={item}
                                  lazy={i < rows.length - 80}
                                  latest={i === rows.length - 1}
                                  recent={i >= rows.length - 2}
                                  isActiveFindMatch={isActiveMatch}
                                  find={isActiveMatch ? findWords : undefined}
                                  quiet={isQuiet}
                                  thoughts={thoughts}
                                  lane={taskAnswered.get(item.id)}
                                  onAnswerAgent={item.role === "receipt" ? rowOn.onAnswerAgent : undefined}
                                  goesOn={goesOn}
                                  onInspectLane={rowOn.onInspectLane}
                                  onReusePrompt={rowOn.onReusePrompt}
                                  onForkHere={rowOn.onForkHere}
                                  onEditHere={item.role === "user" ? rowOn.onEditHere : undefined}
                                  onRegenerate={item.role === "assistant" ? rowOn.onRegenerate : undefined}
                                  onOtherModel={item.role === "assistant" ? rowOn.onOtherModel : undefined}
                                  onFixTurn={rowOn.onFixTurn}
                                  waiting={i === rows.length - 1 ? waiting : undefined}
                                  onNotify={rowOn.onNotify}
                                />}
                                </ErrorBoundary>
                              </div>
                            );
                          })}
                        </>
                      );
                    })()}

                    {between && <BetweenReplies what={between} />}

                    {activeThread && threadState?.arena_id && !activeArenaId && (
                      <div className="flex items-center justify-between gap-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)]/80 px-3.5 py-2 text-xs">
                        <span className="text-[var(--fg-muted)]">Several models worked on this job.</span>
                        <button
                          type="button"
                          data-open-arena="true"
                          onClick={() => setActiveArenaId(threadState.arena_id ?? null)}
                          className="rounded-lg bg-[var(--accent)] px-3 py-1 font-medium text-[var(--accent-fg)] transition hover:brightness-110"
                        >
                          Compare results
                        </button>
                      </div>
                    )}

                    {activeThread && plan && (
                      <PlanCard
                        key={plan.id}
                        plan={plan}
                        busy={planBusy || turnRunning}
                        onUpdate={handleUpdatePlan}
                        onApprove={handleApprovePlan}
                        onRevise={handleRevisePlan}
                        onStepStatusChange={handlePlanStepStatus}
                      />
                    )}

                    {activeStreaming && (
                      <WorkActivityRail turn={activeStreaming} quiet={isQuiet} />
                    )}

                    {activeLanes.length > 0 && (
                      <div data-inline-agents="true" className="-mx-2 pt-1">
                        {activeLanes.map((lane) => (
                          <CrewAtWork
                            key={lane.id}
                            lane={lane}
                            approvals={pendingApprovals.filter((a) => a.lane_id === lane.id)}
                            onOpen={handleSelectLane}
                            onDecide={(id, approved) => void handleDecideApproval(id, approved)}
                            onNotify={(message) => notify(message, { tone: "danger" })}
                          />
                        ))}
                      </div>
                    )}

                    {/* INLINE THREAD-SCOPED APPROVAL CARDS — Never hide blocked commands in Radar! */}
                    {(() => {
                      const threadApprovals = pendingApprovals.filter(
                        (a) =>
                          a.project_id === activeState.project.id &&
                          !a.lane_id &&
                          (!a.thread_id || a.thread_id === activeThread?.id),
                      );
                      if (threadApprovals.length === 0) return null;
                      return (
                        <div data-inline-approvals="true" className="space-y-2 pt-1">
                          {threadApprovals.map((a) => (
                            <div
                              key={a.id}
                              data-inline-approval-card={a.id}
                              className="nb-glass-card rounded-[16px] border border-[var(--warning)]/40 bg-[color-mix(in_srgb,var(--warning)_8%,var(--surface))] px-4 py-3 text-xs"
                            >
                              <div className="flex items-start gap-2.5">
                                <span className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-[10px] bg-[var(--warning)]/15 text-[var(--warning)]">
                                  <ShieldAlert className="h-3.5 w-3.5" />
                                </span>
                                <div className="min-w-0 flex-1">
                                  <div className="font-semibold text-[var(--warning)]">Approval needed</div>
                                  <div className="mt-1 break-words tabular-nums text-[11px] text-[var(--fg)]">
                                    <ApprovalReason text={a.reason} />
                                  </div>
                                  <div className="mt-2.5 flex items-center gap-2">
                                    <button
                                      type="button"
                                      data-approve-resume={a.id}
                                      onClick={() => void handleDecideApproval(a.id, true)}
                                      className="rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[11.5px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110 active:scale-95"
                                    >
                                      Approve and continue
                                    </button>
                                    <button
                                      type="button"
                                      data-deny-approval={a.id}
                                      onClick={() => void handleDecideApproval(a.id, false)}
                                      className="rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[11.5px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-95"
                                    >
                                      Deny
                                    </button>
                                  </div>
                                </div>
                              </div>
                            </div>
                          ))}
                        </div>
                      );
                    })()}

                    {unread.map((item) => (
                      <TimelineRow key={item.id} item={item} unread onTakeBack={rowOn.onTakeBack} />
                    ))}
                    {!turnRunning && (
                      <BackgroundWork tasks={threadState?.background ?? NONE} onStop={() => void handleStopBackground(activeThread!.id)} />
                    )}
                    <QueuedMessages
                      queued={queuedThoughts}
                      streaming={turnRunning}
                      stopped={Boolean(activeThread?.stopped_by_person)}
                      onSendNow={() => void handleSendQueuedNow()}
                      onEdit={(message) => void handleEditQueued(message)}
                      onRemove={(message) => void handleDeleteThought(message.id)}
                      onRunInSubagent={(message) => void handleDispatchQueuedThought(message)}
                    />
                    <UnsentMessages
                      messages={unsentHere}
                      onTry={offline ? undefined : () => outboxRef.current?.now(unsentHere[0].threadId)}
                      onEdit={(message) => void handleEditUnsent(message)}
                      onRemove={takeOutUnsent}
                    />
                  </div>
                </div>

                {/* ALWAYS-LIVE ISOLATED COMPOSER DOCK (centered on empty hero stage; edge-to-edge on active chats!) */}
                {!isEmptyHeroStage && (
                  <div ref={scroll.attachDock} className="contents">
                    {renderComposer(false)}
                  </div>
                )}
              </AnswerDraft.Provider>
              </WorkspaceRoot.Provider>
              );
            })() : loadError || selectedThreadId || selectedProjectId || !workspaceLoaded ? (
              <div
                data-stage-empty="true"
                className="flex flex-1 flex-col items-center justify-center gap-3 px-6 text-center text-[13px] text-[var(--fg-muted)]"
              >
                {loadError ? (
                  <>
                    <span className="max-w-[44ch]">
                      Could not open {openingName || "this"}. {loadError}
                    </span>
                    <button
                      type="button"
                      onClick={loadAgain}
                      className="rounded-lg bg-[var(--accent)] px-3.5 py-2 text-xs font-semibold text-[var(--accent-fg)] transition hover:brightness-110"
                    >
                      Try again
                    </button>
                  </>
                ) : (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin text-[var(--accent)]" />
                    <span>{openingName ? `Opening ${openingName}…` : "Loading…"}</span>
                  </>
                )}
              </div>
            ) : (
              <NoProjectStage first={tree.length === 0} onAddProject={setAddProject} onSearch={() => setShowCmdK(true)} onSetUp={() => setShowOnboarding(true)} onAsk={() => void handleNewThread(NO_PROJECT)} />
            )}
            </ErrorBoundary>
          </div>
          </SplitView>

          {/* APPLE-MINIMAL RIGHT SIDE PANEL: LIVE (Browser + Computer Use) | SUBAGENTS | WORKSPACE (Terminal moved to ⌘J) */}
          {panelShown && activeState && (
            <>
              {panelBeside ? (
                <ResizeHandle
                  label="Resize side panel"
                  value={panelWidth}
                  min={PANEL_MIN}
                  max={panelMax}
                  columnAfter
                  onChange={setPanelWidth}
                  onReset={() => setPanelWidth()}
                  onClose={() => setPanelOpen(false)}
                />
              ) : (
                <div className="nb-scrim" data-drawer-scrim="panel" onClick={() => setPanelOpen(false)} />
              )}
              <aside
                ref={panelDrawerRef}
                style={{ width: panelWidth }}
                {...(panelBeside
                  ? {}
                  : { role: "dialog", "aria-modal": true, "aria-label": "Side panel", tabIndex: -1 })}
                data-drawer={panelBeside ? undefined : "panel"}
                className={`flex min-h-0 shrink-0 flex-col overflow-hidden bg-[var(--sidebar)] ${
                  panelBeside ? "" : "nb-drawer nb-drawer-right border-l border-[var(--border)]"
                }`}
              >
                <ErrorBoundary scope="panel" label="This panel" resetKey={panelView} onDismiss={() => setPanelOpen(false)}>
                <SidePanelHeader
                  view={panelView}
                  liveSessions={sys?.active_browser_sessions ?? 0}
                  counts={{
                    team:
                      (teamState?.active_collisions?.length ?? 0) ||
                      (teamState?.unacked_handoffs ?? 0) ||
                      (teamState?.presence ?? []).filter((p) => !p.is_local).length,
                    insights: openFindings.length + pendingApprovals.length,
                  }}
                  hasSystem={Boolean(
                    sys && (sys.router_configured || sys.boat_configured || sys.training.upload_enabled || (sys.computer_targets?.length ?? 0) > 1),
                  )}
                  hasPullRequest={threadPulls.length > 0 || shownPull !== null}
                  onSelect={showPanelView}
                  onClose={() => setPanelOpen(false)}
                />

                {/* The terminal stays mounted so its shells survive switching views. */}
                {(terminalMounted || panelTab === "terminal") && (
                  <div
                    className={
                      panelTab === "terminal"
                        ? "flex min-h-0 flex-1 flex-col overflow-hidden"
                        : "hidden"
                    }
                  >
                    <ErrorBoundary scope="panel" label="Terminal" resetKey={activeState.project.id}>
                    <Suspense
                      fallback={
                        <div data-nb-loading="true" className="flex flex-1 items-center justify-center text-xs text-[var(--fg-subtle)]">
                          Starting the terminal…
                        </div>
                      }
                    >
                      <TerminalPane
                        projectId={activeState.project.id}
                        threadId={activeThread?.id}
                        workspaceRoot={
                          activeThread?.worktree_path || activeState.project.workspace_root
                        }
                        commands={terminalCommands}
                      />
                    </Suspense>
                    </ErrorBoundary>
                  </div>
                )}

                {panelTab === "agents" && (
                  <div data-agents-panel="true" role="region" aria-label="Agents" tabIndex={-1} className="flex min-h-0 flex-1 flex-col focus:outline-none">
                    <ErrorBoundary scope="panel" label="Agents" resetKey={selectedLaneId}>
                      {activeLaneData ? (
                        <SubagentPanel
                          key={activeLaneData.lane.id}
                          data={activeLaneData}
                          approvals={laneApprovals}
                          onSelectLane={handleSelectLane}
                          onRefresh={async () => {
                            await Promise.all([refreshLane(activeState.project.id, activeLaneData.lane.id), refreshNow()]);
                          }}
                          onNotify={notify}
                          onClose={() => setSelectedLaneId(null)}
                        />
                      ) : (
                        <SubagentList lanes={[...activeLanes, ...finishedLanes]} onOpen={handleSelectLane} onStart={() => setShowCrew(true)} />
                      )}
                    </ErrorBoundary>
                  </div>
                )}

                {panelTab === "browser" && (
                  <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
                    <ErrorBoundary
                      scope="panel"
                      label="Browser"
                      resetKey={activeState.project.id}
                    >
                    <Suspense
                      fallback={
                        <div data-nb-loading="true" className="flex flex-1 items-center justify-center text-xs text-[var(--fg-subtle)]">
                          Loading…
                        </div>
                      }
                    >
                      <ControlPane
                        projectId={activeState.project.id}
                        parentThreadId={activeThread?.id ?? null}
                        waiting={waitingPages}
                        openUrl={browserInitialUrl}
                        onUrlOpened={() => setBrowserInitialUrl(null)}
                        showSession={browserSession}
                        onSessionShown={() => setBrowserSession(null)}
                        task={browserTask}
                        onTaskStarted={() => setBrowserTask(null)}
                        draft={composerKey() ?? ""}
                        onAdded={() => {
                          if (!panelBeside) setPanelOpen(false);
                        }}
                        root={filePlace?.root ?? ""}
                        onAgentSpawned={() => void refreshNow()}
                        onOpenSignIn={setActiveSignIn}
                        onNotify={notify}
                      />
                    </Suspense>
                    </ErrorBoundary>
                  </div>
                )}

                {panelTab === "workspace" && wsSubTab === "files" && filePlace && (
                  <div className="min-h-0 flex-1">
                    <ErrorBoundary scope="panel" label="Files" resetKey={activeState.project.id}>
                      <Suspense fallback={PANEL_LOADING}>
                        <FilesPanel {...filePlace} draft={composerKey() ?? ""} onNotify={notify} />
                      </Suspense>
                    </ErrorBoundary>
                  </div>
                )}

                {panelTab === "workspace" && wsSubTab === "diff" && filePlace && (
                  <div className="min-h-0 flex-1">
                    <ErrorBoundary scope="panel" label="Changes" resetKey={`${activeState.project.id}:${activeThread?.id ?? ""}`}>
                      <Suspense fallback={PANEL_LOADING}>
                        <OpenLine.Provider value={openLine}>
                          <DiffInspector
                            projectId={activeState.project.id}
                            threadId={activeThread?.id ?? null}
                            workspaceRoot={filePlace.root}
                            branchFallback={
                              activeThread?.branch || (activeState.radar.git.is_git_repo ? activeState.radar.git.branch : undefined)
                            }
                            draft={composerKey() ?? ""}
                            onGitMutated={() => void refreshNow()}
                          />
                        </OpenLine.Provider>
                      </Suspense>
                    </ErrorBoundary>
                  </div>
                )}

                {panelTab === "workspace" && wsSubTab !== "files" && wsSubTab !== "diff" && (
                  <div className="flex-1 space-y-3 overflow-y-auto p-3 text-xs">
                    {panelTab === "workspace" && (
                      <>
                        {wsSubTab === "team" && (
                          <ErrorBoundary scope="panel" label="Team" resetKey={activeState.project.id}>
                          <Suspense
                            fallback={
                              <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-4 text-[11px] text-[var(--fg-muted)]">
                                Loading team…
                              </div>
                            }
                          >
                            <TeamPanel
                              projectId={activeState.project.id}
                              teamState={teamState}
                              onRefresh={() => refreshTeamState(activeState.project.id)}
                              onPullIntoComposer={(text) => insertIntoComposer(text)}
                              onOpenTeamSettings={() => openSettingsTab("tailscale")}
                              onNotify={notify}
                            />
                          </Suspense>
                          </ErrorBoundary>
                        )}

                        {wsSubTab === "harness" && (
                          <ErrorBoundary scope="panel" label="System" resetKey={activeState.project.id}>
                          <Suspense fallback={null}>
                            <HarnessPanel
                              projectId={activeState.project.id}
                              sys={sys}
                              onOpenConnectors={() => openSettingsTab("connectors")}
                              onOpenImporter={() => openSettingsTab("import")}
                              onNotify={notify}
                            />
                            {sys && (sys.boat_configured || sys.training.upload_enabled) && (
                            <details className="group overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)]/75">
                              <summary className="flex cursor-pointer list-none items-center justify-between px-3.5 py-2.5 text-[12px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)]/50">
                                <span className="inline-flex items-center gap-2">
                                  <Database className="h-3.5 w-3.5 text-[var(--fg-muted)]" />
                                  {sys.training.upload_enabled ? "Cloud machines and training data" : "Cloud machines"}
                                </span>
                                <span className="tabular-nums text-[10.5px] font-normal text-[var(--fg-subtle)]">
                                  {sys.training.upload_enabled ? `${sys.training.synced_records}/${sys.training.total_records}` : ""}
                                </span>
                              </summary>
                              <div className="space-y-3 border-t border-[var(--border)]/50 p-3">
                                {sys.boat_configured && <BoatPanel onNotify={notify} />}
                                {sys.training.upload_enabled && (
                                  <div className="flex items-center justify-between gap-2 rounded-xl bg-[var(--bg)]/45 px-3 py-2">
                                    <span className="text-[11px] text-[var(--fg-muted)]">
                                      Training data · {sys.training.synced_records} of {sys.training.total_records} turns copied to Drive
                                    </span>
                                    <button
                                      type="button"
                                      onClick={() => void handleSyncDrive()}
                                      disabled={syncingDrive}
                                      className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-[var(--accent)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent-fg)] hover:opacity-90 disabled:opacity-40"
                                    >
                                      <CloudUpload className="h-3 w-3" />
                                      {syncingDrive ? "Copying…" : "Copy now"}
                                    </button>
                                  </div>
                                )}
                              </div>
                            </details>
                            )}
                          </Suspense>
                          </ErrorBoundary>
                        )}

                        {wsSubTab === "pull" && (
                          <ErrorBoundary scope="panel" label="Pull request" resetKey={`${activeThread?.id ?? ""}:${shownPull ?? ""}`}>
                          <Suspense fallback={PANEL_LOADING}>
                            <PullRequestPanel
                              url={shownPull}
                              pulls={threadPulls}
                              projectId={activeState.project.id}
                              threadId={activeThread?.id ?? null}
                              working={turnRunning}
                              onShow={(url) => showPullRequest(url)}
                              onFind={() => openPullRequest({ projectId: activeState.project.id })}
                              onOpenThread={openThread}
                              onSendToChat={(text) => insertIntoComposer(text)}
                            />
                          </Suspense>
                          </ErrorBoundary>
                        )}

                        {(wsSubTab === "radar" || wsSubTab === "context") && (
                        <div className="space-y-2.5">
                          {pendingApprovals.length > 0 && (
                            <div className="space-y-2 rounded-xl border border-[var(--warning)]/35 bg-[var(--warning)]/10 p-3">
                              <div className="font-medium text-[var(--warning)]">
                                Waiting for your approval
                              </div>
                              {pendingApprovals.map((a) => (
                                <div
                                  key={a.id}
                                  className="rounded-lg bg-[var(--surface)] p-2 tabular-nums text-[11px]"
                                >
                                  <div className="text-[var(--fg)]"><ApprovalReason text={a.reason} /></div>
                                  <div className="mt-2 flex gap-1.5 font-sans">
                                    <button
                                      onClick={() => void handleDecideApproval(a.id, true)}
                                      className="rounded-md bg-[var(--accent)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent-fg)]"
                                    >
                                      Approve and continue
                                    </button>
                                    <button
                                      onClick={() => void handleDecideApproval(a.id, false)}
                                      className="rounded-md border border-[var(--border-strong)] px-2.5 py-1 text-[11px] text-[var(--fg-muted)]"
                                    >
                                      Deny
                                    </button>
                                  </div>
                                </div>
                              ))}
                            </div>
                          )}

                          {openFindings.length === 0 ? (
                            <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-4 text-center text-[var(--fg-subtle)]">
                              No open findings.
                            </div>
                          ) : (
                            openFindings.map((f) => (
                              <div
                                key={f.id}
                                className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3"
                              >
                                <div className="flex items-center justify-between">
                                  <span className="tabular-nums text-[10px] text-[var(--fg-subtle)] capitalize">
                                    {f.source}
                                  </span>
                                  <button
                                    type="button"
                                    aria-label={`Dismiss ${f.title}`}
                                    title="Dismiss"
                                    onClick={() => void handleDismissFinding(f.id)}
                                    className="text-[var(--fg-subtle)] hover:text-[var(--fg)]"
                                  >
                                    <X className="h-3.5 w-3.5" />
                                  </button>
                                </div>
                                <div className="mt-1 font-medium text-[var(--fg)]">{f.title}</div>
                                <div className="mt-1 line-clamp-3 tabular-nums text-[11px] text-[var(--fg-muted)]">
                                  {f.detail}
                                </div>
                                <div className="mt-2.5 flex items-center justify-between">
                                  <span className="tabular-nums text-[10px] text-[var(--fg-subtle)]">
                                    {ROLES[f.suggested_role]}
                                  </span>
                                  <button
                                    onClick={() => void handleDispatchFinding(f)}
                                    className="inline-flex items-center gap-1 rounded-md border border-[var(--border-strong)] bg-[var(--surface-elevated)] px-2 py-1 text-[11px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)]"
                                  >
                                    <Play className="h-2.5 w-2.5" /> Give it to an agent
                                  </button>
                                </div>
                              </div>
                            ))
                          )}
                        </div>
                      )}

                      {(wsSubTab === "context" || wsSubTab === "radar") && (
                        <div className="space-y-3">
                          <ErrorBoundary scope="panel" label="Memory and rules" resetKey={activeState.project.id}>
                            <Suspense fallback={PANEL_LOADING}>
                              <MemoryRulesPanel projectId={activeState.project.id} lastReply={readTurnMeta(lastReply()?.metadata_json ?? "").guidance} onNotify={notify} />
                            </Suspense>
                          </ErrorBoundary>
                          {sys?.obsidian_vault && (
                          <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
                            <div className="mb-1.5 flex items-center justify-between">
                              <span className="font-medium text-[var(--fg)]">Obsidian card</span>
                              <span className="tabular-nums text-[10px] text-[var(--fg-subtle)]">
                                {cardText.length}/1800
                              </span>
                            </div>
                            <textarea
                              rows={6}
                              value={cardText}
                              onChange={(e) => setCardDraft(e.target.value)}
                              className="w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] p-2 font-mono text-[11px] text-[var(--fg)] focus:border-[var(--accent)]"
                            />
                            <div className="mt-2 flex justify-end">
                              <button
                                onClick={() => void handleSaveCard()}
                                disabled={savingCard || cardDraft === null || cardDraft.length > 1800}
                                className="rounded-md bg-[var(--accent)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent-fg)] disabled:opacity-40"
                              >
                                Save
                              </button>
                            </div>
                          </div>
                          )}

                          <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
                            <div className="mb-1.5 font-medium text-[var(--fg)]">Search notes</div>
                            <div className="flex gap-1.5">
                              <input
                                value={recallQ}
                                onChange={(e) => setRecallQ(e.target.value)}
                                onKeyDown={async (e) => {
                                  if (e.key === "Enter" && recallQ.trim() && !recallLoading) {
                                    setRecallLoading(true);
                                    setRecallError(null);
                                    try {
                                      setRecallOut(await api.recall(activeState.project.id, recallQ.trim()));
                                    } catch (err) {
                                      setRecallError(errorText(err));
                                    } finally {
                                      setRecallLoading(false);
                                    }
                                  }
                                }}
                                placeholder="Search your notes and chats"
                                className="flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1 text-xs text-[var(--fg)] focus:border-[var(--accent)]"
                              />
                              <button
                                disabled={recallLoading}
                                onClick={async () => {
                                  if (recallQ.trim() && !recallLoading) {
                                    setRecallLoading(true);
                                    setRecallError(null);
                                    try {
                                      setRecallOut(await api.recall(activeState.project.id, recallQ.trim()));
                                    } catch (err) {
                                      setRecallError(errorText(err));
                                    } finally {
                                      setRecallLoading(false);
                                    }
                                  }
                                }}
                                className="rounded-lg border border-[var(--border-strong)] px-2.5 py-1 text-xs text-[var(--fg-muted)] hover:text-[var(--fg)] disabled:opacity-45"
                              >
                                {recallLoading ? "Searching…" : "Search"}
                              </button>
                            </div>
                            {recallError && (
                              <div className="mt-2 rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-2 py-1 text-[10.5px] text-[var(--danger)]">
                                {recallError}
                              </div>
                            )}
                            {recallOut && (
                              <div className="mt-2 space-y-1.5 tabular-nums text-[10.5px]">
                                <div className="text-[var(--fg-subtle)]">{recallOut.backend}</div>
                                {recallOut.hits.map((h, i) => (
                                  <div key={i} className="rounded-lg bg-[var(--surface-elevated)] p-2">
                                    <div className="flex items-center justify-between gap-1.5">
                                      <button
                                        type="button"
                                        onClick={() => {
                                          if (h.path_or_id.includes("/") || h.path_or_id.endsWith(".md")) {
                                            window.dispatchEvent(
                                              new CustomEvent("nb-open-file", { detail: { path: h.path_or_id } }),
                                            );
                                          }
                                        }}
                                        className="min-w-0 flex-1 truncate text-left text-[var(--fg)] hover:text-[var(--accent)] hover:underline"
                                        title={`Inspect ${h.path_or_id}`}
                                      >
                                        {h.path_or_id}
                                      </button>
                                      <button
                                        type="button"
                                        title="Add to your message"
                                        onClick={() => {
                                          window.dispatchEvent(
                                            new CustomEvent("nb-composer-insert", {
                                              detail: {
                                                text: `Context from \`${h.path_or_id}\`:\n> ${h.snippet}`,
                                                append: true,
                                              },
                                            }),
                                          );
                                          notify("Added to your message");
                                        }}
                                        className="shrink-0 rounded p-0.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--accent)]"
                                      >
                                        <Send className="h-2.5 w-2.5" />
                                      </button>
                                    </div>
                                    <div className="mt-0.5 text-[var(--fg-muted)]">{h.snippet}</div>
                                  </div>
                                ))}
                              </div>
                            )}
                          </div>

                          {sys?.repowise_available && (
                          <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
                            <div className="mb-1.5 flex items-center justify-between">
                              <span className="font-medium text-[var(--fg)]">Search code</span>
                              <div className="flex items-center gap-1.5">
                                <span className="tabular-nums text-[10px] text-[var(--fg-subtle)]">
                                  {activeState.radar.repowise.indexed ? "Indexed" : "Not indexed yet"}
                                </span>
                                <button
                                  type="button"
                                  disabled={repowiseReindexing}
                                  onClick={async () => {
                                    setRepowiseReindexing(true);
                                    try {
                                      await api.repowiseReindex(activeState.project.id);
                                      notify("Project code read again", { tone: "success" });
                                      await refreshShown();
                                    } catch (err) {
                                      notify(`Could not read the project code: ${errorText(err)}`, { tone: "danger" });
                                    } finally {
                                      setRepowiseReindexing(false);
                                    }
                                  }}
                                  title="Read this project's code again"
                                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border)] px-1.5 py-0.5 tabular-nums text-[10px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40"
                                >
                                  <RefreshCw className={`h-2.5 w-2.5 ${repowiseReindexing ? "animate-spin" : ""}`} />
                                  {activeState.radar.repowise.indexed ? "Refresh" : "Index"}
                                </button>
                              </div>
                            </div>
                            <div className="flex gap-1.5">
                              <input
                                value={rwQ}
                                onChange={(e) => setRwQ(e.target.value)}
                                onKeyDown={async (e) => {
                                  if (e.key === "Enter" && rwQ.trim() && !rwLoading) {
                                    setRwLoading(true);
                                    setRwError(null);
                                    try {
                                      const r = await api.repowise(activeState.project.id, rwQ.trim());
                                      setRwOut(r.output);
                                    } catch (err) {
                                      setRwError(errorText(err));
                                    } finally {
                                      setRwLoading(false);
                                    }
                                  }
                                }}
                                placeholder="Function, file or idea"
                                className="flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1 text-xs text-[var(--fg)] focus:border-[var(--accent)]"
                              />
                              <button
                                disabled={rwLoading}
                                onClick={async () => {
                                  if (rwQ.trim() && !rwLoading) {
                                    setRwLoading(true);
                                    setRwError(null);
                                    try {
                                      const r = await api.repowise(activeState.project.id, rwQ.trim());
                                      setRwOut(r.output);
                                    } catch (err) {
                                      setRwError(errorText(err));
                                    } finally {
                                      setRwLoading(false);
                                    }
                                  }
                                }}
                                className="rounded-lg border border-[var(--border-strong)] px-2.5 py-1 text-xs text-[var(--fg-muted)] hover:text-[var(--fg)] disabled:opacity-45"
                              >
                                {rwLoading ? "Searching…" : "Search"}
                              </button>
                            </div>
                            {rwError && (
                              <div className="mt-2 rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-2 py-1 text-[10.5px] text-[var(--danger)]">
                                {rwError}
                              </div>
                            )}
                            {(rwOut ?? (activeState.radar.repowise.indexed && activeState.radar.repowise.health_summary)) && (
                              <pre className="mt-2 max-h-36 overflow-y-auto whitespace-pre-wrap rounded-lg bg-[var(--code-bg)] p-2 font-mono text-[10.5px] text-[var(--fg-muted)]">
                                {rwOut ?? activeState.radar.repowise.health_summary}
                              </pre>
                            )}
                          </div>
                          )}

                          {filePlace && (
                            <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
                              <div className="mb-2 font-medium text-[var(--fg)]">Map of the code</div>
                              <Suspense fallback={PANEL_LOADING}>
                                <CodemapView
                                  projectId={activeState.project.id}
                                  threadId={filePlace.threadId}
                                  onOpenFile={(path, line) => {
                                    openFile(filePlace.root, { path, from: line, focus: Boolean(line) });
                                    openPanel("files");
                                  }}
                                />
                              </Suspense>
                            </div>
                          )}
                        </div>
                      )}
                    </>
                  )}
                </div>
              )}
                </ErrorBoundary>
            </aside>
            </>
          )}
        </div>
      </div>

      {/* GLOBAL CROSS-PROJECT FTS5 SEARCH SPOTLIGHT (⌘⇧F) */}
      <ErrorBoundary scope="modal" label="Search" resetKey={globalSearch ?? "closed"} onDismiss={() => setGlobalSearch(null)}>
      {globalSearch !== null && (
        <GlobalSearchModal
          initialQuery={globalSearch}
          currentProjectId={activeState?.project.id ?? null}
          currentProjectTitle={activeState?.project.title ?? null}
          onSelectHit={handleSelectGlobalSearchHit}
          onClose={() => setGlobalSearch(null)}
        />
      )}
      </ErrorBoundary>

      {/* NATIVE MAC KEYCHAIN SIGN-IN CHECKPOINT SHEET & ON-DEMAND LAZY MODALS */}
      {rewindTarget && (
        <RewindDialog
          checkpoint={rewindTarget}
          onConfirm={(mode) => rewindCheckpoint(rewindTarget, mode)}
          onClose={() => setRewindTarget(null)}
        />
      )}
      {editTarget && activeThread && (
        <EditFromHere
          threadId={activeThread.id}
          message={editTarget}
          onConfirm={(files) => editFromHere(activeThread, editTarget, files)}
          onClose={() => setEditTarget(null)}
        />
      )}
      {tryAgainTarget && activeThread && (
        <TryAgain
          current={{ provider_id: providerId, model, effort }}
          currentSpeed={speed}
          catalog={modelCatalog}
          onRun={async (route, speed) => {
            const prompt = promptOf(tryAgainTarget);
            // The reply starts with the speed its thread has then.
            if (!prompt || !(await handleRouteChange(route.provider_id, route.model, route.effort, speed))) return;
            void runDirectMessage(activeThread.project_id, activeThread.id, prompt, route);
          }}
          onClose={() => setTryAgainTarget(null)}
        />
      )}
      <SelectionBar canAsk={Boolean(activeThread)} />
      <ErrorBoundary
        scope="modal"
        label="This window"
        resetKey={[showSettings, showOnboarding, showWhatsNew, showOrganizer, showTelemetry, addProject, showAutomations, showShortcuts, showCrew, compareRequest, iconPickerProject, activeSignIn, activeSecretPrompt].map(Boolean).join()}
        onDismiss={() => {
          setShowSettings(false);
          setShowOnboarding(false);
          setShowWhatsNew(false);
          setShowOrganizer(false);
          setShowTelemetry(false);
          setAddProject(null);
          setShowAutomations(false);
          setShowShortcuts(false);
          setShowCrew(false);
          setCompareRequest(null);
          setIconPickerProject(null);
          setActiveSignIn(null);
          if (activeSecretPrompt) closeSecretPrompt(activeSecretPrompt.id);
        }}
      >
      <Suspense fallback={null}>
      {signInPage && (
        <SignInSheet
          // What was typed for one site is gone when the page moves on to another.
          key={`${signInPage.session_id} ${signInPage.url.split("/")[2]}`}
          checkpoint={signInPage}
          onShowPage={(id) => {
            setBrowserSession(id);
            openPanel("browser");
          }}
          onSignedIn={refreshNow}
          onNotify={notify}
          onClose={() => setActiveSignIn(null)}
        />
      )}

      {!EMBEDDED && <DeviceRequest />}
      {activeSecretPrompt && (
        <KeychainPromptSheet
          key={activeSecretPrompt.id}
          prompt={activeSecretPrompt}
          onNotify={notify}
          onClose={() => closeSecretPrompt(activeSecretPrompt.id)}
        />
      )}
      </Suspense>
      {/* Agents open the two above. While one loads, a window the user is working in has to stay. */}
      <Suspense fallback={null}>

      {/* TELEMETRY & CLUSTER DEVICES POPOVER */}
      {showTelemetry && sys && (
        <TelemetryPopover
          sys={sys}
          syncingDrive={syncingDrive}
          onSyncDrive={() => void handleSyncDrive().catch((e) => notify(errorText(e)))}
          onRefresh={() => void refreshAll()}
          onOpenTailscale={() => openSettingsTab("tailscale")}
          onOpenProviders={() => openSettingsTab("providers")}
          onOpenUsage={() => openSettingsTab("usage")}
          onClose={() => setShowTelemetry(false)}
        />
      )}

      {showOnboarding && (
        <OnboardingWizard
          theme={theme}
          onSelectTheme={setTheme}
          onImported={refreshNow}
          onOpenProviders={() => {
            setShowOnboarding(false);
            setSetupAfterSettings(true);
            openSettingsTab("providers");
          }}
          onStart={async (projectId, firstMessage) => {
            await refreshAll();
            // First the message, so that a project with threads opens at the page it waits on.
            insertIntoComposer(firstMessage, `proj:${projectId}`);
            openProject(projectId);
          }}
          onNotify={notify}
          onComplete={() => {
            setShowOnboarding(false);
            // An agent that was set up here has models now.
            modelsAskedAt.current.clear();
            void refreshNow();
          }}
        />
      )}

      {/* CANONICAL WORKSPACE & CLUSTER ORGANIZER (MOAT) */}
      {showOrganizer && (
        <WorkspaceOrganizer
          machines={clusterDevices}
          onChanged={refreshNow}
          onNotify={notify}
          onClose={() => setShowOrganizer(false)}
        />
      )}

      {/* PROJECT / APP ICON PICKER MODAL */}
      {iconPickerProject && (
        <ProjectIconModal
          project={iconPickerProject}
          onClose={() => setIconPickerProject(null)}
          onNotify={notify}
          onUpdated={(pid, nextIconPath) => {
            answers.outdate("workspace");
            editProject(pid, { icon_path: nextIconPath });
            void refreshNow();
          }}
        />
      )}

      {/* FULL-CONTROL SETTINGS CENTER (APPEARANCE · CONNECTORS · IMPORT & SYNC · PROVIDERS · LOCAL LLMS · HARNESS · TAILSCALE · PRIVACY) */}
      {showSettings && (
        <SettingsModal
          theme={theme}
          onSelectTheme={setTheme}
          zoom={zoom}
          onAdjustZoom={(delta) => adjustBrowserZoom(delta)}
          onSetZoom={(factor) => setZoomLevel(factor)}
          onResetLayout={resetLayout}
          initialSection={settingsTab}
          initialSetting={settingToShow}
          usageThread={usageThread}
          projectId={selectedProjectId}
          skillsSlot={<Suspense fallback={PANEL_LOADING}><SkillsSection onNotify={notify} /></Suspense>}
          routerSlot={
            <Suspense fallback={PANEL_LOADING}>
              <PrivateRouter />
            </Suspense>
          }
          remoteSlot={
            <Suspense fallback={PANEL_LOADING}>
              <RemoteAccess
                onConnectComputer={() => {
                  setShowSettings(false);
                  setShowConnect(true);
                }}
              />
            </Suspense>
          }
          projects={projectChoices}
          updates={updates}
          onUpdatesChanged={(next) => {
            setUpdates(next);
            setNoticeDismissedLocal(false);
          }}
          onOpenWhatsNew={(incoming) => {
            setWhatsNewIncoming(Boolean(incoming));
            setShowWhatsNew(true);
          }}
          onReplayOnboarding={() => {
            setShowSettings(false);
            setShowOnboarding(true);
          }}
          onChanged={() => {
            modelsAskedAt.current.clear();
            return refreshNow();
          }}
          onNotify={notify}
          onClose={() => {
            setShowSettings(false);
            setShowOnboarding(setupAfterSettings);
            setSetupAfterSettings(false);
          }}
        />
      )}

      {shownAgent !== null && (
        <AgentsDialog
          shown={shownAgent}
          onChanged={() => {
            modelsAskedAt.current.clear();
            void refreshNow();
          }}
          onUse={chooseAgent}
        />
      )}

      {showConnect && (
        <TailscaleConnectModal onClose={() => setShowConnect(false)} />
      )}

      {showCrew && (
        <CrewRoster projectId={selectedProjectId} onAsk={(member) => leaveNav(() => askAgent(member))} onClose={() => setShowCrew(false)} />
      )}

      {crewForm && (
        <CrewForm
          start={crewForm}
          threadId={selectedThreadId}
          project={activeState && activeState.project.id !== NO_PROJECT ? { id: activeState.project.id, title: projectName(activeState.project.title) } : null}
          catalog={modelCatalog}
          onNotify={(message) => notify(message, { tone: "success" })}
          onClose={() => showCrewForm(null)}
          onTried={() => setShowCrew(false)}
        />
      )}

      {showAutomations && (
        <AutomationsPanel
          projects={projectChoices}
          projectId={selectedProjectId}
          catalog={modelCatalog}
          onOpenThread={(tid) => {
            setShowAutomations(false);
            openById(tid);
          }}
          onNotify={notify}
          onClose={() => setShowAutomations(false)}
        />
      )}
      {compareRequest && (
        <CompareModelsDialog
          prompt={compareRequest.text}
          current={{ provider_id: providerId, model, effort }}
          catalog={modelCatalog}
          onRun={handleCompare}
          onClose={() => setCompareRequest(null)}
        />
      )}
      {activeArenaId && arenaMatrix && (
        <CompareArena
          arena={arenaMatrix}
          loading={arenaLoading}
          onRefresh={() => void loadArena(activeArenaId)}
          onRunCheck={async (verifyCmd, threadId, digest) => {
            await api.runArenaCheck(activeArenaId, verifyCmd, threadId, digest);
            await loadArena(activeArenaId, true);
          }}
          onPickWinner={async (req) => {
            // Also when it is refused: where a winner goes can have changed.
            const res = await orLose((anyway) => api.pickArenaWinner(activeArenaId, { ...req, anyway })).finally(() => loadArena(activeArenaId, true));
            await refreshAll();
            if (res.discarded.length) {
              notify("The other copies are deleted", {
                actionLabel: "Undo",
                onAction: () => void bringBack(res.discarded),
                durationMs: 20_000,
              });
            }
            if (res.left_over.length) notify(`Some copies could not be deleted. ${res.left_over.join(" ")}`, { tone: "warning", durationMs: 9000 });
            return res;
          }}
          onOpenThread={(tid) => {
            setActiveArenaId(null);
            openById(tid);
          }}
          onClose={() => setActiveArenaId(null)}
        />
      )}
      <LoseAnyway />
      {showShortcuts && (
        <ShortcutSheet
          onClose={() => setShowShortcuts(false)}
          onChange={() => {
            setShowShortcuts(false);
            openSettingsTab("shortcuts");
          }}
        />
      )}

      {/* CREATE NEW / OPEN EXISTING PROJECT MODAL (Mac + Cluster PCs + Profiles + Git Init!) */}
      {addProject && (
        <CreateProjectModal
          initialMode={addProject}
          thread={intoProject}
          profiles={profiles}
          activeProfileId={activeProfileId}
          onCreated={async (proj) => {
            if (intoProject) {
              const { left } = await api.intoProject(intoProject.id, proj.id);
              if (left.length) notify(`${proj.title} already had ${left.join(", ")}. The thread's own copy stays in ${intoProject.worktree_path}`, { tone: "warning" });
              threadStateCacheRef.current.delete(intoProject.id);
              select(proj.id, intoProject.id);
            } else {
              openProject(proj.id);
            }
            await refreshAll();
          }}
          onNotify={notify}
          onClose={() => {
            setAddProject(null);
            setIntoProject(null);
          }}
        />
      )}

      {/* WHAT'S NEW / FEATURE CHANGE BADGE POPUP */}
      {showWhatsNew && updates && (
        <WhatsNewModal
          updates={updates}
          initialIncoming={whatsNewIncoming}
          installingApp={installingAppUpdate}
          onInstallApp={async () => {
            setInstallingAppUpdate(true);
            try {
              setUpdates(await installAppUpdate((started) => notify(started.message)));
            } catch (e) {
              notify(`The update did not work: ${errorText(e)}`, { tone: "danger" });
            } finally {
              setInstallingAppUpdate(false);
            }
          }}
          onOpenSection={(sec) => openSettingsTab(sec)}
          onAcknowledge={(ver) => {
            void api
              .ackWhatsNew(ver)
              .then((r) => setUpdates(r.summary))
              .catch(() => {});
          }}
          onClose={() => setShowWhatsNew(false)}
        />
      )}
      </Suspense>
      </ErrorBoundary>

      {!noteInSidebar && updateNote}

      <ActionsHost
        titleOf={(id) => projectName(tree.find((node) => node.project.id === id)?.project.title ?? "this project")}
        terminalShown={panelOpen && panelTab === "terminal"}
        onShowTerminal={(id) => {
          if (id !== selectedProjectId) openProject(id);
          openPanel("terminal");
        }}
        onOpenAddress={openInBrowser}
        onUseSettings={(id, settings) => change(() => editProject(id, settings), () => api.updateProject(id, settings))}
        onNotify={notify}
      />

      {jiraOf && (
        <ErrorBoundary scope="modal" label="Jira" resetKey={jiraOf} onDismiss={() => setJiraOf(null)}>
          <Suspense fallback={null}>
            <JiraDialog
              projectId={jiraOf}
              projectTitle={projectName(tree.find((node) => node.project.id === jiraOf)?.project.title ?? "this project")}
              onOpenThread={(thread) => {
                setJiraOf(null);
                openThread(thread);
              }}
              onConnect={() => {
                setJiraOf(null);
                openSettingsTab("integrations", undefined, "Jira");
              }}
              onClose={() => setJiraOf(null)}
            />
          </Suspense>
        </ErrorBoundary>
      )}

      {pastOf && (
        <ErrorBoundary scope="modal" label="Earlier agent conversations" resetKey={pastOf} onDismiss={() => setPastOf(null)}>
          <Suspense fallback={null}>
            <PastConversations
              projectId={pastOf}
              projectTitle={projectName(tree.find((node) => node.project.id === pastOf)?.project.title ?? "this project")}
              onOpenThread={(thread) => {
                setPastOf(null);
                openThread(thread);
              }}
              onClose={() => setPastOf(null)}
            />
          </Suspense>
        </ErrorBoundary>
      )}

      {pullListOf && (
        <ErrorBoundary scope="modal" label="The list of pull requests" resetKey={pullListOf.projectId} onDismiss={() => setPullListOf(null)}>
        <Suspense fallback={null}>
          <PullRequestList
            projectId={pullListOf.projectId}
            tab={pullListOf.tab}
            projectTitle={projectName(tree.find((node) => node.project.id === pullListOf.projectId)?.project.title ?? "this project")}
            onShow={(url) => {
              setPullListOf(null);
              // It is picked for the thread that is open, so its project has to open first.
              if (pullListOf.projectId !== selectedProjectId) openProject(pullListOf.projectId);
              showPullRequest(url);
            }}
            onOpenThread={(thread, url) => {
              setPullListOf(null);
              openThread(thread);
              if (!url.includes("/issues/")) showPullRequest(null);
            }}
            onConnect={() => {
              const focus = pullListOf.tab === "linear" ? "Linear" : "GitLab";
              setPullListOf(null);
              openSettingsTab("integrations", undefined, focus);
            }}
            onClose={() => setPullListOf(null)}
          />
        </Suspense>
        </ErrorBoundary>
      )}

      {/* COMMAND PALETTE (⌘K — eager 0ms instant mount!) */}
      {showCmdK && (
        <CommandPalette
          nodes={tree}
          projectId={selectedProjectId}
          thread={activeThread}
          onSelectProject={openProject}
          onSelectThread={openThread}
          onSelectLane={handleSelectLane}
          onSearchMessages={setGlobalSearch}
          onOpenFile={() => setShowQuickOpen(true)}
          onToggleBrowser={() => toggleSidePanelTab("browser")}
          onBrowserTask={(task) => {
            setBrowserTask(task);
            setPanelTab("browser");
            setPanelOpen(true);
          }}
          onToggleSidebar={toggleSidebar}
          onRenameThread={startRename}
          onSettleThread={(tid, settled) => void handleSettleThread(tid, settled)}
          onOrganize={(tid, wanted) => void organizing.organize([tid], wanted)}
          onSnoozeThread={(tid) => organizing.openSnooze([tid])}
          onMoveThread={(tid) => organizing.openMove([tid])}
          onCopyThreadLink={(tid) => void copyText(threadUrl(tid), "Link copied")}
          onNewThread={(pid) => void handleNewThread(pid)}
          onTurnIntoProject={turnIntoProject}
          onCreateProject={() => setAddProject("create")}
          onManageProfiles={() => openSettingsTab("profiles")}
          onEnableMaster={(pid) => void handleToggleMaster(pid, true)}
          onShowAgents={() => setShowCrew(true)}
          onTogglePty={() => toggleSidePanelTab("terminal")}
          onNotify={notify}
          onOpenDiff={() => {
            setPanelTab("workspace");
            setWsSubTab("diff");
            setPanelOpen(true);
          }}
          onSyncDrive={sys?.training.upload_enabled ? () => void handleSyncDrive().catch((e) => notify(errorText(e))) : undefined}
          onOpenImporter={() => openSettingsTab("import")}
          onOpenConnectors={() => openSettingsTab("connectors")}
          onOpenWalkthrough={() => setShowOnboarding(true)}
          onOpenUpdates={() => openSettingsTab("updates")}
          onOpenWhatsNew={() => {
            setWhatsNewIncoming(false);
            setShowWhatsNew(true);
          }}
          onOpenOrganizer={() => setShowOrganizer(true)}
          onOpenAutomations={() => setShowAutomations(true)}
          onOpenHealth={() => openSettingsTab("health")}
          onOpenShortcuts={() => setShowShortcuts(true)}
          onOpenSettings={openSettingsTab}
          onOpenUsage={() => openSettingsTab("usage")}
          onCompareModels={selectedProjectId ? () => setCompareRequest({ text: "", onSent: () => {} }) : undefined}
          onSplitThread={alone || !activeThread ? undefined : splitWithLastThread}
          onJumpNextAttention={jumpToNextAttentionThread}
          onForkThread={(t) => void handleForkThread(t)}
          onExportThread={(t) => void handleExportThread(t)}
          onClose={() => setShowCmdK(false)}
        />
      )}

      {organizing.menus}

      <Notices
        toast={toast}
        announcement={announcement}
        onDismiss={() => setToast(null)}
        offline={offline && !EMBEDDED}
        onRetry={() => eventSocketRef.current?.retry()}
      />

      {showQuickOpen && filePlace && (
        <Suspense fallback={null}>
          <QuickOpen place={filePlace} onOpen={showFile} onClose={() => setShowQuickOpen(false)} />
        </Suspense>
      )}
      {largeFile && (
        <ErrorBoundary scope="modal" label="The file" resetKey={largeFile.target.path} onDismiss={closeLarge}>
          <Suspense fallback={null}>
            <FileWindow file={largeFile} onSidePanel={!PANE && filePlace?.root === largeFile.place.root ? () => openPanel("files") : undefined} onNotify={notify} />
          </Suspense>
        </ErrorBoundary>
      )}
      {filePlace && (
        <Suspense fallback={null}>
          <FileLinkMenu
            root={(largeFile?.place ?? filePlace).root}
            from={largeFile?.from}
            onOpen={(path) => followLink({ path })}
            onSidePanel={PANE || (largeFile && largeFile.place.root !== filePlace.root) ? undefined : (path) => {
              closeLarge();
              openFile(filePlace.root, { path });
              openPanel("files");
            }}
            onNotify={notify}
          />
        </Suspense>
      )}
    </div>
  );
}

/** What the model is doing, next to the thread's title. On a phone there is only room for its colour. */
function TurnStatus({ turn, dotOnly }: { turn: StreamingTurn; dotOnly: boolean }) {
  const waiting = Boolean(turn.pending_input);
  const settingUp = useSettingUp(turn.threadId);
  const tool = turn.tools.findLast((t) => t.status === "running");
  const label = waiting
    ? "Needs your input"
    : tool
      ? doingNow(tool)
      : turn.drafting === SUMS_UP
        ? draftWords(turn.drafting)
        : turn.text || turn.drafting
          ? "Writing…"
        : settingUp
          ? "Setting up…"
          : "Thinking…";
  const [text, frame, dot] = waiting
    ? ["text-[var(--status-input)]", "border-[var(--status-input)]/45 bg-[var(--status-input-soft)]", "bg-[var(--status-input)]"]
    : ["text-[var(--accent)]", "border-[var(--accent)]/35 bg-[var(--accent-soft)]", "bg-[var(--accent)]"];
  return (
    <span
      data-header-live-working={waiting ? undefined : "true"}
      data-header-needs-input={waiting ? "true" : undefined}
      className={`inline-flex shrink-0 items-center gap-1.5 text-[11px] font-medium ${text} ${
        dotOnly ? "px-1" : `rounded-full border px-2.5 py-0.5 ${frame}`
      }`}
    >
      <span className={`animate-pulse rounded-full ${dotOnly ? "h-2 w-2" : "h-1.5 w-1.5"} ${dot}`} />
      <span className={dotOnly ? "sr-only" : "max-w-[140px] truncate"}>{label}</span>
    </span>
  );
}

/** A message as it is shown until its saved copy arrives. */
function unsentMessage(projectId: string, content: string): TimelineItem {
  return {
    id: `opt_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`,
    project_id: projectId,
    epoch_id: "",
    role: "user",
    content,
    metadata_json: "{}",
    tokens_in: 0,
    tokens_out: 0,
    cached_tokens: 0,
    created_at: new Date().toISOString(),
  };
}

/** Shared, so an empty list is the same list on every render. */
const NONE: never[] = [];

/** How a new thread starts. */
const USUAL: Pick<Thread, "mode" | "agent_mode" | "speed"> = { mode: "build", agent_mode: "", speed: "" };

const ROW_ACTION =
  "inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] whitespace-nowrap text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11 touch:px-2.5";

/** The buttons of a message. With a finger there is no hovering, so older messages show theirs after a tap. */
const rowActions = (shown: boolean) =>
  `flex items-center gap-1 opacity-0 transition-opacity focus-within:opacity-100 touch:opacity-100 ${shown ? "" : "touch:not-focus-within:sr-only"}`;

const TAPPED_ELSEWHERE = "a, button, summary, input, textarea, video, audio, iframe, [role=button]";

interface TimelineRowProps {
  item: TimelineItem;
  /** Far from the visible part when the list was drawn: wait until it comes near. */
  lazy?: boolean;
  /** The last message: only a turn that failed just now asks to be solved. */
  latest?: boolean;
  /** Belongs to the last exchange. */
  recent?: boolean;
  /** Sent while the agent works, and not read by it yet. */
  unread?: boolean;
  /** Takes it back before the agent reads it. */
  onTakeBack?: (item: TimelineItem, edit: boolean) => void;
  /** Find in thread chose a match in here, so nothing may stay folded. */
  isActiveFindMatch?: boolean;
  /** The words it looks for. */
  find?: RegExp;
  /** What the model thought before this reply. */
  thoughts?: string;
  /** Of the last answer of an agent the person made: the task it had. */
  lane?: SubagentLane;
  onAnswerAgent?: (agent: AgentName) => void;
  /** The rest of this reply stands below. */
  goesOn?: boolean;
  /** Only what the reply says, without the work behind it. */
  quiet?: boolean;
  onInspectLane?: (laneId: string) => void;
  onReusePrompt?: (text: string) => void;
  onForkHere?: (itemId: string) => void;
  /** Go back to this message and write it anew. */
  onEditHere?: (item: TimelineItem) => void;
  onRegenerate?: (itemId: string) => void;
  /** The same, from another model. */
  onOtherModel?: (itemId: string) => void;
  onFixTurn?: (fix: TurnFix) => void;
  /** Its turn was refused, and NB Code tries again by itself. */
  waiting?: Waiting;
  onNotify?: (message: string) => void;
}

const TimelineRow = memo(function TimelineRow({ lazy = false, ...row }: TimelineRowProps) {
  const [near, ref] = useNearScreen(!lazy);
  if (near) return <MessageRow {...row} />;
  // A guess at the final height keeps the scroll bar honest.
  return <div ref={ref} style={{ height: 60 + Math.min(4000, row.item.content.length / 4) }} />;
});

function MessageRow({
  item,
  latest,
  recent,
  unread,
  onTakeBack,
  isActiveFindMatch,
  find,
  thoughts,
  lane,
  onAnswerAgent,
  goesOn,
  quiet,
  onInspectLane,
  onReusePrompt,
  onForkHere,
  onEditHere,
  onRegenerate,
  onOtherModel,
  onFixTurn,
  waiting,
  onNotify,
}: Omit<TimelineRowProps, "lazy">) {
  useModelNames();
  const [openedByReader, setOpen] = useState(false);
  const open = openedByReader || !!isActiveFindMatch;
  const [tapped, setTapped] = useState(false);
  const onTap = (e: React.MouseEvent) => {
    if (!window.matchMedia("(hover: none)").matches || window.getSelection()?.toString()) return;
    if (!(e.target as Element).closest(TAPPED_ELSEWHERE)) setTapped((on) => !on);
  };
  const meta = useMemo(() => readTurnMeta(item.metadata_json), [item.metadata_json]);
  const { failure, ...parts } = useMemo(() => {
    const { text, failure } = splitTurnFailure(item.role === "assistant" ? item.content : "", meta);
    return { failure: goesOn ? null : failure, ...replyParts(text.replace(STEER_MARKER_RE, "").replace(STOP_MARKER_RE, "").trimEnd(), meta) };
  }, [item.role, item.content, meta, goesOn]);
  const shortTime = formatTimeShort(item.created_at);
  const fullTime = formatTimeFull(item.created_at);

  if (meta.kind?.startsWith("goal_")) {
    return <GoalDivider text={item.content} status={meta.status as Goal["status"] | undefined} turnCount={meta.turns} seconds={meta.seconds} />;
  }

  if (item.role === "epoch_divider") {
    if (meta.kind === "action_run") return <RunNote note={meta} text={item.content} />;
    if (meta.kind === "crew_draft") return <DraftNote id={meta.draft} text={item.content} />;
    return (
      <div className="flex items-center gap-3 py-2">
        <div className="h-px flex-1 bg-[var(--border)]" />
        <span className="tabular-nums text-[11px] text-[var(--fg-subtle)]">{item.content}</span>
        <div className="h-px flex-1 bg-[var(--border)]" />
      </div>
    );
  }

  if (item.role === "summary") {
    return <SummaryDivider text={item.content} revealed={isActiveFindMatch} />;
  }

  if (item.role === "reasoning") {
    const firstSentence =
      item.content
        .slice(0, 2000)
        .split(/\n+/)
        .map((l) => l.replace(/^#+\s*/, "").replace(/\*\*|`/g, "").trim())
        .find((l) => l.length > 10) ?? "";
    return (
      <div className="text-[12px]">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          className="-ms-1.5 flex max-w-full items-center gap-2 rounded-lg px-1.5 py-1 text-start text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
        >
          <ChevronRight className={`h-3 w-3 shrink-0 transition-transform duration-150 ease-out ${open ? "rotate-90" : ""}`} />
          <Brain aria-label="Reasoning:" className="h-3.5 w-3.5 shrink-0 opacity-70" />
          <span className="min-w-0 truncate">{firstSentence.slice(0, 200) || "Reasoning"}</span>
        </button>
        {open && (
          <div
            data-message-text="true"
            tabIndex={0}
            aria-label="Reasoning"
            className="nb-reveal mt-1 max-h-[60vh] overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--surface)]/60 px-3.5 py-2.5 [&>div]:text-[13px] [&>div]:text-[var(--fg-muted)]"
          >
            <MarkdownView content={item.content} whole={isActiveFindMatch} />
          </div>
        )}
      </div>
    );
  }

  if (item.role === "receipt" && meta.agent) {
    return (
      <CrewReply
        item={item}
        agent={meta.agent}
        meta={meta}
        lane={lane}
        thoughts={thoughts}
        find={find}
        onOpen={onInspectLane}
        onReply={onAnswerAgent}
        onNotify={onNotify}
      />
    );
  }

  // Whisper-quiet Subagent Activity Disclosure (never competes visually with conversation prose!)
  if (item.role === "receipt") {
    const laneId = meta.lane_id;
    const status = meta.status || "completed";
    const headline =
      item.content
        .split("\n")[0]
        ?.replace(/\*\*/g, "")
        .replace(/`/g, "")
        .replace(/^Lane Receipt\s*/, "")
        .replace(/^\[|\]/g, "")
        .replace(/\s*\(\s*completed\s*\)\s*$/i, "")
        .trim() || "The agent is done";

    return (
      <div className="text-xs">
        <div className="nb-receipt-pill flex items-center justify-between gap-2 rounded-[16px] px-3 py-2">
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen(!open)}
            className="flex min-w-0 flex-1 items-center gap-2 text-left text-[var(--fg-muted)] hover:text-[var(--fg)] touch:min-h-11"
          >
            <ChevronRight className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ease-out ${open ? "rotate-90 text-[var(--accent)]" : ""}`} />
            {status === "completed" ? (
              <CheckCircle2 aria-label="Finished:" className="h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
            ) : (
              <Bot aria-label={`${status.replaceAll("_", " ")}:`} className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
            )}
            <span className="truncate text-[12.5px] font-medium tracking-[-0.01em] text-[var(--fg)]">{headline}</span>
          </button>

          {laneId && onInspectLane && (
            <Tooltip label="Open this agent" hint="Its full log and checks" tone="accent" side="left">
              <button
                type="button"
                onClick={() => onInspectLane(laneId)}
                className="shrink-0 rounded-full bg-[var(--glass-pill)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--accent-soft)] hover:text-[var(--accent)] active:scale-95 touch:min-h-11"
              >
                Open
              </button>
            </Tooltip>
          )}
        </div>
        {open && (
          <div data-message-text="true" className="nb-reveal mt-2 ml-3 border-l-2 border-[var(--success)]/45 pl-3.5">
            {/* The first line is the headline above. */}
            <MarkdownView content={item.content.split("\n").slice(1).join("\n") || item.content} whole={isActiveFindMatch} />
          </div>
        )}
      </div>
    );
  }

  if (item.role === "user") {
    if (isWentOn(item) || meta.kind === "background_task" || meta.kind === "memory_guard" || /^Resuming active work after update to v[\d.]+/i.test(item.content.trim())) {
      return (
        <div
          data-update-resume-divider="true"
          className="flex items-center gap-3 py-1.5 text-[11px] text-[var(--fg-subtle)]"
        >
          <div className="h-px flex-1 bg-[var(--border)]/70" />
          <span className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface)]/70 px-2.5 py-0.5 tabular-nums text-[10px]">
            <RotateCcw className="h-2.5 w-2.5 text-[var(--accent)]" />
            <span>{item.content.trim()}</span>
            {shortTime && <span className="opacity-65">· {shortTime}</span>}
          </span>
          <div className="h-px flex-1 bg-[var(--border)]/70" />
        </div>
      );
    }
    const answered = meta.kind === "answer" && typeof meta.question === "string" ? meta.question : null;
    const approved = approvedCall(item.content);
    // An answer belongs to the middle of a turn, and one that isn't saved yet has nothing to go back to.
    const canEdit = writtenByPerson(item) && meta.kind !== "answer" && !item.id.startsWith("opt_");
    return (
      <article aria-label={isFromAgent(item.content) ? "Message from an agent" : "You"} onClick={onTap} className="group/user flex flex-col items-end pt-1">
        <div
          style={{ boxShadow: "0 2px 10px -4px rgba(0,0,0,0.28), inset 0 1px 0 var(--glass-highlight)" }}
          className="max-w-[82%] rounded-[22px] bg-[var(--message-surface)] px-4 py-3 text-[14.5px] leading-[1.6] tracking-[-0.006em] text-[var(--fg)]"
        >
          {answered && (
            <p data-answered-question="true" dir="auto" title={answered} className="mb-1 line-clamp-2 text-[12px] leading-snug text-[var(--fg-subtle)] [overflow-wrap:anywhere]">
              {answered}
            </p>
          )}
          {approved ? <ApprovalReason text={approved} /> : <SentMessage content={item.content} calls={meta.kind === "agent_call"} open={open} onToggle={() => setOpen(!open)} whole={isActiveFindMatch} />}
          {["pull_request", "jira_issue", "linear_issue"].includes(meta.kind ?? "") && item.thread_id && <PullRequestNote meta={meta} threadId={item.thread_id} />}
          {meta.kind === "automation" && <AutomationNote meta={meta} />}
        </div>
        <div className="mt-1 flex select-none flex-wrap-reverse items-center justify-end gap-x-1.5 pr-1.5 text-[11px] text-[var(--fg-subtle)]">
          <div className={`${rowActions(recent || tapped)} group-hover/user:opacity-100`}>
            {onReusePrompt && (
              <button
                type="button"
                data-user-reuse-btn="true"
                onClick={() => onReusePrompt(item.content)}
                className={ROW_ACTION}
                title="Put this message in the message box"
              >
                <CornerDownLeft className="h-3 w-3" />
                <span>Reuse</span>
              </button>
            )}
            {onEditHere && canEdit && (
              <button
                type="button"
                data-row-edit-btn="true"
                onClick={() => onEditHere(item)}
                className={ROW_ACTION}
                title="Go back to this message and write it anew"
              >
                <PencilLine className="h-3 w-3" />
                <span>
                  Edit<span className="max-sm:hidden"> from here</span>
                </span>
              </button>
            )}
            {onForkHere && (
              <button
                type="button"
                data-row-fork-btn="true"
                onClick={() => onForkHere(item.id)}
                className={ROW_ACTION}
                title="Start a new thread from here"
              >
                <GitFork className="h-3 w-3" />
                <span>Fork</span>
              </button>
            )}
            <CopyButton text={item.content} title="Copy message" className={ROW_ACTION} data-user-copy-btn="true" />
          </div>
          {unread && <span data-unread="true">The agent reads this at its next step</span>}
          {unread && onTakeBack && meta.hands_back && (
            <span className="flex shrink-0 items-center gap-0.5 text-[var(--fg-muted)]">
              <button type="button" data-unread-edit="true" onClick={() => onTakeBack(item, true)} className={ROW_ACTION}>
                Edit
              </button>
              <button type="button" data-unread-remove="true" onClick={() => onTakeBack(item, false)} className={`${ROW_ACTION} hover:text-[var(--danger)]`}>
                Remove
              </button>
            </span>
          )}
          {shortTime && !unread && (
            <time dateTime={item.created_at} title={fullTime} className="whitespace-nowrap tabular-nums">
              {shortTime}
            </time>
          )}
        </div>
      </article>
    );
  }

  const totalTok = item.tokens_in + item.tokens_out;
  const tokLabel =
    totalTok >= 1000 ? `${(totalTok / 1000).toFixed(1)}k tokens` : totalTok > 0 ? `${totalTok} tokens` : null;
  const reply = quiet ? told(parts) : parts.answer;
  const author = item.model ? formatModelLabel(item.model) : item.provider_id ? formatProviderName(item.provider_id) : "NB Code";

  if (isQuietReply(item.content)) return <p data-quiet-reply="true" className="text-[12px] text-[var(--fg-subtle)]">Nothing new for you.</p>;

  if (meta.kind === "told") {
    return (
      <article data-told="true" aria-label={`Message from ${author}`} onClick={onTap} className="group flex items-end gap-3">
        <div data-message-text="true" className="min-w-0 flex-1">
          <MarkdownView content={item.content} whole={isActiveFindMatch} />
        </div>
        <div className="flex shrink-0 select-none items-center gap-1.5 text-[11px] tabular-nums text-[var(--fg-subtle)]">
          <CopyButton text={item.content} title="Copy message" className={`${ROW_ACTION} ${rowActions(tapped)} group-hover:opacity-100`} />
          {shortTime && <time dateTime={item.created_at} title={fullTime}>{shortTime}</time>}
        </div>
      </article>
    );
  }

  return (
    <article data-reply="true" aria-label={`Reply from ${author}`} onClick={onTap} className="group space-y-1.5">
      {!quiet && Boolean(parts.notes.length || meta.tools?.length || meta.plan?.length) && (
        <TurnActivity
          messageId={item.id}
          meta={meta}
          notes={parts.notes}
          thoughts={thoughts}
          durationMs={meta.duration_ms ?? item.latency_ms ?? null}
          endedAt={item.created_at}
          find={find}
        />
      )}
      {reply && (
        <div data-message-text="true">
          <MarkdownView content={reply} whole={isActiveFindMatch} />
        </div>
      )}
      {meta.stopped_by_user && <p className="text-[12px] text-[var(--fg-subtle)]">You stopped this reply.</p>}
      {meta.unsaved && <UnsavedNotice reason={meta.unsaved} text={told(parts)} />}
      {failure && (
        <TurnFailureNotice
          failure={failure}
          waiting={waiting}
          onRetry={latest && onRegenerate ? () => onRegenerate(item.id) : undefined}
          onOtherModel={latest && onOtherModel ? () => onOtherModel(item.id) : undefined}
          onFix={latest && onRegenerate ? onFixTurn : undefined}
        />
      )}
      {!meta.goes_on && !goesOn && <div className="flex select-none flex-wrap items-center gap-x-1.5 pt-0.5 text-[11px] whitespace-nowrap tabular-nums text-[var(--fg-subtle)]">
        <span className="inline-flex items-center gap-1.5 font-medium text-[var(--fg-muted)]" title={item.model ?? undefined}>
          {item.model && <ModelIcon model={item.model} className="size-3" />}
          {author}
        </span>
        {item.latency_ms != null && <span>· {formatDuration(item.latency_ms)}</span>}
        {tokLabel && (
          <span
            title={
              item.tokens_out > 0
                ? `${item.tokens_in.toLocaleString()} in, ${item.tokens_out.toLocaleString()} out${item.cached_tokens > 0 ? `, ${item.cached_tokens.toLocaleString()} from cache` : ""}`
                : undefined
            }
          >
            · {tokLabel}
          </span>
        )}
        {shortTime && (
          <time dateTime={item.created_at} title={fullTime}>
            · {shortTime}
          </time>
        )}
        {reply && <VoiceReadbackButton messageId={item.id} text={reply} onError={onNotify} />}
        <div className={`ml-auto ${rowActions(recent || tapped)} group-hover:opacity-100`}>
          {/* A quote leads back to its thread, so there has to be one. */}
          {onForkHere && reply && (
            <button
              type="button"
              data-assistant-quote-btn="true"
              // Pressing a button would clear the selection it is about to quote.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => {
                const selected = selectedInReply();
                quote({ messageId: item.id, text: selected?.messageId === item.id ? selected.text : firstLine(reply) });
              }}
              className={ROW_ACTION}
              title="Reply to the selected text, or to the start of this message"
            >
              <CornerDownLeft className="h-3 w-3" />
              <span>Reply</span>
            </button>
          )}
          {onRegenerate && !(failure && latest) && (
            <button
              type="button"
              data-assistant-regen-btn="true"
              onClick={() => onRegenerate(item.id)}
              className={ROW_ACTION}
              title="Ask again"
            >
              <RotateCcw className="h-3 w-3" />
              <span>Retry</span>
            </button>
          )}
          {onOtherModel && !(failure && latest) && (
            <button
              type="button"
              data-assistant-other-model="true"
              onClick={() => onOtherModel(item.id)}
              className={ROW_ACTION}
              aria-label="Try again with another model"
              title="Try again with another model"
            >
              <Shuffle className="h-3 w-3" />
            </button>
          )}
          {onForkHere && (
            <button
              type="button"
              data-row-fork-btn="true"
              onClick={() => onForkHere(item.id)}
              className={ROW_ACTION}
              title="Start a new thread from here"
            >
              <GitFork className="h-3 w-3" />
              <span>Fork</span>
            </button>
          )}
          {reply && <CopyButton text={told(parts)} title="Copy message" className={ROW_ACTION} />}
        </div>
      </div>}
    </article>
  );
}
