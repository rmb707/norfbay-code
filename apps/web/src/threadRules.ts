import { api, errorText, type RuleRun } from "./api";
import type { Toast } from "./components/Notices";

/** What a rule did, in words. */
export function ruleRunText({ rule, threads }: RuleRun): string {
  const what = threads.length === 1 ? `“${threads[0][1]}”` : `${threads.length} threads`;
  return rule === "settled"
    ? `Settled ${what}, which nobody had used for a while`
    : `Removed the unused ${threads.length === 1 ? "folder" : "folders"} of ${what}. The ${threads.length === 1 ? "branch is" : "branches are"} kept`;
}

type Notify = (message: string, opts?: { tone?: Toast["tone"]; actionLabel?: string; onAction?: () => void; durationMs?: number }) => void;

async function undoRuleRun(id: string, notify: Notify) {
  try {
    const { reopened } = await api.undoRuleRun(id);
    notify(reopened === 1 ? "Thread reopened" : `${reopened} threads reopened`);
  } catch (e) {
    notify(`Could not undo it: ${errorText(e)}`, { tone: "danger" });
  }
}

/** Says once what the rules did, also when no window was open at that time. */
export async function tellRuleRuns(notify: Notify) {
  const { runs } = await api.threadRules();
  const untold = runs.filter((run) => !run.told);
  if (!untold.length) return;
  await api.ruleRunsTold();
  for (const run of untold.reverse()) {
    notify(ruleRunText(run), {
      durationMs: 12_000,
      ...(run.rule === "settled" && { actionLabel: "Undo", onAction: () => void undoRuleRun(run.id, notify) }),
    });
  }
}
