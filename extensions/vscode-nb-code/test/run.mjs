// Uses the companion in a real VS Code like a person does, against a sandbox of NB Code, and opens a file there from NB Code.
//   npm test        downloads VS Code the first time. On Linux without a screen: xvfb-run -a npm test
// PICTURES=folder keeps a picture of each step.
import { downloadAndUnzipVSCode } from "@vscode/test-electron";
import { spawn } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";
import { launch, sleep } from "../../../apps/web/e2e/browser.mjs";
import { startSandbox } from "../../../apps/web/e2e/sandbox.mjs";

const PORT = 7481;
const extension = fileURLToPath(new URL("..", import.meta.url));
let failed = 0;
const check = (label, ok, detail) => {
  console.log(`  ${ok ? "ok  " : "FAIL"} ${label}${ok ? "" : `  ${JSON.stringify(detail)}`}`);
  if (!ok) failed++;
};
async function until(find, ms = 20_000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(150)) {
    const found = await Promise.resolve().then(find).catch(() => undefined);
    if (found) return found;
  }
  return undefined;
}

/** The window of VS Code with this in its title. */
async function connect(port, title, ms) {
  const isIt = (one) => one.type === "page" && one.url.includes("workbench") && one.title.includes(title);
  const target = await until(async () => (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(isIt), ms);
  if (!target) throw new Error(`VS Code did not open ${title}`);
  const socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve) => (socket.onopen = resolve));
  const waiting = new Map();
  let id = 0;
  socket.onmessage = ({ data }) => {
    const { id, result } = JSON.parse(data);
    waiting.get(id)?.(result);
  };
  const send = (method, params = {}) => new Promise((resolve) => {
    waiting.set(++id, resolve);
    socket.send(JSON.stringify({ id, method, params }));
  });
  const ev = async (expression) => (await send("Runtime.evaluate", { expression, returnByValue: true })).result.value;
  const text = (selector) => ev(`[...document.querySelectorAll(${JSON.stringify(selector)})].filter((e) => e.offsetParent).map((e) => e.innerText).join("\\n")`);
  return {
    send, ev, text,
    has: (selector, wanted, ms) => until(async () => (await text(selector)).includes(wanted), ms),
    async picture(name) {
      if (!process.env.PICTURES) return;
      const { data } = await send("Page.captureScreenshot", { format: "jpeg", quality: 82 });
      writeFileSync(join(process.env.PICTURES, `${name}.jpg`), Buffer.from(data, "base64"));
    },
  };
}

