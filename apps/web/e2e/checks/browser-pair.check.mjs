// Two pages side by side: one local server in two separate browsers, started and stopped by a person only.
import { existsSync, readdirSync } from "node:fs";
import { createServer } from "node:http";
import { networkInterfaces } from "node:os";
import { join } from "node:path";
import { button, chromes, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };

const SHOP = `<!doctype html><meta name="viewport" content="width=device-width"><title>Shop</title><body style="margin:24px;font:18px sans-serif">
<h1>Shop</h1><p id="who"></p><script>who.textContent = document.cookie || "Nobody is signed in"</script>`;
const SIDES = ["First page", "Second page"];
const OPENER = button("Compare side by side");
const ADDRESS = '[aria-label="Address for both pages"]';
const canvas = (name) => `document.querySelector('[aria-label="${name}"] canvas[aria-label^="Page: Shop"]')`;
const LIVE = SIDES.map((name) => `${canvas(name)}?.width > 100`).join(" && ");
const BOXES = `${JSON.stringify(SIDES)}.map((name) => document.querySelector('[aria-label="' + name + '"] canvas').getBoundingClientRect())`;
const ALERT = `document.querySelector('[aria-label="Side by side"] [role="alert"]')?.textContent`;

export default async function ({ sandbox, chrome, check }) {
  let refusesLaptops = false;
  const visits = [];
  const web = createServer((asked, answer) => {
    const mobile = /Mobile/.test(asked.headers["user-agent"]);
    // Without the one by which NB Code recognises the browsers it opens.
    const cookie = (asked.headers.cookie ?? "").split("; ").filter((one) => !one.startsWith("nb_agent_browser=")).join("; ");
    if (asked.url === "/") visits.push({ mobile, cookie });
    if (asked.url === "/away") return answer.writeHead(302, { location: `http://${elsewhere}:${web.address().port}/` }).end();
    if (refusesLaptops && !mobile) return asked.socket.destroy();
    answer.setHeader("content-type", "text/html").end(SHOP);
  });
  // This computer by its address in the network, which counts as another one.
  const elsewhere = Object.values(networkInterfaces()).flat().find((one) => !one.internal && one.family === "IPv4")?.address;
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const shop = `127.0.0.1:${web.address().port}`;

  const { project, threads } = sandbox.projects[0];
  const path = `/api/browser/pairs/${threads[0].id}`;
  const sessions = async () => (await sandbox.api("GET", "/api/browser/sessions")).sessions;
  const profiles = join(sandbox.home, "browser-profiles");
  /** What a pair can leave: open pages, entries in the list of profiles, their folders and running browsers. */
  const left = async () => {
    const listed = (await sandbox.api("GET", "/api/browser/profiles")).profiles.filter(({ id }) => id.startsWith("prof_comparison")).map(({ id }) => id);
    const folders = existsSync(profiles) ? readdirSync(profiles) : [];
    return [...(await sessions()).map(({ session_id }) => session_id), ...listed, ...folders, ...chromes(sandbox.home).map(({ folder }) => folder)];
  };
  const show = async (size, thread = threads[0]) => {
    const page = await chrome.page(sandbox.base, size);
    await page.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
    await page.until(`document.querySelector('[aria-label="Side by side"]') || ${OPENER}`, 15_000);
    await page.ev(`document.querySelector('[aria-label="Side by side"]') || ${OPENER}?.click()`);
    if (!(await page.until(`document.querySelector('[aria-label="Side by side"]')`, 15_000))) throw new Error("two pages side by side are not offered");
    return page;
  };
  const start = async (page, address) => {
    await page.click(ADDRESS);
    await page.ev(`document.querySelector('${ADDRESS}').select()`);
    await page.type(address);
    await page.key("Enter");
  };
  /** The status of a request from the window, which has the key of NB Code. */
  const status = (method, body, headers = {}) =>
    page.ev(`fetch(${JSON.stringify(path)}, { method: "${method}", headers: ${JSON.stringify({ "content-type": "application/json", ...headers })}, body: ${JSON.stringify(body)} }).then((answer) => answer.status)`);
  const menusFit = async (page) => {
    for (const name of SIDES) {
      const opens = `document.querySelector('[aria-label="${name}"] button[aria-haspopup="dialog"]')`;
      await page.ev(`${opens}.click()`);
      await page.settled();
      const covered = await page.ev(`[...document.querySelectorAll('[aria-label="${name}"] [role="dialog"] :is(button:not([disabled]), input)')].map((one) => [one, one.getBoundingClientRect()]).filter(([one, box]) => !one.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))).length`);
      await page.ev(`${opens}.click()`);
      if (covered) return false;
    }
    return true;
  };
  const shot = async (name, on) => void (process.env.E2E_SHOTS && (await on.shot(join(process.env.E2E_SHOTS, `browser-pair-${name}.jpg`))));

  const page = await show("desktop");
  try {
    check("nothing opens by itself", (await left()).length === 0, await left());
    const size = { width: 390, height: 844, mobile: true };
    const body = JSON.stringify({ url: `http://${shop}/`, sides: [size, size] });
    check("an agent can't start it", (await status("POST", body, { "x-nb-asker": threads[0].id })) === 403 && (await left()).length === 0);

    await start(page, "https://example.com");
    check("an address that isn't on this computer is refused", await page.until(`${ALERT}?.includes("on this computer")`));
    if (elsewhere) {
      await start(page, `${shop}/away`);
      check("and so is one that leads away from it", await page.until(`${ALERT}?.includes("not on this computer")`, 30_000), await page.ev(ALERT));
      check("which leaves nothing open", await poll(async () => (await left()).length === 0), await left());
    }

    refusesLaptops = true;
    await start(page, shop);
    check("when one of the two doesn't open, it says so", await page.until(`${ALERT}?.includes("The second page didn't open")`, 30_000), await page.ev(ALERT));
    check("and the other one is closed again, with its profile", visits.some(({ mobile }) => mobile) && (await left()).length === 0, await left());
    refusesLaptops = false;

    const began = Date.now();
    await start(page, shop);
    check("both pages show live", await page.until(LIVE, 30_000), `${Date.now() - began} ms`);
    const opened = await sessions();
    check("in two sessions with a profile each, neither of them the usual one", opened.length === 2 && new Set(opened.map((one) => one.profile_id)).size === 2 && opened.every((one) => one.profile_id.startsWith("prof_comparison")), opened.map((one) => one.profile_id));
    const inPage = async ({ session_id }, script) => (await sandbox.api("POST", `/api/browser/sessions/${session_id}/evaluate`, { script })).result.value;
    const phone = opened.find((one) => one.viewport_w === 390), laptop = opened.find((one) => one.viewport_w === 1280);
    const widths = [await inPage(phone, "innerWidth"), await inPage(laptop, "innerWidth")];
    check("one as wide as a phone, the other as a laptop", String(widths) === "390,1280", widths);
    check("next to each other", await page.ev(`${BOXES}.every((box, at, all) => !at || (box.left >= all[at - 1].right && box.top === all[at - 1].top))`));
    check("the menus for their sizes are fully in view", await menusFit(page));

    await inPage(phone, `document.cookie = "user=Ada; path=/"; localStorage.user = "Ada"`);
    visits.length = 0;
    await page.ev(`${button("Reload both")}.click()`);
    check("both load again", await poll(() => visits.length === 2, 15_000), visits);
    const cookies = Object.fromEntries(visits.map(({ mobile, cookie }) => [mobile ? "phone" : "laptop", cookie]));
    check("only the page that signed in sends its cookie", cookies.phone === "user=Ada" && cookies.laptop === "", cookies);
    const kept = [await inPage(phone, "localStorage.user ?? ''"), await inPage(laptop, "localStorage.user ?? ''")];
    check("and only that one keeps what it stored", String(kept) === "Ada,", kept);
    await shot("desktop", page);

    check("an agent can't stop it", (await status("DELETE", undefined, { "x-nb-asker": threads[0].id })) === 403 && (await sessions()).length === 2);
    check("nor can a second pair start in the chat", (await status("POST", body)) === 409 && (await sessions()).length === 2);

    const mobile = await show("phone");
    check("a phone shows the same two pages", (await mobile.until(LIVE, 30_000)) && (await sessions()).length === 2);
    const fits = await mobile.ev(`${JSON.stringify(SIDES)}.every((name) => { const box = document.querySelector('[aria-label="' + name + '"] canvas').getBoundingClientRect(); return box.width > 60 && box.left >= 0 && box.top >= 0 && box.right <= innerWidth && box.bottom <= innerHeight; })`);
    check("both in view at once", fits);
    check("also the menus for their sizes", await menusFit(mobile));
    await shot("phone", mobile);
    const other = await show("desktop", threads[1]);
    check("another chat has none", await other.until(`document.querySelector('${ADDRESS}')`));
    await other.close();

    await mobile.ev(`${button("Stop both")}.click()`);
    check("one button stops both", await mobile.until(`document.querySelector('${ADDRESS}')`, 30_000));
    check("and deletes what they kept", (await left()).length === 0, await left());
    await mobile.close();

    // The window that shows the stopped pair still offers to stop it.
    await page.send("Page.bringToFront");
    await page.ev(`${button("Stop both")}?.click()`);
    check("another window that still shows them notices", await page.until(`document.querySelector('${ADDRESS}')`, 30_000));
    const errors = page.errors.join("\n");

    // The window goes away while they start.
    await page.ev(`void fetch(${JSON.stringify(path)}, { method: "POST", headers: { "content-type": "application/json" }, body: ${JSON.stringify(body)} })`);
    await poll(() => chromes(sandbox.home).length > 0);
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
    check("a pair whose window went away while it started can still be stopped", (await sandbox.api("GET", path)).pair?.sides.length === 2 && (await sessions()).length === 2);

    await sandbox.restart("SIGKILL");
    check("after a crash of NB Code nothing of it is left", (await sandbox.api("GET", path)).pair === null && (await poll(async () => (await left()).length === 0)), await left());
    check("no errors in the console", errors === "", errors);
  } finally {
    await sandbox.api("DELETE", path).catch(() => {});
    web.closeAllConnections();
    web.close();
  }
}
