// Runs the end-to-end checks:  node e2e/run.mjs [name ...]
// Each checks/<name>.check.mjs exports `default async ({ sandbox, chrome, check }) => {}` and gets its own sandbox.
// `export const options = {...}` in a check is passed to startSandbox. What can't be tried on this computer is said with
// `check.leftOut(why)`, and the last line counts it, so that it doesn't look like a pass.
import { readdirSync } from "node:fs";
import { createServer } from "node:net";
import { launch } from "./browser.mjs";
import { startSandbox } from "./sandbox.mjs";
import { watchBrowsers } from "./which-browser.mjs";

// Started by an agent in NB Code, the checks would otherwise speak as that agent.
for (const name of Object.keys(process.env)) if (name.startsWith("NB_CODE_")) delete process.env[name];

const wanted = process.argv.slice(2);
const names = readdirSync(new URL("./checks/", import.meta.url)).filter((file) => file.endsWith(".check.mjs")).map((file) => file.slice(0, -10)).filter((name) => !wanted.length || wanted.includes(name));
// "All checks passed" after none of them ran would be worse than a failure.
const unknown = wanted.filter((name) => !names.includes(name));
if (unknown.length) {
  console.log(`FAIL there is no check named ${unknown.join(", ")}`);
  process.exit(1);
}
const firstPort = Number(process.env.E2E_PORT ?? 7401);
/** For the app, its model and the servers a check starts itself, from `sandbox.port + 10`. */
const PORTS = 20;
const LONGEST_MS = Number(process.env.E2E_LONGEST_MS ?? 15 * 60_000);
const open = new Set();
let failed = 0;
const leftOut = [];

const closeAll = () => Promise.allSettled([...open].map((it) => it.close()));
for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => void closeAll().then(() => process.exit(1)));
// Nothing may go on running after a crash.
process.once("uncaughtException", (error) => {
  console.log(`FAIL a check stopped the whole run: ${String(error?.stack ?? error).slice(0, 700)}`);
  void closeAll().then(() => process.exit(1));
});
// A check that failed early can leave a request behind, which fails when its sandbox closes.
process.on("unhandledRejection", (error) => {
  failed++;
  console.log(`FAIL left behind by a check: ${String(error?.stack ?? error).slice(0, 700)}`);
});

const isFree = (port, host) => new Promise((resolve) => {
  const tries = createServer().once("error", () => resolve(false)).listen(port, host, () => tries.close(() => resolve(true)));
});
/** The next ports for this slot that no other program has. Otherwise a check that needs one of them would be left out. */
async function portFor(slot) {
  for (let port = firstPort + slot * PORTS; port + PORTS <= 65_536; port += jobs * PORTS) {
    // macOS gives out a port of all addresses that another program has on just one, and the other way around.
    const free = Array.from({ length: PORTS }, async (_, i) => await isFree(port + i, "127.0.0.1") && await isFree(port + i));
    if ((await Promise.all(free)).every(Boolean)) return port;
  }
  throw new Error(`no ${PORTS} free ports in a row from ${firstPort}`);
}

async function run(name, slot) {
  const lines = [];
  let isOver = false; // what a check that ran out of time still finds out says nothing
  const check = (label, ok, detail = "") => {
    if (isOver) return;
    if (!ok) failed++;
    lines.push(`  ${ok ? "ok  " : "FAIL"} ${label}${detail === "" ? "" : `  ${typeof detail === "string" ? detail : JSON.stringify(detail)}`}`);
  };
  check.leftOut = (why) => {
    if (isOver) return;
    leftOut.push(name);
    lines.push(`  LEFT OUT ${why}`);
  };
  let sandbox, chrome, watched;
  try {
    const { default: body, options } = await import(`./checks/${name}.check.mjs`);
    open.add((sandbox = await startSandbox({ ...options, port: await portFor(slot) })));
    watched = watchBrowsers(name, sandbox, options?.env?.NB_BROWSER_BIN ?? process.env.NB_BROWSER_BIN, options?.opensPages ?? true, check);
    // A check may end the sandbox itself, and its log goes with it.
    const { close } = sandbox, unwatch = watched;
    let told = false;
    watched = () => told || ((told = true), unwatch());
    sandbox.close = () => (watched(), close());
    open.add((chrome = await launch({ models: name === "models" })));
    // One that waits for something that never comes would hold up all others, and nothing would say which one it is.
    let limit;
    const stuck = new Promise((_, fail) => (limit = setTimeout(() => {
      const why = `not done after ${LONGEST_MS / 60_000} minutes`;
      console.log(`${name} is ${why}`); // at once, as closing it can hang too
      fail(new Error(why));
    }, LONGEST_MS)));
    await Promise.race([body({ sandbox, chrome, check }), stuck]).finally(() => clearTimeout(limit));
  } catch (error) {
    // "fetch failed" alone says nothing; what went wrong is in its cause.
    check("ran to the end", false, `${String(error.stack ?? error).slice(0, 700)}${error.cause ? `\n    because: ${error.cause.stack ?? error.cause}`.slice(0, 700) : ""}`);
    watched?.();
    isOver = true;
  } finally {
    watched?.();
    await chrome?.close();
    await sandbox?.close();
    open.delete(chrome);
    open.delete(sandbox);
  }
  console.log(`${name}\n${lines.join("\n")}`);
}

const queue = [...names], jobs = Math.min(Number(process.env.E2E_JOBS ?? 3), names.length);
await Promise.all(Array.from({ length: jobs }, async (_, slot) => {
  for (let name; (name = queue.shift()); ) await run(name, slot);
}));
const partly = leftOut.length ? `, but parts of these were LEFT OUT: ${[...new Set(leftOut)].join(", ")}` : "";
console.log((failed ? `${failed} failed` : leftOut.length ? `nothing failed (${names.length} files)` : `all checks passed (${names.length} files)`) + partly);
process.exit(failed ? 1 : 0);
