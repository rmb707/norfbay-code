import { jsonFetch } from "../api";

export interface Sum {
  replies: number;
  tokens_in: number;
  cached: number;
  cache_writes: number;
  tokens_out: number;
  worked_ms: number;
  price_usd: number;
  /** The part of the price that went through API keys. */
  paid_usd: number;
  unpriced_tokens: number;
}

export interface Ranked extends Sum {
  id: string;
  /** Null when it was deleted since. */
  title: string | null;
  within: string | null;
}

export interface Bucket extends Sum {
  /** `2026-12-22`, or `2026-12-22 14` when a single day was asked for. */
  at: string;
  provider_id: string;
}

export interface SpendingLimit {
  usd: number;
  stop: boolean;
}

export interface SpendingLimits {
  day?: SpendingLimit | null;
  thread?: SpendingLimit | null;
}

export interface UsageReport {
  from: string;
  to: string;
  total: Sum;
  before: Sum;
  buckets: Bucket[];
  threads: Ranked[];
  projects: Ranked[];
  agents: Ranked[];
  models: Ranked[];
  agent_names: Record<string, string>;
  limits: SpendingLimits;
  spent_today_usd: number;
}

/** One provider, subscription or computer, with what is left of it as far as anyone says. */
export interface Plan {
  id: string;
  name: string | null;
  kind: "plan" | "balance" | "hours" | "local";
  status: "ok" | "stale" | "exhausted" | "signed_out" | "not_reported" | "error";
  /** When the figures were read. */
  observed_at: string | null;
  error: string | null;
  /** Calm note when active without percentages yet (e.g., a fresh window with no use yet). */
  note?: string | null;
  windows: PlanWindow[];
  /** The names of limits it has, but that could not be read. */
  missing?: string[];
  /** Every subscription of a hub, the one with the most left first. */
  subscriptions: PlanAccount[];
  /** How many of them aren't used up. */
  with_some_left: number | null;
  balance: { remaining_usd: number | null; currency: string; low: boolean } | null;
  /**
   * The cost where there is no balance, in the time `when` names, such as "this month". `no_limit` is true when its maker
   * says so, `held` is what the limit is for when it isn't the whole account, `counted_here` is NB Code's own count, and
   * `partial` one that misses replies.
   */
  spent?: { amount: number; currency: string; limit: number | null; no_limit: boolean; when: string; held: string | null; resets_at: string | null; counted_here: boolean; partial: boolean };
  hours: { left: number | null; total: number | null; used_percent: number | null; active_count: number | null; resets_at: string | null } | null;
  local: { online: number; total: number; nodes: Array<{ name: string; ok: boolean; slots: number; context_window: string }> } | null;
}

export interface PlanAccount {
  name: string;
  on: boolean;
  windows: PlanWindow[];
  disabled_reason: string | null;
  resets_at: string | null;
  error: string | null;
  stale?: boolean;
}

export interface PlanWindow {
  id: string;
  label: string;
  /** The models it is for, when it is not for all of them. */
  model?: string | null;
  left_percent: number;
  resets_at: string | null;
  /** When nothing is left at this pace. Null when it lasts until the reset, or nobody can tell. */
  runs_out_at: string | null;
  pace: "today" | "average" | null;
}

export interface Plans {
  plans: Plan[];
  /** Why the accounts behind a server of your own could not be asked. */
  error: string | null;
  observed_at: string;
}

export interface Price {
  in: number;
  out: number;
  read?: number;
  write?: number;
}

export interface PriceTable {
  rows: Array<{ provider_id: string; model: string; price: Price | null; own: boolean; off_peak: boolean }>;
  as_of: string;
  agent_names: Record<string, string>;
}

/** What the page looks at. An empty filter means everything. */
export interface UsageFilter {
  project_id?: string;
  thread_id?: string;
  provider_id?: string;
  model?: string;
}

export type Range = { days: number } | { day: string };

export function usageQuery(range: Range, filter: UsageFilter): string {
  const query = new URLSearchParams("day" in range ? { from: range.day, to: range.day } : { days: String(range.days) });
  for (const [key, value] of Object.entries(filter)) if (value !== undefined) query.set(key, value);
  return query.toString();
}

/** A subscription behind the user's own model router, as the router reports it. */
export interface FleetPoolTarget {
  id: string;
  kind: string;
  model: string;
  name?: string;
  priority: number;
  enabled: boolean;
  slots: number;
  effortLevels?: string[];
  usagePool?: string;
  minRemainingPercent?: number;
  remainingPercent?: number;
  quotaResetAt?: string;
  healthy: boolean;
}

