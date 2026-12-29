#!/usr/bin/env node
// Stands in for NB Browser, which NB Code knows by this name: a Chrome that is started like it and answers like it. It
// makes no PDFs and saves those of others instead of showing them. On an account whose name begins with "Old" it doesn't
// say that it keeps held requests, and with "Full" it says that it could not save everything.
import { spawn } from "node:child_process";
import { createReadStream, createWriteStream } from "node:fs";
import { fileURLToPath } from "node:url";
import { messages, pass } from "./helpers.mjs";

const start = process.argv.slice(2, 6), options = process.argv.slice(6);
if (start.join(" ") !== "serve --cdp --shared --site-per-process") throw new Error(`not started like NB Browser: ${process.argv.slice(2)}`);
const known = ["--user-data-dir=", "--window-size=", "--host-resolver-rules=", "--disable-features=", "--remote-debugging-pipe", "--proxy-server=", "--proxy-bypass-list="];
const unknown = options.find((option) => !known.some((one) => option.startsWith(one)));
if (unknown) throw new Error(`NB Browser doesn't take ${unknown}`);
const isOld = options.join(" ").includes("/prof_old"), isFull = options.join(" ").includes("/prof_full");

const chrome = spawn(fileURLToPath(new URL("hidden-chrome.sh", import.meta.url)), [...options, "about:blank"], { env: { ...process.env, NB_BROWSER_NO_PORT: "1" }, stdio: ["ignore", "ignore", "inherit", "pipe", "pipe"] });
const says = createWriteStream(null, { fd: 4 }), say = (message) => pass(says)(Buffer.from(JSON.stringify(message)));
const versions = new Set(), files = new Set();

messages(createReadStream(null, { fd: 3 }).on("end", () => chrome.kill()), (message) => {
  const { id, method, params, sessionId } = JSON.parse(message);
  if (method === "Page.navigate" && params.url.endsWith(".pdf")) files.add(id);
  if (method === "Page.printToPDF") return say({ id, sessionId, error: { code: -32601, message: `'${method}' wasn't found` } });
  if (method === "Browser.getVersion") versions.add(id);
  pass(chrome.stdio[3])(message);
});
messages(chrome.stdio[4], (message) => {
  const { id, result, ...rest } = versions.size || files.size ? JSON.parse(message) : {};
  if (files.delete(id)) return say({ id, result: { ...result, isDownload: true, errorText: "net::ERR_ABORTED" }, ...rest });
  if (!versions.delete(id)) return pass(says)(message);
  say({ id, result: { ...result, ...(!isOld && { heldRequests: "kept" }), profileWarning: isFull }, ...rest });
});
// Reading from NB Code would hold up an ordinary end.
chrome.on("exit", () => process.kill(process.pid, "SIGKILL"));
