import { useState } from "react";

/** How many of a conversation's entries are on the page when it is opened. */
export const SHOWN_AT_FIRST = 28;

/** How many entries came in after this one. Zero when it isn't there anymore. */
export function cameAfter(entries: readonly { id: string }[], id: string | undefined): number {
  const at = entries.findLastIndex((entry) => entry.id === id);
  return at < 0 ? 0 : entries.length - 1 - at;
}

/**
 * Next count of entries to render. Switching conversations resets to `SHOWN_AT_FIRST` so old scrolled-up
 * timelines don't keep every subsequent thread mounted with hundreds of DOM nodes and media buffers.
 */
export function nextShownCount(
  count: number,
  lastThreadKey: string | null,
  threadKey: string | null,
  lastNewest: string | undefined,
  entries: readonly { id: string }[],
  following: boolean,
): number {
  if (lastThreadKey !== threadKey) return SHOWN_AT_FIRST;
  return following ? count : count + cameAfter(entries, lastNewest);
}

/**
 * How much of a conversation is on the page, counted back from its newest entry. While the reader is further up, new
 * entries add to it: otherwise each one would take the oldest entry shown off the page, and in the end the one being read.
 */
export function useShownPart(threadKey: string | null, entries: readonly { id: string }[], following: () => boolean) {
  const [count, setCount] = useState(SHOWN_AT_FIRST);
  const newest = entries.at(-1)?.id;
  const [last, setLast] = useState({ threadKey, newest });
  if (last.threadKey !== threadKey || last.newest !== newest) {
    setLast({ threadKey, newest });
    const next = nextShownCount(count, last.threadKey, threadKey, last.newest, entries, following());
    if (next !== count) setCount(next);
  }
  return [count, setCount] as const;
}
