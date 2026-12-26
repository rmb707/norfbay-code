// Two browser sessions share one Chrome and its sign-ins, but never each other's downloads.
import { existsSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 1 };
process.env.NB_BROWSER_HEADLESS = "1";

export default async function ({ sandbox, check }) {
  const web = createServer((asked, answer) => {
    const name = /^\/file\/(.+)/.exec(asked.url)?.[1];
    if (name) return answer.setHeader("content-disposition", `attachment; filename="${name}"`).end(name);
    answer.setHeader("content-type", "text/html").end(`<!doctype html><title>Files</title><a href="/file/tab.csv" target="_blank" style="position:absolute;left:0;top:300px;width:200px;height:50px">Export</a>${asked.url === "/frame" ? `<iframe src="http://127.0.0.1:${sandbox.port + 10}/file/frame.csv"></iframe>` : ""}`);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const url = `http://localhost:${sandbox.port + 10}/`;
  const open = async () => (await sandbox.api("POST", "/api/browser/sessions", { url })).observation.session_id;
  const act = (id, body) => sandbox.api("POST", `/api/browser/sessions/${id}/act`, body);
  /** What a session was told about downloads, and whether each file is where it says. */
  const saved = async (id) => (await act(id, { action: "scroll" })).observation.console.filter((entry) => entry.level === "download")
    .map((entry) => /^Downloaded (.*) to (.*)$/.exec(entry.text)).map((found) => found && existsSync(found[2]) && found[2].startsWith(join(sandbox.home, "browser-downloads")) && readFileSync(found[2], "utf8") === found[1] && found[2].includes(id) && found[1]).join();
  const download = (id, name) => sandbox.api("POST", `/api/browser/sessions/${id}/evaluate`, { script: `(l=>{l.href='/file/${name}';l.click()})(document.createElement('a'))` });
  try {
    const [first, second] = [await open(), await open()];
    await download(first, "first.csv");
    await download(second, "second.csv");
    check("a download goes to the session it was made in", await poll(async () => (await saved(first)) === "first.csv" && (await saved(second)) === "second.csv"), [await saved(first), await saved(second)]);
    await act(first, { action: "click", x: 50, y: 320 });
    check("one in a tab that closes at once as well", await poll(async () => (await saved(first)) === "first.csv,tab.csv"), await saved(first));
    await act(first, { action: "navigate", url: `${url}frame` });
    check("and one of a frame", await poll(async () => (await saved(first)) === "first.csv,tab.csv,frame.csv"), await saved(first));
    await sandbox.api("DELETE", `/api/browser/sessions/${second}`);
    await download(first, "later.csv");
    check("closing one session leaves the other its downloads", await poll(async () => (await saved(first)) === "first.csv,tab.csv,frame.csv,later.csv"), await saved(first));
    await sandbox.api("DELETE", `/api/browser/sessions/${first}`);
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
