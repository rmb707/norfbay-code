import { Check, ChevronDown, ChevronUp } from "lucide-react";

const STEP =
  "inline-flex h-7 items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--bg)] px-2 font-medium hover:bg-[var(--surface-hover)] touch:h-11";
const KEY = "hidden rounded border border-[var(--border)] px-1 font-mono text-[10px] text-[var(--fg-muted)] sm:inline";

interface Props {
  reviewed: number;
  total: number;
  /** False when only the parts of open files are counted. */
  countsAll: boolean;
  onStep: (by: 1 | -1) => void;
}

/** How far the review of the changes is, and the way from one part to the next. */
export function HunkReviewBar({ reviewed, total, countsAll, onStep }: Props) {
  const done = reviewed === total;
  return (
    <div
      data-hunk-review-bar="true"
      className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 py-1.5 text-[11.5px] text-[var(--fg)]"
    >
      <span
        data-hunk-review-progress="true"
        role="status"
        className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 font-medium tabular-nums ${
          done
            ? "border-[var(--success)]/35 bg-[color-mix(in_srgb,var(--success)_12%,transparent)] text-[var(--success)]"
            : "border-[var(--border)] bg-[var(--bg)] text-[var(--fg-muted)]"
        }`}
      >
        {done && <Check className="h-3 w-3 shrink-0" />}
        Reviewed {reviewed} / {total} {total === 1 ? "part" : "parts"}
        {!countsAll && " of the open files"}
      </span>
      <div className="flex items-center gap-1">
        <button type="button" data-hunk-prev-btn="true" aria-label="Previous part" title="Previous part (k)" onClick={() => onStep(-1)} className={STEP}>
          <ChevronUp className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />
          <kbd className={KEY}>k</kbd>
        </button>
        <button type="button" data-hunk-next-btn="true" title="Next part (j)" onClick={() => onStep(1)} className={STEP}>
          Next part
          <kbd className={KEY}>j</kbd>
          <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />
        </button>
      </div>
    </div>
  );
}
