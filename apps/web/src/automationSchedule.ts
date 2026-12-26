import type { AutomationSchedule } from "./types";

export const MIN_INTERVAL_MINUTES = 5;
export const MAX_INTERVAL_MINUTES = 31 * 1440;
export const DAY_NAMES = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const UNIT_MINUTES = { minutes: 1, hours: 60, days: 1440 };
export type IntervalUnit = keyof typeof UNIT_MINUTES;
export const INTERVAL_UNITS = Object.keys(UNIT_MINUTES) as IntervalUnit[];

/** The largest unit that divides the interval evenly: 120 minutes reads as 2 hours. */
export function splitInterval(minutes: number): { amount: number; unit: IntervalUnit } {
  const unit = minutes % 1440 === 0 ? "days" : minutes % 60 === 0 ? "hours" : "minutes";
  return { amount: minutes / UNIT_MINUTES[unit], unit };
}

export function intervalMinutes(amount: number, unit: IntervalUnit): number {
  return Math.round(amount * UNIT_MINUTES[unit]);
}

/** Flip one weekday. "Every day" is stored as an empty list, so the last day stays on. */
export function toggleDay(days: number[], day: number): number[] {
  const current = days.length ? days : [0, 1, 2, 3, 4, 5, 6];
  const next = current.includes(day) ? current.filter((d) => d !== day) : [...current, day].sort();
  if (!next.length) return days;
  return next.length === 7 ? [] : next;
}

function clock(time: string): string {
  const [h, m] = time.split(":").map(Number);
  return new Date(2000, 0, 1, h, m).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

/** A moment in the reader's own time zone: "Today, 9:00 AM" or "Mon, Dec 28, 9:00 AM". */
export function formatMoment(iso: string, now = new Date()): string {
  const at = new Date(iso);
  const midnight = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const days = Math.round((midnight(at) - midnight(now)) / 86_400_000);
  const day =
    days === 0 ? "Today"
    : days === 1 ? "Tomorrow"
    : days === -1 ? "Yesterday"
    : at.toLocaleDateString([], { weekday: "short", month: "short", day: "numeric", year: at.getFullYear() === now.getFullYear() ? undefined : "numeric" });
  return `${day}, ${at.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}`;
}

/** Says so when the clock that starts daily automations is not the reader's. */
export function clockNote(utcOffsetMinutes: number, now = new Date()): string {
  const ahead = utcOffsetMinutes + now.getTimezoneOffset();
  if (!ahead) return "";
  const hours = Math.abs(ahead) / 60;
  const by = `${Number(hours.toFixed(2))} hour${hours === 1 ? "" : "s"}`;
  return `Daily times follow the computer NB Code runs on. Its clock is ${by} ${ahead > 0 ? "ahead of" : "behind"} yours.`;
}

export function describeSchedule(schedule: AutomationSchedule, titleOf: (automationId: string) => string | undefined): string {
  const either = (first: boolean, second: boolean, both: string, one: string, other: string) => (first && second ? both : first ? one : other);
  switch (schedule.kind) {
    case "interval": {
      const { amount, unit } = splitInterval(schedule.minutes);
      return amount === 1 ? `Every ${unit.slice(0, -1)}` : `Every ${amount} ${unit}`;
    }
    case "webhook":
      return "When its address is called";
    case "pull_request":
      return either(schedule.opened, schedule.new_commits, "For new and changed pull requests", "For new pull requests", "When a pull request gets commits");
    case "issue":
      return either(schedule.opened, schedule.changed, "For new and changed issues", "For new issues", "For changed issues");
    case "check_failed":
      return either(schedule.pull_requests, schedule.main_branch, "When a check fails", "When a pull request's check fails", "When a check of the main branch fails");
    case "files": {
      const [first, ...more] = schedule.patterns;
      return `When ${first}${more.length ? ` or ${more.length} more` : ""} changes`;
    }
    case "after": {
      const other = titleOf(schedule.automation_id);
      const ends = { ok: "finishes", failed: "fails", any: "ends" }[schedule.result];
      return other ? `When “${other}” ${ends}` : "After an automation that is gone";
    }
  }
  const { days, time } = schedule;
  const weekdays = days.length === 5 && !days.includes(0) && !days.includes(6);
  const which = !days.length ? "Every day" : weekdays ? "Weekdays" : days.map((d) => DAY_NAMES[d]).join(", ");
  return `${which} at ${clock(time)}`;
}
