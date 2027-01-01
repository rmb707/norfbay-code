// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { asShown } from "../components/master/Headroom";
import { UsageHorizonBar } from "../components/UsageHorizonBar";
import { byHeadroom } from "../led";
import { headroomFromPlans } from "../masterApi";
import type { ProviderHeadroom, ProviderInstanceConfig, SystemStatusPayload } from "../types";
import { resetTime } from "../usage/format";
import { quotaOf } from "../usage/modelQuota";
import { leftOf } from "../usage/PlanSummaryRow";
import { Subscriptions } from "../usage/Subscriptions";
import { behindText, countedText, totalOf } from "../usage/total";
import { Quota, type Pool } from "../usage/UsagePopover";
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

test("one that is paused counts for the next reset, and no longer once it is back", () => {
  const paused = (days: number) => account([], { on: false, disabled_reason: "quota_exhausted", resets_at: inDays(days) });
  const other = account([limit("Weekly", 60, 2)]);
  const soon = paused(1);
  expect(totalOf([other, soon])!.next_reset).toBe(soon.resets_at);
  expect(totalOf([other, paused(-1)])).toMatchObject({ left: 60, known: 1, silent: 1 });
});

test("on Antigravity each family of models has its own limits", () => {
  const google = (gemini: number, others: number) => account([
    { ...limit("Weekly (Gemini)", gemini, 2), id: "gemini-weekly" }, { ...limit("5-hour (Gemini)", 5, 0.1), id: "gemini-5h" },
    { ...limit("5-hour (Claude/GPT)", 70, 0.1, "Claude/GPT"), id: "3p-5h" }, { ...limit("Weekly (Claude/GPT)", others, 2, "Claude/GPT"), id: "3p-weekly" },
  ]);
  const two = [google(90, 0), google(70, 10)];
  expect(totalOf(two, "gemini-4-neon")!.left).toBe(80);
  expect(totalOf(two, "claude-opus-4-6")!.left).toBe(5);
  expect(totalOf(two)!.left).toBe(80);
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
  // Claude's 5 hours are used up in both, which the hub doesn't count as one that can't work.
  const google = { on: true, left_percent: 90, windows: [{ ...week(90), id: "gemini-weekly" }, { ...week(0), id: "3p-5h", model: "Claude/GPT", duration_minutes: 300 }, { ...week(60), id: "3p-weekly", model: "Claude/GPT" }] };
  const two = { cluster: { pools: [{ pool: "antigravity", status: "healthy", healthy_accounts: 2, left_percent: 90, windows: google.windows, subscriptions: [google, google] }] } } as unknown as SystemStatusPayload;
  expect(quotaOf(two, "antigravity", "claude-opus-4-6")).toMatchObject({ text: "0/2 active", tone: "bad", remaining: 0, title: "Nothing can be used right now. Apart from the short limits, 60% is left in total." });
  expect(quotaOf(two, "antigravity", "gemini-4-neon")!.text).toBe("2/2 active · 90%");
  // The other way round Claude goes on, and one that doesn't say is not one that can't.
  const pool = two.cluster!.pools[0];
  const only = (subscriptions: unknown[], healthy_accounts: number) => ({ cluster: { pools: [{ ...pool, healthy_accounts, subscriptions }] } }) as unknown as SystemStatusPayload;
  const open = { ...google, windows: [{ ...week(0), id: "gemini-5h", duration_minutes: 300 }, google.windows[0], google.windows[2]] };
  expect(quotaOf(only([open, open], 0), "antigravity", "claude-opus-4-6")!.text).toBe("2/2 active · 60%");
  expect(quotaOf(only([google, { ...google, windows: [google.windows[0]] }], 2), "antigravity", "claude-opus-4-6")).toMatchObject({ text: "0% · 1 of 2 known", tone: "bad" });
  const silentFirst = only([{ ...google, windows: [google.windows[0]] }, google], 2);
  silentFirst.cluster!.pools[0].windows = [google.windows[0]] as never;
  expect(quotaOf(silentFirst, "antigravity", "claude-opus-4-6")!.text).toBe("0% · 1 of 2 known");
  expect(quotaOf(sys, "grok-work")!.text).toBe("Not reported");
});

