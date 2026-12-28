// Runs the end-to-end checks:  node e2e/run.mjs [name ...]
// Each checks/<name>.check.mjs exports `default async ({ sandbox, chrome, check }) => {}` and gets its own sandbox.
// `export const options = {...}` in a check is passed to startSandbox. What can't be tried on this computer is said with
// `check.leftOut(why)`, and the last line counts it, so that it doesn't look like a pass.
import { readdirSync } from "node:fs";
import { launch } from "./browser.mjs";
import { startSandbox } from "./sandbox.mjs";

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

async function run(name, slot) {
  const lines = [];
  const check = (label, ok, detail = "") => {
    if (!ok) failed++;
    lines.push(`  ${ok ? "ok  " : "FAIL"} ${label}${detail === "" ? "" : `  ${typeof detail === "string" ? detail : JSON.stringify(detail)}`}`);
  };
  check.leftOut = (why) => {
    leftOut.push(name);
    lines.push(`  LEFT OUT ${why}`);
  };
  let sandbox, chrome;
  try {
    const { default: body, options } = await import(`./checks/${name}.check.mjs`);
    open.add((sandbox = await startSandbox({ ...options, port: firstPort + slot * PORTS })));
    open.add((chrome = await launch()));
    await body({ sandbox, chrome, check });
  } catch (error) {
    // "fetch failed" alone says nothing; what went wrong is in its cause.
    check("ran to the end", false, `${String(error.stack ?? error).slice(0, 700)}${error.cause ? `\n    because: ${error.cause.stack ?? error.cause}`.slice(0, 700) : ""}`);
  } finally {
    await chrome?.close();
    await sandbox?.close();
    open.delete(chrome);
    open.delete(sandbox);
  }
  console.log(`${name}\n${lines.join("\n")}`);
}

const queue = [...names];
await Promise.all(Array.from({ length: Math.min(Number(process.env.E2E_JOBS ?? 3), names.length) }, async (_, slot) => {
  for (let name; (name = queue.shift()); ) await run(name, slot);
}));
const partly = leftOut.length ? `, but parts of these were LEFT OUT: ${[...new Set(leftOut)].join(", ")}` : "";
console.log((failed ? `${failed} failed` : leftOut.length ? `nothing failed (${names.length} files)` : `all checks passed (${names.length} files)`) + partly);
process.exit(failed ? 1 : 0);
