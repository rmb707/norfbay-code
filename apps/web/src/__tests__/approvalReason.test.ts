// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

// What shows a change asks the browser about this when it loads.
Object.assign(globalThis, { CSS: { supports: () => false } });
const { ApprovalReason, approvedCall } = await import("../components/ApprovalReason");

const drawn = (text: string) => renderToStaticMarkup(createElement(ApprovalReason, { text }));
const codes = (text: string) => [...drawn(text).matchAll(/<code[^>]*>(.*?)<\/code>/g)].map((found) => found[1]);

describe("why an agent waits", () => {
  test("the command and the program are code, without backticks", () => {
    const text = "Wants to run `npm install left-pad`. It needs your approval because `npm` may change something.";
    expect(codes(text)).toEqual(["npm install left-pad", "npm"]);
    expect(drawn(text)).not.toContain("`");
  });
  test("a command keeps its own backticks", () => {
    expect(codes("Wants to run `echo `date``. It needs your approval because it uploads commits.")).toEqual(["echo `date`"]);
  });
  test("an approval is told without its number", () => {
    const sent = "[Owner approved `run_shell` (call_digest `ab12`): Wants to run `git push`. It needs your approval because it uploads commits.]\nProceed immediately — execute the approved action and complete your task.";
    expect(approvedCall(sent)).toBe("You approved: run `git push`");
    expect(approvedCall("Please push it")).toBeUndefined();
  });
  test("what is written stands below the reason, with its own backticks", () => {
    const text = "Wants to change `run.sh` and run `sh run.sh`. It needs your approval because somebody else asked for this work.\n\n-echo `date`\n+echo `id`\n… 4000 characters in all";
    expect(codes(text)).toEqual(["run.sh", "sh run.sh"]);
    const shown = drawn(text);
    for (const part of ["data-proposed-change", "echo `date`", "echo `id`", "… 4000 characters in all"]) expect(shown).toContain(part);
    const sent = `[Owner approved \`edit_file\` (call_digest \`ab12\`): ${text}]\nProceed immediately — execute the approved action and complete your task.`;
    expect(approvedCall(sent)).toBe("You approved: change `run.sh` and run `sh run.sh`");
  });
});
