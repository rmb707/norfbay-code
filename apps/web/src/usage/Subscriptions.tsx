import type { Subscription } from "../types";

/** What the hub says about one that is switched off. */
type Account = Subscription & { disabled_reason?: string | null; resets_at?: string | null };
import { percent, resetTime } from "./format";
import { Meter, TONE } from "./Meter";

/** The week as a whole, not that of one model. */
const weekOf = ({ windows }: Subscription) =>
  windows.find((window) => !window.model && window.duration_minutes >= 1440) ?? windows.find((window) => !window.model) ?? windows[0];

/** Every subscription of a hub: whose it is, how much of its week is left, and its other limits. */
export function Subscriptions({ all }: { all: Account[] }) {
  return (
    <ul className="space-y-2.5">
      {all.map((one) => {
        const week = weekOf(one);
        const left = one.on && week ? (one.left_percent ?? week.left_percent) : null;
        const usedUp = left != null && left <= 0;
        const resets = resetTime(week?.resets_at_utc, week?.resets_at_pacific);
        // A used-up short limit holds all of it up until then, however much of the week is left.
        const held = one.on && one.windows.some((window) => window !== week && !window.model && window.left_percent <= 0);
        const others = one.windows
          .filter((window) => window !== week)
          .map((window) => {
            const again = window.left_percent <= 0 && resetTime(window.resets_at_utc, window.resets_at_pacific);
            return `${window.model ?? window.label} ${again ? `used up, back ${again}` : percent(window.left_percent)}`;
          });
        const back = resetTime(one.resets_at ?? week?.resets_at_utc, null);
        const about = !one.on
          ? ["Switched off in the hub", one.disabled_reason, back && `back ${back}`].filter(Boolean).join(" · ")
          : left == null
            ? "Doesn't say how much is left"
            : [resets && (usedUp ? `Used up, back ${resets}` : `Resets ${resets}`), ...others].filter(Boolean).join(" · ");
        return (
          <li key={one.name} data-subscription={one.name} className="tabular-nums">
            <div className="flex items-center gap-3">
              <span className={`min-w-0 flex-1 truncate ${one.on ? "" : "text-[var(--fg-muted)]"}`} title={one.name}>{one.name}</span>
              {left != null && (
                <>
                  <span className="w-24 shrink-0">
                    <Meter parts={[{ width: left, color: TONE[usedUp || held ? "bad" : left <= 15 ? "warn" : "good"] }]} />
                  </span>
                  <span className="w-11 shrink-0 text-end text-[var(--fg-muted)]">{percent(left)}</span>
                </>
              )}
            </div>
            <p className="text-[11px] text-[var(--fg-subtle)]">{about}</p>
          </li>
        );
      })}
    </ul>
  );
}
