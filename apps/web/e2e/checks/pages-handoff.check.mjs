// Two people, or one with a computer and a phone, look at the same page. Only the view that took over uses it or gives
// it back, and one that is gone doesn't keep it.
import { createServer } from "node:http";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

const PAGE = `<!doctype html><title>0</title><body style="margin:0;height:4000px"><input style="position:absolute;left:100px;top:100px;width:200px;height:40px">
  <button style="position:absolute;left:100px;top:200px;width:200px;height:60px" onclick="document.title++">Buy</button>
  <button style="position:absolute;left:100px;top:300px;width:200px;height:60px" onclick="document.title = confirm('Sure?')">Ask</button>`;
const press = (x, y) => ["pressed", "released"].map((kind) => ({ type: "mouse", kind, x, y, button: "left", buttons: kind === "pressed" ? 1 : 0, clicks: 1, modifiers: 0 }));
const BUY = press(200, 230);
const ASK = press(200, 330);
const FIELD = press(200, 120);
const WAITS = 1500;

export default async function ({ sandbox, check }) {
  const web = createServer((_, answer) => answer.setHeader("content-type", "text/html").end(PAGE));
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const [{ id }] = sandbox.projects[0].threads;
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: id });
  const later = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const sockets = [];

  /** Looks at a page as the app does. One that is `lost` has no network any more: it says nothing, and not goodbye. */
  const view = async (session_id) => {
    const socket = new WebSocket(`${sandbox.base.replace("http", "ws")}/api/browser/sessions/${session_id}/live`, ["nb-code", `nb-key.${sandbox.key}`]);
    sockets.push(socket);
    const it = { notes: [], lost: false, close: () => socket.close() };
    it.send = (...all) => all.flat().forEach((one) => socket.send(JSON.stringify(one)));
    it.control = () => it.notes.findLast(({ type }) => type === "control");
    it.has = (who, yours) => poll(() => it.control()?.who === who && it.control().yours === yours, 5000);
    socket.binaryType = "arraybuffer";
    socket.onmessage = ({ data }) => (typeof data === "string" ? it.notes.push(JSON.parse(data)) : it.lost || it.send({ type: "drawn" }));
    await new Promise((opened, failed) => ((socket.onopen = opened), (socket.onerror = failed)));
    it.send({ type: "view", width: 800 });
    await poll(() => it.control());
    return it;
  };
  const open = async (name) => (await agent.call("computer_open", { url: `http://127.0.0.1:${sandbox.port + 10}/${name}` })).data.session_id;
  const run = async (session_id, script) => (await sandbox.api("POST", `/api/browser/sessions/${session_id}/evaluate`, { script })).result.value;
  const title = (session_id) => run(session_id, "document.title");
  const isTitle = (session_id, wanted) => poll(async () => (await title(session_id)) === wanted, 5000);

  const twoViews = async () => {
    const page = await open("two");
    const [mine, other] = [await view(page), await view(page)];
    mine.send({ type: "take_over" });
    check("both views hear who has the page", (await mine.has("person", true)) && (await other.has("person", false)), [mine.control(), other.control()]);

    let done = false;
    const waits = agent.call("computer_act", { session_id: page, action: "eval_js", script: "document.title = 'agent'" }).then((answer) => ((done = true), answer));
    other.send(BUY, FIELD, { type: "text", text: "other" }, { type: "wheel", x: 5, y: 5, dx: 0, dy: 900, modifiers: 0 }, { type: "find", text: "Ask", step: 1 }, { type: "take_over" }, { type: "give_back" });
    await later(WAITS);
    const after = await run(page, "[document.title, document.querySelector('input').value, scrollY].join()");
    check("nothing the other one does reaches the page", after === "0,,0", after);
    check("and it can't take the page or give it back", !done && (await mine.has("person", true)) && (await other.has("person", false)), [done, other.control()]);
    const told = other.notes.filter(({ type, message }) => type === "failed" && /another window/.test(message)).length;
    check("it hears why, but not for each key", told === 4, told); // two clicks, taking over, giving back

    mine.send(BUY, FIELD, { type: "text", text: "mine" });
    check("the one that has it goes on", (await isTitle(page, "1")) && (await poll(async () => (await run(page, "document.querySelector('input').value")) === "mine", 5000)));
    mine.send(ASK);
    await poll(() => other.notes.some(({ type }) => type === "question"), 5000);
    other.send({ type: "answer", accept: true });
    await later(WAITS);
    const asked = mine.notes.findLast(({ type }) => type === "question" || type === "answered");
    check("only it answers what the page asks", asked?.type === "question", asked);
    mine.send({ type: "answer", accept: false });
    // A script asks over another connection, and no script runs before the answer has arrived.
    await poll(() => mine.notes.findLast(({ type }) => type === "question" || type === "answered").type === "answered", 5000);
    check("and that answer counts", await isTitle(page, "false"), await title(page));

    mine.send({ type: "give_back" });
    const answer = await waits;
    check("an agent that waited looks again first", /given it back/.test(answer.text) && (await title(page)) === "false", answer.text.slice(0, 200));

    other.send({ type: "take_over" });
    await other.has("person", true);
    mine.send({ type: "give_back" });
    await later(WAITS);
    check("a late \"Give back\" doesn't end what another one took", (await other.has("person", true)) && (await mine.has("person", false)), mine.control());
    other.send({ type: "give_back" });
    check("then nobody has it", (await mine.has("nobody")) && (await other.has("nobody")), mine.control());
  };

  const reloaded = async () => {
    const page = await open("reloaded");
    const [mine, other] = [await view(page), await view(page)];
    mine.send({ type: "take_over" });
    await other.has("person", false);
    mine.close();
    check("a view that closed leaves the page to the others", await other.has("person", true), other.control());
    const again = await view(page);
    again.send(BUY);
    check("one that was loaded again goes on", (await isTitle(page, "1")) && (await again.has("person", true)) && (await other.has("person", false)), again.control());
    const closed = Date.now();
    again.close();
    const free = await poll(() => other.control().who === "nobody", 75_000);
    check("and after a minute agents go on, although someone still watches", free && Date.now() - closed > 55_000, [Date.now() - closed, other.control()]);
  };

  const lost = async () => {
    const page = await open("lost");
    const [mine, other] = [await view(page), await view(page)];
    mine.send({ type: "take_over" });
    await other.has("person", false);
    other.send({ type: "take_over" });
    await later(10_000);
    check("a view that only watches its page keeps it", await other.has("person", false), other.control());
    mine.lost = true;
    const asked = Date.now();
    other.send({ type: "take_over" });
    const free = await poll(() => other.control().yours, 15_000);
    check("one that lost its network does not", free, [Date.now() - asked, other.control()]);
    other.send({ type: "take_over" }, BUY);
    check("so its owner goes on elsewhere", (await isTitle(page, "1")) && (await mine.has("person", false)), mine.control());
  };

  try {
    await Promise.all([twoViews(), reloaded(), lost()]);
  } finally {
    for (const socket of sockets) socket.close();
    agent.close();
    web.closeAllConnections();
    web.close();
  }
}