/** VS Code with the companion, and its window over the same connection that Chrome has. */
async function openEditor(program, { folder, home, port, settings }) {
  const own = mkdtempSync(join(tmpdir(), "nb-vscode-"));
  const places = [`--user-data-dir=${join(own, "data")}`, `--extensions-dir=${join(own, "extensions")}`];
  mkdirSync(join(own, "data/User"), { recursive: true });
  writeFileSync(join(own, "data/User/settings.json"), JSON.stringify({ "workbench.startupEditor": "none", "telemetry.telemetryLevel": "off", "update.mode": "none", "extensions.autoCheckUpdates": false, "window.titleBarStyle": "custom", ...settings }));
  // Stands in for the program that opens web addresses, and notes them.
  const opened = join(own, "opened");
  mkdirSync(join(own, "bin"));
  writeFileSync(join(own, "bin/xdg-open"), `#!/bin/sh\nprintf '%s\\n' "$1" >> '${opened}'\n`);
  chmodSync(join(own, "bin/xdg-open"), 0o755);
  const child = spawn(program, [
    "--no-sandbox", "--disable-gpu", "--disable-workspace-trust", "--skip-welcome", "--skip-release-notes", "--disable-updates", "--password-store=basic",
    `--remote-debugging-port=${port}`, ...places, `--extensionDevelopmentPath=${extension}`,
    folder, "--goto", `${join(folder, "src/broken.ts")}:2:7`,
  ], { stdio: "ignore", env: { ...process.env, PATH: `${join(own, "bin")}:${process.env.PATH}`, NB_CODE_HOME: home } });
  const { send, ev, text, has, picture } = await connect(port, "", 60_000);
  const press = async (key, code, modifiers = 0) => {
    const event = { key, code: key.length === 1 ? `Key${key.toUpperCase()}` : key, windowsVirtualKeyCode: code, modifiers };
    await send("Input.dispatchKeyEvent", { ...event, type: key === "Enter" ? "keyDown" : "rawKeyDown", text: key === "Enter" ? "\r" : undefined });
    await send("Input.dispatchKeyEvent", { ...event, type: "keyUp" });
    await sleep(200);
  };
  const editor = {
    ev, press, places, text, has, picture,
    type: async (text) => { await send("Input.insertText", { text }); await sleep(400); },
    enter: () => press("Enter", 13),
    /** The editor draws a space as one that doesn't break. */
    async click(selector, text = "") {
      const find = () => ev(`(() => { const e = [...document.querySelectorAll(${JSON.stringify(selector)})].find((e) => e.offsetParent && e.innerText.replaceAll("\u00a0", " ").includes(${JSON.stringify(text)})); if (!e) return null; const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; })()`);
      // A message slides in first.
      const at = await until(async () => {
        const before = await find();
        await sleep(100);
        const now = await find();
        return now && String(now) === String(before) && now;
      });
      if (!at) throw new Error(`nothing to click: ${selector} ${text}`);
      const [x, y] = at;
      for (const type of ["mouseMoved", "mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, x, y, button: type === "mouseMoved" ? "none" : "left", clickCount: 1 });
      await sleep(300);
    },
    /** By its name in the command palette. */
    async command(name) {
      await press("F1", 112);
      await until(() => ev(`!!document.querySelector(".quick-input-widget")?.offsetParent`));
      await editor.type(name);
      await editor.has(".quick-input-list .monaco-list-row.focused", name);
      await editor.enter();
    },
    lastOpened: () => existsSync(opened) && readFileSync(opened, "utf8").trim().split("\n").at(-1),
    async close() {
      const gone = new Promise((resolve) => child.once("exit", resolve));
      child.kill();
      await gone;
      rmSync(own, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    },
  };
  return editor;
}

const program = await downloadAndUnzipVSCode(process.env.VSCODE_VERSION);
const sandbox = await startSandbox({ port: PORT, projects: 1, threads: 2, messages: 0 });
const { base, home, root, api, projects: [{ project, dir, threads }] } = sandbox;
writeFileSync(join(dir, "src/broken.ts"), 'const fine = 1;\nconst count: number = "three";\nconsole.log(fine, count);\n');
// VS Code first asks a person, in a window of the system, whether another program may open a file.
const settings = { "nbCode.address": base, "security.promptForLocalFileProtocolHandling": false };
const saidIn = (thread) => {
  const db = new DatabaseSync(join(home, "nb-code.sqlite"), { readOnly: true });
  try {
    return db.prepare("SELECT content FROM timeline_items WHERE thread_id = ? AND role = 'user'").all(thread).map((row) => row.content).join("\n");
  } finally {
    db.close();
  }
};
// What a system does with an address of VS Code: it hands it to the one that is open.
const handler = join(home, ".local/bin/xdg-open");
mkdirSync(join(home, ".local/bin"), { recursive: true });
const opensIn = (places) => {
  writeFileSync(handler, `#!/bin/sh\nexec '${program}' --no-sandbox ${places.map((place) => `'${place}'`).join(" ")} --open-url -- "$1"\n`);
  chmodSync(handler, 0o755);
};
opensIn([]);
await sandbox.restart("SIGTERM");
const oddly = "src/my file #1 (ü).ts";
writeFileSync(join(dir, oddly), "// line\n".repeat(60));
let editor, chrome;
try {
  editor = await openEditor(program, { folder: dir, home, port: PORT + 5, settings });
  const picker = ".quick-input-list", toasts = ".notifications-toasts";
  check("the status bar shows NB Code", await editor.has(".statusbar", "NB Code", 40_000), await editor.text(".statusbar"));

  // The cursor is on line 2, which has the problem.
  await until(() => editor.ev(`!!document.querySelector(".monaco-editor .squiggly-error")`), 60_000);
  await editor.command("NB Code: Send Problem");
  check("a problem can go to a thread of this project", await editor.has(picker, threads[0].title), await editor.text(picker));
  await editor.picture("1-send-to");
  await editor.type(threads[0].title);
  await editor.enter();
  await editor.has(".quick-input-widget", "What should the agent do");
  await editor.type("Please fix this");
  await editor.enter();
  check("and is sent", await editor.has(toasts, `Sent to “${threads[0].title}”`), await editor.text(toasts));
  const problem = await until(() => { const said = saidIn(threads[0].id); return said.includes("src/broken.ts:2:7") && said; });
  check("with what was asked, the message and the line", problem && ["Please fix this", "is not assignable to type 'number'", "const count: number"].every((part) => problem.includes(part)), problem);

  await editor.click(`${toasts} .monaco-button`, "Open");
  const address = await until(() => editor.lastOpened());
  check("Open goes to the browser", address?.startsWith(`${base}/?project=${project.id}&thread=${threads[0].id}#allow=`), address?.replace(/allow=.*/, "allow=…"));
  chrome = await launch();
  // A browser that NB Code doesn't know yet.
  const page = await chrome.page(base, "desktop", { key: null });
  await page.goto(address.slice(base.length));
  check("which is let in and shows the thread", await page.until(`document.body.innerText.includes("Please fix this")`, 20_000), await page.ev("location.href"));
  if (process.env.PICTURES) await page.shot(join(process.env.PICTURES, "4-thread.jpg"));

  await editor.click(".view-lines .view-line", "const fine");
  await editor.press("Home", 36);
  await editor.press("End", 35, 8);
  // The keys, where the others came from the command palette.
  await editor.press("n", 78, 3);
  check("a selection can start a new thread", await editor.has(picker, "New thread"), await editor.text(picker));
  await editor.enter();
  await editor.has(".quick-input-widget", "What should the agent do");
  await editor.enter();
  check("which is made and gets it", await editor.has(toasts, "Sent to “src/broken.ts:1”"), await editor.text(toasts));
  await editor.picture("2-sent");
  const made = (await api("GET", `/api/projects/${project.id}/threads`)).threads.find((thread) => thread.title.startsWith("src/broken.ts:1"));
  const selected = made && (await until(() => { const said = saidIn(made.id); return said.includes("const fine = 1;") && said; }));
  check("with the lines that were selected and no others", selected && !selected.includes("const count"), selected ?? made);

  await editor.command("NB Code: Show Threads");
  const listed = await editor.has(picker, threads[1].title);
  check("the threads are listed", listed && (await editor.text(picker)).includes("src/broken.ts:1"), await editor.text(picker));
  await editor.picture("3-threads");
  await editor.type(threads[1].title);
  await editor.enter();
  check("and one of them opens", await until(() => editor.lastOpened()?.includes(`thread=${threads[1].id}`)), editor.lastOpened()?.replace(/allow=.*/, "allow=…"));

  opensIn(editor.places);
  await api("POST", "/api/editor/open", { project_id: project.id, path: oddly, line: 42, col: 4 });
  // The window above only tries out the companion, so VS Code takes another one for the file.
  const opened = await connect(PORT + 5, "my file #1 (ü).ts").catch(() => null);
  check("a file from NB Code opens there", opened);
  check("at its line and column", await opened?.has(".statusbar", "Ln 42, Col 4"), await opened?.text(".statusbar"));
  await opened?.picture("6-opened");
  await editor.close();

  const withoutKey = join(root, "no-key");
  mkdirSync(withoutKey);
  editor = await openEditor(program, { folder: dir, home: withoutKey, port: PORT + 5, settings });
  await editor.has(".statusbar", "NB Code", 40_000);
  await editor.command("NB Code: Show Threads");
  check("without the key it says what is missing", await editor.has(toasts, "there is no key in"), await editor.text(toasts));
  await editor.picture("5-no-key");
} finally {
  await editor?.close().catch(() => {});
  await chrome?.close();
  await sandbox.close();
}
console.log(failed ? `${failed} failed` : "all checks passed");
process.exit(failed ? 1 : 0);
