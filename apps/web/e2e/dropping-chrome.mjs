#!/usr/bin/env node
// A Chrome that drops what it hears first after it was told to empty a page. The real one does so now and then on a busy
// computer, because it answers before the empty page has taken the place of the old one. With NB_BROWSER_EMPTIES_AFTER it
// drops nothing, and takes that many milliseconds to empty the first page instead. With NB_BROWSER_ARRIVES_AFTER the page
// that follows takes that long to appear after its website answered, and as long again to answer once it is there. With
// NB_BROWSER_DEAD_TAB the first tab that is to be filmed never answers that.
import { spawn } from "node:child_process";
import { createReadStream, createWriteStream } from "node:fs";
import { fileURLToPath } from "node:url";
import { drawing } from "./helpers.mjs";

const chrome = spawn(fileURLToPath(new URL("hidden-chrome.sh", import.meta.url)), process.argv.slice(2), { stdio: ["inherit", "inherit", "inherit", "pipe", "pipe"] });
const says = createWriteStream(null, { fd: 4 });

/** Calls `each` with every message of a stream, in which a zero byte ends one. */
function messages(from, each) {
  let begun = [];
  from.on("data", (piece) => {
    for (let end; (end = piece.indexOf(0)) >= 0; piece = piece.subarray(end + 1)) {
      each(Buffer.concat([...begun, piece.subarray(0, end)]));
      begun = [];
    }
    begun.push(piece);
  });
}
const pass = (to) => (message) => to.write(Buffer.concat([message, Buffer.from([0])]));

const stops = new Set(), empties = new Set(); // connections to pages
let slow = Number(process.env.NB_BROWSER_EMPTIES_AFTER ?? 0), waits; // what a page that is slow to become empty hears meanwhile
let isDead = !!process.env.NB_BROWSER_DEAD_TAB;
let late = Number(process.env.NB_BROWSER_ARRIVES_AFTER ?? 0), wasEmpty = false, isComing = false;
const profile = process.argv.find((one) => one.startsWith("--user-data-dir=")).split("=")[1];

/** The programs that draw pages stand still, also the one that starts for the next page. */
function standsStill(ms) {
  const still = new Set();
  const stops = setInterval(() => drawing(profile).filter((pid) => !still.has(pid)).forEach((pid) => (process.kill(pid, "SIGSTOP"), still.add(pid))), 20);
  setTimeout(() => (clearInterval(stops), still.forEach((pid) => process.kill(pid, "SIGCONT"))), ms);
}

messages(createReadStream(null, { fd: 3 }).on("end", () => chrome.stdio[3].end()), (message) => {
  const { id, method, params, sessionId } = JSON.parse(message);
  if (isDead && method === "Page.startScreencast") return void (isDead = false);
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
  if (isComing && message.includes('"Page.frameNavigated"') && !message.includes('"about:blank"')) {
    standsStill(late);
    late = 0;
    isComing = false;
  }
  pass(says)(message);
});

for (const signal of ["SIGTERM", "SIGINT"]) process.on(signal, () => chrome.kill(signal));
chrome.on("exit", (code) => process.exit(code ?? 1));
