// While someone has a Chrome window open, agents work in the same browser. They still see their pages at once, and the
// one that its owner looks at stays in front.
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { chromePorts, connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

// E2E_CHROME=…/e2e/listening-chrome.sh shows the windows, on a computer with a screen.
const hidden = process.env.E2E_CHROME ?? fileURLToPath(new URL("../hidden-chrome.sh", import.meta.url));
export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_REAL_CHROME_BIN: hidden } };

const PAGE = `<!doctype html><title>Shop</title><body style="margin:0;background:#fff"><h1>Shop</h1><input name="note">
  <button style="position:absolute;left:100px;top:200px;width:200px;height:60px" onclick="document.body.style.background = '#000'; document.title = 'Bought'">Buy</button>`;

export default async function ({ sandbox, check }) {
  const web = createServer((_, answer) => answer.setHeader("content-type", "text/html").end(PAGE));
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const at = (path) => `http://127.0.0.1:${sandbox.port + 10}/${path}`;
  const { threads } = sandbox.projects[0];
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id });
  const timed = async (name, args) => {
    const started = Date.now();
    const answer = await agent.call(name, { ...args, include_image: true });
    return { ...answer, took: Date.now() - started };
  };
  const tabs = async () => {
    const lists = chromePorts(sandbox.home).map((port) => fetch(`http://127.0.0.1:${port}/json/list`).then((listed) => listed.json(), () => []));
    return (await Promise.all(lists)).flat().filter(({ type }) => type === "page").map(({ url }) => url);
  };
  try {
    const before = (await timed("computer_open", { url: at("before") })).data.session_id;
    const own = (await sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: at("own") })).session_id;
    const inFront = async () => (await sandbox.api("POST", `/api/browser/sessions/${own}/evaluate`, { script: "document.visibilityState" })).result.value;

    const moved = await timed("computer_observe", { session_id: before });
    check("a page that was open before gives a picture beside the window", moved.picture && moved.data.url === at("before"), [moved.took, moved.text.slice(0, 300)]);

    const opened = await timed("computer_open", { url: at("agent") });
    const session_id = opened.data.session_id;
    const looks = [];
    for (let i = 0; i < 6; i++) looks.push(await timed("computer_observe", { session_id }));
    check("each look at a new one gives a picture, and none waits for Chrome to give up", [opened, ...looks].every(({ picture, took }) => picture && took < 10_000), [opened.took, looks.map(({ picture, took }) => [!!picture, took])]);

    const white = looks.at(-1).picture;
    const buy = looks.at(-1).data.elements.find(({ text, name }) => /Buy/.test(text ?? name));
    const bought = await timed("computer_act", { session_id, action: "click_index", index: buy?.index });
    const after = await timed("computer_observe", { session_id });
    check("the picture shows what a click did", after.data.title === "Bought" && after.picture && after.picture !== white, [bought.text.slice(0, 200), after.data.title]);
    // Another site is drawn by another program.
    const elsewhere = [await timed("computer_open", { session_id, url: at("agent").replace("127.0.0.1", "localhost") })];
    for (let i = 0; i < 3; i++) elsewhere.push(await timed("computer_observe", { session_id }));
    check("also after it went to another site", elsewhere.every(({ picture, took }) => picture && took < 10_000), elsewhere.map(({ picture, took }) => [!!picture, took]));
    check("the page of the window's owner stays in front", (await inFront()) === "visible", await inFront());

    for (const id of [before, session_id]) await agent.call("computer_close", { session_id: id });
    const left = await poll(async () => (await tabs()).join() === at("own"));
    check("nothing but their page is left once the agent is done", left, await tabs());

    // NB Code quits as for an update. The owner's page comes back in a window, and the agent's when it looks again.
    const third = (await timed("computer_open", { url: at("third") })).data.session_id;
    await sandbox.restart("SIGTERM");
    const modes = async () => (await sandbox.api("GET", "/api/browser/sessions")).sessions.map(({ session_id, mode }) => `${session_id} ${mode}`);
    const back = await poll(async () => (await modes()).join() === `${own} real_chrome`, 20_000);
    check("only the owner's page opens again by itself after a restart", back && (await poll(async () => (await tabs()).join() === at("own"))), [own, await modes(), await tabs()]);
    const again = await timed("computer_observe", { session_id: third });
    check("the agent's goes on where it was", again.picture && again.data?.url === at("third"), [again.took, again.text.slice(0, 300)]);

    // The owner closes their window.
    await sandbox.api("DELETE", `/api/browser/sessions/${own}`);
    const alone = await timed("computer_observe", { session_id: third });
    check("an agent still sees its page after the owner closed theirs", alone.picture && alone.data?.url === at("third") && alone.took < 10_000, [alone.took, alone.text.slice(0, 300)]);
    await sandbox.restart("SIGTERM");
    const alive = await poll(async () => (await modes()).length > 0, 3000);
    check("and no window opens after a restart then", !alive && !(await tabs()).length, [await modes(), await tabs()]);
    const last = await timed("computer_observe", { session_id: third });
    check("while the agent's page is still there for it", last.picture && last.data?.url === at("third"), [last.took, last.text.slice(0, 300)]);
  } finally {
    agent.close();
    web.closeAllConnections();
    web.close();
  }
}
