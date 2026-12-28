// @ts-ignore Bun provides this module when it runs the tests.
import { expect, test } from "bun:test";
import { stepAt } from "../useReplay";

const steps = [0, 1.2, 1.2, 4].map((at) => ({ at, text: "" }));

test("a moment belongs to the last step that had begun", () => {
  expect([0, 1.19, 1.2, 3.99, 4, 60].map((time) => stepAt(steps, time))).toEqual([0, 0, 2, 2, 3, 3]);
});

test("before the first step, and without steps, there is none", () => {
  expect(stepAt(steps.slice(1), 1)).toBe(-1);
  expect(stepAt([], 5)).toBe(-1);
});
