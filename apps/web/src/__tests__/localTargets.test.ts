// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { parseLocalTarget } from "../files/localTarget";

test("a link leads to files of the project and not to another computer", () => {
  expect(parseLocalTarget("src/a%20b.ts:12", "/shop")).toEqual({ path: "/shop/src/a b.ts", lineStart: 12, lineEnd: 12 });
  expect(parseLocalTarget("file:///shop/a.png", "/shop")?.path).toBe("/shop/a.png");
  expect(parseLocalTarget("C:\\media\\a.png", "C:\\shop")?.path).toBe("C:\\media\\a.png");
  expect(parseLocalTarget("file:///C:/shop/a.ts#L3", "C:\\shop")).toEqual({ path: "C:/shop/a.ts", lineStart: 3, lineEnd: 3 });
  expect(parseLocalTarget("mailto:a@example.com", "/shop")).toBeNull();
  const share = ["//evil/share/a.png", "%2F%2Fevil/share/a.png", "/%2Fevil/share/a.png", "/\\evil/share/a.png", "%5C%5Cevil%5Cshare%5Ca.png"];
  for (const href of [...share, "file:////evil/share/a.png"]) expect(parseLocalTarget(href, "/shop")).toBeNull();
});
