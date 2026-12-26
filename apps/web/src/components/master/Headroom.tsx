import { byHeadroom } from "../../led";
import type { ProviderHeadroom } from "../../types";
import { resetTime } from "../../usage/format";
import { Tooltip } from "../Tooltip";

const TONE: Record<ProviderHeadroom["status"], string> = {
  available: "var(--success)",
  low: "var(--warning)",
  exhausted: "var(--danger)",
  unknown: "var(--fg-subtle)",
};

const left = (percent: number | null) => (percent === null ? "?" : `${Math.round(percent)}%`);

/** When the limits start over, with each of them. */
function detail(provider: ProviderHeadroom): string {
  const windows = provider.windows.map((one) => `${one.model ? `${one.model} ` : ""}${one.label} ${left(one.remaining_pct)}`);
  const reset = resetTime(provider.reset_at, null);
  return [reset && `Resets ${reset}`, ...windows].filter(Boolean).join(" · ");
}

/** What each plan has left. With `onPick` each is a choice. */
export function Headroom({ providers, chosen, onPick }: { providers: ProviderHeadroom[]; chosen?: string; onPick?: (providerId: string) => void }) {
  if (!providers.length) return null;
  return (
    <ul aria-label="What your plans have left" className="flex flex-wrap gap-1">
      {byHeadroom(providers).map((provider) => {
        const words = (
          <>
            <span aria-hidden="true" className="size-1.5 shrink-0 rounded-full" style={{ background: TONE[provider.status] }} />
            <span className="max-w-28 truncate">{provider.name}</span>
            <span className="tabular-nums text-[var(--fg-muted)]">{provider.status === "exhausted" ? "Used up" : left(provider.remaining_pct)}</span>
          </>
        );
        const look = "inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10.5px] text-[var(--fg)] touch:min-h-11 touch:text-[12.5px]";
        const border = chosen === provider.provider_id ? "border-[var(--accent)] bg-[var(--accent-soft)]" : "border-[var(--border)]";
        return (
          <li key={provider.provider_id} data-headroom={provider.provider_id} data-headroom-status={provider.status}>
            <Tooltip label={`${provider.name}: ${provider.status === "unknown" ? "limit unknown" : `${left(provider.remaining_pct)} left`}`} hint={detail(provider)} side="bottom">
              {onPick ? (
                <button type="button" aria-pressed={chosen === provider.provider_id} onClick={() => onPick(provider.provider_id)} className={`${look} ${border} hover:bg-[var(--surface-hover)]`}>
                  {words}
                </button>
              ) : (
                <span tabIndex={0} className={`${look} ${border}`}>{words}</span>
              )}
            </Tooltip>
          </li>
        );
      })}
    </ul>
  );
}
