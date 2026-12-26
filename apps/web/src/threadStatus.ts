import { Check, CheckCircle2, CircleAlert, Clock, HelpCircle, Loader2, ShieldAlert, type LucideIcon } from "lucide-react";
import type { LiveActivityItem, ProjectTreeNode, ThreadTreeNode } from "./types";

export type ThreadStatus = "approval" | "input" | "error" | "done" | "working" | "waiting" | "update" | "idle";

/** Each state's words, colour and icon, the most urgent first. */
export const STATUS: Record<Exclude<ThreadStatus, "idle">, { label: string; many: string; color: string; Icon: LucideIcon }> = {
  approval: { label: "Needs approval", many: "need approval", color: "var(--warning)", Icon: ShieldAlert },
  input: { label: "Needs your input", many: "need your input", color: "var(--status-input)", Icon: HelpCircle },
  error: { label: "Failed", many: "failed", color: "var(--danger)", Icon: CircleAlert },
  done: { label: "Reply ready", many: "with a reply ready", color: "var(--success)", Icon: CheckCircle2 },
  working: { label: "Working…", many: "working", color: "var(--accent)", Icon: Loader2 },
  waiting: { label: "Tries again by itself", many: "waiting to try again", color: "var(--fg-muted)", Icon: Clock },
  // Its reply only says how things stand.
  update: { label: "Nothing needed from you", many: "with an update", color: "var(--fg-muted)", Icon: Check },
};

export const STATUS_ORDER = Object.keys(STATUS) as Exclude<ThreadStatus, "idle">[];

export function threadStatus(tn: ThreadTreeNode): ThreadStatus {
  if (tn.live_status === "approval" || tn.lanes.some((lane) => lane.status === "awaiting_approval")) return "approval";
  if (tn.live_status === "attention") return "input";
  // The server can be newer than this page and name a state it doesn't know.
  return tn.live_status in STATUS ? tn.live_status : "idle";
}

/** Waiting for the person: a question, an approval, an error or an unread reply. A mere update isn't. */
export function needsYou(status: ThreadStatus): boolean {
  return !["idle", "working", "waiting", "update"].includes(status);
}

/** The most urgent state among some threads, and how many are in it. */
export function topStatus(threads: ThreadTreeNode[]): { status: Exclude<ThreadStatus, "idle">; count: number } | null {
  const counts = new Map<ThreadStatus, number>();
  for (const tn of threads) {
    const status = threadStatus(tn);
    counts.set(status, (counts.get(status) ?? 0) + 1);
  }
  const status = STATUS_ORDER.find((s) => counts.has(s));
  return status ? { status, count: counts.get(status)! } : null;
}

/**
 * Whether this thread is at work: a turn of it is under way, or other work of it goes on after its reply. One that waits
 * for an answer in the middle of a turn is, but one that asked something with its last words isn't. The list can't tell
 * the two apart, so the daemon says whose turns are open.
 */
export function isRunning(tn: ThreadTreeNode, openTurns: string[] = []): boolean {
  return tn.live_status === "working" || Boolean(tn.goes_on) || ((tn.live_status === "input" || tn.live_status === "approval") && openTurns.includes(tn.thread.id));
}

/** The one count of running threads. The sidebar, the header and the daemon's own status all say the same. */
export function runningThreads(nodes: ProjectTreeNode[], openTurns?: string[]): ThreadTreeNode[] {
  return nodes.flatMap((node) => node.threads.filter((tn) => isRunning(tn, openTurns)));
}

/** What the header shows: running threads, and apart from them the helpers and the open browsers. Never one sum. */
export function liveActivity(running: ThreadTreeNode[], items: LiveActivityItem[]) {
  const ids = new Set(running.map((tn) => tn.thread.id));
  const waits = (item: LiveActivityItem) => ["approval", "awaiting_approval", "input"].includes(item.status);
  // A finished thread stays in the daemon's list until its reply was read.
  const shown = items.filter((item) => item.kind !== "thread" || ids.has(item.id) || waits(item));
  const count = (kind: LiveActivityItem["kind"]) => items.filter((item) => item.kind === kind).length;
  return { threads: running.length, agents: count("subagent"), browsers: count("browser"), waiting: shown.filter(waits), shown };
}

/** How the header says how many wait for the person. Where only numbers fit, its dot says it unless there is no other number. */
export function waitingWords(waiting: number, besideCounts: boolean, numbersOnly: boolean): string {
  if (waiting === 0 || (numbersOnly && besideCounts)) return "";
  if (numbersOnly) return String(waiting);
  return `${besideCounts ? "· " : ""}${waiting} waiting`;
}

/** Put away by the person, with nothing going on in it. Work or a new reply brings a settled thread back to its project. */
export function isSettled(tn: ThreadTreeNode): boolean {
  return tn.thread.kind !== "master" && tn.thread.status === "completed" && threadStatus(tn) === "idle";
}
