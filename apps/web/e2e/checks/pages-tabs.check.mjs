// The tabs of the browser panel: they keep their names and what is in them while someone is elsewhere, nothing loads
// again because someone comes back, and keys, links and the right mouse button do what they do in any browser.
import { createServer } from "node:http";
import { join } from "node:path";
import { HELD, HELD_BIT, button, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "7", NB_BROWSER_IDLE_SECS: "1" } };

const HTML = (title, body) => `<!doctype html><title>${title}</title><link rel="icon" href="/icon.svg"><body style="margin:40px;height:3000px;background:#dbe8ff;font:20px sans-serif"><h1>${title}</h1>${body}`;
const PAGES = {
  "/": HTML("Shop", `<a id="lamp" href="/lamp">Lamp</a> <p><a id="terms" href="/terms" target="_blank">Terms</a>`),
  "/lamp": HTML("Lamp", `<input id="name"> <p><a id="terms" href="/terms" target="_blank">Terms</a> <p><a id="care" href="/care">Care</a> <p><button id="own" oncontextmenu="event.preventDefault();this.textContent='Own menu'">Mine</button>`),
  "/terms": HTML("Terms", "Read them"),
  "/care": HTML("Care", "Dust it"),
  "/agent": HTML("Agent", ""),
  "/slow": HTML("Slow", ""),
};

