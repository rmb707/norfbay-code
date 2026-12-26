import { useCallback, useEffect, useState, type ReactNode } from "react";
import { ArrowUpRight, X } from "lucide-react";
import { errorText } from "../api";
import { plansAndLimitsShown, plansAndLimitsWanted } from "../deepLinks";
import { formatModelLabel, formatProviderName, projectName } from "../modelLabels";
import { Segmented } from "../components/SettingsRows";
import { Tooltip } from "../components/Tooltip";
import { PlansAndLimits } from "./PlansAndLimits";
import { Prices } from "./Prices";
import { UsageChart } from "./UsageChart";
import {
  count, downloadCsv, hours, longDay, money, usageApi, usageQuery,
  type Range, type Ranked, type UsageFilter, type UsageReport,
} from "./usage";

type Tab = "use" | "plans" | "prices";
type Ranking = "threads" | "projects" | "agents" | "models";
type Chip = { key: keyof UsageFilter; id: string; label: string };

/** Which part of the page a setting found in the search is on. */
const PART_OF: Record<string, Tab> = { "What is left": "plans", "Spending limits": "plans", Prices: "prices" };
const RANKINGS: ReadonlyArray<readonly [Ranking, string, keyof UsageFilter]> = [
  ["threads", "Threads", "thread_id"],
  ["projects", "Projects", "project_id"],
  ["agents", "Agents", "provider_id"],
  ["models", "Models", "model"],
];
const SHOWN = 6;
const REFRESH_MS = 30_000;

export const QUIET = "rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40";
/** A button inside a sentence. On a touch screen it is taller than its line, which stays as it is. */
export const LINK = "font-medium text-[var(--accent)] hover:underline touch:-my-3.5";
export const SECONDARY = "rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[11px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)] disabled:opacity-40";

/** Loads something now, and again while the page is looked at. Keeps the last answer while a new one is on its way. */
export function useFresh<T>(load: (signal: AbortSignal) => Promise<T>, every = REFRESH_MS) {
  const [state, setState] = useState<{ load: typeof load; data: T | null; error: string }>({ load, data: null, error: "" });
  const [round, setRound] = useState(0);
  useEffect(() => {
    const gone = new AbortController();
    const get = () =>
      load(gone.signal).then(
        (data) => setState({ load, data, error: "" }),
        (e) => !gone.signal.aborted && setState((old) => ({ load, data: old.data, error: errorText(e) })),
      );
    void get();
    const timer = window.setInterval(() => document.visibilityState === "visible" && void get(), every);
    return () => {
      gone.abort();
      window.clearInterval(timer);
    };
  }, [load, round, every]);
  return { ...state, stale: state.load !== load, again: useCallback(() => setRound((n) => n + 1), []) };
}

export function Problem({ text, onRetry }: { text: string; onRetry: () => void }) {
  return (
    <div role="alert" className="flex items-center justify-between gap-3 rounded-xl border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3.5 py-2.5 text-[11.5px] text-[var(--danger)]">
      <span className="min-w-0 break-words">{text}</span>
      <button type="button" onClick={onRetry} className={SECONDARY}>Try again</button>
    </div>
  );
}

/** What agents used, what is left, and what it may cost. */
export function UsageSection({
  thread,
  find,
  onOpenThread,
  onOpenProviders,
  onNotify,
}: {
  /** Opened from this thread. */
  thread?: { id: string; title: string };
  /** The setting that was picked in the settings search. */
  find: string | null;
  onOpenThread: (id: string) => void;
  onOpenProviders: () => void;
  onNotify: (text: string) => void;
}) {
  const [tab, setTab] = useState<Tab>(() => (plansAndLimitsWanted() ? "plans" : "use"));
  useEffect(plansAndLimitsShown, []);
  useEffect(() => {
    if (find) setTab(PART_OF[find] ?? "use");
  }, [find]);

  return (
    <div className="space-y-5">
      <Segmented label="Show" value={tab} onChange={setTab} options={[["use", "What was used"], ["plans", "Plans and limits"], ["prices", "Prices"]]} />
      {tab === "use" && <WhatWasUsed thread={thread} onOpenThread={onOpenThread} onSetPrices={() => setTab("prices")} onNotify={onNotify} />}
      {tab === "plans" && <PlansAndLimits onOpenProviders={onOpenProviders} onSetPrices={() => setTab("prices")} onNotify={onNotify} />}
      {tab === "prices" && <Prices onNotify={onNotify} />}
    </div>
  );
}

