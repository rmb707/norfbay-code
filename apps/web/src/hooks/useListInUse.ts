import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

/** How long after the last movement in it a list counts as in use. */
const QUIET_MS = 3000;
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
    const use = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(end, QUIET_MS);
      setInUse(true);
    };
    const events = ["pointermove", "pointerdown", "wheel", "touchmove"] as const;
    events.forEach((name) => el.addEventListener(name, use, { passive: true }));
    el.addEventListener("pointerleave", end);
    return () => {
      window.clearTimeout(timer);
      events.forEach((name) => el.removeEventListener(name, use));
      el.removeEventListener("pointerleave", end);
    };
  }, []);
  return inUse;
}

/** What tells a row of the list from the others, also after it was drawn anew. */
const idOf = (row: HTMLElement) => row.dataset.threadId ?? row.dataset.projectId!;

/** How far each row is from the start of the list, whatever part of it is on screen. */
function placesIn(list: HTMLElement): Map<string, number> {
  const box = list.getBoundingClientRect();
  const scale = box.height / list.offsetHeight || 1;
  const places = new Map<string, number>();
  for (const row of list.querySelectorAll<HTMLElement>("[data-thread-id], [data-project-id]")) {
    if (!places.has(idOf(row))) places.set(idOf(row), (row.getBoundingClientRect().top - box.top) / scale + list.scrollTop);
  }
  return places;
}

/**
 * Leaves a list where the person scrolled it when rows come, go or change their order above. Safari never does that
 * by itself, and no browser does when the row at the top is the one that moves. `view` names what is listed: another
 * filter is another list.
 */
export function useKeepsPlace(list: RefObject<HTMLElement | null>, view: string) {
  const seen = useRef<{ view: string; top: number; places: Map<string, number> } | null>(null);
  const press = useRef<{ id: string; at: number } | null>(null);
  const observer = useRef<ResizeObserver | null>(null);

  useLayoutEffect(() => {
    const el = list.current!;
    const look = () => (seen.current = { view: seen.current?.view ?? view, top: el.scrollTop, places: placesIn(el) });
    const onScroll = () => seen.current && (seen.current.top = el.scrollTop);
    const onPress = (event: Event) => {
      const row = (event.target as Element).closest<HTMLElement>("[data-thread-id], [data-project-id]");
      press.current = row && { id: idOf(row), at: performance.now() };
    };
    // Rows can also be folded or grow by themselves. That is what the person asked for, and nothing to undo later.
    observer.current = new ResizeObserver(look);
    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("pointerdown", onPress, { passive: true });
    el.addEventListener("keydown", onPress, { passive: true });
    return () => {
      observer.current?.disconnect();
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("pointerdown", onPress);
      el.removeEventListener("keydown", onPress);
    };
  }, []);

  useLayoutEffect(() => {
    const el = list.current!;
    const before = seen.current;
    const places = placesIn(el);
    // A list that got shorter is already scrolled back to its new end.
    const isCut = before && el.scrollTop < before.top && el.scrollTop + el.clientHeight >= el.scrollHeight - 1;
    const top = isCut ? before.top : el.scrollTop;
    if (before?.view === view && top > 0) {
      const pressed = press.current && performance.now() - press.current.at < PRESS_MS ? press.current.id : null;
      const by = moveOf(before.places, places, top, top + el.clientHeight, pressed);
      if (top + by !== el.scrollTop) el.scrollTop = top + by;
    }
    seen.current = { view, top: el.scrollTop, places };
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
