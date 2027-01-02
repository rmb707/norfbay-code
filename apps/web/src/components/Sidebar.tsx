import { Infinity as LoopIcon } from "lucide-react";
import { openLoops, useLoopSummaries, runningLoop, needsOwner, type LoopSummary } from "../openLoops";
import { openBots, useBotsSummary } from "../openBots";
import { memo, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import {
  AlarmClock,
  ArrowUpCircle,
  CalendarClock,
  CheckCircle2,
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  Gauge,
  Layers,
  ListFilter,
  MoreHorizontal,
  PanelLeftClose,
  Plus,
  Search,
  Settings2,
  SquarePen,
  X,
} from "lucide-react";
import type { Machine } from "../machines";
import { projectName } from "../modelLabels";
import { useShortcuts } from "../keyboard/keys";
import type { SidebarSettings } from "../api";
import { useSidebarDrag } from "../hooks/useSidebarDrag";
import { KEYS, keysHere } from "../shortcuts";
import { useKeepsPlace, useListInUse } from "../hooks/useListInUse";
import { focusInList, keepOrder, revealThread } from "../sidebarNavigation";
import { underTheirLeader } from "../led";
import { byWakeTime, isSnoozed, wakeTime } from "../snooze";
import { isSettled, runningThreads, STATUS, threadStatus, topStatus } from "../threadStatus";
import { totalOf } from "../usage/total";
import type { Project, ProjectTreeNode, SubagentLane, SystemStatusPayload, Thread, ThreadChange, WorkspaceProfile } from "../types";
import { NBCodeLogo } from "./NBCodeLogo";
import { ProjectIcon } from "./ProjectIcon";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "./RowMenu";
import {
  inTriage,
  MoreButton,
  ProjectItem,
  projectMatches,
  projectThreads,
  threadMatches,
  type ProjectRowHandlers,
  type SidebarFilter,
  type Triage,
} from "./SidebarProject";
import { SidebarProfiles } from "./SidebarProfiles";
import { SelectionBar, useThreadPicking } from "./SidebarSelection";
import { ThreadRow } from "./SidebarThread";
import { Tooltip } from "./Tooltip";
import { NO_PROJECT } from "../noProject";

const SORTS = {
  recent: { label: "Recent", hint: "Latest activity first" },
  active: { label: "Active", hint: "Projects with running agents first" },
  pinned: { label: "Pinned", hint: "Pinned projects first" },
  alpha: { label: "A–Z", hint: "By name" },
  manual: { label: "Your order", hint: `Drag projects, or press ${keysHere("⌥↑")} and ${keysHere("⌥↓")}` },
};
type ProjectSort = keyof typeof SORTS;

const TRIAGE: Array<{ id: Triage; label: string; hint: string; empty: string }> = [
  { id: "all", label: "All", hint: "Every thread", empty: "" },
  { id: "needs_me", label: "Needs you", hint: "Questions, approvals, errors and new replies", empty: "Nothing is waiting for you." },
  { id: "running", label: "Running", hint: "Active threads and project loops", empty: "No agents are running." },
  { id: "pinned", label: "Pinned", hint: "Threads you pinned", empty: "No pinned threads. Pin one from its menu to keep it here." },
];

const SETTLED_FIRST = 12;
const SETTLED_MORE = 25;

function load<T>(key: string, fallback: T, valid: (value: unknown) => boolean): T {
  try {
    const value = JSON.parse(localStorage.getItem(key) ?? "null");
    return valid(value) ? value : fallback;
  } catch {
    return fallback;
  }
}

function save(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Storage may be disabled. The choice then lasts until the window closes.
  }
}

const isRecord = (value: unknown) => typeof value === "object" && value !== null && !Array.isArray(value);

/** Threads without a project belong to every profile. */
const inProfile = (node: ProjectTreeNode, profileId: string) => node.project.profile_id === profileId || node.project.id === NO_PROJECT;

function lastTouch(node: ProjectTreeNode): number {
  const touched = Date.parse(node.last_touched_at ?? "");
  if (Number.isFinite(touched)) return touched;
  return Math.max(Date.parse(node.project.updated_at) || 0, ...node.threads.map(({ thread }) => Date.parse(thread.updated_at) || 0));
}

/** The minute, so ages stay right without every row keeping its own clock. */
function useNow(): number {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);
  return now;
}

/** Arrow keys walk the rows, left and right fold them. The whole tree is one Tab stop. */
function walkRows(e: KeyboardEvent<HTMLElement>) {
  const target = e.target as HTMLElement;
  if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || target.closest("input, [role=menu]")) return;
  const rows = Array.from(e.currentTarget.querySelectorAll<HTMLElement>("[data-nav-row]"));
  const row =
    target.closest<HTMLElement>("[data-nav-row]") ??
    target.closest("[data-thread-id], [data-project-id]")?.querySelector<HTMLElement>("[data-nav-row]");
  if (!row) return;
  const at = rows.indexOf(row);
  const level = Number(row.dataset.navRow);
  const toggle = row.dataset.navToggle ? row : row.parentElement?.querySelector<HTMLElement>(":scope > [data-nav-toggle]");
  const open = toggle?.getAttribute("aria-expanded") === "true";
  let to: HTMLElement | undefined;
  if (e.key === "ArrowDown") to = rows[at + 1];
  else if (e.key === "ArrowUp") to = rows[at - 1];
  else if (e.key === "Home") to = rows[0];
  else if (e.key === "End") to = rows[rows.length - 1];
  else if (e.key === "ArrowRight") {
    if (toggle && !open) toggle.click();
    else if (toggle) to = rows[at + 1];
  } else if (e.key === "ArrowLeft") {
    if (toggle && open) toggle.click();
    else to = rows.slice(0, at).findLast((other) => Number(other.dataset.navRow) < level);
  } else return;
  e.preventDefault();
  to?.focus();
}

