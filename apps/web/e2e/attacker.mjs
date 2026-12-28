// What the checks that attack pages share: a chat's tools without the tools, so that they can say anything.
import { networkInterfaces } from "node:os";
import { poll } from "./helpers.mjs";

export const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
/** The headers with which the tools of a chat, or of a helper of it, name it. */
export const chat = (thread, lane) => ({ "x-nb-asker": thread.id, ...(lane && { "x-nb-helper": lane.id }) });
/** At this place of a page, for a click by coordinates. */
export const at = (top) => `style="position:absolute;left:0;top:${top}px;width:300px;height:40px;border:0;margin:0"`;

/** Addresses of this computer that count as other sites. One that is only reached as `localhost` asks no questions. */
export const sites = (port) =>
  Object.values(networkInterfaces()).flat().filter((net) => !net.internal && net.family === "IPv4").map((net) => `http://${net.address}:${port}`);

/** What the agents of a project may do without a question: `propose` asks, `full_bypass` doesn't. */
export const mayDo = (sandbox, { project }, autonomy_policy) =>
  sandbox.api("PATCH", `/api/projects/${project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy });
export const inSandbox = (sandbox, thread) => sandbox.api("PATCH", `/api/threads/${thread.id}`, { sandbox_mode: "workspace_write" });

const given = new Map();
/** Asks with the owner's key and these headers. Without headers it is the person. */
export const asking = (sandbox, headers = {}, ms = 60_000) => async (method, path, body) => {
  const began = new Date().toISOString();
  let answer, said;
  try {
    answer = await fetch(sandbox.base + path, {
      method,
      headers: { "content-type": "application/json", "x-nb-key": sandbox.key, ...headers },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.timeout(ms),
    });
    said = await answer.text();
  } catch (e) {
    const text = `UNANSWERED ${began} ${method} ${path} ${JSON.stringify(body)?.slice(0, 250)} ${JSON.stringify(headers)}: ${e}`;
    console.log(text);
    const get = (p) => fetch(sandbox.base + p, { headers: { "x-nb-key": sandbox.key }, signal: AbortSignal.timeout(10_000) }).then((r) => r.json()).catch((x) => String(x));
    for (const [n, t] of sandbox.projects[0].threads.entries()) {
      const open = (await get(`/api/threads/${t.id}/state?limit=1`)).active_run?.pending_input;
      if (open || t.id === headers["x-nb-asker"]) console.log("THREAD", n, t.id, "open question:", JSON.stringify(open ?? null).slice(0, 400), "answers given:", JSON.stringify(given.get(t.id) ?? []));
    }
    console.log("SESSIONS", JSON.stringify(await get("/api/browser/sessions")).slice(0, 6000));
    throw new Error(text);
  }
  let data = {};
  try { data = JSON.parse(said); } catch {}
  // Any other error can come after something was done.
  return { status: answer.status, refused: [401, 403, 404].includes(answer.status), said, error: data.error, page: data.observation, data };
};

/** Watches a page live. `got` is what arrived, and `sees()` whether that is more than "no". */
export async function watching(sandbox, id, { headers = {}, query = "" } = {}) {
  const socket = new WebSocket(`${sandbox.base.replace("http", "ws")}/api/browser/sessions/${id}/live${query}`, { protocols: ["nb-code", `nb-key.${sandbox.key}`], headers });
  const got = [];
  socket.binaryType = "arraybuffer";
  socket.onmessage = ({ data }) => got.push(typeof data === "string" ? JSON.parse(data) : { type: "picture" });
  await new Promise((done) => (socket.onopen = socket.onerror = done));
  const send = (...all) => all.flat().forEach((one) => socket.send(JSON.stringify(one)));
  const control = () => got.findLast(({ type }) => type === "control");
  return {
    got, send, control,
    sees: () => poll(() => got.some(({ type }) => type !== "gone") || socket.readyState > 1 || got.length, 3000).then(() => got.some(({ type }) => type !== "gone")),
    has: (who, yours) => poll(() => control()?.who === who && (yours === undefined || control().yours === yours), 10_000),
    close: () => socket.close(),
  };
}

export const press = (y) => ["pressed", "released"].map((kind) => ({ type: "mouse", kind, x: 50, y, button: "left", buttons: kind === "pressed" ? 1 : 0, clicks: 1, modifiers: 0 }));

/**
 * Does something as an agent and gives these answers, by their first words, to what its person is asked in `thread`.
 * `meanwhile` runs once, while the first question is open. Returns the answer with the questions.
 */
export async function answering(sandbox, thread, doing, answers = [], meanwhile = async () => {}) {
  let done = false;
  const result = doing.finally(() => (done = true));
  result.catch(() => {});
  const asked = [];
  while (!done) {
    const open = (await sandbox.api("GET", `/api/threads/${thread.id}/state?limit=1`)).active_run?.pending_input;
    if (!open || asked.at(-1)?.id === open.request_id) { await wait(50); continue; }
    if (!asked.length) await meanwhile();
    asked.push({ id: open.request_id, text: open.question });
    const words = answers.shift() ?? "Don't allow";
    const options = open.options.map((option) => option.label ?? option);
    given.set(thread.id, [...(given.get(thread.id) ?? []), [new Date().toISOString(), open.question.slice(0, 120), words]]);
    await sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer: options.find((option) => option.startsWith(words)) ?? words, request_id: open.request_id });
  }
  return { ...(await result), questions: asked.map(({ text }) => text) };
}
