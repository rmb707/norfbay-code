// Only NB Code can steer the Chromes that it starts. A port would let in every program that reaches this computer, such
// as one in a container, and with it the owner's files and sign-ins.
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromes, connect, listening, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

const hidden = fileURLToPath(new URL("../hidden-chrome.sh", import.meta.url));
export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_REAL_CHROME_BIN: hidden, NB_BROWSER_NO_PORT: "1" } };

export default async function ({ sandbox, check }) {
  const file = pathToFileURL(join(sandbox.root, "letter.txt")).href;
  writeFileSync(join(sandbox.root, "letter.txt"), "Dear Ada");
  const pages = {
    "/links": `<!doctype html><title>Links</title><a id="here" href="${file}">Here</a><a id="new" target="_blank" href="${file}">New</a><a id="source" href="view-source:${file}">Source</a><form id="form" action="${file}"></form>`,
    "/refresh": `<!doctype html><title>Refresh</title><meta http-equiv="refresh" content="0;url=${file}">`,
    "/frame": `<!doctype html><title>Frame</title><iframe src="${file}"></iframe><object data="${file}"></object>`,
    "/script": `<!doctype html><title>Script</title><script>location.href = "${file}"</script>`,
  };
  const web = createServer(({ url }, answer) => {
    if (url === "/redirect") return answer.writeHead(302, { location: file }).end();
    answer.setHeader("content-type", "text/html").end(pages[url] ?? "<!doctype html><title>Home</title><h1>Home</h1>");
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${sandbox.port + 10}`;
  const { threads } = sandbox.projects[0];
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id });
  const running = () => chromes(sandbox.home).filter(({ isMain }) => isMain);

  // Also those that live only for a moment.
  const open = new Set(), folders = new Set();
  const look = setInterval(() => {
    const all = chromes(sandbox.home);
    all.forEach(({ folder }) => folders.add(folder.slice(sandbox.home.length + 1).split(/[/_]/)[0] + (folder.includes("/render_") ? " picture" : "")));
    listening(all.map(({ pid }) => pid)).forEach((line) => open.add(line));
  }, 500);
  try {
    const session = (await agent.call("computer_open", { url: `${base}/links` })).data.session_id;
    const read = [];
    const tries = async (how, answer) => {
      const texts = [answer, await agent.call("computer_observe", { session_id: session })].map(({ text }) => text);
      if (texts.some((text) => text.includes("Dear Ada"))) read.push(how);
    };
    const goes = (url) => agent.call("computer_open", { session_id: session, url });
    for (const url of [file, file.replace("file://", "file:"), file.replace("file", "FILE"), `view-source:${file}`, `view-source:${file.replace("//", "")}`, `blob:${file}`, `about:${file}`, `javascript:location="${file}"`, `data:text/html,<script>location="${file}"</script>`, `data:text/html,<iframe src="${file}"></iframe>`, ...["/redirect", "/refresh", "/frame", "/script"].map((path) => base + path)]) await tries(url, await goes(url));
    for (const script of ["here.click()", "document.querySelector('#new').click()", "source.click()", "form.submit()", `location = "${file}"`, `void open("${file}")`, `(() => { const page = open("about:blank"); if (page) page.location = "${file}"; })()`, `fetch("${file}").then((it) => it.text())`]) {
      await goes(`${base}/links`);
      await tries(script, await agent.call("computer_act", { session_id: session, action: "eval_js", script }));
    }
    const other = await agent.call("computer_open", { url: file });
    check("no address, link, redirect, frame or script leads an agent's page to a file of this computer", other.failed && !read.length, [read, other.text.slice(0, 200)]);

    const picture = await agent.call("nb_app_screenshot", {});
    const window = await sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: `${base}/window` });
    await goes(`${base}/links`);
    check("pages of agents, a picture of the app and a window open no port", !picture.failed && window.session_id && folders.size === 2 && open.size === 0, [[...folders], [...open], picture.text.slice(0, 200)]);

    // NB Code quits as for an update, with a window open.
    const before = running().map(({ pid }) => pid);
    await sandbox.restart("SIGTERM");
    const windowIsBack = await poll(async () => (await sandbox.api("GET", "/api/browser/sessions")).sessions.some((one) => one.session_id === window.session_id && one.mode === "real_chrome"), 20_000);
    check("a window that was open when NB Code quit is back when it starts again", before.length === 1 && windowIsBack && !running().some(({ pid }) => before.includes(pid)), [before, running()]);

    const [{ folder }] = running();
    process.kill(sandbox.pid, "SIGKILL");
    check("no Chrome stays behind when NB Code crashes", await poll(() => !running().length, 10_000), running());

    // One that version 0.13 left open, with a port. It named the folder before the size of its window.
    spawnSync("/bin/sh", ["-c", '"$0" --remote-debugging-port=0 "--user-data-dir=$1" --window-size=1,1 about:blank > /dev/null 2>&1 &', hidden, folder]);
    const inFolder = () => chromes(folder).map(({ pid }) => pid);
    const listens = await poll(() => listening(inFolder()).length, 15_000);
    const older = inFolder();
    await sandbox.restart("SIGKILL");
    const left = inFolder();
    const ended = !left.some((pid) => older.includes(pid)) && !listening(left).length;
    const again = await agent.call("computer_observe", { session_id: session });
    check("one that an older version left open with a port is ended, and the account goes on", listens && ended && again.data?.url === `${base}/links`, [listens, ended, again.text.slice(0, 200)]);
  } finally {
    clearInterval(look);
    agent.close();
    spawnSync("pkill", ["-f", `user-data-dir=${sandbox.home}`]);
    web.closeAllConnections();
    web.close();
  }
}
