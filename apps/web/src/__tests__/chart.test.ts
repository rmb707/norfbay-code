// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { amount, parts, readChart, scale, written, type Chart } from "../visuals/chart";

const read = (spec: unknown) => readChart(typeof spec === "string" ? spec : JSON.stringify(spec)) as Chart;

test("the ways agents write a chart all give the same one", () => {
  const plain = read({ type: "bar", title: "Build time", unit: "s", labels: ["core", "daemon"], values: [41, 212] });
  expect(plain).toMatchObject({ form: "bar", title: "Build time", labels: ["core", "daemon"], stacked: false });
  expect(plain.series).toEqual([{ name: "Build time", values: [41, 212] }]);
  const others = [
    { type: "horizontalBar", title: "Build time", items: [{ label: "core", value: 41 }, { label: "daemon", value: "212" }] },
    { type: "bar_chart", title: "Build time", data: [{ name: "core", value: 41 }, { name: "daemon", count: 212 }] },
    { type: "bar", title: "Build time", data: { labels: ["core", "daemon"], datasets: [{ label: "Build time", data: [41, 212] }] } },
    '{"type":"bar","title":"Build time","labels":["core","daemon",],"values":[41,212,],}',
  ];
  for (const spec of others) expect(read(spec).series).toEqual(plain.series);
});

test("a chart that would show something wrong is not drawn", () => {
  const wrong: Array<[unknown, RegExp]> = [
    ["{type: bar}", /not valid JSON/], ["[1,2]", /one JSON object/], [{ values: [1] }, /its type/], [{ type: "radar", values: [1] }, /“radar”/],
    [{ type: "bar", labels: ["a"], values: [null] }, /no numbers/], [{ type: "bar", items: [{ label: "a", value: 1 }, { label: "b", value: "many" }] }, /1 of its 2 values/],
    [{ type: "share", items: [{ label: "a", value: -1 }] }, /less than nothing/], [{ type: "line", labels: ["a"], series: Array.from({ length: 9 }, () => ({ values: [1] })) }, /9 series/],
  ];
  for (const [spec, why] of wrong) expect(read(spec) as unknown as string).toMatch(why);
});

test("a number that is missing stays missing", () => {
  expect(read({ type: "line", labels: ["a", "b", "c"], series: [{ name: "x", values: [1, null] }] }).series[0].values).toEqual([1, null, null]);
});

test("numbers are read and written with their unit", () => {
  expect(["1,284", "42%", "$3.50", "-7", "many", "", null].map(amount)).toEqual([1284, 42, 3.5, -7, null, null, null]);
  expect(written(3.5, "$")).toBe("$3.5");
  expect(written(42, "%")).toBe("42%");
  expect(written(-1284, "ms")).toBe("−1,284 ms");
  expect(written(1_250_000, "", true)).toBe("1.3M");
});

test("bars start at zero, and lines may start where they are", () => {
  expect(scale([41, 212])).toEqual([0, 50, 100, 150, 200, 250]);
  expect(scale([-30, 60])[0]).toBeLessThan(0);
  expect(scale([95.1, 96.3], true)[0]).toBeGreaterThan(90);
  expect(scale([5, 96], true)[0]).toBe(0);
  expect(scale([7, 7], true)[0]).toBe(0);
  expect(scale([0, 0])).toEqual([0, 1]);
});

test("the smallest parts of a whole are counted as one", () => {
  const all = Array.from({ length: 9 }, (_, i) => ({ label: `p${i}`, value: i + 1 }));
  expect(parts(all).map((it) => it.value)).toEqual([9, 8, 7, 6, 5, 10]);
  expect(parts(all).at(-1)!.label).toBe("4 others");
});
