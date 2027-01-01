import { Gauge, Monitor, SlidersHorizontal, Sparkles } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import type { ProviderBalance, QuotaWindowSummary, SystemStatusPayload, ThreadUsageTotals } from "../types";
import { duration, money, percent, resetTime, tokens } from "./format";
import { ACTION, Headline, Meter, POPOVER, SECTION, TONE, type Tone } from "./Meter";
import { Subscriptions } from "./Subscriptions";
import { behindText, countedText, type Total } from "./total";
import { grouped, PlanLine, planName, RefreshButton } from "./PlanSummaryRow";
import { asOf, usePlans } from "./usePlans";

type Cluster = NonNullable<SystemStatusPayload["cluster"]>;
export type Pool = Cluster["pools"][number];

/** What the chosen model costs from: a subscription, a prepaid balance, or nothing at all. */
export type Source =
  | { kind: "local"; nodes: Cluster["local_nodes"] }
  | { kind: "balance"; balance: ProviderBalance | null }
  | { kind: "quota"; pool: Pool; main: QuotaWindowSummary | null; total: Total | null }
  | { kind: "asking" }
  | { kind: "unknown" };

type Pace = Pick<QuotaWindowSummary, "left_percent" | "pace_state" | "will_deplete_before_reset">;

export function paceOf({ left_percent, pace_state, will_deplete_before_reset }: { [K in keyof Pace]?: Pace[K] | null }): { tone: Tone; word: string } {
  if (pace_state === "exhausted" || (left_percent != null && left_percent <= 0)) return { tone: "bad", word: "Used up" };
  if (pace_state === "critical") return { tone: "bad", word: "Running out" };
  if (will_deplete_before_reset || pace_state === "depleting_early") return { tone: "warn", word: "Going fast" };
  if (left_percent != null && left_percent <= 15) return { tone: "warn", word: "Low" };
  if (left_percent == null) return { tone: "quiet", word: "" };
  return { tone: "good", word: "" };
}

export function Quota({ pool, main, total }: { pool: Pool; main: QuotaWindowSummary | null; total: Total | null }) {
  const of = main ?? pool;
  const { tone, word } = paceOf(of);
  const resets = resetTime(of.resets_at_utc, main?.resets_at_pacific ?? pool.reset_pacific);
  const ends = of.projected_depletion_secs;
  const shared = pool.subscriptions ?? [];
  if (total) {
    const { tone, word } = paceOf({ left_percent: total.now });
    return (
      <>
        <Headline
          value={percent(total.now)}
          says={`left ${total.used_up ? "right now" : "in total"} · ${countedText(total)}`}
          aside={word && <span className="font-medium" style={{ color: TONE[tone] }}>{word}</span>}
        />
        <span className="block py-1">
          <Meter thick parts={[{ width: total.now, color: TONE[tone] }]} />
        </span>
        {total.used_up
          ? (total.back || behindText(total)) && (
              <p className="tabular-nums text-[var(--fg-muted)]">{[total.back && `The first one is back ${resetTime(total.back, null)}.`, behindText(total)].filter(Boolean).join(" ")}</p>
            )
          : total.next_reset && <p className="tabular-nums text-[var(--fg-muted)]">The next one resets {resetTime(total.next_reset, null)}.</p>}
        <Subscriptions all={shared} />
      </>
    );
  }
  return (
    <>
      {of.left_percent != null && (
        <>
          <Headline
            value={percent(of.left_percent)}
            says={/week/i.test(main?.label ?? "") ? "left this week" : "left"}
            aside={word && <span className="font-medium" style={{ color: TONE[tone] }}>{word}</span>}
          />
          <span className="block py-1" title={main?.expected_left_percent == null ? undefined : `At an even pace, ${percent(main.expected_left_percent)} would be left now`}>
            <Meter thick parts={[{ width: of.left_percent, color: TONE[tone] }]} mark={main?.expected_left_percent} />
          </span>
        </>
      )}
      <p className="tabular-nums text-[var(--fg-muted)]">
        {word !== "Used up" && of.will_deplete_before_reset && ends != null && (
          <>
            At this rate it lasts <strong className="font-semibold text-[var(--fg)]">{duration(ends)}</strong>
            {of.shortfall_secs != null && of.shortfall_secs > 1800 && `, ${duration(of.shortfall_secs)} too short`}.{" "}
          </>
        )}
        {resets && `Resets ${resets}.`}
      </p>
      {shared.length > 1 ? (
        <Subscriptions all={shared} />
      ) : (
        <>
          {(pool.windows ?? [])
            .filter((window) => window !== main)
            .map((window) => (
              <Limit key={`${window.id}-${window.model ?? ""}`} name={window.label} value={percent(window.left_percent)} left={window.left_percent} {...paceOf(window)} title={resetTime(window.resets_at_utc, window.resets_at_pacific)} />
            ))}
          {pool.missing?.map((name) => <Limit key={name} name={name} value="—" left={null} tone="quiet" word="Unknown" />)}
        </>
      )}
    </>
  );
}

