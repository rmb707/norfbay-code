// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
// @ts-ignore Bun provides this module, too.
import { readFileSync } from "node:fs";

const file = (path: string) => readFileSync(new URL(`../../${path}`, import.meta.url));
const read = (path: string): string => file(path).toString("utf8");

test("the tab shows the same NB logo as the app", () => {
  const drawing = (path: string) => read(path).match(/\sd="(M24 [^"]+)"/)?.[1];
  const logo = drawing("src/components/NBCodeLogo.tsx");
  expect(logo).toBeTruthy();
  expect(drawing("public/favicon.svg")).toBe(logo!);
  // Letters of a font look different on every computer.
  expect(read("public/favicon.svg")).not.toContain("<text");
});

test("every icon that the page names is there", () => {
  const icons = [...read("index.html").matchAll(/<link rel="(?:icon|apple-touch-icon)" href="\/([^"]+)"/g)].map(([, name]) => name);
  expect(icons).toEqual(["favicon.ico", "favicon.svg", "apple-touch-icon.png"]);
  for (const name of icons) expect(file(`public/${name}`).length).toBeGreaterThan(500);
});
