import { useEffect, useState } from "react";

/** A recording that runs, as the daemon tells it (`browser_record.rs`). */
export interface RecordingNow {
  seconds: number;
  steps: number;
  /** It reached its longest time. */
  over: boolean;
}

export const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;

/** Says that the page is being recorded, and ends it. */
export function RecordingBar({ now, ending, onStop }: { now: RecordingNow; ending: boolean; onStop: () => void }) {
  const [seconds, setSeconds] = useState(now.seconds);
  const running = !now.over && !ending;
  useEffect(() => {
    setSeconds(now.seconds);
    if (!running) return;
    const from = Date.now() - now.seconds * 1000;
    const timer = window.setInterval(() => setSeconds((Date.now() - from) / 1000), 500);
    return () => window.clearInterval(timer);
  }, [now.seconds, running]);
  return (
    <div data-recording className="flex shrink-0 items-center gap-2 border-b border-[var(--border)] bg-[var(--danger)]/10 px-3 py-1 text-[12px] text-[var(--fg)]">
      <span aria-hidden="true" className={`mx-0.5 h-2 w-2 shrink-0 rounded-full bg-[var(--danger)] ${running ? "motion-safe:animate-pulse" : ""}`} />
      <span className="min-w-0 flex-1 truncate tabular-nums">
        <span role="status">{ending ? "Making the video…" : now.over ? "The recording reached 5 minutes and ended" : "Recording"}</span>
        {running && ` ${clock(seconds)} · ${now.steps === 1 ? "1 step" : `${now.steps} steps`}`}
      </span>
      <button type="button" onClick={onStop} disabled={ending} className="h-7 shrink-0 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-45 touch:h-11">
        {now.over ? "Show it" : "Stop"}
      </button>
    </div>
  );
}
