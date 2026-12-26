// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { getNativeEffortOptions, resolveEffortForModel } from "../modelEfforts";
import type { DiscoveredModel } from "../types";

const levels = (...ids: string[]) =>
  getNativeEffortOptions("mock", { id: "m", name: "m", reasoning_efforts: ids, effort_options: ids.map((id) => ({ id, label: id, description: "" })) } as unknown as DiscoveredModel);

test("going on until it's done is no level of a model that has none", () => {
  expect(levels("persistent").map((o) => o.id)).toEqual(["", "persistent"]);
  expect(resolveEffortForModel("", levels("persistent")).effort).toBe("");
  expect(levels("low", "persistent").map((o) => o.id)).toEqual(["low", "persistent"]);
});
