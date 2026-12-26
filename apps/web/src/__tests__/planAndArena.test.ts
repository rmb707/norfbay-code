// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import { formatArenaCost, formatArenaDuration, mergeLabel } from "../components/CompareArena";
import { planProgress, reorderPlanSteps, type PlanStep } from "../components/PlanCard";

const step = (id: string, status: PlanStep["status"] = "pending", checked = true): PlanStep => ({
  id,
  text: `Step ${id}`,
  files: [],
  status,
  checked,
});

describe("reorderPlanSteps", () => {
  test("moves a step up or down without mutating the input", () => {
    const initial = [step("a"), step("b"), step("c")];
    const movedDown = reorderPlanSteps(initial, 0, 1);
    expect(movedDown.map((s) => s.id)).toEqual(["b", "a", "c"]);
    expect(initial.map((s) => s.id)).toEqual(["a", "b", "c"]);

    const movedUp = reorderPlanSteps(movedDown, 2, -1);
    expect(movedUp.map((s) => s.id)).toEqual(["b", "c", "a"]);
  });

  test("returns a shallow copy when moving past boundaries or out of range", () => {
    const initial = [step("a"), step("b")];
    expect(reorderPlanSteps(initial, 0, -1).map((s) => s.id)).toEqual(["a", "b"]);
    expect(reorderPlanSteps(initial, 1, 1).map((s) => s.id)).toEqual(["a", "b"]);
    expect(reorderPlanSteps(initial, -1, 1).map((s) => s.id)).toEqual(["a", "b"]);
    expect(reorderPlanSteps(initial, 5, -1).map((s) => s.id)).toEqual(["a", "b"]);
    expect(reorderPlanSteps(initial, 0, -1)).not.toBe(initial);
  });
});

describe("planProgress", () => {
  test("handles empty lists and all-excluded steps", () => {
    expect(planProgress([])).toEqual({ completed: 0, total: 0, percent: 0 });
    expect(planProgress([step("a", "completed", false), step("b", "skipped", true)])).toEqual({
      completed: 0,
      total: 0,
      percent: 0,
    });
  });

  test("computes completion across checked non-skipped steps", () => {
    const steps = [
      step("a", "completed", true),
      step("b", "in_progress", true),
      step("c", "pending", true),
      step("d", "skipped", true),
      step("e", "pending", false),
    ];
    expect(planProgress(steps)).toEqual({ completed: 1, total: 3, percent: 33 });

    const done = [step("a", "completed", true), step("b", "completed", true), step("c", "skipped", true)];
    expect(planProgress(done)).toEqual({ completed: 2, total: 2, percent: 100 });
  });
});

describe("formatArenaDuration", () => {
  test("formats milliseconds, seconds, minutes, and hours", () => {
    expect(formatArenaDuration(0)).toBe("0ms");
    expect(formatArenaDuration(420)).toBe("420ms");
    expect(formatArenaDuration(1500)).toBe("1.5s");
    expect(formatArenaDuration(12_340)).toBe("12.3s");
    expect(formatArenaDuration(95_000)).toBe("1m 35s");
    expect(formatArenaDuration(3_720_000)).toBe("1h 2m");
  });

  test("clamps negative and non-finite inputs to 0ms", () => {
    expect(formatArenaDuration(-250)).toBe("0ms");
    expect(formatArenaDuration(Number.NaN)).toBe("0ms");
    expect(formatArenaDuration(Number.POSITIVE_INFINITY)).toBe("0ms");
  });
});

describe("mergeLabel", () => {
  test("says where a winner goes, and whose work goes along", () => {
    const named = { into: "main", into_chat: false, pull_request: 42, by: "mona" };
    const label = (changes = {}) => mergeLabel({ ...named, ...changes });
    expect(mergeLabel(null)).toBe("Merge it into the project");
    expect(label()).toBe("Merge it into main, with the commits of pull request #42 by mona");
    expect(label({ by: null })).toBe("Merge it into main, with the commits of pull request #42");
    expect(label({ pull_request: null, by: null })).toBe("Merge it into main, with files that didn't all come from you");
    expect(label({ into: "fix", into_chat: true })).toBe("Merge it into fix, the branch of pull request #42 by mona");
    expect(label({ into: "" })).toBe("Merge it into the project, with the commits of pull request #42 by mona");
  });
});

describe("formatArenaCost", () => {
  test("formats missing, zero, sub-cent, and standard dollar values", () => {
    expect(formatArenaCost(null)).toBe("—");
    expect(formatArenaCost(undefined)).toBe("—");
    expect(formatArenaCost(-0.5)).toBe("—");
    expect(formatArenaCost(Number.NaN)).toBe("—");
    expect(formatArenaCost(0)).toBe("$0.00");
    expect(formatArenaCost(0.0042)).toBe("$0.0042");
    expect(formatArenaCost(0.124)).toBe("$0.12");
    expect(formatArenaCost(0.126)).toBe("$0.13");
    expect(formatArenaCost(1.5)).toBe("$1.50");
  });
});
