// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

// The menus ask once, while they load, what kind of screen this is.
Object.assign(globalThis, { window: { matchMedia: () => ({ matches: false }), addEventListener() {} } });
const { ComposerMoreMenu, speedItem } = await import("../components/ComposerMoreMenu");

const fast = { id: "fast", name: "Fast", description: "1.5x speed" };
const ultra = { id: "ultrafast", name: "Ultrafast", description: "3x speed", costs_extra: true };

test("the + menu has the speeds, and says which one costs extra", () => {
  const picked: string[] = [];
  const item = speedItem([fast, ultra], "ultrafast", (speed) => picked.push(speed));
  expect(item.value).toBe("Ultrafast");
  expect(item.choices?.map(({ label, hint, picked: on }) => [label, hint, on])).toEqual([["Usual", undefined, false], ["Fast", undefined, false], ["Ultrafast", "Costs extra", true]]);
  item.choices?.forEach((choice) => choice.run());
  expect(picked).toEqual(["", "fast", "ultrafast"]);
  expect(speedItem([fast], "", () => {})).toMatchObject({ value: "Usual", choices: [{ label: "Usual", picked: true }, { label: "Fast", picked: false }] });
});

test("its button has the sign of a faster speed, in words too", () => {
  const button = (faster?: typeof ultra) => renderToStaticMarkup(createElement(ComposerMoreMenu, { items: [], faster, onOpen: () => {} }));
  expect(button(ultra)).toContain('data-speed-sign="ultrafast"');
  expect(button(ultra)).toContain('aria-label="Add files and options. Speed: Ultrafast, costs extra"');
  expect(button()).not.toContain("data-speed-sign");
  expect(button()).toContain('aria-label="Add files and options"');
});
