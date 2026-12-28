// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { afterEach, beforeEach, expect, test } from "bun:test";
import { giveAnswer, isUnsaved, resumeAnswers, type Given } from "../answers";

const page = globalThis as unknown as Record<string, unknown>;
const before = { window: page.window, document: page.document, localStorage: page.localStorage, fetch: page.fetch };
const KEY = "nb-code-answers";
let saved: Map<string, string>;
let room: boolean;
let sent: string[];
/** What NB Code, or whoever sits between, says to each try. */
let replies: (() => Response)[];

const yes = () => new Response('{"ok":true}');
const settle = () => new Promise((resolve) => setTimeout(resolve, 10));
/** The connection comes back, which ends the pause before the next try. */
const online = async () => {
  await settle();
  (page.window as EventTarget).dispatchEvent(new Event("online"));
  await settle();
};
const held = () => JSON.parse(saved.get(KEY) ?? "[]") as Given[];
const left = (more: Partial<Given>) =>
  saved.set(KEY, JSON.stringify([{ once: "left-by-a-page", path: "/api/threads/t/input", body: "{}", at: Date.now(), again: true, ...more }]));

beforeEach(() => {
  saved = new Map();
  room = true;
  sent = [];
  replies = [];
  page.localStorage = {
    getItem: (key: string) => saved.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (!room) throw new DOMException("full", "QuotaExceededError");
      saved.set(key, value);
    },
    removeItem: (key: string) => saved.delete(key),
  };
  page.window = Object.assign(new EventTarget(), { setTimeout, clearTimeout, location: { protocol: "http:", hostname: "127.0.0.1" } });
  page.document = new EventTarget();
  page.fetch = async (url: string) => {
    sent.push(url);
    return (replies.shift() ?? yes)();
  };
});
afterEach(() => {
  Object.assign(page, before);
});

test("an answer that may be sent only once isn't sent again by the next page", async () => {
  left({ again: false });
  resumeAnswers();
  await settle();
  expect([sent.length, held().length]).toEqual([0, 0]);
});

test("the next page sends what the earlier one still held", async () => {
  left({});
  resumeAnswers();
  await settle();
  expect([sent.length, held().length]).toEqual([1, 0]);
});

test("an answer from a clock that was set back is not sent", async () => {
  left({ at: Date.now() + 2 * 60 * 60 * 1000 });
  resumeAnswers();
  await settle();
  expect([sent.length, held().length]).toEqual([0, 0]);
});

test("an answer outlasts a sign-in that ran out and the page of a network that wants one", async () => {
  replies = [() => new Response('{"ok":false,"code":"company_sign_in","error":"Sign in"}', { status: 403 }), () => new Response("<html>Welcome to our Wi-Fi</html>")];
  const given = giveAnswer("/api/approvals/a/decide", { approved: true });
  await settle();
  expect(held().length).toBe(1);
  await online();
  expect(held().length).toBe(1);
  await online();
  expect(await given).toEqual({ ok: true });
  expect([new Set(sent).size, sent.length, held().length]).toEqual([1, 3, 0]);
});

test("a no from NB Code ends it", async () => {
  replies = [() => new Response('{"error":"Only a person can do this."}', { status: 403 })];
  expect(await giveAnswer("/api/y/approve", {}).catch((err: Error) => err.message)).toBe("Only a person can do this.");
  sent = [];
  replies = [() => new Response('{"error":"There is a newer plan."}', { status: 409 })];
  expect(await giveAnswer("/api/x/approve", {}).catch((err: Error) => err.message)).toBe("There is a newer plan.");
  expect([sent.length, held().length]).toEqual([1, 0]);
});

test("without room in the browser it is known that an answer lasts only as long as the page", async () => {
  room = false;
  replies = [() => { throw new TypeError("Failed to fetch"); }];
  const given = giveAnswer("/api/approvals/b/decide", { approved: true });
  await settle();
  expect(isUnsaved()).toBe(true);
  await online();
  await given;
  expect(isUnsaved()).toBe(false);
});
