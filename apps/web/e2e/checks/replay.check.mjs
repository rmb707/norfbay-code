// A recording of what someone did on a page: its video, its timeline and its steps go together, whichever of them is
// used, on a computer and on a phone, in dark and in light, with a video and without. Playing it does nothing on the page.
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { copyFileSync } from "node:fs";
import { join } from "node:path";
import { sleep } from "../browser.mjs";
import { button, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };
process.env.NB_BROWSER_HEADLESS = "1";

const SHOP = `<!doctype html><title>Lamps</title><meta name="viewport" content="width=device-width"><body style="margin:0;font:20px sans-serif;background:#fff">
<button style="position:absolute;left:100px;top:100px;width:200px;height:60px" onclick="document.body.style.background='#1a7f37';fetch('/orders',{method:'POST'})">Order</button>
<button aria-label="Cancel ${"it ".repeat(17)}\u00e9\u{1f600}" style="position:absolute;left:100px;top:200px;width:200px;height:60px" onclick="document.body.style.background='#8250df';fetch('/orders',{method:'POST'})">Cancel</button>`;

const VIDEO = `document.querySelector('video[aria-label="Video of the recording"]')`;
const SLIDER = `document.querySelector('input[aria-label="Moment of the recording"]')`;
const ROWS = `[...document.querySelectorAll('[aria-label="Steps"] button')]`;
const row = (text) => `${ROWS}.find((b) => b.innerText.includes(${JSON.stringify(text)}))`;
const isCurrent = (text) => `${ROWS}.filter((b) => b.getAttribute("aria-current") === "step").length === 1 && ${row(text)}?.getAttribute("aria-current") === "step"`;
/** The color of the page in the video, away from its buttons. */
const COLOR = `(() => { const v = ${VIDEO}, c = document.createElement("canvas"); c.width = v.videoWidth; c.height = v.videoHeight; const g = c.getContext("2d"); g.drawImage(v, 0, 0); return [...g.getImageData(c.width - 60, c.height - 60, 1, 1).data].slice(0, 3); })()`;
const near = (seen, wanted) => Array.isArray(seen) && wanted.every((part, nth) => Math.abs(part - seen[nth]) < 24);

