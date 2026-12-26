// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { bareCommand, CodeText, PlanField } from "../components/PlanText";

const drawn = (text: string) => renderToStaticMarkup(createElement(CodeText, { text }));
const codes = (html: string) => [...html.matchAll(/<code[^>]*>(.*?)<\/code>/g)].map((found) => found[1]);

describe("the text of a plan", () => {
  test("files in backticks are code, without the backticks", () => {
    const html = drawn("Move `src/a.ts` to `src/b.ts` and test it");
    expect(codes(html)).toEqual(["src/a.ts", "src/b.ts"]);
    expect(html).not.toContain("`");
  });
  test("a backtick without a partner stays", () => {
    expect(drawn("Escape the ` sign")).toBe("Escape the ` sign");
    expect(codes(drawn("Escape the ` sign in `a.ts"))).toEqual([" sign in "]);
  });
  test("a check loses its backticks only when they hold all of it", () => {
    expect(bareCommand("`bun test`")).toBe("bun test");
    expect(bareCommand("cargo test")).toBe("cargo test");
    expect(bareCommand("Run `bun test` and `tsc`")).toBe("Run `bun test` and `tsc`");
    expect(bareCommand("`bun test` and `tsc`")).toBe("`bun test` and `tsc`");
  });
  test("a field shows code and keeps what was written for who types in it", () => {
    const nothing = () => {};
    const html = renderToStaticMarkup(createElement(PlanField, { value: "Edit `a.ts`", label: "Step 1", disabled: false, className: "", onChange: nothing, onLeave: nothing }));
    expect(codes(html)).toEqual(["a.ts"]);
    expect(/<textarea[^>]*>([^<]*)</.exec(html)?.[1]).toBe("Edit `a.ts`");
  });
});
