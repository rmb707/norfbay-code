import { Infinity as LoopIcon } from "lucide-react";
import { openLoops } from "../openLoops";
import { openBots } from "../openBots";
import { flushSync } from "react-dom";
import { Fragment, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlarmClock,
  AppWindow,
  Archive,
  ArrowUpCircle,
  Bell,
  BellOff,
  BellRing,
  Bot,
  CalendarClock,
  ChartColumn,
  CheckCircle2,
  CircleDot,
  CloudUpload,
  Columns2,
  Compass,
  Crosshair,
  Download,
  FileDiff,
  FileDown,
  FileText,
  Folder,
  FolderInput,
  FolderPlus,
  GitFork,
  GitPullRequest,
  Globe,
  History,
  Keyboard,
  Lasso,
  Layers,
  Link2,
  MessageSquare,
  MessagesSquare,
  PanelLeft,
  Pencil,
  Pin,
  PinOff,
  Play,
  Plug,
  Plus,
  RotateCcw,
  Search,
  SlidersHorizontal,
  Smartphone,
  Sparkles,
  Square,
  SquarePen,
  Terminal,
  Ticket,
  Wrench,
  type LucideIcon,
} from "lucide-react";
import { openAgents, openPastConversations } from "../codingAgents";
import { openJira } from "../jira/jira";
import { openThreadWindow } from "../deepLinks";
import { NO_PROJECT } from "../noProject";
import { errorText } from "../api";
import { describeRun, openActions, openAddress, projectActions, runAction, shortAddress } from "../actions/actions";
import { useActions } from "../actions/useActions";
import { projectName } from "../modelLabels";
import { useModalDialog } from "../hooks/useModalDialog";
import { toggleMute, useAlerts } from "../notices/alerts";
import { KEYS, keysHere } from "../shortcuts";
import { openShowAndTell, shortcutText, useShowAndTell } from "../show/showAndTell";
import { openPullRequest } from "../pulls/pulls";
import { STATUS, threadStatus } from "../threadStatus";
import type { ProjectTreeNode, SubagentLane, Thread, ThreadChange } from "../types";
import type { BrowserTask } from "./BrowserPane";
import { uncover } from "./FullWindow";
import type { SettingsSection } from "./SettingsModal";
import { relTime } from "./SidebarThread";

interface PaletteRow {
  id: string;
  title: string;
  subtitle: string;
  icon: LucideIcon;
  tone?: string;
  /** A shortcut, or how long ago a thread was used. */
  aside?: string;
  keys?: string;
  projectId?: string;
  run: () => void;
}

/** Whether the words appear one after the other, so “thread 2 project 1” doesn't mean thread 1 of project 2. */
function inOrder(text: string, words: string[]): boolean {
  let from = 0;
  return words.every((word) => {
    const at = text.indexOf(word, from);
    from = at + word.length;
    return at >= 0;
  });
}

/** Rows containing every typed word, closest title match first (0 is the exact title); ties keep their order. */
function bestMatches(rows: PaletteRow[], query: string, limit: number): { rows: PaletteRow[]; best: number } {
  const words = query.split(/\s+/);
  const rank = (row: PaletteRow) => {
    const title = row.title.toLowerCase();
    const subtitle = row.subtitle.toLowerCase();
    if (!words.every((word) => title.includes(word) || subtitle.includes(word))) return -1;
    if (title === query) return 0;
    if (title.startsWith(query)) return 1;
    if (title.includes(` ${query}`)) return 2;
    if (inOrder(`${title} ${subtitle}`, words) || inOrder(`${subtitle} ${title}`, words)) return 3;
    return title.includes(words[0]) ? 4 : 5;
  };
  const found = rows
    .map((row) => ({ row, at: rank(row) }))
    .filter(({ at }) => at >= 0)
    .sort((a, b) => a.at - b.at)
    .slice(0, limit);
  return { rows: found.map(({ row }) => row), best: found[0]?.at ?? Infinity };
}

