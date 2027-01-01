import { memo, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  Infinity as LoopIcon,
  AlarmClock,
  AlarmClockOff,
  AppWindow,
  Archive,
  Check,
  CheckCircle2,
  ChevronRight,
  Columns2,
  Compass,
  CornerLeftUp,
  Copy,
  Crown,
  FileDown,
  FolderInput,
  FolderPlus,
  GitFork,
  Hourglass,
  Link2,
  MessageSquare,
  MoreHorizontal,
  Pencil,
  Pin,
  PinOff,
  RotateCcw,
  Square,
  SquareCheck,
  Trash2,
  X,
} from "lucide-react";
import { ledLine, leadersFor, leads, LIVE_LANES, masterOf, sorted, underRow, unnamed, useLed, useUnfolded } from "../led";
import { usePhone } from "../hooks/usePhone";
import { formatModelLabel, useModelNames } from "../modelLabels";
import { openThreadWindow } from "../deepLinks";
import { MuteItem } from "../notices/MuteItem";
import { useIsPicked } from "../threadSelection";
import { useCrew } from "../crew/crew";
import { nameOf } from "../crew/roles";
import { isSettled, STATUS, threadStatus } from "../threadStatus";
import type { SubagentLane, Thread, ThreadChange, ThreadTreeNode } from "../types";
import { ON_BOAT } from "./BoatPlace";
import { copyText } from "./CopyButton";
import { DeleteThreadDialog } from "./DeleteForGood";
import { anchorAtPointer, MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "./RowMenu";
import { Tooltip } from "./Tooltip";
import { NO_PROJECT } from "../noProject";

export function relTime(value: string | number, now: number): string {
  const seconds = Math.max(0, (now - (typeof value === "number" ? value : Date.parse(value))) / 1000);
  if (seconds < 60) return "now";
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h`;
  if (seconds < 86400 * 365) return `${Math.floor(seconds / 86400)}d`;
  return `${Math.floor(seconds / 86400 / 365)}y`;
}

/** Finished subagents leave the sidebar. One that still has a working helper stays, so the helper keeps its place. */
function visibleLanes(lanes: SubagentLane[], selectedLaneId: string | null): SubagentLane[] {
  const shown = new Set(lanes.filter((lane) => LIVE_LANES.includes(lane.status) || lane.id === selectedLaneId).map((lane) => lane.id));
  for (const lane of lanes) {
    if (shown.has(lane.id) && lane.parent_lane_id) shown.add(lane.parent_lane_id);
  }
  return lanes.filter((lane) => shown.has(lane.id));
}

/** Edits a name in place. Enter or leaving the field saves, Escape puts the old name back. */
export function InlineRename({ label, value, onSave, onDone, ...data }: {
  label: string;
  value: string;
  onSave: (next: string) => void;
  onDone: () => void;
  [data: `data-${string}`]: string | undefined;
}) {
  const [draft, setDraft] = useState(value);
  const inputRef = useRef<HTMLInputElement>(null);
  const settled = useRef(false);
  useLayoutEffect(() => inputRef.current?.select(), []);

  const finish = (save: boolean) => {
    if (settled.current) return;
    settled.current = true;
    const next = draft.trim();
    if (save && next && next !== value) onSave(next);
    onDone();
  };
  const button = "nb-inline-target inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-md hover:bg-[var(--surface-hover)] touch:h-11 touch:w-11";

  return (
    <div className="flex min-w-0 flex-1 items-center gap-1" onClick={(e) => e.stopPropagation()}>
      <input
        ref={inputRef}
        autoFocus
        aria-label={label}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing || (e.key !== "Enter" && e.key !== "Escape")) return;
          e.preventDefault();
          e.stopPropagation();
          finish(e.key === "Enter");
        }}
        onBlur={() => finish(true)}
        className="min-w-0 flex-1 rounded-md border border-[var(--accent)]/60 bg-[var(--bg)] px-1.5 py-0.5 text-[12px] text-[var(--fg)] focus:outline-none"
        {...data}
      />
      <button type="button" aria-label="Save name" onMouseDown={(e) => e.preventDefault()} onClick={() => finish(true)} className={`${button} text-[var(--success)]`}>
        <Check className="h-3 w-3" />
      </button>
      <button type="button" aria-label="Keep the old name" onMouseDown={(e) => e.preventDefault()} onClick={() => finish(false)} className={`${button} text-[var(--fg-subtle)]`}>
        <X className="h-3 w-3" />
      </button>
    </div>
  );
}

function LaneRow({ lane, selected, now, onSelect }: { lane: SubagentLane; selected: boolean; now: number; onSelect: (lane: SubagentLane) => void }) {
  const running = lane.status === "running" || lane.status === "queued";
  const state = running ? STATUS.working : lane.status === "awaiting_approval" ? STATUS.approval : lane.status === "failed" ? STATUS.error : null;
  const passed = lane.status === "completed" && lane.gates.length > 0 && lane.gates.every((gate) => gate.passed);
  const name = nameOf(lane, useCrew());
  return (
    <button
      type="button"
      data-nav-row="3"
      tabIndex={-1}
      onClick={() => onSelect(lane)}
      style={state ? ({ "--tone": state.color } as React.CSSProperties) : undefined}
      className={`flex w-full flex-col rounded-md px-2 py-1 text-left transition ${
        selected ? "bg-[var(--surface-active)] text-[var(--fg)]" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
      }`}
    >
      <span className="flex w-full items-center gap-1.5 text-[12px]">
        {state ? (
          <state.Icon className={`h-3 w-3 shrink-0 text-[var(--tone)] ${running ? "motion-safe:animate-spin" : ""}`} />
        ) : (
          <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${lane.status === "completed" ? "bg-[var(--success)]" : "bg-[var(--fg-subtle)]"}`} />
        )}
        <span className="shrink-0 rounded bg-[var(--surface-elevated)] px-1 text-[10px] text-[var(--fg-subtle)]">{name}</span>
        <span className="min-w-0 flex-1 truncate">{lane.title}</span>
        {passed && <Check aria-label="Checks passed" className="h-3 w-3 shrink-0 text-[var(--success)]" />}
        {!state && <span className="shrink-0 text-[10px] tabular-nums text-[var(--fg-subtle)]">{relTime(lane.updated_at, now)}</span>}
      </span>
      {state && <span className="block w-full truncate pl-[18px] text-[10px] text-[var(--tone)]">{lane.activity_detail || state.label}</span>}
    </button>
  );
}

