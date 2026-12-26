// While someone has a window open, Chrome gives an agent a tab that never answers. The agent gets another one instead of an
// error, and nothing is left of the first.
import { fileURLToPath } from "node:url";
import { chromePorts, connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

const drops = fileURLToPath(new URL("../dropping-chrome.mjs", import.meta.url));
export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_REAL_CHROME_BIN: drops, NB_BROWSER_DEAD_TAB: "1" } };

export default async function ({ sandbox, check }) {
  const { threads } = sandbox.projects[0], page = "data:text/html,<title>Shop</title><h1>Shop</h1>";
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id });
  const tabs = async () => {
    const lists = chromePorts(sandbox.home).map((port) => fetch(`http://127.0.0.1:${port}/json/list`).then((listed) => listed.json(), () => []));
    return (await Promise.all(lists)).flat().filter(({ type }) => type === "page").length;
  };
  try {
    await sandbox.api("POST", "/api/browser/profiles/nb-default/window", {});
    const before = await tabs();
    const opened = await agent.call("computer_open", { url: page, include_image: true });
    check("an agent gets a page although its first tab never answers", opened.picture && opened.data?.title === "Shop", opened.text.slice(0, 300));
    if (opened.data) await agent.call("computer_close", { session_id: opened.data.session_id });
    check("and only the owner's tab is left afterwards", await poll(async () => (await tabs()) === before), [before, await tabs()]);
  } finally {
    agent.close();
  }
}
