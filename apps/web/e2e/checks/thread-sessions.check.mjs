// Live replies use the original browser. Moving their text must never move access to that browser.
import { createServer } from "node:http";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";

export const options = { projects: 2, threads: 3, messages: 2 };
process.env.NB_BROWSER_HEADLESS = "1";

export default async function ({ sandbox, chrome, check }) {
  const web = createServer((_req, res) => {
    res.setHeader("Content-Type", "text/html");
    res.end(`<!doctype html><title>Studio</title><style>
      body{margin:0;background:#dde6dc;display:grid;place-content:center;height:100vh;color:#133c33;font:22px system-ui;text-align:center}
      button{border:0;border-radius:30px;padding:18px 45px;background:#133c33;color:white;font:inherit} h1{margin:0}
      </style><main><h1>Studio collection</h1><p>Choose the finish for your preview</p>
      <button onclick="this.textContent='Clay selected'">Select clay</button></main>`);
  });
  await new Promise((resolve) => web.listen(0, "127.0.0.1", resolve));
  const [{ project, threads: [a, b] }, { threads: [other] }] = sandbox.projects;
  const call = async (thread, method, path, body) => {
    const res = await fetch(sandbox.base + "/api/browser/sessions" + path, {
      method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": thread.id },
      body: body && JSON.stringify(body),
    });
    return { status: res.status, ...await res.json() };
  };
  try {
    const opened = await call(a, "POST", "", { url: `http://127.0.0.1:${web.address().port}/?private=never-in-card`, label: "Studio" });
    const { session_id: id, state_id: initial } = opened.observation;
    const path = "/" + id;
    for (const chat of [b, other]) {
      check("only the opening chat lists its page", !(await call(chat, "GET", "")).sessions.some(s => s.session_id === id));
      check("another chat cannot read a page", (await call(chat, "GET", path + "/state")).status === 403);
      check("another chat cannot act on a page", (await call(chat, "POST", path + "/act", { action: "scroll" })).status === 403);
    }
    const body = `[Review the storefront](nb-browser://${id})`;
    const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
    db.exec("PRAGMA busy_timeout=5000");
    db.prepare("UPDATE timeline_items SET content=? WHERE thread_id IN (?,?) AND role='assistant'").run(body, a.id, b.id);
    db.close();
    const page = await chrome.page(sandbox.base);
    const at = t => `/?project=${project.id}&thread=${t.id}`;
    const card = "document.querySelector('[data-inline-browser]')";
    const has = text => page.until(`${card}?.innerText.includes("${text}")`);
    await page.goto(at(b));
    check("pasting a link elsewhere never starts a stream", await has("unavailable") && !await page.ev(`${card}.querySelector("canvas")`));
    await page.goto(at(a));
    const live = await page.until(`${card}?.querySelector('canvas')?.width > 100 && ${card}.dataset.live === "true"`, 12000);
    check("live frame in the original reply", live, page.errors);
    if (!live) return;
    check("query parameters stay private", await page.ev(`!${card}.innerHTML.includes("never-in-card")`));
    const pause = '[data-inline-browser] [aria-label="Pause viewing"]';
    const resume = '[data-inline-browser] [aria-label="Resume viewing"]';
    const times = [];
    for (let i = 0; i < 5; i++) {
      await page.click(pause);
      if (!(await page.until(`!${card}.querySelector("canvas") && ${card}.dataset.live === "false"`))) throw new Error("paused view still drawing");
      const elapsed = await page.ev(`new Promise((resolve, reject) => {
        const card = ${card}, start = performance.now();
        function drawn() {
          if (card.dataset.live === "true" && card.querySelector("canvas")?.width > 100) return resolve(Math.round(performance.now() - start));
          if (performance.now() - start > 12000) return reject(new Error("resume never produced a frame"));
          requestAnimationFrame(drawn);
        }
        document.querySelector('${resume}').click();
        requestAnimationFrame(drawn);
      })`);
      times.push(elapsed);
    }
    const pages = (await call(a, "GET", "")).sessions;
    check("resume draws the same page without opening more sessions", pages.length === 1 && pages[0].session_id === id, { resumeToFrameMs: times });
    if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "live-thread.jpg"));
    await page.click("[data-inline-browser] [data-page-control=agent] button");
    check("the user takes control", await has("Give back"));
    check("the agent cannot close the page while you control it", (await call(a, "DELETE", path)).status === 403);
    await page.settled();
    const [x, y] = await page.ev(`(() => {const b=${card}.querySelector("canvas").getBoundingClientRect();return [b.x+b.width/2,b.y+b.height*0.59]})()`);
    for (const type of ["mousePressed","mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, button: "left", x, y, clickCount: 1 });
    await page.click("[data-inline-browser] [data-page-control=person] button");
    check("a stale click after return requires observation", !!(await call(a, "POST", path + "/act", { action: "click", x: 10, y: 10, expected_state_id: initial })).error);
    const { observation } = await call(a, "GET", path + "/state");
    check("the agent sees the person's choice and a new state", observation?.page_text.includes("Clay selected") && observation.state_id !== initial);
    const phone = await chrome.page(sandbox.base, "phone", { theme: "light" });
    await phone.goto(at(a));
    check("the same page fits a phone", await phone.until(`${card}?.dataset.live === "true" && ${card}.getBoundingClientRect().right <= innerWidth && ${card}.scrollWidth <= ${card}.clientWidth`));
    if (process.env.E2E_SHOTS) await phone.shot(join(process.env.E2E_SHOTS, "live-thread-phone.jpg"));
    await phone.close();
    await page.send("Page.bringToFront");
    check("another project cannot close the page", (await call(other, "DELETE", path)).status === 403);
    await page.click('[data-inline-browser] [aria-label="Close page"]');
    check("closing leaves no active page", await has("closed") && !(await call(a, "GET", "")).sessions.some(s => s.session_id === id));
    check("no UI errors", page.errors.length === 0, page.errors.slice(0, 2));
  } finally {
    web.close();
    web.closeAllConnections();
  }
}
