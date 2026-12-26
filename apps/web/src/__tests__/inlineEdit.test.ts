// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";

// The editor looks at the browser while it loads, and other tests leave only a part of one behind.
const before = globalThis.document;
Object.assign(globalThis, { document: { documentElement: { style: {} } } });
const { cleanStreamingPreview, computeInlineDiff, InlineEditError, streamInlineEdit } = await import("../files/inlineEdit");
Object.assign(globalThis, { document: before });

describe("computeInlineDiff", () => {
  test("returns empty diff when both strings are empty", () => {
    expect(computeInlineDiff("", "")).toEqual([]);
  });

  test("marks all lines as added when original is empty", () => {
    expect(computeInlineDiff("", "alpha\nbeta")).toEqual([
      { kind: "add", text: "alpha", oldLine: null, newLine: 1 },
      { kind: "add", text: "beta", oldLine: null, newLine: 2 },
    ]);
  });

  test("marks all lines as deleted when proposed is empty", () => {
    expect(computeInlineDiff("alpha\nbeta", "")).toEqual([
      { kind: "del", text: "alpha", oldLine: 1, newLine: null },
      { kind: "del", text: "beta", oldLine: 2, newLine: null },
    ]);
  });

  test("marks identical multiline text as context", () => {
    expect(computeInlineDiff("const a = 1;\nconst b = 2;", "const a = 1;\nconst b = 2;")).toEqual([
      { kind: "ctx", text: "const a = 1;", oldLine: 1, newLine: 1 },
      { kind: "ctx", text: "const b = 2;", oldLine: 2, newLine: 2 },
    ]);
  });

  test("computes single-line replacement inside context with accurate line numbers", () => {
    const before = "function add(a: number, b: number) {\n  return a - b;\n}";
    const after = "function add(a: number, b: number) {\n  return a + b;\n}";
    expect(computeInlineDiff(before, after)).toEqual([
      { kind: "ctx", text: "function add(a: number, b: number) {", oldLine: 1, newLine: 1 },
      { kind: "del", text: "  return a - b;", oldLine: 2, newLine: null },
      { kind: "add", text: "  return a + b;", oldLine: null, newLine: 2 },
      { kind: "ctx", text: "}", oldLine: 3, newLine: 3 },
    ]);
  });

  test("handles insertions and separate hunks without losing intermediate context", () => {
    const before = "a\nm\nb";
    const after = "a\nx\nm\nB";
    expect(computeInlineDiff(before, after)).toEqual([
      { kind: "ctx", text: "a", oldLine: 1, newLine: 1 },
      { kind: "add", text: "x", oldLine: null, newLine: 2 },
      { kind: "ctx", text: "m", oldLine: 2, newLine: 3 },
      { kind: "del", text: "b", oldLine: 3, newLine: null },
      { kind: "add", text: "B", oldLine: null, newLine: 4 },
    ]);
  });
});

describe("cleanStreamingPreview", () => {
  test("preserves plain indented code untouched", () => {
    expect(cleanStreamingPreview("  const x = 1;\n  return x;")).toBe("  const x = 1;\n  return x;");
  });

  test("strips complete and incomplete think tags", () => {
    expect(cleanStreamingPreview("<think>reasoning about edit")).toBe("");
    expect(cleanStreamingPreview("<think>step 1</think>\n  return 42;")).toBe("  return 42;");
  });

  test("strips outer markdown code fences while preserving indentation", () => {
    expect(cleanStreamingPreview("```ts")).toBe("");
    expect(cleanStreamingPreview("```ts\n  const x = 1;\n  const y = 2;\n```")).toBe("  const x = 1;\n  const y = 2;");
    expect(cleanStreamingPreview("<think>ok</think>\r\n```rust\r\n    let n = 3;\r\n```")).toBe("    let n = 3;");
  });
});

