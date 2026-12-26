// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { afterAll, expect, test } from "bun:test";
import { keepTabInView } from "../tabKeys";

const before = { document: globalThis.document, requestAnimationFrame: globalThis.requestAnimationFrame, ResizeObserver: globalThis.ResizeObserver };
afterAll(() => void Object.assign(globalThis, before));

test("the open tab is scrolled into view whenever the row changes its size, and only as far as needed", () => {
  const asked: unknown[] = [];
  let resized = () => {};
  let watched = 0;
  const ResizeObserver = class {
    constructor(changed: () => void) {
      resized = changed;
    }
    observe() {
      watched += 1;
    }
    disconnect() {
      watched -= 1;
    }
  };
  Object.assign(globalThis, { ResizeObserver });
  const tab = { scrollIntoView: (options: unknown) => asked.push(options) };
  const heard = new Set<string>();
  const row = (found: (selector: string) => unknown) => ({
    querySelector: found,
    dataset: {} as Record<string, string>,
    ...{ scrollLeft: 0, clientWidth: 300, scrollWidth: 400 },
    addEventListener: (name: string) => heard.add(name),
    removeEventListener: (name: string) => heard.delete(name),
  });
  const list = row((selector) => (selector.includes('aria-selected="true"') ? tab : null));
  const stop = keepTabInView(list as unknown as HTMLElement);
  resized();
  expect(list.dataset.more).toBe("right");
  list.scrollLeft = 50;
  resized();
  expect(list.dataset.more).toBe("left right");
  expect(asked).toEqual(Array(2).fill({ block: "nearest", inline: "nearest" }));
  stop?.();
  expect([watched, heard.size]).toEqual([0, 0]);
  const roomy = { ...row(() => null), scrollWidth: 300 };
  keepTabInView(roomy as unknown as HTMLElement);
  resized();
  expect(keepTabInView(null)).toBeUndefined();
  expect([asked.length, roomy.dataset.more]).toEqual([2, ""]);
});
