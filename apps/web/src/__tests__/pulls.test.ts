// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { landingThread } from "../deepLinks";
import type { ThreadTreeNode } from "../types";

// The menus ask once, while they load, what kind of screen this is.
Object.assign(globalThis, {
  window: { matchMedia: () => ({ matches: false }), addEventListener() {} },
  document: { addEventListener() {} },
});
const { pickedPullIn } = await import("../pulls/pulls");

const url = "https://github.com/acme/site/pull/42";
const threads = [{ thread: { id: "latest", updated_at: "2026-01-01T00:00:00Z" }, live_status: "idle", lanes: [] }] as unknown as ThreadTreeNode[];

test("a pull request of another project is shown in the thread its project opens at", () => {
  const opened = landingThread(threads, false)?.id ?? null;
  expect(pickedPullIn({ url, projectId: "other", threadId: opened }, "other", "latest")).toBe(url);
});

test("and on its start page when it opens there", () => {
  const opened = landingThread(threads, true)?.id ?? null;
  expect(pickedPullIn({ url, projectId: "other", threadId: opened }, "other", null)).toBe(url);
});

test("it stays where it was picked", () => {
  const picked = { url, projectId: "other", threadId: null };
  expect(pickedPullIn(picked, "other", "latest")).toBeNull();
  expect(pickedPullIn(picked, "here", null)).toBeNull();
  expect(pickedPullIn(null, "here", null)).toBeNull();
});
