import { useSyncExternalStore } from "react";
import { loadDraft, saveDraft } from "./drafts";
import { EMPTY_DRAFT } from "./message";

/** Unsent instructions, one per subagent. Its panel goes away with every change of tab, so they can't live there. */
const keyOf = (laneId: string) => `lane:${laneId}`;
/** What the boxes on screen show. Without any, the saved text counts, which another window may have sent since. */
const shown = new Map<string, string>();
const onTheWay = new Map<string, string[]>();
const watching = new Set<() => void>();

const together = (texts: string[]) => texts.filter((text) => text.trim()).join("\n\n");

export function laneDraft(laneId: string): string {
  const text = shown.get(laneId) ?? loadDraft(keyOf(laneId)).text;
  shown.set(laneId, text);
  return text;
}

export function saveLaneDraft(laneId: string, text: string) {
  shown.set(laneId, text);
  // What is on its way stays saved until it has arrived, in case the page closes before that.
  saveDraft(keyOf(laneId), { ...EMPTY_DRAFT, text: together([...(onTheWay.get(laneId) ?? []), text]) });
  watching.forEach((tell) => tell());
}

function watch(tell: () => void) {
  watching.add(tell);
  return () => {
    watching.delete(tell);
    if (watching.size === 0) for (const id of shown.keys()) if (!onTheWay.has(id)) shown.delete(id);
  };
}

export const useLaneDraft = (laneId: string) => useSyncExternalStore(watch, () => laneDraft(laneId));

/**
 * Sends what is typed. The box is empty from then on, so it can't be sent again while it is on its way. What could
 * not be sent comes back, before anything typed since.
 */
export async function sendLaneDraft(laneId: string, send: (content: string) => Promise<unknown>) {
  const content = laneDraft(laneId).trim();
  if (!content) return;
  onTheWay.set(laneId, [...(onTheWay.get(laneId) ?? []), content]);
  saveLaneDraft(laneId, "");
  const over = (text: string) => {
    const others = (onTheWay.get(laneId) ?? []).filter((other) => other !== content);
    if (others.length > 0) onTheWay.set(laneId, others);
    else onTheWay.delete(laneId);
    saveLaneDraft(laneId, text);
  };
  try {
    await send(content);
  } catch (error) {
    over(together([content, laneDraft(laneId)]));
    throw error;
  }
  over(laneDraft(laneId));
}
