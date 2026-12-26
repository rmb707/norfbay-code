import type { Thread, ThreadTreeNode } from "./types";

/** Put off until the agent is done, instead of until a time. */
export const UNTIL_FINISHED = "finished";

const MORNING = 9;

export interface SnoozeChoice {
  label: string;
  until: string;
  /** When that is, next to the label. */
  when: string;
}

const time = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const weekday = new Intl.DateTimeFormat(undefined, { weekday: "short" });
const day = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });

/** Days between two dates on the calendar. */
const daysApart = (from: Date, to: Date) =>
  Math.round((new Date(to).setHours(0, 0, 0, 0) - new Date(from).setHours(0, 0, 0, 0)) / 86_400_000);

/** When a snoozed thread comes back, in as few words as say it: "18:00", "tomorrow, 09:00", "Mon, 09:00", "3 Jan, 09:00". */
export function wakeTime(until: string, now = new Date()): string {
  if (until === UNTIL_FINISHED) return "the agent finishes";
  const at = new Date(until);
  const days = daysApart(now, at);
  if (days <= 0) return time.format(at);
  return `${days === 1 ? "tomorrow" : (days < 7 ? weekday : day).format(at)}, ${time.format(at)}`;
}

function at(now: Date, days: number, hour: number): Date {
  const date = new Date(now);
  date.setDate(date.getDate() + days);
  date.setHours(hour, 0, 0, 0);
  return date;
}

/** Later today is about three hours from now, on the hour. Late in the evening there is no later today. */
export function snoozeChoices(now = new Date()): SnoozeChoice[] {
  const later = at(now, 0, now.getHours() + 3 + (now.getMinutes() ? 1 : 0));
  // On a Sunday, Monday is tomorrow: next week is the one after.
  const monday = ((8 - now.getDay()) % 7 || 7) + (now.getDay() === 0 ? 7 : 0);
  const choice = (label: string, date: Date) => ({ label, until: date.toISOString(), when: wakeTime(date.toISOString(), now).replace("tomorrow, ", "") });
  return [
    ...(daysApart(now, later) === 0 ? [choice("Later today", later)] : []),
    choice("Tomorrow", at(now, 1, MORNING)),
    choice("Next week", at(now, monday, MORNING)),
  ];
}

export const isSnoozed = (thread: Thread) => Boolean(thread.snoozed_until);

/** Its news waits until a time. One that waits for its agent is told of right then. */
export const isPutOff = (thread?: Thread) => !!thread && isSnoozed(thread) && thread.snoozed_until !== UNTIL_FINISHED;

/** The snoozed threads of some, the first to come back first. Those that wait for their agent have no time and go last. */
export function byWakeTime(threads: ThreadTreeNode[]): ThreadTreeNode[] {
  const order = (tn: ThreadTreeNode) => (tn.thread.snoozed_until === UNTIL_FINISHED ? Infinity : Date.parse(tn.thread.snoozed_until!));
  return [...threads].sort((a, b) => order(a) - order(b));
}