function FoldButton({ open, level, onToggle, className = "", children, ...data }: {
  open: boolean;
  level: number;
  onToggle: () => void;
  className?: string;
  children: ReactNode;
  [data: `data-${string}`]: string | undefined;
}) {
  return (
    <button
      type="button"
      data-nav-row={String(level)}
      data-nav-toggle="true"
      tabIndex={-1}
      aria-expanded={open}
      onClick={onToggle}
      className={`flex w-full items-center gap-1.5 rounded-[9px] px-2 py-1 text-left text-[11.5px] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11 touch:text-[13.5px] ${
        open ? "text-[var(--fg-muted)]" : "text-[var(--fg-subtle)]"
      } ${className}`}
      {...data}
    >
      <ChevronRight className={`h-3 w-3 shrink-0 transition-transform duration-150 ease-out ${open ? "rotate-90" : ""}`} />
      {children}
    </button>
  );
}

const COUNT = "ml-auto shrink-0 rounded-full bg-[var(--surface-elevated)] px-1.5 text-[10px] tabular-nums text-[var(--fg-subtle)]";
const TOOL =
  "flex h-6 min-w-6 touch:min-w-11 items-center justify-center gap-1 rounded-md px-1 text-[11px] text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]";
const FOOT =
  "relative inline-flex h-7 w-7 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-95";

