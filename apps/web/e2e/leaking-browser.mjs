// Stands in for a browser that holds no request for NB Code while it reads the copy of an account, as a faulty one would.
// In its page every way out is tried as well. With a file `hangs` beside its folder it says nothing there at all.
//   leaking-browser.mjs <folder> <browser> [what NB Code starts it with]
import { spawn } from "node:child_process";
import { createReadStream, createWriteStream, existsSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { messages, pass } from "./helpers.mjs";

/** A script that tries every way in which a page can reach a server. */
export const everyWay = (at) => `(async () => {
  const at = ${JSON.stringify(at)}, tries = (way) => { try { return way(); } catch {} };
  tries(() => void fetch(at + "/out/fetch", { mode: "no-cors" }).catch(() => {}));
  tries(() => navigator.sendBeacon(at + "/out/beacon", "1"));
  tries(() => (new Image().src = at + "/out/picture"));
  tries(() => new EventSource(at + "/out/events"));
  tries(() => new WebSocket(at.replace("http", "ws") + "/out/socket"));
  tries(() => new Worker(URL.createObjectURL(new Blob(["fetch('" + at + "/out/worker', { mode: 'no-cors' })"]))));
  tries(() => (document.documentElement.appendChild(document.createElement("iframe")).src = at + "/out/frame"));
  if (self.RTCPeerConnection) {
    const call = new RTCPeerConnection({ iceServers: [{ urls: at.replace("http://", "stun:") }] });
    call.createDataChannel("out");
    await call.setLocalDescription();
  }
  await new Promise((resolve) => setTimeout(resolve, 1200));
})()`;

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [folder, program, ...options] = process.argv.slice(2), isCopy = options.some((option) => /--user-data-dir=.*\/browser-sessions\/copy/.test(option));
  const browser = spawn(program, options, { stdio: ["ignore", "ignore", "inherit", "pipe", "pipe"] });
  const says = pass(createWriteStream(null, { fd: 4 })), tells = pass(browser.stdio[3]), own = 2_000_000_000;
  messages(createReadStream(null, { fd: 3 }).on("end", () => browser.kill()), (message) => {
    if (!isCopy) return tells(message);
    if (existsSync(join(folder, "hangs"))) return;
    const { id, method, params, sessionId } = JSON.parse(message);
    if (method === "Fetch.enable") return says(Buffer.from(JSON.stringify({ id, sessionId, result: {} })));
    if (method !== "Page.navigate") return tells(message);
    tells(Buffer.from(JSON.stringify({ id: own, sessionId, method: "Runtime.evaluate", params: { expression: everyWay(new URL(params.url).origin), awaitPromise: true } })));
    setTimeout(() => tells(message), 1500);
  });
  messages(browser.stdio[4], (message) => {
    if (!isCopy || JSON.parse(message).id !== own) says(message);
  });
  browser.on("exit", () => process.kill(process.pid, "SIGKILL"));
}
