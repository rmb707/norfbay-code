// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { beforeEach, expect, test } from "bun:test";

const stored = new Map<string, string>();
Object.assign(globalThis, {
  window: { addEventListener() {}, matchMedia: () => ({ matches: false }), setTimeout: () => 0, clearTimeout() {} },
  document: { addEventListener() {}, visibilityState: "visible" },
  localStorage: { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => void stored.set(key, value) },
});
const { isEmptyDraft, loadDraft, saveDraft } = await import("../composer/drafts");
const { laneDraft, saveLaneDraft, sendLaneDraft } = await import("../composer/laneDrafts");
const { bySender, EMPTY_DRAFT, isFromAgent, toDraft } = await import("../composer/message");
const { moveDraft } = await import("../composer/useDraft");

const write = (key: string, text: string) => saveDraft(key, { ...EMPTY_DRAFT, text });
beforeEach(() => {
  for (const key of ["proj:p", "t"]) write(key, "");
  for (const lane of ["a", "b"]) saveLaneDraft(lane, "");
});

test("an instruction to a subagent waits until its panel is back, apart from those to others", () => {
  saveLaneDraft("a", "Read them ag");
  expect(laneDraft("a")).toBe("Read them ag");
  expect(laneDraft("b")).toBe("");
});

test("an instruction on its way is out of the box, so it is never sent twice", async () => {
  const sent: string[] = [];
  let arrive = () => {};
  const send = (content: string) => new Promise<void>((resolve) => (sent.push(content), (arrive = resolve)));
  saveLaneDraft("a", "Go on ");
  const sending = sendLaneDraft("a", send);
  expect(laneDraft("a")).toBe("");
  expect(loadDraft("lane:a").text).toBe("Go on"); // Still saved: the page may close before it arrives.
  await sendLaneDraft("a", send);
  saveLaneDraft("a", "And test");
  expect(loadDraft("lane:a").text).toBe("Go on\n\nAnd test");
  arrive();
  await sending;
  expect(sent).toEqual(["Go on"]);
  expect(loadDraft("lane:a").text).toBe("And test");
  expect(laneDraft("a")).toBe("And test");
});

test("one that could not be sent comes back, before what was typed since", async () => {
  saveLaneDraft("a", "Go on");
  const sending = sendLaneDraft("a", () => Promise.reject(new Error("away")));
  saveLaneDraft("a", "And test");
  expect(await sending.catch((error) => error.message)).toBe("away");
  expect(laneDraft("a")).toBe("Go on\n\nAnd test");
});

test("words typed on a project's start page go along to its new thread", () => {
  write("proj:p", "Half a thought");
  moveDraft("proj:p", "t");
  expect(loadDraft("t").text).toBe("Half a thought");
  expect(isEmptyDraft("proj:p")).toBe(true);
});

test("without any, what the thread has stays", () => {
  write("t", "Its own");
  moveDraft("proj:p", "t");
  expect(loadDraft("t").text).toBe("Its own");
});

test("a message says which of its words are an agent's", () => {
  const sent = "[From [@Fix login](nb-thread://thr_1)]: The tests moved.\n\nSee qa/";
  expect(bySender(toDraft(sent).text)).toEqual([{ from: "@Fix login", text: "The tests moved.\n\nSee qa/" }]);
  expect([isFromAgent(sent), isFromAgent("[From the person]: hi"), isFromAgent("It says [From x]: y")]).toEqual([true, false, false]);
  expect(bySender(`- go left\n- ${sent}\n- [From the person]: and up`)).toMatchObject([{ from: null, text: "- go left" }, { from: "[@Fix login](nb-thread://thr_1)" }, { from: null, text: "and up" }]);
  expect(bySender("just mine")).toEqual([{ from: null, text: "just mine" }]);
});
