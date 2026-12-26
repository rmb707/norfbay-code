import { useSyncExternalStore } from "react";

/** The threads picked in the list. Kept outside React, so that picking one redraws its row and not the whole list. */
let picked: ReadonlySet<string> = new Set();
/** Where a range starts. */
let anchor: string | null = null;
const listeners = new Set<() => void>();

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

export function pickThreads(ids: Iterable<string>, from?: string | null) {
  const next = new Set(ids);
  if (from !== undefined) anchor = from;
  if (!next.size && !picked.size) return;
  picked = next;
  listeners.forEach((listener) => listener());
}

export const pickedThreads = () => picked;

export const usePickedThreads = () => useSyncExternalStore(subscribe, pickedThreads);
export const useIsPicked = (id: string) => useSyncExternalStore(subscribe, () => picked.has(id));

export function togglePicked(id: string) {
  pickThreads(picked.has(id) ? [...picked].filter((other) => other !== id) : [...picked, id], id);
}

/** Everything between the last one picked and this one, in the order of the list. */
export function pickRange(rows: string[], id: string, start: string | null) {
  const from = rows.indexOf(anchor && rows.includes(anchor) ? anchor : (start ?? id));
  const to = rows.indexOf(id);
  if (to < 0) return;
  const at = from < 0 ? to : from;
  pickThreads(rows.slice(Math.min(at, to), Math.max(at, to) + 1), rows[at]);
}
