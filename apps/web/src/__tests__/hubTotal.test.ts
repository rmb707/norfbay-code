// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import type { SystemStatusPayload } from "../types";
import { quotaOf } from "../usage/modelQuota";
import { leftOf } from "../usage/PlanSummaryRow";
import { countedText, totalOf } from "../usage/total";
import type { Plan, PlanAccount } from "../usage/usage";

const inDays = (days: number) => new Date(Date.now() + days * 86_400_000).toISOString();
const limit = (label: string, left_percent: number, days: number, model?: string) => ({ id: label, label, left_percent, resets_at: inDays(days), runs_out_at: null, pace: null, model });
const account = (windows: PlanAccount["windows"], more: Partial<PlanAccount> = {}): PlanAccount => ({ name: "a", on: true, windows, disabled_reason: null, resets_at: null, error: null, ...more });

test("a hub has what all its subscriptions have left together", () => {
  const five = [87, 0, 0, 0, 0].map((left, i) => account([limit("5-hour", 50, 0.1), limit("Weekly", left, 7 - i), limit("Weekly (Fable)", 100, 7 - i, "Fable")]));
  const total = totalOf(five)!;
  expect(total).toMatchObject({ left: 17.4, best: 87, known: 5, silent: 0 });
  expect(total.next_reset).toBe(five[4].windows[1].resets_at);
  expect(countedText(total)).toBe("5 subscriptions");
});

test("one that says nothing is not empty, and one that someone switched off doesn't count", () => {
  const silent = account([], { error: "rate_limited" });
  const off = account([limit("Weekly", 90, 2)], { on: false, disabled_reason: "disabled" });
  const total = totalOf([account([limit("Weekly", 60, 2)]), account([limit("Weekly", 20, 2)]), silent, off])!;
  expect(total).toMatchObject({ left: 40, known: 2, silent: 1 });
  expect(countedText(total)).toBe("2 of 3 subscriptions");
  expect(totalOf([silent, silent])).toBeNull();
});

test("one that the hub paused because it is used up counts as empty", () => {
  const paused = account([], { on: false, disabled_reason: "quota_exhausted" });
  expect(totalOf([account([limit("Weekly", 60, 2)]), paused])).toMatchObject({ left: 30, known: 2 });
});

test("what was left before a reset no longer counts", () => {
  expect(totalOf([account([limit("Weekly", 60, 2)]), account([limit("Weekly", 0, -1)])])).toMatchObject({ left: 60, known: 1, silent: 1 });
});

test("a single subscription has no total", () => {
  expect(totalOf([account([limit("Weekly", 60, 2)])])).toBeNull();
  expect(totalOf([])).toBeNull();
  const plan = { status: "ok", hours: null, windows: [limit("Weekly", 60, 2)], subscriptions: [] } as unknown as Plan;
  expect(leftOf(plan)).toBe(60);
  expect(leftOf({ ...plan, subscriptions: [account([limit("Weekly", 60, 2)]), account([limit("Weekly", 20, 2)])] })).toBe(40);
});

test("a model with a limit of its own has the shorter of the two, in every subscription", () => {
  const two = [account([limit("Weekly", 80, 2), limit("Weekly (Fable)", 20, 2, "Fable")]), account([limit("Weekly", 10, 2), limit("Weekly (Fable)", 50, 2, "Fable")])];
  expect(totalOf(two)!.left).toBe(45);
  expect(totalOf(two, "claude-fable-5")!.left).toBe(15);
});

test("the picker says the total, and a second account never what the first has", () => {
  const week = (left: number) => ({ id: "w", label: "Weekly", left_percent: left, duration_minutes: 10080, resets_at_utc: inDays(2) });
  const shared = [22, 4, 0].map((left) => ({ name: "a", on: true, left_percent: left, windows: [week(left)] }));
  const pools = [
    { pool: "team-hub", status: "healthy", healthy_accounts: 2, left_percent: 22, weekly_window: week(22), windows: [week(22)], subscriptions: shared },
    { pool: "grok", status: "healthy", left_percent: 46, weekly_window: week(46), windows: [week(46)] },
    { pool: "grok-work", status: "not_reported" },
  ];
  const sys = { cluster: { pools } } as unknown as SystemStatusPayload;
  expect(quotaOf(sys, "team-hub")).toMatchObject({ text: "2/3 active · 9%", tone: "warn" });
  expect(quotaOf(sys, "grok")!.text).toBe("46%");
  expect(quotaOf(sys, "grok-work")!.text).toBe("Not reported");
});
