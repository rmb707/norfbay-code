// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import {
  findingsForLine,
  nextFindingIndex,
  normalizePath,
  sortFindings,
  summarizeReviewFindings,
  type ReviewFinding,
} from "../review/aiReview";

function makeFinding(overrides: Partial<ReviewFinding> = {}): ReviewFinding {
  return {
    id: overrides.id ?? "f-1",
    review_id: "r-1",
    project_id: "p-1",
    head_sha: "abc123",
    fingerprint: overrides.fingerprint ?? "fp-1",
    file: overrides.file ?? "src/app.ts",
    start_line: overrides.start_line ?? 10,
    end_line: overrides.end_line ?? 10,
    severity: overrides.severity ?? "high",
    category: overrides.category ?? "bug",
    confidence: overrides.confidence ?? 0.9,
    title: overrides.title ?? "Issue",
    explanation: overrides.explanation ?? "Details",
    suggested_patch: overrides.suggested_patch ?? null,
    status: overrides.status ?? "open",
    pr_url: overrides.pr_url ?? null,
    posted_at: overrides.posted_at ?? null,
    created_at: "2026-12-24T00:00:00Z",
    updated_at: "2026-12-24T00:00:00Z",
  };
}

describe("summarizeReviewFindings", () => {
  test("says whether nothing was found or nothing is open", () => {
    expect(summarizeReviewFindings([])).toBe("No issues found");
    expect(summarizeReviewFindings([makeFinding({ status: "dismissed" })])).toBe("No open issues");
    expect(summarizeReviewFindings([makeFinding({ status: "fixed" })], 2)).toBe("No open issues");
  });

  test("formats mixed open counts and filtered nits", () => {
    const findings = [
      makeFinding({ id: "1", category: "bug" }),
      makeFinding({ id: "2", category: "bug" }),
      makeFinding({ id: "3", category: "security" }),
    ];
    expect(summarizeReviewFindings(findings, 0)).toBe("2 bugs · 1 security · 0 nits");
    expect(summarizeReviewFindings(findings, 1)).toBe("2 bugs · 1 security · 1 nit");
  });

  test("ignores dismissed findings and uses singular labels", () => {
    const findings = [
      makeFinding({ id: "1", category: "bug", status: "open" }),
      makeFinding({ id: "2", category: "bug", status: "dismissed" }),
      makeFinding({ id: "3", category: "security", status: "open" }),
    ];
    expect(summarizeReviewFindings(findings, 1)).toBe("1 bug · 1 security · 1 nit");
  });
});

describe("sortFindings", () => {
  test("orders by severity, then normalized file path, then start_line", () => {
    const input = [
      makeFinding({ id: "low", severity: "low", file: "a.ts", start_line: 1, end_line: 1 }),
      makeFinding({ id: "med-b", severity: "medium", file: "b.ts", start_line: 2, end_line: 2 }),
      makeFinding({ id: "high-later", severity: "high", file: "src/z.ts", start_line: 20, end_line: 20 }),
      makeFinding({ id: "high-line5", severity: "high", file: "./src/a.ts", start_line: 5, end_line: 5 }),
      makeFinding({ id: "high-line2", severity: "high", file: "src/a.ts", start_line: 2, end_line: 2 }),
      makeFinding({ id: "crit", severity: "critical", file: "z.ts", start_line: 99, end_line: 99 }),
    ];
    expect(sortFindings(input).map((item) => item.id)).toEqual([
      "crit",
      "high-line2",
      "high-line5",
      "high-later",
      "med-b",
      "low",
    ]);
    // Must not mutate original array.
    expect(input[0].id).toBe("low");
  });
});

describe("nextFindingIndex", () => {
  test("returns -1 when total is zero", () => {
    expect(nextFindingIndex(0, 0, 1)).toBe(-1);
    expect(nextFindingIndex(-1, 0, -1)).toBe(-1);
  });

  test("wraps forward and backward cleanly", () => {
    expect(nextFindingIndex(-1, 3, 1)).toBe(0);
    expect(nextFindingIndex(-1, 3, -1)).toBe(2);
    expect(nextFindingIndex(0, 3, 1)).toBe(1);
    expect(nextFindingIndex(2, 3, 1)).toBe(0);
    expect(nextFindingIndex(0, 3, -1)).toBe(2);
    expect(nextFindingIndex(1, 3, -1)).toBe(0);
    expect(nextFindingIndex(0, 1, 1)).toBe(0);
    expect(nextFindingIndex(0, 1, -1)).toBe(0);
  });
});

describe("findingsForLine", () => {
  test("matches end_line with ./ normalization and ignores other files", () => {
    const findings = [
      makeFinding({ id: "hit-1", file: "./src/app.ts", start_line: 8, end_line: 12 }),
      makeFinding({ id: "hit-2", file: "src/app.ts", start_line: 12, end_line: 12 }),
      makeFinding({ id: "other-line", file: "src/app.ts", start_line: 10, end_line: 14 }),
      makeFinding({ id: "other-file", file: "src/other.ts", start_line: 12, end_line: 12 }),
    ];
    expect(normalizePath("./src/app.ts")).toBe("src/app.ts");
    expect(findingsForLine(findings, "src/app.ts", 12).map((item) => item.id)).toEqual(["hit-1", "hit-2"]);
    expect(findingsForLine(findings, "./src/app.ts", 12).map((item) => item.id)).toEqual(["hit-1", "hit-2"]);
    expect(findingsForLine(findings, "src/app.ts", 8)).toEqual([]);
  });
});
