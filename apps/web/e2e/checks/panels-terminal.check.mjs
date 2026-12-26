// The terminal: its shells outlive the page, ask before they end something and say how they ended.
import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { sleep } from "../browser.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 2, messages: 4 };

const alive = (pattern) => spawnSync("pgrep", ["-f", pattern]).status === 0;

export default async function({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[1];
  const page = await chrome.page(sandbox.base, "desktop");
  const screen = `(document.querySelector('[data-terminal-pane][data-active="true"] .xterm-rows')?.innerText ?? "")`;
  const tabs = "document.querySelectorAll('[data-terminal-tab]').length";
  const ready = () => page.until(`document.querySelector('[data-terminal-tab][data-status="live"]') && ${screen}.trim()`, 10_000);
  const line = async (text) => { await page.type(text); await page.key("Enter"); };
  const marker = `sleep 7${sandbox.port}`;

  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await page.ev(`window.dispatchEvent(new CustomEvent("nb-terminal-run", { detail: { command: "echo ran-$((40+2))" } }))`);
  check("Run on a code block opens the terminal and runs it", await page.until(`${screen}.includes("ran-42")`, 30_000));

  await line(marker);
  check("a command starts", await poll(() => alive(`^${marker}$`)));
  await page.key("j", "m");
  check("the panel closes", await page.until("!document.querySelector('.xterm')"));
  await page.key("j", "m");
  await ready();
  check("closing the panel keeps the command running", alive(`^${marker}$`));
  check("and its output comes back", await page.until(`${screen}.includes("ran-42")`));

  await page.click('[aria-label="Close Shell 1"]');
  check("closing a busy shell asks first", await page.until(`document.querySelector('[role="alertdialog"]')?.textContent.includes("sleep is still running")`));
  await page.key("Escape");
  check("Escape keeps it", (await page.until(`!document.querySelector('[role="alertdialog"]')`)) && alive(`^${marker}$`));
  await page.click('[aria-label="Close Shell 1"]');
  await page.until(`document.querySelector('[role="alertdialog"]')`);
  await page.ev(`[...document.querySelectorAll('[role="alertdialog"] button')].at(-1).click()`);
  check("ending it ends the command too", await poll(() => !alive(`^${marker}$`)));
  check("the last shell can be closed", await page.until(`${tabs} === 0`));

  await page.click('[data-terminal-new-tab="true"]');
  await ready();
  // Copied text can contain the sign that a paste is over, after which a shell runs whatever follows.
  await line(`exec ${process.platform === "darwin" ? "zsh -f" : "bash --norc"}`);
  await sleep(600);
  const trap = join(sandbox.home, "ran-by-a-paste");
  await page.ev(`(() => { const clipboardData = new DataTransfer(); clipboardData.setData("text/plain", ${JSON.stringify(`echo pasted\x1b[201~\ntouch '${trap}'\n`)});
    document.querySelector('[data-terminal-pane] textarea').dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true })); })()`);
  check("pasted text waits for Enter", (await page.until(`${screen}.includes("touch")`)) && (await sleep(500), !existsSync(trap)));
  await page.key("c", "c");

  await line("clear; printf '日本語日本語 https://wide.example/abc end\\n\\e]8;;https://hidden.example/x\\e\\\\here\\e]8;;\\e\\\\\\n'");
  // The words also stand in the command itself, so wait for a row of its output.
  await page.until(`[...document.querySelectorAll("[data-terminal-pane] .xterm-rows > div")].some((row) => row.textContent.startsWith("here"))`);
  await page.ev("window.opened = []; window.open = (url) => (window.opened.push(url), null)");
  /** What a click opens in this column of the screen row that starts with a text. */
  const opens = async (start, column) => {
    const [x, y] = await page.ev(`(() => { const row = [...document.querySelectorAll("[data-terminal-pane] .xterm-rows > div")].findLast((row) => row.textContent.startsWith(${JSON.stringify(start)})).getBoundingClientRect();
      return [row.left + ${column + 0.5} * document.querySelector(".xterm-helper-textarea").getBoundingClientRect().width, row.top + row.height / 2]; })()`);
    for (const [type, dx] of [["mouseMoved", 2], ["mouseMoved", 0], ["mousePressed", 0], ["mouseReleased", 0]]) {
      await page.send("Input.dispatchMouseEvent", { type, x: x + dx, y, button: type === "mouseMoved" ? "none" : "left", clickCount: 1 });
      await sleep(120);
    }
    return page.ev(`[document.querySelector("[data-terminal-pane] [title^='https://hidden']")?.title, ...window.opened.splice(0)].join()`);
  };
  const wide = [await opens("日本語", 10), await opens("日本語", 14), await opens("日本語", 35)];
  check("a link after wide characters is where it looks", wide.join("|") === "|,https://wide.example/abc|,https://wide.example/abc", wide);
  const hidden = await opens("here", 1);
  check("a link behind words shows its address and opens it", hidden === "https://hidden.example/x,https://hidden.example/x", hidden);

  await line("clear; printf 'Ready on http://localhost:4998/shop now\\n'");
  await page.until(`[...document.querySelectorAll("[data-terminal-pane] .xterm-rows > div")].some((row) => row.textContent.startsWith("Ready on"))`);
  const outside = await opens("Ready on", 14);
  check("the address of a dev server opens beside the thread", outside === "" && (await page.until(`document.querySelector('[aria-label="Address"]')?.value.includes("localhost:4998/shop")`, 15_000)), outside);
  await page.ev(`document.querySelector('[data-panel-view="terminal"]').click()`);
  await page.until("document.querySelector('[data-terminal-pane][data-active=\"true\"] .xterm-rows')");

  await line("false; exit 3");
  check("a shell that ended says so", await page.until(`document.querySelector('[data-terminal-pane]').textContent.includes("ended with code 3")`));

  await page.ev(`document.querySelector('[data-panel-view="changes"]').click()`);
  await page.until("document.querySelector('[data-diff-file]')");
  await page.ev(`document.querySelector('[data-panel-view="terminal"]').click()`);
  await page.click('[data-terminal-new-tab="true"]');
  await ready();
  await sandbox.close();
  check("a lost connection says so", await page.until(`document.querySelector('[data-terminal-pane][data-active="true"]')?.textContent.includes("NB Code doesn't answer")`, 10_000));
  await page.ev(`document.querySelector('[data-panel-view="changes"]').click()`);
  check("also in Changes", await page.until(`document.querySelector('[role="alert"]')?.textContent.includes("NB Code doesn't answer")`));
  check("no page errors in the terminal", page.errors.length === 0, page.errors.join("; "));
}
