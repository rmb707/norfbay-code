import { useSyncExternalStore } from "react";
import { bySender } from "./composer/message";
import { extractQuestionsFromMessage, type Question } from "./composer/questions";
import { needsYou, STATUS, threadStatus } from "./threadStatus";
import type { ApprovalRequest, ProjectTreeNode, ProviderHeadroom, SubagentLane, Thread, ThreadTreeNode, TimelineItem } from "./types";
import { isCutInTwo, isPause, isWentOn } from "./workLog";

/** Threads that another one opened and leads. */

/** A Master has the whole project; a thread in Master mode leads the ones it opens. Both lead. */
export const leads = (thread: Pick<Thread, "kind" | "mode">) => thread.kind === "master" || thread.mode === "lead";

/** The name of a project's Master until somebody gives it another. */
export const unnamed = (title: string) => title === "Master" || title === "Master Steward";

export const LIVE_LANES = ["running", "queued", "awaiting_approval", "needs_verification"];
export const liveLanes = (lanes: SubagentLane[]) => lanes.filter((lane) => LIVE_LANES.includes(lane.status));

const NOBODY: ThreadTreeNode[] = [];

/** The threads under each leader, also those that one of them leads. */
export function underLeaders(nodes: ProjectTreeNode[]): Map<string, ThreadTreeNode[]> {
  const all = nodes.flatMap((node) => node.threads);
  const known = new Map(all.map((tn) => [tn.thread.id, tn]));
  const found = new Map<string, ThreadTreeNode[]>();
  for (const tn of all) {
    const seen = new Set([tn.thread.id]);
    for (let id = tn.thread.led_by; id && known.has(id) && !seen.has(id); id = known.get(id)!.thread.led_by) {
      seen.add(id);
      found.set(id, [...(found.get(id) ?? []), tn]);
    }
  }
  return found;
}

/**
 * Those that stand under the thread that leads them, because that is in the list too. A pinned one stays on its own, and
 * so does the project's Master.
 */
export function underTheirLeader(node: Pick<ProjectTreeNode, "threads">, listed: ThreadTreeNode[]): Set<ThreadTreeNode> {
  const there = new Set(listed.map((tn) => tn.thread.id));
  return new Set(node.threads.filter((tn) => tn.thread.kind !== "master" && tn.thread.pinned == null && tn.thread.led_by && there.has(tn.thread.led_by)));
}

/** Whether something goes on for a thread, with its agents or the threads it leads too, or will by itself: one that was refused tries again. */
const busy = (tn: ThreadTreeNode) =>
  ["working", "waiting"].includes(threadStatus(tn)) || liveLanes(tn.lanes).length > 0 || Boolean(tn.goes_on || tn.left_running?.length);

/** Those that need the person, the oldest first, and those at work and the rest, the newest first. */
export function sorted(led: ThreadTreeNode[]) {
  const newest = [...led].sort((a, b) => b.thread.updated_at.localeCompare(a.thread.updated_at));
  const oldest = [...newest].reverse();
  // An unread reply is not a question: its leader has it.
  const waits = (tn: ThreadTreeNode) => needsYou(threadStatus(tn)) && threadStatus(tn) !== "done";
  const works = (tn: ThreadTreeNode) => !waits(tn) && busy(tn);
  return { needs: oldest.filter(waits), working: newest.filter(works), done: newest.filter((tn) => !waits(tn) && !works(tn)) };
}

const threads = (count: number) => `${count} thread${count === 1 ? "" : "s"}`;

/** What the threads under a leader do, in one line and its colour. */
export function ledLine(led: ThreadTreeNode[]): { words: string; tone: string; attention: boolean } {
  const { needs, working } = sorted(led);
  if (needs.length) return { words: `${threads(needs.length)} need${needs.length === 1 ? "s" : ""} you`, tone: STATUS[threadStatus(needs[0]) as "input"].color, attention: true };
  if (working.length) return { words: `${threads(working.length)} working`, tone: STATUS.working.color, attention: false };
  return { words: "No threads working", tone: "var(--fg-subtle)", attention: false };
}

let masters: Thread[] = [];
let under: ReadonlyMap<string, ThreadTreeNode[]> = new Map();
const listeners = new Set<() => void>();
const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

const same = (a: ThreadTreeNode[], b: ThreadTreeNode[]) => a.length === b.length && a.every((tn, i) => tn === b[i]);

