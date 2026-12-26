import { useCallback, useEffect, useState } from "react";
import { errorText } from "../api";
import { Segmented, SettingsGroup } from "../components/SettingsRows";
import { money, usageApi, usageQuery, type SpendingLimit, type SpendingLimits } from "./usage";
import { FleetPools } from "./FleetPools";
import { LINK, Problem, SECONDARY, useFresh } from "./UsageSection";
import { grouped, PlanSummaryRow, RefreshButton } from "./PlanSummaryRow";
import { asOf, usePlans } from "./usePlans";

const TODAY = usageQuery({ days: 1 }, {});

export function PlansAndLimits({ onOpenProviders, onSetPrices, onNotify }: { onOpenProviders: () => void; onSetPrices: () => void; onNotify: (text: string) => void }) {
  const plans = usePlans();
  const today = useFresh(useCallback((signal: AbortSignal) => usageApi.report(TODAY, signal), []));
  return (
    <div className="space-y-6">
      <section data-setting="What is left" aria-label="What is left" className="space-y-3">
        <div className="flex min-h-7 items-center gap-2 px-1">
          <h2 className="mr-auto text-[13px] font-semibold text-[var(--fg)]">What is left</h2>
          {plans.data && <span data-as-of="true" className="text-[11px] tabular-nums text-[var(--fg-subtle)]">As of {asOf(plans.data)}</span>}
          <RefreshButton busy={plans.refreshing} onClick={() => void plans.refresh()} className={`${SECONDARY} grid place-items-center touch:size-11`} />
        </div>
        {plans.error && <Problem text={plans.error} onRetry={() => void plans.refresh()} />}
        {!plans.data ? (
          !plans.error && <div role="status" aria-label="Loading" className="h-24 animate-pulse rounded-xl bg-[var(--surface-elevated)]/50 motion-reduce:animate-none" />
        ) : plans.data.plans.length ? (
          grouped(plans.data.plans).map(({ title, plans }) => (
            <SettingsGroup key={title} title={title}>
              {plans.map((plan) => <PlanSummaryRow key={plan.id} plan={plan} />)}
            </SettingsGroup>
          ))
        ) : (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--border)] px-3.5 py-4 text-[12px] text-[var(--fg-muted)]">
            <span>No subscription says how much is left. Claude Code, Codex and Antigravity do once you are signed in.</span>
            <button type="button" onClick={onOpenProviders} className={SECONDARY}>Open providers</button>
          </div>
        )}
      </section>
      <FleetPools onNotify={onNotify} />
      {today.error && !today.data ? (
        <Problem text={today.error} onRetry={today.again} />
      ) : (
        today.data && (
          <Limits
            saved={today.data.limits}
            spentToday={today.data.spent_today_usd}
            unpriced={today.data.total.unpriced_tokens > 0}
            onSaved={today.again}
            onSetPrices={onSetPrices}
            onNotify={onNotify}
          />
        )
      )}
    </div>
  );
}

function Limits({ saved, spentToday, unpriced, onSaved, onSetPrices, onNotify }: {
  saved: SpendingLimits;
  spentToday: number;
  unpriced: boolean;
  onSaved: () => void;
  onSetPrices: () => void;
  onNotify: (text: string) => void;
}) {
  const [limits, setLimits] = useState(saved);
  const [error, setError] = useState("");
  // Another window may have changed them.
  const known = JSON.stringify(saved);
  useEffect(() => setLimits(JSON.parse(known)), [known]);
  const save = (next: SpendingLimits) => {
    setLimits(next);
    setError("");
    usageApi.saveLimits(next).then(
      () => {
        onNotify("Limit saved");
        onSaved();
      },
      (e) => {
        setLimits(limits);
        setError(errorText(e));
      },
    );
  };
  return (
    <SettingsGroup
      title="Spending limits"
      hint={
        <>
          For work paid with API keys. Subscriptions and models on your own computers don't count.
          {unpriced && (
            <>
              {" "}Some of today's models have no price, so a limit can't see them.{" "}
              <button type="button" onClick={onSetPrices} className={LINK}>Set prices</button>
            </>
          )}
        </>
      }
    >
      <LimitRow label="Per day" hint={`${money(spentToday)} spent today`} limit={limits.day} onChange={(day) => save({ ...limits, day })} onWrong={setError} />
      <LimitRow label="Per thread" hint="With its agents, since it began" limit={limits.thread} onChange={(thread) => save({ ...limits, thread })} onWrong={setError} />
      {error && <p role="alert" className="px-3.5 py-2 text-[11.5px] text-[var(--danger)]">{error}</p>}
    </SettingsGroup>
  );
}

function LimitRow({ label, hint, limit, onChange, onWrong }: {
  label: string;
  hint: string;
  limit?: SpendingLimit | null;
  onChange: (limit: SpendingLimit | null) => void;
  onWrong: (text: string) => void;
}) {
  const written = !limit ? "" : /\.\d$/.test(String(limit.usd)) ? limit.usd.toFixed(2) : String(limit.usd);
  const [text, setText] = useState(written);
  useEffect(() => setText(written), [written]);
  const commit = () => {
    const amount = text.trim() === "" ? null : Number(text.replace(",", "."));
    if (amount === (limit?.usd ?? null)) return;
    if (amount === null || amount === 0) return onChange(null);
    if (!Number.isFinite(amount) || amount < 0) return onWrong("A limit is an amount above zero, such as 5 or 2.50.");
    onWrong("");
    onChange({ usd: amount, stop: limit?.stop ?? false });
  };
  return (
    <div data-setting={label} className="flex min-h-11 flex-wrap items-center gap-x-4 gap-y-2 px-3.5 py-2">
      <div className="min-w-36 flex-1">
        <div className="text-[12.5px] text-[var(--fg)]">{label}</div>
        <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">{hint}</div>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <label className="flex h-8 touch:h-11 items-center rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] pl-2.5 text-xs text-[var(--fg-subtle)] focus-within:border-[var(--accent)]">
          $
          <input
            inputMode="decimal"
            aria-label={`Limit ${label.toLowerCase()} in dollars`}
            placeholder="No limit"
            value={text}
            onChange={(e) => setText(e.target.value)}
            onBlur={commit}
            onKeyDown={(e) => e.key === "Enter" && commit()}
            className="h-full w-20 bg-transparent px-1.5 tabular-nums text-[var(--fg)] outline-none placeholder:text-[var(--fg-subtle)]"
          />
        </label>
        {limit && (
          <Segmented
            label={`At the limit ${label.toLowerCase()}`}
            value={limit.stop ? "stop" : "warn"}
            onChange={(what) => onChange({ ...limit, stop: what === "stop" })}
            options={[["warn", "Tell me"], ["stop", "Stop agents"]]}
          />
        )}
      </div>
    </div>
  );
}