export function CommandPalette({
  nodes,
  projectId,
  thread,
  onSelectProject,
  onSelectThread,
  onSelectLane,
  onNewThread,
  onTurnIntoProject,
  onCreateProject,
  onSearchMessages,
  onManageProfiles,
  onEnableMaster,
  onShowAgents,
  onTogglePty,
  onToggleBrowser,
  onBrowserTask,
  onToggleSidebar,
  onOpenDiff,
  onOpenFile,
  onSyncDrive,
  onOpenImporter,
  onOpenConnectors,
  onOpenWalkthrough,
  onOpenUpdates,
  onOpenWhatsNew,
  onOpenOrganizer,
  onOpenAutomations,
  onOpenShortcuts,
  onOpenSettings,
  onOpenUsage,
  onOpenHealth,
  onSplitThread,
  onCompareModels,
  onJumpNextAttention,
  onRenameThread,
  onSettleThread,
  onOrganize,
  onSnoozeThread,
  onMoveThread,
  onCopyThreadLink,
  onExportThread,
  onForkThread,
  onNotify,
  onClose,
}: {
  nodes: ProjectTreeNode[];
  /** What is open now. Commands about a thread or project act on these. */
  projectId: string | null;
  thread: Thread | null;
  onSelectProject: (projectId: string) => void;
  onSelectThread: (thread: Thread) => void;
  onSelectLane: (lane: SubagentLane) => void;
  onNewThread: (projectId: string) => void;
  onTurnIntoProject: (thread: Thread) => void;
  onCreateProject: () => void;
  onSearchMessages: (query: string) => void;
  onManageProfiles: () => void;
  onEnableMaster: (projectId: string) => void;
  onShowAgents: () => void;
  onTogglePty: () => void;
  onToggleBrowser: () => void;
  onBrowserTask: (task: BrowserTask) => void;
  onToggleSidebar: () => void;
  onOpenDiff: () => void;
  onOpenFile: () => void;
  onSyncDrive?: () => void;
  onOpenImporter: () => void;
  onOpenConnectors: () => void;
  onOpenWalkthrough: () => void;
  onOpenUpdates: () => void;
  onOpenWhatsNew: () => void;
  onOpenOrganizer: () => void;
  onOpenAutomations: () => void;
  onOpenShortcuts: () => void;
  onOpenSettings: (section?: SettingsSection) => void;
  onOpenUsage: () => void;
  onOpenHealth: () => void;
  onSplitThread?: () => void;
  onCompareModels?: () => void;
  onJumpNextAttention: () => void;
  onRenameThread: () => void;
  onSettleThread: (threadId: string, settled: boolean) => void;
  onOrganize: (threadId: string, change: ThreadChange) => void;
  onSnoozeThread: (threadId: string) => void;
  onMoveThread: (threadId: string) => void;
  onCopyThreadLink: (threadId: string) => void;
  onExportThread: (thread: Thread) => void;
  onForkThread: (thread: Thread) => void;
  onNotify: (message: string) => void;
  onClose: () => void;
}) {
  const [q, setQ] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const dialogRef = useModalDialog({ onClose, initialFocusRef: inputRef });

  const act = (title: string, subtitle: string, icon: LucideIcon, run: () => void, keys?: string): PaletteRow => ({ id: `act:${title}`, title, subtitle, icon, run, keys: keys && keysHere(keys) });
  const { list } = useActions(projectId, thread?.id ?? null);
  const failed = (e: unknown) => onNotify(errorText(e));
  const projectRows = [...(list?.actions ?? []), ...(list?.suggested ?? [])].flatMap(({ run, ...action }) => {
    const shown = { ...action, run };
    if (run?.status !== "running") {
      const subtitle = `Run ${action.command}`;
      return act(action.name, subtitle, Play, () => void runAction(projectId!, thread?.id ?? null, shown).catch(failed));
    }
    return [
      run.url && act(`Open ${action.name}`, shortAddress(run.url), Globe, () => openAddress(run.url!)),
      act(`Stop ${action.name}`, `${describeRun(run)}: ${action.command}`, Square, () => void projectActions.stop(run.id).catch(failed)),
      act(`Restart ${action.name}`, action.command, RotateCcw, () => void runAction(projectId!, thread?.id ?? null, shown).catch(failed)),
    ];
  // A project can name an action like a command of NB Code, such as Setup.
  }).map((row) => row && { ...row, id: `action:${row.title}` });
  const settled = thread?.status === "completed";
  const show = useShowAndTell().status;
  const isMuted = useAlerts()?.muted_threads.some(({ id }) => id === thread?.id);
  const actions = [
    projectId && act("New thread", projectId === NO_PROJECT ? "Without a project" : "In this project", SquarePen, () => onNewThread(projectId), KEYS.newThread),
    projectId !== NO_PROJECT && act("Ask without a project", "A new thread that needs no folder", MessagesSquare, () => onNewThread(NO_PROJECT)),
    thread?.project_id === NO_PROJECT && act("Turn this thread into a project", "With its messages and files", FolderPlus, () => onTurnIntoProject(thread)),
    act("Add a project", "New folder, existing folder or a repository", Plus, onCreateProject),
    show && { ...act("Show and tell", "Circle something in any app and tell the agent about it", Lasso, () => void openShowAndTell(thread?.id, onNotify)), aside: shortcutText(show.shortcut) },
    act("Search messages", "In every thread", Search, () => onSearchMessages(""), KEYS.searchAll),
    act("Next thread that needs me", "Approvals, questions, errors and unread replies", BellRing, onJumpNextAttention, KEYS.nextAttention),
    ...(thread && thread.kind !== "master"
      ? [
          act("Rename this thread", thread.title, Pencil, onRenameThread, KEYS.rename),
          act(settled ? "Reopen this thread" : "Settle this thread", settled ? "Moves back to its project" : "Moves to Settled, with its history", settled ? RotateCcw : CheckCircle2, () => onSettleThread(thread.id, !settled), KEYS.settle),
          act("Snooze this thread", "Put it away until later", AlarmClock, () => onSnoozeThread(thread.id), KEYS.snooze),
          thread.pinned == null
            ? act("Pin to the top", "This thread stays first in its project", Pin, () => onOrganize(thread.id, { action: "pin" }))
            : act("Unpin", "This thread goes back among the others", PinOff, () => onOrganize(thread.id, { action: "unpin" })),
          act("Move this thread to a project", "With its messages", FolderInput, () => onMoveThread(thread.id)),
        ]
      : []),
    ...(thread
      ? [
          act("Archive this thread", "Restore it later from its project's menu", Archive, () => onOrganize(thread.id, { action: "archive" }), KEYS.archive),
          act("Fork this thread", "Continue in a copy, keeping this one as it is", GitFork, () => onForkThread(thread), KEYS.fork),
          act(window.__TAURI_INTERNALS__ ? "Open this thread in its own window" : "Open this thread in its own tab", "The conversation and nothing else", AppWindow, () => openThreadWindow(thread.id)),
          act("Copy link to this thread", "Opens this thread in NB Code", Link2, () => onCopyThreadLink(thread.id)),
          act("Export this thread as Markdown", "Save the conversation as a .md file", FileDown, () => onExportThread(thread), KEYS.exportThread),
          act(isMuted ? "Unmute this thread" : "Mute this thread", isMuted ? "Hear from it again" : "No notifications from it", isMuted ? Bell : BellOff, () => void toggleMute([{ thread_id: thread.id }], !isMuted)),
          act("Find in this thread", "Search its messages", Search, () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "f", metaKey: true })), KEYS.find),
        ]
      : []),
    onCompareModels && act("Compare models", "Give one job to up to four, side by side, and keep the best", Columns2, onCompareModels),
    onSplitThread && act("Split view", "Show the most recent other thread beside this one", Columns2, onSplitThread, KEYS.split),
    ...(projectId
      ? [
          act("Terminal", "A shell in this project", Terminal, onTogglePty, KEYS.terminal),
          act("Browser", "The browser your agents use", Globe, onToggleBrowser, KEYS.browser),
          act("Point at something on a page", "Write notes about it for your agent", Crosshair, () => onBrowserTask("point")),
          act("Record what I do on a page", "As a video, a list of steps or a Playwright test", CircleDot, () => onBrowserTask("record")),
          act("Changes", "Files changed in this project", FileDiff, onOpenDiff, KEYS.diff),
          act("Loops", "Run a project goal with a persistent task board", LoopIcon, () => openLoops(projectId)),
          act("Actions", "The commands of this project", Wrench, () => openActions({ projectId, threadId: thread?.id ?? null })),
          ...projectRows,
          act("Pull requests and issues", "The open ones of this project", GitPullRequest, () => openPullRequest({ projectId })),
          act("Linear issues", "Read them and give them to agents", Ticket, () => openPullRequest({ projectId, tab: "linear" })),
          act("Jira issues", "Read them, move them along and give them to agents", Ticket, () => openJira(projectId)),
          act("Earlier agent conversations", "Go on with what was asked in a terminal or an editor", History, () => openPastConversations(projectId)),
          act("Open a file", "By a part of its name", FileText, onOpenFile, KEYS.openFile),
          act("Call an agent", "Everyone who can take a task here, and what each does", Bot, onShowAgents, KEYS.subagent),
        ]
      : []),
    act("Bots Command Center", "Terry & always-on AI coworkers, brain files, routines & live activity", Bot, () => openBots({ projectId: projectId ?? undefined })),
    act("Show or hide the sidebar", "Projects and threads", PanelLeft, onToggleSidebar, KEYS.sidebar),
    act("Automations", "Prompts sent at set times, or when something happens", CalendarClock, onOpenAutomations, KEYS.automations),
    act("Integrations", "GitHub, GitLab, Linear, Jira, Slack and connectors", Plug, onOpenConnectors, KEYS.connectors),
    act("Coding agents", "Find, install and sign in to agents", Bot, () => openAgents()),
    act("Profiles", "Named groups of projects", Layers, onManageProfiles),
    act("Organize projects", "Find copies and show hidden projects again", Layers, onOpenOrganizer),
    act("Settings", "Appearance, models, connectors and machines", SlidersHorizontal, () => onOpenSettings(), KEYS.settings),
    act("Notifications", "What you hear about, on which devices and when", Bell, () => onOpenSettings("notifications")),
    act("Phone and tablet", "Install NB Code there", Smartphone, () => onOpenSettings("phone")),
    act("Usage", "Tokens, time and cost, subscriptions and spending limits", ChartColumn, onOpenUsage, KEYS.usage),
    act("Health", "Whether everything works, and the log", Activity, onOpenHealth, KEYS.health),
    act("Keyboard shortcuts", "Every key and what it does", Keyboard, onOpenShortcuts, KEYS.shortcuts),
    act("Import and sync", "From T3, Claude, Codex and Cursor", Download, onOpenImporter),
    act("Check for updates", "NB Code, command-line tools and new models", ArrowUpCircle, onOpenUpdates),
    act("What's new", "What changed in each release", Sparkles, onOpenWhatsNew),
    act("Setup", "Find agents and choose a folder again", Sparkles, onOpenWalkthrough),
    onSyncDrive && act("Copy training data now", "To the place chosen in Settings, under Privacy", CloudUpload, onSyncDrive),
  ].filter((row) => !!row);

  const { threads, projects, agents } = useMemo(() => {
    const now = Date.now();
    const threads: (PaletteRow & { at: string })[] = [];
    const agents: PaletteRow[] = [];
    const projects: PaletteRow[] = [];
    for (const n of nodes) {
      const name = projectName(n.project.title);
      for (const tn of n.threads) {
        const t = tn.thread;
        const status = threadStatus(tn);
        const state = status === "idle" ? null : STATUS[status];
        const master = t.kind === "master";
        threads.push({
          id: t.id,
          title: master ? `${name} master` : t.title,
          subtitle: state ? `${name} · ${tn.live_detail || state.label}` : t.status === "completed" ? `${name} · Settled` : name,
          icon: state?.Icon ?? (master ? Compass : MessageSquare),
          tone: state?.color,
          aside: relTime(t.updated_at, now),
          at: t.updated_at,
          run: () => onSelectThread(t),
        });
        for (const lane of tn.lanes) {
          agents.push({ id: lane.id, title: lane.title, subtitle: `${name} · ${lane.activity_detail || lane.status.replaceAll("_", " ")}`, icon: Bot, run: () => onSelectLane(lane) });
        }
      }
      projects.push({
        id: `project:${n.project.id}`,
        projectId: n.project.id,
        title: name,
        subtitle: n.project.workspace_root.replace(/^\/(Users|home)\/[^/]+/, "~"),
        icon: Folder,
        run: () => onSelectProject(n.project.id),
      });
    }
    threads.sort((x, y) => y.at.localeCompare(x.at));
    return { threads, projects, agents };
  }, [nodes, onSelectProject, onSelectThread, onSelectLane]);

  const query = q.trim().toLowerCase();
  const groups = query
    ? [
        { name: "Threads", ...bestMatches(threads, query, 8) },
        { name: "Commands", ...bestMatches(actions, query, 6) },
        { name: "Projects", ...bestMatches(projects, query, 6) },
        { name: "Agents", ...bestMatches(agents, query, 4) },
      ]
        // The closest match comes first, whatever it is. A command typed in full wins from a thread with that name.
        .sort((a, b) => a.best - b.best || (a.best === 0 ? Number(b.name === "Commands") - Number(a.name === "Commands") : 0))
        .concat({ name: "Messages", best: 0, rows: [act(`Search messages for “${q.trim()}”`, "In every thread", Search, () => onSearchMessages(q.trim()))] })
    : [
        { name: "Recent", rows: threads.filter((row) => row.id !== thread?.id).slice(0, 6) },
        { name: "Commands", rows: actions },
        { name: "Projects", rows: projects.slice(0, 8) },
      ];
  const rows = groups.flatMap((group) => group.rows.map((row, i) => ({ ...row, heading: i === 0 ? group.name : null })));

  const choose = (run: () => void) => {
    onClose();
    // At once, because some commands only work when nothing covers the app.
    flushSync(uncover);
    run();
  };
  const moveTo = (idx: number) => {
    setActiveIdx(idx);
    listRef.current?.querySelector(`[data-palette-row="${idx}"]`)?.scrollIntoView({ block: "nearest" });
  };

  return (
    <div
      data-command-palette="true"
      className="nb-overlay flex items-start justify-center px-4 pt-[14vh] touch:px-2 touch:pt-2"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label="Search and commands"
        tabIndex={-1}
        style={{ boxShadow: "var(--shadow-popover)" }}
        className="nb-pop flex w-full max-w-xl flex-col overflow-hidden touch:max-h-[calc(100%-8px)] rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal,var(--surface))] focus:outline-none"
      >
        <div className="flex items-center gap-2.5 border-b border-[var(--border)] px-3.5 py-2.5">
          <Search className="h-4 w-4 text-[var(--fg-subtle)]" />
          <input
            ref={inputRef}
            value={q}
            onChange={(e) => {
              setQ(e.target.value);
              setActiveIdx(0);
              listRef.current?.scrollTo(0, 0);
            }}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              const target = rows[activeIdx]?.projectId;
              if (target && (e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "n") {
                e.preventDefault();
                e.stopPropagation();
                choose(() => onNewThread(target));
              } else if ((e.key === "ArrowDown" || e.key === "ArrowUp") && rows.length) {
                e.preventDefault();
                moveTo((activeIdx + (e.key === "ArrowDown" ? 1 : -1) + rows.length) % rows.length);
              } else if (e.key === "Enter" && rows[activeIdx]) {
                e.preventDefault();
                choose(rows[activeIdx].run);
              }
            }}
            role="combobox"
            aria-label="Search threads, projects and commands"
            aria-expanded="true"
            aria-controls="nb-palette-rows"
            aria-activedescendant={rows[activeIdx] ? `nb-palette-row-${activeIdx}` : undefined}
            placeholder="Search threads and commands"
            className="min-w-0 flex-1 bg-transparent text-[15px] touch:h-9 text-[var(--fg)] placeholder-[var(--fg-subtle)] focus:outline-none"
          />
        </div>

        <div ref={listRef} id="nb-palette-rows" role="listbox" aria-label="Results" className="max-h-[min(440px,60vh)] overflow-y-auto p-1.5 touch:max-h-none">
          {rows.length === 1 && query && <div className="px-3 pb-2 pt-4 text-center text-[13px] text-[var(--fg-subtle)]">No thread, project or command matches “{q.trim()}”</div>}
          {rows.map((row, idx) => (
            <Fragment key={row.id}>
              {row.heading && (
                <div role="presentation" className={`px-2.5 pb-1 text-[11px] font-semibold text-[var(--fg-subtle)] ${idx ? "pt-3" : "pt-1"}`}>
                  {row.heading}
                </div>
              )}
              <div
                id={`nb-palette-row-${idx}`}
                role="option"
                aria-selected={idx === activeIdx}
                data-palette-row={idx}
                onMouseMove={() => idx !== activeIdx && setActiveIdx(idx)}
                onClick={() => choose(row.run)}
                className={`flex h-9 touch:h-12 cursor-pointer items-center gap-2.5 rounded-lg px-2.5 text-[13px] ${
                  idx === activeIdx ? "bg-[var(--surface-active)] text-[var(--fg)]" : "text-[var(--fg-muted)]"
                }`}
              >
                <row.icon style={{ color: row.tone }} className={`h-4 w-4 shrink-0 ${idx === activeIdx ? "text-[var(--accent)]" : "text-[var(--fg-subtle)]"}`} />
                <span className="shrink-0 truncate font-medium text-[var(--fg)] max-w-[62%]">{row.title}</span>
                <span className="min-w-0 flex-1 truncate text-[12px] text-[var(--fg-subtle)]">{row.subtitle}</span>
                {row.projectId &&
                  idx === activeIdx &&
                  ([["New thread", Plus, onNewThread], ["Master", Compass, onEnableMaster]] as const).map(([label, Icon, run]) => (
                    <button
                      key={label}
                      type="button"
                      tabIndex={-1}
                      onClick={(e) => {
                        e.stopPropagation();
                        choose(() => run(row.projectId!));
                      }}
                      className="inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)]"
                    >
                      <Icon className="h-3 w-3" /> {label}
                    </button>
                  ))}
                {row.aside && <span className="shrink-0 text-[12px] tabular-nums text-[var(--fg-subtle)]">{row.aside}</span>}
                {row.keys && <span className="shrink-0 text-[12px] text-[var(--fg-subtle)] touch:hidden">{row.keys}</span>}
              </div>
            </Fragment>
          ))}
        </div>
      </div>
    </div>
  );
}