/** Takes over the list of projects. A leader whose threads didn't change isn't drawn again. */
export function setLed(nodes: ProjectTreeNode[]) {
  masters = nodes.flatMap((node) => node.threads.filter((tn) => leads(tn.thread) && tn.thread.status === "active").map((tn) => tn.thread));
  const next = underLeaders(nodes);
  let changed = next.size !== under.size;
  for (const [id, led] of next) {
    const before = under.get(id);
    if (before && same(before, led)) next.set(id, before);
    else changed = true;
  }
  if (!changed) return;
  under = next;
  listeners.forEach((listener) => listener());
}

/** Every thread under this one. */
export const useLed = (id: string | null | undefined) => useSyncExternalStore(subscribe, () => (id && under.get(id)) || NOBODY);

/** A project's Master, if it has one. */
export const masterOf = (projectId: string) => masters.find((one) => one.project_id === projectId && one.kind === "master");

/** The threads of a project that this one can be put under: those in Master mode that it doesn't lead itself. */
export function leadersFor(thread: Thread): Thread[] {
  const mine = under.get(thread.id) ?? NOBODY;
  return masters.filter((one) => one.project_id === thread.project_id && one.id !== thread.id && one.id !== thread.led_by && !mine.some((tn) => tn.thread.id === one.id));
}

export interface LedQuestion {
  /** Stays the same while the same thing is asked. */
  key: string;
  thread: Thread;
  questions: Question[];
  /** The request its agent waits for in the middle of a turn. Without one the answer is its next message. */
  requestId?: string;
  /** The reply that asked at its end, when there is no request. */
  replyId?: string;
}

/** What the threads under a leader ask the person, the oldest first. */
export function askedByLed(led: ThreadTreeNode[]): LedQuestion[] {
  return sorted(led).needs.flatMap(({ thread, asks }): LedQuestion[] => {
    if (!asks) return [];
    if ("reply" in asks) {
      const questions = extractQuestionsFromMessage(asks.reply);
      return questions.length ? [{ key: `reply:${asks.id}`, thread, questions, replyId: asks.id }] : [];
    }
    const { request_id: requestId, question, options, placeholder } = asks;
    // A question with set answers, such as an agent's request to run a command, is shown as it came.
    const several = options.length > 0 ? [] : extractQuestionsFromMessage(question);
    return [{ key: `turn:${requestId}`, thread, requestId, questions: several.length > 1 ? several : [{ id: requestId, prompt: question, options, placeholder }] }];
  });
}

const about = (item: TimelineItem, word: string) => item.metadata_json.includes(word);
export const isTold = (item: TimelineItem) => item.role === "assistant" && about(item, '"kind":"told"');

/** An agent that leads says so when a message of a thread brings nothing for the person, as in turn_mode.rs. */
export const isQuietReply = (reply: string) => /^[\s`*_.]*\[quiet\][\s`*_.]*$/i.test(reply);

/**
 * The conversation of a leader as its person has it: their own messages, and what the agent says to them. What its
 * threads write to it is left out.
 */
export function betweenUs(items: TimelineItem[]): TimelineItem[] {
  let forPerson = false;
  let open = false;
  return items.filter((item, i) => {
    // The work goes on for whoever it was for.
    if (isPause(item) || isWentOn(item) || (item.role === "user" && (about(item, '"kind":"background_task"') || about(item, '"kind":"goal_check"')))) return forPerson;
    if (item.role === "user") {
      const theirs = bySender(item.content).some((part) => part.from === null);
      // Read in the middle of a reply, a message belongs to that.
      if (theirs || !open) forPerson = theirs;
      open = true;
      return theirs;
    }
    if (item.role === "reasoning") return false;
    if (item.role !== "assistant" || isTold(item)) return true;
    if (isCutInTwo(items, i)) return forPerson;
    if (about(item, '"goes_on":true')) return false;
    open = false;
    return forPerson || !isQuietReply(item.content);
  });
}

export interface ThreadBranch {
  tn: ThreadTreeNode;
  children: ThreadBranch[];
}

/** The threads under a leader as they hang together: those it opened, those that they opened, and so on. */
export function branches(leaderId: string, led: ThreadTreeNode[]): ThreadBranch[] {
  const seen = new Set([leaderId]);
  const under = (id: string): ThreadBranch[] =>
    led.flatMap((tn) => {
      if (tn.thread.led_by !== id || seen.has(tn.thread.id)) return [];
      seen.add(tn.thread.id);
      return [{ tn, children: under(tn.thread.id) }];
    });
  return under(leaderId);
}

