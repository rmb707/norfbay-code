import type { QuotaWindowSummary, SystemStatusPayload } from "../types";
import { backAt, money, percent, resetTime } from "./format";
import { behindText, countedText, counts, totalOf } from "./total";

/** What the model picker says beside a provider or one of its models. */
export interface ModelQuota {
  text: string;
  remaining?: number;
  /** "Resets Dec 27, 4:00 PM", or nothing when nobody can tell. */
  resets: string;
  title: string;
  tone: "bad" | "warn" | "quiet";
}

const say = (text: string, tone: ModelQuota["tone"] = "quiet", title = text, resets = "", remaining?: number): ModelQuota => ({ text, resets, title, tone, remaining });

/** Antigravity counts Google's own models and all others apart. */
const familyOf = (model: string) => (/claude|opus|sonnet|haiku|gpt/i.test(model) ? "3p" : "gemini");

/** When none of these windows is used up any more, or nothing when one doesn't say. */
const backOf = (windows: QuotaWindowSummary[]) => backAt(windows.filter((w) => w.left_percent <= 0).map((w) => w.resets_at_utc));

export function quotaOf(sys: SystemStatusPayload | null, providerId: string, model = ""): ModelQuota | null {
  if (!sys) return null;
  const balance = sys.provider_balances?.find((b) => b.provider_id === providerId);
  if (balance) {
    if (balance.available == null) return null;
    const left = money(balance.available, balance.currency);
    const tone = balance.status === "critical" || balance.status === "exhausted" ? "bad" : balance.status === "low" ? "warn" : "quiet";
    return say(left, tone, `${left} left`);
  }

  if (!sys.cluster) return null;
  const { pools } = sys.cluster;
  const pool =
    pools.find((x) => x.pool === providerId) ??
    pools.find((x) => providerId.startsWith(x.pool)) ??
    pools.find((x) => ["claude", "codex"].some((kind) => providerId.startsWith(kind) && x.pool.startsWith(kind)));
  if (!pool) return providerId === "cursor" ? say("Not reported", "quiet", "Cursor doesn't report quota") : null;
  if (pool.status === "not_reported") return say("Not reported", "quiet", "It doesn't report quota");
  if (pool.status === "signed_out") return say("Sign-in expired", "warn");
  if (pool.status === "error") return say("Error", "bad", "What is left could not be read");

  // The limits that hold for this model: not those of other models.
  const family = providerId === "antigravity" ? familyOf(model) : null;
  const windows = (pool.windows ?? []).filter((w) =>
    family ? w.id.startsWith(`${family}-`) : !w.model || model.toLowerCase().includes(w.model.toLowerCase()),
  );
  const week = family ? (windows.find((w) => w.id === `${family}-weekly`) ?? windows[0]) : pool.weekly_window;
  // A model with a week of its own has whichever of the two is shorter.
  const main = windows.filter((w) => w.model && w.duration_minutes >= 1440).reduce((low, w) => (low && low.left_percent <= w.left_percent ? low : w), week ?? undefined);
  const accounts = (pool.subscriptions ?? []).filter(counts);
  const total = totalOf(accounts, model);
  // The pool's own limits are those of one account, which may say less than the others.
  const left = (family ? main?.left_percent : (main?.left_percent ?? pool.left_percent)) ?? total?.left;
  if (left == null) return null;

  const old = pool.status === "stale" ? " These are old figures." : "";
  const tone = left <= 15 || old ? "warn" : "quiet";
  if (accounts.length > 1) {
    // The hub counts those that can go on with most models, which says nothing about one with limits of its own.
    const active = total?.able ?? pool.healthy_accounts ?? accounts.filter((one) => (one.left_percent ?? 0) > 0).length;
    if (active === 0 && total?.silent) {
      const back = resetTime(total.back, null);
      return say(`0% · ${total.known} of ${accounts.length} known`, "bad", `${countedText(total)} can't be used right now, and the rest doesn't say. ${behindText(total)}${old}`.trim(), back && `Back ${back}`, 0);
    }
    if (active === 0) {
      // The first account that is back is enough.
      const [first] = accounts.flatMap((one) => backOf(one.windows.filter((w) => !w.model)) ?? []).sort();
      const back = resetTime(total?.back ?? first, null);
      const behind = total && behindText(total);
      return say(`0/${accounts.length} active`, "bad", `${behind ? `Nothing can be used right now. ${behind}` : "Every subscription is used up."}${old}`, back && `Back ${back}`, 0);
    }
    if (total) {
      const resets = resetTime(total.next_reset, null);
      return say(
        `${active}/${accounts.length} active · ${percent(total.left)}`,
        total.left <= 15 || old ? "warn" : "quiet",
        `${percent(total.left)} left in total. ${active} of ${accounts.length} subscriptions have something left, the most ${percent(total.best)}.${old}`,
        resets && `Next reset ${resets}`,
        total.left,
      );
    }
    const resets = resetTime(main?.resets_at_utc, main?.resets_at_pacific);
    return say(`${active}/${accounts.length} active · ${percent(left)}`, tone, `${active} of ${accounts.length} subscriptions have something left, the most ${percent(left)}.${old}`, resets && `Resets ${resets}`, left);
  }
  const spent = windows.filter((w) => w.left_percent <= 0);
  if (spent.length > 0 || pool.status === "exhausted" && !family) {
    const back = resetTime(spent.length > 0 ? backOf(spent) : pool.resets_at_utc, null);
    return say("Used up", "bad", `Used up.${old}`, back && `Back ${back}`, 0);
  }
  const resets = resetTime(main?.resets_at_utc, main?.resets_at_pacific);
  return say(percent(left), tone, `${percent(left)} of its allowance left.${old}`, resets && `Resets ${resets}`, left);
}
