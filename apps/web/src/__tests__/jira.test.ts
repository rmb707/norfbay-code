// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import { fromWiki } from "../jira/jira";

describe("Jira's marks as Markdown", () => {
  test("headings, lists, bold and links", () => {
    expect(fromWiki("h2. Steps\r\n# Open *it*\n** then [docs|https://a.example/x]\n- see [https://b.example]")).toBe("## Steps\n1. Open **it**\n   - then [docs](https://a.example/x)\n- see <https://b.example>");
  });
  test("nothing in code is a mark", () => {
    expect(fromWiki("Run {{a *b* c}}\n{code:js|title=x}\nh1. *no*\n{code}")).toBe("Run `a *b* c`\n\n```js\nh1. *no*\n```\n");
    expect(fromWiki("{noformat}\n```\n{noformat}")).toContain("````\n```\n````");
  });
  test("ordinary text stays as it is", () => {
    const plain = "2 * 3 * 4, [x], {a}, snake_case and [run|javascript:alert(1)]";
    expect(fromWiki(plain)).toBe(plain);
  });
});