test("while every subscription is out of its 5 hours nothing can be used, and it says when the first is back", () => {
  const two = [account([limit("5-hour", 0, 0.2), limit("Weekly", 70, 5)]), account([limit("5-hour", 0, 0.1), limit("Weekly", 50, 6)])];
  const total = totalOf(two)!;
  expect(total).toMatchObject({ left: 60, now: 0, used_up: true, back: two[1].windows[0].resets_at });
  expect(behindText(total)).toBe("Apart from the short limits, 60% is left in total.");
  expect(leftOf({ status: "exhausted", hours: null, windows: [], subscriptions: two } as unknown as Plan)).toBe(0);
  // One that waits for its week as well is not back with its 5 hours.
  expect(totalOf([account([limit("5-hour", 0, 0.1), limit("Weekly", 0, 3)]), two[0]])!.back).toBe(two[0].windows[0].resets_at);
  // One that the hub paused is back when the hub says so.
  const paused = account([limit("5-hour", 0, 0.05), limit("Weekly", 70, 5)], { on: false, disabled_reason: "quota_exhausted", resets_at: inDays(3) });
  expect(totalOf([paused, two[0]])!.back).toBe(two[0].windows[0].resets_at);
  expect(totalOf([paused, paused])!.back).toBe(paused.resets_at);
  // One that can still work is enough.
  expect(totalOf([two[0], account([limit("5-hour", 5, 0.1), limit("Weekly", 50, 6)])])).toMatchObject({ left: 60, now: 60, used_up: false, back: null });
});

test("the message box and its window then don't offer the week", () => {
  const limitNow = (label: string, left_percent: number, days: number, duration_minutes: number) => ({ id: label, label, left_percent, duration_minutes, model: null, resets_at_utc: inDays(days) });
  const one = (name: string, hours: number, left: number) => ({ name, on: true, left_percent: left, windows: [limitNow("5-hour", 0, hours / 24, 300), limitNow("Weekly", left, 5, 10080)] });
  const subscriptions = [one("a", 2, 70), one("b", 4, 50)];
  const [hours, week] = subscriptions[0].windows;
  const pool = { pool: "team-hub", status: "exhausted", left_percent: 70, healthy_accounts: 0, resets_at_utc: hours.resets_at_utc, weekly_window: week, windows: [hours, week], subscriptions } as unknown as Pool;
  const sys = { cluster: { pools: [pool], local_nodes: [] } } as unknown as SystemStatusPayload;
  const back = resetTime(hours.resets_at_utc, null);

  const bar = renderToStaticMarkup(createElement(UsageHorizonBar, { sys, providers: [{ id: "team-hub", display_name: "Team Hub", enabled: true } as ProviderInstanceConfig], providerId: "team-hub", effort: "", onRouteChange: () => {} }));
  expect(bar).toContain("0% left right now over 2 subscriptions");
  expect(bar).not.toContain("60%");
  const quota = renderToStaticMarkup(createElement(Quota, { pool, main: week as never, total: totalOf(subscriptions) }));
  expect(quota).toContain(`The first one is back ${back}. Apart from the short limits, 60% is left in total.`);
  expect(quota).not.toContain("The next one resets");
  expect(quota).toMatch(/>0%<.*left right now · 2 subscriptions/);
  expect(renderToStaticMarkup(createElement(Subscriptions, { all: subscriptions as never }))).toContain(`5-hour used up, back ${back}`);
});

