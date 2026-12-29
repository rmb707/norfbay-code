// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { cameAfter, nextShownCount, SHOWN_AT_FIRST } from "../hooks/useShownPart";

const entries = (...ids: string[]) => ids.map((id) => ({ id }));

test("only what came in after the last entry known counts", () => {
  expect(cameAfter(entries("a", "b", "c", "d"), "b")).toBe(2);
  expect(cameAfter(entries("a", "b"), "b")).toBe(0);
  // Older entries that were loaded stand before it.
  expect(cameAfter(entries("older", "a", "b", "c"), "b")).toBe(1);
});

test("an entry that is gone, or a conversation that was empty, adds nothing", () => {
  expect(cameAfter(entries("a", "b"), "gone")).toBe(0);
  expect(cameAfter(entries("a", "b"), undefined)).toBe(0);
});

test("switching conversations resets the shown count back to SHOWN_AT_FIRST", () => {
  expect(nextShownCount(148, "thr_a", "thr_b", "m10", entries("x1", "x2"), false)).toBe(SHOWN_AT_FIRST);
  expect(nextShownCount(148, "thr_a", null, "m10", [], true)).toBe(SHOWN_AT_FIRST);
});

test("staying in the same conversation grows only while scrolled up", () => {
  expect(nextShownCount(40, "thr_a", "thr_a", "b", entries("a", "b", "c", "d"), false)).toBe(42);
  expect(nextShownCount(40, "thr_a", "thr_a", "b", entries("a", "b", "c", "d"), true)).toBe(40);
});
