// What makes the panel feel like any browser: the pointer shows what it is over and a link where it leads, a page can be
// stopped, tabs can be moved, bookmarks have a bar, and the browser can have the whole window.
import { createServer } from "node:http";
import { join } from "node:path";
import { HELD, HELD_BIT, button, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1" } };

const HTML = (title, body) => `<!doctype html><title>${title}</title><body style="margin:40px;height:3000px;background:#dbe8ff;font:20px sans-serif"><h1>${title}</h1>${body}`;
const PAGES = {
  "/": HTML("Shop", `<p><a id="lamp" href="/lamp?of=glass">Lamp</a> <a id="care" href="/care">Care</a> <a id="slow" href="/slow">Slow</a> <a id="router" href="http://ada:made-up@router.example/@home">Router</a>
    <p id="words">Every lamp is made by hand</p> <p id="fixed" style="user-select:none">Nobody marks this</p> <input id="name"> <button id="buy">Buy</button>
    <div id="busy" style="cursor:url(/hand.png) 3 3,wait;width:90px;height:40px">Busy</div>
    <div id="note" contenteditable style="width:300px;padding:8px">Note</div>
    <iframe id="frame" style="width:300px;height:70px;border:0" srcdoc="<a id=inner href='https://frame.example/'>In a frame</a>"></iframe>`),
  "/lamp?of=glass": HTML("Lamp", ""),
  "/care": HTML("Care", ""),
};

export default async function ({ sandbox, chrome, check }) {
  const asked = [], stopped = [];
  const web = createServer((request, answer) => {
    const { url } = request;
    asked.push(url);
    if (url === "/slow") return void answer.on("close", () => stopped.push(url)); // It never answers.
    answer.setHeader("content-type", "text/html; charset=utf-8").end(PAGES[url] ?? "");
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const site = `127.0.0.1:${sandbox.port + 10}`;
  const { project, threads } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base, "desktop");
  const shot = (name) => process.env.SHOTS && page.shot(join(process.env.SHOTS, `${name}.jpg`));

  const NAMES = `[...document.querySelectorAll('[aria-label="Open pages"] [role="tab"]')].map((tab) => tab.innerText.trim())`;
  const SHOWN = `document.querySelector('[aria-label="Open pages"] [aria-selected="true"]')?.innerText.trim()`;
  const TAB = (name) => `[...document.querySelectorAll('[aria-label="Open pages"] [role="tab"]')].find((tab) => tab.innerText.trim() === ${JSON.stringify(name)})`;
  const CANVAS = `document.querySelector('canvas[aria-label^="Page: "]')`;
  const names = (...wanted) => page.until(`JSON.stringify(${NAMES}) === ${JSON.stringify(JSON.stringify(wanted))}`, 10_000);
  const drawn = (name) => page.until(`(() => { const c = document.querySelector('canvas[aria-label="Page: ${name}"]:not([aria-busy="true"])'); return c?.width > 200 && c.getContext("2d").getImageData(4, 4, 1, 1).data[2] > 240; })()`, 10_000);
  const sessions = async () => (await sandbox.api("GET", "/api/browser/sessions")).sessions;
  const inPage = async (path, script) => {
    const { session_id } = (await sessions()).find((one) => one.url.endsWith(path));
    return (await sandbox.api("POST", `/api/browser/sessions/${session_id}/evaluate`, { script })).result.value;
  };
  const go = async (path) => { await page.type(`${site}${path}`); await page.key("Enter"); };
  /** Where something in the page is on the screen of the person. */
  const placeOf = async (path, find) => {
    const [x, y] = JSON.parse(await inPage(path, `JSON.stringify((() => { const el = ${find}, b = el.getBoundingClientRect(), f = el.ownerDocument.defaultView.frameElement?.getBoundingClientRect() ?? { x: 0, y: 0 }; return [(f.x + b.x + Math.min(b.width / 2, 24)) / innerWidth, (f.y + b.y + b.height / 2) / innerHeight]; })())`));
    const box = await page.ev(`(b=>[b.x,b.y,b.width,b.height])(${CANVAS}.getBoundingClientRect())`);
    return { x: box[0] + x * box[2], y: box[1] + y * box[3] };
  };
  const mouse = (type, at, more = {}) => page.send("Input.dispatchMouseEvent", { type, ...at, ...more });
  const press = async (at, mods = 0) => {
    for (const type of ["mousePressed", "mouseReleased"]) await mouse(type, at, { button: "left", buttons: type === "mousePressed" ? 1 : 0, clickCount: 1, modifiers: mods });
  };
  const LOOK = `JSON.stringify([${CANVAS}.parentElement.style.cursor, document.querySelector("[data-page-link]")?.innerText ?? ""])`;
  const over = async (find, cursor, link = "") => {
    await mouse("mouseMoved", await placeOf("/", find.includes("(") ? find : `document.querySelector("${find}")`));
    return page.until(`${LOOK} === ${JSON.stringify(JSON.stringify([cursor, link]))}`, 4000);
  };

  try {
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);
    await page.until(`document.querySelector('[aria-label="Address"]')`, 15_000);
    await page.click('[aria-label="Address"]');
    await go("/");
    await drawn("Shop");

    check("over a link the pointer is a hand, and its address is shown", await over("#lamp", "pointer", `http://${site}/lamp?of=glass`), await page.ev(LOOK));
    await shot("7-link");
    check("without a password that is in it", await over("#router", "pointer", "http://router.example/@home"), await page.ev(LOOK));
    check("over text it marks text", await over("#words", "text"), await page.ev(LOOK));
    check("but not where nobody can mark it", await over("#fixed", "default"), await page.ev(LOOK));
    check("in a field it writes", await over("#name", "text"), await page.ev(LOOK));
    check("on a button it is an arrow", await over("#buy", "default"), await page.ev(LOOK));
    check("a page's own pictures for it are left out", (await over("#busy", "wait")) && !(await page.ev(`performance.getEntriesByType("resource").some((one) => one.name.includes("hand.png"))`)), await page.ev(LOOK));
    check("it knows links in frames", await over(`document.querySelector("#frame").contentDocument.querySelector("#inner")`, "pointer", "https://frame.example/"), await page.ev(LOOK));
    await mouse("mouseMoved", { x: 20, y: 20 });
    check("next to the page nothing of that stays", await page.until(`${LOOK} === '["default",""]'`), await page.ev(LOOK));

    // Bold is for text that can be bold. Elsewhere Ctrl+B belongs to NB Code.
    await press(await placeOf("/", `document.querySelector("#note")`));
    await page.until("false", 300);
    await page.key("a", HELD);
    await page.key("b", HELD);
    const bold = await poll(async () => /<b>|bold/.test(await inPage("/", "document.querySelector('#note').innerHTML")));
    check("Ctrl+B makes text in the page bold, and the panel stays", bold && (await page.ev(`Boolean(${CANVAS})`)), await inPage("/", "document.querySelector('#note').innerHTML"));

    await press(await placeOf("/", `document.querySelector("#slow")`));
    check("a page that loads can be stopped", (await page.until(`document.querySelector('button[aria-label="Stop loading"]')`, 10_000)) && (await poll(() => asked.includes("/slow"))));
    await page.click('button[aria-label="Stop loading"]');
    check("then nothing loads any more, and the one before stays", (await poll(() => stopped.length === 1)) && (await page.until(`document.querySelector('button[aria-label="Reload"]')`, 10_000)) && (await page.ev(SHOWN)) === "Shop", [stopped, await page.ev(NAMES)]);
    await page.key("l", HELD);
    await go("/slow");
    await page.until(`document.querySelector('button[aria-label="Stop loading"]')`);
    await poll(() => asked.filter((url) => url === "/slow").length === 2);
    await page.click('button[aria-label="Stop loading"]');
    check("also one whose address was typed", (await poll(() => stopped.length === 2)) && (await page.until(`document.querySelector('button[aria-label="Reload"]')`, 10_000)), stopped);

    await page.click('[aria-label="New tab"]');
    await page.until(`document.activeElement?.getAttribute("aria-label") === "Address"`);
    await go("/care");
    await names("Shop", "Care");
    await page.ev(`${TAB("Shop")}.click()`);
    await drawn("Shop");
    await press(await placeOf("/", `document.querySelector("#lamp")`), HELD_BIT);
    check("a link opens right behind its page, not at the end", await names("Shop", "Lamp", "Care"), await page.ev(NAMES));
    await press(await placeOf("/", `document.querySelector("#care")`), HELD_BIT);
    check("the next one after that", await names("Shop", "Lamp", "Care", "Care"), await page.ev(NAMES));
    await page.ev(`document.querySelectorAll('[aria-label="Close Care"]')[1].click()`);
    await names("Shop", "Lamp", "Care");

    const middle = (name) => page.ev(`(b=>({x:b.x+b.width/2,y:b.y+b.height/2}))(${TAB(name)}.parentElement.getBoundingClientRect())`);
    const from = await middle("Care"), to = await middle("Shop");
    await mouse("mousePressed", from, { button: "left", buttons: 1, clickCount: 1 });
    for (let step = 1; step <= 8; step++) await mouse("mouseMoved", { x: from.x + ((to.x - 20 - from.x) * step) / 8, y: from.y }, { button: "left", buttons: 1 });
    await shot("8-moved");
    await mouse("mouseReleased", { x: to.x - 20, y: to.y }, { button: "left", clickCount: 1 });
    check("a tab can be dragged to another place, which doesn't open it", (await names("Care", "Shop", "Lamp")) && (await page.ev(SHOWN)) === "Shop", await page.ev(NAMES));
    // The click that ends a drag opens nothing, so the next one waits until that is over.
    await page.ev(`new Promise((go) => setTimeout(go)).then(() => ${TAB("Care")}.click())`);
    check("a click still shows it", (await page.until(`${SHOWN} === "Care"`)) && (await drawn("Care")), await page.ev(SHOWN));
    await page.ev(`${TAB("Care")}.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 900, clientY: 100 }))`);
    await page.until(button("Move right"));
    check("the first one can't go further left", await page.ev(`${button("Move left")}.disabled`));
    await page.ev(`${button("Move right")}.click()`);
    check("its menu moves it too", await names("Shop", "Care", "Lamp"), await page.ev(NAMES));
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);
    check("the order stays when NB Code opens again", await names("Shop", "Care", "Lamp"), await page.ev(NAMES));

    await page.ev(`${TAB("Shop")}.click()`);
    await drawn("Shop");
    await press(await placeOf("/", `document.querySelector("#name")`));
    for (const letter of "Ada") await page.key(letter);
    await poll(async () => (await inPage("/", "document.querySelector('#name').value")) === "Ada");
    const before = asked.length, narrow = await page.ev(`${CANVAS}.getBoundingClientRect().width`);
    await page.click('button[aria-label="Full window"]');
    const wide = await page.until(`${CANVAS}?.getBoundingClientRect().width > innerWidth * 0.9`, 10_000);
    check("the browser can have the whole window", wide && narrow < 1000 && (await drawn("Shop")), [narrow, await page.ev(`[${CANVAS}?.getBoundingClientRect().width, innerWidth]`)]);
    check("the page follows, without loading again", (await poll(async () => (await inPage("/", "innerWidth")) > 1000)) && asked.length === before && (await inPage("/", "document.querySelector('#name').value")) === "Ada", asked.slice(before));
    await page.key("!");
    check("the keys still go to it", await poll(async () => (await inPage("/", "document.querySelector('#name').value")).includes("!")), await page.ev("document.activeElement?.outerHTML.slice(0, 160)"));

    await page.key("d", HELD);
    await page.until(`document.querySelector('button[aria-label="Bookmark this page"]').getAttribute("aria-pressed") === "true"`);
    await sandbox.api("POST", "/api/browser/places/bookmarks", { url: `http://${site}/care`, title: "How to care", folder: "Work / Lamps" });
    await page.key("B", `${HELD}s`);
    const BAR = `document.querySelector('[aria-label="Bookmarks bar"]')`;
    check("Ctrl+Shift+B shows the bookmarks under the address", await page.until(`${BAR}?.innerText.includes("Shop")`));
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);
    await names("Shop", "Care", "Lamp"); // The list of pages comes a moment after the app.
    await page.ev(`${TAB("Lamp")}.click()`);
    await drawn("Lamp");
    check("the bar stays, with folders", await page.until(`${BAR}?.innerText.includes("Work")`));
    await page.ev(`${button("Work", BAR)}.click()`);
    await page.until(button("How to care"));
    await shot("9-bar");
    await page.ev(`${button("How to care")}.click()`);
    check("a bookmark in a folder opens", (await names("Shop", "Care", "Care")) && (await drawn("Care")), await page.ev(NAMES));

    await page.click('button[aria-label="Full window"]');
    await page.until(`document.querySelector('[role="dialog"][aria-label="Browser"]')`);
    await page.click('button[aria-label="Full window"]');
    check("the same button goes back to the side panel", (await page.until(`!document.querySelector('[role="dialog"][aria-label="Browser"]')`)) && (await drawn("Care")));
  } finally {
    web.close();
  }
  check("no errors in the console", page.errors.length === 0, page.errors.join("\n"));
}
