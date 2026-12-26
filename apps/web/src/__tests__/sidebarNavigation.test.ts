// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { afterAll, beforeAll, beforeEach, describe, expect, test } from "bun:test";
import { hasMoved, moveOf, rowAt } from "../hooks/useListInUse";
import { focusInList, keepOrder, revealThread } from "../sidebarNavigation";

/** An element that writes down what is done to it. */
const element = (name: string, done: string[]) => ({
  focus: (options?: FocusOptions) => done.push(`focus ${name}${options?.preventScroll ? " in place" : ""}`),
  scrollIntoView: () => done.push(`scroll to ${name}`),
});

describe("the focus of the list", () => {
  const list = (done: string[], { keyboard, open = true }: { keyboard: boolean; open?: boolean }) =>
    ({
      matches: (selector: string) => selector === ":focus-visible" && keyboard,
      querySelector: (selector: string) => (selector.includes("aria-current") ? (open ? element("open thread", done) : null) : element("first row", done)),
    }) as unknown as HTMLElement;
  const pressed = (button: unknown) => ({ closest: (selector: string) => (selector === "button" ? button : null) }) as unknown as Element;

  test("Tab goes to the open thread, or to the first row", () => {
    const done: string[] = [];
    focusInList(list(done, { keyboard: true }), null);
    focusInList(list(done, { keyboard: true, open: false }), null);
    expect(done).toEqual(["focus open thread", "focus first row"]);
  });

  test("a pressed button gets it without scrolling, not the open thread", () => {
    const done: string[] = [];
    focusInList(list(done, { keyboard: true }), pressed(element("Settle", done)));
    expect(done).toEqual(["focus Settle in place"]);
  });

  test("a press beside the rows, and coming back to the window, move nothing", () => {
    const done: string[] = [];
    focusInList(list(done, { keyboard: true }), pressed(null));
    focusInList(list(done, { keyboard: false }), null);
    expect(done).toEqual([]);
  });
});

describe("bringing the open thread into view", () => {
  const nativeCSS = globalThis.CSS;
  beforeAll(() => void Object.assign(globalThis, { CSS: { escape: (value: string) => value } }));
  afterAll(() => void Object.assign(globalThis, { CSS: nativeCSS }));

  const list = (done: string[], ids: string[]) =>
    ({
      querySelector: (selector: string) => {
        const id = ids.find((one) => selector === `[data-thread-id="${one}"]`);
        return id ? element(id, done) : null;
      },
    }) as unknown as HTMLElement;

  test("happens once, also when its row is drawn again elsewhere", () => {
    const done: string[] = [];
    let revealed = revealThread(list(done, ["a", "b"]), "a", null);
    revealed = revealThread(list(done, ["b", "a"]), "a", revealed);
    revealed = revealThread(list(done, ["b"]), "a", revealed);
    revealThread(list(done, ["a", "b"]), "a", revealed);
    expect(done).toEqual(["scroll to a"]);
  });

  test("waits for the row of a new thread", () => {
    const done: string[] = [];
    let revealed = revealThread(list(done, ["a"]), "new", "a");
    expect(done).toEqual([]);
    revealed = revealThread(list(done, ["a", "new"]), "new", revealed);
    expect(revealed).toBe("new");
    expect(done).toEqual(["scroll to new"]);
  });

  test("happens again after another view was open", () => {
    const done: string[] = [];
    const revealed = revealThread(list(done, ["a"]), null, "a");
    revealThread(list(done, ["a"]), "a", revealed);
    expect(done).toEqual(["scroll to a"]);
  });
});

