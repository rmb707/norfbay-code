import { jsonFetch } from "../api";
import { type IntervalUnit, intervalMinutes, MAX_INTERVAL_MINUTES, MIN_INTERVAL_MINUTES, splitInterval } from "../automationSchedule";
import type { AutomationDraft, AutomationSchedule, AutonomyPolicy } from "../types";

/** Something to try an automation with, as if it had happened. Each kind reads its own part. */
export interface AutomationExample {
  body?: string;
  event?: string;
  number?: number;
  path?: string;
  failed?: boolean;
}

export interface AutomationPreview {
  starts: boolean;
  /** Why it would start, or why not. Null when only the clock starts it. */
  why: string | null;
  /** Exactly what the agent would get. */
  message: string | null;
  times: string[];
  files: { count: number; some: string[] } | null;
  model: string;
  supervision: AutonomyPolicy;
  on_the_pull_requests_branch: boolean;
}

export interface AutomationAddress {
  path: string;
  port: number;
  secret: string;
  /** What became of the last request since NB Code started. */
  last: { at: string; said: string } | null;
}

const address = (id: string) => `/api/automations/${encodeURIComponent(id)}/address`;

export const automationsApi = {
  preview: (draft: AutomationDraft, example: AutomationExample) =>
    jsonFetch<AutomationPreview>("/api/automations/preview", { method: "POST", body: JSON.stringify({ ...draft, example }) }),
  address: (id: string) => jsonFetch<AutomationAddress>(address(id)),
  renewAddress: (id: string) => jsonFetch<AutomationAddress>(address(id), { method: "POST" }),
};

type Kind = AutomationSchedule["kind"];
type Of<K extends Kind> = Extract<AutomationSchedule, { kind: K }>;

export const STARTS: [group: string, kinds: [Kind, string][]][] = [
  ["By the clock", [["daily", "At a time"], ["interval", "Every so often"]]],
  ["On GitHub", [["pull_request", "For a pull request"], ["issue", "For an issue"], ["check_failed", "When a check fails"]]],
  ["In NB Code", [["files", "When files change"], ["after", "After another automation"]]],
  ["From outside", [["webhook", "When a web request comes in"]]],
];

/** What the form holds. Every kind keeps its values, so switching back and forth loses nothing. */
export interface Starts {
  kind: Kind;
  interval: { amount: string; unit: IntervalUnit };
  daily: Of<"daily">;
  webhook: Of<"webhook">;
  pull_request: Of<"pull_request">;
  issue: Of<"issue">;
  check_failed: Of<"check_failed">;
  files: string;
  after: Of<"after">;
}

export function startsOf(schedule: AutomationSchedule): Starts {
  const { amount, unit } = splitInterval(schedule.kind === "interval" ? schedule.minutes : 60);
  return {
    daily: { kind: "daily", time: "09:00", days: [] },
    webhook: { kind: "webhook", signed: true, only_when: [] },
    pull_request: { kind: "pull_request", opened: true, new_commits: false, everyone: false },
    issue: { kind: "issue", opened: true, changed: false, everyone: false },
    check_failed: { kind: "check_failed", pull_requests: true, main_branch: true, everyone: false },
    after: { kind: "after", automation_id: "", result: "ok" },
    [schedule.kind]: schedule,
    kind: schedule.kind,
    interval: { amount: String(amount), unit },
    files: schedule.kind === "files" ? schedule.patterns.join("\n") : "",
  };
}

/** The schedule to save, or what is still missing. */
export function scheduleOf(starts: Starts): AutomationSchedule | string {
  switch (starts.kind) {
    case "interval": {
      const minutes = intervalMinutes(Number(starts.interval.amount), starts.interval.unit);
      if (!(minutes >= MIN_INTERVAL_MINUTES)) return `The shortest interval is ${MIN_INTERVAL_MINUTES} minutes.`;
      return minutes > MAX_INTERVAL_MINUTES ? "The longest interval is 31 days." : { kind: "interval", minutes };
    }
    case "daily":
      return starts.daily.time ? starts.daily : "Choose a time.";
    case "webhook": {
      const only_when = starts.webhook.only_when.filter((it) => it.field.trim() || it.is.trim());
      return only_when.some((it) => !it.field.trim()) ? "Name the field of each condition." : { ...starts.webhook, only_when };
    }
    case "pull_request":
      return starts.pull_request.opened || starts.pull_request.new_commits ? starts.pull_request : "Choose what has to happen to a pull request.";
    case "issue":
      return starts.issue.opened || starts.issue.changed ? starts.issue : "Choose what has to happen to an issue.";
    case "check_failed":
      return starts.check_failed.pull_requests || starts.check_failed.main_branch ? starts.check_failed : "Choose whose checks count.";
    case "files": {
      const patterns = starts.files.split("\n").map((line) => line.trim()).filter(Boolean);
      return patterns.length ? { kind: "files", patterns } : "Name the files that start it.";
    }
    case "after":
      return starts.after.automation_id ? starts.after : "Choose the automation it waits for.";
  }
}
