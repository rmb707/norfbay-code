import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent, type PointerEvent } from "react";
import { AlarmClock, Archive, Bell, BellOff, CheckCircle2, FileDown, FolderInput, MoreHorizontal, Pin, PinOff, RotateCcw, Square, X } from "lucide-react";
import { toggleMute, useAlerts } from "../notices/alerts";
import { pickedThreads, pickRange, pickThreads, togglePicked, usePickedThreads } from "../threadSelection";
import { isSettled, threadStatus } from "../threadStatus";
import type { ProjectTreeNode, ThreadChange, ThreadTreeNode } from "../types";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "./RowMenu";
import { Tooltip } from "./Tooltip";

export interface SelectionHandlers {
  onOrganize: (threadIds: string[], change: ThreadChange) => void;
  onSnoozeThreads: (threadIds: string[], anchor: MenuAnchor) => void;
  onMoveThreads: (threadIds: string[], anchor: MenuAnchor) => void;
  onStopThreads: (threadIds: string[]) => void;
  onExportThreads: (threadIds: string[]) => void;
}

const LONG_PRESS_MS = 420;
/** A finger that moves further is scrolling. */
const STILL_PX = 9;

const rowOf = (target: EventTarget | null) => (target as HTMLElement | null)?.closest<HTMLElement>("[data-thread-id]:not([data-master-row])");
const rowsIn = (list: HTMLElement) => [...list.querySelectorAll<HTMLElement>("[data-thread-id]:not([data-master-row])")];

