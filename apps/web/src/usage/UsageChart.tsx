import { useId, useState } from "react";
import { bucketsBetween, longDay, shortBucket, ticks, type Bucket } from "./usage";

const HEIGHT = 148;
const ROWS = 5;

/**
 * What was used in each day of a range, or in each hour of a day. One amount and so one colour; whose it was
 * shows when a bar is pointed at, or picked with the arrow keys.
 */
export function UsageChart({
  label,
  from,
  to,
  buckets,
  names,
  amount,
  written,
  onPick,
}: {
  label: string;
  from: string;
  to: string;
  buckets: Bucket[];
  names: Record<string, string>;
  amount: (bucket: Bucket) => number;
  written: (amount: number) => string;
  /** A day was chosen. Left out when the chart shows a single one. */
  onPick?: (day: string) => void;
}) {
  const [at, setAt] = useState<number | null>(null);
  const table = useId();
  const slots = bucketsBetween(from, to).map((slot) => {
    const parts = buckets.filter((bucket) => bucket.at === slot).map((bucket) => ({ id: bucket.provider_id, amount: amount(bucket) }));
    parts.sort((a, b) => b.amount - a.amount);
    return { slot, parts, total: parts.reduce((sum, part) => sum + part.amount, 0) };
  });
  const scale = ticks(Math.max(...slots.map(({ total }) => total)));
  const top = scale[scale.length - 1];
  const shown = at === null ? undefined : slots[at];
  const title = (slot: string) => (slot.length > 10 ? `${shortBucket(slot)}` : longDay(slot));
  // As many dates as fit without touching, the last one among them.
  const every = Math.max(1, Math.ceil(slots.length / 6));
  // Under a narrow bar the last date would reach past the chart.
  const endsAtEdge = (i: number) => slots.length > 14 && i === slots.length - 1;

  const move = (e: React.KeyboardEvent) => {
    const last = slots.length - 1;
    const now = at ?? last;
    const next = { ArrowLeft: Math.max(0, now - (at === null ? 0 : 1)), ArrowRight: Math.min(last, now + 1), Home: 0, End: last }[e.key];
    if (next !== undefined) {
      e.preventDefault();
      setAt(next);
    } else if (e.key === "Enter" && shown?.total && onPick) onPick(shown.slot);
  };

  return (
    <figure className="relative m-0 select-none" data-usage-chart="true">
      <div
        role="group"
        tabIndex={0}
        aria-label={`${label}. Arrow keys go through the ${from === to ? "hours" : "days"}.`}
        aria-describedby={table}
        onKeyDown={move}
        onBlur={() => setAt(null)}
        onMouseLeave={() => setAt(null)}
        className="flex rounded-lg focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-[var(--accent)]"
      >
        <div aria-hidden className="relative w-12 shrink-0 text-right text-[10px] tabular-nums text-[var(--fg-subtle)]" style={{ height: HEIGHT }}>
          {scale.map((value) => (
            <span key={value} className="absolute right-2 translate-y-1/2 leading-none whitespace-nowrap" style={{ bottom: (value / top) * HEIGHT }}>
              {written(value).replace(/\.00$/, "")}
            </span>
          ))}
        </div>
        <div className="relative min-w-0 flex-1" style={{ height: HEIGHT }}>
          {scale.map((value) => (
            <div key={value} aria-hidden className="absolute inset-x-0 h-px bg-[var(--border)]" style={{ bottom: (value / top) * HEIGHT }} />
          ))}
          <div aria-hidden className="absolute inset-0 flex">
            {slots.map(({ slot, total }, i) => (
              <div
                key={slot}
                data-day={slot}
                data-amount={total}
                onMouseEnter={() => setAt(i)}
                onClick={() => total > 0 && onPick?.(slot)}
                className={`flex h-full min-w-0 flex-1 items-end justify-center px-px ${total > 0 && onPick ? "cursor-pointer" : ""}`}
              >
                <div
                  className={`w-full max-w-6 rounded-t-[4px] bg-[var(--accent)] transition-opacity duration-150 ${at === null || at === i ? "" : "opacity-45"}`}
                  style={{ height: total > 0 ? Math.max(2, (total / top) * HEIGHT) : 0 }}
                />
              </div>
            ))}
          </div>
          {shown && (
            <div
              role="status"
              className="nb-glass-popover pointer-events-none absolute top-0 z-10 w-max max-w-56 min-w-36 rounded-xl px-3 py-2 text-[11px] shadow-lg"
              style={at! < slots.length / 2 ? { left: `calc(${((at! + 1) / slots.length) * 100}% + 6px)` } : { right: `calc(${(1 - at! / slots.length) * 100}% + 6px)` }}
            >
              <div className="text-[var(--fg-muted)]">{title(shown.slot)}</div>
              <div className="text-[15px] font-semibold text-[var(--fg)]">{written(shown.total)}</div>
              {shown.parts.slice(0, ROWS).map((part) => (
                <div key={part.id} className="mt-0.5 flex justify-between gap-4 text-[var(--fg-muted)]">
                  <span className="truncate">{names[part.id] ?? part.id}</span>
                  <span className="tabular-nums text-[var(--fg)]">{written(part.amount)}</span>
                </div>
              ))}
              {shown.parts.length > ROWS && <div className="mt-0.5 text-[var(--fg-subtle)]">and {shown.parts.length - ROWS} more</div>}
            </div>
          )}
        </div>
      </div>
      <div aria-hidden className="relative mt-1.5 ml-12 h-3 text-[10px] tabular-nums text-[var(--fg-subtle)]">
        {slots.map(({ slot }, i) =>
          (slots.length - 1 - i) % every === 0 ? (
            <span key={slot} className={`absolute whitespace-nowrap ${endsAtEdge(i) ? "right-0" : "-translate-x-1/2"}`} style={endsAtEdge(i) ? undefined : { left: `${((i + 0.5) / slots.length) * 100}%` }}>
              {shortBucket(slot)}
            </span>
          ) : null,
        )}
      </div>
      <table id={table} className="sr-only">
        <caption>{label}</caption>
        <tbody>
          {slots.filter(({ total }) => total > 0).map(({ slot, total }) => (
            <tr key={slot}><th scope="row">{title(slot)}</th><td>{written(total)}</td></tr>
          ))}
        </tbody>
      </table>
    </figure>
  );
}
