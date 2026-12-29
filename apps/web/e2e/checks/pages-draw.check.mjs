// Drawing on a page in the browser panel: lines that stay where they were drawn, a note about them with a picture that
// shows them, and nothing left when the page or the person moves on.
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { button, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };
process.env.NB_BROWSER_HEADLESS = "1";

const PAGE = `<!doctype html><title>Prices</title><meta name="viewport" content="width=device-width"><body style="margin:0;height:2400px;font:16px sans-serif;background:#fff">
<button style="position:absolute;left:500px;top:140px;width:160px;height:48px">Choose Pro</button><h2 style="position:absolute;left:100px;top:120px;margin:0">Pro plan</h2>
<div id="log" style="position:absolute;left:100px;top:400px;width:400px;height:200px;overflow:auto;background:#f4f4f8">${Array.from({ length: 40 }, (_, i) => `<p style="margin:0;height:40px">Line ${i + 1}</p>`).join("")}</div>`;

export default async function ({ sandbox, chrome, check }) {
  const web = createServer((asked, answer) => answer.setHeader("content-type", "text/html; charset=utf-8").end(asked.url === "/more" ? PAGE.replace("Prices", "More") : PAGE));
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const { project, threads: [thread] } = sandbox.projects[0];
  const askRaw = async (path, body, headers) => {
    const res = await fetch(`${sandbox.base}/api/browser/sessions${path}`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key, ...headers }, body: JSON.stringify(body), signal: AbortSignal.timeout(25_000) });
    return { ok: res.ok, status: res.status, data: await res.json().catch(() => ({})) };
  };
  const ask = async (path, body, headers) => {
    const { ok, status, data } = await askRaw(path, body, headers);
    if (!ok) throw new Error(`POST /api/browser/sessions${path}: ${status} ${JSON.stringify(data)}`);
    return data;
  };
  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}.jpg`)));
  const page = await chrome.page(sandbox.base, "desktop");
  const canvas = `document.querySelector('canvas[aria-label^="Page: "]:not([aria-busy="true"])')`;
  const LINES = "[...document.querySelectorAll('[data-drawn-line]')]";
  const EDITOR = "document.querySelector('[data-note-editor]')";
  const tool = (name) => `document.querySelector('[data-point-bar] button[aria-label="${name}"]')`;
  /** The places of a round line, in the page's own pixels. */
  const ring = (x, y, w, h, steps = 16) => Array.from({ length: steps + 1 }, (_, i) => [x + (w / 2) * Math.cos((i / steps) * 2 * Math.PI), y + (h / 2) * Math.sin((i / steps) * 2 * Math.PI)]);
  /** Presses, goes along these places and lets go, with the mouse or a finger. */
  const drag = async (on, points, { wide = 1280, finger = false } = {}) => {
    const box = await on.ev(`(b => [b.x, b.y, b.width])(${canvas}.getBoundingClientRect())`);
    const at = ([x, y]) => ({ x: box[0] + (x * box[2]) / wide, y: box[1] + (y * box[2]) / wide });
    const mouse = (type, point) => on.send("Input.dispatchMouseEvent", { type, ...at(point), button: "left", buttons: type === "mouseReleased" ? 0 : 1, clickCount: 1 });
    const touch = (type, point) => on.send("Input.dispatchTouchEvent", { type, touchPoints: point ? [at(point)] : [] });
    if (finger) await touch("touchStart", points[0]);
    else await mouse("mousePressed", points[0]);
    for (const point of points.slice(1)) await (finger ? touch("touchMove", point) : mouse("mouseMoved", point));
    await (finger ? touch("touchEnd") : mouse("mouseReleased", points.at(-1)));
    await on.until("false", 120);
  };
  /** How far the lines reach, in the page's own pixels, from where they are on the screen. */
  const reach = () => page.ev(`(() => { const c = ${canvas}.getBoundingClientRect(), by = 1280 / c.width; const all = ${LINES}.map((it) => it.getBoundingClientRect()); return [Math.min(...all.map((b) => (b.x - c.x) * by)), Math.min(...all.map((b) => (b.y - c.y) * by)), Math.max(...all.map((b) => (b.right - c.x) * by)), Math.max(...all.map((b) => (b.bottom - c.y) * by))].map(Math.round); })()`);
  const about = (now, then) => now.every((value, i) => Math.abs(value - then[i]) <= 6);
  const AROUND = ring(580, 164, 220, 100), HOOK = [[100, 160], [150, 160], [210, 160]];
  const drew = (count, on = page) => on.until(`${LINES}.length === ${count}`);
  try {
    const { observation: { session_id: id, browser: startedIn } } = await ask(`?thread=${thread.id}`, { url: `http://localhost:${sandbox.port + 10}/` });
    const inPage = async (script, headers) => (await ask(`/${id}/evaluate`, { script }, headers)).result?.value;
    const open = async (on) => {
      await on.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
      const row = `document.querySelector('[aria-label^="Show Prices"]')`;
      await on.until(row, 15_000);
      await on.ev(`${row}.click()`);
      await on.until(`${canvas}?.width > 100`, 15_000);
      // Its own size, whatever the panel's is, so that the places below are the same everywhere.
      await on.click('button[aria-label="Page size"]');
      const laptop = `[...document.querySelectorAll('[role="dialog"][aria-label="Page size"] button')].find((b) => b.textContent.startsWith("Laptop"))`;
      await on.until(laptop);
      await on.ev(`${laptop}.click()`);
      await on.key("Escape");
      await poll(async () => (await inPage("innerWidth")) === 1280);
    };
    await open(page);

    await page.click('button[aria-label="Point at something"]');
    await page.until("document.querySelector('[data-point-bar]')");
    const bar = () => page.ev("[...document.querySelectorAll('[data-point-bar] button')].map((it) => `${it.innerText.trim()} ${it.getAttribute('aria-pressed')} ${it.disabled}`).join()");
    check("pointing starts with choosing things, and nothing to erase", (await bar()) === "Select true false,Draw false false,Erase false true,Done null false", await bar());
    await page.ev(`${tool("Draw")}.click()`);
    await drag(page, AROUND);
    await drag(page, HOOK);
    check("lines are drawn where the pointer goes", (await drew(2)) && about(await reach(), [100, 114, 690, 214]), await reach());
    check("without choosing anything", !(await page.ev(EDITOR)));
    await drag(page, [[300, 300], [301, 300]]);
    check("a click is no line", await drew(2));
    await shot(page, "draw-lines");
    await page.send("Emulation.setDeviceMetricsOverride", { width: 1240, height: 820, deviceScaleFactor: 1, mobile: false });
    await page.settled();
    check("they stay there when the panel gets another size", await poll(async () => about(await reach(), [100, 114, 690, 214])), await reach());

    await page.ev(`${tool("Erase")}.click()`);
    await drag(page, [[180, 60], [180, 260]]);
    check("going over a line removes that one only", (await drew(1)) && about(await reach(), [470, 114, 690, 214]), await reach());
    await page.key("Enter");
    check("Enter asks for a note beside the drawing", (await page.until(EDITOR)) && (await page.ev(`(() => { const e = ${EDITOR}.getBoundingClientRect(), d = ${LINES}[0].getBoundingClientRect(); return e.top >= d.bottom && e.top - d.bottom < 30; })()`)));
    await shot(page, "draw-note");
    await page.key("Escape");
    check("Cancel leaves the drawing", (await page.until(`!${EDITOR}`)) && (await drew(1)));
    await page.ev(`${button("Add a note")}.click()`);
    await page.until(`document.activeElement?.matches("[data-note-editor] textarea")`);
    await page.type("Make this the main button");
    await page.key("Enter", "c");
    check("the note goes on the message box, and its lines from the page", (await page.until(`document.querySelector('[data-page-note-chip="1"] img')?.naturalWidth > 0 && document.querySelector('[data-page-note-number="1"]')`, 15_000)) && (await drew(0)));
    // The picture starts 28 px around the box, which is 3 px around the lines.
    const red = `(() => { const img = document.querySelector('[data-page-note-chip="1"] img'), c = Object.assign(document.createElement("canvas"), { width: img.naturalWidth, height: img.naturalHeight }), pen = c.getContext("2d"); pen.drawImage(img, 0, 0); const by = img.naturalWidth / 282; return [[250, 81], [31, 81], [141, 31], [141, 131], [141, 55], [30, 30]].map(([x, y]) => { for (let dx = -3; dx <= 3; dx++) for (let dy = -3; dy <= 3; dy++) { const [r, g, b] = pen.getImageData((x + dx) * by, (y + dy) * by, 1, 1).data; if (r > 200 && g < 130 && b < 170) return true; } return false; }).join(); })()`;
    check("its picture shows the lines, and no frame", (await page.ev(red)) === "true,true,true,true,false,false", await page.ev(red));

    await page.ev(`${tool("Draw")}.click()`);
    await drag(page, HOOK);
    await drew(1);
    await page.ev(`${tool("Erase")}.click()`);
    await drag(page, [[150, 130], [150, 190]]);
    check("without lines, the pen is back", await page.until(`${LINES}.length === 0 && ${tool("Draw")}.getAttribute("aria-pressed") === "true"`), await bar());

    // The page goes somewhere else
    const wheel = async (x, y, dy) => {
      const box = await page.ev(`(b => [b.x, b.y, b.width])(${canvas}.getBoundingClientRect())`);
      await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: box[0] + (x * box[2]) / 1280, y: box[1] + (y * box[2]) / 1280, deltaX: 0, deltaY: dy });
    };
    await drag(page, HOOK);
    await drew(1);
    await wheel(800, 300, -200);
    await page.until("false", 900);
    check("a page that can't go further up keeps the drawing", await page.until(`${LINES}.length === 1 && getComputedStyle(${LINES}[0].parentElement).opacity === "1"`));
    await wheel(800, 300, 200);
    check("scrolling the page takes it away", await drew(0), await inPage("scrollY"));
    await inPage("scrollTo(0, 0)");
    await page.until("false", 600);
    await drag(page, [[140, 460], [200, 460], [260, 460]]);
    await drew(1);
    await wheel(300, 500, 120);
    check("so does scrolling a part of it, under the drawing", await drew(0), await inPage("document.querySelector('#log').scrollTop"));
    await drag(page, HOOK);
    await drew(1);
    const look = await fetch(`${sandbox.base}/api/browser/sessions/${id}/state`, { headers: { "x-nb-key": sandbox.key, "x-nb-asker": thread.id } });
    check("the agent sees the current page before acting", look.ok && !!(await look.json()).observation?.state_id);
    if (startedIn === "NB Browser") {
      // Supervised agent actions fall back to Chrome; assert the 400 explains the reload and action-not-done, then reconnect on Chrome.
      const moved = await askRaw(`/${id}/evaluate`, { script: "scrollTo(0, 300)" }, { "x-nb-asker": thread.id });
      check("a supervised agent action on NB Browser reloads in Chrome and says it was not done", !moved.ok && moved.status === 400 && /loaded it again in Chrome/i.test(moved.data.error ?? "") && /Your action was not done/i.test(moved.data.error ?? ""), moved);
      await open(page);
      await page.click('button[aria-label="Point at something"]');
      await page.until("document.querySelector('[data-point-bar]')");
      await page.click('[data-point-bar] button[aria-label="Draw"]');
      await drag(page, HOOK);
      await drew(1);
      await fetch(`${sandbox.base}/api/browser/sessions/${id}/state`, { headers: { "x-nb-key": sandbox.key, "x-nb-asker": thread.id } });
    }
    await inPage("scrollTo(0, 300)", { "x-nb-asker": thread.id });
    check("and an agent that scrolls", await drew(0));
    const apart = "(([bar, pill]) => bar && pill && (bar.bottom <= pill.top || bar.top >= pill.bottom))(['[data-point-bar]', '[data-page-control=agent]'].map((it) => document.querySelector(it)?.getBoundingClientRect()))";
    check("whose name doesn't cover the bar", await page.until(apart));
    await shot(page, "draw-agent");
    await inPage("scrollTo(0, 0)");
    await page.until("false", 600);
    await drag(page, HOOK);
    await drew(1);
    await page.key("Escape");
    check("Escape ends pointing, and the drawing with it", (await page.until("!document.querySelector('[data-pointing], [data-point-bar]')")) && (await drew(0)));
    check("and gives the keyboard back", await page.until(`document.activeElement?.getAttribute("aria-label") === "Point at something"`), await page.ev("document.activeElement?.outerHTML.slice(0, 160)"));

    // With keys alone
    await page.key("Enter");
    await page.until("document.querySelector('[data-pointing]') === document.activeElement");
    const focused = () => page.ev("document.activeElement?.getAttribute('aria-label')");
    for (let i = 0; i < 6 && (await focused()) !== "Draw"; i++) await page.key("Tab");
    await page.key("Enter");
    check("the bar works with keys", await page.until(`${tool("Draw")}?.getAttribute("aria-pressed") === "true" && document.activeElement?.matches("[data-pointing]")`), await focused());
    await page.key("Escape");

    await page.click("textarea[data-composer-input], textarea");
    await page.type("Look");
    await page.key("Enter");
    const sent = () => sandbox.model.requests.map((request) => JSON.stringify(request)).find((text) => text.includes("Make this the main button")) ?? "";
    check("the message says what the drawing is around, with the picture", await poll(() => sent().includes("Around the box: ") && sent().includes("Choose Pro") && sent().includes("![Note 1](") && !sent().includes("Pro plan")), sent().slice(-900));

    const phone = await chrome.page(sandbox.base, "phone", { theme: "light" });
    await open(phone);
    await phone.settled();
    await phone.click('button[aria-label="Point at something"]');
    await phone.until("document.querySelector('[data-point-bar]')");
    await phone.ev(`${tool("Draw")}.click()`);
    await drag(phone, ring(580, 164, 260, 130), { finger: true });
    check("a finger draws too", await drew(1, phone));
    await phone.settled();
    const bad = `[...document.querySelectorAll('[data-point-bar] button')].map((it) => [it.innerText.trim() || it.ariaLabel, it.getBoundingClientRect()]).filter(([, b]) => b.width < 44 || b.height < 44 || b.left < 0 || b.right > innerWidth).map(([name, b]) => [name, b.x, b.width, b.height])`;
    check("and the bar fits a phone, with room for thumbs", !(await phone.ev(bad)).length, await phone.ev(bad));
    await shot(phone, "draw-phone");
    await phone.ev(`${button("Add a note")}.click()`);
    check("the field of the note is inside the screen", (await phone.until(EDITOR)) && (await phone.ev(`(b => b.left >= 0 && b.right <= innerWidth && b.top >= 0 && b.bottom <= innerHeight)(${EDITOR}.getBoundingClientRect())`)));
    await shot(phone, "draw-phone-note");
    check("no errors in the console", page.errors.length + phone.errors.length === 0, [...page.errors, ...phone.errors].join("\n"));
  } finally {
    spawnSync("pkill", ["-f", `user-data-dir=${sandbox.home}`]);
    web.close();
  }
}
