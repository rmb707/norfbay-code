import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

/** How long after the last touch a list counts as in use. */
const QUIET_MS = 3000;
/** A mouse that rests on the list is about to click there. Only one that was left there for long doesn't count. */
const RESTING_MS = 60_000;
/** Whoever clicks this soon after rows moved still meant what was there before. */
const UNSEEN_MS = 500;
/** A mouse that moves less stays where it is. */
const STILL_PX = 4;
/** How long after a press a change is taken to come from it. */
const PRESS_MS = 1000;

/** Whether someone scrolls the list or moves over it. Its rows shouldn't change places under the pointer then. */
export function useListInUse(list: RefObject<HTMLElement | null>): boolean {
  const [inUse, setInUse] = useState(false);
  useEffect(() => {
    const el = list.current!;
    let timer = 0;
    const end = () => {
      window.clearTimeout(timer);
      setInUse(false);
    };
    const use = (event: Event) => {
      const byMouse = event instanceof PointerEvent ? event.pointerType === "mouse" : event instanceof WheelEvent;
      window.clearTimeout(timer);
      timer = window.setTimeout(end, byMouse ? RESTING_MS : QUIET_MS);
      setInUse(true);
    };
    // A finger leaves with every tap.
    const leave = (event: PointerEvent) => event.pointerType === "mouse" && end();
    const events = ["pointermove", "pointerdown", "wheel", "touchmove"] as const;
    events.forEach((name) => el.addEventListener(name, use, { passive: true }));
    el.addEventListener("pointerleave", leave);
    return () => {
      window.clearTimeout(timer);
      events.forEach((name) => el.removeEventListener(name, use));
      el.removeEventListener("pointerleave", leave);
    };
  }, []);
  return inUse;
}

/** What tells a row of the list from the others, also after it was drawn anew. */
const idOf = (row: HTMLElement) => row.dataset.threadId ?? row.dataset.projectId!;

/** How far each row is from the start of the list, whatever part of it is on screen, and the section it is in. */
interface Rows {
  places: Map<string, number>;
  sections: Map<string, Element | null>;
}

function rowsIn(list: HTMLElement): Rows {
  const box = list.getBoundingClientRect();
  const scale = box.height / list.offsetHeight || 1;
  const places: Rows["places"] = new Map();
  const sections: Rows["sections"] = new Map();
  for (const row of list.querySelectorAll<HTMLElement>("[data-thread-id], [data-project-id]")) {
    if (places.has(idOf(row))) continue;
    places.set(idOf(row), (row.getBoundingClientRect().top - box.top) / scale + list.scrollTop);
    sections.set(idOf(row), row.closest("section"));
  }
  return { places, sections };
}

/** The row at this height of the list: the last one that starts above it. */
export function rowAt(places: Map<string, number>, y: number): string | null {
  let found: string | null = null;
  let top = -Infinity;
  for (const [id, at] of places) if (at <= y && at > top) [found, top] = [id, at];
  return found;
}

/** How a list was drawn: where each row was, and how far it was scrolled. */
interface Drawn {
  places: Map<string, number>;
  top: number;
}

/** Whether a row that was on screen is somewhere else on it now, or gone. */
export function hasMoved(before: Drawn, now: Drawn, height: number): boolean {
  for (const [id, was] of before.places) {
    const y = was - before.top;
    if (y < -1 || y >= height) continue;
    const is = now.places.get(id);
    if (is === undefined || Math.abs(is - now.top - y) > 2) return true;
  }
  return false;
}

/**
 * Leaves a list where the person scrolled it when rows come, go or change their order above. Safari never does that
 * by itself, and no browser does when the row at the top is the one that moves. `view` names what is listed: another
 * filter is another list.
 *
 * The row under the pointer stays there, unless it went to another section: whoever settles a thread goes on where they
 * were, and doesn't follow it down to Settled.
 *
 * What can't stay moves on, and then a click that was already on its way opens the row it was meant for: opening a
 * thread can make its row lower or take it out of the list, and the second click of a double click would open the next.
 */