describe("the system's Back on a touch screen", () => {
  const nativeWindow = globalThis.window;
  const OLD = "https://code.example.com/?thread=old";
  const NEW = "https://code.example.com/?thread=new";
  let entries: { state: unknown; url: string }[];
  let at: number;
  let arrive: (() => void) | null;
  let back: typeof import("../backButton");
  /** Which addresses the app was asked to open. */
  let shown: string[];

  /** A browser window whose Back takes until `arrive` is called, as a real one takes a moment. */
  class TouchWindow extends EventTarget {
    matchMedia = () => ({ matches: true });
    setTimeout = globalThis.setTimeout;
    clearTimeout = globalThis.clearTimeout;
    location = {
      get href() {
        return entries[at].url;
      },
    };
    history = {
      get state() {
        return entries[at].state;
      },
      pushState: (state: unknown, _: string, url = entries[at].url) => {
        entries = [...entries.slice(0, ++at), { state, url }];
      },
      replaceState: (state: unknown, _: string, url = entries[at].url) => {
        entries[at] = { state, url };
      },
      back: () => {
        arrive = () => {
          at--;
          arrive = null;
          this.dispatchEvent(new Event("popstate"));
        };
      },
    };
  }

  const settle = () => new Promise((resolve) => setTimeout(resolve, 70));
  const urls = () => entries.map(({ url }) => url);

  beforeAll(async () => {
    entries = [{ state: { nbEntry: 0 }, url: OLD }];
    at = 0;
    const touch = new TouchWindow();
    Object.assign(globalThis, { window: touch });
    // A copy of its own: other tests load the same file for a screen without touch, and it asks only once.
    // @ts-ignore The part after the question mark is Bun's, not TypeScript's.
    back = await import("../backButton?touch");
    touch.addEventListener("popstate", () => shown.push(entries[at].url));
    await settle();
  });
  afterAll(() => void Object.assign(globalThis, { window: nativeWindow }));
  beforeEach(async () => {
    entries = [{ state: { nbEntry: 0 }, url: OLD }];
    at = 0;
    arrive = null;
    shown = [];
    const closed = back.closeOnBack(() => {});
    await settle();
    expect(entries.length).toBe(2);
    closed();
  });

  test("a thread that opens at once takes the extra entry", async () => {
    back.openAddress({ nbEntry: 1 }, NEW);
    await settle();
    expect(arrive).toBeNull();
    expect(urls()).toEqual([OLD, NEW]);
  });

  test("a thread made while the extra entry goes away stays open, and Back returns from it", async () => {
    await settle();
    back.openAddress({ nbEntry: 1 }, NEW);
    arrive!();
    await settle();
    expect(urls()).toEqual([OLD, NEW]);
    expect(at).toBe(1);
    expect(shown).toEqual([]);

    window.history.back();
    arrive!();
    expect(shown).toEqual([OLD]);
  });

  test("going back to the first thread meanwhile leaves one entry", async () => {
    await settle();
    back.openAddress({ nbEntry: 1 }, NEW);
    back.keepAddress({ nbEntry: 0 }, `${OLD}&panel=files`);
    arrive!();
    await settle();
    expect(at).toBe(0);
    expect(entries[0]).toEqual({ state: { nbEntry: 0 }, url: `${OLD}&panel=files` });
  });
});

test("a list in use keeps its order, and new rows come where they belong", () => {
  const keep = (now: string, before?: string) => keepOrder([...now], before === undefined ? undefined : [...before], (row) => row).join("");
  expect(keep("dabc")).toBe("dabc");
  expect(keep("dabc", "abcd")).toBe("abcd");
  expect(keep("dac", "abcd")).toBe("acd");
  expect(keep("xdaybcz", "abcd")).toBe("aybcxdz");
  const same = [..."abc"];
  expect(keepOrder(same, ["a", "b", "c"], (row) => row)).toBe(same);
});

test("a list moves with the rows that kept their order, or with the one that was pressed", () => {
  const before = new Map([["a", 0], ["b", 100], ["c", 130], ["d", 160]]);
  // `d` went to the top, so the others are 30 further down.
  const now = new Map([["d", 0], ["a", 30], ["b", 130], ["c", 160]]);
  expect(moveOf(before, now, 90, 200, null)).toBe(30);
  expect(moveOf(before, now, 90, 200, "d")).toBe(-160);
  expect(moveOf(before, new Map([["a", 0]]), 90, 200, null)).toBe(0);
  // `c` and `d` went to the top together. They are most of what is on screen, and still not what to follow.
  expect(moveOf(before, new Map([["c", 0], ["d", 30], ["a", 60], ["b", 160]]), 90, 200, null)).toBe(60);
});

test("the list knows which row was where, and whether one that was on screen moved", () => {
  const places = new Map([["project", 0], ["a", 34], ["b", 80], ["c", 110]]);
  expect(["project", "a", "a", "c"]).toEqual([0, 34, 79, 500].map((y) => rowAt(places, y)!));
  expect(rowAt(places, -5)).toBeNull();
  const before = { places, top: 0 };
  expect(hasMoved(before, { places: new Map(places), top: 0 }, 100)).toBe(false);
  // `c` is below what is on screen.
  expect(hasMoved(before, { places: new Map([["project", 0], ["a", 34], ["b", 80]]), top: 0 }, 100)).toBe(false);
  expect(hasMoved(before, { places: new Map([["project", 0], ["b", 34], ["c", 64]]), top: 0 }, 100)).toBe(true);
  // Everything is 30 further down, and the list was scrolled along with it.
  const lower = new Map([...places].map(([id, y]) => [id, y + 30]));
  expect(hasMoved(before, { places: lower, top: 30 }, 100)).toBe(false);
  expect(hasMoved(before, { places: lower, top: 0 }, 100)).toBe(true);
});
