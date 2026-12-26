import { Eye, GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import { STATUS_WORDS } from "./pulls";
import type { ThreadPull } from "./useThreadPulls";

const ICONS: Partial<Record<ThreadPull["status"], typeof GitMerge>> = { merged: GitMerge, closed: GitPullRequestClosed, draft: GitPullRequestDraft };

/** The state of the thread's pull request, next to its title. There is none without a pull request. */
export function PullRequestChip({ pull, small, open, onOpen }: { pull: ThreadPull; small: boolean; open: boolean; onOpen: () => void }) {
  const { label, tone } = STATUS_WORDS[pull.status];
  const Icon = ICONS[pull.status] ?? GitPullRequest;
  return (
    <Tooltip label={`#${pull.number} ${pull.title}`} hint={pull.watch ? `${label}. NB Code keeps an eye on it.` : label} side="bottom">
      <button
        type="button"
        data-pull-chip={pull.status}
        aria-pressed={open}
        aria-label={`Pull request #${pull.number}: ${label}${pull.watch ? ", NB Code keeps an eye on it" : ""}`}
        onClick={onOpen}
        className={`inline-flex h-6 shrink-0 items-center gap-1.5 rounded-full text-[11px] font-medium tabular-nums transition hover:bg-[var(--surface-hover)] aria-pressed:bg-[var(--surface-active)] touch:h-11 ${
          small ? "px-1.5" : "border border-[var(--border)] px-2 touch:h-8"
        }`}
      >
        <Icon aria-hidden="true" className="h-3.5 w-3.5 shrink-0" style={{ color: tone }} />
        {!small && (
          <>
            <span className="text-[var(--fg-muted)]">#{pull.number}</span>
            <span className="text-[var(--fg)] nb-h-hide-960">{label}</span>
          </>
        )}
        {pull.watch && <Eye aria-hidden="true" className="h-3 w-3 shrink-0 text-[var(--accent)]" />}
      </button>
    </Tooltip>
  );
}
