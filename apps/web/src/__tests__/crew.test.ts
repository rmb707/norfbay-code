// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";

const before = globalThis.fetch;
Object.assign(globalThis, {
  window: { matchMedia: () => ({ matches: false }), addEventListener() {} },
  document: { addEventListener() {}, visibilityState: "visible" },
  localStorage: { getItem: () => null, setItem() {} },
  fetch: async () => Response.json({ crew: [{ id: "crew_bugs", name: "bugs", tasks: [] }], drafts: [], away: [] }),
});
const { calledIn, loadCrew, setCommandNames } = await import("../crew/crew");
await loadCrew();
setCommandNames([]);
globalThis.fetch = before;

const isCalled = (message: string) => calledIn(message).length === 1;

test("a question to an agent calls it", () => {
  for (const message of [
    "/bugs can you look at my changes",
    "/bugs Can't we do this in src/a.ts?",
    "/bugs is this right",
    "/bugs does the upload in src/a.ts hold?",
    "/bugs is there a faster way?",
    "/bugs fix it",
    "@bugs is missing something",
  ])
    expect([message, isCalled(message)]).toEqual([message, true]);
});

test("a sentence about a path of that name doesn't", () => {
  for (const message of [
    "/bugs is missing from .gitignore",
    "/bugs can’t be opened. Why?",
    "/bugs is the wrong folder. Can you move it?",
    "/bugs has this error too",
    "/bugs is down?",
    "/bugs is there but empty",
    "/bugs was there yesterday. Why?",
    "/bugs returns 404",
  ])
    expect([message, isCalled(message)]).toEqual([message, false]);
});
