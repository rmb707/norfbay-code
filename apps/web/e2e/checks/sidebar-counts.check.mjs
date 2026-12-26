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
  writeFileSync(join(dir, "from-outside.txt"), "one\ntwo\n");
  // Right after the list was loaded anyway, so that the next time by the clock is far off.
  await sleep(16_000);
  const loads = await page.ev("looks.length");
  await page.until(`looks.length > ${loads}`, 65_000);
  await sleep(17_000);
  appendFileSync(join(dir, "from-outside.txt"), "three\n");
  writeFileSync(join(elsewhere.dir, "from-outside.txt"), "one\ntwo\n");
  const before = await page.ev("looks.length");
  await page.send("Page.bringToFront");
  check("it asks for the list as soon as it is back", await page.until(`!document.hidden && looks.length > ${before}`, 4_000) && await page.ev("told.at(-1) === false"));
  check("and shows what was changed meanwhile", await shows("+5", 6_000), await page.ev(`${row}?.innerText`));
  check("also next to a thread that is not on screen", await shows("+2", 6_000, otherRow), await page.ev(`${otherRow}?.innerText`));
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