/** One line: a name, how much is left as a bar, and as a number. */
function Limit({ name, value, left, tone, word, title }: { name: string; value: string; left: number | null; tone: Tone; word: string; title?: string }) {
  return (
    <span className="flex h-5 items-center gap-3 tabular-nums" title={title && `Resets ${title}`}>
      <span className="min-w-0 flex-1 truncate text-start">
        {name}
        {word && <span className="ml-1.5 text-[11px]" style={{ color: TONE[tone] }}>{word}</span>}
      </span>
      <span className="w-24 shrink-0">{left != null && <Meter parts={[{ width: left, color: TONE[tone] }]} />}</span>
      <span className="w-11 shrink-0 text-end text-[var(--fg-muted)]">{value}</span>
    </span>
  );
}

function Facts({ facts }: { facts: Array<[string, string | null]> }) {
  const known = facts.filter((fact): fact is [string, string] => fact[1] !== null);
  if (known.length === 0) return null;
  return (
    <dl className="flex flex-wrap gap-x-5 gap-y-1 tabular-nums">
      {known.map(([label, value]) => (
        <div key={label} className="flex gap-1.5">
          <dt className="text-[var(--fg-muted)]">{label}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

export function UsagePopover({
  title,
  auto,
  current,
  source,
  thread,
  canUse,
  onUse,
  actions,
  onOpenPlans,
  onOpenProviders,
}: {
  title: string;
  /** The model that was picked, when NB Code picks. */
  auto?: string;
  /** The provider, plan or balance that the top part is about. */
  current: string;
  source: Source;
  thread?: ThreadUsageTotals | null;
  canUse: (provider: string) => boolean;
  onUse: (provider: string) => void;
  actions: { local?: () => void; auto?: () => void };
  onOpenPlans: () => void;
  onOpenProviders?: () => void;
}) {
  const plans = usePlans();
  const others = grouped((plans.data?.plans ?? []).filter((plan) => plan.id !== current));
  // It opens upwards, from a message box that is sometimes halfway up the screen: no taller than what is above it.
  const box = useRef<HTMLDivElement>(null);
  const [room, setRoom] = useState<number>();
  useLayoutEffect(() => {
    const fit = () => {
      const at = box.current;
      if (at) setRoom(Math.max(180, at.getBoundingClientRect().bottom / (Number(getComputedStyle(at).getPropertyValue("--nb-zoom")) || 1) - 56));
    };
    fit();
    window.addEventListener("resize", fit);
    return () => window.removeEventListener("resize", fit);
  }, []);
  return (
    <div ref={box} style={room ? { maxHeight: `min(60vh, ${room}px)` } : undefined} id="nb-usage-horizon-popover" role="region" aria-label="Usage" data-usage-popover="true" className={POPOVER}>
      <div className={SECTION}>
        <p className="truncate text-sm font-semibold">
          {title}
          {auto && <span className="font-normal text-[var(--fg-muted)]"> with {auto}, picked for you</span>}
        </p>
        {source.kind === "quota" && <Quota pool={source.pool} main={source.main} total={source.total} />}
        {source.kind === "balance" && source.balance?.available != null && (
          <>
            <Headline value={money(source.balance.available, source.balance.currency)} says="left" />
            <Facts
              facts={(
                [
                  ["Added", source.balance.total_credits],
                  ["Limit", source.balance.total_credits == null ? source.balance.limit : null],
                  ["Today", source.balance.usage_daily],
                  ["This week", source.balance.usage_weekly],
                ] as const
              ).map(([label, value]) => [label, value == null ? null : money(value, source.balance!.currency)])}
            />
          </>
        )}
        {(source.kind === "unknown" || (source.kind === "balance" && source.balance?.available == null)) && (
          <p className="text-[var(--fg-muted)]">This provider doesn't say how much is left.</p>
        )}
        {source.kind === "asking" && <p className="text-[var(--fg-muted)]">Checking how much is left…</p>}
        {source.kind === "local" && (
          <>
            <Headline value="Free" says="runs on your own computers" />
            <ul className="space-y-1.5">
              {source.nodes.map((node) => (
                <li key={node.endpoint} className="flex items-center gap-2">
                  <span aria-hidden="true" className="size-1.5 shrink-0 rounded-full" style={{ background: node.ok ? "var(--success)" : "var(--fg-subtle)" }} />
                  <span className="min-w-0 flex-1 truncate">{node.name.split(" (")[0]}</span>
                  <span className="text-[var(--fg-muted)]">{node.ok ? "Ready" : "Off"}</span>
                </li>
              ))}
            </ul>
          </>
        )}
      </div>

      <div className={SECTION} data-all-plans="true">
        <div className="flex items-center gap-2">
          <p className="mr-auto text-[11px] text-[var(--fg-subtle)]">Your other models and plans</p>
          {plans.data && <span className="shrink-0 whitespace-nowrap text-[10.5px] tabular-nums text-[var(--fg-subtle)]">As of {asOf(plans.data)}</span>}
          <RefreshButton busy={plans.refreshing} onClick={() => void plans.refresh()} className={`${ACTION} -my-1 w-7 justify-center touch:w-11`} />
        </div>
        {plans.error && <p role="alert" className="break-words text-[11px] text-[var(--warning)]">{plans.error}</p>}
        {!plans.data ? (
          !plans.error && <p role="status" className="text-[11px] text-[var(--fg-muted)]">Asking…</p>
        ) : others.length === 0 ? (
          <p className="text-[11px] text-[var(--fg-muted)]">There is nothing else.</p>
        ) : (
          others.map(({ title, plans }) => (
            <div key={title}>
              <p className="text-[10.5px] font-medium text-[var(--fg-muted)]">{title}</p>
              <ul className="-mx-2">
                {plans.map((plan) => (
                  <li key={plan.id}>
                    {canUse(plan.id) ? (
                      <button type="button" title={`Use ${planName(plan)}`} onClick={() => onUse(plan.id)} className="block w-full rounded-lg px-2 py-1 transition-colors hover:bg-[var(--surface-hover)] touch:min-h-11">
                        <PlanLine plan={plan} />
                      </button>
                    ) : (
                      <span className="block px-2 py-1">
                        <PlanLine plan={plan} />
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          ))
        )}
      </div>

      {thread && thread.turns > 0 && (
        <div data-thread-usage="true" className={SECTION}>
          <p className="text-[11px] text-[var(--fg-subtle)]">This thread</p>
          <Facts
            facts={[
              ["Replies", thread.turns.toLocaleString()],
              // Older messages count what was cached apart from the rest.
              ["Read", tokens(Math.max(thread.tokens_in, thread.cached_tokens))],
              ["Written", tokens(thread.tokens_out)],
            ]}
          />
        </div>
      )}

      <div className="sticky bottom-0 flex flex-wrap items-center gap-1 border-t border-[var(--border)]/70 bg-[var(--surface-elevated)] px-2 py-1.5">
          {actions.local && (
            <button type="button" onClick={actions.local} className={ACTION}>
              <Monitor className="size-3.5" />
              Use local
            </button>
          )}
          {actions.auto && (
            <button type="button" title="NB Code picks a model for each message" onClick={actions.auto} className={ACTION}>
              <Sparkles className="size-3.5" />
              Pick for me
            </button>
          )}
          <span className="ml-auto flex items-center gap-1">
            <button type="button" data-open-plans="true" onClick={onOpenPlans} className={ACTION}>
              <Gauge className="size-3.5" />
              Open Plans & limits
            </button>
            {onOpenProviders && (
              <button type="button" onClick={onOpenProviders} className={ACTION}>
                <SlidersHorizontal className="size-3.5" />
                Providers
              </button>
            )}
          </span>
      </div>
    </div>
  );
}
