// Someone opens a window while an agent has a page, and Chrome stops answering just as the page moves there. The agent
// gets its page all the same, and no empty tab stays with the owner.
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { chromePorts, chromes, connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

const hidden = fileURLToPath(new URL("../hidden-chrome.sh", import.meta.url));
export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_REAL_CHROME_BIN: hidden } };

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export default async function ({ sandbox, check }) {
  const web = createServer((_, answer) => answer.setHeader("content-type", "text/html").end("<!doctype html><title>Shop</title><h1>Shop</h1>"));
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const at = (path) => `http://127.0.0.1:${sandbox.port + 10}/${path}`;
  const { threads } = sandbox.projects[0];
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id });
  const tabsOf = async (port) => {
    const listed = await fetch(`http://127.0.0.1:${port}/json/list`).then((answer) => answer.json(), () => []);
    return listed.filter(({ type }) => type === "page").map(({ url }) => url);
  };
  const tabs = async () => (await Promise.all(chromePorts(sandbox.home).map(tabsOf))).flat();
  let stopped = [];
  try {
    const { session_id } = (await agent.call("computer_open", { url: at("agent") })).data;
    let opened = false;
    const opens = sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: at("own") }).finally(() => (opened = true));
    // Everything is looked up before the tab is there, because it moves within milliseconds. On a Mac it needs no tab.
    let window, programs;
    while (!opened && !stopped.length) {
      for (const port of window ? [window] : chromePorts(sandbox.home)) {
        const now = await tabsOf(port);
        if (window && now.length === 2) stopped = programs;
        if (window || !now.includes(at("own"))) continue;
        programs = chromes(sandbox.home).filter(({ isMain }) => isMain).map(({ pid }) => pid);
        window = port;
      }
    }
    for (const pid of stopped) process.kill(pid, "SIGSTOP");
    if (stopped.length) await pause(25_000); // NB Code waits 20 seconds for an answer.
    for (const pid of stopped) process.kill(pid, "SIGCONT");
    await opens;

    const looked = await agent.call("computer_observe", { session_id, include_image: true });
    check("an agent goes on when its page could not move at first", looked.picture && looked.data?.url === at("agent"), looked.text.slice(0, 300));
    await agent.call("computer_close", { session_id });
    check("and leaves no empty tab with the owner", await poll(async () => (await tabs()).join() === at("own")), await tabs());
  } finally {
    for (const pid of stopped) process.kill(pid, "SIGCONT");
    agent.close();
    web.closeAllConnections();
    web.close();
  }
}
