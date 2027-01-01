// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import type { QuotaWindowSummary, SystemStatusPayload } from "../types";
import { quotaOf } from "../usage/modelQuota";
import { backOf, mainWindow, spentText } from "../usage/PlanSummaryRow";
import type { PlanWindow } from "../usage/usage";

const window = (label: string, left_percent: number, resets_at: string | null = null): PlanWindow => ({ id: label, label, left_percent, resets_at, runs_out_at: null, pace: null });

test("a used-up month goes before an open week", () => {
  const [hours, week, month] = [window("5-hour", 100), window("Weekly", 80), window("Monthly", 0, "2027-01-17T00:00:00Z")];
  expect(mainWindow([hours, week, month])).toBe(month);
  expect(mainWindow([hours, week, window("Monthly", 5)])).toBe(week);
  const spentWeek = window("Weekly", 0, "2026-12-31T00:00:00Z");
  expect(mainWindow([hours, spentWeek, month])).toBe(month);
  const unknown = window("Monthly", 0);
  expect(mainWindow([spentWeek, unknown])).toBe(unknown);
  expect(mainWindow([])).toBeUndefined();
});

test("a plan is back when the last of its used-up limits is", () => {
  const limit = (id: string, resets_at_utc: string | null) => ({ id, label: id, left_percent: 0, duration_minutes: 300, resets_at_utc }) as QuotaWindowSummary;
  const of = (windows: QuotaWindowSummary[], more = {}) => ({ cluster: { pools: [{ pool: "kimi", status: "exhausted", resets_at_utc: "2026-12-28T14:00:00Z", windows, weekly_window: windows[1], ...more }] } }) as unknown as SystemStatusPayload;
  const hours = limit("5h", "2026-12-28T14:00:00Z");
  const known = quotaOf(of([hours, limit("monthly", "2027-01-17T20:00:00Z")]), "kimi")!;
  expect(known.text).toBe("Used up");
  expect(known.resets).toContain("Jan 17");
  // One that doesn't say when leaves it open, whatever the other says.
  expect(quotaOf(of([hours, limit("monthly", null)]), "kimi")).toMatchObject({ text: "Used up", resets: "" });
  // Of several accounts the first one that is back as a whole.
  const account = (windows: QuotaWindowSummary[]) => ({ name: windows[0].resets_at_utc, on: true, left_percent: 0, windows });
  const accounts = [account([hours, limit("weekly", null)]), account([hours, limit("weekly", "2099-12-31T20:00:00Z")])];
  expect(quotaOf(of([hours, hours], { subscriptions: accounts, healthy_accounts: 0 }), "kimi")!.resets).toContain("Dec 31");
});

test("an account is back with the last of its limits, and not with that of a single model", () => {
  const [soon, later] = [window("5-hour", 0, "2026-12-28T14:00:00Z"), window("Weekly", 0, "2026-12-31T00:00:00Z")];
  expect(backOf([soon, later, window("Monthly", 40, "2027-01-17T00:00:00Z")])).toBe(later.resets_at!);
  expect(backOf([soon, window("Weekly", 0)])).toBeUndefined();
  expect(backOf([soon, { ...window("Weekly", 0), model: "Fable" }])).toBe(soon.resets_at!);
  expect(backOf([window("Weekly", 5, "2026-12-31T00:00:00Z")])).toBeUndefined();
});

test("a count that misses replies says so", () => {
  const spent = { amount: 3.07, currency: "USD", limit: null, no_limit: false, when: "this month", held: null, resets_at: null, counted_here: true, partial: true };
  expect(spentText(spent)).toBe("At least $3.07");
  expect(spentText({ ...spent, partial: false })).toBe("$3.07");
});
