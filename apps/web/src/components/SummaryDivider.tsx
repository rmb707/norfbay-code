import { ChevronRight, Loader2 } from "lucide-react";
import { useState } from "react";
import { MarkdownView } from "./MarkdownView";

/** Marks where the model stops reading the thread itself and starts from a summary of it. */
export function SummaryDivider({
  text,
  projectHandoff,
  revealed,
}: {
  text: string;
  projectHandoff?: boolean;
  /** A search landed inside the summary. */
  revealed?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const shown = open || !!revealed;
  return (
    <div data-summary-divider="true" className="py-2">
      <div className="flex items-center gap-3">
        <div className="h-px flex-1 bg-[var(--border)]" />
        <button
          type="button"
          aria-expanded={shown}
          onClick={() => setOpen(!shown)}
          className="inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-[11.5px] text-[var(--fg-subtle)] transition touch:min-h-11 hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
        >
          <ChevronRight className={`h-3 w-3 transition-transform duration-150 ${shown ? "rotate-90" : ""}`} />
          {projectHandoff ? "Fresh context · Project handoff" : "Earlier messages summarized"}
        </button>
        <div className="h-px flex-1 bg-[var(--border)]" />
      </div>
      {shown && (
        <div className="nb-reveal mt-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)]/60 px-4 py-3 text-[13px]">
          <MarkdownView content={text} whole={revealed} />
        </div>
      )}
    </div>
  );
}

/** What a thread does while no reply runs, such as summing up its older messages. */
export function BetweenReplies({ what }: { what: string }) {
  return (
    <div data-between-replies="true" role="status" className="flex items-center gap-3 py-2">
      <div className="h-px flex-1 bg-[var(--border)]" />
      <span className="inline-flex items-center gap-1.5 px-2 py-1 text-[11.5px] text-[var(--fg-muted)]">
        <Loader2 className="h-3 w-3 motion-safe:animate-spin text-[var(--accent)]" />
        {what}
      </span>
      <div className="h-px flex-1 bg-[var(--border)]" />
    </div>
  );
}
