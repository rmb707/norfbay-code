import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { pickedThreads } from "../threadSelection";
import { pageScale } from "../utils/pageScale";

export interface DragHandlers {
  /** The whole list of pinned threads in its new order. */
  onOrderPinned: (threadIds: string[]) => void;
  onMoveTo: (threadIds: string[], projectId: string) => void;
  onOpenBeside?: (threadId: string) => void;
  /** Every project in its new order. */
  onOrderProjects: (projectIds: string[]) => void;
}

/** What is dragged: threads, or a whole project. */
type Load = { kind: "threads"; ids: string[]; projects: Set<string>; label: string } | { kind: "project"; id: string; label: string };
/** Where it would land. The box is drawn there, in screen pixels: a thin one is a gap between two rows. */
interface Landing {
  box: { left: number; top: number; width: number; height: number };
  drop: () => void;
  words: string;
}

const START_PX = 6;
/** This close to the top or bottom, the list scrolls by itself. */
const EDGE_PX = 36;

const projectAt = (el: Element | null) =>
  (el?.closest("[data-project-id]") ?? el?.closest("[data-thread-id]")?.closest("[data-project-block]")?.querySelector("[data-project-id]") ?? null) as HTMLElement | null;

/** Puts some ids before or after another one, keeping their order. */
function placedAt(list: string[], ids: string[], target: string, after: boolean): string[] {
  const rest = list.filter((id) => !ids.includes(id));
  const at = rest.indexOf(target);
  return at < 0 ? list : rest.toSpliced(at + Number(after), 0, ...ids);
}

/**
 * Dragging in the list: pinned threads and projects into another order, threads to another project, and a thread
 * onto the page to read it beside the open one. With the keyboard ⌥↑ and ⌥↓ do the ordering.
 */