/** A branch and everything below it. */
export const within = (branch: ThreadBranch): ThreadTreeNode[] => [branch.tn, ...branch.children.flatMap(within)];

/** The branches with something going on or waiting, and those that are through. */
export function byWork(all: ThreadBranch[]) {
  const isOver = (branch: ThreadBranch) => !counts(within(branch)).working && !counts(within(branch)).needs;
  return { live: all.filter((one) => !isOver(one)), done: all.filter(isOver) };
}

export function counts(led: ThreadTreeNode[]) {
  const { needs, working } = sorted(led);
  return {
    working: working.length,
    needs: needs.length,
    agents: led.reduce((sum, tn) => sum + liveLanes(tn.lanes).length, 0),
  };
}

/**
 * What waits for the person under a leader, the oldest first: questions, requests for approval and threads that failed.
 * An approval of an agent belongs to the thread that opened the agent.
 */
export interface Need {
  tn: ThreadTreeNode;
  approvals: ApprovalRequest[];
  question: LedQuestion | null;
  failed: boolean;
}

export function needsOf(led: ThreadTreeNode[], approvals: ApprovalRequest[]): Need[] {
  const questions = new Map(askedByLed(led).map((asked) => [asked.thread.id, asked]));
  const of = (tn: ThreadTreeNode) =>
    approvals.filter((one) => one.status === "pending" && (one.lane_id ? tn.lanes.some((lane) => lane.id === one.lane_id) : one.thread_id === tn.thread.id));
  const { needs } = sorted(led);
  // A request of an agent can arrive before its thread is known to wait.
  const more = led.filter((tn) => !needs.includes(tn) && of(tn).length > 0);
  return [...needs, ...more].map((tn) => ({ tn, approvals: of(tn), question: questions.get(tn.thread.id) ?? null, failed: threadStatus(tn) === "error" }));
}

/** Whether it can be settled here: the request a thread waits for arrives a moment after the thread. */
export const canSettle = (need: Need) => need.approvals.length > 0 || !!need.question || need.failed;

/**
 * Those that were there stay in their places, and new ones follow: what asks next must not put its Approve under a
 * pointer that is on its way to another button. One that will still get its buttons stands last.
 */
export function inPlace(needs: Need[], before: string[]): Need[] {
  const place = (need: Need) => {
    if (!canSettle(need)) return before.length + 1;
    const at = before.indexOf(need.tn.thread.id);
    return at < 0 ? before.length : at;
  };
  return [...needs].sort((a, b) => place(a) - place(b));
}

/** The one after `current` among those that need the person, and the first one again after the last. */
export function nextNeed(ids: string[], current: string | null): string | null {
  if (!ids.length) return null;
  return ids[(current === null ? 0 : ids.indexOf(current) + 1) % ids.length];
}

/** Those a message goes to: every active thread the leader opened itself, or the picked ones that are still under it. */
export function broadcastTargets(all: ThreadBranch[], picked: ReadonlySet<string> | null): string[] {
  if (!picked) return all.filter((one) => one.tn.thread.status === "active").map((one) => one.tn.thread.id);
  return all.flatMap(within).map((tn) => tn.thread.id).filter((id) => picked.has(id));
}

const HEADROOM_ORDER: Record<ProviderHeadroom["status"], number> = { available: 0, low: 1, unknown: 2, exhausted: 3 };

/** The plans to pick from first: those with the most left. */
export function byHeadroom(providers: ProviderHeadroom[]): ProviderHeadroom[] {
  return [...providers].sort((a, b) => HEADROOM_ORDER[a.status] - HEADROOM_ORDER[b.status] || (b.remaining_pct ?? -1) - (a.remaining_pct ?? -1));
}

/** How much the chat of a master shows of its threads. */
export type FeedLevel = "quiet" | "compact" | "full";

export interface FlowLine {
  threadId: string;
  title: string;
  /** What happened, in a few words. */
  what: string;
  failed: boolean;
}

const MARK = /^\[@(.*)\]\(nb-thread:\/\/([^)]+)\)$/;

