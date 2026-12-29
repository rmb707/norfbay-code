import { execFileSync, spawn, spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { availableParallelism, loadavg } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

/**
 * How long to wait for something that usually takes `ms`. Everything takes several times as long while other builds keep
 * the computer busy. Short waits stay short, because those check that something happens at once.
 */
export const patient = (ms) => (ms < 2000 ? ms : ms * Math.min(6, Math.max(1, Math.round(loadavg()[0] / availableParallelism() / 2))));

/** Waits for something outside the page, such as a file or a process. */
export async function poll(done, ms = 6000) {
  for (const end = Date.now() + patient(ms); Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 50))) if (await done()) return true;
  return false;
}

/** Calls `each` with every message of a stream, in which a zero byte ends one. */
export function messages(from, each) {
  let begun = [];
  from.on("data", (piece) => {
    for (let end; (end = piece.indexOf(0)) >= 0; piece = piece.subarray(end + 1)) {
      each(Buffer.concat([...begun, piece.subarray(0, end)]));
      begun = [];
    }
    begun.push(piece);
  });
}
export const pass = (to) => (message) => to.write(Buffer.concat([message, Buffer.from([0])]));

/** The programs that draw pages, of the sandbox in this folder only. */
export const drawing = (home) => {
  const rows = execFileSync("ps", ["axww", "-o", "pid=,ppid=,command="], { encoding: "utf8", maxBuffer: 64 << 20 })
    .split("\n")
    .map((line) => /^\s*(\d+)\s+(\d+)\s+(.+)$/.exec(line))
    .filter(Boolean)
    .map(([, pid, ppid, cmd]) => ({ pid: Number(pid), ppid: Number(ppid), cmd }));
  const nbParents = new Set(
    rows.filter(({ cmd }) => cmd.includes("blood-browser") && cmd.includes("--remote-debugging-pipe") && cmd.includes(home)).map(({ pid }) => pid)
  );
  return rows
    .filter(
      ({ ppid, cmd }) =>
        (cmd.includes("--type=renderer") && cmd.includes(home)) ||
        (nbParents.has(ppid) && (cmd.includes("__cdp-page") || cmd.includes("__cdp-pool-page")))
    )
    .map(({ pid }) => pid);
};

/** Ends them, as a crash does. One can be gone already. */
export function crash(home) {
  for (const pid of drawing(home)) try { process.kill(pid, "SIGKILL"); } catch (error) { if (error.code !== "ESRCH") throw error; }
}

/** Everything that runs on this computer. */
export function programs() {
  const [program, ...how] = process.platform === "win32"
    ? ["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process | % { \"$($_.ProcessId) $($_.ParentProcessId) $($_.CommandLine)\" }"]
    : ["ps", "axww", "-o", "pid,ppid,command"];
  const running = execFileSync(program, how, { encoding: "utf8", maxBuffer: 64 << 20 }).split("\n");
  return running.map((line) => ({ pid: parseInt(line, 10), parent: parseInt(line.trim().split(/\s+/)[1], 10), line }));
}

/** The Chromes whose folder starts like this, with all programs that belong to each. */
export function chromes(folder) {
  const found = programs().map((one) => ({ ...one, folder: one.line.match(/--user-data-dir=(\S+)/)?.[1], isMain: !one.line.includes(" --type=") }));
  return found.filter((one) => one.folder?.startsWith(folder));
}

/** Their control ports, which only `listening-chrome.sh` opens. */
export const chromePorts = (folder) => [...new Set(chromes(folder).map((one) => one.folder))].flatMap((own) => {
  try { return [readFileSync(join(own, "DevToolsActivePort"), "utf8").split("\n")[0]]; } catch { return []; }
});

/** The ports on which any of these programs takes connections. */
export function listening(pids) {
  if (!pids.length) return [];
  const [program, ...how] = process.platform === "darwin" ? ["lsof", "-nP", "-iTCP", "-sTCP:LISTEN", "-a", "-p", pids.join()] : ["ss", "-ltnpH"];
  const lines = (spawnSync(program, how, { encoding: "utf8" }).stdout ?? "").split("\n");
  return lines.filter((line) => pids.some((pid) => line.includes(process.platform === "darwin" ? ` ${pid} ` : `pid=${pid},`)));
}

/** Page expression for the button with this text. */
export const button = (text, scope = "document") => `[...(${scope}?.querySelectorAll("button") ?? [])].find((b) => b.textContent.trim() === ${JSON.stringify(text)})`;

/** Page expression for the open dialog. */
export const DIALOG = `document.querySelector('[role="dialog"][aria-modal="true"]')`;

function toolSaid({ result, error }) {
  if (error) return { failed: true, text: error.message };
  const text = result.content.filter((block) => block.type === "text").map((block) => block.text).join("\n");
  let data;
  try { data = JSON.parse(result.content[0].text); } catch {}
  return { failed: result.isError, text, data, picture: result.content.find((block) => block.type === "image")?.data };
}

/** An MCP client over HTTP, as agents that share NB Code's tools use it. */
export function connectTo(url, headers) {
  const request = async (method, params) => {
    const response = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json, text/event-stream", ...headers },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
    });
    const text = await response.text();
    const line = text.split("\n").find((line) => line.startsWith("data:"));
    try { return JSON.parse(line ? line.slice(5) : text); } catch { return { error: { message: text } }; }
  };
  return { request, call: async (name, args = {}) => toolSaid(await request("tools/call", { name, arguments: args })), close() {} };
}

/** An MCP client over stdio, for `nbd mcp-stdio` and the Python client. */
export function connect(command, args, env) {
  const child = spawn(command, args, { env: { ...process.env, ...env }, stdio: ["pipe", "pipe", "inherit"] });
  const waiting = new Map(), stray = [];
  let next = 0;
  createInterface({ input: child.stdout }).on("line", (line) => {
    const reply = JSON.parse(line), done = waiting.get(reply.id);
    waiting.delete(reply.id);
    done ? done(reply) : stray.push(reply);
  });
  const write = (line) => child.stdin.write(line + "\n");
  const request = (method, params, id = ++next) => new Promise((resolve) => {
    waiting.set(id, resolve);
    setTimeout(resolve, 60_000, { error: { message: `${params?.name ?? method} did not answer within a minute` } }).unref();
    write(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
  });
  child.on("exit", () => waiting.forEach((done) => done({ error: { message: `${command} ended` } })));
  const called = new Set();
  const call = async (name, args = {}) => {
    called.add(name);
    return toolSaid(await request("tools/call", { name, arguments: args }));
  };
  const cancel = (id) => { waiting.delete(id); write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: id } })); };
  return { request, call, cancel, write, stray, called, close: () => child.kill() };
}

/** Models that the owner of this sandbox trained: their names start with `acme-`. */
export function trainOwnModels({ home }) {
  const file = `${home}/settings.json`;
  const settings = JSON.parse(readFileSync(file, "utf8"));
  writeFileSync(file, JSON.stringify({ ...settings, own_models: { prefix: "acme-", badge: "ACM", title: "Acme's own model" } }));
}

/** What a person holds down for the shortcuts of this system: for `page.key`, and as a mouse click has it. */
export const [HELD, HELD_BIT] = process.platform === "darwin" ? ["m", 4] : ["c", 2];
