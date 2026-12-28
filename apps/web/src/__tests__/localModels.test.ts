// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { firstModel, gigabytes, memoryNote } from "../localModels";
import type { ModelMemory } from "../types";

const model = (fit: ModelMemory["fit"], size: number | null = 5.23e9): ModelMemory => ({ fit, size, all: 17.2e9 });

test("a note never says more than is known", () => {
  expect(memoryNote(model("fits"))).toBe("5.2 GB, fits in memory");
  expect(memoryNote(model("too_large", 42e9))).toBe("42 GB, too large for this computer's 17 GB of memory");
  expect(memoryNote(model("unknown", null))).toBe("Memory it needs: unknown");
  expect(memoryNote(model("unknown"))).toBe("5.2 GB, unknown if it fits in memory");
  expect(gigabytes(0.4e9)).toBe("0.4 GB");
});

test("the first model is one that isn't too large", () => {
  const memory = { big: model("too_large"), small: model("tight") };
  expect(firstModel(["big", "small"], memory)).toBe("small");
  expect(firstModel(["big", "other"], memory)).toBe("other");
  expect(firstModel(["big"], memory)).toBe("big");
  // A graphics card may have the room for it.
  expect(firstModel(["big", "small"], { ...memory, big: model("unknown", 42e9) })).toBe("big");
});
