import { Infinity as LoopIcon } from "lucide-react";
import { usePhone } from "../hooks/usePhone";
import { formatMoment } from "../automationSchedule";
import { needsOwner, runningLoop, openLoops, type LoopSummary } from "../openLoops";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  Archive,
  ChevronRight,
  Compass,
  Copy,
  Crown,
  EyeOff,
  FolderOpen,
  GitPullRequest,
  Image as ImageIcon,
  Laptop,
  Monitor,
  MessagesSquare,
  MoreHorizontal,
  Pencil,
  Pin,
  PinOff,
  Plus,
  SquarePen,
  Star,
  Trash2,
  Wrench,
} from "lucide-react";
import { openActions } from "../actions/actions";
import type { Machine } from "../machines";
import { projectName } from "../modelLabels";
import { underTheirLeader } from "../led";
import { MuteItem } from "../notices/MuteItem";
import { isSnoozed } from "../snooze";
import { isRunning, isSettled, needsYou, STATUS, threadStatus, topStatus } from "../threadStatus";
import type { Project, ProjectTreeNode, ThreadTreeNode, WorkspaceProfile } from "../types";
import { ArchivedThreads } from "./ArchivedThreads";
import { DeleteProjectDialog } from "./DeleteForGood";
import { ProjectIcon } from "./ProjectIcon";
import { anchorAtPointer, MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "./RowMenu";
import { openPullRequest } from "../pulls/pulls";
import { keepOrder } from "../sidebarNavigation";
import { InlineRename, relTime, ThreadRow, type ThreadRowHandlers } from "./SidebarThread";
import { Tooltip } from "./Tooltip";
import { NO_PROJECT } from "../noProject";

export type Triage = "all" | "needs_me" | "running" | "pinned";
export interface SidebarFilter {
  triage: Triage;
  /** What was typed, split into lower-case words. All of them have to match. */
  words: string[];
  /** Threads with a turn under way, as the daemon says. */
  openTurns?: string[];
  /** Threads that stay listed although they no longer belong here, such as the one that was just opened and is read now. */
  staying?: ReadonlySet<string>;
}

const has = (text: string, words: string[]) => words.every((word) => text.includes(word));

/** The typed words are all in the project's name or folder. The home folder is in every path, so it doesn't count. */
export function projectMatches(node: ProjectTreeNode, words: string[]): boolean {
  const folder = node.project.workspace_root.replace(/^\/(home|Users)\/[^/]+/, "");
  return has(`${projectName(node.project.title)} ${folder}`.toLowerCase(), words);
}

export function threadMatches(node: ProjectTreeNode, tn: ThreadTreeNode, words: string[]): boolean {
  return has(`${projectName(node.project.title)} ${tn.thread.title}`.toLowerCase(), words);
}

export function inTriage(tn: ThreadTreeNode, triage: Triage, openTurns?: string[]): boolean {
  if (triage === "needs_me") return needsYou(threadStatus(tn)) || Boolean(tn.thread.woke_at);
  if (triage === "running") return isRunning(tn, openTurns);
  if (triage === "pinned") return tn.thread.pinned != null;
  return true;
}

/** The threads a project shows under the current filter: the master, then pinned ones, then the rest. */
export function projectThreads(node: ProjectTreeNode, { triage, words, openTurns, staying }: SidebarFilter, loops?: ReadonlyMap<string, LoopSummary>): ThreadTreeNode[] {
  const whole = projectMatches(node, words);
  const rank = ({ thread }: ThreadTreeNode) => (thread.kind === "master" ? -Infinity : thread.pinned ?? Infinity);
  const listed = node.threads
    // Also one that was put off until its agent is done.
    .filter((tn) => (triage === "running" || !isPutAway(tn)) && (
      loops?.has(tn.thread.id) || ((staying?.has(tn.thread.id) || inTriage(tn, triage, openTurns)) && (whole || threadMatches(node, tn, words)))
    ));
  // Whoever searches or asks what needs them wants the thread itself.
  const under = triage === "all" && !words.length ? underTheirLeader(node, listed) : null;
  return listed.filter((tn) => !under?.has(tn)).sort((a, b) => (rank(a) === rank(b) ? 0 : rank(a) - rank(b)));
}

/** In a list of its own below the projects, until it comes back. */
const isPutAway = (tn: ThreadTreeNode) => isSettled(tn) || isSnoozed(tn.thread);

const FIRST = 5;
const MORE = 30;

export function MoreButton({ hidden, step, noun, onClick }: { hidden: number; step: number; noun: string; onClick: () => void }) {
  const next = Math.min(step, hidden);
  return (
    <button
      type="button"
      data-nav-row="2"
      tabIndex={-1}
      onClick={onClick}
      className="w-full rounded-md px-2 py-1 text-left text-[11px] tabular-nums text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg-muted)] touch:min-h-11 touch:text-[13px]"
    >
      {hidden > 0 ? `Show ${next} more ${noun}${next === 1 ? "" : "s"}${hidden > next ? ` of ${hidden}` : ""}` : "Show fewer"}
    </button>
  );
}

export interface ProjectRowHandlers extends ThreadRowHandlers {
  onToggleProject: (projectId: string, open: boolean) => void;
  onSelectProject: (projectId: string) => void;
  onNewThread: (projectId: string, host?: string) => void;
  onSetDefaultThreadHost?: (host: string) => void;
  onRenameProject: (projectId: string, title: string) => void;
  onHideProject: (project: Project) => void;
  onDeleteProject: (project: Project, fromDisk: boolean) => Promise<void>;
  onOpenFolder: (path: string) => void;
  onCopyPath: (path: string) => void;
  onToggleMaster: (projectId: string, enable: boolean) => void;
  onTogglePin: (projectId: string, pinned: boolean) => void;
  onMoveProjectProfile?: (projectId: string, profileId: string | null) => void;
  onEditProjectIcon?: (project: Project) => void;
  onRestoreThread: (threadId: string) => Promise<void>;
}

const action =
  "rounded-md p-1 text-[var(--fg-muted)] transition hover:bg-[var(--surface-active)] hover:text-[var(--fg)] active:scale-95 aria-expanded:bg-[var(--surface-active)] aria-expanded:text-[var(--fg)]";

function loopLabel(loop: LoopSummary) {
  const waiting = needsOwner(loop);
  const active = runningLoop(loop);
  const color = waiting ? "var(--warning)" : active ? "var(--accent)" : loop.status === "completed" ? "var(--success)" : "var(--fg-muted)";
  const status = loop.status === "budget" ? "Limit reached" : loop.queued > 0 ? "Waiting for provider" : waiting ? "Needs you" :
    loop.status === "scheduled" && loop.next_at ? "Next " + formatMoment(loop.next_at) :
    loop.status === "running" && !loop.running ? "Queued" : loop.status[0].toUpperCase() + loop.status.slice(1);
  const label = loop.running ? [loop.status === "paused" ? "Paused" : waiting ? status : "", loop.running + (loop.running === 1 ? " agent working" : " agents working")].filter(Boolean).join(" · ") : status;
  return { label, color, note: `${label} · ${loop.done}/${loop.total}` };
}

function LoopRow({ loop }: { loop: LoopSummary }) {
  const { label, color } = loopLabel(loop);
  return (
    <button type="button" data-loop-row={loop.id} onClick={() => openLoops(loop.project_id, loop.id)}
      title={loop.goal} className="flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--surface-hover)] focus-visible:ring-1 focus-visible:ring-[var(--accent)]">
      <LoopIcon aria-hidden size={15} className="mt-0.5 shrink-0" style={{ color }} />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-[12px] font-medium">{loop.goal}</span>
        <span className="flex items-center gap-1.5 text-[11px] tabular-nums">
          <span style={{ color }} className="min-w-0 flex-1 truncate">{label}</span>
          <span className="shrink-0 text-[var(--fg-muted)]">{loop.done}/{loop.total}</span>
        </span>
      </span>
    </button>
  );
}

export const ProjectItem = memo(function ProjectItem({
  node,
  loops,
  place,
  profiles,
  machines,
  defaultHost,
  selected,
  selectedThreadId,
  selectedLaneId,
  open,
  filter,
  touchedAt,
  wide,
  hold,
  now,
  on,
}: {
  node: ProjectTreeNode;
  loops?: LoopSummary[];
  /** The folder this project is in, given when another project has the same name. */
  place?: string;
  profiles: WorkspaceProfile[];
  machines: Machine[];
  defaultHost: string;
  selected: boolean;
  /** Set only when the open thread belongs to this project, and the same for the subagent. */
  selectedThreadId: string | null;
  selectedLaneId: string | null;
  open: boolean;
  filter: SidebarFilter;
  touchedAt: number;
  /** Room for the computers a project also lives on. */
  wide: boolean;
  /** Someone is using the list: its rows stay where they are for now. */
  hold: boolean;
  now: number;
  on: ProjectRowHandlers;
}) {
  const [menu, setMenu] = useState<{ kind: "actions" | "host"; anchor: MenuAnchor } | null>(null);
  const [renaming, setRenaming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [showArchived, setShowArchived] = useState(false);
  const [limit, setLimit] = useState(FIRST);

  const p = node.project;
  const title = projectName(p.title);
  const without = p.id === NO_PROJECT;
  // Use native pinning, ordering and keyboard navigation. The summary may arrive
  // before the thread tree, or mark a worker running while its chat is idle.
  const loopByThread = useMemo(() => new Map(loops?.map(loop => ["thr_" + loop.id, loop])), [loops]);
  const latest = useMemo(() => projectThreads(node, filter, loopByThread), [node, filter, loopByThread]);
  // Only the person changes these and their order, so that shows at once.
  const pins = latest.filter((tn) => tn.thread.pinned != null).sort((a, b) => a.thread.pinned! - b.thread.pinned!).map((tn) => tn.thread.id).join();
  const shown = useRef<{ pins: string; ids: string[] }>({ pins, ids: [] });
  const isHeld = hold && shown.current.pins === pins;
  /** The leaders above the open thread. */
  const above = useMemo(() => {
    const found = new Set<string>();
    let id = selectedThreadId;
    while (id && !found.has(id)) {
      found.add(id);
      id = node.threads.find((tn) => tn.thread.id === id)?.thread.led_by ?? null;
    }
    return found;
  }, [node, selectedThreadId]);
  const threads = isHeld ? keepOrder(latest, shown.current.ids, (tn) => tn.thread.id) : latest;
  const visible = threads.filter(
    (tn, i) => i < limit || loopByThread.has(tn.thread.id) || (isHeld && shown.current.ids.includes(tn.thread.id)) || tn.thread.pinned != null || tn.thread.woke_at || above.has(tn.thread.id) || threadStatus(tn) !== "idle",
  );
  const hidden = threads.length - visible.length;
  useEffect(() => void (shown.current = { pins, ids: visible.map((tn) => tn.thread.id) }));
  const phone = usePhone();
  const top = topStatus(node.threads.filter((tn) => !isSnoozed(tn.thread)));
  const state = top && STATUS[top.status];
  const color = profiles.find((profile) => profile.id === p.profile_id)?.color;
  const master = node.threads.find((tn) => tn.thread.kind === "master");
  const hosts = [...new Set((node.checkouts ?? []).map((checkout) => checkout.host))].filter((host) => host && host.toLowerCase() !== "mac");
  const marked = selected && (!open || !selectedThreadId);
  const busy = menu !== null;

  const openProject = () => {
    const first =
      threads.find((tn) => tn.thread.kind === "master") ?? threads[0] ?? node.threads.find((tn) => tn.thread.kind === "master") ?? node.threads.find(tn => !isPutAway(tn));
    if (!first) {
      on.onToggleProject(p.id, true);
      on.onSelectProject(p.id);
    } else if (window.matchMedia("(hover: none)").matches) {
      // On a phone the list closes when a thread opens, so a tap only unfolds the project.
      on.onToggleProject(p.id, !open);
    } else {
      on.onToggleProject(p.id, true);
      on.onSelectThread(first.thread);
    }
  };
  const newThread = (anchor: MenuAnchor) => {
    if (!phone && machines.length > 1 && !without) setMenu((current) => (current?.kind === "host" ? null : { kind: "host", anchor }));
    else on.onNewThread(p.id, defaultHost);
  };

  return (
    <div data-project-block="true" data-project-open={open} data-project-selected={selected} className="select-none [contain-intrinsic-size:auto_34px] [content-visibility:auto]">
      <div
        data-project-id={p.id}
        data-project-name={title}
        onContextMenu={(e) => {
          if (renaming) return;
          e.preventDefault();
          setMenu({ kind: "actions", anchor: anchorAtPointer(e) });
        }}
        className={`group relative flex h-[34px] items-center gap-1.5 rounded-[10px] px-2 text-[13px] tracking-[-0.012em] transition-colors duration-150 touch:h-11 touch:gap-1 touch:px-1 touch:text-[14.5px] ${
          marked
            ? "bg-[var(--surface-active)] text-[var(--fg)]"
            : selected
              ? "text-[var(--fg)] hover:bg-[var(--surface-hover)]"
              : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
        }`}
      >
        {marked && <span className="absolute inset-y-2 left-0.5 w-[2px] rounded-full" style={{ background: color ?? "var(--accent)" }} aria-hidden="true" />}
        <Tooltip label={open ? "Hide its threads" : "Show its threads"} side="top" delay={500} disabled={busy}>
          <button
            type="button"
            tabIndex={-1}
            data-nav-toggle="true"
            aria-expanded={open}
            aria-label={open ? "Collapse project" : "Expand project"}
            onClick={() => on.onToggleProject(p.id, !open)}
            className="nb-inline-target flex h-5 w-4 shrink-0 items-center justify-center text-[var(--fg-subtle)] hover:text-[var(--fg)] touch:h-11 touch:w-7"
          >
            <ChevronRight className={`h-3.5 w-3.5 transition-transform duration-150 ease-out ${open ? "rotate-90" : ""}`} />
          </button>
        </Tooltip>

        {renaming ? (
          <InlineRename
            label="Project name"
            value={p.title}
            data-rename-project-input={p.id}
            onSave={(next) => on.onRenameProject(p.id, next)}
            onDone={() => setRenaming(false)}
          />
        ) : (
          <Tooltip label={title} hint={without ? "Questions that need no folder" : p.workspace_root} side="right" delay={500} disabled={busy}>
            <button
              type="button"
              data-nav-row="1"
              tabIndex={-1}
              aria-label={[title, place && `in ${place}`, state && `${top.count} ${state.many}`].filter(Boolean).join(", ")}
              onClick={openProject}
              onKeyDown={(e) => {
                if (e.key !== "F2" || without) return;
                e.preventDefault();
                e.stopPropagation();
                setRenaming(true);
              }}
              className="flex min-w-0 flex-1 items-center gap-1.5 self-stretch text-left touch:gap-2"
            >
              {without ? <MessagesSquare className="h-4 w-4 shrink-0 text-[var(--fg-subtle)]" /> : <span className="nb-rail-folder"><ProjectIcon iconPath={p.icon_path} title={title} open={open} color={color} size={16} className={!open && !selected && !p.icon_path ? "opacity-75" : ""} /></span>}
              <span className="truncate font-medium">{title}</span>
              {place && <span className="min-w-6 max-w-24 shrink-[2] truncate text-[11px] text-[var(--fg-subtle)]">{place}</span>}
            </button>
          </Tooltip>
        )}

        {wide && hosts.length > 0 && !renaming && (
          <Tooltip label={`Also on ${hosts.join(", ")}`} side="right">
            <span className="max-w-24 shrink-0 truncate rounded bg-[var(--surface-elevated)] px-1 py-0.5 text-[10px] text-[var(--fg-subtle)]">
              {hosts[0]}
              {hosts.length > 1 && ` +${hosts.length - 1}`}
            </span>
          </Tooltip>
        )}
        {state && (!open || phone) && (
          <Tooltip label={`${top.count} ${top.count === 1 ? "thread" : "threads"} ${state.many}`} side="right">
            <span
              data-project-attention-badge={p.id}
              style={{ "--tone": state.color } as React.CSSProperties}
              className="inline-flex shrink-0 items-center gap-1 rounded-full bg-[color-mix(in_srgb,var(--tone)_15%,transparent)] px-1.5 py-0.5 text-[10px] font-medium tabular-nums text-[var(--tone)]"
            >
              <state.Icon className={`h-2.5 w-2.5 ${top.status === "working" ? "motion-safe:animate-spin" : ""}`} />
              {phone ? (top.status === "working" ? `${top.count} running` : state.label) : top.count}
            </span>
          </Tooltip>
        )}
        {touchedAt > 0 && !renaming && !filter.words.length && (
          <time
            dateTime={new Date(touchedAt).toISOString()}
            className={`shrink-0 text-[10px] tabular-nums text-[var(--fg-subtle)] touch:hidden ${busy ? "hidden" : "group-hover:hidden group-focus-within:hidden"}`}
          >
            {relTime(touchedAt, now)}
          </time>
        )}
        {!renaming && (
          <div onClick={(e) => e.stopPropagation()} className={`${busy || filter.words.length ? "flex" : "hidden group-hover:flex group-focus-within:flex touch:flex"} shrink-0 items-center gap-0.5 touch:gap-0`}>
            <Tooltip label="New thread" hint={!phone && machines.length > 1 ? "Choose the computer it works on" : undefined} side="top" disabled={busy}>
              <button
                type="button"
                data-new-thread-btn={p.id}
                aria-label={`New thread in ${title}`}
                aria-haspopup={!phone && machines.length > 1 ? "menu" : undefined}
                aria-expanded={!phone && machines.length > 1 ? menu?.kind === "host" : undefined}
                onClick={(e) => newThread({ button: e.currentTarget })}
                className={action}
              >
                <SquarePen className="h-3 w-3 touch:h-4 touch:w-4" />
              </button>
            </Tooltip>
            <Tooltip label="Project options" side="top" disabled={busy}>
              <button
                type="button"
                data-project-menu-btn={p.id}
                aria-label={`Options for ${title}`}
                aria-haspopup="menu"
                aria-expanded={menu?.kind === "actions"}
                onClick={(e) => {
                  const button = e.currentTarget;
                  setMenu((current) => (current?.kind === "actions" ? null : { kind: "actions", anchor: { button } }));
                }}
                className={action}
              >
                <MoreHorizontal className="h-3.5 w-3.5 touch:h-4 touch:w-4" />
              </button>
            </Tooltip>
          </div>
        )}
      </div>

      {menu?.kind === "host" && (
        <RowMenu key="host" anchor={menu.anchor} label={`Computer for the new thread in ${title}`} className="w-60" onClose={() => setMenu(null)} data-new-thread-device-popover="true">
          <div className="px-2.5 py-1 text-[11px] font-semibold text-[var(--fg-subtle)]">Work on…</div>
          {machines
            .filter((machine) => machine.isLocal || machine.online || machine.id.toLowerCase() === defaultHost.toLowerCase())
            .map((machine) => {
              const isDefault = machine.id.toLowerCase() === defaultHost.toLowerCase();
              return (
                <div key={machine.id} className="flex items-center gap-0.5">
                  <MenuItem icon={machine.isLocal ? Laptop : Monitor} data-start-thread-host={machine.id} onSelect={() => on.onNewThread(p.id, machine.id)}>
                    <span className="truncate">{machine.label}</span>
                    <span className="ml-auto shrink-0 text-[10.5px] text-[var(--fg-subtle)]">{!machine.online ? "Offline" : isDefault ? "Default" : ""}</span>
                  </MenuItem>
                  {!isDefault && on.onSetDefaultThreadHost && (
                    <Tooltip label={`Use ${machine.label} by default`} side="right">
                      <button
                        type="button"
                        onClick={() => on.onSetDefaultThreadHost!(machine.id)}
                        className="rounded-md p-1.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                      >
                        <Star className="h-3 w-3" />
                      </button>
                    </Tooltip>
                  )}
                </div>
              );
            })}
        </RowMenu>
      )}

      {menu?.kind === "actions" && (
        <RowMenu key="actions" anchor={menu.anchor} label={`Options for ${title}`} className="w-60" onClose={() => setMenu(current => current?.kind === "actions" ? null : current)} data-project-menu={p.id}>
          <MenuItem icon={SquarePen} onSelect={() => on.onNewThread(p.id, defaultHost)}>New thread</MenuItem>
          {phone && !without && machines.length > 1 && (
            <MenuItem icon={Monitor} onSelect={() => setMenu({ kind: "host", anchor: menu.anchor })}>New thread on…</MenuItem>
          )}
          {!without && <MenuItem icon={LoopIcon} onSelect={() => openLoops(p.id)}>Loops</MenuItem>}
          {!without && <MenuItem icon={GitPullRequest} data-project-pulls={p.id} onSelect={() => openPullRequest({ projectId: p.id })}>Pull requests and issues</MenuItem>}
          {!without && <MenuItem icon={Wrench} data-project-actions-of={p.id} onSelect={() => openActions({ projectId: p.id, threadId: null })}>Actions…</MenuItem>}
          {!without && <MenuItem icon={Pencil} data-rename-project={p.id} onSelect={() => setRenaming(true)}>Rename</MenuItem>}
          {!without && on.onEditProjectIcon && (
            <MenuItem icon={ImageIcon} data-set-project-icon={p.id} onSelect={() => on.onEditProjectIcon!(p)}>
              {p.icon_path ? "Change icon…" : "Set icon…"}
            </MenuItem>
          )}
          {!without && <MenuItem icon={p.pinned ? PinOff : Pin} hint={p.pinned ? undefined : "First in the list when sorted by Pinned"} onSelect={() => on.onTogglePin(p.id, !p.pinned)}>
            {p.pinned ? "Unpin" : "Pin"}
          </MenuItem>}
          {!without && <MuteItem projectId={p.id} />}
          <MenuItem icon={FolderOpen} onSelect={() => on.onOpenFolder(p.workspace_root)}>Open folder</MenuItem>
          <MenuItem icon={Copy} onSelect={() => on.onCopyPath(p.workspace_root)}>Copy folder path</MenuItem>
          <MenuItem
            icon={Archive}
            data-show-archived={p.id}
            onSelect={() => {
              on.onToggleProject(p.id, true);
              setShowArchived(!showArchived);
            }}
          >
            {showArchived ? "Hide archived threads" : "Archived threads"}
          </MenuItem>
          {!without && master && (
            <MenuItem icon={Compass} data-open-master={master.thread.id} onSelect={() => on.onSelectThread(master.thread)}>Open Master</MenuItem>
          )}
          {!without && !master && on.onMakeMaster && (
            <MenuItem
              icon={Crown}
              data-make-master={p.id}
              hint="One thread that plans and hands out the work"
              onSelect={() => {
                on.onToggleProject(p.id, true);
                on.onMakeMaster!(p.id);
              }}
            >
              Make project Master
            </MenuItem>
          )}
          {!without && master && <MenuItem icon={Compass} data-master-off={p.id} onSelect={() => on.onToggleMaster(p.id, false)}>Turn off the master agent</MenuItem>}
          {!without && profiles.length > 0 && on.onMoveProjectProfile && (
            <>
              <MenuDivider />
              <div className="px-2.5 py-1 text-[11px] font-semibold text-[var(--fg-subtle)]">Profile</div>
              {[...profiles, null].map((profile) => (
                <MenuItem
                  key={profile?.id ?? "none"}
                  checked={(p.profile_id ?? null) === (profile?.id ?? null)}
                  onSelect={() => on.onMoveProjectProfile!(p.id, profile?.id ?? null)}
                >
                  <span className="h-2 w-2 shrink-0 rounded-full border border-[var(--border-strong)]" style={profile ? { background: profile.color, borderColor: profile.color } : undefined} />
                  <span className="truncate">{profile?.name ?? "None"}</span>
                </MenuItem>
              ))}
            </>
          )}
          {!without && <MenuDivider />}
          {!without && <MenuItem icon={EyeOff} data-hide-project={p.id} hint="Its folder and threads are kept" onSelect={() => on.onHideProject(p)}>
            Hide project
          </MenuItem>}
          {!without && <MenuItem icon={Trash2} data-delete-project={p.id} onSelect={() => setDeleting(true)}>Delete project…</MenuItem>}
        </RowMenu>
      )}
      {deleting && <DeleteProjectDialog project={p} onDelete={(fromDisk) => on.onDeleteProject(p, fromDisk)} onClose={() => setDeleting(false)} />}

      {loops?.map(loop => {
        const id = "thr_" + loop.id;
        if (open && node.threads.some(t => t.thread.id === id)) return null;
        if (!open && !filter.words.length && !runningLoop(loop) && !needsOwner(loop) && loop.status !== "scheduled") return null;
        return <div key={id} className="ml-[17px] border-l border-[var(--border)] pl-2"><LoopRow loop={loop} /></div>;
      })}
      <div className="nb-collapse" data-open={open}>
        <div className="nb-collapse-inner">
          {open && (
            <div className="ml-[17px] mt-0.5 space-y-0.5 border-l border-[var(--border)] pb-1 pl-2 touch:ml-3 touch:pl-1.5">
              {visible.map((tn) => {
                const loop = loopByThread.get(tn.thread.id);
                const badge = loop && loopLabel(loop);
                return <ThreadRow
                  key={tn.thread.id}
                  loopId={loop?.id}
                  loopColor={badge?.color}
                  note={badge?.note}
                  tn={tn}
                  projectTitle={title}
                  openFindings={node.open_findings}
                  active={tn.thread.id === selectedThreadId}
                  within={above.has(tn.thread.id) && tn.thread.id !== selectedThreadId ? selectedThreadId : null}
                  selectedLaneId={selectedLaneId}
                  now={now}
                  on={on}
                />;
              })}
              {(hidden > 0 || limit > FIRST) && (
                <MoreButton hidden={hidden} step={MORE} noun="thread" onClick={() => setLimit(hidden > 0 ? limit + MORE : FIRST)} />
              )}
              {threads.length === 0 && (
                <button
                  type="button"
                  data-nav-row="2"
                  tabIndex={-1}
                  onClick={() => on.onNewThread(p.id, defaultHost)}
                  className="flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-left text-[12px] text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11 touch:text-[14px]"
                >
                  <Plus className="h-3 w-3" />
                  New thread
                </button>
              )}
              {showArchived && (
                <ArchivedThreads projectId={p.id} version={node.threads.length} onRestore={on.onRestoreThread} onDelete={on.onDeleteThread} onClose={() => setShowArchived(false)} />
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
});
