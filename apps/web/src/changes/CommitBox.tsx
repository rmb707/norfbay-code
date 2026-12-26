import { useState } from "react";
import { GitCommitHorizontal, Loader2, Sparkles } from "lucide-react";
import { errorText } from "../api";
import { Tooltip } from "../components/Tooltip";
import type { ChangeList } from "../types";
import { count, draftCommitMessage } from "./changes";

/** Writes the message and commits: what is staged, or everything when nothing is. */
export function CommitBox({ projectId, threadId, changes, message, busy, onMessage, onCommit, onStageAll, onUnstageAll, onProblem, children }: {
  projectId: string;
  threadId?: string;
  changes: ChangeList;
  message: string;
  /** The name of what is being done, or empty. */
  busy: string;
  onMessage: (message: string) => void;
  onCommit: () => void;
  onStageAll: () => void;
  onUnstageAll: () => void;
  onProblem: (text: string) => void;
  /** The branch it goes to. */
  children: React.ReactNode;
}) {
  const [drafting, setDrafting] = useState(false);
  const { files, staged_count: staged } = changes;
  const conflicts = files.filter((file) => file.conflict).length;
  const unstaged = changes.unstaged_count - conflicts;
  const total = files.length;

  const draft = async () => {
    setDrafting(true);
    try {
      onMessage(await draftCommitMessage(projectId, threadId));
    } catch (err) {
      onProblem(`Could not write a message: ${errorText(err)}`);
    } finally {
      setDrafting(false);
    }
  };

  return (
    <div data-git-actions-bar="true" className="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--surface)] p-2">
      <div className="flex flex-wrap items-end gap-2">
        <div className="relative min-w-0 flex-[1_1_210px]">
          <textarea
            data-git-commit-input="true"
            aria-label="Commit message"
            rows={Math.min(8, message.split("\n").length)}
            value={message}
            disabled={drafting}
            onChange={(e) => onMessage(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing) return;
              e.preventDefault();
              onCommit();
            }}
            placeholder={drafting ? "Writing a message…" : "What did you change?"}
            className="block min-h-8 w-full resize-none rounded-lg border border-[var(--border)] bg-[var(--bg)] py-1.5 pl-2.5 pr-9 text-[12.5px] leading-[18px] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none touch:min-h-11 touch:py-3"
          />
          {!message && (
            <span className="absolute right-0.5 top-0.5">
              <Tooltip label="Write the message for me" side="bottom">
                <button type="button" data-git-draft-message="true" disabled={drafting || busy !== "" || conflicts > 0} onClick={() => void draft()} className="nb-tool-btn">
                  {drafting ? <Loader2 className="h-3.5 w-3.5 motion-safe:animate-spin" /> : <Sparkles className="h-3.5 w-3.5" />}
                </button>
              </Tooltip>
            </span>
          )}
        </div>
        <button
          type="button"
          data-git-commit-btn="true"
          disabled={!message.trim() || busy !== "" || conflicts > 0}
          onClick={onCommit}
          className="ml-auto inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-2.5 font-medium tabular-nums text-[var(--accent-fg)] disabled:opacity-40 touch:h-11"
        >
          {busy === "commit" ? <Loader2 className="h-3.5 w-3.5 motion-safe:animate-spin" /> : <GitCommitHorizontal className="h-3.5 w-3.5" />}
          {busy === "commit" ? "Committing…"
            : staged > 0 ? `Commit ${count(staged, "staged file")}`
            : total === 1 ? "Commit 1 file"
            : `Commit all ${total.toLocaleString()} files`}
        </button>
      </div>
      <div className="flex flex-wrap items-center gap-x-1 gap-y-1 tabular-nums text-[11.5px] text-[var(--fg-muted)]">
        {children}
        <span className="min-w-0 flex-1 truncate pl-1">{staged > 0 && `${staged.toLocaleString()} staged, ${unstaged.toLocaleString()} not staged`}</span>
        {/* Without anything staged Git forgets the merge. */}
        {staged > 0 && !changes.merging && (
          <button type="button" data-git-unstage-all="true" disabled={busy !== ""} onClick={onUnstageAll} className="nb-tool-btn">
            Unstage all
          </button>
        )}
        {unstaged > 0 && (
          <button type="button" data-git-stage-all="true" disabled={busy !== ""} onClick={onStageAll} className="nb-tool-btn">
            Stage all
          </button>
        )}
      </div>
    </div>
  );
}