export interface ThreadRowHandlers {
  onSelectThread: (thread: Thread) => void;
  onPrefetchThread?: (threadId: string) => void;
  onSelectLane: (lane: SubagentLane) => void;
  onOrganize: (threadIds: string[], change: ThreadChange) => void;
  onSnoozeThreads: (threadIds: string[], anchor: MenuAnchor) => void;
  onMoveThreads: (threadIds: string[], anchor: MenuAnchor) => void;
  onStopThread?: (threadId: string) => void;
  onDeleteThread: (threadId: string) => Promise<void>;
  onCopyThreadLink: (threadId: string) => void;
  onTurnIntoProject: (thread: Thread) => void;
  /** Puts a thread under another one, or on its own again. */
  onLead: (thread: Thread, leader: Thread | null) => void;
  onOpenInSplit?: (thread: Thread) => void;
  onForkThread?: (thread: Thread) => void;
  onExportThread?: (thread: Thread) => void;
  /** Makes this thread the project's Master. */
  onMakeMaster?: (projectId: string, thread?: Thread) => void;
}

const WOKE = { label: "Back from snooze", color: "var(--accent)", Icon: AlarmClock };

/** Where a menu was, for the one that follows it: its button may be gone by then. */
function besideRow(anchor: MenuAnchor): MenuAnchor {
  if (!("button" in anchor)) return anchor;
  const box = anchor.button.getBoundingClientRect();
  return { x: box.left, y: box.bottom };
}

const action =
  "inline-flex items-center rounded-md px-1 py-0.5 text-[var(--fg-muted)] transition hover:bg-[var(--surface-active)] hover:text-[var(--fg)] active:scale-95";

