// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { rememberIcon } from "../browser/SiteIcon";

test("evicts oldest cached site icons beyond the cap and revokes their blob URLs", async () => {
  const cache = new Map<string, Promise<string>>();
  const revoked: string[] = [];
  rememberIcon(cache, "a", Promise.resolve("blob:a"), 2, (u) => revoked.push(u));
  rememberIcon(cache, "b", Promise.resolve("blob:b"), 2, (u) => revoked.push(u));
  rememberIcon(cache, "c", Promise.resolve("blob:c"), 2, (u) => revoked.push(u));
  await Promise.resolve();
  expect([...cache.keys()]).toEqual(["b", "c"]);
  expect(revoked).toEqual(["blob:a"]);
});

test("does not revoke empty or non-blob icon URLs on eviction", async () => {
  const cache = new Map<string, Promise<string>>();
  const revoked: string[] = [];
  rememberIcon(cache, "empty", Promise.resolve(""), 1, (u) => revoked.push(u));
  rememberIcon(cache, "data", Promise.resolve("data:image/png;base64,AA=="), 1, (u) => revoked.push(u));
  rememberIcon(cache, "next", Promise.resolve("blob:next"), 1, (u) => revoked.push(u));
  await Promise.resolve();
  expect([...cache.keys()]).toEqual(["next"]);
  expect(revoked).toEqual([]);
});
