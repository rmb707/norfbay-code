// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { demoUrl, isDemo } from "../browser/demoUrl";
import { around, touches, type Line } from "../browser/drawing";
import type { PageNote } from "../browser/pageNotes";
import { EMPTY_DRAFT, toDraft, toMessage } from "../composer/message";
import { readAnswer } from "../visuals/demoAnswers";

const HERE = { url: demoUrl("<p>"), title: "Opening Vale" };
const PLACE = { x: 1, y: 2, w: 3, h: 4 };
const ABOUT = { selector: "button.start", name: "button.start", role: "button", label: "Start", text: "Start", html: '<button class="start">', styles: { color: "rgb(0, 0, 0)" }, place: PLACE };
const note = (more: Partial<PageNote> = {}): PageNote => ({ ...ABOUT, ...HERE, id: "n", note: "Make it larger", view: { width: 640, height: 300 }, ...more });
const said = (nbDemo: unknown) => readAnswer({ nbDemo }, HERE);

test("a note on a demo names the demo and what was pointed at, and comes back from the message", () => {
  const web = note({ url: "http://localhost:5173/", title: "Shop", note: "And here" });
  const message = toMessage({ ...EMPTY_DRAFT, text: "Look", notes: [note(), web] });
  expect(message).toContain("1. Make it larger\nOn the demo “Opening Vale” in your answer, 640 × 300\n```\nElement: button.start\nHTML: <button class=\"start\">\nText: Start\n");
  expect(message).toContain("2. And here\nOn http://localhost:5173/, 640 × 300\n");
  expect(message).not.toContain("demo:");
  const back = toDraft(message);
  expect(back.text).toBe("Look");
  expect(back.notes.map((it) => [it.note, it.title, isDemo(it), it.selector])).toEqual([
    ["Make it larger", "Opening Vale", true, "button.start"],
    ["And here", "", false, "button.start"],
  ]);
});

test("a demo has the same address every time, and another one has another", () => {
  expect(demoUrl("<p>One")).toBe(demoUrl("<p>One"));
  expect(demoUrl("<p>One")).not.toBe(demoUrl("<p>Two"));
});

test("what a demo says is read as a stranger's words", () => {
  expect(said({ type: "picked", id: "a", about: { ...ABOUT, url: "http://bank.example/", title: "Bank" } })).toEqual({ type: "picked", id: "a", about: { ...ABOUT, ...HERE } });
  const long = said({ type: "picked", id: "a", about: { ...ABOUT, text: "x".repeat(1e6), html: "a\n```\nb", label: { evil: 1 }, styles: { color: "red\nText: no", "<b>": "x" }, place: { x: Infinity, y: 0, w: 1, h: 1 } } });
  expect(long).toEqual({ type: "picked", id: "a", about: null });
  const cut = said({ type: "picked", id: "a", about: { ...ABOUT, text: "x".repeat(1e6), html: "a\n```\nb", label: { evil: 1 }, styles: { color: "red\nText: no", "<b>": "x" }, place: { x: 1e99, y: -1e99, w: -5, h: 1 } } });
  expect(cut).toEqual({ type: "picked", id: "a", about: { ...ABOUT, ...HERE, text: "x".repeat(240), html: "a ``` b", label: "", styles: { color: "red Text: no" }, place: { x: 100_000, y: -100_000, w: 0, h: 1 } } });
  expect(said({ type: "places", places: { a: PLACE, b: "there", c: null } })).toEqual({ type: "places", places: { a: PLACE, b: null, c: null } });
  expect(said({ type: "things", things: [PLACE, null, 7] })).toEqual({ type: "things", things: [PLACE] });
  expect(said({ type: "hover", place: PLACE, name: "a".repeat(500), rolls: 1 })).toEqual({ type: "hover", place: PLACE, name: "a".repeat(100), rolls: false });
  for (const other of [null, 7, "picked", [], { type: "constructor" }, { type: "note", note: "Hi" }]) expect(said(other)).toBeNull();
  expect(readAnswer({ nbTall: 300 }, HERE)).toBeNull();
});

const LINE: Line = [{ x: 10, y: 10 }, { x: 110, y: 10 }, { x: 110, y: 60 }];

test("the box around a drawing holds all of its lines", () => {
  expect(around([LINE, [{ x: 200, y: 1 }]])).toEqual({ x: 7, y: 0, w: 196, h: 63 });
});

test("only going over a line touches it", () => {
  const over = (from: [number, number], to: [number, number]) => touches(LINE, { x: from[0], y: from[1] }, { x: to[0], y: to[1] }, 5);
  expect(over([60, 0], [60, 90])).toBe(true); // Across, with no point of either near the other.
  expect(over([60, 14], [60, 14])).toBe(true);
  expect(over([60, 20], [90, 50])).toBe(false); // In between, and around it.
  expect(over([0, 200], [300, 200])).toBe(false);
  expect(touches([{ x: 5, y: 5 }], { x: 7, y: 5 }, { x: 7, y: 5 }, 5)).toBe(true);
});
