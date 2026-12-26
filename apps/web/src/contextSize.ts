import type { ContextSize, TimelineItem } from "./types";

const SAVED_RE = /"context":(\{[^{}]*\})/;

/**
 * How full the model's window was after the thread's latest measured reply.
 * Null when nothing was measured, or when the conversation has been compacted since.
 */
export function savedContext(timeline: TimelineItem[]): ContextSize | null {
  for (let i = timeline.length - 1; i >= 0; i--) {
    const item = timeline[i];
    if (item.role === "summary") return null;
    const saved = item.role === "assistant" ? SAVED_RE.exec(item.metadata_json) : null;
    if (!saved) continue;
    try {
      const size = JSON.parse(saved[1]) as ContextSize;
      if (size.tokens > 0) return size;
    } catch {
      // Not the daemon's record: keep looking.
    }
  }
  return null;
}

/** Who makes room when a conversation gets long: NB Code for the models it runs itself, else the agent. */
export const makesOwnRoom = (driver: string | undefined) => driver !== undefined && driver !== "open_ai_compat" && driver !== "anthropic_api";

/** Whether the latest reply is from an agent that never says how full it is. */
export function keepsSizeToItself(timeline: TimelineItem[]): boolean {
  const last = timeline.findLast((item) => item.role === "assistant" || item.role === "summary");
  return last?.role === "assistant" && !savedContext(timeline);
}
