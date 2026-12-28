// What is left at Kimi, GLM and Mistral, in the views that show Claude's and Codex's. The figures are made up in the page:
// nothing is sent to any of these makers.
export const options = { projects: 1, threads: 1, messages: 0 };

const inDays = (days) => new Date(Date.now() + days * 86_400_000).toISOString();
const plan = (id, name, more) => ({ id, name, kind: "plan", status: "ok", observed_at: new Date().toISOString(), error: null, windows: [], subscriptions: [], with_some_left: null, balance: null, hours: null, local: null, ...more });
const limit = (id, label, left_percent, days) => ({ id, label, model: null, left_percent, resets_at: inDays(days) });
const PLANS = [
  plan("kimi", "Kimi API", { kind: "balance", balance: { remaining_usd: 49.58, currency: "USD", low: false } }),
  plan("kimi-cn", "Kimi API China", { kind: "balance", balance: { remaining_usd: 12.4, currency: "CNY", low: false } }),
  plan("kimi-code", "Kimi Code plan", { windows: [limit("five_hour", "5-hour", 62, 0.1)], missing: ["Weekly"] }),
  plan("glm", "GLM Coding Plan", { status: "exhausted", windows: [limit("five_hour", "5-hour", 90, 0.1), limit("seven_day", "Weekly", 71, 3), limit("monthly", "Monthly", 0, 11)] }),
  plan("mistral", "Mistral", { kind: "balance", spent: { amount: 41.2, currency: "EUR", limit: 150, counted_here: false, partial: false } }),
  plan("mistral-2", "Mistral without a key", { kind: "balance", spent: { amount: 3.07, currency: "USD", limit: null, counted_here: true, partial: true } }),
];

export default async function ({ sandbox, chrome, check }) {
  for (const size of ["desktop", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    const shot = async (name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}-${size}.jpg`)));
    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `{
      const real = window.fetch;
      window.fetch = async (url, init) => {
        const answer = await real(url, init);
        if (!String(url).includes("/api/usage/plans")) return answer;
        return new Response(JSON.stringify({ ...(await answer.json()), plans: ${JSON.stringify(PLANS)} }), { headers: { "content-type": "application/json" } });
      };
    }` });
    await page.goto("/?settings=usage&tab=plans");
    const text = (id) => page.ev(`document.querySelector('[data-setting="What is left"] [data-plan="${id}"]')?.innerText.replace(/\\s+/g, ' ')`);
    await page.until("document.querySelector('[data-plan=\"mistral-2\"]')", 15_000);
    await page.settled();
    const said = Object.fromEntries(await Promise.all(PLANS.map(async ({ id }) => [id, await text(id)])));
    check(`${size}: a balance in its own currency`, said.kimi?.includes("$49.58") && /CN¥12\.40|¥12\.40/.test(said["kimi-cn"]), said);
    check(`${size}: a limit nobody could read is unknown, not full or empty`, /Weekly Unknown/.test(said["kimi-code"]) && said["kimi-code"].includes("62%") && !/Weekly \d/.test(said["kimi-code"]), said["kimi-code"]);
    check(`${size}: a month that is used up shows beside an open week`, /Monthly .*0%/.test(said.glm) && said.glm.includes("71%"), said.glm);
    check(`${size}: Mistral's month against its limit`, /€41\.20 of €150/.test(said.mistral), said.mistral);
    check(`${size}: and NB Code's own count is called that`, /At least \$3\.07 this month/.test(said["mistral-2"]) && said["mistral-2"].includes("NB Code's own count"), said["mistral-2"]);
    check(`${size}: nothing sticks out`, await page.ev("document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll('[data-plan]')].every((row) => row.scrollWidth <= row.clientWidth + 1)"));
    await shot("maker-limits");
    await page.ev("document.querySelector('[data-plan=mistral]').scrollIntoView({ block: 'center' })");
    await shot("maker-limits-more");

    await page.goto("/");
    await page.key(",", "m");
    await page.until("document.querySelector('[data-settings-tab=providers]')");
    await page.ev("document.querySelector('[data-settings-tab=providers]').click()");
    const button = "[...document.querySelectorAll('button')].find((b) => b.innerText.trim() === 'Mistral')";
    await page.until(`!!${button}`, 15_000);
    await page.ev(`${button}.click()`);
    const form = "document.querySelector('[data-provider-editor]')";
    check(`${size}: the form for Mistral has a place for the key of its Admin API`, await page.until(`${form}?.querySelectorAll('input[type=password]').length === 2`), await page.ev(`${form}?.innerText`));
    await page.ev(`${form}.querySelectorAll('input[type=password]')[1].scrollIntoView({ block: 'center' })`);
    await shot("add-mistral");
    check(`${size}: no page errors`, page.errors.length === 0, page.errors.join("; "));
    await page.close();
  }
}