export function useSidebarDrag({ pinned, projects, on }: {
  /** Pinned threads of all projects, in order. */
  pinned: string[];
  projects: string[];
  on: DragHandlers;
}): { onPointerDown: (e: PointerEvent<HTMLElement>) => void; onKeyDown: (e: KeyboardEvent<HTMLElement>) => boolean; drawing: ReactNode } {
  const layer = useRef<DragLayerHandle>(null);
  const end = useRef<(() => void) | null>(null);
  const latest = useRef({ pinned, projects, on });
  latest.current = { pinned, projects, on };
  useEffect(() => () => end.current?.(), []);

  const landingFor = (load: Load, list: HTMLElement, x: number, y: number): Landing | null => {
    const { pinned, projects, on } = latest.current;
    const hit = document.elementFromPoint(x, y);
    const gap = (row: Element, after: boolean) => {
      const box = row.getBoundingClientRect();
      return { left: box.left, width: box.width, top: (after ? box.bottom : box.top) - 1, height: 2 };
    };
    if (!list.contains(hit)) {
      const stage = hit?.closest<HTMLElement>("[data-thread-stage]");
      if (!stage || load.kind !== "threads" || load.ids.length !== 1 || !on.onOpenBeside) return null;
      const box = stage.getBoundingClientRect();
      const width = box.width / (Number(stage.dataset.threadStage) + 1);
      const [id] = load.ids;
      return { box: { left: box.right - width, top: box.top, width, height: box.height }, drop: () => on.onOpenBeside!(id), words: "Open beside" };
    }
    const header = projectAt(hit);
    if (!header) return null;
    const target = header.dataset.projectId!;
    if (load.kind === "project") {
      const block = header.closest("[data-project-block]")!;
      const box = block.getBoundingClientRect();
      const after = y > box.top + box.height / 2;
      const order = placedAt(projects, [load.id], target, after);
      return target === load.id || order.join() === projects.join() ? null : { box: gap(block, after), drop: () => on.onOrderProjects(order), words: "" };
    }
    const row = hit!.closest<HTMLElement>("[data-thread-pinned]");
    if (row && load.projects.size === 1 && load.projects.has(target)) {
      const id = row.dataset.threadId!;
      const box = row.getBoundingClientRect();
      const after = y > box.top + box.height / 2;
      const order = placedAt(pinned, load.ids, id, after);
      return load.ids.includes(id) || order.join() === pinned.join() ? null : { box: gap(row, after), drop: () => on.onOrderPinned(order), words: "" };
    }
    if ([...load.projects].every((id) => id === target)) return null;
    const box = header.getBoundingClientRect();
    return { box: { left: box.left, top: box.top, width: box.width, height: box.height }, drop: () => on.onMoveTo(load.ids, target), words: `Move to ${header.dataset.projectName}` };
  };

  const loadFrom = (target: HTMLElement): Load | null => {
    const thread = target.closest<HTMLElement>("[data-thread-id]");
    if (thread) {
      if (thread.dataset.masterRow) return null;
      const id = thread.dataset.threadId!;
      const picked = pickedThreads();
      const ids = picked.has(id) ? [...picked] : [id];
      const list = thread.closest("nav")!;
      const homes = ids.map((one) => projectAt(list.querySelector(`[data-thread-id="${one}"]`))?.dataset.projectId ?? "");
      const name = thread.querySelector("[data-thread-title]")?.textContent ?? "";
      return { kind: "threads", ids, projects: new Set(homes), label: ids.length > 1 ? `${ids.length} threads` : name };
    }
    const project = target.closest<HTMLElement>("[data-project-id]");
    return project && { kind: "project", id: project.dataset.projectId!, label: project.dataset.projectName ?? "" };
  };

  const onPointerDown = (e: PointerEvent<HTMLElement>) => {
    // On a touch screen the same movement scrolls. Its menus move and pin as well.
    if (e.button !== 0 || e.pointerType === "touch" || e.metaKey || e.ctrlKey || e.shiftKey) return;
    if (!(e.target as HTMLElement).closest("[data-nav-row]")) return;
    const list = e.currentTarget;
    const load = loadFrom(e.target as HTMLElement);
    if (!load) return;
    const start = { x: e.clientX, y: e.clientY };
    let at = start;
    let landing: Landing | null = null;
    let dragging = false;
    let frame = 0;

    const look = () => {
      landing = landingFor(load, list, at.x, at.y);
      layer.current?.({ label: load.label, landing, ...at });
    };
    const scroll = () => {
      const box = list.getBoundingClientRect();
      const over = at.x >= box.left && at.x <= box.right;
      const by = !over ? 0 : at.y < box.top + EDGE_PX ? -8 : at.y > box.bottom - EDGE_PX ? 8 : 0;
      if (by) {
        list.scrollTop += by;
        look();
      }
      frame = requestAnimationFrame(scroll);
    };
    const onMove = (move: globalThis.PointerEvent) => {
      at = { x: move.clientX, y: move.clientY };
      if (!dragging) {
        if (Math.hypot(at.x - start.x, at.y - start.y) < START_PX) return;
        dragging = true;
        document.documentElement.dataset.dragging = "true";
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        frame = requestAnimationFrame(scroll);
      }
      move.preventDefault();
      look();
    };
    const finish = () => {
      end.current = null;
      cancelAnimationFrame(frame);
      delete document.documentElement.dataset.dragging;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", finish);
      window.removeEventListener("keydown", onKey, true);
      layer.current?.(null);
    };
    const onUp = () => {
      const drop = landing?.drop;
      if (dragging) {
        // The row under the pointer is not being clicked.
        const swallow = (click: MouseEvent) => {
          click.preventDefault();
          click.stopPropagation();
        };
        window.addEventListener("click", swallow, { capture: true, once: true });
        window.setTimeout(() => window.removeEventListener("click", swallow, true));
      }
      finish();
      drop?.();
    };
    const onKey = (key: globalThis.KeyboardEvent) => {
      if (key.key !== "Escape" || !dragging) return;
      key.preventDefault();
      key.stopPropagation();
      finish();
    };
    end.current?.();
    end.current = finish;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", finish);
    window.addEventListener("keydown", onKey, true);
  };

  /** Moves the row with the focus one place. True when the key was meant for this. */
  const onKeyDown = (e: KeyboardEvent<HTMLElement>): boolean => {
    if (!e.altKey || e.metaKey || e.ctrlKey || e.shiftKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return false;
    const target = e.target as HTMLElement;
    const thread = target.closest<HTMLElement>("[data-thread-id]");
    const project = thread ? null : target.closest<HTMLElement>("[data-project-id]");
    if (!project && !thread?.dataset.threadPinned) return false;
    e.preventDefault();
    const id = thread?.dataset.threadId ?? project!.dataset.projectId!;
    const rows = thread
      ? [...thread.closest("[data-project-block]")!.querySelectorAll<HTMLElement>("[data-thread-pinned]")].map((row) => row.dataset.threadId!)
      : [...e.currentTarget.querySelectorAll<HTMLElement>("[data-project-id]")].map((row) => row.dataset.projectId!);
    const down = e.key === "ArrowDown";
    const neighbour = rows[rows.indexOf(id) + (down ? 1 : -1)];
    if (!neighbour) return true;
    if (thread) on.onOrderPinned(placedAt(pinned, [id], neighbour, down));
    else on.onOrderProjects(placedAt(projects, [id], neighbour, down));
    // The row is taken out of the page for a moment on its way, and again when the new order is saved. It keeps the focus.
    const list = e.currentTarget;
    const until = performance.now() + 1_000;
    const keepFocus = () => {
      if (document.activeElement === document.body) list.querySelector<HTMLElement>(`[data-${thread ? "thread" : "project"}-id="${id}"] [data-nav-row]`)?.focus();
      if (performance.now() < until) requestAnimationFrame(keepFocus);
    };
    requestAnimationFrame(keepFocus);
    return true;
  };

  return { onPointerDown, onKeyDown, drawing: <DragLayer handle={layer} /> };
}

interface Drawing {
  label: string;
  landing: Landing | null;
  x: number;
  y: number;
}
type DragLayerHandle = (drawing: Drawing | null) => void;

/** The name at the pointer and the place it would land. It has its own state, so that the list doesn't redraw with every move. */
function DragLayer({ handle }: { handle: RefObject<DragLayerHandle | null> }) {
  const [drawing, setDrawing] = useState<Drawing | null>(null);
  useLayoutEffect(() => {
    handle.current = setDrawing;
  }, [handle]);
  if (!drawing) return null;
  const { label, landing, x, y } = drawing;
  const zoom = pageScale();
  return createPortal(
    <div aria-hidden className="pointer-events-none fixed inset-0 z-[95]">
      {landing && (
        <div
          data-drag-landing={landing.words || "gap"}
          className={`absolute rounded-[10px] ${landing.words ? "border-2 border-[var(--accent)] bg-[var(--accent)]/12" : "bg-[var(--accent)]"}`}
          style={{ left: landing.box.left / zoom, top: landing.box.top / zoom, width: landing.box.width / zoom, height: landing.box.height / zoom }}
        />
      )}
      <div
        data-drag-label="true"
        className="nb-glass-popover absolute left-0 top-0 max-w-60 rounded-[10px] px-2.5 py-1.5 text-[12px] font-medium text-[var(--fg)]"
        style={{ transform: `translate(${x / zoom + 12}px, ${y / zoom + 10}px)` }}
      >
        <span className="block truncate">{label}</span>
        {landing?.words && <span className="block truncate text-[11px] font-normal text-[var(--accent)]">{landing.words}</span>}
      </div>
    </div>,
    document.body,
  );
}