export const ThreadRow = memo(function ThreadRow({
  tn,
  loopId,
  loopColor,
  projectTitle,
  openFindings = 0,
  note,
  active,
  within = null,
  nested,
  selectedLaneId,
  now,
  on,
}: {
  tn: ThreadTreeNode;
  loopId?: string;
  loopColor?: string;
  projectTitle: string;
  openFindings?: number;
  /** Said under the title when nothing is going on in the thread. */
  note?: string;
  active: boolean;
  /** The open thread, when this one leads it. */
  within?: string | null;
  /** It stands under the thread that leads it. */
  nested?: boolean;
  selectedLaneId: string | null;
  now: number;
  on: ThreadRowHandlers;
}) {
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  const [renaming, setRenaming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [showAllLanes, setShowAllLanes] = useState(false);
  const [chosen, choose] = useUnfolded(tn.thread.id, "list");

  const t = tn.thread;
  const isMaster = t.kind === "master";
  const led = useLed(t.id);
  const line = led.length > 0 && !nested ? ledLine(led) : null;
  // Those it leads in another project stand there, and pinned ones at the top of this one.
  const own = useMemo(() => {
    const { needs, working, done } = sorted(led.filter((one) => one.thread.led_by === t.id && one.thread.project_id === t.project_id && one.thread.pinned == null));
    return [...needs, ...working, ...done.filter((one) => !isSettled(one) || one.thread.id === within)];
  }, [led, t.id, t.project_id, within]);
  const settled = t.status === "completed";
  const pinned = t.pinned != null;
  const picked = useIsPicked(t.id);
  const status = threadStatus(tn);
  const state = status === "idle" ? (t.woke_at ? WOKE : null) : STATUS[status];
  const named = !isMaster || !unnamed(t.title);
  const title = loopId ? t.title.replace(/^Loop · /, "") : named ? t.title : "Master";
  const master = masterOf(t.project_id);
  const lanes = visibleLanes(tn.lanes, selectedLaneId);
  const { unfolded, threads: rowsUnder, lanes: lanesShown } = underRow(own, lanes, chosen, within, selectedLaneId);
  const laneCount = `${lanes.length} agent${lanes.length === 1 ? "" : "s"}`;
  const folds = own.length > 0 || lanes.length > 0;
  const underCount = own.length > 0 ? `${own.length} thread${own.length === 1 ? "" : "s"}` : laneCount;
  const waitsFor = (!state || status === "update") && tn.left_running?.length ? `Waiting for ${tn.left_running[0]}${tn.left_running.length > 1 ? ` + ${tn.left_running.length - 1} more` : ""}` : null;
  // What a leader does itself shows on its icon. In words come its threads, and before them what waits for the person.
  const isKnown = (line && (status === "working" || (status === "update" && tn.goes_on))) || (status === "update" && waitsFor);
  const activity = state && !isKnown ? (line ? state.label : tn.live_detail || state.label) : null;
  const host = t.runs_on === ON_BOAT ? "on Boat" : t.target_host && t.target_host !== "mac" ? t.target_host : null;
  const added = tn.lines_added ?? 0;
  const deleted = tn.lines_deleted ?? 0;
  const files = tn.changed_files ?? 0;
  const phone = usePhone();
  const age = relTime(t.updated_at, now);
  useModelNames();
  const details = [formatModelLabel(t.model), t.branch, host, added || deleted ? `+${added} −${deleted}` : null].filter(Boolean);
  const secondary = phone
    ? [host, t.branch, added || deleted ? `+${added} −${deleted}` : null].filter(Boolean)
    : [age, ...details];
  const Icon = picked ? SquareCheck : loopId ? LoopIcon : (status === "update" && tn.goes_on ? Hourglass : state?.Icon) ?? (waitsFor || (tn.goes_on && !line) ? Hourglass : leads(t) ? Compass : settled ? Check : MessageSquare);
  const canRename = !isMaster;
  const organize = (change: ThreadChange) => on.onOrganize([t.id], change);
  const settle = () => organize({ action: settled ? "reopen" : "settle" });

  return (
    <div className={line && !unfolded ? "nb-stacked" : undefined}>
      <div
        data-thread-id={t.id}
        data-leads={led.length > 0 ? led.length : undefined}
        data-thread-status={status}
        data-thread-pinned={pinned ? "true" : undefined}
        data-master-row={isMaster ? "true" : undefined}
        data-picked={picked ? "true" : undefined}
        style={state ? ({ "--tone": state.color } as React.CSSProperties) : undefined}
        onContextMenu={(e) => {
          if (renaming) return;
          e.preventDefault();
          setMenu(anchorAtPointer(e));
        }}
        className={`group/row relative flex items-center gap-1 rounded-[9px] py-1 pl-2 pr-2 text-[12.5px] transition-colors duration-150 touch:min-h-12 touch:pr-0.5 touch:text-[14px] ${
          picked
            ? "bg-[var(--accent-soft)] text-[var(--fg)]"
            : state
            ? active
              ? "bg-[color-mix(in_srgb,var(--tone)_11%,var(--surface-active))] text-[var(--fg)]"
              : "bg-[color-mix(in_srgb,var(--tone)_6%,transparent)] text-[var(--fg)] hover:bg-[color-mix(in_srgb,var(--tone)_12%,var(--surface-hover))]"
            : active
              ? "bg-[var(--surface-active)] text-[var(--fg)]"
              : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
        }`}
      >
        {active && <span aria-hidden="true" className={`absolute inset-y-1.5 left-0.5 w-[2px] rounded-full ${state ? "bg-[var(--tone)]" : "bg-[var(--accent)]"}`} />}
        {folds && (
          <Tooltip label={unfolded ? (own.length > 0 ? "Hide its threads" : "Hide agents") : `Show ${underCount}`} side="right">
            <button
              type="button"
              tabIndex={-1}
              data-nav-toggle="true"
              aria-expanded={unfolded}
              onClick={() => choose(!unfolded)}
              className="nb-inline-target flex h-4 w-4 shrink-0 items-center justify-center rounded text-[var(--fg-subtle)] hover:text-[var(--fg)] touch:h-10 touch:w-6"
            >
              <ChevronRight className={`h-3 w-3 transition-transform duration-150 ease-out ${unfolded ? "rotate-90" : ""}`} />
            </button>
          </Tooltip>
        )}

        {renaming ? (
          <InlineRename
            label="Thread name"
            value={t.title}
            data-rename-thread-input={t.id}
            onSave={(title) => organize({ action: "rename", title })}
            onDone={() => setRenaming(false)}
          />
        ) : (
          <Tooltip label={named ? t.title : `${projectTitle} master`} hint={[...details, age].join(" · ")} side="right" delay={360}>
            <button
              type="button"
              data-loop-row={loopId}
              data-nav-row={nested ? "3" : "2"}
              tabIndex={-1}
              aria-current={active ? "true" : undefined}
              aria-label={[picked ? "Selected" : null, named ? t.title : `${projectTitle} master`, isMaster && named ? "Master" : null, activity, loopId && note, line?.words, settled ? "Settled" : null].filter(Boolean).join(", ")}
              onClick={() => on.onSelectThread(t)}
              onDoubleClick={() => canRename && setRenaming(true)}
              onKeyDown={(e) => {
                if (e.key !== "F2" || !canRename) return;
                e.preventDefault();
                e.stopPropagation();
                setRenaming(true);
              }}
              onMouseEnter={() => on.onPrefetchThread?.(t.id)}
              className="flex min-w-0 flex-1 items-start gap-1.5 rounded-md text-left focus-visible:outline-2 focus-visible:outline-[var(--accent)] touch:self-stretch touch:items-center"
            >
              <Icon
                className={`mt-[3px] h-3 w-3 shrink-0 touch:mt-0 touch:h-3.5 touch:w-3.5 ${status === "working" && !picked ? "motion-safe:animate-spin" : ""} ${
                  picked ? "text-[var(--accent)]" : state ? "text-[var(--tone)]" : isMaster || active ? "text-[var(--accent)]" : settled ? "text-[var(--success)]" : "text-[var(--fg-subtle)]"
                }`}
              />
              <span className="min-w-0 flex-1">
                <span className="flex items-center gap-1">
                  <span data-thread-title="true" className={`truncate ${active ? "font-medium" : ""}`}>{title}</span>
                  {isMaster && named && <span data-master-badge="true" className="shrink-0 rounded bg-[var(--accent-soft)] px-1 text-[10px] font-medium text-[var(--accent)]">Master</span>}
                  {pinned && <Pin aria-label="Pinned" className="h-2.5 w-2.5 shrink-0 text-[var(--fg-subtle)]" />}
                </span>
                {line ? (
                  <span data-led-line="true" className="block truncate text-[10.5px] leading-snug touch:text-[12px]">
                    {activity && <span className="text-[var(--tone)]">{activity} · </span>}
                    <span style={{ color: line.tone }}>{line.words}</span>
                  </span>
                ) : (
                  activity && <span className={`block truncate text-[10.5px] leading-snug touch:text-[12px] ${active ? "text-[color-mix(in_srgb,var(--tone)_80%,var(--fg))]" : "text-[var(--tone)]"}`}>{activity}</span>
                )}
                {loopId && note && <span className="block truncate text-[11px] font-medium tabular-nums touch:text-xs" style={{ color: loopColor }}>{note}</span>}
                {!loopId && !activity && !line && (waitsFor ?? note) && <span className="block truncate text-[10.5px] leading-snug text-[var(--fg-subtle)] touch:text-[12px]">{waitsFor ?? note}</span>}
                {!activity && !line && !waitsFor && !note && secondary.length > 0 && <span className="hidden truncate text-[12px] leading-snug text-[var(--fg-subtle)] touch:block">{secondary.join(" · ")}</span>}
              </span>
            </button>
          </Tooltip>
        )}

        {folds && !unfolded && !(phone && line) && (
          <span className="shrink-0 rounded-full bg-[var(--surface-elevated)] px-1.5 text-[10px] font-medium tabular-nums text-[var(--fg-muted)]">{own.length || lanes.length}</span>
        )}
        {isMaster && openFindings > 0 && (
          <Tooltip label={`${openFindings} thing${openFindings === 1 ? "" : "s"} to look at`} hint="Found by the last project check" side="right">
            <span className="shrink-0 rounded-full bg-[var(--accent-soft)] px-1.5 text-[10px] font-medium tabular-nums text-[var(--accent)]">{openFindings}</span>
          </Tooltip>
        )}
        {host && (
          <Tooltip label={`Works on ${host}`} hint="The agent itself runs on this computer" side="right">
            <span className="max-w-20 shrink-0 truncate rounded bg-[var(--surface-elevated)] px-1 py-0.5 text-[10px] text-[var(--fg-subtle)] touch:hidden">{host}</span>
          </Tooltip>
        )}
        {!renaming && (added > 0 || deleted > 0 || files > 0) && (
          <Tooltip label={`${files} file${files === 1 ? "" : "s"} changed`} hint={`${added.toLocaleString()} lines added, ${deleted.toLocaleString()} removed`} side="right">
            <span data-thread-diff-stat={t.id} className={`inline-flex shrink-0 gap-0.5 text-[10px] font-medium tabular-nums touch:hidden ${isMaster ? "" : "group-hover/row:hidden group-focus-within/row:hidden"}`}>
              {added > 0 && <span className="text-[var(--success)]">+{added}</span>}
              {deleted > 0 && <span className="text-[var(--danger)]">−{deleted}</span>}
              {!added && !deleted && <span className="text-[var(--warning)]">{files} file{files === 1 ? "" : "s"}</span>}
            </span>
          </Tooltip>
        )}
        {!renaming && (
          <time dateTime={t.updated_at} className={`shrink-0 text-[10px] ${active && state ? "text-[var(--fg-muted)]" : "text-[var(--fg-subtle)]"} touch:hidden ${isMaster ? "" : menu ? "hidden" : "group-hover/row:hidden group-focus-within/row:hidden"}`}>
            {age}
          </time>
        )}

        {isMaster && !renaming && (
          <span onClick={(e) => e.stopPropagation()} className={`${menu ? "inline-flex" : "hidden group-hover/row:inline-flex group-focus-within/row:inline-flex touch:inline-flex"} shrink-0`}>
            <button
              type="button"
              data-thread-menu-btn={t.id}
              aria-label="Actions for Master"
              aria-haspopup="menu"
              aria-expanded={menu !== null}
              onClick={(e) => {
                const button = e.currentTarget;
                setMenu((open) => (open ? null : { button }));
              }}
              className={action}
            >
              <MoreHorizontal className="h-3 w-3 touch:h-4 touch:w-4" />
            </button>
          </span>
        )}
        {!isMaster && !renaming && (
          <div onClick={(e) => e.stopPropagation()} className={`${menu ? "inline-flex" : "hidden group-hover/row:inline-flex group-focus-within/row:inline-flex touch:inline-flex"} shrink-0 items-center`}>
            {canRename && (
              <Tooltip label="Rename thread" shortcut="F2" side="right" delay={60}>
                <button type="button" data-rename-thread={t.id} onClick={() => setRenaming(true)} className={`${action} touch:hidden`}>
                  <Pencil className="h-3 w-3" />
                </button>
              </Tooltip>
            )}
            <Tooltip label={settled ? "Reopen thread" : "Settle thread"} hint={settled ? "Moves back to its project" : "Moves to Settled below, with its history"} side="right" delay={60}>
              <button
                type="button"
                data-settle-thread={settled ? undefined : t.id}
                data-reopen-thread={settled ? t.id : undefined}
                onClick={settle}
                className={`${action} touch:hidden`}
              >
                {settled ? <RotateCcw className="h-3 w-3" /> : <CheckCircle2 className="h-3 w-3" />}
              </button>
            </Tooltip>
            <Tooltip label="Thread actions" side="right" delay={60} disabled={menu !== null}>
              <button
                type="button"
                data-thread-menu-btn={t.id}
                aria-label={`Actions for ${t.title}`}
                aria-haspopup="menu"
                aria-expanded={menu !== null}
                onClick={(e) => {
                  const button = e.currentTarget;
                  setMenu((open) => (open ? null : { button }));
                }}
                className={action}
              >
                <MoreHorizontal className="h-3 w-3 touch:h-4 touch:w-4" />
              </button>
            </Tooltip>
          </div>
        )}
        {/* The last in the row, so that nothing that shows on hover moves it away from the pointer. */}
        {status === "working" && on.onStopThread && (
          <Tooltip label="Stop this turn" tone="danger" side="right" delay={60}>
            <button
              type="button"
              data-sidebar-stop-thread={t.id}
              onClick={() => on.onStopThread!(t.id)}
              className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-md bg-[var(--danger)]/14 text-[var(--danger)] transition hover:bg-[var(--danger)]/25 active:scale-90"
            >
              <Square className="h-2.5 w-2.5 fill-current" />
            </button>
          </Tooltip>
        )}
      </div>

      {menu && (
        <RowMenu anchor={menu} label={`Actions for ${t.title}`} onClose={() => setMenu(null)} data-thread-context-menu={t.id}>
          {phone && <p className="break-words px-2.5 py-2 text-xs text-[var(--fg-muted)]">{[title, age, ...details].join(" · ")}</p>}
          {!isMaster && (
            <>
              <MenuItem icon={Pencil} shortcut="F2" onSelect={() => setRenaming(true)}>Rename</MenuItem>
              <MenuItem icon={pinned ? PinOff : Pin} data-pin-thread-action={t.id} onSelect={() => organize({ action: pinned ? "unpin" : "pin" })}>
                {pinned ? "Unpin" : "Pin to the top"}
              </MenuItem>
              {t.snoozed_until ? (
                <MenuItem icon={AlarmClockOff} data-wake-thread={t.id} onSelect={() => organize({ action: "wake" })}>End snooze</MenuItem>
              ) : (
                <MenuItem icon={AlarmClock} data-snooze-thread={t.id} onSelect={() => on.onSnoozeThreads([t.id], besideRow(menu))}>Snooze…</MenuItem>
              )}
              <MuteItem projectId={t.project_id} threadId={t.id} />
              <MenuItem icon={settled ? RotateCcw : CheckCircle2} onSelect={settle}>{settled ? "Reopen" : "Settle"}</MenuItem>
              {t.project_id === NO_PROJECT && (
                <MenuItem icon={FolderPlus} data-into-project={t.id} onSelect={() => on.onTurnIntoProject(t)}>Turn into a project…</MenuItem>
              )}
              <MenuItem icon={FolderInput} data-move-thread={t.id} onSelect={() => on.onMoveThreads([t.id], besideRow(menu))}>Move to a project…</MenuItem>
              {leadersFor(t).map((leader) => (
                <MenuItem key={leader.id} icon={Compass} data-put-under={leader.id} hint="It hears how this goes, and its questions show there" onSelect={() => on.onLead(t, leader)}>
                  Put under “{leader.kind === "master" ? "Master" : leader.title}”
                </MenuItem>
              ))}
              {t.led_by && <MenuItem icon={CornerLeftUp} data-take-out={t.id} onSelect={() => on.onLead(t, null)}>Let it stand on its own</MenuItem>}
              {master && on.onMakeMaster && <MenuItem icon={Compass} data-open-master={master.id} onSelect={() => on.onSelectThread(master)}>Open Master</MenuItem>}
              {t.project_id !== NO_PROJECT && on.onMakeMaster && (
                <MenuItem icon={Crown} data-make-master={t.id} hint="It plans and hands out the work of this project" onSelect={() => on.onMakeMaster!(t.project_id, t)}>
                  Make project Master
                </MenuItem>
              )}
              <MenuDivider />
            </>
          )}
          {on.onOpenInSplit && <MenuItem icon={Columns2} data-split-thread-action={t.id} onSelect={() => on.onOpenInSplit!(t)}>Open in split view</MenuItem>}
          <MenuItem icon={AppWindow} data-own-window={t.id} onSelect={() => openThreadWindow(t.id)}>
            {window.__TAURI_INTERNALS__ ? "Open in its own window" : "Open in its own tab"}
          </MenuItem>
          <MenuItem icon={Link2} data-copy-thread-link={t.id} onSelect={() => on.onCopyThreadLink(t.id)}>Copy link</MenuItem>
          <MenuItem icon={Copy} onSelect={() => void copyText(t.id)}>Copy thread ID</MenuItem>
          {on.onForkThread && <MenuItem icon={GitFork} data-fork-thread-action={t.id} onSelect={() => on.onForkThread!(t)}>Fork into a new thread</MenuItem>}
          {on.onExportThread && <MenuItem icon={FileDown} data-export-thread-action={t.id} onSelect={() => on.onExportThread!(t)}>Export as Markdown</MenuItem>}
          {!isMaster && (
            <>
              <MenuDivider />
              <MenuItem icon={Archive} data-archive-thread={t.id} onSelect={() => organize({ action: "archive" })}>Archive</MenuItem>
              <MenuItem icon={Trash2} data-delete-thread={t.id} onSelect={() => setDeleting(true)}>Delete…</MenuItem>
            </>
          )}
        </RowMenu>
      )}
      {deleting && <DeleteThreadDialog thread={t} onDelete={() => on.onDeleteThread(t.id)} onClose={() => setDeleting(false)} />}

      {rowsUnder.length > 0 && (
        <div data-led-by={t.id} className="ml-[18px] mt-0.5 space-y-0.5 border-l border-[var(--border)] pl-1.5">
          {rowsUnder.map((one) => (
            <ThreadRow key={one.thread.id} tn={one} projectTitle={projectTitle} active={one.thread.id === within} within={within} nested selectedLaneId={selectedLaneId} now={now} on={on} />
          ))}
        </div>
      )}

      {lanesShown.length > 0 && (() => {
        // O(L) parent-child index + default inline cap so 200 threads x 10 subagents never mount 2,000 spinning SVGs at once.
        const INLINE_CAP = 8;
        const laneIds = new Set(lanesShown.map((l) => l.id));
        const childrenByParent = new Map<string, SubagentLane[]>();
        const roots: SubagentLane[] = [];
        for (const lane of lanesShown) {
          if (lane.parent_lane_id && laneIds.has(lane.parent_lane_id)) {
            const list = childrenByParent.get(lane.parent_lane_id);
            if (list) list.push(lane);
            else childrenByParent.set(lane.parent_lane_id, [lane]);
          } else {
            roots.push(lane);
          }
        }
        const cappedRoots = showAllLanes || roots.length <= INLINE_CAP ? roots : roots.slice(0, INLINE_CAP);
        const hiddenCount = roots.length - cappedRoots.length;
        const row = (l: SubagentLane) => <LaneRow key={l.id} lane={l} selected={l.id === selectedLaneId} now={now} onSelect={on.onSelectLane} />;
        return (
          <div className="ml-[18px] mt-0.5 space-y-0.5 border-l border-[var(--border)] pl-2">
            {cappedRoots.map((lane) => {
              const helpers = childrenByParent.get(lane.id);
              return (
                <div key={lane.id} className="space-y-0.5">
                  {row(lane)}
                  {helpers && helpers.length > 0 && (
                    <div className="ml-3 space-y-0.5 border-l border-[var(--border)]/80 pl-2">{helpers.map(row)}</div>
                  )}
                </div>
              );
            })}
            {hiddenCount > 0 && (
              <button
                type="button"
                onClick={() => setShowAllLanes(true)}
                className="w-full rounded-md px-2 py-0.5 text-left text-[10.5px] font-medium tabular-nums text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              >
                +{hiddenCount} more agent{hiddenCount === 1 ? "" : "s"}
              </button>
            )}
          </div>
        );
      })()}
    </div>
  );
});
