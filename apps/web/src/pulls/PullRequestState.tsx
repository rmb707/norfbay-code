import { useEffect, useId, useState } from "react";
import { Eye, GitMerge, Loader2 } from "lucide-react";
import { ActionDialog, Code } from "../components/ActionDialog";
import { Switch } from "../components/Switch";
import type { Thread } from "../types";
import { Failure, PRIMARY, SECONDARY } from "./parts";
import { nextStep, TAKES_CARE_OF, type Step } from "./nextStep";
import { count, METHOD_WORDS, pullRequests, type MergeMethod, type PullRequest, type PullRequestWatch, siteOf } from "./pulls";
import type { Pull } from "./usePull";

const METHOD_KEY = "nb-merge-method";
const DELETE_KEY = "nb-merge-deletes-branch";
/** The daemon stops a watch after this many wakes. */
const MAX_WAKES = 10;

/** Where it stands, what is still missing, and the one thing to do next. */
export function PullRequestState({
  it,
  pull,
  watch,
  linked,
  projectId,
  threadId,
  working,
  onSeeChanges,
  onOpenThread,
}: {
  it: Pull;
  pull: PullRequest;
  watch: PullRequestWatch | null;
  /** It belongs to the open thread. */
  linked: boolean;
  projectId: string;
  threadId: string | null;
  working: boolean;
  onSeeChanges: () => void;
  onOpenThread: (thread: Thread) => void;
}) {
  const [merging, setMerging] = useState<{ head: string; later: boolean } | null>(null);
  const [told, setTold] = useState<"sent" | "queued" | null>(null);
  // What waited for the agent to finish is what it does next.
  useEffect(() => {
    if (!working) setTold((was) => (was === "queued" ? "sent" : null));
  }, [working]);
  const onIt = told === "queued" ? "The agent gets this when it's done with what it does now." : told && working ? "The agent is on it." : null;
  const { say, step, quiet } = nextStep(pull, { linked, seenHead: it.seenHead, watch });
  const { url } = pull;
  const covered = (step && TAKES_CARE_OF[step.kind === "ask" ? step.task : step.kind]) ?? [];
  const missing = linked ? pull.missing.filter(({ what }) => !covered.includes(what)) : [];

  const take = async (step: Step) => {
    setTold(null);
    switch (step.kind) {
      case "ask":
        return void it.run("step", async () => {
          const { queued } = await pullRequests.ask(threadId!, url, step.task);
          setTold(queued ? "queued" : "sent");
        });
      case "work_on":
        return void it.run("step", async () => onOpenThread((await pullRequests.workOn(projectId, url)).thread));
      case "review":
      case "see_commits":
        return onSeeChanges();
      case "ready":
        return void it.act("step", { kind: "draft", draft: false });
      case "update":
        // The person asked for these commits.
        return void it.run("step", async () => {
          const next = await pullRequests.act(url, { kind: "update_branch", head: pull.head });
          it.markSeen(next.head);
          return next;
        });
      case "merge":
      case "merge_later":
        return setMerging({ head: pull.head, later: step.kind === "merge_later" });
      case "stop":
        if (pull.auto_merge || pull.in_queue) return void it.act("step", { kind: "stop_auto_merge" });
        return void it.run("step", async () => void (await pullRequests.watch(threadId!, url, true)));
      case "reopen":
        return void it.act("step", { kind: "close", closed: false });
      case "delete_branch":
        return void it.act("step", { kind: "delete_branch" });
    }
  };

  const busy = it.busy === "step";
  return (
    <section aria-label="What is next" data-pull-state="true" className="rounded-xl border border-[var(--border)] bg-[var(--surface)]">
      <div className="space-y-2.5 p-3">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          <p aria-live="polite" className="min-w-0 flex-1 basis-48 font-medium leading-relaxed">
            {onIt ?? say}
          </p>
          {step && !onIt && (
            <button type="button" data-pull-step={step.kind} disabled={it.busy !== ""} onClick={() => void take(step)} className={quiet ? SECONDARY : PRIMARY}>
              {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : step.kind === "merge" && <GitMerge className="h-3.5 w-3.5" />}
              {step.label}
            </button>
          )}
        </div>
        {missing.length > 0 && (
          <ul data-pull-missing="true" className="space-y-0.5 text-[12px] leading-relaxed text-[var(--fg-muted)]">
            {missing.map(({ text }) => (
              <li key={text} className="flex gap-2 [overflow-wrap:anywhere]">
                <span aria-hidden="true" className="mt-[0.62em] h-1 w-1 shrink-0 rounded-full bg-[var(--fg-subtle)]" />
                {text}
              </li>
            ))}
          </ul>
        )}
        {it.failed && ["step", "watch", "draft", "close"].includes(it.failed.action) && <Failure>{it.failed.problem.text}</Failure>}
        {it.note && (
          <p role="status" data-pull-note-of-review="true" className="break-words rounded-lg bg-[color-mix(in_srgb,var(--warning)_12%,transparent)] px-2.5 py-2 text-[12px]">
            {it.note}
          </p>
        )}
      </div>
      {linked && threadId && pull.stage === "open" && (
        <WatchRow
          watch={watch}
          busy={it.busy === "watch"}
          onChange={(on) => void it.run("watch", async () => void (await pullRequests.watch(threadId, url, on)))}
        />
      )}
      {merging && (
        <MergeDialog
          it={it}
          pull={pull}
          seen={merging.head}
          later={merging.later}
          threadId={threadId}
          onClose={() => setMerging(null)}
        />
      )}
    </section>
  );
}

