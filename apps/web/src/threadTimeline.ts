import { api } from "./api";
import { readTurnMeta } from "./turnFailure";
import type { ThreadStatePayload, TimelineItem } from "./types";

const EXPORT_PAGE = 500;

export function hasOlderMessages(st: ThreadStatePayload): boolean {
  return st.has_more && st.timeline.length > 0;
}

function withTimeline(
  st: ThreadStatePayload,
  timeline: ThreadStatePayload["timeline"],
  hasMore: boolean,
): ThreadStatePayload {
  return { ...st, timeline, has_more: hasMore };
}

/**
 * A refresh returns only the newest page. Keep the older rows already on screen
 * by joining the two where they meet; the fresh page wins for everything after.
 */
export function mergeThreadState(
  prev: ThreadStatePayload | null | undefined,
  fresh: ThreadStatePayload,
): ThreadStatePayload {
  if (!prev || prev.thread.id !== fresh.thread.id || !hasOlderMessages(fresh)) return fresh;
  const cut = prev.timeline.findIndex((x) => x.id === fresh.timeline[0].id);
  if (cut <= 0) return fresh;
  return withTimeline(
    fresh,
    [...prev.timeline.slice(0, cut), ...fresh.timeline],
    hasOlderMessages(prev),
  );
}

/** Puts a message that was just saved where it belongs, in place of the one that stood for it until then. */
export function withMessage(timeline: TimelineItem[], item: TimelineItem): TimelineItem[] {
  const others = timeline.filter((m) => m.id !== item.id && !(m.id.startsWith("opt_") && m.role === item.role && m.content === item.content));
  const later = others.findIndex((m) => Date.parse(m.created_at) > Date.parse(item.created_at));
  return others.toSpliced(later < 0 ? others.length : later, 0, item);
}

/** Fetch the page before the oldest loaded row and put it in front. */
export async function loadOlderPage(
  st: ThreadStatePayload,
  limit: number,
  signal?: AbortSignal,
): Promise<{ page: ThreadStatePayload; oldestId: string }> {
  const oldestId = st.timeline[0].id;
  const page = await api.threadState(st.thread.id, limit, signal, oldestId);
  return { page, oldestId };
}

export function prependPage(
  st: ThreadStatePayload,
  { page, oldestId }: { page: ThreadStatePayload; oldestId: string },
): ThreadStatePayload {
  if (st.timeline[0]?.id !== oldestId) return st;
  const known = new Set(st.timeline.map((x) => x.id));
  const older = page.timeline.filter((x) => !known.has(x.id));
  return withTimeline(st, [...older, ...st.timeline], older.length > 0 && hasOlderMessages(page));
}

/** Every message in the thread, for export. Fails rather than returning part of it. */
export async function loadWholeThread(threadId: string): Promise<ThreadStatePayload> {
  let st = await api.threadState(threadId, EXPORT_PAGE);
  while (hasOlderMessages(st)) {
    const before = st.timeline.length;
    st = prependPage(st, await loadOlderPage(st, EXPORT_PAGE));
    if (st.timeline.length === before) {
      throw new Error("the daemon returned only part of this thread");
    }
  }
  return st;
}

/** Messages NB Code sends for the person, to take a goal further, to go on after an update or a refusal, or to say what it ended. */
const SENT_BY_APP = new Set(["update_resume", "aqua_heal_resume", "goal_check", "goal_resume", "background_task", "try_again", "memory_guard", "connection_resume", "room_resume", "helpers_resume"]);

/** Messages that started no reply of the thread itself. */
const ASIDE = new Set(["agent_call", "remember"]);

/** The message that the latest reply is about, however far back it is. */
export async function lastRequest(threadId: string): Promise<TimelineItem | undefined> {
  const asks = (item: TimelineItem) => writtenByPerson(item) && !ASIDE.has(readTurnMeta(item.metadata_json).kind ?? "");
  let st = await api.threadState(threadId, 30);
  let found = st.timeline.findLast(asks);
  while (!found && hasOlderMessages(st)) {
    st = prependPage(st, await loadOlderPage(st, 100));
    found = st.timeline.findLast(asks);
  }
  return found;
}

/** Whether somebody typed this message. */
export function writtenByPerson(item: TimelineItem): boolean {
  return item.role === "user" && !SENT_BY_APP.has(readTurnMeta(item.metadata_json).kind ?? "");
}

/** The note the daemon adds to a reply that a new message cut short; the message below it already shows that. */
export const STEER_MARKER_RE = /\s*_\(Steered mid-turn[^)]*\)_\s*$/;
/** And to one you stopped, which the row says in its own words. */
export const STOP_MARKER_RE = /\s*_\(Stopped by user\)_\s*$|^Stopped after \d+ tool calls?\.$/;

/** What "Reply" quotes when nothing is selected in a reply: its first line. */
export function firstLine(reply: string): string {
  const first = reply.split("\n").map((line) => line.trim()).find((line) => line && !line.startsWith("```")) ?? "";
  return first.length > 140 ? `${first.slice(0, 140)}…` : first;
}
