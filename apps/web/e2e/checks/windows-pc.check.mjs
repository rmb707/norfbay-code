// A Windows PC gets NB Code Screen from the Browser panel, is used, and is left alone again. A stand-in for `ssh` plays the PC.
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { button, poll } from "../helpers.mjs";

const pc = mkdtempSync(join(tmpdir(), "nb-pc-"));
const installed = join(pc, "installed");
const PICTURE = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgICAgMCAgIDAwMDBAYEBAQEBAgGBgUGCQgKCgkICQkKDA8MCgsOCwkJDRENDg8QEBEQCgwSExIQEw8QEBD/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q==";

writeFileSync(join(pc, "ssh"), `#!/usr/bin/env node
const { appendFileSync, existsSync, rmSync, writeFileSync } = require("node:fs");
const { join } = require("node:path");
const installed = join(__dirname, "installed");
const answer = (reply) => { console.log(JSON.stringify(reply)); process.exit(0); };
if (process.argv.at(-1).startsWith("echo ")) { console.log(process.argv.at(-1).slice(5)); process.exit(0); }
let line = "";
process.stdin.on("data", (part) => {
  line += part;
  if (!line.endsWith("\\n")) return;
  const asked = JSON.parse(line);
  if (asked.script) {
    if (existsSync(join(__dirname, "signed-out"))) answer({ ok: false, error: "Sign in to this PC as studio first." });
    if (asked.remove) rmSync(installed); else writeFileSync(installed, Buffer.concat(["nb_screen.py", "uia.ps1", "check_install.py", "runtime-manifest.json"].map((name) => Buffer.from(asked.files[name], "base64"))));
    answer({ ok: true });
  }
  appendFileSync(join(__dirname, "asked"), JSON.stringify(asked) + "\\n");
  // What is done there takes as long as the check wants.
  while (asked.op === "focus" && existsSync(join(__dirname, "busy"))) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
  if (!existsSync(installed)) answer({ ok: false, error: "NB Code Screen isn't on this PC yet" });
  const { createHash } = require("node:crypto");
  const version = createHash("sha256").update(require("node:fs").readFileSync(installed)).digest("hex");
  const window = { hwnd: 77, title: "Orders", exe: "Orders.exe", pid: 5, rect: [0, 0, 100, 100], minimized: false, foreground: true };
  answer({ ok: true, result: {
    ping: { locked: false, screen: [0, 0, 1920, 1080], version },
    windows: [window],
    shot: { view_id: "v1", width: 1, height: 1, scale: 1, physical: [0, 0, 1, 1], locked: false, jpeg: ${JSON.stringify(PICTURE)} },
    uia: [{ name: "Send", type: "Button", rect: [10, 10, 20, 20] }],
  }[asked.op] ?? { title: "Orders" } });
});
`, { mode: 0o755 });

export const options = { projects: 1, threads: 1, messages: 0, env: { PATH: `${pc}:${process.env.PATH}` } };

export default async function ({ sandbox, chrome, check }) {
  const asked = () => (existsSync(join(pc, "asked")) ? readFileSync(join(pc, "asked"), "utf8").trim().split("\n").map((line) => JSON.parse(line)) : []);
  try {
    writeFileSync(join(sandbox.home, "fleet.json"), JSON.stringify({ computers: [{ id: "studio", label: "Studio PC" }] }));
    // On a Mac, NB Code looks where the person's own shell looks, which is not first in `pc`.
    const own = join(sandbox.home, ".local/bin");
    mkdirSync(own, { recursive: true });
    symlinkSync(join(pc, "ssh"), join(own, "ssh"));
    await sandbox.restart("SIGTERM");
    const page = await chrome.page(sandbox.base, "desktop");
    await page.goto(`/?project=${sandbox.projects[0].project.id}&panel=browser`);
    // A button that is shown and still disabled swallows the click.
    const pick = (what) => page.until(`(()=>{const it=${what};if(!it||it.disabled)return false;it.click();return true})()`, 10_000);
    const says = (text) => page.until(`document.body.innerText.includes(${JSON.stringify(text)})`, 15_000);
    const orders = `[...document.querySelectorAll("button")].find((one) => one.innerText.startsWith("Orders"))`;
    const shot = async (name) => process.env.E2E_SHOTS && page.shot(`${process.env.E2E_SHOTS}/windows-pc-${name}.jpg`);

    writeFileSync(installed, "an older one");
    await pick(`document.querySelector('[aria-label="Show Studio PC"]')`);
    check("an older NB Code Screen on a PC offers its update", await says("NB Code Screen has an update"));
    await shot("update");
    await pick(button("Update"));
    check("which puts the new one there", await poll(() => readFileSync(installed, "utf8").includes("NB Code Screen for Windows")));
    check("and is offered only once", await page.until(`!document.body.innerText.includes("NB Code Screen has an update")`));

    await pick(orders);
    check("a window shows its picture", await page.until(`!!document.querySelector('img[alt="Window: Orders"]')`, 10_000));
    writeFileSync(join(pc, "busy"), "");
    await pick(button("Bring to front"));
    check("it can be brought to the front", await poll(() => asked().some(({ op, args }) => op === "focus" && args.hwnd === 77)), asked().slice(-3));

    const remove = button("Remove NB Code Screen from this PC");
    check("it can't be taken off while something is done there", await page.until(`(${remove})?.disabled === true`));
    rmSync(join(pc, "busy"));
    check("and it can be again afterwards", await page.until(`(${remove})?.disabled === false`, 15_000));
    await pick(remove);
    await pick(button("Remove"));
    check("it can be taken off the PC", await poll(() => !existsSync(installed)));
    check("which then offers to set it up", await says("Let your agents use this PC"));
    await shot("set-up");
    check("and no error is shown", !(await page.ev(`document.body.innerText.includes("no answer")`)));

    writeFileSync(join(pc, "signed-out"), "");
    await pick(button("Set up"));
    const why = await says("Sign in to this PC as studio first.");
    check("what stops the setup is said in full", why, why ? "" : await page.ev("document.body.innerText"));
    check("and nothing is there afterwards", !existsSync(installed));
    rmSync(join(pc, "signed-out"));
    await pick(button("Set up"));
    check("after it, the windows of the PC are listed", await page.until(`!!(${orders})`, 15_000));
  } finally {
    rmSync(pc, { recursive: true, force: true });
  }
}
