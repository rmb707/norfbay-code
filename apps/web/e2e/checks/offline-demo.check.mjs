// Exercise the same offline responses the iOS and Android apps put before the web UI.
import { readFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 0, opensPages: false };

export default async function ({ sandbox, chrome, check }) {
  const demo = (name) => readFileSync(new URL("../../../mobile/demo/" + name, import.meta.url), "utf8");
  for (const size of ["tablet", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: "window.__nbDemoData = " + demo("data.json") + ";\n" + demo("demo.js") });
    await page.goto("/");
    const see = 'button[aria-label="See what changed"]';
    if (!await page.until(`document.querySelector('${see}')`)) throw new Error("No Changes button in the offline demo");
    await page.click(see);
    check(size + ": the sample loads its changed file", await page.until("document.body.innerText.includes('map.ts')"), await page.ev("document.body.innerText.slice(-190)"));
    check(size + ": the patch is visible", await page.until("document.body.innerText.includes('export const offline = true;')"));
    check(size + ": no missing response in Changes", !await page.ev("document.body.innerText.includes('Not part of the demo')"));
    check(size + ": the demo needs no live project", !page.requests.some(r => r.url.startsWith("/api/projects/")));
    if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "offline-" + size + ".jpg"));
    await page.close();
  }
}
