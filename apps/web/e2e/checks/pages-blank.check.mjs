// Chrome now and then forgets that someone wants to see a page, when that is asked just while its address arrives. The page
// is there all the same, instead of staying empty until the panel gets another size.
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { poll } from "../helpers.mjs";

const forgets = fileURLToPath(new URL("../dropping-chrome.mjs", import.meta.url));
export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_BIN: forgets, NB_BROWSER_FORGETS_PICTURES: "1" } };

export default async function ({ sandbox, chrome, check }) {
  const web = createServer(({ url }, answer) => answer.setHeader("content-type", "text/html").end(`<!doctype html><title>${url === "/" ? "Shop" : "Lamp"}</title><body style="margin:0"><button style="width:100%;height:300px" onclick="this.textContent='Bought'">Buy</button>`));
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const site = `127.0.0.1:${sandbox.port + 10}`;
  const { project, threads } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base, "desktop");
  const picture = (name) => page.until(`document.querySelector('canvas[aria-label="Page: ${name}"]:not([aria-busy="true"])')?.width > 300`, 8000);
  try {
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);
    await page.until(`document.querySelector('[aria-label="Address"]')`, 15_000);
    await page.click('[aria-label="Address"]');
    await page.type(`${site}/`);
    await page.key("Enter");
    check("a page is seen although Chrome forgot the first request for its picture", await picture("Shop"));
    const [{ session_id: id }] = (await sandbox.api("GET", "/api/browser/sessions")).sessions;
    // The page gets the panel's size a moment later. Until its picture has that shape too, a press is ignored on purpose: it was meant for what was there before.
    const seen = `(one=>[one.width/one.height,one.parentElement.getBoundingClientRect(),one.parentElement.parentElement.getBoundingClientRect()].map((it)=>it.width?it.width/it.height:it))(document.querySelector('canvas[aria-label="Page: Shop"]'))`;
    const fits = `(([picture,page,panel])=>Math.abs(picture-panel)<.01&&Math.abs(page-panel)<.01)(${seen})`;
    check("which soon has the shape of the panel", await page.until(fits, 8000), await page.ev(seen));
    const [x, y] = await page.ev(`(b=>[b.x+b.width/2,b.y+100])(document.querySelector('canvas[aria-label^="Page: "]').getBoundingClientRect())`);
    for (const type of ["mousePressed", "mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
    let said;
    const isBought = await poll(async () => (said = (await sandbox.api("POST", `/api/browser/sessions/${id}/evaluate`, { script: "document.querySelector('button').textContent" })).result).value === "Bought");
    check("and a click reaches it", isBought, isBought ? "" : { said, pressed: [x, y], now: await page.ev(`(b=>[b.x,b.y,b.width,b.height])(document.querySelector('canvas[aria-label^="Page: "]').getBoundingClientRect())`) });
    await page.click('button[aria-label="New tab"]');
    await page.until(`document.activeElement?.getAttribute("aria-label") === "Address"`);
    await page.type(`${site}/lamp`);
    await page.key("Enter");
    check("the next one is there at once as well", await picture("Lamp"));
  } finally {
    web.close();
  }
  check("no errors in the console", page.errors.length === 0, page.errors.join("\n"));
}