export default async function ({ sandbox, chrome, check }) {
  const asked = [];
  const web = createServer(({ url }, answer) => {
    if (url === "/icon.svg") return answer.setHeader("content-type", "image/svg+xml").end(`<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><circle cx="16" cy="16" r="16" fill="#e23"/></svg>`);
    if (PAGES[url]) asked.push(url);
    answer.setHeader("content-type", "text/html; charset=utf-8");
    setTimeout(() => answer.end(PAGES[url] ?? ""), url === "/slow" ? 2000 : 0);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const site = `127.0.0.1:${sandbox.port + 10}`;
  const { project, threads } = sandbox.projects[0];
  const address = `/?project=${project.id}&thread=${threads[0].id}&panel=browser`;
  const page = await chrome.page(sandbox.base, "desktop");
  const shot = (name) => process.env.SHOTS && page.shot(join(process.env.SHOTS, `${name}.jpg`));

  const NAMES = `[...document.querySelectorAll('[aria-label="Open pages"] [role="tab"]')].map((tab) => tab.innerText.trim())`;
  const SHOWN = `document.querySelector('[aria-label="Open pages"] [aria-selected="true"]')?.innerText.trim()`;
  const TAB = (name) => `[...document.querySelectorAll('[aria-label="Open pages"] [role="tab"]')].find((tab) => tab.innerText.trim() === ${JSON.stringify(name)})`;
  const names = (...wanted) => page.until(`JSON.stringify(${NAMES}) === ${JSON.stringify(JSON.stringify(wanted))}`, 10_000);
  const canvas = (name) => `document.querySelector('canvas[aria-label="Page: ${name}"]')`;
  /** The page is on screen: the colour behind everything on it is in the picture. */
  const drawn = (name) => `(() => { const c = ${canvas(name)}; if (!c || c.width < 200) return false; const [r, g, b] = c.getContext("2d").getImageData(4, 4, 1, 1).data; return b > 240 && r > 200 && r < 235; })()`;
  const show = async (name) => { await page.ev(`${TAB(name)}.click()`); return page.until(drawn(name), 10_000); };
  const sessions = async () => (await sandbox.api("GET", "/api/browser/sessions")).sessions;
  const inPage = async (path, script) => {
    const { session_id } = (await sessions()).find((one) => one.url.endsWith(path));
    return (await sandbox.api("POST", `/api/browser/sessions/${session_id}/evaluate`, { script })).result.value;
  };
  /** Presses on something in the page that is shown. `mods` as for `page.key`. */
  const press = async (path, selector, { button: which = "left", mods = 0 } = {}) => {
    const [x, y] = JSON.parse(await inPage(path, `JSON.stringify((b=>[(b.x+b.width/2)/innerWidth,(b.y+b.height/2)/innerHeight])(document.querySelector("${selector}").getBoundingClientRect()))`));
    await page.until(`document.querySelector('canvas[aria-label^="Page: "]:not([aria-busy="true"])')`, 10_000);
    const box = await page.ev(`(b=>[b.x,b.y,b.width,b.height])(document.querySelector('canvas[aria-label^="Page: "]').getBoundingClientRect())`);
    const at = { x: box[0] + x * box[2], y: box[1] + y * box[3], button: which, clickCount: 1, modifiers: mods };
    await page.send("Input.dispatchMouseEvent", { type: "mousePressed", ...at, buttons: which === "right" ? 2 : 1 });
    await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", ...at });
  };
  const go = async (path) => { await page.type(`${site}${path}`); await page.key("Enter"); };
  const MENU = `document.querySelector('[data-page-context]')`;

  try {
    await page.goto(address);
    await page.until(`document.querySelector('[aria-label="Address"]')`, 15_000);
    await page.click('[aria-label="Address"]');
    await go("/");
    check("an address opens in a tab with the page's name", (await names("Shop")) && (await page.until(drawn("Shop"), 10_000)));
    const fills = async () => {
      const [width, height, bottom] = await page.ev(`(b=>[b.width,b.height,innerHeight-b.bottom])(document.querySelector('canvas[aria-label^="Page: "]').getBoundingClientRect())`);
      const inside = await inPage("/", "[innerWidth, innerHeight, matchMedia('(pointer: coarse)').matches]");
      return Math.abs(inside[0] - width) < 2 && Math.abs(inside[1] - height) < 2 && bottom < 60 && !inside[2] ? true : (fills.saw = [width, height, bottom, ...inside], false);
    };
    check("its page fills the panel, and is no phone", await poll(fills), fills.saw);
    check("and its icon", await page.until(`document.querySelector('[aria-label="Open pages"] [role="tab"] img')?.naturalWidth > 0`, 10_000));
    await press("/", "#lamp");
    check("a link that is clicked in the page renames the tab", (await names("Lamp")) && (await page.until(drawn("Lamp"), 10_000)), await page.ev(NAMES));
    await press("/lamp", "#name");
    for (const letter of "Ada") await page.key(letter);
    check("the page takes what is typed", await poll(async () => (await inPage("/lamp", "document.querySelector('#name').value")) === "Ada"));

    // Away to another part of the panel and back, looked at in every frame.
    const before = asked.join();
    // Reading the picture back in every frame would slow down what is measured.
    await page.ev(`(() => { const draw = CanvasRenderingContext2D.prototype.drawImage; CanvasRenderingContext2D.prototype.drawImage = function (...all) { self.drew ??= performance.now(); return draw.apply(this, all); }; })()`);
    await page.ev(`document.querySelector('[role="tablist"][aria-label="Side panel"] [data-panel-view="files"]').click()`);
    await page.until(`!document.querySelector('[aria-label="Open pages"]')`);
    await page.until("false", 600);
    const back = await page.ev(`new Promise((done) => {
      const from = performance.now(), said = new Set();
      self.drew = undefined;
      document.querySelector('[role="tablist"][aria-label="Side panel"] [data-panel-view="live"]').click();
      const look = () => {
        for (const name of ${NAMES}) said.add(name);
        const label = document.querySelector('canvas[aria-label^="Page: "]')?.getAttribute("aria-label");
        if (label) said.add(label);
        if (self.drew || performance.now() - from > 8000) setTimeout(() => done({ ms: Math.round(self.drew - from), said: [...said, ...${NAMES}] }), 700); else requestAnimationFrame(look);
      };
      requestAnimationFrame(look);
    })`);
    // 40 ms on a calm computer. The page itself takes two or three times as long to answer.
    check("whoever comes back sees the page at once", back.ms < 400 && (await page.ev(drawn("Lamp"))), back);
    check("under its own name from the first moment", back.said.every((name) => name === "Lamp" || name === "Page: Lamp"), back);
    check("it was not loaded again", asked.join() === before, asked);
    check("and what was typed is still there", (await inPage("/lamp", "document.querySelector('#name').value")) === "Ada");
    await shot("1-back");

    await page.click('[aria-label="New tab"]');
    check("a new tab waits for an address", (await names("Lamp", "New tab")) && (await page.until(`document.activeElement?.getAttribute("aria-label") === "Address"`)));
    await shot("2-new");
    await go("/care");
    check("and opens it", (await names("Lamp", "Care")) && (await page.until(drawn("Care"), 10_000)));
    const twice = asked.join();
    check("the first tab is still there", (await show("Lamp")) && (await page.ev(SHOWN)) === "Lamp");
    check("and the second", await show("Care"));
    check("going from tab to tab loads nothing", asked.join() === twice, asked);
    await inPage("/lamp", "void (document.title = 'Lamp (2)')");
    check("a tab in the background shows its new name", await names("Lamp (2)", "Care"), await page.ev(NAMES));
    await inPage("/lamp", "void (document.title = 'Lamp')");
    await names("Lamp", "Care");

    await show("Lamp");
    await press("/lamp", "#terms");
    check("a link that opens a page of its own gets a tab, and the first one stays", (await names("Lamp", "Terms", "Care")) && (await page.until(drawn("Terms"), 10_000)), await page.ev(NAMES));
    check("both can be shown", (await show("Lamp")) && (await show("Terms")));
    await page.ev(`document.querySelector('[aria-label="Close Terms"]').click()`);
    check("closing it goes back to the page it came from", (await names("Lamp", "Care")) && (await page.until(drawn("Lamp"), 10_000)), await page.ev(NAMES));
    check("where everything is as it was", (await inPage("/lamp", "document.querySelector('#name').value")) === "Ada");

    await press("/lamp", "#care", { mods: HELD_BIT });
    check("a click with Ctrl opens a link behind the page", (await names("Lamp", "Care", "Care")) && (await page.ev(SHOWN)) === "Lamp", await page.ev(NAMES));
    await page.key("w", HELD);
    check("Ctrl+W closes the tab and shows the next one", (await names("Care", "Care")) && (await page.until(drawn("Care"), 10_000)), await page.ev(NAMES));
    await page.key("T", `${HELD}s`);
    check("Ctrl+Shift+T brings it back", (await names("Care", "Care", "Lamp")) && (await page.until(drawn("Lamp"), 10_000)), await page.ev(NAMES));
    await page.key("w", HELD);
    await names("Care", "Care");
    await page.key("w", HELD);
    await names("Care");
    await page.key("t", HELD);
    check("Ctrl+T opens one", (await names("Care", "New tab")) && (await page.until(`document.activeElement?.getAttribute("aria-label") === "Address"`)), [await page.ev(NAMES), await page.ev("document.activeElement?.outerHTML.slice(0, 200)")]);
    await go("/lamp");
    await names("Care", "Lamp");
    await page.until(drawn("Lamp"), 10_000);
    await page.key("1", HELD);
    check("Ctrl+1 shows the first", await page.until(`${SHOWN} === "Care"`));
    await page.key("Tab", "c");
    check("Ctrl+Tab the next", await page.until(`${SHOWN} === "Lamp"`), [await page.ev(SHOWN), await page.ev("document.activeElement?.outerHTML.slice(0, 200)")]);
    await page.key("l", HELD);
    check("Ctrl+L goes to the address", await page.until(`document.activeElement?.getAttribute("aria-label") === "Address"`));
    await page.key("Escape");
    await page.until(drawn("Lamp"), 10_000);

    // What had the keyboard goes away with the page.
    await page.click('canvas[aria-label="Page: Lamp"]');
    await sandbox.api("DELETE", `/api/browser/sessions/${(await sessions()).find((one) => one.url.endsWith("/lamp")).session_id}`);
    check("a page that is closed elsewhere says so", await page.until(`document.body.innerText.includes("This page stopped")`, 10_000));
    await page.key("1", HELD);
    check("and the keys still work", await page.until(`${SHOWN} === "Care"`), [await page.ev(NAMES), await page.ev("document.activeElement?.outerHTML.slice(0, 200)")]);
    await page.key("t", HELD);
    await page.until(`document.activeElement?.getAttribute("aria-label") === "Address"`);
    await go("/lamp");
    await names("Care", "Lamp");
    await page.until(drawn("Lamp"), 10_000);

    await press("/lamp", "#care", { button: "right" });
    check("a right-click on a link offers another tab", await page.until(`${MENU}?.innerText.includes("Open link in new tab")`));
    await shot("3-menu");
    await page.ev(`[...${MENU}.querySelectorAll('[role="menuitem"]')].find((one) => one.innerText.includes("Open link in new tab")).click()`);
    check("which opens behind this one", (await names("Care", "Lamp", "Care")) && (await page.ev(SHOWN)) === "Lamp", await page.ev(NAMES));
    await press("/lamp", "#own", { button: "right" });
    check("a page with a menu of its own keeps it", (await poll(async () => (await inPage("/lamp", "document.querySelector('#own').textContent")) === "Own menu")) && !(await page.until(MENU, 600)));

    // While one page is busy, each list takes a moment, and another page opens in the middle of it.
    const busy = inPage("/lamp", "new Promise((done) => setTimeout(done, 3000))");
    const slow = sandbox.api("POST", "/api/browser/sessions", { label: "Tab", url: `http://${site}/slow` });
    const isIn = async () => (await sessions()).length === 4;
    while (!asked.includes("/slow")) await isIn();
    check("a tab is in the list from the start, also while it loads", (await isIn()) && (await isIn()));
    const { session_id: over } = (await slow).observation;
    await busy;
    await sandbox.api("DELETE", `/api/browser/sessions/${over}`);

    await page.ev(`${TAB("Lamp")}.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 900, clientY: 100 }))`);
    await page.until(button("Close the other tabs"));
    await page.ev(`${button("Close the other tabs")}.click()`);
    check("the menu of a tab closes all others", await names("Lamp"), await page.ev(NAMES));

    // Agents open more pages than there is room for.
    const agent = (body) => fetch(`${sandbox.base}/api/browser/sessions`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": threads[0].id }, body: JSON.stringify(body) });
    const mine = (await sessions()).find((one) => one.by_person).session_id;
    await page.until("false", 1200);
    for (let n = 0; n < 8; n++) {
      const opened = await agent({ url: `http://${site}/agent` });
      if (!opened.ok) check("an agent can open a page", false, await opened.text());
      await page.until("false", 1100);
    }
    const open = await sessions();
    check("agents never put the page on screen to sleep", open.some((one) => one.session_id === mine && !one.asleep) && open.length === 7, open.map((one) => [one.url, one.asleep]));
    check("their pages are marked", await page.until(`document.querySelectorAll('[aria-label="Open pages"] [title="An agent opened it"]').length === 6`, 10_000));
    await shot("4-agents");

    // NB Code starts again, for example for an update.
    await page.click('[aria-label="New tab"]');
    await page.until(`document.activeElement?.getAttribute("aria-label") === "Address"`);
    await go("/terms");
    await page.until(drawn("Terms"), 10_000);
    await sandbox.restart("SIGTERM");
    const loads = asked.length;
    await page.goto(address);
    check("a person's tabs are still there after NB Code starts again", await names("Lamp", "Terms"), await page.ev(NAMES));
    check("without loading them", asked.length === loads, asked.slice(loads));
    check("until someone shows one", (await show("Lamp")) && asked.slice(loads).join() === "/lamp", asked.slice(loads));
    await shot("5-restarted");

    // Someone chooses a size just after the panel got another one.
    await page.click('button[aria-label="Page size"]');
    await page.until(`document.querySelector('[role="dialog"][aria-label="Page size"]')`);
    const wide = await page.ev("innerWidth");
    await page.ev(`(() => { const room = document.querySelector('canvas[aria-label^="Page: "]').parentElement; new ResizeObserver((_, once) => { if (once.seen) return once.disconnect(), [...document.querySelectorAll('[role="dialog"][aria-label="Page size"] button')].find((one) => one.textContent.startsWith("Laptop")).click(); once.seen = true; }).observe(room); })()`);
    await page.send("Emulation.setDeviceMetricsOverride", { width: wide - 60, height: 820, deviceScaleFactor: 1, mobile: false });
    await page.until("false", 1200);
    check("a size that someone chooses stays, also when the panel has just changed", (await inPage("/lamp", "innerWidth")) === 1280, await inPage("/lamp", "innerWidth"));
  } finally {
    web.close();
  }
  check("no errors in the console", page.errors.length === 0, page.errors.join("\n"));
}
