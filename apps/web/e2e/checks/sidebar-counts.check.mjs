// Someone changes files in another program that covers NB Code. The changed lines next to each thread are right when they come back,
// also next to threads that are not on screen.
import { appendFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { sleep } from "../browser.mjs";

export const options = { projects: 2, threads: 1, messages: 2 };

export default async function ({ sandbox, chrome, check }) {
  const [{ project, dir, threads: [thread] }, elsewhere] = sandbox.projects;
  const rowOf = (id) => `document.querySelector('[data-thread-id="${id}"]')`;
  const row = rowOf(thread.id), otherRow = rowOf(elsewhere.threads[0].id);
  const shows = (text, ms, where = row) => page.until(`${where}?.innerText.replace(/\\s+/g, " ").includes(${JSON.stringify(text)})`, ms);
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  await page.until(row);
  await page.ev(`(document.querySelectorAll('[data-project-id] [data-nav-toggle][aria-expanded=false]').forEach((fold) => fold.click()), 1)`);
  await page.until(otherRow);
  await page.ev(`(() => {
    window.looks = []; window.told = [];
    const ask = window.fetch, say = WebSocket.prototype.send;
    window.fetch = (url, init) => { if (String(url).includes("/workspace/tree")) looks.push(Date.now()); return ask(url, init); };
    WebSocket.prototype.send = function (text) { told.push(JSON.parse(text).hidden); say.call(this, text); };
  })()`);

  const other = await chrome.page(sandbox.base);
  await other.goto("/");
  await other.send("Page.bringToFront");
  check("a covered window says that it can't be seen", await page.until("document.hidden && told.at(-1) === true", 5_000), await page.ev("told"));
  const loads = await page.ev("looks.length");
  writeFileSync(join(dir, "from-outside.txt"), "one\ntwo\n");
  // Another window may have asked a moment before this one comes back, so that the last count is fresh and yet out of date.
  const counted = async (lines) => {
    for (let i = 0; i < 60; i++, await sleep(500)) {
      const { nodes } = await sandbox.api("GET", "/api/workspace/tree");
      if (nodes.flatMap((node) => node.threads).find((node) => node.thread.id === thread.id).lines_added === lines) return true;
    }
  };
  check("what is changed outside is counted while someone else looks", await counted(4));
  // The new window has the other folder counted once more, which can still be ahead. That one may wait longer than this one,
  // so its last count has to be a while ago.
  for (let i = 0; i < 2; i++) {
    await sleep(16_000);
    await sandbox.api("GET", "/api/workspace/tree");
  }
  await sleep(2_500);
  check("a covered window doesn't ask", (await page.ev("looks.length")) === loads);
  appendFileSync(join(dir, "from-outside.txt"), "three\n");
  writeFileSync(join(elsewhere.dir, "from-outside.txt"), "one\ntwo\n");
  const before = await page.ev("looks.length");
  await page.send("Page.bringToFront");
  check("it asks for the list as soon as it is back", await page.until(`!document.hidden && looks.length > ${before}`, 4_000) && await page.ev("told.at(-1) === false"));
  check("and shows what was changed meanwhile", await shows("+5", 6_000), await page.ev(`${row}?.innerText`));
  check("also next to a thread that is not on screen", await shows("+2", 6_000, otherRow), await page.ev(`${otherRow}?.innerText`));
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
