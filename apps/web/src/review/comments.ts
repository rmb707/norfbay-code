import { draftItems, newItemId } from "../composer/draftItems";

/** A remark on some lines of a file, which goes out with the next message. */
export interface ReviewComment {
  id: string;
  /** From the project's folder, as it is written in the message. */
  path: string;
  from: number;
  to: number;
  /** `old` counts lines of the version before the change. */
  side: "new" | "old";
  /** The lines as they were when the remark was made. */
  quote: string;
  text: string;
}

const MOST_QUOTED = 1200;

const items = draftItems<ReviewComment>("nb-review-comments:v1");

export const commentsOf = items.of;
export const setComments = items.set;
export const useComments = items.use;

/** What can be done with the comments of a view. */
export interface CommentActions {
  add: (comment: Omit<ReviewComment, "id">) => void;
  edit: (id: string, text: string) => void;
  remove: (id: string) => void;
}

/** For comments that go out with a message. `draft` names it: a thread's, or the first of a new one. */
export const commentActions = (draft: string): CommentActions => ({
  add: (comment) => items.change(draft, (all) => [...all, { ...comment, quote: comment.quote.slice(0, MOST_QUOTED), id: newItemId() }]),
  edit: (id, text) => items.update(draft, id, { text }),
  remove: (id) => items.remove(draft, id),
});

export const linesLabel = ({ from, to }: { from: number; to: number }) => (from === to ? `line ${from}` : `lines ${from}–${to}`);

/** Where a remark belongs now. Lines above it may have come or gone since it was made. */
export function placeOf(comment: ReviewComment, lines: { length: number; at: (line: number) => string }): { from: number; to: number } {
  const first = comment.quote.split("\n")[0];
  const last = Math.max(1, lines.length);
  const height = comment.to - comment.from;
  if (first.trim()) {
    for (let away = 0; away < 400; away++) {
      for (const line of [comment.from - away, comment.from + away]) {
        if (line >= 1 && line <= last && lines.at(line) === first) return { from: line, to: Math.min(last, line + height) };
      }
    }
  }
  const from = Math.min(comment.from, last);
  return { from, to: Math.min(last, from + height) };
}