export const Sidebar = memo(function Sidebar({
  nodes,
  profiles = [],
  activeProfileId = null,
  clusterDevices = [],
  defaultThreadHost = "mac",
  sys,
  loaded,
  selectedThreadId,
  selectedProjectId,
  selectedLaneId,
  arrangement,
  width = 264,
  zoom,
  onResetZoom,
  onOpenCommandPalette,
  onOpenTelemetry,
  onAddProject,
  onSelectProfile,
  onCreateProfile,
  onManageProfiles,
  onSearchMessages,
  onOpenOrganizer,
  onOpenAutomations,
  pendingUpdates,
  onOpenUpdates,
  note,
  onOpenSettings,
  onCollapseSidebar,
  ...handlers
}: {
  nodes: ProjectTreeNode[];
  profiles?: WorkspaceProfile[];
  activeProfileId?: string | null;
  clusterDevices?: Machine[];
  defaultThreadHost?: string;
  /** Null until it has arrived. */
  sys: SystemStatusPayload | null;
  /** The projects have arrived. */
  loaded: boolean;
  selectedThreadId: string | null;
  selectedProjectId: string | null;
  selectedLaneId: string | null;
  arrangement: SidebarSettings;
  width?: number;
  zoom: number;
  onResetZoom: () => void;
  onOpenCommandPalette: () => void;
  onOpenTelemetry: () => void;
  onAddProject: () => void;
  onSelectProfile?: (profileId: string | null) => void;
  onCreateProfile?: (body: { name: string; icon: string; color: string }) => Promise<void> | void;
  onManageProfiles?: () => void;
  onSearchMessages: (query: string) => void;
  onSetDefaultThreadHost?: (host: string) => void;
  onSelectProject: (projectId: string) => void;
  onRenameProject: (projectId: string, title: string) => void;
  onHideProject: (project: Project) => void;
  onDeleteProject: (project: Project, fromDisk: boolean) => Promise<void>;
  onOpenFolder: (path: string) => void;
  onCopyPath: (path: string) => void;
  onToggleMaster: (projectId: string, enable: boolean) => void;
  onTogglePin: (projectId: string, pinned: boolean) => void;
  onMoveProjectProfile?: (projectId: string, profileId: string | null) => void;
  onEditProjectIcon?: (project: Project) => void;
  onNewThread: (projectId: string, targetHost?: string) => void;
  onSelectThread: (thread: Thread) => void;
  onPrefetchThread?: (threadId: string) => void;
  onSelectLane: (lane: SubagentLane) => void;
  onOrganize: (threadIds: string[], change: ThreadChange) => void;
  onSnoozeThreads: (threadIds: string[], anchor: MenuAnchor) => void;
  onMoveThreads: (threadIds: string[], anchor: MenuAnchor) => void;
  onStopThread?: (threadId: string) => void;
  onStopThreads: (threadIds: string[]) => void;
  onExportThreads: (threadIds: string[]) => void;
  onOrderPinned: (threadIds: string[]) => void;
  onArrangeProjects: (changes: Partial<SidebarSettings>) => void;
  onRestoreThread: (threadId: string) => Promise<void>;
  onDeleteThread: (threadId: string) => Promise<void>;
  onCopyThreadLink: (threadId: string) => void;
  onTurnIntoProject: (thread: Thread) => void;
  onLead: (thread: Thread, leader: Thread | null) => void;
  onOpenInSplit?: (thread: Thread) => void;
  onForkThread?: (thread: Thread) => void;
  onExportThread?: (thread: Thread) => void;
  onOpenOrganizer?: () => void;
  onOpenAutomations: () => void;
  /** What is waiting to be updated, in words. */
  pendingUpdates?: string;
  onOpenUpdates?: () => void;
  /** Shown above the row of buttons at the foot. */
  note?: ReactNode;
  onOpenSettings?: () => void;
  onCollapseSidebar?: () => void;
}) {
  useShortcuts();
  const now = useNow();
  const botsSummary = useBotsSummary();
  const treeRef = useRef<HTMLElement>(null);
  const pressed = useRef<Element | null>(null);
  const revealed = useRef<string | null>(null);
  const sort = arrangement.project_sort && Object.hasOwn(SORTS, arrangement.project_sort) ? (arrangement.project_sort as ProjectSort) : "recent";
  const [viewButton, setViewButton] = useState<HTMLElement | null>(null);
  const [triage, setTriage] = useState<Triage>("all");
  const [filterOpen, setFilterOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [emptyOpen, setEmptyOpen] = useState(false);
  const [settledOpen, setSettledOpen] = useState<boolean | null>(null);
  const [settledProjects, setSettledProjects] = useState<Record<string, boolean>>({});
  const [settledLimits, setSettledLimits] = useState<Record<string, number>>({});
  const [expanded, setExpanded] = useState<Record<string, boolean>>(() => load("nb-code-open-projects", {}, isRecord));
  /** What was folded or unfolded while filtering. The next filter starts fresh. */
  const [filterFolds, setFilterFolds] = useState<Record<string, boolean>>({});
  const [snoozedOpen, setSnoozedOpen] = useState(false);

  useEffect(() => save("nb-code-open-projects", JSON.stringify(expanded)), [expanded]);

  // Typing never waits for a long list to redraw.
  const deferred = useDeferredValue(query);
  const search = query ? deferred : "";
  const inUse = useListInUse(treeRef);
  /** What a view by state listed last. Opening a thread there often takes it out of that view. */
  const listedBefore = useRef<{ triage: Triage; ids: string[] }>({ triage, ids: [] });
  const byState = triage === "needs_me" || triage === "running";
  // The next row would slide under the pointer, so the open thread stays, and all others too while someone is there.
  const stayingKey = byState && listedBefore.current.triage === triage ? listedBefore.current.ids.filter((id) => inUse || id === selectedThreadId).join() : "";
  const filter = useMemo<SidebarFilter>(
    () => ({ triage, words: search.toLowerCase().split(/\s+/).filter(Boolean), openTurns: sys?.active_thread_ids, staying: new Set(stayingKey.split(",")) }),
    [triage, search, sys?.active_thread_ids, stayingKey],
  );
  const searching = filter.words.length > 0;
  const filtering = searching || triage !== "all";
  useEffect(() => setFilterFolds({}), [triage, search]);

  const onToggleProject = useCallback(
    (projectId: string, open: boolean) => (filtering ? setFilterFolds : setExpanded)((folds) => ({ ...folds, [projectId]: open })),
    [filtering],
  );
  // Each handler keeps its identity, so the rows get one object that does too.
  const on = useMemo<ProjectRowHandlers>(
    () => ({ ...handlers, onToggleProject }),
    [onToggleProject, ...Object.values(handlers)],
  );

  const activeProfile = profiles.find((profile) => profile.id === activeProfileId) ?? null;
  const scoped = useMemo(
    () => (activeProfile ? nodes.filter((node) => inProfile(node, activeProfile.id)) : nodes),
    [nodes, activeProfile],
  );
  const touched = useMemo(() => new Map(nodes.map((node) => [node, lastTouch(node)])), [nodes]);

  /** What decides about the order besides who worked last. A change of it shows at once. */
  const rules = `${sort} ${arrangement.project_order.join()} ${nodes.filter((node) => node.project.pinned).map((node) => node.project.id).sort().join()}`;
  /** How the list was drawn last. While someone uses it, a reply somewhere moves and folds nothing. */
  const shown = useRef<{ rules: string; projects?: string[]; open: Map<string, boolean> }>({ rules, open: new Map() });

  /** Every project, also those of other profiles: an order holds all of them. */
  const inOrder = useMemo(() => {
    const first = (node: ProjectTreeNode) =>
      sort === "active" ? node.active_threads > 0 || node.running_lanes > 0 : sort === "pinned" && Boolean(node.project.pinned || node.project.master_enabled);
    const places = new Map(arrangement.project_order.map((id, at) => [id, at]));
    // One that came later has no place yet, and is first until it gets one.
    const place = (node: ProjectTreeNode) => (sort === "manual" ? places.get(node.project.id) ?? -1 : 0);
    const sorted = [...nodes].sort((a, b) =>
      sort === "alpha"
        ? projectName(a.project.title).localeCompare(projectName(b.project.title), undefined, { sensitivity: "base", numeric: true })
        : place(a) - place(b) || Number(first(b)) - Number(first(a)) || touched.get(b)! - touched.get(a)!,
    );
    return inUse && shown.current.rules === rules ? keepOrder(sorted, shown.current.projects, (node) => node.project.id) : sorted;
  }, [nodes, sort, arrangement.project_order, touched, inUse, rules]);
  const ordered = useMemo(
    () => (activeProfile ? inOrder.filter((node) => inProfile(node, activeProfile.id)) : inOrder),
    [inOrder, activeProfile],
  );

  const loopRows = useLoopSummaries();
  const byProject = useMemo(() => {
    const grouped = new Map<string, LoopSummary[]>();
    const byId = new Map(scoped.map((node) => [node.project.id, node]));
    for (const row of loopRows) {
      const node = byId.get(row.project_id);
      if (!node) continue;
      const chat = node.threads.find(t => t.thread.id === "thr_" + row.id);
      if (triage === "pinned" && chat?.thread.pinned == null) continue;
      if (triage !== "running" && chat && (isSettled(chat) || isSnoozed(chat.thread))) continue;
      if (triage === "running" && !runningLoop(row)) continue;
      if (triage === "needs_me" && !needsOwner(row)) continue;
      if (!projectMatches(node, filter.words) && !(chat && threadMatches(node, chat, filter.words)) && !filter.words.every((word) => row.goal.toLowerCase().includes(word))) continue;
      const group = grouped.get(row.project_id) ?? [];
      group.push(row);
      grouped.set(row.project_id, group);
    }
    return grouped;
  }, [loopRows, scoped, triage, filter.words]);

  const { listed, empty } = useMemo(() => {
    if (filtering) {
      return {
        listed: ordered.filter(
          (node) => byProject.has(node.project.id) || projectThreads(node, filter).length > 0 || (triage === "all" && projectMatches(node, filter.words)),
        ),
        empty: [],
      };
    }
    const isEmpty = ({ threads, project: { id, pinned } }: ProjectTreeNode) =>
      threads.length === 0 && !byProject.has(id) && id !== selectedProjectId && (id === NO_PROJECT || (!activeProfile && !pinned));
    return { listed: ordered.filter((node) => !isEmpty(node)), empty: ordered.filter((node) => isEmpty(node) && node.project.id !== NO_PROJECT) };
  }, [ordered, filtering, filter, triage, activeProfile, selectedProjectId, byProject]);

  /** Settled threads by project, the latest first. A filter by state leaves them out. */
  const settled = useMemo(() => {
    if (triage !== "all") return [];
    return scoped
      .map((node) => {
        const whole = projectMatches(node, filter.words);
        // One with a leader is among its threads, and here only for who searches.
        const under = filter.words.length ? null : underTheirLeader(node, node.threads);
        return { node, threads: node.threads.filter((tn) => isSettled(tn) && !under?.has(tn) && (whole || threadMatches(node, tn, filter.words))) };
      })
      .filter(({ threads }) => threads.length > 0)
      .map((group) => ({ ...group, latest: Math.max(...group.threads.map((tn) => Date.parse(tn.thread.updated_at) || 0)) }))
      .sort((a, b) => b.latest - a.latest);
  }, [scoped, triage, filter]);
  const settledCount = settled.reduce((sum, { threads }) => sum + threads.length, 0);

  const counts = useMemo(() => {
    const threads = scoped.flatMap((node) => node.threads);
    const count = (id: Triage) => threads.filter((tn) => !isSettled(tn) && !isSnoozed(tn.thread) && inTriage(tn, id));
    const projects = new Set(scoped.map((node) => node.project.id));
    const loops = loopRows.filter((row) => projects.has(row.project_id));
    const putAway = new Set(threads.filter(t => isSettled(t) || isSnoozed(t.thread)).map(t => t.thread.id));
    const unique = (chats: typeof threads, accepts: (row: LoopSummary) => boolean) =>
      new Set([...chats.map(t => t.thread.id), ...loops.filter(accepts).map(row => "thr_" + row.id)]).size;
    return {
      all: 0, needs_me: unique(count("needs_me"), row => !putAway.has("thr_" + row.id) && needsOwner(row)),
      running: unique(runningThreads(scoped, sys?.active_thread_ids), runningLoop), pinned: count("pinned").length,
    };
  }, [scoped, sys?.active_thread_ids, loopRows]);

  /** Snoozed threads of every project, the first to come back first. */
  const snoozed = useMemo(
    () =>
      triage === "all"
        ? byWakeTime(scoped.flatMap((node) => node.threads.filter((tn) => isSnoozed(tn.thread) && (projectMatches(node, filter.words) || threadMatches(node, tn, filter.words)))))
        : [],
    [scoped, triage, filter],
  );

  /** The most urgent of what waits for the person, for the colour of its count. */
  const waiting = useMemo(() => {
    const top = topStatus(scoped.flatMap((node) => node.threads.filter((tn) => inTriage(tn, "needs_me"))));
    return top ? STATUS[top.status].color : "var(--fg-muted)";
  }, [scoped]);

  /** What tells projects with the same name apart: their folder, or the folder around it when that has the same name too. */
  const places = useMemo(() => {
    const byName = new Map<string, ProjectTreeNode[]>();
    for (const node of nodes) {
      const name = projectName(node.project.title).toLowerCase();
      byName.set(name, [...(byName.get(name) ?? []), node]);
    }
    const folder = (node: ProjectTreeNode, up: number) => node.project.workspace_root.split(/[\\/]/).filter(Boolean).at(-1 - up) ?? "/";
    return new Map(
      [...byName.values()]
        .filter((group) => group.length > 1)
        .flatMap((group) => {
          const up = new Set(group.map((node) => folder(node, 0))).size > 1 ? 0 : 1;
          return group.map((node) => [node.project.id, folder(node, up)] as const);
        }),
    );
  }, [nodes]);

  const isOpen = (node: ProjectTreeNode) =>
    filtering
      ? filterFolds[node.project.id] ?? (triage !== "all" || !projectMatches(node, filter.words))
      : expanded[node.project.id] ??
        (node.project.id === selectedProjectId ||
          ((inUse ? shown.current.open.get(node.project.id) : undefined) ?? node.threads.some((tn) => threadStatus(tn) !== "idle")));
  const allOpen = listed.every(isOpen);

  // Opening a thread from anywhere unfolds its project, and it stays unfolded: closing it again would move the list under the pointer.
  const holder = nodes.find((node) => node.threads.some((tn) => tn.thread.id === selectedThreadId));
  const holderId = holder?.project.id;
  const selectedSettled = holder?.threads.some((tn) => tn.thread.id === selectedThreadId && isSettled(tn)) ?? false;
  useEffect(() => {
    if (!holderId) return;
    if (selectedSettled) {
      setSettledOpen(true);
      setSettledProjects((folds) => ({ ...folds, [holderId]: true }));
    } else {
      setExpanded((folds) => (folds[holderId] ? folds : { ...folds, [holderId]: true }));
    }
  }, [selectedThreadId, holderId, selectedSettled]);
  useKeepsPlace(treeRef, `${triage} ${search} ${activeProfileId ?? ""} ${sort}`, inUse);
  useEffect(() => {
    listedBefore.current = { triage, ids: byState ? listed.flatMap((node) => projectThreads(node, filter).map((tn) => tn.thread.id)) : [] };
  });
  useEffect(() => {
    shown.current = {
      rules,
      projects: inOrder.map((node) => node.project.id),
      open: filtering ? shown.current.open : new Map(listed.map((node) => [node.project.id, isOpen(node)])),
    };
  });
  // After every render: the row of a thread opened from somewhere else (search, a shortcut) can come later than the thread.
  useEffect(() => {
    revealed.current = revealThread(treeRef.current!, selectedThreadId, revealed.current);
  });

  const project = (node: ProjectTreeNode) => {
    const id = node.project.id;
    return (
      <ProjectItem
        key={id}
        node={node}
        loops={byProject.get(id)}
        place={places.get(id)}
        profiles={profiles}
        machines={clusterDevices}
        defaultHost={defaultThreadHost}
        selected={id === selectedProjectId}
        selectedThreadId={id === holderId ? selectedThreadId : null}
        selectedLaneId={id === holderId ? selectedLaneId : null}
        open={isOpen(node)}
        filter={filter}
        touchedAt={touched.get(node)!}
        wide={width >= 300}
        hold={inUse}
        now={now}
        on={on}
      />
    );
  };

  const pinned = useMemo(
    () => nodes.flatMap((node) => node.threads.filter((tn) => tn.thread.pinned != null)).sort((a, b) => a.thread.pinned! - b.thread.pinned!).map((tn) => tn.thread.id),
    [nodes],
  );
  const pickable = useMemo(
    () => new Set([...scoped.flatMap((node) => (filtering ? projectThreads(node, filter) : node.threads)), ...settled.flatMap((group) => group.threads), ...snoozed].map((tn) => tn.thread.id)),
    [scoped, filtering, filter, settled, snoozed],
  );
  const picking = useThreadPicking(selectedThreadId, pickable);
  const drag = useSidebarDrag({
    pinned,
    projects: inOrder.map((node) => node.project.id),
    on: {
      onOrderPinned: handlers.onOrderPinned,
      onMoveTo: (ids, project_id) => handlers.onOrganize(ids, { action: "move", project_id }),
      onOpenBeside: handlers.onOpenInSplit && ((id) => handlers.onOpenInSplit!(nodes.flatMap((node) => node.threads).find((tn) => tn.thread.id === id)!.thread)),
      onOrderProjects: (project_order) => handlers.onArrangeProjects({ project_sort: "manual", project_order }),
    },
  });

  const names = useMemo(() => new Map(nodes.map((node) => [node.project.id, projectName(node.project.title)])), [nodes]);
  const localModels = sys?.cluster?.local_router_ok ? sys.cluster.local_models_count : 0;
  // Rented hours are no model, and a plan that says nothing or can't be asked is none that agents can count on.
  const pools: Array<NonNullable<SystemStatusPayload["cluster"]>["pools"][number] & { hours?: object | null }> = sys?.cluster?.pools ?? [];
  const planPools = pools.filter((pool) => !pool.hours && pool.pool !== "account-program");
  const subscriptions = planPools
    .filter((pool) => !["exhausted", "not_reported", "signed_out", "error"].includes(pool.status))
    .reduce((count, pool) => count + (pool.subscriptions?.length ? (pool.healthy_accounts ?? 0) : 1), 0);
  const sources = [localModels > 0 && `${localModels} local`, subscriptions > 0 && `${subscriptions} subscription${subscriptions === 1 ? "" : "s"}`].filter(Boolean);
  const reportingPools = planPools.flatMap((pool) => {
    const left = totalOf(pool.subscriptions)?.now ?? pool.left_percent;
    return left == null ? [] : [{ pool: pool.pool, status: pool.status, left }];
  });
  const lowestHealthy = reportingPools
    .filter((pool) => pool.status !== "exhausted" && pool.left > 0)
    .reduce<number | null>((min, pool) => (min == null ? pool.left : Math.min(min, pool.left)), null);
  const usageDot = !sys?.cluster
    ? null
    : subscriptions === 0 && sources.length === 0
      ? "var(--danger)"
      : planPools.some((pool) => pool.status === "error" || pool.status === "signed_out" || pool.status === "exhausted") || (lowestHealthy != null && lowestHealthy <= 15)
        ? "var(--warning)"
        : subscriptions > 0
          ? "var(--success)"
          : null;
  const topPoolHints = reportingPools
    .slice(0, 3)
    .map((pool) => `${pool.pool} ${Math.round(pool.left)}%`);
  const noProjects = loaded && nodes.length === 0;
  const nothingFound = filtering && listed.length === 0 && settledCount === 0 && snoozed.length === 0;
  const settledShown = settledOpen ?? false;

  /** Where a new thread goes. */
  // A successful start should reveal the live row even when a blank thread was
  // reused and selection didn't change. Failed or superseded starts emit nothing.
  useEffect(() => {
    const started = (event: Event) => {
      const id = (event as CustomEvent<string>).detail;
      revealed.current = null;
      setFilterOpen(false);
      setQuery("");
      setTriage("all");
      setExpanded(before => ({ ...before, [id]: true }));
      if (activeProfileId && !scoped.some(n => n.project.id === id)) onSelectProfile?.(null);
    };
    window.addEventListener("nb-thread-started", started);
    return () => window.removeEventListener("nb-thread-started", started);
  }, [activeProfileId, scoped, onSelectProfile]);
  const exact = searching && listed.find(n => projectName(n.project.title).toLowerCase() === search.trim().toLowerCase());
  const match = exact || (searching && listed.length === 1 && projectMatches(listed[0], filter.words) ? listed[0] : undefined);
  const here = match ?? nodes.find((node) => node.project.id === selectedProjectId) ?? listed[0];
  return (
    <aside data-navigation-rail
      style={{
        width,
        contain: "layout style",
        ...(activeProfile && { "--rail-tint": activeProfile.color }),
      }}
      className="nb-rail flex shrink-0 flex-col bg-[var(--sidebar)]"
    >
      <div className="flex h-12 shrink-0 items-center justify-between gap-1.5 pl-3 pr-2.5">
        <NBCodeLogo onClick={onOpenSettings} />
        <div className="flex shrink-0 items-center gap-0.5">
          {zoom !== 1 && (
            <Tooltip label="Reset zoom" shortcut="⌘0" side="bottom">
              <button
                type="button"
                aria-label={`Zoom ${Math.round(zoom * 100)}%, reset`}
                onClick={onResetZoom}
                className="rounded-md bg-[var(--surface-elevated)] px-1.5 py-0.5 text-[10px] tabular-nums text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              >
                {Math.round(zoom * 100)}%
              </button>
            </Tooltip>
          )}
          {onCollapseSidebar && (
            <Tooltip label="Hide sidebar" shortcut={KEYS.sidebar} side="bottom">
              <button type="button" data-hide-sidebar-btn="true" onClick={onCollapseSidebar} className={FOOT}>
                <PanelLeftClose className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
          )}
        </div>
      </div>

      <div className="flex shrink-0 flex-col gap-1.5 px-2.5 pb-2">
        <div className="flex items-center gap-1.5">
          <Tooltip label="New thread" hint={here ? `In ${projectName(here.project.title)}` : "Add a project first"} shortcut={KEYS.newThread} side="bottom">
            <button
              type="button"
              data-sidebar-new-thread="true"
              onClick={() => (here ? handlers.onNewThread(here.project.id) : onAddProject())}
              className="nb-side-action group/new min-w-0 flex-1 gap-2 pl-2.5 pr-2 text-left font-medium"
            >
              <SquarePen className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
              <span className="min-w-0 flex-1 truncate">New thread</span>
              <span className="text-[10.5px] font-normal text-[var(--fg-subtle)] touch:hidden">{KEYS.newThread}</span>
            </button>
          </Tooltip>
          <Tooltip label="Search and commands" hint="Jump to any project, thread or action" shortcut={KEYS.palette} side="bottom">
            <button type="button" data-open-cmdk-btn="true" onClick={onOpenCommandPalette} className="nb-side-action w-8 shrink-0 justify-center text-[var(--fg-muted)] touch:w-11">
              <Search className="h-3.5 w-3.5 touch:h-4 touch:w-4" />
            </button>
          </Tooltip>
        </div>
        <div className="flex items-center gap-1.5">
          <Tooltip
            label="Bots"
            hint={botsSummary.total > 0 ? `${botsSummary.active} active · ${botsSummary.working} working across your projects` : "Deploy Terry & autonomous project assistants"}
            side="bottom"
          >
            <button
              type="button"
              data-open-bots
              aria-label={botsSummary.total > 0 ? `Bots, ${botsSummary.active} active` : "Bots"}
              onClick={() => openBots({ projectId: here && here.project.id !== NO_PROJECT ? here.project.id : undefined })}
              className="nb-side-action min-w-0 flex-1 justify-center gap-1.5 px-2 font-medium text-[var(--fg-muted)]"
            >
              <svg className="h-3.5 w-3.5 shrink-0 text-[#e11d48]" viewBox="0 0 24 24" aria-hidden>
                <path
                  fill="currentColor"
                  d="M12 7.5 10.6 6 9.5 7.7 4.2 6.3 6.8 9.8 2.5 10.8 7.8 13l2-1.2L12 17.5l2.2-5.7 2 1.2 5.3-2.2-4.3-1 2.6-3.5-5.3 1.4-1.1-1.7z"
                />
              </svg>
              <span className="truncate">Bots</span>
              {botsSummary.total > 0 && (
                <span className="rounded-full bg-[color-mix(in_srgb,var(--accent)_16%,transparent)] px-1 text-[10px] tabular-nums text-[var(--fg)]">
                  {botsSummary.total}
                </span>
              )}
            </button>
          </Tooltip>
          {here && here.project.id !== NO_PROJECT && (
            <Tooltip label="Loops" hint={`Goals and tasks in ${projectName(here.project.title)}`} side="bottom">
              <button
                type="button"
                data-open-loops
                aria-label="Loops"
                onClick={() => openLoops(here.project.id)}
                className="nb-side-action min-w-0 flex-1 justify-center gap-1.5 px-2 font-medium text-[var(--fg-muted)]"
              >
                <LoopIcon className="h-4 w-4 shrink-0" />
                <span className="truncate">Loops</span>
              </button>
            </Tooltip>
          )}
        </div>
      </div>

      {nodes.length > 0 && (
        <div className="shrink-0 px-2.5 pb-1.5" data-sidebar-triage-bar="true">
          <div role="group" aria-label="Show threads" className="nb-segmented-glass flex gap-0.5 rounded-[10px] p-0.5 text-[10px] touch:flex-wrap touch:text-[12.5px]">
            {TRIAGE.map(({ id, label, hint }) => (
              <Tooltip key={id} label={label} hint={hint} side="bottom" delay={400}>
                <button
                  type="button"
                  aria-pressed={triage === id}
                  aria-label={counts[id] > 0 ? `${label}, ${counts[id]}` : label}
                  data-triage-filter={id}
                  onClick={() => setTriage(id)}
                  className={`inline-flex min-w-0 flex-auto touch:min-w-11 items-center justify-center gap-1 rounded-[7px] px-1 py-1 font-medium transition-colors duration-150 ${
                    triage === id ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                  }`}
                >
                  <span className="truncate">{label}</span>
                  {counts[id] > 0 && (
                    <span
                      style={{ "--tone": id === "needs_me" ? waiting : id === "running" ? "var(--accent)" : "var(--fg-muted)" } as React.CSSProperties}
                      className="rounded-full bg-[color-mix(in_srgb,var(--tone)_15%,transparent)] px-1 tabular-nums leading-[1.35] text-[color-mix(in_srgb,var(--tone)_82%,var(--fg))]"
                    >
                      {counts[id]}
                    </span>
                  )}
                </button>
              </Tooltip>
            ))}
          </div>
        </div>
      )}

      <div className="shrink-0 px-2.5 pb-2">
        {!filterOpen && (
          <button type="button" data-find-project className="nb-rail-find flex w-full items-center gap-2 px-2.5 text-left text-xs text-[var(--fg-muted)]" onClick={() => setFilterOpen(true)}>
            <Search size={14} /><span className="truncate">Find a project or thread</span>
          </button>
        )}
        {filterOpen && (
          <div className="nb-rail-find flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)]/80 px-2 py-1 focus-within:border-[var(--accent)]/60">
            <Search className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
            <input
              autoFocus
              data-sidebar-filter="true"
              aria-label="Filter projects and threads"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return;
                const rows = treeRef.current!.querySelectorAll<HTMLElement>("[data-nav-row]");
                if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "n" && match) {
                  e.preventDefault();
                  e.stopPropagation();
                  handlers.onNewThread(match.project.id);
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  setQuery("");
                  if (!query) setFilterOpen(false);
                } else if (e.key === "ArrowDown") {
                  e.preventDefault();
                  rows[0]?.focus();
                } else if (e.key === "Enter" && searching) {
                  e.preventDefault();
                  if (match) {
                    handlers.onSelectProject(match.project.id);
                    setFilterFolds(folds => ({...folds, [match.project.id]: true}));
                  } else {
                    const live = Array.from(rows).find(row => row.closest("[data-project-block] [data-thread-id]"));
                    (live ?? rows[0])?.click();
                  }
                }
              }}
              placeholder="Filter projects and threads"
              className="min-w-0 flex-1 bg-transparent text-[12px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:outline-none"
            />
            {query && (
              <Tooltip label="Clear" side="bottom">
                <button type="button" onClick={() => setQuery("")} aria-label="Clear filter" className="inline-flex items-center justify-center text-[var(--fg-subtle)] hover:text-[var(--fg)]">
                  <X className="h-3 w-3" />
                </button>
              </Tooltip>
            )}
            {!query && <button type="button" aria-label="Close filter" className="p-1" onClick={() => setFilterOpen(false)}><X size={14} /></button>}
          </div>
        )}

      </div>
      <nav
        ref={treeRef}
        aria-label="Projects and threads"
        // Only once it has something. iOS never listed what came into this box later, if it could have the focus while it
        // was still empty, so VoiceOver had no projects to read when they took a moment to arrive.
        tabIndex={nodes.length ? 0 : undefined}
        {...picking}
        onPointerDown={drag.onPointerDown}
        onMouseDownCapture={(e) => {
          // The browser moves the focus right after this event, also for a tap.
          pressed.current = e.target as Element;
          window.setTimeout(() => (pressed.current = null));
        }}
        onKeyDown={(e) => drag.onKeyDown(e) || walkRows(e)}
        onFocus={(e) => {
          const nav = e.currentTarget;
          nav.tabIndex = -1; // Shift+Tab from a row leaves the tree instead of landing here again.
          if (e.target === nav) focusInList(nav, pressed.current);
        }}
        onBlur={(e) => {
          if (!e.currentTarget.contains(e.relatedTarget)) e.currentTarget.tabIndex = 0;
        }}
        style={{ scrollbarGutter: "stable", overflowAnchor: "none" }}
        className="flex-1 space-y-4 overflow-y-auto px-2 pb-3 focus:outline-none"
      >
        {noProjects && (
          <div data-sidebar-empty="true" className="mt-6 px-3 text-center text-[12px] text-[var(--fg-muted)]">
            <p>Your projects and their threads will be listed here.</p>
            <button type="button" onClick={onAddProject} className="mt-3 rounded-lg bg-[var(--accent-soft)] px-3 py-1.5 font-medium text-[var(--accent)] transition hover:brightness-110 active:scale-95">
              Add a project
            </button>
          </div>
        )}

        {nodes.length > 0 && (
          <section>
            <div className="mb-1 flex items-center justify-between gap-1 pl-2.5 text-xs touch:text-[13px]">
              <span className="truncate font-semibold" style={{ color: activeProfile ? `color-mix(in srgb, ${activeProfile.color} 72%, var(--fg))` : "var(--fg-subtle)" }}>
                {activeProfile?.name ?? "Projects"}
              </span>
              <div className="flex shrink-0 items-center">
                <Tooltip label="Filter, sort and organize" side="bottom" disabled={viewButton !== null}>
                  <button
                    type="button"
                    data-sidebar-view-btn="true"
                    aria-haspopup="menu"
                    aria-expanded={viewButton !== null}
                    onClick={(e) => setViewButton(viewButton ? null : e.currentTarget)}
                    className={TOOL}
                  >
                    <MoreHorizontal className="h-3.5 w-3.5" />
                  </button>
                </Tooltip>
                <Tooltip label="Add a project" hint="Start a new one, open a folder or clone a repository" side="bottom">
                  <button type="button" data-new-project-trigger="true" onClick={onAddProject} className={TOOL}>
                    <Plus className="h-3.5 w-3.5 touch:h-4 touch:w-4" />
                  </button>
                </Tooltip>
              </div>
            </div>
            {viewButton && (
              <RowMenu anchor={{ button: viewButton }} label="Filter, sort and organize" onClose={() => setViewButton(null)}>
                <MenuItem
                  icon={ListFilter}
                  data-sidebar-filter-btn="true"
                  onSelect={() => {
                    setFilterOpen(!filterOpen);
                    setQuery("");
                  }}
                >
                  {filterOpen ? "Close the filter" : "Filter by name"}
                </MenuItem>
                {listed.length > 1 && (
                  <MenuItem
                    icon={allOpen ? ChevronsDownUp : ChevronsUpDown}
                    data-collapse-all-projects="true"
                    onSelect={() => {
                      const folds = Object.fromEntries(listed.map((node) => [node.project.id, !allOpen]));
                      (filtering ? setFilterFolds : setExpanded)((current) => ({ ...current, ...folds }));
                    }}
                  >
                    {allOpen ? "Collapse all projects" : "Expand all projects"}
                  </MenuItem>
                )}
                {onOpenOrganizer && (
                  <MenuItem icon={Layers} data-open-organizer="true" hint={places.size > 0 ? `${places.size} share a name with another` : undefined} onSelect={onOpenOrganizer}>
                    Organize projects…
                  </MenuItem>
                )}
                <MenuDivider />
                <div className="px-2.5 py-1 text-[11px] font-semibold text-[var(--fg-subtle)]">Sort by</div>
                {(Object.keys(SORTS) as ProjectSort[]).map((value) => (
                  <MenuItem
                    key={value}
                    checked={sort === value}
                    hint={SORTS[value].hint}
                    onSelect={() => {
                      handlers.onArrangeProjects({ project_sort: value, ...(value === "manual" && { project_order: inOrder.map((node) => node.project.id) }) });
                    }}
                  >
                    {SORTS[value].label}
                  </MenuItem>
                ))}
              </RowMenu>
            )}

            <div className="space-y-0.5">{listed.map(project)}</div>
            {nothingFound && (
              <div data-triage-empty="true" className="mt-2 rounded-xl border border-dashed border-[var(--border-strong)] px-3 py-4 text-center text-[12px] text-[var(--fg-muted)]">
                <p className="break-words">
                  {searching ? `No project or thread is named like “${search.trim()}”${triage === "all" ? "" : " in this view"}.` : TRIAGE.find(({ id }) => id === triage)!.empty}
                </p>
                <div className="mt-2 flex flex-wrap justify-center gap-1.5">
                  {searching && (
                    <button type="button" onClick={() => onSearchMessages(query.trim())} className="rounded-md bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent)] hover:brightness-110">
                      Search in messages
                    </button>
                  )}
                  {triage !== "all" && (
                    <button type="button" onClick={() => setTriage("all")} className="rounded-md bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent)] hover:brightness-110">
                      Show all threads
                    </button>
                  )}
                </div>
              </div>
            )}
            {activeProfile && !filtering && listed.length === 0 && (
              <div className="mt-2 rounded-xl border border-dashed border-[var(--border-strong)] p-3 text-center text-[12px] text-[var(--fg-muted)]">
                <p>No projects in {activeProfile.name} yet. Add one here, or move one in from its menu.</p>
                <button type="button" onClick={onAddProject} className="mt-2 rounded-md bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent)] hover:brightness-110">
                  Add a project
                </button>
              </div>
            )}
          </section>
        )}

        {empty.length > 0 && (
          <section>
            <FoldButton open={emptyOpen} level={0} onToggle={() => setEmptyOpen(!emptyOpen)} data-empty-projects-toggle="true">
              <span>No threads yet</span>
              <span className={COUNT}>{empty.length}</span>
            </FoldButton>
            {emptyOpen && <div className="mt-0.5 space-y-0.5 pl-1">{empty.map(project)}</div>}
          </section>
        )}

        {snoozed.length > 0 && (
          <section data-snoozed-section="true" className="border-t border-[var(--border)]/70 pt-2.5">
            <FoldButton open={searching || snoozedOpen} level={0} onToggle={() => setSnoozedOpen(!snoozedOpen)} data-snoozed-toggle="true">
              <AlarmClock className="h-3.5 w-3.5 shrink-0" />
              <span>Snoozed</span>
              <span className={COUNT}>{snoozed.length}</span>
            </FoldButton>
            {(searching || snoozedOpen) && (
              <div data-snoozed-list="true" className="ml-3.5 mt-0.5 space-y-0.5 border-l border-[var(--border)]/70 pl-2">
                {snoozed.map((tn) => (
                  <ThreadRow
                    key={tn.thread.id}
                    tn={tn}
                    projectTitle={names.get(tn.thread.project_id) ?? ""}
                    note={`Until ${wakeTime(tn.thread.snoozed_until!, new Date(now))} · ${names.get(tn.thread.project_id)}`}
                    active={tn.thread.id === selectedThreadId}
                    selectedLaneId={selectedLaneId}
                    now={now}
                    on={on}
                  />
                ))}
              </div>
            )}
          </section>
        )}

        {settledCount > 0 && (
          <section data-settled-section="true" className="border-t border-[var(--border)]/70 pt-2.5">
            <FoldButton open={searching || settledShown} level={0} onToggle={() => setSettledOpen(!settledShown)} data-settled-root-toggle="true">
              <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-[var(--success)]/80" />
              <span>Settled</span>
              <span className={COUNT}>{settledCount}</span>
            </FoldButton>
            {(searching || settledShown) && (
              <div data-settled-projects="true" className="mt-0.5 space-y-0.5 pl-1">
                {settled.map(({ node, threads }) => {
                  const id = node.project.id;
                  const open = searching || (settledProjects[id] ?? false);
                  const limit = settledLimits[id] ?? SETTLED_FIRST;
                  const visible = open ? threads.filter((tn, i) => i < limit || tn.thread.id === selectedThreadId) : [];
                  const title = projectName(node.project.title);
                  return (
                    <div key={id}>
                      <FoldButton open={open} level={1} onToggle={() => setSettledProjects((folds) => ({ ...folds, [id]: !open }))} data-settled-toggle={id}>
                        <ProjectIcon iconPath={node.project.icon_path} title={title} size={14} className={node.project.icon_path ? "" : "opacity-70"} />
                        <span className="min-w-0 truncate">{title}</span>
                        <span className={COUNT}>{threads.length}</span>
                      </FoldButton>
                      {open && (
                        <div data-settled-list={id} className="ml-3.5 mt-0.5 space-y-0.5 border-l border-[var(--border)]/70 pl-2">
                          {visible.map((tn) => (
                            <ThreadRow
                              key={tn.thread.id}
                              tn={tn}
                              projectTitle={title}
                              active={tn.thread.id === selectedThreadId}
                              selectedLaneId={selectedLaneId}
                              now={now}
                              on={on}
                            />
                          ))}
                          {(threads.length > visible.length || limit > SETTLED_FIRST) && (
                            <MoreButton
                              hidden={threads.length - visible.length}
                              step={SETTLED_MORE}
                              noun="thread"
                              onClick={() => setSettledLimits((limits) => ({ ...limits, [id]: threads.length > visible.length ? limit + SETTLED_MORE : SETTLED_FIRST }))}
                            />
                          )}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}
      </nav>
      {drag.drawing}
      <SelectionBar nodes={nodes} listRef={treeRef} on={handlers} />

      {note}
      <div data-rail-tools className="relative flex min-h-11 shrink-0 items-center gap-1 border-t border-[var(--border)] px-2 touch:min-h-14">
        {profiles.length > 0 && nodes.length > 0 && onSelectProfile && (
          <SidebarProfiles
            nodes={nodes}
            profiles={profiles}
            activeProfile={activeProfile}
            onSelectProfile={onSelectProfile}
            onCreateProfile={onCreateProfile}
            onManageProfiles={onManageProfiles}
          />
        )}
        <div className="ml-auto flex shrink-0 items-center">
          {onOpenUpdates && pendingUpdates && (
            <Tooltip label="Updates ready" hint={pendingUpdates} side="top">
              <button type="button" data-sidebar-updates="true" aria-label={`Updates ready: ${pendingUpdates}`} onClick={onOpenUpdates} className={`${FOOT} text-[var(--accent)]`}>
                <ArrowUpCircle className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
          )}
          <Tooltip
            label="Usage & plans"
            hint={topPoolHints.length > 0 ? topPoolHints.join(" · ") : sources.join(" · ") || "Subscriptions, hubs, compute hours & local models"}
            side="top"
          >
            <button
              type="button"
              data-open-telemetry="true"
              aria-haspopup="dialog"
              aria-label="Usage and plans"
              onClick={onOpenTelemetry}
              className={`${FOOT} relative`}
            >
              <Gauge className="h-4 w-4" />
              {usageDot && (
                <span
                  aria-hidden
                  className="absolute right-1.5 top-1.5 h-1.5 w-1.5 rounded-full ring-1 ring-[var(--sidebar)]"
                  style={{ background: usageDot }}
                />
              )}
            </button>
          </Tooltip>
          <Tooltip label="Automations" hint="Run a prompt on a schedule" side="top">
            <button type="button" data-open-automations="true" onClick={onOpenAutomations} className={FOOT}>
              <CalendarClock className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
          <Tooltip label="Settings" shortcut={KEYS.settings} side="top">
            <button type="button" data-open-settings="true" onClick={onOpenSettings} className={FOOT}>
              <Settings2 className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        </div>
      </div>
    </aside>
  );
});
