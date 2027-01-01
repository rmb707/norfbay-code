#!/usr/bin/env node
// A Chrome that drops what it hears first after it was told to empty a page. The real one does so now and then on a busy
// computer, because it answers before the empty page has taken the place of the old one. With NB_BROWSER_EMPTIES_AFTER it
// drops nothing, and takes that many milliseconds to empty the first page instead. With NB_BROWSER_ARRIVES_AFTER the page
// that follows takes that long to appear after its website answered, and as long again to answer once it is there. With
// NB_BROWSER_DEAD_TAB the first tab that is to be filmed never answers that. With NB_BROWSER_FORGETS_PICTURES the first page
// that someone looks at never sends one, as when it is asked just while the next page arrives. With NB_BROWSER_HELPS_AFTER
// that many milliseconds pass until NB Code can ask a page anything. With NB_BROWSER_LOSES_PICTURES a picture that was asked
// for less than half a second before the next page opens in the same tab never comes. With NB_BROWSER_KEEPS_ARRIVALS no
// connection hears that the first website it opens is there.
import { spawn } from "node:child_process";
import { createReadStream, createWriteStream } from "node:fs";
import { fileURLToPath } from "node:url";
import { drawing, messages, pass } from "./helpers.mjs";

const chrome = spawn(fileURLToPath(new URL("hidden-chrome.sh", import.meta.url)), process.argv.slice(2), { stdio: ["inherit", "inherit", "inherit", "pipe", "pipe"] });
const says = createWriteStream(null, { fd: 4 });

const stops = new Set(), empties = new Set(); // connections to pages
let slow = Number(process.env.NB_BROWSER_EMPTIES_AFTER ?? 0), waits; // what a page that is slow to become empty hears meanwhile
let isDead = !!process.env.NB_BROWSER_DEAD_TAB;
let forgets = !!process.env.NB_BROWSER_FORGETS_PICTURES;
const asked = process.env.NB_BROWSER_LOSES_PICTURES && new Map(); // pictures that can still get lost, and the connection of each
const tabs = new Map(); // of connections
const helpsAfter = Number(process.env.NB_BROWSER_HELPS_AFTER ?? 0);
let late = Number(process.env.NB_BROWSER_ARRIVES_AFTER ?? 0), wasEmpty = false, isComing = false;
const keeps = process.env.NB_BROWSER_KEEPS_ARRIVALS && new Set(); // connections that missed theirs
const profile = process.argv.find((one) => one.startsWith("--user-data-dir=")).split("=")[1];

/** The programs that draw pages stand still, also the one that starts for the next page. */
function standsStill(ms) {
  const still = new Set();
  // Chrome can end one of them at any time. An error here would end this program, and Chrome with it.
  const tell = (pid, signal) => { try { process.kill(pid, signal); } catch (error) { if (error.code !== "ESRCH") throw error; } };
  const stops = setInterval(() => drawing(profile).filter((pid) => !still.has(pid)).forEach((pid) => (tell(pid, "SIGSTOP"), still.add(pid))), 20);
  setTimeout(() => (clearInterval(stops), still.forEach((pid) => tell(pid, "SIGCONT"))), ms);
}

messages(createReadStream(null, { fd: 3 }).on("end", () => chrome.stdio[3].end()), (message) => {
  const { id, method, params, sessionId } = JSON.parse(message);
  if (isDead && method === "Page.startScreencast") return void (isDead = false);
  if (forgets && method === "Page.startScreencast" && params.maxWidth > 16) return void (forgets = false); // Smaller ones nobody sees.
  if (helpsAfter && method === "Page.createIsolatedWorld" && params.worldName === "nb-live") return void setTimeout(pass(chrome.stdio[3]), helpsAfter, message);
  if (asked && method === "Page.captureScreenshot") {
    asked.set(id, sessionId);
    return void setTimeout(() => asked.delete(id) && pass(chrome.stdio[3])(message), 500);
  }
  if (asked && method === "Page.navigate") asked.forEach((of, picture) => tabs.get(of) === tabs.get(sessionId) && asked.delete(picture));
  if (waits && waits.of === sessionId) return waits.messages.push(message);
  if (empties.delete(sessionId)) {
    console.error(`dropped ${method}`);
    return pass(says)(Buffer.from(JSON.stringify({ id, sessionId, error: { code: -32000, message: "Inspected target navigated or closed" } })));
  }
  if (method === "Emulation.setScriptExecutionDisabled") stops[params.value ? "add" : "delete"](sessionId);
  if (method === "Page.navigate" && params.url !== "about:blank" && wasEmpty && late && !isComing) {
    standsStill(late);
    isComing = true;
  }
  if (method === "Page.navigate" && params.url === "about:blank" && stops.has(sessionId)) {
    wasEmpty = true;
    if (slow) {
      waits = { of: sessionId, messages: [message] };
      setTimeout(() => (waits.messages.forEach(pass(chrome.stdio[3])), (waits = undefined)), slow);
      slow = 0;
      return;
    }
    if (!process.env.NB_BROWSER_EMPTIES_AFTER) empties.add(sessionId);
  }
  pass(chrome.stdio[3])(message);
});
messages(chrome.stdio[4], (message) => {
  if (asked && message.includes('"Target.attachedToTarget"')) {
    const { params } = JSON.parse(message);
    tabs.set(params.sessionId, params.targetInfo.targetId);
  }
  if (keeps && message.includes('"Page.frameNavigated"')) {
    const { params: { frame }, sessionId } = JSON.parse(message);
    if (!frame.parentId && frame.url.startsWith("http") && !keeps.has(sessionId)) return void keeps.add(sessionId);
  }
  if (isComing && message.includes('"Page.frameNavigated"') && !message.includes('"about:blank"')) {
    standsStill(late);
    late = 0;
    isComing = false;
  }
  pass(says)(message);
});

for (const signal of ["SIGTERM", "SIGINT"]) process.on(signal, () => chrome.kill(signal));
chrome.on("exit", (code) => process.exit(code ?? 1));