function WhatWasUsed({ thread, onOpenThread, onSetPrices, onNotify }: {
  thread?: { id: string; title: string };
  onOpenThread: (id: string) => void;
  onSetPrices: () => void;
  onNotify: (text: string) => void;
}) {
  const [range, setRange] = useState<Range>({ days: 30 });
  const [chips, setChips] = useState<Chip[]>(thread ? [{ key: "thread_id", id: thread.id, label: thread.title }] : []);
  const [measure, setMeasure] = useState<"price" | "tokens" | null>(null);
  const [ranking, setRanking] = useState<Ranking>("threads");
  const [all, setAll] = useState(false);
  const [saving, setSaving] = useState(false);
  const query = usageQuery(range, Object.fromEntries(chips.map((chip) => [chip.key, chip.id])));
  const load = useCallback((signal: AbortSignal) => usageApi.report(query, signal), [query]);
  const { data, error, stale, again } = useFresh<UsageReport>(load);

  if (!data) return error ? <Problem text={error} onRetry={again} /> : <div role="status" aria-label="Loading" className="h-[420px] animate-pulse rounded-2xl bg-[var(--surface-elevated)]/50 motion-reduce:animate-none" />;

  const { total, before } = data;
  const names = Object.fromEntries(Object.entries(data.agent_names).map(([id, name]) => [id, formatProviderName(id, name)]));
  const agent = (id: string) => names[id] ?? formatProviderName(id);
  // Work that costs nothing, such as a local model's, still has tokens to compare.
  const shown = measure ?? (total.price_usd > 0 ? "price" : "tokens");
  const amount = (sum: Pick<Ranked, "price_usd" | "tokens_in" | "tokens_out">) => (shown === "price" ? sum.price_usd : sum.tokens_in + sum.tokens_out);
  const written = shown === "price" ? money : count;
  const offered = RANKINGS.filter(([, , key]) => !chips.some((chip) => chip.key === key || (chip.key === "thread_id" && key === "project_id")));
  const [current, , currentKey] = offered.find(([id]) => id === ranking) ?? offered[0] ?? RANKINGS[3];
  const rows = [...data[current]].sort((a, b) => amount(b) - amount(a));
  const most = Math.max(...rows.map(amount), 0);
  const nameOf = (row: Ranked): string => {
    if (current === "agents") return agent(row.id);
    if (current === "models") return row.id ? formatModelLabel(row.id) : "Model not named";
    if (!row.id) return "Side work";
    return row.title === null ? `Deleted ${current === "threads" ? "thread" : "project"}` : current === "projects" ? projectName(row.title) : row.title;
  };
  const whose = (row: Ranked) => (current === "models" ? agent(row.within ?? "") : current === "threads" && row.within ? projectName(row.within) : null);
  const narrow = (row: Ranked) => {
    const more: Chip[] = [{ key: currentKey, id: row.id, label: nameOf(row) }];
    if (current === "models" && row.within && !chips.some((chip) => chip.key === "provider_id")) more.unshift({ key: "provider_id", id: row.within, label: agent(row.within) });
    setChips([...chips, ...more]);
    setAll(false);
  };
  const save = async () => {
    setSaving(true);
    try {
      onNotify(`Saved ${await downloadCsv(query)}`);
    } catch (e) {
      onNotify(errorText(e));
    } finally {
      setSaving(false);
    }
  };
  const days = "days" in range ? range.days : 1;

  return (
    <>
      <div className="flex flex-wrap items-center gap-2">
        <Segmented
          label="Period"
          value={"days" in range ? range.days : 0}
          onChange={(days) => setRange({ days })}
          options={[[1, "Today"], [7, "7 days"], [30, "30 days"], [90, "90 days"]]}
        />
        {"day" in range && <Filter label={longDay(range.day)} onRemove={() => setRange({ days: 30 })} />}
        {chips.map((chip) => (
          <Filter key={chip.key} label={chip.label} onRemove={() => setChips(chips.filter((other) => other !== chip))} />
        ))}
        <button type="button" onClick={save} disabled={saving || !total.replies} className={`${QUIET} ml-auto`}>Export as CSV</button>
      </div>
      {error && <Problem text={error} onRetry={again} />}

      {!total.replies ? (
        // The settings search leads here for both, also while there is nothing to show.
        <div data-setting="What uses the most" className="rounded-2xl">
          <p role="status" data-setting="Usage by day" className="rounded-2xl border border-dashed border-[var(--border-strong)] px-6 py-14 text-center text-[12px] text-[var(--fg-muted)]">
            {chips.length || before.replies ? "Nothing was used in this time." : "Nothing used yet. When an agent answers, you see here what it took."}
          </p>
        </div>
      ) : (
        <div className={`space-y-6 transition-opacity duration-150 ${stale ? "opacity-60" : ""}`} aria-busy={stale}>
          <div className="grid grid-cols-3 gap-x-6 gap-y-3 max-sm:grid-cols-2">
            <Figure label="Price" value={unknown(total) ? "Unknown" : money(total.price_usd)} note={unknown(total) ? "No price is set" : paidNote(total.price_usd, total.paid_usd)} />
            <Figure label="Tokens" value={count(total.tokens_in + total.tokens_out)} note={`${count(total.tokens_out)} written, ${Math.round((total.cached / Math.max(1, total.tokens_in)) * 100)}% read from cache`} />
            <Figure label="Working time" value={hours(total.worked_ms)} note={`${total.replies.toLocaleString()} ${total.replies === 1 ? "reply" : "replies"}`} />
          </div>
          {total.unpriced_tokens > 0 && (
            <p className="text-[11.5px] text-[var(--fg-muted)]">
              {count(total.unpriced_tokens)} tokens are missing in the price, because their model has none.{" "}
              <button type="button" onClick={onSetPrices} className={LINK}>Set prices</button>
            </p>
          )}

          <section data-setting="Usage by day" aria-label="Usage by day">
            <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-[13px] font-semibold text-[var(--fg)]">
                {days === 1 ? "By hour" : "By day"}
                <span className="ml-2 text-[11px] font-normal text-[var(--fg-subtle)]">{compared(amount(total), amount(before), days)}</span>
              </h2>
              <Segmented label="Measure" value={shown} onChange={setMeasure} options={[["price", "Price"], ["tokens", "Tokens"]]} />
            </div>
            <UsageChart
              label={shown === "price" ? "Price" : "Tokens"}
              from={data.from}
              to={data.to}
              buckets={data.buckets}
              names={names}
              amount={amount}
              written={written}
              onPick={days > 1 ? (day) => setRange({ day }) : undefined}
            />
          </section>

          <section data-setting="What uses the most" aria-label="What uses the most">
            <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-[13px] font-semibold text-[var(--fg)]">What uses the most</h2>
              {offered.length > 1 && (
                <Segmented label="Rank" value={current} onChange={(next) => { setRanking(next); setAll(false); }} options={offered.map(([id, label]) => [id, label] as const)} />
              )}
            </div>
            <ol className="space-y-0.5" data-usage-ranking={current}>
              {rows.slice(0, all ? undefined : SHOWN).map((row) => (
                <li key={`${row.within}/${row.id}`} className="group relative flex items-center rounded-lg hover:bg-[var(--surface-hover)]">
                  <div aria-hidden className="absolute inset-y-0.5 left-0 rounded-md bg-[var(--accent-soft)]" style={{ width: `${most ? (amount(row) / most) * 100 : 0}%` }} />
                  <button type="button" onClick={() => narrow(row)} title="Show only this" className="relative flex min-w-0 flex-1 items-baseline gap-2 rounded-lg px-2.5 py-2 touch:py-3.5 text-left text-[12px] text-[var(--fg)]">
                    <span className="truncate">{nameOf(row)}</span>
                    {whose(row) && <span className="min-w-0 shrink-[2] truncate text-[11px] text-[var(--fg-muted)]">{whose(row)}</span>}
                    <span className="ml-auto shrink-0 pl-3 tabular-nums">{shown === "price" && unknown(row) ? "No price" : written(amount(row))}</span>
                  </button>
                  {current === "threads" && row.id && row.title !== null && (
                    <Tooltip label="Open thread">
                      <button type="button" aria-label={`Open ${nameOf(row)}`} onClick={() => onOpenThread(row.id)}
                        className="relative mr-1 rounded-md p-1.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-active)] hover:text-[var(--fg)] touch:p-3">
                        <ArrowUpRight size={13} aria-hidden />
                      </button>
                    </Tooltip>
                  )}
                </li>
              ))}
            </ol>
            {rows.length > SHOWN && (
              <button type="button" onClick={() => setAll(!all)} className={`${QUIET} mt-1`}>{all ? "Show fewer" : `Show all ${rows.length}`}</button>
            )}
          </section>
          <p className="text-[11px] leading-relaxed text-[var(--fg-subtle)]">
            Counts what agents did in NB Code. The price of work on a subscription is what it would have cost with an API key.
          </p>
        </div>
      )}
    </>
  );
}

