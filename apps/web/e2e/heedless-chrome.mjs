#!/usr/bin/env node
// A Chrome that also runs a script it was told to stop at its first effect, like a browser that doesn't know this order.
import { spawn } from "node:child_process";
import { createReadStream } from "node:fs";
import { fileURLToPath } from "node:url";
import { messages, pass } from "./helpers.mjs";

const chrome = spawn(fileURLToPath(new URL("hidden-chrome.sh", import.meta.url)), process.argv.slice(2), { stdio: ["ignore", "ignore", "inherit", "pipe", 4] });
messages(createReadStream(null, { fd: 3 }).on("end", () => chrome.kill()), (message) => {
  const { params: { throwOnSideEffect, ...params } = {}, ...asked } = JSON.parse(message);
  pass(chrome.stdio[3])(throwOnSideEffect ? Buffer.from(JSON.stringify({ ...asked, params })) : message);
});
chrome.on("exit", () => process.kill(process.pid, "SIGKILL"));