function WatchRow({ watch, busy, onChange }: { watch: PullRequestWatch | null; busy: boolean; onChange: (on: boolean) => void }) {
  return (
    <div data-pull-watch={watch ? "on" : "off"} className="flex items-center gap-2.5 border-t border-[var(--border)] px-3 py-2.5">
      <Eye aria-hidden="true" className={`h-3.5 w-3.5 shrink-0 ${watch ? "text-[var(--accent)]" : "text-[var(--fg-subtle)]"}`} />
      <div className="min-w-0 flex-1">
        <p className="font-medium">Keep an eye on it</p>
        <p className="text-[11.5px] leading-snug text-[var(--fg-muted)]">
          {watch?.problem
            ? `It can't be checked right now: ${watch.problem}`
            : watch && watch.wakes > 0
              ? `Woke the agent ${watch.wakes === 1 ? "once" : `${watch.wakes} times`}. Stops after ${MAX_WAKES}.`
              : "Wakes the agent when a check fails or a teammate comments."}
        </p>
      </div>
      <Switch label="Keep an eye on it" value={watch !== null} disabled={busy} onChange={onChange} />
    </div>
  );
}

function MergeDialog({
  it,
  pull,
  seen,
  later,
  threadId,
  onClose,
}: {
  it: Pull;
  pull: PullRequest;
  /** The commit that was on screen when this opened. Only that one is merged. */
  seen: string;
  later: boolean;
  threadId: string | null;
  onClose: () => void;
}) {
  const [method, setMethod] = useState<MergeMethod>(() => {
    const last = localStorage.getItem(METHOD_KEY) as MergeMethod;
    return pull.methods.includes(last) ? last : pull.methods[0];
  });
  const canDelete = !later && !pull.queue && pull.branch_exists && !pull.from_fork;
  const [deleteBranch, setDeleteBranch] = useState(canDelete && localStorage.getItem(DELETE_KEY) === "1");
  const name = useId();
  const busy = it.busy === "merge";
  const byHost = pull.auto_merge_allowed;

  const merge = async () => {
    localStorage.setItem(METHOD_KEY, method);
    if (canDelete) localStorage.setItem(DELETE_KEY, deleteBranch ? "1" : "0");
    const done =
      later && !byHost
        ? await it.run("merge", async () => void (await pullRequests.watch(threadId!, pull.url, true, { method, head: seen })))
        : await it.act("merge", { kind: "merge", method, head: seen, when_ready: later });
    if (!done) return;
    onClose();
    // On its own, so that a branch that can't be deleted doesn't look like a merge that failed.
    if (deleteBranch) void it.act("step", { kind: "delete_branch" });
  };

  return (
    <ActionDialog
      title={later ? `Merge #${pull.number} when it's ready?` : `Merge #${pull.number} into ${pull.base}?`}
      icon={<GitMerge className="h-4 w-4 text-[var(--accent)]" />}
      busy={busy}
      onClose={onClose}
      footer={
        <button type="button" data-pull-merge-confirm="true" disabled={busy || !method} onClick={() => void merge()} className={PRIMARY}>
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {later ? "Merge when ready" : pull.queue ? "Add to the line" : METHOD_WORDS[method].label}
        </button>
      }
    >
      <p>
        {later
          ? `${byHost ? siteOf(pull.url) : "NB Code"} merges it as soon as nothing is missing.${byHost ? "" : " NB Code has to be running for that, and stops when new commits come in."}`
          : pull.queue
            ? "This repository tests pull requests in a line, one after the other, before it merges them."
            : `${count(pull.commits, "commit")} up to `}
        {!later && !pull.queue && (
          <>
            <Code>{seen.slice(0, 7)}</Code> {pull.commits === 1 ? "goes" : "go"} into <Code>{pull.base}</Code>.
          </>
        )}
      </p>
      {!pull.queue && pull.methods.length > 1 && (
        <fieldset className="space-y-1">
          <legend className="sr-only">How to merge</legend>
          {pull.methods.map((id) => (
            <label key={id} className="flex cursor-pointer items-start gap-2.5 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-hover)]">
              <input type="radio" name={name} value={id} checked={method === id} onChange={() => setMethod(id)} className="mt-1 accent-[var(--accent)]" />
              <span>
                <span className="block font-medium">{METHOD_WORDS[id].label}</span>
                <span className="block text-[11.5px] text-[var(--fg-muted)]">{METHOD_WORDS[id].hint}</span>
              </span>
            </label>
          ))}
        </fieldset>
      )}
      {canDelete && (
        <label className="flex cursor-pointer items-center gap-2.5 px-2">
          <input type="checkbox" checked={deleteBranch} onChange={(e) => setDeleteBranch(e.target.checked)} className="h-4 w-4 accent-[var(--accent)]" />
          <span>
            Delete the branch <Code>{pull.branch}</Code> on {siteOf(pull.url)} afterwards
          </span>
        </label>
      )}
      {it.failed?.action === "merge" && <Failure>{it.failed.problem.text}</Failure>}
    </ActionDialog>
  );
}
