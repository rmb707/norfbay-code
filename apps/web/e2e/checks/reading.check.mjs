// Someone reads what an agent wrote while the work goes on. What they read stays where it is, whatever happens around it.
import { chmodSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 1, threads: 3, messages: 0 };

/** Claude Code: a long text before each of its steps. It waits for `go.N` before it goes on. */
const claude = (dir) => `
const { existsSync } = require("node:fs");
const out = (line) => console.log(JSON.stringify({ session_id: "s", parent_tool_use_id: null, ...line }));
const event = (event) => out({ type: "stream_event", event });
const go = (n) => new Promise((done) => { const look = () => (existsSync("${dir}/go." + n) ? done() : setTimeout(look, 20)); look(); });
const lines = (name) => Array.from({ length: 30 }, (_, i) => "Text " + name + " line " + i + ".").join("\\n\\n");
const says = (id, text) => {
  event({ type: "message_start", message: { id } });
  event({ type: "content_block_start", content_block: { type: "text", text: "" } });
  for (const piece of text.match(/\\S+\\s*/g)) event({ type: "content_block_delta", delta: { type: "text_delta", text: piece } });
  out({ type: "assistant", message: { id, content: [{ type: "text", text }] } });
};
const step = (id, command) => {
  event({ type: "content_block_start", content_block: { type: "tool_use", id: "t" + id, name: "Bash", input: {} } });
  out({ type: "assistant", message: { id, content: [{ type: "tool_use", id: "t" + id, name: "Bash", input: { command } }] } });
};
const used = (id) => out({ type: "user", message: { content: [{ type: "tool_result", tool_use_id: "t" + id, content: "ok" }] } });
process.stdin.once("data", async () => {
  out({ type: "system", subtype: "init" });
  says("a", lines("A")); await go(1); step("a", "date"); await go(2); used("a");
  says("b", lines("B")); await go(3); step("b", "ls"); used("b");
  says("c", lines("C")); await go(4);
  out({ type: "result", subtype: "success", is_error: false, result: "" });
  process.exit(0);
});`;

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const bin = join(sandbox.home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  writeFileSync(join(bin, "claude.cjs"), claude(sandbox.home));
  writeFileSync(join(bin, "claude"), `#!/bin/sh
case "$1" in auth) echo '{"loggedIn":true}'; exit;; --version) echo 9.9.9; exit;; esac
exec '${process.execPath}' '${join(bin, "claude.cjs")}' "$@"
`);
  chmodSync(join(bin, "claude"), 0o755);
  await sandbox.api("POST", "/api/settings/providers", { id: "my-claude", display_name: "claude", driver: "claude_cli", enabled: true, default_model: "m", allowed_models: ["m"] });
  const go = (n) => writeFileSync(join(sandbox.home, `go.${n}`), "");
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  const scroller = "document.querySelector('[data-timeline-scroll]')";
  /** Where a text stands on the screen, or null when it isn't there. */
  const at = (text) => page.ev(`(()=>{const w=document.createTreeWalker(${scroller},NodeFilter.SHOW_TEXT);while(w.nextNode())if(w.currentNode.data.trim()===${JSON.stringify(text)}){const r=document.createRange();r.selectNode(w.currentNode);const b=r.getBoundingClientRect();return b.height?Math.round(b.top):null}return null})()`);
  /** Turns the wheel until the text stands there. A busy browser scrolls late, and that would look like a jump. */
  const wheelTo = async (text, wanted = 300) => {
    for (let i = 0; i < 40; i++) {
      const now = await at(text);
      if (now !== null && Math.abs(now - wanted) < 3) break;
      const by = now === null ? -400 : Math.max(-500, Math.min(500, now - wanted));
      const to = await page.ev(`Math.max(0, Math.min(${scroller}.scrollHeight - ${scroller}.clientHeight, ${scroller}.scrollTop + ${by}))`);
      await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 800, y: 300, deltaX: 0, deltaY: by });
      await page.until(`Math.abs(${scroller}.scrollTop - ${to}) < 2`, 4000);
    }
    return at(text);
  };
  const stays = async (what, text, before, happens, until) => {
    // Whoever is that close to the end has read everything, and is shown what comes next.
    const below = await page.ev(`${scroller}.scrollHeight - ${scroller}.clientHeight - ${scroller}.scrollTop`);
    if (below < 80) throw new Error(`"${text}" is only ${below} px from the end, so nobody is reading there`);
    happens();
    const came = await page.until(until, 15_000);
    await page.settled();
    const after = await at(text);
    check(what, came && after !== null && Math.abs(after - before) <= 2, { came, before, after });
  };
  const shows = (text) => `${scroller}.textContent.includes(${JSON.stringify(text)})`;

  await sandbox.api("POST", `/api/threads/${threads[0].id}/send`, { content: "Go", provider_id: "my-claude", model: "m" });
  await page.until(shows("Text A line 29."), 15_000);
  let before = await wheelTo("Text A line 10.");
  await stays("what is read stays when the agent takes a step", "Text A line 10.", before, () => go(1), "document.querySelector('[data-work-rail-active-step]')?.innerText.includes('date')");
  before = await wheelTo("Text A line 10.");
  await stays("and when it says something new", "Text A line 10.", before, () => go(2), shows("Text B line 29."));
  before = await wheelTo("Text B line 10.");
  await stays("and when that becomes a step too", "Text B line 10.", before, () => go(3), shows("Text C line 29."));
  before = await wheelTo("Text C line 10.");
  await stays("and when the reply ends", "Text C line 10.", before, () => go(4), "!document.querySelector('[data-work-rail-live]')");
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
