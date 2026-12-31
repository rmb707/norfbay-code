// What an agent says on the way to its answer is a log of its work, in order with its steps. The reply is the answer.
import { chmodSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { countOlder, describeSteps, replyParts, workSections } from "../../src/workLog.ts";

export const options = { projects: 1, threads: 4, messages: 0 };

/** Claude Code: it writes piece by piece, then sends each block again as a whole. It pauses before each step until `go.N` is there.
 *  Asked for long work it takes 150 steps, with a note before every second one. */
const claude = (dir, picture) => `
const { existsSync } = require("node:fs");
const out = (line) => console.log(JSON.stringify({ session_id: "s", parent_tool_use_id: null, ...line }));
const event = (event) => out({ type: "stream_event", event });
const go = (n) => new Promise((done) => { const look = () => (existsSync("${dir}/go." + n) ? done() : setTimeout(look, 20)); look(); });
const whole = (id, block) => out({ type: "assistant", message: { id, content: [block] } });
const says = (id, text) => {
  event({ type: "content_block_start", content_block: { type: "text", text: "" } });
  for (const piece of text.match(/\\S+\\s*/g)) event({ type: "content_block_delta", delta: { type: "text_delta", text: piece } });
  whole(id, { type: "text", text });
};
const thinks = (id, thinking) => {
  event({ type: "content_block_start", content_block: { type: "thinking", thinking: "" } });
  event({ type: "content_block_delta", delta: { type: "thinking_delta", thinking } });
  whole(id, { type: "thinking", thinking });
};
const uses = (id, name, input) => {
  event({ type: "content_block_start", content_block: { type: "tool_use", id: "t" + id, name, input: {} } });
  whole(id, { type: "tool_use", id: "t" + id, name, input });
};
const used = (id) => out({ type: "user", message: { content: [{ type: "tool_result", tool_use_id: "t" + id, content: "ok" }] } });
const message = (id) => event({ type: "message_start", message: { id } });
const end = () => { out({ type: "result", subtype: "success", is_error: false, result: "" }); process.exit(0); };
process.stdin.once("data", async (prompt) => {
  out({ type: "system", subtype: "init" });
  if (String(prompt).includes("long work")) {
    for (let i = 1; i <= 150; i++) {
      message("l" + i);
      if (i % 2) says("l" + i, "Now part " + i + ".");
      uses("l" + i, i % 3 ? "Bash" : "Read", i % 3 ? { command: "echo " + i } : { file_path: "/p/" + i + ".txt" });
      used("l" + i);
    }
    await go(4);
    message("l"); says("l", "All parts are done.");
    end();
  }
  message("1"); says("1", "I'll look at the date first."); await go(1); uses("1", "Bash", { command: "date" }); await go(2); used("1");
  message("2"); says("2", "This is the page now:\\n\\n![The page](${picture})"); uses("2", "Bash", { command: "ls" }); used("2");
  message("3"); thinks("3", "The page is fine."); says("3", "Now the folder and its files."); uses("3", "Bash", { command: "ls -a" }); await go(3); used("3");
  message("4"); says("4", "Both checks passed."); uses("4", "TodoWrite", { todos: [{ content: "Check", status: "completed" }] }); used("4");
  end();
});`;

const codex = (home) => `
process.env.CODEX_STATE = ${JSON.stringify(join(home, "codex-sessions.json"))};
import(${JSON.stringify(join(import.meta.dirname, "../mock-codex.mjs"))});`;

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const bin = join(sandbox.home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  const picture = join(dir, "page.png");
  writeFileSync(picture, Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64"));
  for (const [name, script, driver] of [["claude", claude(sandbox.home, picture), "claude_cli"], ["codex", codex(sandbox.home), "codex_cli"]]) {
    writeFileSync(join(bin, `${name}.cjs`), script);
    writeFileSync(join(bin, name), `#!/bin/sh
case "$1" in auth|login) echo '{"loggedIn":true}'; exit;; --version) echo 9.9.9; exit;; esac
exec '${process.execPath}' '${join(bin, name)}.cjs' "$@"
`);
    chmodSync(join(bin, name), 0o755);
    await sandbox.api("POST", "/api/settings/providers", { id: `my-${name}`, display_name: name, driver, enabled: true, default_model: "m", allowed_models: ["m"] });
  }
  const go = (n) => writeFileSync(join(sandbox.home, `go.${n}`), "");
  const send = (thread, agent, content = "Check it") => sandbox.api("POST", `/api/threads/${thread.id}/send`, { content, provider_id: `my-${agent}`, model: "m" });
  const page = await chrome.page(sandbox.base);
  const open = (thread) => page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const live = "document.querySelector('[data-work-rail-live]')";
  const last = "[...document.querySelectorAll('article[aria-label^=Reply]')].at(-1)";
  // What stands in the reply, without the log and the reports above it.
  const reply = `(${live}?.querySelector(":scope > .break-words") ?? ${last}?.querySelector(":scope > [data-message-text]:not([data-work-report])"))`;
  const says = (text) => `!!${reply}?.innerText.includes(${JSON.stringify(text)})`;
  const log = `[...(${live} ?? ${last})?.querySelectorAll("[data-work-entry]") ?? []].map((e) => e.innerText.replace(/\\s+/g, " "))`;
  const noted = (text) => `${log}.some((entry) => entry.includes(${JSON.stringify(text)}))`;
  const pictured = `!!(${live} ?? ${last})?.querySelector("[data-work-report] img[alt='The page']")`;
  const unfold = (n = 0) => page.ev(`${last}.querySelectorAll("[data-work-rail-completed] > button")[${n}].click()`);

  await open(threads[0]);
  await send(threads[0], "claude");
  check("what it says is there while it writes", await page.until(says("the date first"), 15_000));
  go(1);
  check("when it uses a tool, its words become a note above the step", await page.until(`${noted("the date first")} && !${reply} && ${live}.querySelector("[data-work-rail-active-step]")?.innerText.includes("date")`), await page.ev(log));
  go(2);
  const midway = `${noted("Now the folder")} && ${pictured} && !${says("Now the folder")} && !${noted("This is the page")}`;
  check("a report stays in the chat, and the work goes on below it", await page.until(`${midway} && ${live}.querySelector("[data-work-rail-completed] > button")?.innerText.includes("Ran 1 command")`), await page.ev(`${live}?.innerText`));
  const thought = `!${live}.querySelector("[data-work-thought]") && ${live}.querySelectorAll("[data-work-rail-thought][aria-expanded=false]").length === 1`;
  check("while it works, what it thinks is behind one line", await page.until(thought), await page.ev(`${live}?.innerText`));
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  check("a window that opens now shows the same", await page.until(`${midway} && ${thought}`), await page.ev(`${live}?.innerText`));
  go(3);
  const answered = `!${live} && ${reply}?.innerText.trim() === "Both checks passed." && ${pictured}`;
  check("its answer is the reply, also when it ticks off its list last", await page.until(answered, 15_000), await page.ev(`${reply}?.innerText`));
  await open(threads[0]);
  check("and after a reload", await page.until(answered));
  await unfold();
  check("a line above it opens to what it said, with the step it took then", await page.until(`(([entry, ...more]) => !more.length && /look at the date first\\..*Ran date/.test(entry))(${log})`), await page.ev(log));
  await unfold(1);
  check("each report has the work before it", await page.until(`(([, ls, thought, folder]) => ls === "Ran ls" && thought.startsWith("The page is fine.") && /Now the folder and its files\\..*Ran 1 command, used 1 tool/.test(folder))(${log})`), await page.ev(log));

  await open(threads[0]);
  await page.until(answered);
  await page.key("f", "m");
  await page.until("document.querySelector('[data-thread-find-input]')");
  await page.type("folder and its files");
  check("finding words in a note opens it", await page.until(`${noted("Now the folder")} && document.querySelector("[data-thread-find-bar] [role=status]").innerText === "1 of 1 message"`), await page.ev("document.querySelector('[data-thread-find-bar]')?.innerText"));

  await open(threads[1]);
  await send(threads[1], "codex", "Check it with [[run git status]]");
  check("Codex's comments are notes too", await page.until(`${says("The command ran.")} && !${says("I'll run it.")}`, 15_000), await page.ev(`${reply}?.innerText`));

  await open(threads[2]);
  await send(threads[2], "claude", "Do the long work");
  check("long work shows its newest notes, and how much came before", await page.until(`${log}.length === 3 && ${noted("Now part 149.")} && ${live}.querySelector("[data-work-earlier]")?.innerText === "72 earlier updates · 144 steps"`, 20_000), await page.ev(`${live}?.innerText.slice(0, 400)`));
  await page.goto(`/?project=${project.id}&thread=${threads[2].id}`);
  check("also in a window that opens now", await page.until(`${log}.length === 3 && ${live}.querySelector("[data-work-earlier]")?.innerText === "72 earlier updates · 144 steps"`), await page.ev(`${live}?.innerText.slice(0, 400)`));
  go(4);
  await page.until(`!${live} && ${says("All parts are done.")}`, 15_000);
  check("when it is done, one line sums it up", /^Worked for .+ · 150 steps$/.test(await page.ev(`${last}.querySelector("[data-work-rail-completed]").innerText`)), await page.ev(`${last}.querySelector("[data-work-rail-completed]").innerText`));
  await unfold();
  await page.click("[data-work-earlier]");
  check("and opens to all of it", await page.until(`${log}.length === 75 && ${log}[0].startsWith("Now part 1.") && /^Now part 1\\. .*Ran 2 commands$/.test(${log}[0])`), await page.ev(`${log}.slice(0, 3)`));
  await page.ev(`${last}.querySelector("[data-work-steps]").click()`);
  check("the oldest steps say that they are only counted", await page.until(`${log}[0].includes("These steps are only counted.")`), await page.ev(`${log}[0]`));

  // As versions before 0.10.0 saved it: all in one text.
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  db.exec("PRAGMA busy_timeout=5000");
  const old = ["I'll look at the login first.", "The cookie is dropped. Checking who sets it.", "Found it. I'm fixing both places.", "**Two are fixed:**\n\n- Login\n- Logout", "Now the tests for both.", "Running them again to be sure.", "All 12 pass. Last step: the notes.", "**Login works again.** The cookie now lasts.", "Try it when you're ready."];
  db.prepare("INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, metadata_json, tokens_in, tokens_out, provider_id, model, latency_ms, created_at) VALUES ('old-1',?,(SELECT id FROM epochs WHERE project_id=? ORDER BY epoch_number DESC),?,'assistant',?,?,0,0,'mock','mock-1',65000,'2026-03-05T09:00:00Z')")
    .run(project.id, project.id, threads[3].id, old.join("\n\n"), JSON.stringify({ tool_calls: 90, tools: Array.from({ length: 40 }, (_, i) => ({ id: `o${i}`, name: "Bash", arguments: "{}", output: "ok" })) }));
  db.close();
  await open(threads[3]);
  check("a long reply of an earlier version is sorted in the same way", await page.until(`${reply}?.innerText.replace(/\\s+/g, " ") === "Login works again. The cookie now lasts. Try it when you're ready." && ${last}.querySelector("[data-work-report]").innerText.includes("Logout")`), await page.ev(`${last}?.innerText`));
  check("with a line for each part", (await page.ev(`[...${last}.querySelectorAll("[data-work-rail-completed]")].map((e) => e.innerText).join()`)) === "Worked for 1m 5s · 90 steps,3 updates", await page.ev(`[...${last}.querySelectorAll("[data-work-rail-completed]")].map((e) => e.innerText)`));
  await unfold();
  check("which says that only its first steps were saved", await page.until(`${noted("who sets it")} && ${last}.innerText.includes("Only the first 40 of 90 steps were saved.")`), await page.ev(log));
  const parts = (paragraphs, meta) => replyParts(paragraphs.join("\n\n"), meta);
  check("a short reply keeps all its sentences", parts(["I'll check.", "Now it works.", "Done."], { tool_calls: 2 }).notes.length === 0);
  check("a reply without steps is never sorted", parts(old, {}).notes.length === 0);
  const steps = countOlder({ older: "C", steps: Array.from({ length: 123 }, (_, i) => ({ id: `s${i}`, name: i === 1 ? "Read" : "Bash", arguments: "{}", is_error: i === 2 })) });
  check("older steps are counted by what they did", steps.older === "CcrC" && steps.steps.length === 120 && describeSteps({ ...steps, steps: [] }) === "Ran 3 commands, read 1 file", steps.older);
  const [section] = workSections([{ at: 2, text: "Now." }], { older: "cc", steps: steps.steps });
  check("notes and steps stay together when the oldest are only counted", section.entries.length === 2 && section.entries[0].older === "cc" && section.entries[1].steps.length === 120);
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
