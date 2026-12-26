import { memo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  FileDiff,
  FolderSync,
  GitBranch,
  GitMerge,
  GitPullRequest,
  Loader2,
  RefreshCw,
  Trash2,
} from "lucide-react";
import { errorText } from "../api";
import type { Thread } from "../types";
import { openPullRequest } from "../pulls/pulls";
import { ActionDialog, Code } from "./ActionDialog";
import { copyText } from "./CopyButton";
import { PullRequestDialog, type PullRequestForm } from "./PullRequestDialog";
import { Tooltip } from "./Tooltip";
import { LineCounts } from "./LineCounts";
import { BoatPlace } from "./BoatPlace";
import { EnvironmentPlace, environmentName, environmentOf, type Environment } from "./EnvironmentPicker";

export interface ThreadWorktreeStatus {
  exists: boolean;
  worktree_path: string;
  branch: string;
  base_branch: string;
  ahead: number;
  behind: number;
  dirty_files: number;
  lines_added: number;
  lines_deleted: number;
  changed_files: string[];
}

export interface ThreadWorktreeMergeRequest {
  squash: boolean;
  commit_message?: string;
  cleanup: boolean;
}

export interface ThreadWorktreeMergeResult {
  ok: boolean;
  merged_commit?: string | null;
  summary: string;
  conflicts: string[];
  cleaned_up: boolean;
}

const count = (n: number, one: string, many: string) => `${n.toLocaleString()} ${n === 1 ? one : many}`;
/** Says what goes away before it does. Opened from the bar and from the Local switch of the message box. */
export function DiscardWorktreeDialog({
  thread,
  status,
  onDiscard,
  onClose,
}: {
  thread: Thread;
  status: ThreadWorktreeStatus | null;
  onDiscard: () => Promise<void>;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const work = status && [
    status.ahead > 0 && `${count(status.ahead, "commit that isn't", "commits that aren't")} in ${status.base_branch}`,
    status.dirty_files > 0 && `${count(status.dirty_files, "changed file that isn't", "changed files that aren't")} committed`,
  ].filter(Boolean);

  const discard = async () => {
    setBusy(true);
    setError("");
    try {
      await onDiscard();
      onClose();
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };

  return (
    <ActionDialog
      title="Discard this worktree?"
      icon={<Trash2 className="h-4 w-4 text-[var(--danger)]" />}
      busy={busy}
      onClose={onClose}
      footer={
        <button
          type="button"
          data-worktree-discard-confirm="true"
          disabled={busy}
          onClick={() => void discard()}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--danger)] px-3 font-medium text-[var(--danger-fg)] disabled:opacity-50"
        >
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {busy ? "Discarding…" : "Discard worktree"}
        </button>
      }
    >
      <p>
        This deletes the thread's own folder and its branch <Code>{thread.branch}</Code>. The thread then goes on in{" "}
        {thread.runs_on ? "a new copy of the project, in the place where it works now" : "the project folder"}.
      </p>
      {work && work.length > 0 ? (
        <p data-worktree-discard-work="true" className="rounded-lg border border-[var(--warning)]/35 bg-[var(--warning)]/10 px-3 py-2 font-medium">
          It holds {work.join(" and ")}.
        </p>
      ) : (
        <p className="text-[var(--fg-muted)]">
          {status?.exists ? "It has no changes." : status ? "Its folder is already gone." : "Checking what is in it…"}
        </p>
      )}
      <p className="text-[var(--fg-muted)]">
        You can undo this right afterwards. Files that Git ignores, such as <Code>.env</Code>, don't come back.
      </p>
      {error && (
        <p role="alert" className="whitespace-pre-wrap break-words text-[var(--danger)]">
          {error}
        </p>
      )}
    </ActionDialog>
  );
}