export default async function ({ sandbox, chrome, check }) {
  const orders = [];
  const web = createServer((asked, answer) => {
    if (asked.method === "POST") orders.push(asked.url);
    answer.setHeader("content-type", "text/html; charset=utf-8").end(SHOP);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const { project, threads: [thread] } = sandbox.projects[0];
  const agent = async (path, body) => (await (await fetch(`${sandbox.base}/api/browser/sessions${path}`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": thread.id }, body: JSON.stringify(body) })).json()).observation;
  const pages = [];
  /** Opens the shop beside the thread on a device of this size. */
  const open = async (size, theme) => {
    const page = await chrome.page(sandbox.base, size, { theme });
    pages.push(page);
    await page.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
    const show = `document.querySelector('[aria-label^="Show Lamps"]')`;
    await page.until(`${show} || document.querySelector('canvas[aria-label="Page: Lamps"]')`, 15_000);
    await page.ev(`${show}?.click()`);
    await page.until(`document.querySelector('canvas[aria-label="Page: Lamps"]:not([aria-busy="true"])')?.width > 100`, 15_000);
    await page.until(button("Take over"), 1500);
    await page.ev(`${button("Take over")}?.click()`);
    return page;
  };
  const record = async (page) => {
    await page.click('button[aria-label="More for this page"]');
    const start = `[...document.querySelectorAll('[role="menu"] button, [role="dialog"] button')].find((b) => b.textContent.trim().startsWith("Record what I do"))`;
    await page.until(start);
    await page.ev(`${start}.click()`);
    return page.until(`document.querySelector("[data-recording]")?.innerText.includes("1 step")`, 10_000);
  };
  const stop = async (page) => {
    await page.ev(`${button("Stop")}.click()`);
    return page.until(SLIDER, 20_000);
  };
  const shot = async (page, name) => process.env.E2E_SHOTS && page.shot(join(process.env.E2E_SHOTS, `replay-${name}.jpg`));
  const fits = (page) => page.ev(`document.documentElement.scrollWidth <= innerWidth && [...${SLIDER}.closest("section").querySelectorAll("button, input, video")].every((it) => { const b = it.getBoundingClientRect(); return b.left >= 0 && b.right <= innerWidth + 1; })`);

  try {
    const { session_id: id } = await agent("", { url: `http://127.0.0.1:${sandbox.port + 10}/` });
    const page = await open("desktop", "obsidian");
    check("a recording starts", await record(page));
    const press = async (text) => {
      // The page is 1280 pixels wide, whatever size it is shown in.
      const { x, y, width } = await page.ev(`document.querySelector('canvas[aria-label="Page: Lamps"]').getBoundingClientRect().toJSON()`);
      const [left, top] = [200, text === "Order" ? 130 : 230].map((at, nth) => [x, y][nth] + (at * width) / 1280);
      for (const type of ["mouseMoved", "mousePressed", "mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, x: left, y: top, button: type === "mouseMoved" ? "none" : "left", clickCount: type === "mouseMoved" ? 0 : 1 });
    };
    await sleep(1200);
    await press("Order");
    await poll(() => orders.length === 1);
    await sleep(1500);
    await press("Cancel");
    await poll(() => orders.length === 2);
    await sleep(1500);
    check("it ends with its timeline", (await stop(page)) && orders.length === 2, orders);
    check("the video is there", await page.until(`${VIDEO}?.readyState > 1 && ${VIDEO}.seekable.length === 1`, 10_000));

    const steps = await page.ev(`${ROWS}.map((b) => b.innerText.replace(/\\s+/g, " "))`);
    check("every step is on the list and has a mark on the timeline", steps.length === 3 && (await page.ev(`document.querySelectorAll("[data-replay-mark]").length`)) === 3, steps);
    check("it starts at the first step", await page.ev(`${ROWS}[0].getAttribute("aria-current") === "step" && ${VIDEO}.paused && ${VIDEO}.currentTime === 0`));
    await shot(page, "desktop-dark");

    /** Where the video, the slider and the list are. */
    const where = () => page.ev(`({ video: ${VIDEO}?.currentTime, slider: Number(${SLIDER}.value), said: ${SLIDER}.getAttribute("aria-valuetext"), now: document.querySelector("[data-replay-now]").innerText })`);
    const together = async () => { const { video, slider } = await where(); return Math.abs(video - slider) < 0.11; };
    const settled = () => page.until(`!${VIDEO}.seeking && ${VIDEO}.readyState > 1`);

    await page.ev(`${row("Cancel")}.click()`);
    await settled();
    const atCancel = await where();
    check("a step brings the video and the timeline to its moment", (await together()) && (await page.ev(isCurrent("Cancel"))) && atCancel.now.startsWith("Step 3 of 3") && atCancel.said.includes("Cancel"), atCancel);
    check("the picture there is the one before the click changed the page", near(await page.ev(COLOR), [0x1a, 0x7f, 0x37]), await page.ev(COLOR));
    await page.ev(`${row("Order")}.click()`);
    await settled();
    check("back to an earlier step shows the page as it was then", near(await page.ev(COLOR), [255, 255, 255]) && (await page.ev(isCurrent("Order"))), await page.ev(COLOR));

    await page.click('button[aria-label="Next step"]');
    check("the next step is one press away", await page.ev(isCurrent("Cancel")));
    check("after the last there is none", await page.ev(`document.querySelector('button[aria-label="Next step"]').getAttribute("aria-disabled") === "true"`));
    await page.click('button[aria-label="Next step"]');
    check("and pressing on stays there", await page.ev(isCurrent("Cancel")));
    await page.click('button[aria-label="Previous step"]');
    check("and so is the one before", await page.ev(isCurrent("Order")));

    await page.ev(`${SLIDER}.focus()`);
    await page.key("Home");
    await settled();
    check("Home goes to the start", (await where()).video === 0 && (await page.ev(`${ROWS}[0].getAttribute("aria-current") === "step"`)), await where());
    await page.key("PageDown");
    check("Page Down goes to the next step", await page.ev(isCurrent("Order")));
    await page.key("End");
    await settled();
    check("End goes to the end", (await page.ev(`${VIDEO}.duration - ${VIDEO}.currentTime < 0.15`)) && (await page.ev(isCurrent("Cancel"))), await where());
    check("the page at the end is in the picture", near(await page.ev(COLOR), [0x82, 0x50, 0xdf]), await page.ev(COLOR));
    const end = (await where()).video;
    await page.key("ArrowLeft");
    await settled();
    check("an arrow moves a second", Math.abs(end - (await where()).video - 1) < 0.2, [end, await where()]);

    // The person drags: down at the end, over to the start.
    const track = await page.ev(`(() => { const b = ${SLIDER}.getBoundingClientRect(); return [b.x + 9, b.right - 9, b.y + b.height / 2]; })()`);
    const mouse = (type, x) => page.send("Input.dispatchMouseEvent", { type, x, y: track[2], button: "left", buttons: type === "mouseReleased" ? 0 : 1, clickCount: 1 });
    await mouse("mousePressed", track[1]);
    for (const part of [0.75, 0.5, 0.25, 0]) await mouse("mouseMoved", track[0] + (track[1] - track[0]) * part);
    await mouse("mouseReleased", track[0]);
    await settled();
    check("dragging takes the video and the steps along", (await together()) && (await where()).video < 0.3 && (await page.ev(`${ROWS}[0].getAttribute("aria-current") === "step"`)), await where());

    await page.ev(`${SLIDER}.focus()`);
    await page.key(" ");
    check("Space plays", await page.until(`!${VIDEO}.paused && document.querySelector('button[aria-label="Pause"]')`));
    const passed = [];
    await poll(async () => {
      const now = await page.ev(`${ROWS}.findIndex((b) => b.getAttribute("aria-current") === "step")`);
      if (passed.at(-1) !== now) passed.push(now);
      return page.ev(`${VIDEO}.ended`);
    }, 15_000);
    check("the steps follow while it plays, in order, to the end", passed.join() === "0,1,2" && (await page.until(`document.querySelector('button[aria-label="Play"]')`)), passed);
    check("and they are where the video is", await together(), await where());
    await page.click('button[aria-label="Play"]');
    check("playing again starts over", await page.until(`!${VIDEO}.paused && ${VIDEO}.currentTime < 1.2`));
    await page.click('button[aria-label="Pause"]');
    check("Pause stops it", await page.until(`${VIDEO}.paused`));

    await page.ev(`${button("Playwright test")}.click()`);
    await page.click('button[aria-label="Next step"]');
    check("the timeline says the step also beside the test", (await where()).now.startsWith("Step "), await where());
    await page.ev(`${button("Steps")}.click()`);
    check("watching it did nothing on the page", orders.length === 2, orders);
    await page.click('button[aria-label="Back to the page"]');
    check("it closes", await page.until(`!${SLIDER}`));

    /** The next recording ends like this. Answers only what the page asks itself. */
    const endsWith = (it, change) => it.ev(`(() => { const real = fetch; window.fetch = async (at, how) => {
      const answer = await real(at, how);
      if (!String(how?.body).includes("record_stop")) return answer;
      const said = await answer.json();
      (${change})(said.observation.result);
      return new Response(JSON.stringify(said), { status: answer.status, headers: { "content-type": "application/json" } });
    }; })()`);
    // As many steps as a long recording has, two of them at the same moment.
    const LONG = `(r) => { r.steps = Array.from({ length: 40 }, (_, n) => ({ at: r.seconds * Math.min(n, 38) / 40, text: "Click “Lamp " + (n + 1) + "” with a name that is long enough to need a second line on a phone" })); }`;

    const phone = await open("phone", "light");
    await endsWith(phone, LONG);
    await record(phone);
    await sleep(1500);
    check("on a phone it opens too", await stop(phone));
    await phone.until(`${VIDEO}?.readyState > 1`, 10_000);
    check("everything fits its width", await fits(phone));
    check("what is pressed is large enough for a finger", await phone.ev(`[...document.querySelectorAll('[role="group"][aria-label="Replay"] button, input[aria-label="Moment of the recording"]')].every((it) => it.getBoundingClientRect().height >= 44)`));
    await phone.ev(`${row("Lamp 39”")}.click()`);
    const first = await phone.ev(isCurrent("Lamp 39”"));
    await phone.click('button[aria-label="Next step"]');
    check("of two steps at the same moment each can be chosen", first && (await phone.ev(isCurrent("Lamp 40”"))));
    check("and it is in view on the list", await phone.ev(`(() => { const l = document.querySelector('[aria-label="Steps"]').getBoundingClientRect(), b = ${row("Lamp 40”")}.getBoundingClientRect(), bar = ${button("Add to message")}.closest("footer").getBoundingClientRect(); return b.top >= l.top - 1 && b.bottom <= Math.min(l.bottom, bar.top) + 1; })()`));
    check("a finger gets the width of the screen to move on", await phone.ev(`${SLIDER}.getBoundingClientRect().width > innerWidth * 0.85`));
    await shot(phone, "phone-light");
    await phone.click('button[aria-label="Back to the page"]');

    const light = await open("desktop", "light");
    await endsWith(light, `(r) => { r.video = null; r.video_problem = "the video program stopped"; }`);
    await record(light);
    await sleep(1200);
    check("without a video it says why, and has a timeline", (await stop(light)) && (await light.ev(`document.body.innerText.includes("There is no video of this: the video program stopped. The steps are complete.")`)));
    check("with nothing to play", await light.ev(`!${VIDEO} && !document.querySelector('button[aria-label="Play"]') && !document.querySelector('button[aria-label="Full screen"]')`));
    await light.ev(`${SLIDER}.focus()`);
    await light.key("End");
    await light.key(" ");
    check("its timeline still moves", await light.ev(`Number(${SLIDER}.value) > 1 && ${ROWS}.at(-1).getAttribute("aria-current") === "step"`));
    await shot(light, "no-video-light");
    await light.click('button[aria-label="Back to the page"]');

    // The file is gone when someone looks at it, and comes back.
    await light.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
    await light.until(`document.querySelector('[aria-label^="Show Lamps"]') || document.querySelector('canvas[aria-label="Page: Lamps"]')`, 15_000);
    await light.ev(`document.querySelector('[aria-label^="Show Lamps"]')?.click()`);
    await light.until(`document.querySelector('canvas[aria-label="Page: Lamps"]:not([aria-busy="true"])')?.width > 100`, 15_000);
    await endsWith(light, `(r) => { window.realVideo = r.video; r.video = r.video.replace(/webm$/, "gone.webm"); }`);
    await record(light);
    await sleep(1500);
    await stop(light);
    const gone = `document.body.innerText.includes("The video can't be shown here. The steps are complete.")`;
    check("a video that can't be loaded is said, and the steps stay", (await light.until(gone, 10_000)) && (await light.ev(`${ROWS}.length > 0 && !document.querySelector('button[aria-label="Play"]')`)));
    await light.ev(`${SLIDER}.focus()`);
    await light.key("ArrowRight");
    await light.ev(`${button("Try again")}.click()`);
    check("trying again says it again", await light.until(gone, 10_000));
    const video = await light.ev("realVideo");
    copyFileSync(video, video.replace(/webm$/, "gone.webm"));
    await light.ev(`${button("Try again")}.click()`);
    check("once it is back it goes on at the same moment", await light.until(`${VIDEO}?.readyState > 1 && Math.abs(${VIDEO}.currentTime - 1) < 0.11 && document.querySelector('button[aria-label="Play"]')`, 10_000), await light.ev(`${VIDEO}?.currentTime`));
    // Only the decoder error is injected. The real recording must reload and seek, once.
    const decodeError = () => light.ev(`((v) => {
      Object.defineProperty(v, "error", { configurable: true, value: { code: MediaError.MEDIA_ERR_DECODE } });
      v.dispatchEvent(new Event("error"));
      delete v.error;
    })(${VIDEO})`);
    await light.ev(`window.reloads = 0; ${VIDEO}.addEventListener("loadstart", () => window.reloads++)`);
    await decodeError();
    check("one decoder error recovers at the step", await light.until(`window.reloads === 1 && ${VIDEO}?.readyState > 1 && Math.abs(${VIDEO}.currentTime - 1) < 0.11`));
    await decodeError();
    check("a second error leaves the steps and offers manual retry", (await light.until(gone)) && await light.ev(`window.reloads === 1 && ${ROWS}.length > 0`));
    check("nothing reached the page in any of these", orders.length === 2, orders);
  } finally {
    spawnSync("pkill", ["-f", `user-data-dir=${sandbox.home}`]);
    web.close();
  }
  const errors = pages.flatMap((page) => page.errors);
  check("no errors in the console", errors.length === 0, errors.join("\n"));
}
