// @ts-ignore
import { expect, test } from "bun:test";
import { inOrder, moveTab, opensBehind } from "../browser/tabOrder";

const tab = (session_id: string, at: number, by_person = true) => ({ session_id, created_at: `2026-01-01T00:00:0${at}Z`, by_person });
const ids = (tabs: Array<{ session_id: string }>) => tabs.map((one) => one.session_id).join("");

test("tabs stay where someone put them, and new ones find their place", () => {
  const [a, b, c] = [tab("a", 1), tab("b", 2), tab("c", 3)];
  expect(ids(inOrder([c, a, b]))).toBe("abc");
  moveTab("a", "c");
  expect(ids(inOrder([a, b, c]))).toBe("bca");
  moveTab("a", "b");
  expect(ids(inOrder([a, b, c]))).toBe("abc");
  moveTab("a", "gone");
  expect(ids(inOrder([a, b, c]))).toBe("abc");

  // Links go behind their page, one after the other. What an agent opens meanwhile doesn't.
  opensBehind("a");
  const [d, e, f] = [tab("d", 4), tab("e", 5), tab("f", 6, false)];
  expect(ids(inOrder([a, b, c, d]))).toBe("adbc");
  opensBehind("a");
  expect(ids(inOrder([a, b, c, d, e, f]))).toBe("adebcf");
  opensBehind(null);
  expect(ids(inOrder([a, b, c, d, e, f, tab("g", 7)]))).toBe("adebcfg");
  expect(ids(inOrder([b, f]))).toBe("bf");
});
