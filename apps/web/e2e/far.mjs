/** Another device, on a network that fails when told to. It reaches the sandbox under a name of its own, as through
 *  `tailscale serve`, so the sandbox has to take `OWNER` for its owner. */
import http from "node:http";
import { registerKey, unregisterKey } from "./sandbox.mjs";

export const OWNER = { NB_CODE_ALLOWED_LOGINS: "owner@example.com" };

/** Notes what comes over each event connection, and every event as the app reads it. `__damage` spoils the next packed piece. */
export const WATCH = `(() => {
  const Socket = window.WebSocket, parse = JSON.parse;
  window.__lines = [];
  window.__read = [];
  JSON.parse = function (text, ...rest) {
    if (typeof text === "string" && text.startsWith('{"event":{') && !text.includes('"type":"ping"')) __read.push(text);
    return parse.call(this, text, ...rest);
  };
  window.WebSocket = class extends Socket {
    constructor(...args) {
      super(...args);
      if (!String(args[0]).includes("/api/events/ws")) return;
      const line = { url: String(args[0]), text: 0, packed: 0, bytes: 0, socket: this };
      window.__lines.push(line);
      this.addEventListener("open", () => { line.from = __read.length; line.opened = performance.now(); });
      this.addEventListener("message", (event) => {
        const { data } = event;
        line.at ??= performance.now();
        line[typeof data === "string" ? "text" : "packed"]++;
        line.bytes += data.byteLength ?? data.length;
        if (typeof data !== "string" && window.__damage) { window.__damage = false; new Uint8Array(data).fill(255); }
      });
    }
  };
})()`;

export async function farAway(sandbox, port) {
  const sockets = new Set();
  let cut = null, held = null, lost = null, meddler = null;
  const own = (headers) => ({ ...headers, host: `127.0.0.1:${sandbox.port}`, ...(headers.origin && { origin: sandbox.base }), "x-forwarded-for": "100.64.0.9", "tailscale-user-login": OWNER.NB_CODE_ALLOWED_LOGINS });
  const what = (request) => `${request.method} ${request.url}`;
  const pass = (request) => http.request({ host: "127.0.0.1", port: sandbox.port, path: `/${sandbox.wayIn}${request.url}`, method: request.method, headers: own(request.headers) });

  const server = http.createServer(async (request, response) => {
    if (cut?.test(what(request))) return request.socket.destroy();
    if (held?.pattern.test(what(request))) await held.over;
    const drop = lost?.test(what(request));
    if (drop) lost = null;
    const there = pass(request);
    there.on("response", (answer) => {
      if (drop) {
        answer.resume();
        return request.socket.destroy();
      }
      response.writeHead(answer.statusCode, answer.headers);
      answer.pipe(response);
      // When the daemon ends in the middle of its answer, the page would wait for the rest.
      answer.on("error", () => response.destroy());
    });
    there.on("error", () => response.destroy());
    request.pipe(there);
  });
  server.on("upgrade", (request, socket) => {
    if (cut?.test(what(request))) return socket.destroy();
    const there = pass(request);
    there.on("upgrade", (answer, other, first) => {
      const lines = Object.entries(answer.headers).map(([name, value]) => `${name}: ${value}`);
      socket.write(["HTTP/1.1 101 Switching Protocols", ...lines, "", ""].join("\r\n"));
      for (const [from, to] of [[socket, other], [other, socket]]) from.on("error", () => to.destroy()).on("close", () => to.destroy());
      socket.pipe(other);
      // What the daemon sent right behind its answer. A packed stream begins there.
      other.unshift(first);
      if (meddler?.pattern.test(what(request))) other.pipe(meddler.make()).pipe(socket);
      else other.pipe(socket);
    });
    there.on("response", () => socket.destroy());
    there.on("error", () => socket.destroy());
    there.end();
  });
  server.on("connection", (socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  const base = `http://phone.localhost:${port}`;
  // Its browser asks for a key of its own, and the computer says yes.
  const { key } = await (await fetch(`${base}/api/key/ask`, { method: "POST", headers: { "content-type": "application/json" }, body: "{}" })).json();
  const { waiting: [device] } = await sandbox.api("GET", "/api/devices");
  await sandbox.api("POST", `/api/devices/${device.id}/allow`);
  registerKey(base, key);

  return {
    base,
    /** Nothing that matches gets through any more, and what is open breaks off. */
    cut(pattern = /./) {
      cut = pattern;
      for (const socket of sockets) socket.destroy();
    },
    mend: () => { cut = null; },
    /** Requests that match wait until the returned function is called. */
    hold(pattern) {
      let go;
      held = { pattern, over: new Promise((resolve) => { go = resolve; }) };
      return () => { held = null; go(); };
    },
    /** What the daemon sends over live connections that match goes through a stream from `make`. */
    meddle: (pattern, make) => { meddler = { pattern, make }; },
    /** The next request that matches arrives, but its answer gets lost. */
    loseAnswer: (pattern) => { lost = pattern; },
    close() {
      unregisterKey(base);
      for (const socket of sockets) socket.destroy();
      server.close();
    },
  };
}
