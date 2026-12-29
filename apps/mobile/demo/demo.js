// The demo in the apps. It runs before the page and answers it from `__nbDemoData` (`data.json`, recorded by
// `capture.mjs`), so that the page works without a computer, an account or a network. A yes, a no and a message change
// what the page is told next, and nothing else happens anywhere.
(() => {
  const demo = window.__nbDemoData;
  const answers = demo.get;
  /** For a question whose ending differs from the recorded one. */
  const byPath = new Map(Object.keys(answers).map((key) => [key.split("?")[0], key]));
  const listeners = new Set();
  let added = 0;

  window.__nbKey = "demo";
  // What an earlier visit left of answers on their way would be sent to made-up threads again.
  localStorage.clear();
  history.replaceState(null, "", demo.start);

  const reply = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
  const statesOf = (threadId) => Object.entries(answers).filter(([key]) => key.startsWith(`/api/threads/${threadId}/state`)).map(([, state]) => state);

  function tell(threadId, type) {
    const data = JSON.stringify({ thread_id: threadId, project_id: statesOf(threadId)[0]?.thread.project_id ?? "", event: { type } });
    for (const socket of listeners) socket.onmessage?.(new MessageEvent("message", { data }));
  }

  function say(threadId, role, content) {
    for (const state of statesOf(threadId)) {
      const last = state.timeline.at(-1);
      state.timeline.push({
        ...last,
        id: `demo_more_${++added}`,
        role,
        content,
        metadata: {},
        metadata_json: "{}",
        created_at: new Date().toISOString(),
      });
    }
    tell(threadId, "thread_updated");
  }

  function decide(approved) {
    for (const state of statesOf(demo.thread)) state.approvals = [];
    for (const [key, value] of Object.entries(answers)) if (key.startsWith("/api/status")) value.pending_approvals = 0;
    say(
      demo.thread,
      "assistant",
      approved
        ? "Built the tile index: 1,284 tiles in 9 seconds. The map now opens without signal.\n\n*This is the demo, so nothing was really run.*"
        : "All right, I won’t build it. Tell me what to do instead.\n\n*This is the demo, so nothing was really run.*",
    );
    tell(demo.thread, "approval_decided");
    if (approved) void notice();
  }

  /** Shows what a notice of the app looks like. */
  async function notice() {
    if (Notification.permission === "default") await Notification.requestPermission();
    setTimeout(() => new Notification("Demo: Trail Maps is done", { body: "The tile index is built.", tag: "demo" }), 2000);
  }

  function act(path, body) {
    if (path === `/api/approvals/${demo.approval}/decide`) {
      decide(Boolean(body.approved));
      return reply({ ok: true });
    }
    const message = /^\/api\/threads\/([^/]+)\/(send|steer|input)$/.exec(path);
    if (message) {
      const [, threadId] = message;
      say(threadId, "user", body.content ?? body.answer ?? "");
      setTimeout(() => say(threadId, "assistant", "This is the demo, so no agent is at work. Connect your own computer to talk to yours."), 700);
      return reply({ ok: true, mode: "reply_turn" });
    }
    if (path.endsWith("/predict-reply")) return reply({ text: null });
    return reply({ error: "Not part of the demo. Connect your own computer for this." }, 409);
  }

  const plain = window.fetch.bind(window);
  window.fetch = async (input, init) => {
    const url = new URL(input instanceof Request ? input.url : input, location.href);
    if (!url.pathname.startsWith("/api/")) return plain(input, init);
    const method = (init?.method ?? (input instanceof Request ? input.method : "GET")).toUpperCase();
    if (method === "POST" && url.pathname.endsWith("/changes/patches") && answers[url.pathname]) {
      return reply(answers[url.pathname]);
    }
    if (method !== "GET") return act(url.pathname, typeof init?.body === "string" ? JSON.parse(init.body) : {});
    const found = answers[url.pathname + url.search] ?? answers[byPath.get(url.pathname)];
    return found ? reply(found) : reply({ error: "Not part of the demo." }, 404);
  };

  /** The line on which a computer would say what changes. */
  window.WebSocket = class {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    readyState = 0;
    constructor(address) {
      if (!String(address).includes("/api/events")) return;
      listeners.add(this);
      setTimeout(() => {
        this.readyState = 1;
        this.onopen?.();
        // The page takes a quiet line for a lost one.
        this.beat = setInterval(() => tell("", "ping"), 15_000);
        tell("", "ping");
      });
    }
    send() {}
    close() {
      this.readyState = 3;
      listeners.delete(this);
      clearInterval(this.beat);
    }
  };
})();