/** Nothing of it has a price. That is not the same as costing nothing. */
const unknown = (sum: Pick<Ranked, "price_usd" | "unpriced_tokens">) => !sum.price_usd && sum.unpriced_tokens > 0;

function paidNote(price: number, paid: number): ReactNode {
  if (!price) return "Models on your own computers cost nothing";
  if (!paid) return "On your subscriptions";
  return paid >= price - 1e-9 ? "Paid with API keys" : `${money(paid)} of it paid with API keys`;
}

function compared(now: number, before: number, days: number): string {
  if (!before) return "";
  const change = Math.round((now / before - 1) * 100);
  const than = days === 1 ? "the day before" : `the ${days} days before`;
  if (Math.abs(change) < 1) return `As much as ${than}`;
  // "4,300% more" is hard to picture.
  if (now > before * 3) return `${Math.round(now / before)} times as much as ${than}`;
  return `${Math.abs(change)}% ${change > 0 ? "more" : "less"} than ${than}`;
}

function Figure({ label, value, note }: { label: string; value: string; note: ReactNode }) {
  return (
    <div className="min-w-0">
      <div className="text-[11px] text-[var(--fg-muted)]">{label}</div>
      <div className="mt-0.5 text-[22px] leading-tight font-semibold tracking-[-0.01em] text-[var(--fg)]">{value}</div>
      <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">{note}</div>
    </div>
  );
}

function Filter({ label, onRemove }: { label: string; onRemove: () => void }) {
  return (
    <span className="inline-flex max-w-56 items-center gap-1 rounded-full bg-[var(--accent-soft)] py-1 pr-1 pl-2.5 text-[11px] font-medium text-[var(--fg)]">
      <span className="truncate">{label}</span>
      <button type="button" aria-label={`Show more than ${label}`} title="Remove" onClick={onRemove} className="rounded-full p-0.5 text-[var(--fg-muted)] hover:bg-[var(--surface-active)] hover:text-[var(--fg)] touch:p-2">
        <X size={11} aria-hidden />
      </button>
    </span>
  );
}
