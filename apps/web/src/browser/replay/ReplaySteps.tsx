import { memo, useEffect, useRef } from "react";
import { clock } from "../RecordingBar";
import type { ReplayStep } from "./useReplay";

/** The steps in words. The one that the timeline is at is marked and kept in view. While the video plays this draws only when the step changes. */
export const ReplaySteps = memo(function ReplaySteps({ steps, step, goToStep }: { steps: ReplayStep[]; step: number; goToStep: (nth: number) => void }) {
  const listRef = useRef<HTMLOListElement>(null);
  useEffect(() => {
    const list = listRef.current!;
    const row = list.children[step];
    if (!row) return;
    // `scrollIntoView` would also move what is around the list.
    const [seen, wanted] = [list.getBoundingClientRect(), row.getBoundingClientRect()];
    if (wanted.top < seen.top) list.scrollTop -= seen.top - wanted.top;
    else if (wanted.bottom > seen.bottom) list.scrollTop += wanted.bottom - seen.bottom;
  }, [step]);
  return (
    <ol ref={listRef} aria-label="Steps" className="min-h-28 flex-1 overflow-y-auto">
      {steps.map(({ at, text }, nth) => (
        <li key={nth}>
          <button
            type="button"
            aria-current={nth === step ? "step" : undefined}
            onClick={() => goToStep(nth)}
            className="flex w-full items-baseline gap-2.5 rounded-lg px-2 py-1 text-left hover:bg-[var(--surface-hover)] aria-[current=step]:bg-[var(--accent-soft)] aria-[current=step]:font-medium touch:min-h-11 touch:items-center"
          >
            <span className="w-8 shrink-0 text-right text-[11px] tabular-nums text-[var(--fg-subtle)]">{clock(at)}</span>
            <span className="min-w-0 [overflow-wrap:anywhere]">{text}</span>
          </button>
        </li>
      ))}
    </ol>
  );
});
