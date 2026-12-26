// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { cameAfter } from "../hooks/useShownPart";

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
