// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import { flattenHunks, hunkKeys, nextHunkIndex, nextUnreviewedHunk, textOfPart, type HunkRef } from "../changes/hunkReview";
import type { FilePatch } from "../changes/changes";
import type { ChangedFile, DiffHunk } from "../types";

function makeFile(path: string, overrides: Partial<ChangedFile> = {}): ChangedFile {
  return {
    path,
    old_path: null,
    status: "M",
    staged: false,
    unstaged: true,
    conflict: false,
    binary: false,
    additions: 1,
    deletions: 1,
    ...overrides,
  };
}

function makeHunk(hunkIndex: number, header: string, patchBody: string, staged = false): DiffHunk {
  return {
    hunk_index: hunkIndex,
    header,
    staged,
    patch_text: `diff --git a/file b/file\n--- a/file\n+++ b/file\n${header}\n${patchBody}`,
  };
}

describe("hunkKeys", () => {
  const body = " const a = 1;\n-const b = 2;\n+const b = 3;\n";
  const part = makeHunk(0, "@@ -10,3 +10,3 @@", body);
  const [key] = hunkKeys("src/a.ts", [part]);

  test("a part stays the same one when it moves or is staged", () => {
    expect(hunkKeys("src/a.ts", [makeHunk(0, "@@ -22,3 +20,3 @@", body, true)])).toEqual([key]);
  });

  test("and is another one in another file or with another change", () => {
    expect(hunkKeys("src/b.ts", [part])).not.toEqual([key]);
    expect(hunkKeys("src/a.ts", [makeHunk(0, "@@ -10,3 +10,3 @@", body.replace("3", "4"))])).not.toEqual([key]);
  });

  test("the same change twice in a file are two parts", () => {
    const keys = hunkKeys("src/a.ts", [part, makeHunk(1, "@@ -40,3 +40,3 @@", body)]);
    expect(keys[0]).toBe(key);
    expect(keys[1]).not.toBe(key);
  });
});

describe("hunk navigation and progress", () => {
  const h1 = makeHunk(0, "@@ -1,2 +1,2 @@", " a\n-b\n+c\n");
  const h2 = makeHunk(1, "@@ -10,2 +10,2 @@", " x\n-y\n+z\n");
  const h3 = makeHunk(0, "@@ -5,2 +5,2 @@", " m\n-n\n+o\n", true);
  const bad = makeHunk(1, "@@ -20,1 +20,1 @@", " \uFFFD\n");

  const files = [
    makeFile("src/a.ts"),
    makeFile("src/bin.png", { binary: true }),
    makeFile("src/conflict.ts", { conflict: true }),
    makeFile("src/b.ts"),
  ];
  const patches: Record<string, FilePatch> = {
    "src/a.ts": { patch: "", hunks: [h1, h2], binary: false, truncated: false },
    "src/b.ts": { patch: "", hunks: [h3, bad], binary: false, truncated: false },
  };
  const hunks: HunkRef[] = flattenHunks(files, (path) => patches[path]);

  test("flattenHunks preserves order and skips binary, conflict, and replacement-char hunks", () => {
    expect(hunks.map((ref) => [ref.filePath, ref.section])).toEqual([
      ["src/a.ts", 0],
      ["src/a.ts", 1],
      ["src/b.ts", 0],
    ]);
  });

  test("nextHunkIndex wraps cleanly forward and backward", () => {
    expect(nextHunkIndex([], null, 1)).toBe(-1);
    expect(nextHunkIndex(hunks, null, 1)).toBe(0);
    expect(nextHunkIndex(hunks, null, -1)).toBe(2);
    expect(nextHunkIndex(hunks, hunks[0].key, 1)).toBe(1);
    expect(nextHunkIndex(hunks, hunks[2].key, 1)).toBe(0);
    expect(nextHunkIndex(hunks, hunks[0].key, -1)).toBe(2);
    expect(nextHunkIndex(hunks, "missing", 1)).toBe(0);
  });

  test("nextUnreviewedHunk wraps from afterKey and returns null when all reviewed", () => {
    expect(nextUnreviewedHunk([], new Set(), "gone")).toBeNull();
    expect(nextUnreviewedHunk(hunks.slice(0, 1), new Set(), hunks[0].key)).toBeNull();
    expect(nextUnreviewedHunk(hunks, new Set([hunks[1].key]), hunks[0].key)?.key).toBe(hunks[2].key);
    expect(nextUnreviewedHunk(hunks, new Set([hunks[1].key, hunks[2].key]), hunks[1].key)?.key).toBe(hunks[0].key);
    expect(nextUnreviewedHunk(hunks, new Set(hunks.map((h) => h.key)), hunks[0].key)).toBeNull();
  });

  test("the text of a part is what it adds, or else what it takes away", () => {
    const head = "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n";
    expect(textOfPart(`${head}@@ -1,3 +1,4 @@\n one\n-two\n+  2\n++x;\n three\n`)).toBe("  2\n+x;");
    expect(textOfPart(`${head}@@ -1,3 +1,1 @@\n one\n-two\n-three\n`)).toBe("-two\n-three");
  });
});
