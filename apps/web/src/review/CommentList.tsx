import { useMemo } from "react";
import { CommentCard } from "./CommentCard";
import { commentActions, linesLabel, setComments, type ReviewComment } from "./comments";

/** Every comment that goes out with a message, to check, change or delete before it is sent. */
export function CommentList({ draft, comments }: { draft: string; comments: ReviewComment[] }) {
  const actions = useMemo(() => commentActions(draft), [draft]);
  return (
    <div data-review-comments="true" role="region" aria-label="Comments that go out with this message" className="nb-reveal relative max-h-[min(320px,38vh)] overflow-y-auto px-2 pt-1.5">
      <ul>
        {comments.map((comment) => (
          <li key={comment.id}>
            <button
              type="button"
              title={`Open ${comment.path}`}
              onClick={() => window.dispatchEvent(new CustomEvent("nb-open-file", { detail: { path: comment.path, lineStart: comment.from, lineEnd: comment.to } }))}
              className="flex max-w-full items-baseline gap-1.5 rounded-md px-2 pt-1 text-[11.5px] hover:text-[var(--accent)] touch:min-h-11 touch:items-center"
            >
              <span className="truncate font-mono">{comment.path}</span>
              <span className="shrink-0 tabular-nums text-[var(--fg-subtle)]">
                {comment.side === "old" && "removed "}
                {linesLabel(comment)}
              </span>
            </button>
            <CommentCard comment={comment} actions={actions} />
          </li>
        ))}
      </ul>
      {comments.length > 1 && (
        <button type="button" data-review-comments-clear="true" onClick={() => setComments(draft, [])} className="nb-tool-btn mb-1 ml-2">
          Delete all
        </button>
      )}
    </div>
  );
}