/** Picking several threads: ⌘ and ⇧ click, ⇧ with the arrow keys, or a long press. Returns what the list listens to. */
export function useThreadPicking(openThreadId: string | null, pickable: ReadonlySet<string>) {
  const press = useRef<{ timer: number; x: number; y: number } | null>(null);
  /** The click that ends a long press is not a tap. */
  const pressed = useRef(false);
  const byTouch = useRef(false);

  // What was archived or deleted, or what a filter hides, is no longer picked: nothing happens to a thread that isn't in the list.
  useEffect(() => {
    const picked = pickedThreads();
    const left = [...picked].filter((id) => pickable.has(id));
    if (left.length !== picked.size) pickThreads(left);
  }, [pickable]);
  useEffect(() => () => pickThreads([], null), []);

  const cancelPress = () => {
    window.clearTimeout(press.current?.timer);
    press.current = null;
  };
  const stop = (e: MouseEvent | KeyboardEvent) => {
    e.preventDefault();
    e.stopPropagation();
  };

  return {
    onPointerDownCapture: (e: PointerEvent<HTMLElement>) => {
      byTouch.current = e.pointerType === "touch";
      pressed.current = false;
      const row = byTouch.current && (e.target as HTMLElement).closest("[data-nav-row]") ? rowOf(e.target) : null;
      if (!row) return;
      const timer = window.setTimeout(() => {
        press.current = null;
        pressed.current = true;
        navigator.vibrate?.(8);
        togglePicked(row.dataset.threadId!);
      }, LONG_PRESS_MS);
      press.current = { timer, x: e.clientX, y: e.clientY };
    },
    onPointerMoveCapture: (e: PointerEvent<HTMLElement>) => {
      const start = press.current;
      if (start && Math.hypot(e.clientX - start.x, e.clientY - start.y) > STILL_PX) cancelPress();
    },
    onPointerUpCapture: cancelPress,
    onPointerCancelCapture: cancelPress,
    onContextMenuCapture: (e: MouseEvent<HTMLElement>) => {
      // Some phones open the menu of a row after a long press. The dots at its end do that.
      if (byTouch.current && rowOf(e.target)) stop(e);
    },
    onClickCapture: (e: MouseEvent<HTMLElement>) => {
      const row = rowOf(e.target);
      if (pressed.current) {
        pressed.current = false;
        stop(e);
        return;
      }
      if (!row || !(e.target as HTMLElement).closest("[data-nav-row]")) return;
      const id = row.dataset.threadId!;
      if (e.shiftKey) {
        stop(e);
        pickRange(rowsIn(e.currentTarget).map((r) => r.dataset.threadId!), id, openThreadId);
      } else if (e.metaKey || e.ctrlKey || (byTouch.current && pickedThreads().size)) {
        stop(e);
        togglePicked(id);
      } else pickThreads([], id);
    },
    onKeyDownCapture: (e: KeyboardEvent<HTMLElement>) => {
      const row = rowOf(e.target);
      if ((e.target as HTMLElement).closest("input")) return;
      if (row && e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
        stop(e);
        const rows = rowsIn(e.currentTarget);
        const next = rows[rows.indexOf(row) + (e.key === "ArrowDown" ? 1 : -1)];
        if (!next) return;
        pickRange(rows.map((r) => r.dataset.threadId!), next.dataset.threadId!, row.dataset.threadId!);
        next.querySelector<HTMLElement>("[data-nav-row]")?.focus();
      } else if (row && (e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "a") {
        stop(e);
        pickThreads(rowsIn(e.currentTarget).map((r) => r.dataset.threadId!));
      }
    },
  };
}

const BUTTON =
  "inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-95 touch:h-11 touch:w-11";

/** What can be done with the picked threads. Only there while some are picked. */
export function SelectionBar({ nodes, listRef, on }: {
  nodes: ProjectTreeNode[];
  /** Right-clicking a picked row in it opens the menu for all of them. */
  listRef: { current: HTMLElement | null };
  on: SelectionHandlers;
}) {
  const picked = usePickedThreads();
  const alerts = useAlerts();
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  const threads = useMemo<ThreadTreeNode[]>(
    () => (picked.size ? nodes.flatMap((node) => node.threads.filter((tn) => picked.has(tn.thread.id))) : []),
    [nodes, picked],
  );
  const some = threads.length > 0;

  useEffect(() => {
    const list = listRef.current;
    if (!some || !list) return;
    const onMenu = (e: globalThis.MouseEvent) => {
      const row = rowOf(e.target);
      if (!row || !pickedThreads().has(row.dataset.threadId!)) return;
      e.preventDefault();
      e.stopPropagation();
      setMenu({ x: e.clientX, y: e.clientY });
    };
    list.addEventListener("contextmenu", onMenu, true);
    return () => list.removeEventListener("contextmenu", onMenu, true);
  }, [some, listRef]);

  useEffect(() => {
    if (!some) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key !== "Escape" || (e.target as HTMLElement).closest?.("input, textarea, [contenteditable], .xterm")) return;
      if (document.querySelector("[role=menu], [role=dialog]")) return;
      e.preventDefault();
      e.stopPropagation();
      pickThreads([], null);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [some]);

  if (!some) return null;
  const ids = threads.map((tn) => tn.thread.id);
  const working = threads.filter((tn) => threadStatus(tn) === "working").map((tn) => tn.thread.id);
  const settled = threads.every(isSettled);
  const pinned = threads.every((tn) => tn.thread.pinned != null);
  const muted = ids.every((id) => alerts?.muted_threads.some((thread) => thread.id === id));
  const settle = () => on.onOrganize(ids, { action: settled ? "reopen" : "settle" });
  const place = (e: MouseEvent): MenuAnchor => {
    const box = e.currentTarget.getBoundingClientRect();
    return { x: box.left, y: box.top - 4 };
  };
  const SettleIcon = settled ? RotateCcw : CheckCircle2;
  const count = `${ids.length} thread${ids.length === 1 ? "" : "s"}`;

  return (
    <div
      role="toolbar"
      aria-label={`${count} selected`}
      data-selection-bar="true"
      className="nb-reveal flex shrink-0 items-center gap-0.5 border-t border-[var(--border)] bg-[var(--accent-soft)] py-1 pl-3.5 pr-1.5 text-[12px] touch:text-[14px]"
    >
      <span role="status" className="min-w-0 flex-1 truncate font-medium tabular-nums text-[var(--fg)]">{ids.length} selected</span>
      <Tooltip label={settled ? "Reopen" : "Settle"} side="top">
        <button type="button" data-selection-settle="true" onClick={settle} className={BUTTON}><SettleIcon className="h-3.5 w-3.5 touch:h-4 touch:w-4" /></button>
      </Tooltip>
      <Tooltip label="Snooze" side="top">
        <button type="button" data-selection-snooze="true" aria-haspopup="menu" onClick={(e) => on.onSnoozeThreads(ids, place(e))} className={BUTTON}>
          <AlarmClock className="h-3.5 w-3.5 touch:h-4 touch:w-4" />
        </button>
      </Tooltip>
      <Tooltip label="Move to a project" side="top">
        <button type="button" data-selection-move="true" aria-haspopup="menu" onClick={(e) => on.onMoveThreads(ids, place(e))} className={BUTTON}>
          <FolderInput className="h-3.5 w-3.5 touch:h-4 touch:w-4" />
        </button>
      </Tooltip>
      <Tooltip label="More" side="top" disabled={menu !== null}>
        <button type="button" data-selection-more="true" aria-haspopup="menu" aria-expanded={menu !== null} onClick={(e) => setMenu(menu ? null : { button: e.currentTarget })} className={BUTTON}>
          <MoreHorizontal className="h-3.5 w-3.5 touch:h-4 touch:w-4" />
        </button>
      </Tooltip>
      <Tooltip label="Clear the selection" shortcut="Esc" side="top">
        <button type="button" data-selection-clear="true" onClick={() => pickThreads([], null)} className={BUTTON}><X className="h-3.5 w-3.5 touch:h-4 touch:w-4" /></button>
      </Tooltip>
      {menu && (
        <RowMenu anchor={menu} label={`Actions for ${count}`} onClose={() => setMenu(null)} data-selection-menu="true">
          <div className="px-2.5 py-1 text-[11px] font-semibold tabular-nums text-[var(--fg-subtle)]">{count}</div>
          <MenuItem icon={pinned ? PinOff : Pin} data-selection-pin="true" onSelect={() => on.onOrganize(ids, { action: pinned ? "unpin" : "pin" })}>
            {pinned ? "Unpin" : "Pin to the top"}
          </MenuItem>
          {alerts && (
            <MenuItem icon={muted ? Bell : BellOff} data-selection-mute={String(!muted)} onSelect={() => void toggleMute(ids.map((id) => ({ thread_id: id })), !muted)}>
              {muted ? "Unmute" : "Mute"}
            </MenuItem>
          )}
          <MenuItem icon={SettleIcon} onSelect={settle}>{settled ? "Reopen" : "Settle"}</MenuItem>
          {working.length > 0 && (
            <MenuItem icon={Square} count={working.length < ids.length ? working.length : undefined} data-selection-stop="true" onSelect={() => on.onStopThreads(working)}>
              Stop the agents
            </MenuItem>
          )}
          <MenuItem icon={FileDown} data-selection-export="true" hint={ids.length > 1 ? "All in one file" : undefined} onSelect={() => on.onExportThreads(ids)}>
            Export as Markdown
          </MenuItem>
          <MenuDivider />
          <MenuItem icon={Archive} data-selection-archive="true" onSelect={() => on.onOrganize(ids, { action: "archive" })}>Archive</MenuItem>
        </RowMenu>
      )}
    </div>
  );
}
