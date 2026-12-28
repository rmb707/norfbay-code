// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { LiveNews } from "../liveNews";
import { argument, classifyTool, toolTarget, type WorkToolStep } from "../workLog";

test("LiveNews bounds internal maps under 2000+ subagent churn", () => {
  const news = new LiveNews();
  for (let i = 0; i < 2200; i++) {
    news.helper(`lane_${i}`, i + 1, `Working ${i}`);
  }
  for (let i = 0; i < 800; i++) {
    news.thread(`thr_${i}`, i + 1, "working", `Step ${i}`);
  }
  for (let i = 0; i < 400; i++) {
    news.folder(`/repo/${i}`, i + 1, { lines_added: i, lines_deleted: 0, changed_files: 1 });
  }
  // Oldest evicted, newest retained
  expect(news.helper("lane_2199", 3000, "Still running")).toBe(true);
  expect(news.helper("lane_0", 3001, "Re-added")).toBe(false);
});

test("workLog cached argument parsing stays accurate across 1000 unique payloads", () => {
  for (let i = 0; i < 1000; i++) {
    const step: WorkToolStep = {
      id: `tc_${i}`,
      name: "read_file",
      arguments: JSON.stringify({ path: `/project/src/file_${i}.ts` }),
    };
    expect(classifyTool(step)).toBe("read");
    expect(argument(step, ["path"])).toBe(`/project/src/file_${i}.ts`);
    expect(toolTarget(step, "read")).toBe(`src/file_${i}.ts`);
  }
  // Truncated/invalid JSON fallback still works without throwing
  const malformed: WorkToolStep = {
    id: "bad",
    name: "Bash",
    arguments: '{"command":"cargo test --workspace',
  };
  expect(argument(malformed, ["command"])).toBe("cargo test --workspace");
});
