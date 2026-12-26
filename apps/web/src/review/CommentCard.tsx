import { useState, type ReactNode, type RefObject } from "react";
import { MessageSquare, Pencil, Trash2 } from "lucide-react";
import { linesLabel, type CommentActions, type ReviewComment } from "./comments";

const BOX = "mx-2 my-1.5 max-w-2xl whitespace-normal rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] p-2.5 font-sans text-[12px] leading-normal text-[var(--fg)]";

/** Where a remark is written, on code or on a page. */
export function CommentEditor({ label, initial, action, onText, onSave, onCancel }: {
  label: string;
  initial: string;
  action: string;
  onText?: (text: string) => void;
  onSave: (text: string) => void;
  onCancel: () => void;
}) {
  const [text, setText] = useState(initial);
  const save = () => text.trim() && onSave(text.trim());
  return (
    <div data-diff-comment-composer="true" className="mt-1.5">
      <textarea
        data-diff-comment-input="true"
        autoFocus
        rows={2}
        value={text}
        aria-label={label}
        placeholder="What should change here?"
        // Without this the cursor starts before a comment that is opened again.
        onFocus={(e) => e.target.setSelectionRange(e.target.value.length, e.target.value.length)}
        onChange={(e) => {
          setText(e.target.value);
          onText?.(e.target.value);
        }}
        onKeyDown={(e) => {
          if (e.key === "Escape") onCancel();
          else if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) save();
          else return;
          e.preventDefault();
          e.stopPropagation();
        }}
        className="w-full resize-y rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1.5 text-[12px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none"
      />
      <div className="mt-1.5 flex justify-end gap-1.5">
        <button type="button" onClick={onCancel} className="h-7 rounded-md px-2.5 text-[11.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] touch:h-11">
          Cancel
        </button>
        <button
          type="button"
          data-diff-comment-submit="true"
          disabled={!text.trim()}
          onClick={save}
          className="h-7 rounded-md bg-[var(--accent)] px-2.5 text-[11.5px] font-medium text-[var(--accent-fg)] disabled:opacity-40 touch:h-11"
        >
          {action}
        </button>
      </div>
    </div>
  );
}

/** Changes to comments that were begun and not saved yet, for when what they are in is closed. */
const begunEdits = new Map<string, string>();

/** A comment under the lines it is about. It can be changed until the message goes out. */
export function CommentCard({ comment, actions }: { comment: ReviewComment; actions: CommentActions }) {
  const [editing, setEditing] = useState(() => begunEdits.has(comment.id));
  const done = () => {
    begunEdits.delete(comment.id);
    setEditing(false);
  };
  return (
    <div data-diff-inline-comment={comment.id} className={BOX}>
      <div className="flex items-start gap-2">
        <div className="flex min-w-0 flex-1 gap-2 self-center">
          <MessageSquare className="mt-[3px] h-3 w-3 shrink-0 text-[var(--accent)]" />
          <p className="min-w-0 flex-1 whitespace-pre-wrap break-words">{comment.text}</p>
        </div>
        <button type="button" aria-label="Edit comment" title="Edit" onClick={() => setEditing(true)} className="nb-tool-btn">
          <Pencil className="h-3 w-3" />
        </button>
        <button type="button" aria-label="Delete comment" title="Delete" onClick={() => actions.remove(comment.id)} className="nb-tool-btn">
          <Trash2 className="h-3 w-3" />
        </button>
      </div>
      {editing && (
        <CommentEditor
          label="Edit comment"
          initial={begunEdits.get(comment.id) ?? comment.text}
          action="Save"
          onText={(text) => begunEdits.set(comment.id, text)}
          onCancel={done}
          onSave={(text) => {
            actions.edit(comment.id, text);
            done();
          }}
        />
      )}
    </div>
  );
}

/** A comment being written. */
export function NewComment({ from, to, side = "new", typed, onSave, onCancel, children }: {
  from: number;
  to: number;
  side?: ReviewComment["side"];
  /** What was written so far, for when other lines are chosen in between. */
  typed: RefObject<string>;
  onSave: (text: string) => void;
  onCancel: () => void;
  /** Other things to do with these lines. */
  children?: ReactNode;
}) {
  const lines = `${side === "old" ? "removed " : ""}${linesLabel({ from, to })}`;
  const end = (then: () => void) => {
    typed.current = "";
    then();
  };
  return (
    <div className={BOX}>
      <div className="flex min-h-7 flex-wrap items-center gap-x-1">
        <p className="mr-auto text-[11px] tabular-nums text-[var(--fg-muted)]">Comment on {lines}</p>
        {children}
      </div>
      <CommentEditor
        label={`Comment on ${lines}`}
        initial={typed.current}
        action="Add comment"
        onText={(text) => (typed.current = text)}
        onSave={(text) => end(() => onSave(text))}
        onCancel={() => end(onCancel)}
      />
    </div>
  );
}
