interface Tab {
  session_id: string;
  created_at: string;
  by_person?: boolean;
}

const SAVED = "nb-tab-order";
let order: string[] = [];
try {
  order = JSON.parse(localStorage.getItem(SAVED) ?? "[]") as string[];
} catch {
  // They are in the order in which they were opened then.
}

/** Where the next tabs of the person go: behind the one whose link they open, after those that it opened before. */
let behind: { from: string; last: string } | null = null;
export const opensBehind = (from: string | null) => {
  if (from === null) behind = null;
  else if (behind?.from !== from) behind = { from, last: from };
};

/** The tabs as someone put them. New ones come last, unless a link opened them. */
export function inOrder<T extends Tab>(tabs: T[]): T[] {
  const open = new Map(tabs.map((tab) => [tab.session_id, tab]));
  const next = order.filter((id) => open.has(id));
  const fresh = tabs.filter((tab) => !order.includes(tab.session_id)).toSorted((a, b) => a.created_at.localeCompare(b.created_at));
  for (const { session_id, by_person } of fresh) {
    const after = behind && by_person ? Math.max(next.indexOf(behind.last), next.indexOf(behind.from)) : -1;
    next.splice(after < 0 ? next.length : after + 1, 0, session_id);
    if (behind && after >= 0) behind.last = session_id;
  }
  keep(next);
  return next.map((id) => open.get(id)!);
}

/** Puts a tab where another one is. That one makes room. */
export function moveTab(id: string, to: string) {
  const at = order.indexOf(to);
  if (at < 0 || !order.includes(id)) return;
  const next = order.filter((other) => other !== id);
  next.splice(at, 0, id);
  keep(next);
}

function keep(next: string[]) {
  if (next.join() === order.join()) return;
  order = next;
  try {
    localStorage.setItem(SAVED, JSON.stringify(next));
  } catch {
    // Full or blocked storage: the order holds until NB Code starts again.
  }
}
