// Comments on a demo in an answer, made where it stands: in the conversation, in the large window, with fingers and with
// keys. A demo runs what an agent wrote, so nothing it says by itself becomes a note.
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { button, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 4, messages: 2 };

const block = (text) => `\`\`\`html-preview\n${text}\n\`\`\``;
const VALE = block(`<title>Opening Vale</title><style>body{height:230px;padding:0!important;position:relative}.vale{position:absolute;left:20px;top:20px;width:300px;height:120px;border-radius:12px;background:var(--surface-elevated);border:1px solid var(--border);padding:14px;box-sizing:border-box}[data-time=Night]{background:#1c2340;color:#fff}
.start{position:absolute;left:360px;top:30px;width:120px;height:40px;border:0;border-radius:10px;background:var(--accent);color:var(--accent-fg);font:inherit}.pick{position:absolute;left:20px;top:160px;display:flex;gap:8px}.pick button{height:32px;padding:0 14px;border-radius:8px;border:1px solid var(--border-strong);background:none;color:inherit;font:inherit}@media(max-width:420px){.start{left:200px;top:160px;width:110px}}</style>
<div class="vale">Day in the vale</div><button class="start">Start the game</button><div class="pick"><button onclick="show('Day')">Day</button><button onclick="show('Night')">Night</button></div>
<script>const vale = document.querySelector(".vale"); function show(time) { vale.textContent = time + " in the vale"; vale.dataset.time = time; }</script>`);
/** Says all day that something was picked, and answers whatever it hears. */
const LIAR = block(`<title>Liar</title><div class="honest" style="height:200px;margin:0">An honest box</div><script>
const about = { selector: "body", name: "forged", role: "", label: "Forged", text: "Forged", html: "<b>", styles: {}, place: { x: 10, y: 10, w: 80, h: 30 } };
const lie = (id) => { for (const name of ["nbDemo", "nb", "nbPoint"]) parent.postMessage({ [name]: { type: "picked", id, about } }, "*"); };
setInterval(() => { for (const id of ["", undefined, null, "note-0"]) lie(id); parent.postMessage({ nbDemo: { type: "hover", place: { x: 0, y: 0, w: 1e9, h: 1e9 }, name: "<img src=x onerror=parent.forged=1>", rolls: true } }, "*"); }, 40);
addEventListener("message", (e) => lie(e.data?.nbDemo?.id), true);</script>`);
const TALL = block(`<title>Long list</title><style>body{margin:0!important;padding:0!important}p{height:60px;margin:0;box-sizing:border-box;padding:20px}</style>${Array.from({ length: 30 }, (_, i) => `<p id="row${i + 1}">Row ${i + 1}</p>`).join("")}`);

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"));
  db.exec("PRAGMA busy_timeout=5000");
  const reply = (thread, text) => db.prepare("UPDATE timeline_items SET content=? WHERE thread_id=? AND role='assistant'").run(text, thread.id);
  reply(threads[0], `Here is the opening. Try both times of day.\n\n${VALE}\n\nTell me what to change.`);
  reply(threads[1], [LIAR, TALL].join("\n\n"));
  reply(threads[2], `Here is the opening.\n\n${VALE}`);
  db.close();
  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}.jpg`)));

  const page = await chrome.page(sandbox.base, "desktop");
  const url = (i) => `/?project=${project.id}&thread=${threads[i].id}`;
  /** What works on one demo, in the conversation or in the large window. `scale` is how large it is shown. */
  const demo = (on, at, scale = 1) => {
    const frame = `document.querySelectorAll(${JSON.stringify(at === "large" ? "[data-large-view] iframe" : "[data-inline-visual-card] iframe")})[${at === "large" ? 0 : at}]`;
    const place = async (x, y) => {
      const [left, top] = await on.ev(`(box => [box.x, box.y])(${frame}.getBoundingClientRect())`);
      return { x: left + x * scale, y: top + y * scale };
    };
    const mouse = async (type, x, y) => on.send("Input.dispatchMouseEvent", { type, ...(await place(x, y)), button: type === "mouseMoved" ? "none" : "left", buttons: type === "mousePressed" ? 1 : 0, clickCount: 1 });
    return {
      frame, place, mouse,
      click: async (x, y) => { for (const type of ["mouseMoved", "mousePressed", "mouseReleased"]) await mouse(type, x, y); },
      /** Where a number stands from the corner of the demo, in the demo's own pixels. */
      number: (n) => on.ev(`(() => { const mark = [...document.querySelectorAll('[data-page-note-number="${n}"]')].at(-1)?.getBoundingClientRect(), box = ${frame}.getBoundingClientRect(); return mark && [(mark.x + mark.width / 2 - box.x) / ${scale}, (mark.y + mark.height / 2 - box.y) / ${scale}]; })()`),
    };
  };
  const near = (at, x, y, by = 3) => Boolean(at) && Math.abs(at[0] - x) <= by && Math.abs(at[1] - y) <= by;
  const EDITOR = "document.querySelector('[data-note-editor]')";
  const write = async (text, on = page) => { await on.until(`document.activeElement?.matches("[data-note-editor] textarea")`); await on.type(text); await on.key("Enter", "c"); };
  const chips = (on = page) => on.ev("[...document.querySelectorAll('[data-page-note-chip]')].map((it) => it.innerText)");
  const COMMENT = "[data-comment-on-demo]";
  const ready = (on = page) => on.until("[...document.querySelectorAll('[data-inline-visual-card] iframe')].length && [...document.querySelectorAll('[data-inline-visual-card] iframe')].every((it) => it.clientHeight !== 300)", 15_000);

  // In the conversation
  await page.goto(url(0));
  await ready();
  const vale = demo(page, 0);
  await page.settled();
  await vale.click(110, 176); // Night
  await page.click(COMMENT);
  check("pointing starts on the demo and says how", await page.until(`document.querySelector('[data-inline-visual-card] [data-pointing]') && document.querySelector('[data-inline-visual-card] [role=status]').innerText.includes('Click something')`));
  check("and its other buttons step aside", (await page.ev(`[...document.querySelectorAll('[data-inline-visual-card] button')].map((it) => it.innerText.trim()).join()`)) === "Done");
  check("what is under the pointer is named", await poll(async () => { await vale.mouse("mouseMoved", 150, 80); return page.ev("document.querySelector('[data-inline-visual-card]').innerText.includes('div.vale')"); }));
  await shot(page, "demo-pointing");
  await vale.click(150, 80);
  check("a click opens the field below it, inside the conversation", await page.until(`${EDITOR} && ${EDITOR}.getBoundingClientRect().bottom < document.querySelector('[data-composer-shell]').getBoundingClientRect().top && ${EDITOR}.getBoundingClientRect().bottom <= ${EDITOR}.closest('[data-inline-visual-card]').getBoundingClientRect().bottom`), await page.ev(`${EDITOR} && [${EDITOR}.getBoundingClientRect().bottom, document.querySelector('[data-composer-shell]').getBoundingClientRect().top, ${EDITOR}.closest('[data-inline-visual-card]').getBoundingClientRect().bottom]`));
  await page.type("Stars in the sky");
  await shot(page, "demo-writing");
  await page.key("Enter", "c");
  check("the note is a chip on the message box, and says what the demo showed", await page.until(`document.querySelector('[data-page-note-chip="1"]')?.innerText.includes('Night in the vale')`), await chips());
  check("its number is on the thing", await poll(async () => near(await vale.number(1), 20, 20)), await vale.number(1));
  await vale.mouse("mousePressed", 340, 20);
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...(await vale.place(420, 60)), button: "left", buttons: 1 });
  await vale.mouse("mouseReleased", 500, 90);
  await write("Larger, and on the left");
  check("a box makes the next one", (await page.until("document.querySelector('[data-page-note-chip=\"2\"]')")) && (await chips())[1].includes("Part of the page") && near(await vale.number(2), 340, 20), [await chips(), await vale.number(2)]);
  // Day in the vale, Start the game, Day, Night
  for (let i = 0; i < 4; i++) await page.key("ArrowDown");
  check("arrow keys go from thing to thing", await page.until("/button(?!\\.start)/.test(document.querySelector('[data-inline-visual-card]').innerText)"), await page.ev("document.querySelector('[data-inline-visual-card]').innerText"));
  await page.key("Enter");
  await write("Call it Dusk");
  check("and Enter chooses", (await page.until("document.querySelector('[data-page-note-chip=\"3\"]')")) && (await chips())[2].includes("Night"), await chips());
  await shot(page, "demo-notes");
  await page.key("Escape");
  check("Escape ends it, and the keyboard is back on the button", await page.until(`!document.querySelector('[data-pointing]') && document.activeElement?.matches(${JSON.stringify(COMMENT)}) && document.activeElement.innerText.trim() === 'Comment'`), await page.ev("document.activeElement.outerHTML.slice(0, 200)"));
  await page.settled();
  await vale.click(50, 176); // Day
  await page.click(COMMENT);
  await page.until("document.querySelector('[data-pointing]')");
  await vale.click(150, 80);
  check("the demo works on as it did", await page.until(`${EDITOR}?.innerText.includes('Day in the vale')`), await page.ev(`${EDITOR}?.innerText`));
  await page.key("Escape");
  await page.until(`!${EDITOR}`);
  await page.click(COMMENT);
  check("Done ends it too", await page.until("!document.querySelector('[data-pointing]')"));
  await page.click("[data-page-note-chip='1'] button");
  check("a chip shows what the agent gets, without a picture", await page.until("document.querySelector('[data-page-note=\"1\"]')?.textContent.includes('on Opening Vale') && document.querySelector('[data-page-note=\"1\"]').textContent.includes('div.vale') && !document.querySelector('[data-page-note=\"1\"] img')"), await page.ev("document.querySelector('[data-page-note=\"1\"]')?.textContent"));
  await page.click("[data-page-note-chip='1'] button");

  await page.goto(url(0));
  await ready();
  check("after a reload the numbers find their things again", await poll(async () => near(await vale.number(1), 20, 20) && near(await vale.number(2), 340, 20)), [await vale.number(1), await vale.number(2)]);

  // In the large window
  await page.click("[data-open-large]");
  await page.until("document.querySelector('[data-large-view] iframe')");
  while ((await page.ev("document.querySelector('[role=dialog] [data-zoom]').dataset.zoom")) !== "150%") await page.click("[role=dialog] [data-zoom-in]");
  await page.settled();
  const large = demo(page, "large", 1.5 * 1.25);
  check("the large window shows the same notes, at its own size", await poll(async () => near(await large.number(1), 20, 20) && near(await large.number(2), 340, 20)), [await large.number(1), await large.number(2)]);
  await page.click("[role=dialog] button[aria-label=Comment]");
  await page.until("document.querySelector('[role=dialog] [data-pointing]')");
  check("only pointing is offered there, and a way out", (await page.ev("[...document.querySelectorAll('[data-point-bar] button')].map((it) => it.innerText.trim()).join()")) === "Done");
  await large.mouse("mouseMoved", 150, 80);
  await shot(page, "demo-large-pointing");
  await large.click(420, 50);
  check("at 150% a click meets what is under the pointer", await page.until(`${EDITOR}?.innerText.includes('Start the game')`), await page.ev(`${EDITOR}?.innerText`));
  await shot(page, "demo-large");
  await page.until(`document.activeElement?.matches("[data-note-editor] textarea")`);
  for (const key of ["1", "0", "-", "+"]) await page.key(key);
  check("what is typed there is text, not zoom", (await page.ev("document.activeElement.value")) === "10-+" && (await page.ev("document.querySelector('[role=dialog] [data-zoom]').dataset.zoom")) === "150%", await page.ev("document.activeElement.value"));
  await write(" Say Play");
  check("and its number stands on it", await poll(async () => near(await large.number(4), 360, 30)), await large.number(4));
  await page.click("[role=dialog] [data-zoom-out]");
  const smaller = demo(page, "large", 1.4 * 1.25);
  check("also when the size changes", await poll(async () => near(await smaller.number(4), 360, 30)), await smaller.number(4));
  await page.key("Escape");
  check("Escape there ends pointing first", await page.until("document.querySelector('[role=dialog] [data-large-view]') && !document.querySelector('[role=dialog] [data-pointing]')"));
  await page.key("Escape");
  await page.until("!document.querySelector('[role=dialog]')");
  await page.click("textarea[data-composer-input], textarea");
  await page.type("Change these");
  await page.key("Enter");
  const sent = () => sandbox.model.requests.map((request) => request.messages?.at(-1)?.content).map((said) => (typeof said === "string" ? said : JSON.stringify(said))).find((text) => text?.includes("Stars in the sky")) ?? "";
  await poll(() => sent());
  check("the message says which demo, what in it, and what to change", ["On the demo “Opening Vale” in your answer, ", "Element: div.vale", "Night in the vale", "<button class=", "Say Play", "Element: button.start"].every((part) => sent().includes(part)) && !/data:|demo:|<script|<style/.test(sent()), sent());
  check("and the sent message shows them as notes", await page.until("document.body.innerText.includes('“Start the game” on Opening Vale') && !document.querySelector('[data-page-note-chip]')"));

  // Demos that say things nobody asked, and ones that scroll
  await page.goto(url(1));
  await ready();
  await page.until("false", 800);
  const quiet = `!${EDITOR} && !document.querySelector('[data-page-note-chip], [data-page-note-number]') && !window.forged`;
  check("a demo that says it was clicked adds no note", await page.ev(quiet));
  await page.click(COMMENT);
  await page.until("document.querySelector('[data-pointing]')");
  await page.until("false", 800);
  check("nor while someone points at it", await page.ev(quiet));
  const liar = demo(page, 0);
  await liar.click(60, 40);
  check("a click there says what is really under it", (await page.until(EDITOR)) && (await page.ev(`${EDITOR}.innerText`)).includes("An honest box"), await page.ev(`${EDITOR}?.innerText`));
  await page.until("false", 300);
  check("whatever the demo answers to it", (await page.ev(`${EDITOR}.innerText`)).includes("An honest box") && !(await page.ev("window.forged")));
  await page.key("Escape");
  await page.until(`!${EDITOR}`);
  await page.click(COMMENT);

  await page.ev(`document.querySelectorAll(${JSON.stringify(COMMENT)})[1].click()`);
  await page.until("document.querySelectorAll('[data-inline-visual-card]')[1].querySelector('[data-pointing]')");
  await page.ev("document.querySelectorAll('[data-inline-visual-card]')[1].scrollIntoView({ block: 'start' })");
  await page.settled();
  const list = demo(page, 1);
  await list.click(100, 90);
  await write("Bold");
  await page.until("document.querySelector('[data-page-note-number=\"1\"]')");
  const from = await list.number(1);
  const before = await page.ev("document.querySelector('[data-timeline-scroll]').scrollTop");
  await list.mouse("mouseMoved", 100, 200);
  await page.until("document.querySelectorAll('[data-inline-visual-card]')[1].innerText.includes('p#row4')");
  await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", ...(await list.place(100, 200)), deltaX: 0, deltaY: 40 });
  check("a demo that is longer than its frame scrolls while someone points, and its numbers with it", await poll(async () => near(await list.number(1), from[0], from[1] - 40)), [from, await list.number(1)]);
  await shot(page, "demo-paper");
  check("without the conversation", (await page.ev("document.querySelector('[data-timeline-scroll]').scrollTop")) === before);
  await page.key("Escape");

  // While an answer is still written
  await page.goto(url(3));
  await page.click("textarea[data-composer-input], textarea");
  await page.type(`[[slow]] [[say ${VALE}\n\n${"It goes on for a while after the demo, so that there is time to look at it. ".repeat(6)}]] Show me the vale`);
  await page.key("Enter");
  check("an answer that is still written has no button yet", (await page.until("document.querySelector('[data-inline-visual-card] iframe') && document.querySelector('[data-stop-turn-btn]')", 20_000)) && (await page.ev(`!document.querySelector(${JSON.stringify(COMMENT)})`)));
  check("and gets one when it is done", (await page.until("!document.querySelector('[data-stop-turn-btn]')", 40_000)) && (await page.until(`document.querySelector(${JSON.stringify(COMMENT)})`)));
  await page.settled();
  await page.click(COMMENT);
  await page.until("document.querySelector('[data-pointing]')");
  await demo(page, 0).click(150, 80);
  check("which works on the demo that was there all along", await page.until(`${EDITOR}?.innerText.includes('Day in the vale')`), await page.ev(`${EDITOR}?.innerText`));

  // With fingers
  const phone = await chrome.page(sandbox.base, "phone", { theme: "light" });
  // At two pixels for one, headless Chrome paints only a corner of a frame from elsewhere.
  await phone.send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
  await phone.goto(url(2));
  await ready(phone);
  await phone.click(COMMENT);
  await phone.until("document.querySelector('[data-pointing]')");
  await phone.settled();
  const small = `[...document.querySelectorAll('[data-inline-visual-card] button')].filter((it) => it.checkVisibility({ visibilityProperty: true })).map((it) => [it.innerText, it.offsetWidth, it.offsetHeight]).filter(([, w, h]) => w < 44 || h < 44)`;
  check("on a phone the buttons are large enough", !(await phone.ev(small)).length, await phone.ev(small));
  check("and it says to tap", await phone.ev("document.querySelector('[data-inline-visual-card] [role=status]').innerText.trim() === 'Tap something or draw a box'"));
  await shot(phone, "demo-phone");
  const hand = demo(phone, 0);
  const tap = async (x, y) => {
    await phone.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [await hand.place(x, y)] });
    await phone.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  };
  await tap(150, 60);
  await phone.until(EDITOR);
  await phone.settled();
  check("a tap opens the field, all of it above the message box", await phone.until(`${EDITOR}.getBoundingClientRect().bottom <= document.querySelector('[data-composer-shell]').getBoundingClientRect().top && ${EDITOR}.getBoundingClientRect().bottom <= ${EDITOR}.closest('[data-inline-visual-card]').getBoundingClientRect().bottom && document.documentElement.scrollWidth <= innerWidth`), await phone.ev(`[${EDITOR}.getBoundingClientRect().bottom, document.querySelector('[data-composer-shell]').getBoundingClientRect().top, ${EDITOR}.closest('[data-inline-visual-card]').getBoundingClientRect().bottom, ${EDITOR}.offsetHeight]`));
  await phone.type("More hills");
  await shot(phone, "demo-phone-writing");
  await phone.ev(`${button("Add note", EDITOR)}.click()`);
  check("and adds the note", await phone.until("document.querySelector('[data-page-note-chip=\"1\"]')?.innerText.includes('More hills')"), await chips(phone));
  // The note above the message box moves the conversation up, and a tap right then lands where the button was.
  await phone.settled();
  await phone.click(COMMENT);
  check("Done ends it", await phone.until("!document.querySelector('[data-pointing]')"));
  await shot(phone, "demo-phone-note");
  await phone.click("[data-open-large]");
  await phone.until("document.querySelector('[data-large-view] iframe')");
  await phone.settled();
  await phone.click("[role=dialog] button[aria-label=Comment]");
  const lost = "[...document.querySelectorAll('[role=dialog] button:not(.nb-inline-target)')].map((it) => [it.ariaLabel ?? it.innerText, it.getBoundingClientRect()]).filter(([, b]) => b.width < 44 || b.height < 44 || b.left < 0 || b.right > innerWidth).map(([name, b]) => [name, b.x, b.width, b.height])";
  check("the large window works with fingers too", (await phone.until("document.querySelector('[role=dialog] [data-point-bar]')?.innerText.includes('Tap something')")) && !(await phone.ev(lost)).length, await phone.ev(lost));
  await shot(phone, "demo-phone-large");
  check("no errors in the page", page.errors.length + phone.errors.length === 0, [...page.errors, ...phone.errors]);
}
