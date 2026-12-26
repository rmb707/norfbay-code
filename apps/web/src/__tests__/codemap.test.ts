// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import { BOX, filterNodes, layoutMap } from "../components/codemapLayout";
import { emptyWords, filterDiagnostics } from "../files/problems";
import type { CodemapEdge, CodemapNode, DiagnosticsSnapshot, LspDiagnostic, LspServerStatus } from "../files/codeApi";

const node = (overrides: Partial<CodemapNode> & { id: string }): CodemapNode => ({
  is_folder: false,
  label: overrides.id,
  module: "src",
  language: "typescript",
  symbol_count: 2,
  key_symbols: [],
  file_count: 1,
  incoming_count: 0,
  outgoing_count: 0,
  error_count: 0,
  warning_count: 0,
  ...overrides,
});

const diag = (overrides: Partial<LspDiagnostic> & { message: string }): LspDiagnostic => ({
  file: "src/app.ts",
  line: 10,
  column: 2,
  end_line: 10,
  end_column: 8,
  severity: "error",
  code: null,
  source: null,
  ...overrides,
});

const edge = (from: string, to: string): CodemapEdge => ({ from, to, kind: "import", weight: 1 });

test("the map is searched by path and by what the files define", () => {
  const nodes = [node({ id: "src/auth.ts", key_symbols: ["signToken"] }), node({ id: "crates/core/db.rs", key_symbols: ["openPool"] })];
  const found = (query: string) => filterNodes(nodes, query).map((one) => one.id);
  expect(found("  ")).toHaveLength(2);
  expect(found("AUTH")).toEqual(["src/auth.ts"]);
  expect(found("crates/core")).toEqual(["crates/core/db.rs"]);
  expect(found("signtoken")).toEqual(["src/auth.ts"]);
  expect(found("missing")).toEqual([]);
});

describe("the layout of the map", () => {
  test("nothing takes no room", () => {
    expect(layoutMap([], [])).toEqual({ width: 0, height: 0, boxes: new Map() });
  });

  test("what is used is to the right of what uses it", () => {
    const edges = [edge("A", "B"), edge("B", "C"), edge("A", "A"), edge("A", "missing")];
    const { boxes } = layoutMap([node({ id: "C" }), node({ id: "B" }), node({ id: "A" })], edges);
    expect(boxes.get("A")!.x).toBeLessThan(boxes.get("B")!.x);
    expect(boxes.get("B")!.x).toBeLessThan(boxes.get("C")!.x);
  });

  test("circles end, and no two boxes overlap", () => {
    const ids = Array.from({ length: 40 }, (_, at) => `n${at}`);
    const edges = ids.slice(0, 20).flatMap((id, at) => [edge(id, ids[(at + 1) % 20]), edge(id, ids[(at + 7) % 20])]);
    const { width, height, boxes } = layoutMap(ids.map((id) => node({ id })), edges);
    const all = [...boxes.values()];
    expect(all).toHaveLength(40);
    for (const [at, a] of all.entries()) {
      expect(a.x + BOX.width).toBeLessThanOrEqual(width);
      expect(a.y + BOX.height).toBeLessThanOrEqual(height);
      for (const b of all.slice(at + 1)) expect(Math.abs(a.x - b.x) >= BOX.width || Math.abs(a.y - b.y) >= BOX.height).toBe(true);
    }
  });
});

test("problems are filtered by how bad they are", () => {
  const items = [diag({ severity: "error", message: "a" }), diag({ severity: "warning", message: "b" }), diag({ severity: "info", message: "c" })];
  expect(filterDiagnostics(items, "all")).toHaveLength(3);
  expect(filterDiagnostics(items, "error").map((one) => one.message)).toEqual(["a"]);
  expect(filterDiagnostics(items, "warning").map((one) => one.message)).toEqual(["b"]);
});

test("an empty list is good news only when a server has looked", () => {
  const words = (...states: LspServerStatus["state"][]) =>
    emptyWords({ servers: states.map((state) => ({ language: "rust", server: "x", state, detail: null })) } as unknown as DiagnosticsSnapshot);
  expect(words("ready", "unavailable")).toBe("No problems found.");
  expect(words("ready", "working")).toBe("Still looking…");
  for (const state of ["unavailable", "blocked", "failed"] as const) expect(words(state)).toBe("Nothing was checked.");
  expect(words()).toBe("No files here that can be checked.");
});