export function useKeepsPlace(list: RefObject<HTMLElement | null>, view: string, inUse: boolean) {
  const seen = useRef<(Drawn & Rows & { view: string }) | null>(null);
  /** How the list was before its rows moved, and when they did: each time in the last moment, the first one first. */
  const moved = useRef<(Drawn & { at: number })[]>([]);
  /** Where the mouse is over the list, in pixels from its top, and since when. */
  const mouse = useRef<{ y: number; at: number } | null>(null);
  /** What was pressed last. `opens` when that was a thread and not, say, a project to unfold. */
  const press = useRef<{ id: string; at: number; opens: boolean } | null>(null);
  const observer = useRef<ResizeObserver | null>(null);

  useLayoutEffect(() => {
    const el = list.current!;
    const look = () => (seen.current = { view: seen.current?.view ?? view, top: el.scrollTop, ...rowsIn(el) });
    const onScroll = () => seen.current && (seen.current.top = el.scrollTop);
    const onPress = (event: Event) => {
      const target = event.target as Element;
      const row = target.closest<HTMLElement>("[data-thread-id], [data-project-id]");
      const opens = Boolean(row?.dataset.threadId && target.closest("[data-nav-row]"));
      press.current = { id: row ? idOf(row) : "", at: performance.now(), opens };
    };
    // Rows can also be folded or grow by themselves. That is what the person asked for, and nothing to undo later.
    observer.current = new ResizeObserver(look);
    const heightOf = (event: MouseEvent) => {
      const box = el.getBoundingClientRect();
      return (event.clientY - box.top) / (box.height / el.offsetHeight || 1);
    };
    const onMove = (event: PointerEvent) => {
      if (event.pointerType !== "mouse") return;
      const y = heightOf(event);
      // A hand that clicks is never quite still.
      if (!mouse.current || Math.abs(y - mouse.current.y) > STILL_PX) mouse.current = { y, at: performance.now() };
    };
    const onLeave = () => (mouse.current = null);
    let meant: string | null = null;
    /** The thread that was pressed last. */
    let last: { id: string; y: number; at: number } | null = null;
    // On the window, to come before the page itself hears of it.
    const onDown = (event: PointerEvent) => {
      meant = null;
      const before = last;
      last = null;
      const row = el.contains(event.target as Node) && (event.target as Element).closest("[data-nav-row]");
      if (!row || !row.closest("[data-thread-id], [data-project-id]") || !seen.current) return;
      const [now, y] = [performance.now(), heightOf(event)];
      const is = rowAt(seen.current.places, y + el.scrollTop);
      let was = is;
      if (before && now - before.at < UNSEEN_MS && Math.abs(y - before.y) <= STILL_PX) was = before.id;
      else {
        // A mouse that came later has seen what was there by then.
        const since = event.pointerType === "mouse" && mouse.current ? mouse.current.at : 0;
        const seenLast = moved.current.find(({ at }) => at > now - UNSEEN_MS && at >= since);
        if (seenLast) was = rowAt(seenLast.places, y + seenLast.top);
      }
      if (was !== is) meant = was;
      // Unfolding a project moves rows as well, and there the next click is meant for a new one.
      if (was && (meant || row.closest("[data-thread-id]"))) last = { id: was, y, at: now };
    };
    const onClick = (event: MouseEvent) => {
      const id = meant;
      meant = null;
      if (!id || !event.detail || !el.contains(event.target as Node)) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      const name = CSS.escape(id);
      const row = el.querySelector<HTMLElement>(`:is([data-thread-id="${name}"], [data-project-id="${name}"]) [data-nav-row]`);
      if (row && !row.hasAttribute("aria-current")) row.click();
    };
    window.addEventListener("pointerdown", onDown, true);
    window.addEventListener("click", onClick, true);
    el.addEventListener("pointermove", onMove, { passive: true });
    el.addEventListener("pointerleave", onLeave);
    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("pointerdown", onPress, { passive: true });
    el.addEventListener("keydown", onPress, { passive: true });
    return () => {
      observer.current?.disconnect();
      window.removeEventListener("pointerdown", onDown, true);
      window.removeEventListener("click", onClick, true);
      el.removeEventListener("pointermove", onMove);
      el.removeEventListener("pointerleave", onLeave);
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("pointerdown", onPress);
      el.removeEventListener("keydown", onPress);
    };
  }, []);

  useLayoutEffect(() => {
    const el = list.current!;
    const before = seen.current;
    const { places, sections } = rowsIn(el);
    // A list that got shorter is already scrolled back to its new end.
    const isCut = before && el.scrollTop < before.top && el.scrollTop + el.clientHeight >= el.scrollHeight - 1;
    const top = isCut ? before.top : el.scrollTop;
    const now = performance.now();
    const pressed = press.current && now - press.current.at < PRESS_MS ? press.current : null;
    if (before?.view === view && (top > 0 || (inUse && mouse.current))) {
      const held = pressed?.id || (mouse.current && rowAt(before.places, mouse.current.y + before.top));
      const stays = held && before.sections.get(held) === sections.get(held);
      const by = moveOf(before.places, places, top, top + el.clientHeight, stays ? held : null);
      if (top + by !== el.scrollTop) el.scrollTop = top + by;
    }
    seen.current = { view, top: el.scrollTop, places, sections };
    if (before?.view !== view || (pressed && !pressed.opens)) moved.current = [];
    else if (hasMoved(before, seen.current, el.clientHeight)) {
      moved.current = [...moved.current.filter(({ at }) => at > now - UNSEEN_MS), { places: before.places, top: before.top, at: now }];
    }
    for (const part of el.children) observer.current?.observe(part);
  });
}

/**
 * How far to scroll so that what is on screen stays. The rows that changed places went further than the ones they
 * passed, so the smallest move is the one to follow. The pressed row counts for all, because the pointer is on it.
 */
export function moveOf(before: Map<string, number>, now: Map<string, number>, top: number, bottom: number, pressed: string | null): number {
  let by: number | null = null;
  for (const [id, was] of before) {
    const is = now.get(id);
    if (is === undefined || was < top - 1 || was >= bottom) continue;
    const move = Math.round(is - was);
    if (id === pressed) return move;
    if (by === null || Math.abs(move) < Math.abs(by)) by = move;
  }
  return by ?? 0;
}
