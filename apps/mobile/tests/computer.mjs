// A computer to try the apps against: the sandbox with the made-up projects, reached over a network that a test can cut.
//   cd apps/web && bun install && bun run build && cd ../..
//   cargo build -p nb-daemon
//   node apps/mobile/tests/computer.mjs
// The apps connect to port 7440 (on an Android emulator after `adb reverse tcp:7440 tcp:7440`). A test steers it on 7441.
import { createServer, request } from "node:http";
import { connect } from "node:net";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { startWorld } from "../demo/world.mjs";

const SANDBOX = 7431, APPS = 7440, CONTROL = 7441;
const computer = await startWorld(SANDBOX);
const [project] = computer.world;
const [thread] = project.threads;

/** "on", "off", or "lose": the next decision arrives, and its reply doesn't. */
let net = "on";
const open = new Set();
const forward = (from, to) => request({ port: SANDBOX, path: from.url, method: from.method, headers: from.headers }, to);
const apps = createServer((from, reply) => {
  const isLost = net === "lose" && from.method === "POST" && /\/(decide|input)(\?|$)/.test(from.url);
  if (isLost) net = "on";
  const through = forward(from, (answer) => {
    if (isLost) return answer.resume().on("end", () => from.socket.destroy());
    reply.writeHead(answer.statusCode, answer.headers);
    answer.pipe(reply);
  });
  through.on("error", () => from.socket.destroy());
  from.pipe(through);
});
apps.on("upgrade", (from, socket, head) => {
  const through = connect(SANDBOX, "127.0.0.1", () => {
    const headers = from.rawHeaders.reduce((all, text, at) => all + (at % 2 ? `${text}\r\n` : `${text}: `), "");
    through.write(`${from.method} ${from.url} HTTP/1.1\r\n${headers}\r\n`);
    through.write(head);
    socket.pipe(through).pipe(socket);
  });
  for (const end of [socket, through]) {
    open.add(end);
    end.on("error", () => {}).on("close", () => { open.delete(end); socket.destroy(); through.destroy(); });
  }
});
apps.on("connection", (socket) => {
  if (net === "off") return socket.destroy();
  open.add(socket);
  socket.on("close", () => open.delete(socket));
});

const database = (read) => {
  const db = new DatabaseSync(join(computer.home, "nb-code.sqlite"));
  db.exec("PRAGMA busy_timeout=5000");
  try { return read(db); } finally { db.close(); }
};
// The made-up projects come with a request that waits. A test asks for its own, one at a time.
database((db) => db.exec("DELETE FROM approvals"));
const steps = {
  /** An address that lets one device in, on the thread that asks. */
  async link() {
    const { address } = await computer.api("POST", "/api/devices/link");
    const code = new URL(address).hash;
    return { address: `http://127.0.0.1:${APPS}/?project=${project.id}&thread=${thread.id}${code}` };
  },
  /** The person lets the browsers in that wait, as they would on the computer. */
  async allow() {
    const { waiting } = await computer.api("GET", "/api/devices");
    for (const one of waiting) await computer.api("POST", `/api/devices/${one.id}/allow`);
    return {};
  },
  ask: ({ id }) => ({ id: computer.askToRun(id) }),
  /** No request waits any more, as before a test that is tried again. */
  clear() {
    database((db) => db.exec("DELETE FROM approvals"));
    return {};
  },
  /** How the request stands, and how often the agent was told to go on. */
  async approval({ id }) {
    const status = database((db) => db.prepare("SELECT status FROM approvals WHERE id=?").get(id)?.status ?? "none");
    const { messages } = await computer.api("GET", `/api/threads/${thread.id}/messages?limit=200`);
    return { status, told: messages.filter((message) => message.content.includes(`digest_${id}`)).length };
  },
  /** Somebody answers on another screen. */
  async decide({ id, approved }) {
    await computer.api("POST", `/api/approvals/${id}/decide`, { approved: approved === "true" });
    return {};
  },
  net({ mode }) {
    net = mode;
    if (mode === "off") for (const socket of open) socket.destroy();
    return { net };
  },
  async restart() {
    await computer.restart("SIGKILL");
    return {};
  },
};
const control = createServer(async (from, reply) => {
  const url = new URL(from.url, "http://control");
  try {
    const answer = await steps[url.pathname.slice(1)](Object.fromEntries(url.searchParams));
    // A test pauses long enough for a connection that is kept to be closed under its next request.
    reply.writeHead(200, { "content-type": "application/json", connection: "close" }).end(JSON.stringify(answer));
  } catch (error) {
    reply.writeHead(500).end(String(error.message ?? error));
  }
});

apps.listen(APPS, "127.0.0.1");
control.listen(CONTROL, "127.0.0.1", () => console.log(`Apps connect to http://127.0.0.1:${APPS}, tests steer http://127.0.0.1:${CONTROL}`));
for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, async () => { await computer.close(); process.exit(0); });