describe("streamInlineEdit", () => {
  function chunkedStream(chunks: string[]): ReadableStream<Uint8Array> {
    const encoder = new TextEncoder();
    return new ReadableStream<Uint8Array>({
      start(controller) {
        for (const chunk of chunks) {
          controller.enqueue(encoder.encode(chunk));
        }
        controller.close();
      },
    });
  }

  test("parses SSE events across split CRLF/LF chunk boundaries", async () => {
    const originalFetch = globalThis.fetch;
    let capturedUrl = "";
    let capturedBody = "";

    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      capturedUrl = String(input);
      capturedBody = String(init?.body ?? "");
      const body = chunkedStream([
        "event: start\r\ndata: {\"base_sha\":\"abc123\"}\r",
        "\n\r\nevent: delta\ndata: {\"text\":\"const x\"}\n\n",
        "event: delta\r\ndata: {\"text\":\" = 2;\"}\r\n\r\n",
        "event: done\ndata: {\"replacement\":\"const x = 2;\",\"base_sha\":\"abc123\"}\n\n",
      ]);
      return new Response(body, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      });
    }) as unknown as typeof fetch;

    const deltas: string[] = [];
    const dones: { replacement: string }[] = [];
    const errors: string[] = [];

    try {
      await streamInlineEdit(
        {
          project_id: "proj_1",
          thread_id: "thr_1",
          path: "src/app.ts",
          start_line: 4,
          end_line: 4,
          prompt: "set x to 2",
          base_sha: "abc123",
          previous_proposed: "const x = 1;",
          follow_up: "make it 2",
        },
        {
          onDelta: (text) => deltas.push(text),
          onDone: (data) => dones.push(data),
          onError: (msg) => errors.push(msg),
        },
      );
    } finally {
      globalThis.fetch = originalFetch;
    }

    expect(capturedUrl).toBe("/api/files/inline-edit");
    expect(JSON.parse(capturedBody)).toEqual({
      project_id: "proj_1",
      thread_id: "thr_1",
      path: "src/app.ts",
      start_line: 4,
      end_line: 4,
      prompt: "set x to 2",
      base_sha: "abc123",
      previous_proposed: "const x = 1;",
      follow_up: "make it 2",
    });
    expect(deltas).toEqual(["const x", " = 2;"]);
    expect(dones).toEqual([{ replacement: "const x = 2;", base_sha: "abc123" }]);
    expect(errors).toEqual([]);
  });

  test("forwards SSE error events", async () => {
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async () =>
      new Response(chunkedStream(['event: error\ndata: {"error":"Provider timed out"}\n\n']), {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      })) as unknown as typeof fetch;

    const errors: string[] = [];
    try {
      await streamInlineEdit(
        {
          project_id: "proj_1",
          path: "src/app.ts",
          start_line: 1,
          end_line: 1,
          prompt: "fix",
          base_sha: "sha1",
        },
        { onDelta() {}, onDone() {}, onError: (msg) => errors.push(msg) },
      );
    } finally {
      globalThis.fetch = originalFetch;
    }

    expect(errors).toEqual(["Provider timed out"]);
  });

  test("says so when the file changed meanwhile", async () => {
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          error: "File modified on disk",
          changed: true,
          current_version: "sha_new",
        }),
        { status: 409, headers: { "Content-Type": "application/json" } },
      )) as unknown as typeof fetch;

    let caught: unknown = null;
    try {
      await streamInlineEdit(
        {
          project_id: "proj_1",
          path: "src/app.ts",
          start_line: 1,
          end_line: 2,
          prompt: "refactor",
          base_sha: "sha_old",
        },
        { onDelta() {}, onDone() {}, onError() {} },
      );
    } catch (err) {
      caught = err;
    } finally {
      globalThis.fetch = originalFetch;
    }

    expect(caught).toBeInstanceOf(InlineEditError);
    expect(caught).toMatchObject({ stale: true, message: "File modified on disk" });
  });
});
