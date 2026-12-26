import { ago, asksForChanges, count, waitingThreads, type PullRequest, type PullRequestWatch, siteOf } from "./pulls";

export type Step =
  | { kind: "ask"; task: "checks" | "comments" | "conflicts"; label: string }
  | { kind: "work_on" | "review" | "ready" | "update" | "merge" | "merge_later" | "see_commits" | "stop" | "reopen" | "delete_branch"; label: string };

/** What the step takes care of, so that it isn't listed as missing as well. */
export const TAKES_CARE_OF: Partial<Record<Step["kind"] | "checks" | "comments" | "conflicts", PullRequest["missing"][number]["what"][]>> = {
  checks: ["checks"],
  comments: ["changes", "answers"],
  conflicts: ["conflicts"],
  ready: ["ready"],
  update: ["update"],
};

/** Where a pull request stands in a sentence, and the one thing to do about it. */
export function nextStep(
  pull: PullRequest,
  { linked, seenHead, watch }: { linked: boolean; seenHead: string; watch: PullRequestWatch | null },
): { say: string; step: Step | null; quiet?: boolean } {
  if (pull.stage === "merged") {
    const step: Step | null = pull.branch_exists && pull.can_write && !pull.from_fork ? { kind: "delete_branch", label: "Delete its branch" } : null;
    return { say: `${pull.ended_by ?? "Someone"} merged it ${pull.ended_at ? ago(pull.ended_at) : ""}.`.replace(" .", "."), step, quiet: true };
  }
  if (pull.stage === "closed") {
    return { say: "It was closed without merging.", step: pull.can_edit && pull.branch_exists ? { kind: "reopen", label: "Open it again" } : null, quiet: true };
  }

  const running = pull.checks.filter((check) => check.state === "running").length;
  const failed = pull.checks.filter((check) => check.state === "failed");
  if (!pull.is_mine && pull.reviewers.includes(pull.viewer)) {
    return { say: `${pull.author} asks for your review.`, step: { kind: "review", label: "Review the changes" } };
  }
  if (!linked) {
    return { say: "No thread works on this yet.", step: { kind: "work_on", label: "Work on this" } };
  }
  if (pull.conflicts) {
    return { say: `It has conflicts with ${pull.base}.`, step: { kind: "ask", task: "conflicts", label: "Solve the conflicts" } };
  }
  if (failed.length) {
    const say = failed.length === 1 ? `${failed[0].name} failed.` : `${failed.length} checks failed.`;
    return { say, step: { kind: "ask", task: "checks", label: failed.length === 1 ? "Fix the failed check" : "Fix the failed checks" } };
  }
  const waiting = waitingThreads(pull).length;
  const asking = asksForChanges(pull);
  if (waiting || asking.length) {
    const say = asking.length ? `${asking.join(" and ")} asked for changes.` : `${count(waiting, "comment")} ${waiting === 1 ? "waits" : "wait"} for an answer.`;
    return { say, step: { kind: "ask", task: "comments", label: waiting ? `Address ${count(waiting, "comment")}` : "Make these changes" } };
  }
  if (pull.in_queue || pull.auto_merge || watch?.merge) {
    const who = watch?.merge && !pull.auto_merge ? "NB Code" : siteOf(pull.url);
    const say = pull.in_queue ? "It's in the line of pull requests that are merged next." : `${who} merges it when nothing is missing.`;
    return { say, step: { kind: "stop", label: "Don't merge it" }, quiet: true };
  }
  if (pull.draft) {
    const say = running ? `It's a draft, and ${count(running, "check")} ${running === 1 ? "is" : "are"} running.` : "It's a draft. Nobody has been asked to look at it yet.";
    return { say, step: pull.can_edit ? { kind: "ready", label: "Mark as ready" } : null };
  }
  if (pull.behind) {
    return { say: `${pull.base} has new commits that this one needs first.`, step: { kind: "update", label: "Update the branch" } };
  }
  if (!pull.can_write) return { say: "Someone who may change this repository has to merge it.", step: null };
  if (seenHead !== pull.head) {
    return { say: "New commits came in since you looked.", step: { kind: "see_commits", label: "See the changes" } };
  }
  if (pull.can_merge_now) {
    const say = running ? `It can be merged. ${count(running, "check")} that ${running === 1 ? "isn't" : "aren't"} required still ${running === 1 ? "runs" : "run"}.` : "Nothing is in its way.";
    return { say, step: { kind: "merge", label: "Merge" } };
  }
  const say = running
    ? `${count(running, "check")} ${running === 1 ? "is" : "are"} running.`
    : pull.conflicts === null
      ? `${siteOf(pull.url)} is checking whether it can be merged.`
      : "It can't be merged yet.";
  return { say, step: pull.methods.length ? { kind: "merge_later", label: "Merge when ready" } : null, quiet: true };
}
