import { useSyncExternalStore } from "react";

const DRAFTS_KEPT = 80;

/**
 * Things that go out with the next message, such as comments on the code. They are kept on this device, under `key`,
 * for each unsent message. `draft` names that: a thread's, or the first of a new one.
 */
export function draftItems<Item extends { id: string }>(key: string) {
  const nothing: Item[] = [];
  const listeners = new Set<() => void>();
  const read = (): Record<string, Item[]> => {
    try {
      return JSON.parse(localStorage.getItem(key) ?? "{}") ?? {};
    } catch {
      return {};
    }
  };
  let drafts = read();
  const tell = () => listeners.forEach((listener) => listener());

  // Another window or pane of the app shows the same message box.
  window.addEventListener("storage", (e) => {
    if (e.key !== key) return;
    drafts = read();
    tell();
  });

  const change = (draft: string, edit: (items: Item[]) => Item[]) => {
    const next = edit(drafts[draft] ?? nothing);
    const { [draft]: _, ...others } = drafts;
    drafts = Object.fromEntries([...Object.entries(others), ...(next.length > 0 ? [[draft, next] as const] : [])].slice(-DRAFTS_KEPT));
    try {
      localStorage.setItem(key, JSON.stringify(drafts));
    } catch {
      // Storage is full or blocked: only this window remembers.
    }
    tell();
  };

  const of = (draft: string) => drafts[draft] ?? nothing;

  return {
    of,
    change,
    /** Replaces them all, as when a message is sent or put aside. */
    set: (draft: string, items: Item[]) => {
      if (items !== of(draft) && items.length + of(draft).length > 0) change(draft, () => items);
    },
    remove: (draft: string, id: string) => change(draft, (all) => all.filter((item) => item.id !== id)),
    update: (draft: string, id: string, part: Partial<Item>) => change(draft, (all) => all.map((item) => (item.id === id ? { ...item, ...part } : item))),
    use: (draft: string) =>
      useSyncExternalStore(
        (listener) => {
          listeners.add(listener);
          return () => listeners.delete(listener);
        },
        () => of(draft),
      ),
  };
}

export const newItemId = () => crypto.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
