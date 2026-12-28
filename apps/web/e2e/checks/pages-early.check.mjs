// Whoever comes back to a tab sees its last picture at once, before the page itself is there. It can be hours old, so nothing
// that someone does on it reaches the page. As soon as the page itself is on screen, nothing is lost.
// And a page is there at once, also when Chrome was just taking a picture of the one before.
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { HELD, HELD_BIT, poll } from "../helpers.mjs";

const helpsLate = fileURLToPath(new URL("../dropping-chrome.mjs", import.meta.url));
export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_BIN: helpsLate, NB_BROWSER_HELPS_AFTER: "700", NB_BROWSER_LOSES_PICTURES: "1" } };

const AT = (top) => `position:fixed;left:0;top:${top}px;width:200px;height:60px`;

export default async function ({ sandbox, chrome, check }) {
  const web = createServer(({ url }, answer) => answer.setHeader("content-type", "text/html").end(`<!doctype html><title>${{ "/": "Shop", "/care": "Care" }[url] ?? "Terms"}</title><input id="name" style="${AT(0)}"><a href="/terms" style="${AT(100)}">Terms</a>`));
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const site = `127.0.0.1:${sandbox.port + 10}`;
  const { project, threads } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base, "desktop");
  const NAMES = `[...document.querySelectorAll('[aria-label="Open pages"] [role="tab"]')].map((tab) => tab.innerText.trim())`;
  const names = (...wanted) => page.until(`JSON.stringify(${NAMES}) === ${JSON.stringify(JSON.stringify(wanted))}`, 10_000);
  const PAGE = `document.querySelector('canvas[aria-label^="Page: "]')`;
  const seen = (name) => page.until(`document.querySelector('canvas[aria-label="Page: ${name}"]')?.width > 300`, 10_000);
  const isThere = () => page.until(`${PAGE}.getAttribute("aria-busy") !== "true"`, 10_000);
  const show = async (name) => { await page.ev(`[...document.querySelectorAll('[aria-label="Open pages"] [role="tab"]')].find((tab) => tab.innerText.trim() === "${name}").click()`); return seen(name); };
  const open = async (path) => { await page.type(`${site}${path}`); await page.key("Enter"); };
  const press = async (y, more = {}) => {
    const at = await page.ev(`(b=>({ x: b.x + 50, y: b.y + ${y} }))(${PAGE}.getBoundingClientRect())`);
    for (const type of ["mousePressed", "mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, ...at, button: "left", clickCount: 1, ...more });
  };
  const written = async () => {
    const { sessions } = await sandbox.api("GET", "/api/browser/sessions");
    return (await sandbox.api("POST", `/api/browser/sessions/${sessions.find((one) => one.title === "Shop").session_id}/evaluate`, { script: "document.querySelector('#name').value" })).result.value;
  };

  try {
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);
    await page.until(`document.querySelector('[aria-label="Address"]')`, 15_000);
    await page.click('[aria-label="Address"]');
    await open("/");
    await seen("Shop");
    await page.click('[aria-label="New tab"]');
    await page.until(`document.activeElement?.getAttribute("aria-label") === "Address"`);
    await open("/care");
    check("two pages are open", (await names("Shop", "Care")) && (await seen("Care")) && (await isThere()));

    // The page itself takes as long to appear as on a computer that has a lot to do.
    await page.ev(`(() => {
      self.late = 1000;
      self.WebSocket = new Proxy(WebSocket, { construct(Real, all) {
        const real = new Real(...all);
        let hears;
        Object.defineProperty(real, "onmessage", { set: (next) => (hears = next) });
        real.addEventListener("message", (event) => (typeof event.data === "string" ? hears?.(event) : setTimeout(() => hears?.(event), self.late)));
        return real;
      } });
    })()`);
    await show("Shop");
    await press(30);
    await page.key("A");
    const wasThere = await page.ev(`${PAGE}.getAttribute("aria-busy") !== "true"`);
    await isThere();
    await page.key("d");
    await page.until("false", 500);
    check("what someone does on a picture of before reaches nothing", !wasThere && (await written()) === "", [wasThere, await written()]);
    await press(30);
    for (const letter of "Ada") await page.key(letter);
    check("and on the page itself it does", await poll(async () => (await written()) === "Ada"), await written());

    // Someone changes tabs and types at once, without a click. The first letters come before the page does.
    await show("Care");
    await isThere();
    await show("Shop");
    await page.ev(`${PAGE}.parentElement.querySelector("textarea").focus()`);
    let early = 0;
    for (let late = 0; late < 4; ) {
      await page.key("x");
      (await page.ev(`${PAGE}.getAttribute("aria-busy") !== "true"`)) ? late++ : early++;
      await page.until("false", 100);
    }
    await page.until("false", 500);
    check("what is typed while the page appears doesn't arrive in part", early > 0 && (await written()) === "Ada", [early, await written()]);
    await page.until("false", 1000);
    await page.key("!");
    check("and after a pause it goes on, without a click", await poll(async () => (await written()) === "Ada!"), await written());

    await page.ev("self.late = 0");
    await show("Care");
    await isThere();
    await press(130, { modifiers: HELD_BIT });
    check("and a link opens in a tab of its own", await names("Shop", "Care", "Terms"), await page.ev(NAMES));
    await show("Shop");
    await isThere();
    await press(130, { button: "right" });
    check("and a right-click has its menu", await page.until(`document.querySelector('[data-page-context]')?.innerText.includes("Open link in new tab")`));
    await page.key("Escape");

    // A page that changed and rests gets a sharp picture. The next one opens while Chrome takes it.
    await press(30);
    await page.until("false", 400);
    await page.key("l", HELD);
    const began = Date.now();
    await open("/care");
    await seen("Care");
    const { sessions } = await sandbox.api("GET", "/api/browser/sessions");
    await Promise.all(sessions.map((one) => sandbox.api("GET", `/api/browser/sessions/${one.session_id}/state`)));
    check("a page that opens during a picture doesn't wait for it", Date.now() - began < 12_000, Date.now() - began);
  } finally {
    web.close();
  }
  check("no errors in the console", page.errors.length === 0, page.errors.join("\n"));
}