export interface FleetControlPlane {
  ok: boolean;
  /** False on a computer without such a router. */
  configured?: boolean;
  error?: string;
  tiers?: { subscription?: FleetPoolTarget[]; remote?: FleetPoolTarget[]; local?: FleetPoolTarget[] };
}

/** The one change to make to a pool target. Only what changes is sent. */
export type FleetTargetPatch = Partial<Pick<FleetPoolTarget, "enabled" | "priority" | "slots" | "minRemainingPercent" | "usagePool">> & {
  effortLevels?: string[];
};

export const fleetApi = {
  controlPlane: (signal?: AbortSignal) => jsonFetch<FleetControlPlane>("/api/fleet-harness/control-plane", { signal }),
  controlTarget: (id: string, patch: FleetTargetPatch) =>
    jsonFetch<{ ok: boolean; target?: FleetPoolTarget }>("/api/fleet-harness/control/target", {
      method: "POST",
      body: JSON.stringify({ id, ...patch }),
    }),
};

export const usageApi = {
  report: (query: string, signal?: AbortSignal) => jsonFetch<UsageReport>(`/api/usage?${query}`, { signal }),
  /** `refresh` asks every provider again instead of taking what was read a moment ago. */
  plans: (signal?: AbortSignal, refresh?: boolean) => jsonFetch<Plans>(`/api/usage/plans${refresh ? "?refresh=1" : ""}`, { signal }),
  saveLimits: (limits: SpendingLimits) => jsonFetch("/api/usage/limits", { method: "PUT", body: JSON.stringify(limits) }),
  prices: (signal?: AbortSignal) => jsonFetch<PriceTable>("/api/usage/prices", { signal }),
  setPrice: (provider_id: string, model: string, price: Price | null) =>
    jsonFetch<PriceTable>("/api/usage/prices", { method: "PUT", body: JSON.stringify({ provider_id, model, price }) }),
  refreshPrices: () => jsonFetch<PriceTable>("/api/usage/prices/refresh", { method: "POST" }),
};

/** Saves the export as a file. Through `fetch`, so that it works on another computer's NB Code too. */
export const downloadCsv = (query: string) => download(`/api/usage/export?${query}`, "nb-code-usage.csv");

export async function download(address: string, called: string): Promise<string> {
  const answer = await fetch(address);
  if (!answer.ok) throw new Error("The export did not work. Try again.");
  const name = /filename="(.+?)"/.exec(answer.headers.get("content-disposition") ?? "")?.[1] ?? called;
  const url = URL.createObjectURL(await answer.blob());
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  return name;
}

export function money(usd: number): string {
  // Below a cent the first digit that counts says more than "$0.00".
  const digits = usd >= 1000 ? 0 : usd === 0 || usd >= 0.01 ? 2 : usd >= 0.0001 ? 4 : 2;
  if (usd > 0 && usd < 0.0001) return "< $0.0001";
  return usd.toLocaleString(undefined, { style: "currency", currency: "USD", currencyDisplay: "narrowSymbol", minimumFractionDigits: digits, maximumFractionDigits: digits });
}

const compact = new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 });
export const count = (n: number): string => compact.format(n);

export function hours(ms: number): string {
  const minutes = Math.round(ms / 60_000);
  if (minutes < 1) return ms > 0 ? "< 1 min" : "0 min";
  if (minutes < 60) return `${minutes} min`;
  return `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

const dayOf = (at: string) => new Date(`${at.slice(0, 10)}T00:00:00`);

/** `22 Dec`, or `14:00` for an hour. */
export function shortBucket(at: string): string {
  if (at.length > 10) return new Date(`${at.slice(0, 10)}T${at.slice(11)}:00:00`).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  return dayOf(at).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

export const longDay = (at: string): string => dayOf(at).toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric" });

/** Every day of the range, or every hour of a single day, also those on which nothing happened. */
export function bucketsBetween(from: string, to: string): string[] {
  if (from === to) return Array.from({ length: 24 }, (_, hour) => `${from} ${String(hour).padStart(2, "0")}`);
  const days: string[] = [];
  for (const day = dayOf(from), last = dayOf(to); day <= last; day.setDate(day.getDate() + 1)) {
    days.push(`${day.getFullYear()}-${String(day.getMonth() + 1).padStart(2, "0")}-${String(day.getDate()).padStart(2, "0")}`);
  }
  return days;
}

/** Two to four round numbers from zero to a little above `most`. */
export function ticks(most: number): number[] {
  if (most <= 0) return [0, 1];
  const rough = most / 3;
  const size = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 5, 10].map((n) => n * size).find((n) => n >= rough) ?? 10 * size;
  return Array.from({ length: Math.ceil(most / step - 1e-9) + 1 }, (_, i) => i * step);
}