/** What leading.rs puts before what a thread said, in the words of a line. */
const NEWS: [RegExp, string][] = [
  [/^I'm done\./, "done"],
  [/^I could not go on:/, "failed"],
  [/^I ended with a question\./, "asked a question"],
  [/^The person stopped me/, "stopped"],
];

/** The messages that threads wrote to their leader, one line for each. */
export function flowLines(content: string): FlowLine[] {
  return bySender(content).flatMap(({ from, text }) => {
    const [, title, threadId] = MARK.exec(from ?? "") ?? [];
    if (!threadId) return [];
    const news = NEWS.find(([start]) => start.test(text));
    const first = text.split("\n", 1)[0].replace(/[*_`#>]+/g, "").trim();
    return [{ threadId, title, what: news?.[1] ?? (first.length > 90 ? `${first.slice(0, 89)}…` : first), failed: news?.[1] === "failed" }];
  });
}

/** Whether a message is only news from threads, without a word of the person. */
export const isNews = (item: TimelineItem) => item.role === "user" && flowLines(item.content).length > 0 && bySender(item.content).every((part) => part.from !== null);

/** What the chat of a leader has at a level: everything, the person's own conversation, or that with a line for each piece of news. */
export function feedItems(items: TimelineItem[], level: FeedLevel): TimelineItem[] {
  if (level === "full") return items;
  const ours = betweenUs(items);
  if (level === "quiet") return ours;
  const kept = new Set(ours);
  return items.filter((item) => kept.has(item) || isNews(item));
}

/** In-memory mirror of localStorage maps so 200+ thread rows never synchronously JSON.parse on every render. */
const keptCache = new Map<string, Record<string, unknown>>();
const keptListeners = new Set<() => void>();
let listenedWindow: EventTarget | null = null;

function notifyKept() {
  keptListeners.forEach((listener) => listener());
}

function onStorageEvent(event: Event) {
  const key = "key" in event ? (event as StorageEvent).key : null;
  if (key === null) keptCache.clear();
  else keptCache.delete(key);
  notifyKept();
}

function ensureStorageListener() {
  if (typeof window === "undefined" || typeof window.addEventListener !== "function") return;
  if (listenedWindow === window) return;
  listenedWindow = window;
  window.addEventListener("storage", onStorageEvent);
}

const subscribeKept = (listener: () => void) => {
  ensureStorageListener();
  keptListeners.add(listener);
  return () => void keptListeners.delete(listener);
};

/** Kept in this browser, the latest of each. */
export function kept<T>(key: string): Record<string, T> {
  ensureStorageListener();
  const hit = keptCache.get(key);
  if (hit) return hit as Record<string, T>;
  try {
    const found: unknown = JSON.parse(localStorage.getItem(key) ?? "{}");
    const map = found && typeof found === "object" ? (found as Record<string, unknown>) : {};
    keptCache.set(key, map);
    return map as Record<string, T>;
  } catch {
    return {};
  }
}

function keep<T>(key: string, id: string, value: T) {
  const { [id]: _, ...others } = kept<T>(key);
  const next = Object.fromEntries([...Object.entries(others).slice(-199), [id, value]]);
  keptCache.set(key, next);
  try {
    localStorage.setItem(key, JSON.stringify(next));
  } catch {
    // Storage quota full or unavailable in restricted environments.
  }
  notifyKept();
}

const FEED = "nb-code-feed";

export function useFeedLevel(id: string | null): [FeedLevel, (level: FeedLevel) => void] {
  const level = useSyncExternalStore(subscribeKept, () => (id && kept<FeedLevel>(FEED)[id]) || "quiet");
  const show = (next: FeedLevel) => {
    if (!id) return;
    keep(FEED, id, next);
  };
  return [level, show];
}

const FOLDS = "nb-code-unfolded";

/** Whether the person has a thread unfolded, in the list or in the panel. Null before they chose. */
export function useUnfolded(id: string, place: "list" | "panel"): [boolean | null, (open: boolean) => void] {
  const key = `${FOLDS}-${place}`;
  const open = useSyncExternalStore(subscribeKept, () => kept<boolean>(key)[id] ?? null);
  const choose = (next: boolean) => {
    keep(key, id, next);
  };
  return [open, choose];
}

/**
 * What stands under a thread in the list. Folded, only the one that is open. Before the person chose, agents show, and
 * the threads it leads don't.
 */
export function underRow(own: ThreadTreeNode[], lanes: SubagentLane[], chosen: boolean | null, openThread: string | null, openLane: string | null) {
  const unfolded = chosen ?? own.length === 0;
  return {
    unfolded,
    threads: unfolded ? own : own.filter((one) => one.thread.id === openThread),
    lanes: unfolded ? lanes : lanes.filter((lane) => lane.id === openLane),
  };
}