test("an Antigravity account that doesn't say what is left for Claude and GPT is silent for them", () => {
  const gemini = { ...limit("Weekly (Gemini)", 90, 2), id: "gemini-weekly" };
  const others = (left: number, days: number) => ({ ...limit("Weekly (Claude/GPT)", left, days, "Claude/GPT"), id: "3p-weekly" });
  const says = account([gemini, others(10, 2)]);
  for (const silent of [account([gemini]), account([gemini, others(80, -1)])]) {
    expect(totalOf([says, silent], "claude-opus-4-6")).toMatchObject({ left: 10, known: 1, silent: 1 });
    expect(totalOf([silent, silent], "claude-opus-4-6")).toBeNull();
    expect(totalOf([says, silent], "gemini-4-neon")).toMatchObject({ left: 90, known: 2 });
  }
  // The message box then says that nobody knows, instead of the week of Google's own models.
  const now = (id: string, left_percent: number, days: number) => ({ id, label: id, left_percent, duration_minutes: 10080, model: id.startsWith("3p-") ? "Claude/GPT" : null, resets_at_utc: inDays(days) });
  const box = (windows: ReturnType<typeof now>[], model: string) => {
    const pool = { pool: "antigravity", status: "healthy", left_percent: 90, weekly_window: now("gemini-weekly", 90, 2), windows };
    return renderToStaticMarkup(createElement(UsageHorizonBar, { sys: { cluster: { pools: [pool], local_nodes: [] } } as unknown as SystemStatusPayload, providers: [], providerId: "antigravity", model, effort: "", onRouteChange: () => {} }));
  };
  for (const windows of [[now("gemini-weekly", 90, 2)], [now("gemini-weekly", 90, 2), now("3p-weekly", 80, -1)]]) {
    expect(box(windows, "claude-opus-4-6")).not.toMatch(/\d+%/);
    expect(box(windows, "gemini-4-neon")).toContain("90% left");
  }
  expect(box([now("gemini-weekly", 90, 2), now("3p-weekly", 35, 2)], "claude-opus-4-6")).toContain("35% left");
  // Their 5 hours say something without the week, and nothing else may stand in for it.
  for (const more of [[], [now("3p-weekly", 80, -1)]]) expect(box([now("gemini-weekly", 90, 2), ...more, now("3p-5h", 70, 0.1)], "claude-opus-4-6")).toContain("70% left");
  // A hub that doesn't tell them apart has one week for all.
  expect(totalOf([account([limit("Weekly", 60, 2)]), account([limit("Weekly", 20, 2)])], "claude-opus-5-6")!.left).toBe(40);
});

test("the plans of a master show a hub's total too, from a new server and from an older one", () => {
  const five = [87, 0, 0, 0, 0].map((left, i) => account([limit("5-hour", 50, 0.1), limit("Weekly", left, 7 - i)]));
  const plan = (id: string, windows: PlanAccount["windows"], subscriptions: PlanAccount[]) => ({ id, name: id, kind: "plan", status: "ok", windows, subscriptions }) as unknown as Plan;
  const older = headroomFromPlans([plan("hub", five[0].windows, five), plan("one", [limit("Weekly", 40, 2)], [])]);
  const newer: ProviderHeadroom[] = [
    { provider_id: "hub", name: "hub", status: "available", remaining_pct: 50, windows: [], subscriptions: five },
    { provider_id: "one", name: "one", status: "available", remaining_pct: 40, windows: [] },
  ];
  for (const providers of [older, newer]) {
    const shown = byHeadroom(providers.map(asShown));
    expect(shown.map((of) => [of.provider_id, of.status, Math.round(of.remaining_pct!)])).toEqual([["one", "available", 40], ["hub", "available", 17]]);
    // Only what is shown differs.
    expect(providers[0].remaining_pct).toBe(50);
  }
  // The limit of one model doesn't empty the hub on an older server either.
  const fable = [{ ...limit("Weekly (Fable)", 0, 2, "Fable") }, limit("Weekly", 60, 2)];
  expect(asShown(headroomFromPlans([plan("hub", fable, [account(fable), account([limit("Weekly", 20, 2)])])])[0])).toMatchObject({ status: "available", remaining_pct: 40 });
  const waiting = [3, 5].map((hours) => account([limit("5-hour", 0, hours / 24), limit("Weekly", 60, 5)]));
  expect(asShown({ ...newer[0], subscriptions: waiting })).toMatchObject({ status: "exhausted", remaining_pct: 0, reset_at: waiting[0].windows[0].resets_at });
});
