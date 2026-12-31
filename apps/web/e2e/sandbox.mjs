// An isolated NB Code: its own home, scratch git projects, made-up threads and the scripted model.
//   node e2e/sandbox.mjs [port]      starts one and leaves it running until Ctrl-C (default 7401)
// Uses ports `port` (app) and `port + 1` (model). It runs the newest build; NBD=path picks another one.
import { spawn, execFileSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { devNull, tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";
import { startMockModel } from "./mock-model.mjs";

// An agent that NB Code started passes on the settings of its owner's app, with the addresses of real servers.
for (const name of Object.keys(process.env)) if (name.startsWith("NB_") && !name.startsWith("NB_BROWSER_")) delete process.env[name];
// The checks use none of the Git settings of whoever runs them. NB Code has those of its own home.
Object.assign(process.env, { GIT_CONFIG_GLOBAL: devNull, GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_COUNT: "0" });

const REPO = resolve(fileURLToPath(import.meta.url), "../../../..");
const KEYS = new Map();
/** The key for a running sandbox address, so browser checks bring one along like the desktop app does. */
export const keyFor = (base) => KEYS.get(base)?.() ?? null;
export const registerKey = (base, key) => KEYS.set(base, typeof key === "function" ? key : () => key);
export const unregisterKey = (base) => KEYS.delete(base);
/** The same prefix as `access::way_in` in the daemon. */
export const wayInOf = (key) => createHmac("sha256", key).update("tailscale serve").digest().subarray(0, 16).toString("hex");
/** The same file-link tag as `access_key::address_tag` and `keyed()` in `key.ts`. */
export const keyedWith = (key, address) => {
  const links = createHmac("sha256", key).update("links").digest().subarray(0, 16).toString("hex");
  const tag = createHmac("sha256", links).update(address).digest().subarray(0, 16).toString("hex");
  return `${address}${address.includes("?") ? "&" : "?"}k=${tag}`;
};
/** The newest build, so that nobody tries a change on the one from before it. */
export function daemon() {
  const program = process.env.NBD ?? ["release", "debug"].map((kind) => join(REPO, "target", kind, "nbd")).filter(existsSync).sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
  // NB Code looks for a program of this name to serve its tools, and its agents have none when there is none.
  if (program && !["nbd", "nbd.exe"].includes(basename(program))) throw new Error(`${program} has to be called nbd: put each build into a folder of its own`);
  return program;
}

/** The NB Browser beside that build, which it uses when nobody names another browser, as in the app that people install. */
export function bundledBrowser() {
  const program = join(dirname(daemon()), "blood-browser");
  return existsSync(program) ? program : undefined;
}

/** Starts a sandbox. `projects`, `threads` and `messages` size the made-up data; `onboarded: false` keeps the first-run screens, `router` is the address of the owner's own model router, or true for the scripted model, and `env`, or what it returns for the port, adds to what the daemon inherits. */
export async function startSandbox({ port = 7401, projects = 6, threads = 5, messages = 24, onboarded = true, router = false, apart = false, frontierFixture = false, env = {} } = {}) {
  const root = mkdtempSync(join(tmpdir(), "nb-e2e-"));
  const home = join(root, "home");
  // On a person's computer NB Code's folder lies in theirs. `apart` keeps the two apart: on a Mac what runs a stranger's
  // files can't read NB Code's, so Git would fail on a .gitconfig in there.
  const person = apart ? join(root, "person") : home;
  mkdirSync(home);
  if (apart) mkdirSync(person);
  const base = `http://127.0.0.1:${port}`;
  // The checks would talk to a server that an earlier run left behind.
  if (await fetch(base).then(() => true, () => false)) throw new Error(`port ${port} is in use`);
  const model = await startMockModel(port + 1);
  const log = openSync(join(root, "nbd.log"), "a");
  // The caller's names are what it would inherit from an agent that starts it. It must not act as that agent.
  const start = () => spawn(daemon(), [], {
    cwd: root,
    stdio: ["ignore", log, log],
    // Nor may it find the folders of the agents that belong to the person who runs the checks.
    env: { ...process.env, CLAUDE_CONFIG_DIR: undefined, CODEX_HOME: undefined, GIT_CONFIG_GLOBAL: undefined, ...(typeof env === "function" ? env(port) : env), HOME: person, NB_CODE_HOME: home, NB_CODE_BIND: `127.0.0.1:${port}`, NB_CODE_INTERNAL_URL: base, NB_CODE_THREAD_ID: "thread-elsewhere", NB_CODE_LANE_ID: "lane-elsewhere", NB_CODE_ROLE: "staging", NB_CODE_AGENT_REGISTRY: `http://127.0.0.1:${port + 1}/agents.json`, NB_CODE_WEB_DIST: join(REPO, "apps/web/dist"), ...(router ? { NB_FLEET_HARNESS_URL: router === true ? `http://127.0.0.1:${port + 1}` : router } : {}) },
  });
  let child = start();
  const ready = async () => {
    for (let i = 0; ; i++) {
      if (child.exitCode !== null || i > 120) throw new Error(`nbd did not start; see ${root}/nbd.log`);
      if (await fetch(`${base}/api/health`).then((r) => r.ok, () => false)) break;
      await new Promise((r) => setTimeout(r, 100));
    }
  };
  /** Ends the daemon with `signal` and starts it again on the same data: SIGKILL is a crash, SIGTERM a normal quit. */
  const restart = async (signal) => {
    const gone = new Promise((resolve) => child.once("exit", resolve));
    if (child.exitCode === null && child.signalCode === null) {
      child.kill(signal);
      await gone;
    }
    child = start();
    await ready();
  };
  const key = () => JSON.parse(readFileSync(join(home, "access-key.json"), "utf8"));
  const localhostBase = base.replace("127.0.0.1", "localhost");
  registerKey(base, key);
  registerKey(localhostBase, key);
  const api = async (method, path, body) => {
    const res = await fetch(base + path, { method, headers: { "content-type": "application/json", "x-nb-key": key() }, body: body === undefined ? undefined : JSON.stringify(body) });
    const text = await res.text();
    if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${text.slice(0, 300)}`);
    return text ? JSON.parse(text) : null;
  };
  /** Waits for the daemon to end, so that the next sandbox can have its port. */
  const close = async () => {
    unregisterKey(base);
    unregisterKey(localhostBase);
    if (child.exitCode === null && child.signalCode === null) {
      const gone = new Promise((resolve) => child.once("exit", resolve));
      child.kill();
      await gone;
    }
    model.close();
    if (process.env.E2E_LOGS && existsSync(root)) copyFileSync(join(root, "nbd.log"), join(process.env.E2E_LOGS, `nbd-${port}.log`));
    rmSync(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 500 });
  };
  try {
    await ready();
    if (onboarded) await api("POST", "/api/settings/onboarding", { completed: true });
    await api("POST", "/api/settings/providers", {
      id: "mock", display_name: "Mock model", ...(frontierFixture ? {provider_tier: "frontier"} : {}), driver: "open_ai_compat", enabled: true, base_url: `${base.replace(String(port), String(port + 1))}/v1`, default_model: "mock-1", allowed_models: ["mock-1"],
    });
    const made = [];
    for (let p = 0; p < projects; p++) {
      const dir = join(root, "work", `project-${p + 1}`);
      mkdirSync(join(dir, "src"), { recursive: true });
      const git = (...args) => execFileSync("git", ["-C", dir, ...args], { stdio: "ignore" });
      writeFileSync(join(dir, "README.md"), `# Project ${p + 1}\n`);
      writeFileSync(join(dir, "src/app.ts"), "export const a = 1;\n".repeat(40));
      git("init", "-qb", "main"); git("config", "user.name", "Test"); git("config", "user.email", "test@example.com"); git("add", "."); git("commit", "-qm", "init");
      if (p === 0) { writeFileSync(join(dir, "src/app.ts"), "export const a = 1;\n".repeat(38) + "export const added = 2;\n"); writeFileSync(join(dir, "notes.txt"), "new\n"); }
      const project = await api("POST", "/api/projects", { title: `Project ${p + 1}`, workspace_root: dir, default_provider: "mock", default_model: "mock-1", master_enabled: false });
      const list = [];
      for (let t = 0; t < threads; t++) list.push(await api("POST", `/api/projects/${project.id ?? project.project.id}/threads`, { title: `Thread ${t + 1} about the header`, provider_id: "mock", model: "mock-1" }));
      made.push({ project: project.project ?? project, dir, threads: list.map((thread) => thread.thread ?? thread) });
    }
    if (messages) {
      seedMessages(home, made, messages);
      // What the daemon didn't write itself becomes searchable when it starts.
      await restart("SIGTERM");
    }
    return { base, home, person, root, port, api, model, projects: made, get key() { return key(); }, get wayIn() { return wayInOf(key()); }, keyed: (address) => keyedWith(key(), address), get pid() { return child.pid; }, restart, close };
  } catch (error) {
    unregisterKey(base);
    unregisterKey(localhostBase);
    child.kill();
    model.close();
    throw error;
  }
}

function seedMessages(home, made, count) {
  const db = new DatabaseSync(join(home, "nb-code.sqlite"), { timeout: 15_000 });
  db.exec("PRAGMA busy_timeout=5000; BEGIN");
  const add = db.prepare("INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, metadata_json, tokens_in, tokens_out, provider_id, model, latency_ms, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)");
  const start = Date.parse("2026-01-05T09:00:00Z");
  for (const { project, threads } of made) {
    const epoch = db.prepare("SELECT id FROM epochs WHERE project_id=? ORDER BY epoch_number DESC").get(project.id).id;
    threads.forEach((thread, t) => {
      if (t === threads.length - 1) return; // The last thread stays empty: a new thread's page.
      for (let i = 0; i < count; i++) {
        const mine = i % 2 === 0;
        const text = mine ? `Please update the login header, step ${i / 2 + 1}.` : `I changed the **header** in \`src/app.ts\`.\n\n- Spacing is 8 px\n- Tests pass\n\n\`\`\`ts\nexport const gap = ${i};\n\`\`\`\n\n| Check | Result |\n| --- | --- |\n| Types | ok |`;
        const meta = mine ? {} : { tool_calls: 1, duration_ms: 4200, context: { tokens: 1200 + i * 300, cached: 900, window: 32000 }, tools: [{ id: `t${i}`, name: "read_file", arguments: "{\"path\":\"src/app.ts\"}", output: "export const a = 1;", status: "done" }] };
        add.run(`seed_${thread.id}_${i}`, project.id, epoch, thread.id, mine ? "user" : "assistant", text, JSON.stringify(meta), mine ? 0 : 1200, mine ? 0 : 90, mine ? null : "mock", mine ? null : "mock-1", mine ? null : 4200, new Date(start + t * 3_600_000 + i * 60_000).toISOString());
      }
    });
  }
  // The app does this for every message it saves.
  db.exec("INSERT INTO message_search (rowid, content, project_id, role) SELECT rowid, content, project_id, role FROM timeline_items WHERE id LIKE 'seed_%'");
  db.exec("COMMIT");
  db.close();
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const sandbox = await startSandbox({ port: Number(process.argv[2] ?? 7401) });
  console.log(`${sandbox.base}  home ${sandbox.home}`);
  for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, async () => { await sandbox.close(); process.exit(0); });
}
