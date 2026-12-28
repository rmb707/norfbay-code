// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { type Crash, happened, standing, wentOn } from "../health/crashText";
import { describeError, limiter } from "../health/reportError";

const HERE = "http://127.0.0.1:7337";

function thrown(error: Error, stack: string): Error {
  error.stack = stack;
  return error;
}

test("an error says what it is and where, in Chrome and in Safari", () => {
  const chrome = thrown(new TypeError("x is undefined"), `TypeError: x is undefined\n    at a (${HERE}/assets/index-B1.js:3:14)\n    at ${HERE}/assets/react.js:1:1`);
  expect(describeError(chrome, HERE)).toEqual({ kind: "TypeError", text: "x is undefined", place: "assets/index-B1.js:3:14" });
  const safari = thrown(new RangeError("too far"), `a@${HERE}/assets/index-B1.js:3:14\nb@${HERE}/assets/react.js:1:1`);
  expect(describeError(safari, HERE)?.place).toBe("assets/index-B1.js:3:14");
  expect(describeError("only words", HERE, `${HERE}/assets/index-B1.js`)).toEqual({ kind: "Error", text: "only words", place: "assets/index-B1.js" });
  expect(describeError("without stack", HERE, `${HERE}/?project=proj_1&thread=thr_secret#top`)).toEqual({ kind: "Error", text: "without stack", place: "" });
  expect(describeError("with query and hash", HERE, `${HERE}/chat/view?token=abc#frag`)).toEqual({ kind: "Error", text: "with query and hash", place: "chat/view" });
});

test("two errors of React stay two", () => {
  const react = (n: number) => describeError(thrown(new Error(`Minified React error #${n}; visit https://react.dev/errors/${n}`), `at ${HERE}/assets/react.js:1:1`), HERE)?.kind;
  expect([react(185), react(31)]).toEqual(["React error 185", "React error 31"]);
});

test("what is no error of NB Code is left out", () => {
  const ours = `at ${HERE}/assets/index-B1.js:3:14`;
  const others = [
    thrown(new TypeError(`Failed to fetch dynamically imported module: ${HERE}/assets/Usage-C2.js`), ours),
    thrown(new TypeError("Importing a module script failed."), ours),
    thrown(new TypeError("Failed to fetch"), ours),
    thrown(new TypeError("Load failed"), ours),
    thrown(Object.assign(new Error("The user aborted a request."), { name: "AbortError" }), ours),
    thrown(new Error("broken"), "at chrome-extension://abc/content.js:1:1"),
  ];
  for (const other of others) expect(describeError(other, HERE)).toBeNull();
  expect(describeError("ResizeObserver loop completed with undelivered notifications.", HERE, `${HERE}/`)).toBeNull();
  expect(describeError("Script error.", HERE, "")).toBeNull();
});

test("an error in a loop is sent a few times a minute", () => {
  let now = 0;
  const allows = limiter(3, () => now);
  const sent = () => Array.from({ length: 100 }, allows).filter(Boolean).length;
  expect(sent()).toBe(3);
  now = 59_999;
  expect(sent()).toBe(0);
  now = 60_000;
  expect(sent()).toBe(3);
});

const crash = (more: Partial<Crash>): Crash => ({
  fingerprint: "a", part: "display", kind: "no_picture", text: "The window showed no picture", version: "1.3.0", first_version: "1.2.0",
  first_at: "2026-01-05T08:00:00Z", last_at: "2026-01-06T08:00:00Z", count: 3, times: [], fixed_in: null, is_back: false, report: "", ...more,
});

test("an entry reads like a sentence", () => {
  expect(happened(crash({}))).toMatch(/^3 times, first .+ in 1\.2\.0, last .+ in 1\.3\.0$/);
  expect(happened(crash({ count: 1 }))).toMatch(/^Once, .+, in 1\.3\.0$/);
  const went = (came_back: boolean | null, after_ms: number | null) => wentOn(crash({ times: [{ at: "", window: { came_back, after_ms } }] }));
  expect(went(true, 7400)).toMatch(/^The window came back after 7.4 s$/);
  expect(went(null, null)).toBe("The window has not come back yet");
  expect(went(false, null)).toBe("The window didn’t come back before NB Code was quit");
  expect(wentOn(crash({}))).toBe("");
  expect(standing(crash({}))).toEqual({ text: "", isBack: false });
  expect(standing(crash({ fixed_in: "1.3.0" })).text).toBe("Fixed in 1.3.0");
  expect(standing(crash({ fixed_in: "1.2.0", is_back: true }))).toEqual({ text: "Back after a fix in 1.2.0", isBack: true });
});