function MergeDialog({
  status,
  onMerge,
  onClose,
}: {
  status: ThreadWorktreeStatus;
  onMerge: (request: ThreadWorktreeMergeRequest) => Promise<ThreadWorktreeMergeResult>;
  onClose: () => void;
}) {
  const { branch, base_branch: base } = status;
  const [squash, setSquash] = useState(false);
  const [message, setMessage] = useState("");
  const [cleanup, setCleanup] = useState(true);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<{ summary: string; conflicts: string[] } | null>(null);

  const merge = async () => {
    if (busy) return;
    setBusy(true);
    setProblem(null);
    try {
      const result = await onMerge({ squash, commit_message: message.trim() || undefined, cleanup });
      if (result.ok) onClose();
      else setProblem(result);
    } catch (err) {
      setProblem({ summary: errorText(err), conflicts: [] });
    } finally {
      setBusy(false);
    }
  };

  return (
    <ActionDialog
      title={`Merge into ${base}`}
      icon={<GitMerge className="h-4 w-4 text-[var(--accent)]" />}
      busy={busy}
      onClose={onClose}
      footer={
        <button
          type="submit"
          form="nb-worktree-merge"
          disabled={busy}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] disabled:opacity-50"
        >
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {busy ? "Merging…" : "Merge"}
        </button>
      }
    >
      <form
        id="nb-worktree-merge"
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault();
          void merge();
        }}
      >
        <ul data-worktree-merge-steps="true" className="list-disc space-y-1 pl-4 text-[var(--fg-muted)]">
          {status.dirty_files > 0 && (
            <li>{count(status.dirty_files, "changed file is", "changed files are")} committed first.</li>
          )}
          <li>
            The work on <Code>{branch}</Code> goes into <Code>{base}</Code> in your project folder. Nothing is pushed.
          </li>
          {status.behind > 0 && (
            <li>
              <Code>{base}</Code> has {count(status.behind, "newer commit", "newer commits")}. If they don't fit together, nothing changes and you see which files.
            </li>
          )}
        </ul>
        <label className="block space-y-1">
          <span className="text-[11.5px] font-medium text-[var(--fg-muted)]">Commit message (optional)</span>
          <input
            value={message}
            onChange={(e) => setMessage(e.target.value)}
            disabled={busy}
            placeholder={squash ? `Squash merge ${branch}` : `Merge ${branch} into ${base}`}
            className="w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1.5 text-[12.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none"
          />
        </label>
        <label className="flex cursor-pointer items-center gap-2">
          <input type="checkbox" checked={squash} disabled={busy} onChange={(e) => setSquash(e.target.checked)} className="h-4 w-4 accent-[var(--accent)]" />
          Combine all commits into one
        </label>
        <label className="flex cursor-pointer items-center gap-2">
          <input type="checkbox" checked={cleanup} disabled={busy} onChange={(e) => setCleanup(e.target.checked)} className="h-4 w-4 accent-[var(--accent)]" />
          Remove the worktree and its branch afterwards
        </label>
      </form>
      {problem && (
        <div role="alert" className="rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2">
          <p className="whitespace-pre-wrap break-words">{problem.summary}</p>
          {problem.conflicts.length > 0 && (
            <ul className="mt-1.5 max-h-32 overflow-y-auto">
              {problem.conflicts.map((file) => (
                <li key={file}>
                  <Code>{file}</Code>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </ActionDialog>
  );
}

const BAR =
  "relative z-20 flex shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-1.5 border-b border-[var(--border)] bg-[var(--glass-surface)] px-3.5 py-1.5 text-[11.5px] backdrop-blur-xl";

interface WhereProps {
  thread: Thread;
  /** Whether machines can be rented on Boat. */
  canRent: boolean;
  onMove: (to: string) => Promise<void>;
  onChooseEnvironment: (place: Environment) => Promise<void>;
  onError: (error: string) => void;
}

function Where({ thread, canRent, onMove, onChooseEnvironment, onError }: WhereProps) {
  return (
    <>
      <EnvironmentPlace thread={thread} onChoose={onChooseEnvironment} onError={onError} />
      {!environmentName(environmentOf(thread)) && <BoatPlace thread={thread} canRent={canRent} onMove={onMove} />}
    </>
  );
}

/** For a thread that works somewhere else, after its copy was merged or discarded. */
export function PlaceBar(props: WhereProps) {
  return (
    <div data-place-bar="true" role="region" aria-label="Where this thread works" className={BAR}>
      <span className="text-[var(--fg-muted)]">It gets a new copy of the project with your next message.</span>
      <div className="flex flex-wrap items-center gap-1.5">
        <Where {...props} />
      </div>
    </div>
  );
}

/** Shown above a thread that works in its own copy of the project. Keyed by thread and branch. */
export const ThreadWorktreeBar = memo(function ThreadWorktreeBar({
  thread,
  status,
  loadingStatus,
  pullRequestUrl,
  onRefresh,
  onOpenDiff,
  onMerge,
  onRestore,
  onDiscard,
  canRent,
  onMove,
  onChooseEnvironment,
  onError,
}: {
  status: ThreadWorktreeStatus | null;
  loadingStatus: boolean;
  /** The open pull request of its branch. */
  pullRequestUrl?: string;
  onRefresh: () => void;
  onOpenDiff: () => void;
  onMerge: (request: ThreadWorktreeMergeRequest) => Promise<ThreadWorktreeMergeResult>;
  onRestore: () => Promise<void>;
  onDiscard: () => void;
} & WhereProps) {
  const branch = thread.branch ?? "";
  const base = thread.worktree_base_branch ?? status?.base_branch ?? "";
  const [open, setOpen] = useState<"merge" | "pull request" | null>(null);
  const [pullRequest, setPullRequest] = useState<PullRequestForm>({
    title: thread.title,
    body: "",
    base: base === "HEAD" ? "" : base,
    draft: false,
  });
  const [copied, setCopied] = useState("");
  const copyTimer = useRef(0);
  const [restoring, setRestoring] = useState(false);

  const copyBranch = async () => {
    setCopied((await copyText(branch)) ? "Copied" : "Couldn't copy");
    window.clearTimeout(copyTimer.current);
    copyTimer.current = window.setTimeout(() => setCopied(""), 1500);
  };
  const missing = status !== null && !status.exists;
  const hasWork = Boolean(status?.exists && status.ahead + status.dirty_files > 0);
  const nothingYet = status?.exists ? "There is nothing to merge yet" : undefined;

  return (
    <div data-thread-worktree-bar="true" role="region" aria-label="This thread's worktree" className={BAR}>
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-[var(--fg-muted)]">
        <Tooltip label={copied || "Copy branch name"} hint={`${branch}\n${thread.worktree_path}`} side="bottom">
          <button
            type="button"
            onClick={() => void copyBranch()}
            aria-label={`Copy branch name ${branch}`}
            className="inline-flex h-6 min-w-0 max-w-[min(360px,60vw)] items-center gap-1.5 rounded-full border border-[var(--status-input)]/30 bg-[var(--status-input-soft)] px-2.5 font-mono text-[11px] font-medium text-[var(--status-input)] hover:border-[var(--status-input)]/50"
          >
            {copied === "Copied" ? <Check className="h-3 w-3 shrink-0" /> : <GitBranch className="h-3 w-3 shrink-0" />}
            <span className="truncate">{branch}</span>
          </button>
        </Tooltip>
        <span className="inline-flex min-w-0 items-center gap-1" title={`Made from ${base}`}>
          <ArrowRight className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" aria-label="goes into" />
          <span className="max-w-[140px] truncate font-mono text-[11px]">{base}</span>
        </span>
        {missing ? (
          <span className="inline-flex items-center gap-1 font-medium text-[var(--warning)]">
            <AlertTriangle className="h-3 w-3 shrink-0" />
            The folder of this worktree is gone
          </span>
        ) : status ? (
          <span className="tabular-nums" data-worktree-summary="true">
            {status.lines_added + status.lines_deleted > 0 && (
              <>
                <LineCounts added={status.lines_added} removed={status.lines_deleted} />
                {" · "}
              </>
            )}
            {hasWork || status.behind > 0
              ? [
                  status.ahead > 0 && count(status.ahead, "commit", "commits"),
                  status.dirty_files > 0 && `${count(status.dirty_files, "file", "files")} not committed`,
                  status.behind > 0 && `${status.behind.toLocaleString()} behind`,
                ]
                  .filter(Boolean)
                  .join(" · ")
              : "No changes yet"}
          </span>
        ) : (
          <span className="text-[var(--fg-subtle)]">{loadingStatus ? "Checking…" : "Its state could not be read"}</span>
        )}
      </div>

      <div className="flex min-w-0 flex-wrap items-center gap-0.5">
        <Tooltip label="Check again" side="bottom">
          <button type="button" onClick={onRefresh} disabled={loadingStatus} className="nb-tool-btn">
            <RefreshCw className={`h-3.5 w-3.5 ${loadingStatus ? "animate-spin" : ""}`} />
          </button>
        </Tooltip>
        {missing ? (
          <Tooltip label="Make the folder again" hint="From the branch, with everything that was committed" side="bottom">
            <button
              type="button"
              disabled={restoring}
              onClick={() => {
                setRestoring(true);
                void onRestore().finally(() => setRestoring(false));
              }}
              className="nb-tool-btn"
            >
              {restoring ? <Loader2 className="h-3 w-3 animate-spin" /> : <FolderSync className="h-3 w-3" />}
              Bring back
            </button>
          </Tooltip>
        ) : (
          <>
            <Tooltip label="See what changed" side="bottom">
              <button type="button" onClick={onOpenDiff} className="nb-tool-btn">
                <FileDiff className="h-3.5 w-3.5" />
                Changes
              </button>
            </Tooltip>
            <Tooltip label={`Merge into ${base}`} hint={hasWork ? "You see what happens first" : nothingYet} side="bottom">
              <button type="button" aria-haspopup="dialog" disabled={!hasWork} onClick={() => setOpen("merge")} className="nb-tool-btn">
                <GitMerge className="h-3.5 w-3.5" />
                Merge
              </button>
            </Tooltip>
            <Tooltip
              label={pullRequestUrl ? "See its pull request" : "Open a pull request"}
              hint={pullRequestUrl ? "Checks, comments and merging" : hasWork ? "Pushes this branch to GitHub" : nothingYet}
              side="bottom"
            >
              <button
                type="button"
                aria-haspopup={pullRequestUrl ? undefined : "dialog"}
                aria-label={pullRequestUrl ? "See its pull request" : "Open a pull request"}
                disabled={!hasWork && !pullRequestUrl}
                onClick={() => (pullRequestUrl ? openPullRequest({ threadId: thread.id, url: pullRequestUrl }) : setOpen("pull request"))}
                className="nb-tool-btn"
              >
                <GitPullRequest className="h-3.5 w-3.5" />
                PR
              </button>
            </Tooltip>
            <Where thread={thread} canRent={canRent} onMove={onMove} onChooseEnvironment={onChooseEnvironment} onError={onError} />
          </>
        )}
        <Tooltip label="Discard worktree" hint="Deletes its folder and branch. Asks first." tone="danger" side="bottom">
          <button
            type="button"
            aria-haspopup="dialog"
            aria-label="Discard worktree"
            onClick={onDiscard}
            className="nb-tool-btn hover:text-[var(--danger)]"
          >
            <Trash2 className="h-3.5 w-3.5" />
          </button>
        </Tooltip>
      </div>

      {open === "merge" && status && <MergeDialog status={status} onMerge={onMerge} onClose={() => setOpen(null)} />}
      {open === "pull request" && status && (
        <PullRequestDialog
          projectId={thread.project_id}
          threadId={thread.id}
          branch={branch}
          uncommitted={status.dirty_files}
          form={pullRequest}
          onForm={(change) => setPullRequest((form) => ({ ...form, ...change }))}
          onCreated={onRefresh}
          onClose={() => setOpen(null)}
        />
      )}
    </div>
  );
});
