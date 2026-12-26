// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";

if (typeof globalThis.window === "undefined") {
  Object.assign(globalThis, {
    window: { addEventListener() {}, matchMedia: () => ({ matches: false }), setTimeout: () => 0, clearTimeout() {} },
    document: { addEventListener() {}, visibilityState: "visible", documentElement: { dataset: {} } },
    localStorage: { getItem: () => null, setItem() {} },
  });
}

const { clampLevel, dawnArcPoint, dawnColorAt, extractWordTargets } = await import("../composer/RikuVoiceCanvas");

test("clampLevel bounds finite levels and rejects NaN or negative values", () => {
  expect(clampLevel(0.45)).toBe(0.45);
  expect(clampLevel(0)).toBe(0);
  expect(clampLevel(1)).toBe(1);
  expect(clampLevel(-0.5)).toBe(0);
  expect(clampLevel(4.2)).toBe(1);
  expect(clampLevel(Number.NaN)).toBe(0);
  expect(clampLevel(Number.POSITIVE_INFINITY)).toBe(0);
});

test("dawnArcPoint starts at origin, bows upward at midpoint, and lands on target", () => {
  const origin = { x: 200, y: 110 };
  const leftTarget = { x: 60, y: 24 };
  const start = dawnArcPoint(origin, leftTarget, 0, 30);
  const mid = dawnArcPoint(origin, leftTarget, 0.5, 30);
  const end = dawnArcPoint(origin, leftTarget, 1, 30);

  expect(start).toEqual(origin);
  expect(end).toEqual(leftTarget);
  expect(mid.y).toBeLessThan((origin.y + leftTarget.y) / 2);
});

test("dawnColorAt progresses from twilight violet to silver-cyan to dawn gold", () => {
  const shadow = dawnColorAt(0, false, 0.9);
  const moonlit = dawnColorAt(0.58, false, 0.9);
  const dawn = dawnColorAt(1, false, 0.9);

  expect(shadow.b).toBeGreaterThan(shadow.r);
  expect(moonlit.g).toBeGreaterThan(shadow.g);
  expect(moonlit.b).toBeGreaterThanOrEqual(220);
  expect(dawn.r).toBeGreaterThan(dawn.b);
  expect(dawn.g).toBeGreaterThan(180);

  const lightShadow = dawnColorAt(0, true, 1);
  expect(lightShadow.b).toBeLessThan(shadow.b);
});

test("extractWordTargets tokenizes words with spans and rejects blank text", () => {
  const words = extractWordTargets("Remind me  to\ncall Maya");
  expect(words.map((w) => w.word)).toEqual(["Remind", "me", "to", "call", "Maya"]);
  expect(words[0]?.startIndex).toBe(0);
  expect(words[0]?.endIndex).toBe(6);

  expect(extractWordTargets("")).toEqual([]);
  expect(extractWordTargets("   \n\t  ")).toEqual([]);
});
