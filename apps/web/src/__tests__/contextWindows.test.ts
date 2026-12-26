// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { exceedsWindow, windowChoice, windowSizes } from "../contextWindows";
import type { DiscoveredModel } from "../types";

const model = (id: string, context_window: number, context_window_options: number[]) => ({ id, name: id, context_window, context_window_options }) as unknown as DiscoveredModel;

for (const id of ["claude-fable-5", "claude-fable-5-1", "claude-fable-5-2", "claude-sonnet-4-6"])
  test(`1M is asked for by name for ${id}, though it is the usual size`, () => {
    const claude = model(id, 1_000_000, [200_000, 1_000_000]);
    expect(windowSizes(claude, undefined).map((size) => windowChoice(size, claude.context_window ?? null))).toEqual([1_000_000, 200_000]);
  });

test("a smaller usual size needs no choice", () => {
  expect(windowChoice(272_000, 272_000)).toBeNull();
  expect(windowChoice(872_000, 272_000)).toBe(872_000);
  expect(windowChoice(1_000_000, null)).toBe(1_000_000);
});

test("1M doesn't go along to a model that can't take it", () => {
  const codex = model("codex", 272_000, [272_000, 872_000]);
  expect(exceedsWindow(1_000_000, codex)).toBe(true);
  expect(exceedsWindow(872_000, codex)).toBe(false);
  expect(exceedsWindow(1_000_000, model("claude", 1_000_000, [200_000, 1_000_000]))).toBe(false);
  expect(exceedsWindow(null, codex)).toBe(false);
  expect(exceedsWindow(1_000_000, undefined)).toBe(false);
});
