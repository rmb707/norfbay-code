// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import type { QuotaWindowSummary, SystemStatusPayload } from "../types";
import { quotaOf } from "../usage/modelQuota";
import { mainWindow } from "../usage/PlanSummaryRow";
import type { PlanWindow } from "../usage/usage";

const window = (label: string, left_percent: number, resets_at: string | null = null): PlanWindow => ({ id: label, label, left_percent, resets_at, runs_out_at: null, pace: null });

test("a used-up month goes before an open week", () => {
  const [hours, week, month] = [window("5-hour", 100), window("Weekly", 80), window("Monthly", 0, "2027-01-17T00:00:00Z")];
  expect(mainWindow([hours, week, month])).toBe(month);
  expect(mainWindow([hours, week, window("Monthly", 5)])).toBe(week);
  const spentWeek = window("Weekly", 0, "2026-12-31T00:00:00Z");
  expect(mainWindow([hours, spentWeek, month])).toBe(month);
  expect(mainWindow([])).toBeUndefined();
});

test("a plan is back when the last of its used-up limits is", () => {
  const limit = (id: string, resets_at_utc: string) => ({ id, label: id, left_percent: 0, duration_minutes: 300, resets_at_utc }) as QuotaWindowSummary;
  const both = [limit("5h", "2026-12-28T14:00:00Z"), limit("monthly", "2027-01-17T20:00:00Z")];
  const sys = { cluster: { pools: [{ pool: "kimi", status: "exhausted", windows: both, weekly_window: both[1] }] } } as unknown as SystemStatusPayload;
  expect(quotaOf(sys, "kimi")).toMatchObject({ text: "Used up" });
  expect(quotaOf(sys, "kimi")!.resets).toContain("Jan 17");
});
