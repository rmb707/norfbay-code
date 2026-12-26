// The subscriptions a model router uses can be set where their leftovers show. What the router refuses says so.
import { writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const pool = { id: "neon", kind: "subscription", model: "gemini-4-neon", name: "Neon", priority: 70, enabled: true, slots: 2, effortLevels: ["low", "medium", "high"], usagePool: "antigravity", minRemainingPercent: 2, remainingPercent: 44, healthy: true };
  const asked = [];
  let refuses = false;
  const router = createServer((req, res) => {
    let body = "";
    req.on("data", (part) => (body += part));
    req.on("end", () => {
      const reply = (status, value) => { res.writeHead(status, { "content-type": "application/json" }); res.end(JSON.stringify(value)); };
      if (req.method === "GET") return reply(200, { ok: true, tiers: { subscription: [pool], remote: [], local: [] } });
      if (req.url !== "/fleet/control/target") return reply(404, {});
      const change = JSON.parse(body);
      asked.push(change);
      if (refuses) return reply(400, { error: { message: "The file can't be written" } });
      Object.assign(pool, change);
      reply(200, { ok: true, target: pool });
    });
  });
  const port = sandbox.port + 7;
  await new Promise((ready) => router.listen(port, "127.0.0.1", ready));
  try {
    writeFileSync(join(sandbox.home, "fleet.json"), JSON.stringify({ env: { NB_FLEET_HARNESS_URL: `http://127.0.0.1:${port}` } }));
    await sandbox.restart("SIGTERM");
    const page = await chrome.page(sandbox.base, "desktop");
    await page.goto(`/?project=${sandbox.projects[0].project.id}`);
    const pick = (what) => page.until(`(()=>{const it=${what};it?.click();return !!it})()`, 10_000);
    await page.key(",", "m");
    await pick("document.querySelector('[data-settings-tab=\"usage\"]')");
    await pick("[...document.querySelectorAll('[role=radio]')].find((tab) => tab.innerText.trim() === 'Plans and limits')");
    const row = "document.querySelector('[data-fleet-pool=\"neon\"]')";
    check("a pool shows with what it has left", await page.until(`${row}?.innerText.includes("44% left")`, 10_000));
    await page.ev(`${row}.scrollIntoView({ block: "center" })`);
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/pools.jpg`);
    await pick(`[...${row}.querySelectorAll('[role=radio]')].find((one) => one.innerText.trim() === 'Off')`);
    check("it can be switched off", (await page.until(`${row}.innerText.includes("Switched off")`)) && asked[0].id === "neon" && asked[0].enabled === false, asked);
    const type = async (label, text) => {
      await page.ev(`(()=>{const it=${row}.querySelector('input[aria-label="${label}"]');it.focus();Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set.call(it,"${text}");it.dispatchEvent(new Event("input",{bubbles:true}))})()`);
      await page.key("Enter");
    };
    const before = asked.length;
    await type("Priority", "");
    await new Promise((done) => setTimeout(done, 300));
    check("an empty field saves nothing", asked.length === before, asked);
    await type("At once", "4");
    check("a number is saved", await page.until(`${row}.querySelector('input[aria-label="At once"]').value === "4" && !${row}.querySelector('input[aria-label="At once"]').disabled`) && pool.slots === 4, asked);
    refuses = true;
    await type("At once", "6");
    check("what isn't saved says so and goes back", await page.until(`${row}.querySelector('[role=alert]')?.innerText === "Not saved: The file can't be written" && ${row}.querySelector('input[aria-label="At once"]').value === "4"`), await page.ev(`${row}.innerText`));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/pools-refused.jpg`);
  } finally {
    router.close();
  }
}
