import type { ReactNode } from "react";

export type Tone = "good" | "warn" | "bad" | "quiet";

export const TONE: Record<Tone, string> = {
  good: "var(--success)",
  warn: "var(--warning)",
  bad: "var(--danger)",
  quiet: "var(--fg-subtle)",
};

/** A bar with one or more parts, given in percent of its width. `mark` is a line across it. */
export function Meter({ parts, mark, thick }: { parts: Array<{ width: number; color: string }>; mark?: number | null; thick?: boolean }) {
  return (
    <span aria-hidden="true" className={`relative block w-full ${thick ? "h-2" : "h-1"}`}>
      <span className="flex h-full gap-px overflow-hidden rounded-full bg-[var(--surface-active)]">
        {parts.map(
          ({ width, color }, i) =>
            width > 0 && <span key={i} className="nb-meter-part h-full rounded-[1px]" style={{ width: `${Math.max(width, 1.5)}%`, background: color }} />,
        )}
      </span>
      {mark != null && mark > 1 && mark < 99 && (
        <span className="absolute inset-y-[-3px] w-0.5 -translate-x-1/2 rounded-full bg-[var(--fg)] opacity-70" style={{ left: `${mark}%` }} />
      )}
    </span>
  );
}

/** The large number of a popover with the words that explain it. */
export function Headline({ value, says, aside }: { value: ReactNode; says: ReactNode; aside?: ReactNode }) {
  return (
    <p className="flex items-baseline gap-2">
      <span className="text-[26px] leading-none font-semibold tracking-tight tabular-nums">{value}</span>
      <span className="min-w-0 text-[12.5px] text-[var(--fg-muted)]">{says}</span>
      {aside && <span className="ml-auto shrink-0 text-end text-[11px] tabular-nums text-[var(--fg-subtle)]">{aside}</span>}
    </p>
  );
}

export const POPOVER =
  "nb-horizon-popover nb-glass-popover absolute bottom-[calc(100%+10px)] left-0 right-0 z-40 max-h-[60vh] overflow-y-auto rounded-2xl text-[12px] text-[var(--fg)] sm:left-auto sm:w-[400px]";
export const SECTION = "space-y-2.5 px-4 py-3.5 not-first:border-t not-first:border-[var(--border)]/70";
export const ACTION =
  "inline-flex h-7 items-center gap-1.5 rounded-lg px-2 text-[11.5px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-[0.98] disabled:opacity-60 touch:h-11 touch:px-3";
