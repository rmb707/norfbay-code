// What is left at Kimi, GLM and Mistral, in the views that show Claude's and Codex's. A stand-in answers for all of these
// makers, and what they answer goes through the real daemon. Only a build for development asks a stand-in. Any other
// would ask the makers themselves, so the way to the internet ends here too.
import { readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";

const KEYS = ["kimi", "kimi_cn", "kimi_code", "glm", "mistral", "mistral_admin", "mistral_limit", "mistral_own"];
const keyOf = (name) => `made-up-key-${name}`;
export const options = {
  projects: 1,
  threads: 1,
  messages: 0,
  env: (port) => ({
    NB_TEST_MAKERS: `http://127.0.0.1:${port + 10}`,
    HTTPS_PROXY: `http://127.0.0.1:${port + 11}`,
    ...Object.fromEntries(KEYS.map((name) => [`MAKER_${name.toUpperCase()}`, keyOf(name)])),
  }),
};

const inDays = (days) => new Date(Date.now() + days * 86_400_000).toISOString();
const glm = (unit, number, percentage, days) => ({ type: "TOKENS_LIMIT", unit, number, percentage, ...(days && { nextResetTime: Date.parse(inDays(days)) }) });
const daily = { product: "api", products: ["api"], period: "day", period_count: 1, anchor: "calendar", used: 4.5, amount: 5, currency: "EUR", reached: false, resets_at: inDays(0.2) };
const limits = (own) => ({ user: { exempt: false, limits: [] }, api_keys: own, blocked: { api: null, vibe: null } });
/** By address and key: a key that goes anywhere else gets no answer, and is told below. */
const ANSWERS = {
  [`/api.moonshot.ai/v1/users/me/balance ${keyOf("kimi")}`]: { code: 0, status: true, data: { available_balance: 49.58 } },
  [`/api.moonshot.cn/v1/users/me/balance ${keyOf("kimi_cn")}`]: { code: 0, status: true, data: { available_balance: 12.4 } },
  [`/api.kimi.com/coding/v1/usages ${keyOf("kimi_code")}`]: { usages: { limit_5h: { used_ratio: 0.38, reset_time: inDays(0.1) }, limit_month_total: { used_ratio: 0.2, reset_time: inDays(11) } } },
  [`/api.z.ai/api/monitor/usage/quota/limit ${keyOf("glm")}`]: { code: 200, success: true, data: { limits: [glm(3, 5, 100, 0.1), glm(6, 1, 100)] } },
  [`/api.mistral.ai/v1/admin/spending-cap ${keyOf("mistral_admin")}`]: { limits: { currency: "EUR", completion: { usage: 41.2, usage_limit: 150, no_monthly_limit: false, monthly_limit_reached: false } } },
  [`/api.mistral.ai/v1/billing/spending-limits/me ${keyOf("mistral_limit")}`]: limits([{ api_key_id: "x", limits: [daily] }]),
  [`/api.mistral.ai/v1/billing/spending-limits/me ${keyOf("mistral_own")}`]: limits([]),
};

const provider = (id, display_name, base_url, key, more) => ({ id, display_name, driver: "open_ai_compat", enabled: true, provider_tier: "open_router", is_open_weight: false, base_url, api_key_ref: `env:MAKER_${key.toUpperCase()}`, default_model: "some-model", allowed_models: ["some-model"], ...more });
const PROVIDERS = [
  provider("kimi", "Kimi API", "https://api.moonshot.ai/v1", "kimi"),
  provider("kimi-cn", "Kimi API China", "https://api.moonshot.cn/v1", "kimi_cn"),
  provider("kimi-code", "Kimi Code plan", "https://api.kimi.com/coding/v1", "kimi_code", { provider_tier: "frontier" }),
  provider("glm", "GLM Coding Plan", "https://api.z.ai/api/anthropic", "glm", { driver: "claude_cli", provider_tier: "frontier" }),
  provider("deepseek", "DeepSeek", "https://api.deepseek.com/v1", "deepseek", { enabled: false }),
  provider("mistral", "Mistral", "https://api.mistral.ai/v1", "mistral"),
  provider("mistral-limit", "Mistral with a limit", "https://api.mistral.ai/v1", "mistral_limit"),
  provider("mistral-own", "Mistral without a limit", "https://api.mistral.ai/v1", "mistral_own"),
];

export default async function ({ sandbox, chrome, check }) {
  const { api, home, port } = sandbox;
  const asked = new Set();
  const lost = new Set();
  const outside = new Set();
  let silent = false;
  const makers = createServer((request, response) => {
    const what = `${request.url} ${request.headers.authorization?.replace("Bearer ", "")}`;
    asked.add(what);
    if (!ANSWERS[what]) lost.add(what);
    response.writeHead(silent ? 503 : ANSWERS[what] ? 200 : 404, { "content-type": "application/json" }).end(JSON.stringify((!silent && ANSWERS[what]) || {}));
  });
  const internet = createServer((_, response) => response.writeHead(403).end());
  internet.on("connect", (request, socket) => {
    outside.add(request.url);
    socket.on("error", () => {});
    socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
  });
  await Promise.all([[makers, 10], [internet, 11]].map(([server, at]) => new Promise((ready) => server.listen(port + at, "127.0.0.1", ready))));

  const file = join(home, "settings.json");
  const settings = JSON.parse(readFileSync(file, "utf8"));
  writeFileSync(file, JSON.stringify({ ...settings, custom_providers: [...settings.custom_providers, ...PROVIDERS], admin_key_refs: { mistral: "env:MAKER_MISTRAL_ADMIN" } }));
  // One reply of this month with a price, and one without.
  const db = new DatabaseSync(join(home, "nb-code.sqlite"), { timeout: 15_000 });
  const hour = `${new Date().toLocaleDateString("sv")} 00`;
  const reply = db.prepare("INSERT INTO usage_log (turn_id, hour, provider_id, model, paid_by, tokens_in, price_usd) VALUES (?, ?, 'mistral-own', 'some-model', 'key', 1000, ?)");
  reply.run("priced", hour, 3.07);
  reply.run("unpriced", hour, null);
  db.prepare("INSERT INTO usage_log (turn_id, hour, provider_id, model, paid_by, tokens_in) VALUES ('busy', ?, 'deepseek', 'deepseek-v4-pro', 'key', 1000)").run(hour);
  db.close();
  await sandbox.restart("SIGTERM");

  const read = async () => Object.fromEntries((await api("GET", "/api/usage/plans?refresh=1")).plans.map((plan) => [plan.id, plan]));
  let plans = await read();
  if (asked.size === 0) {
    check("this check needs a build for development (cargo build -p nb-daemon): another one doesn't ask the stand-in", false, [...outside]);
    return;
  }
  check("each maker is asked with its own key and no other", lost.size === 0 && asked.size === Object.keys(ANSWERS).length, [...asked]);
  check("a limit nobody could read is missing", JSON.stringify(plans["kimi-code"].missing) === '["Weekly"]', plans["kimi-code"]);

  /** What each view says, by the provider. */
  const said = (page, inside, name) => page.ev(`Object.fromEntries([...document.querySelectorAll('${inside} [data-${name}]')].map((row) => [row.getAttribute('data-${name}'), row.innerText.replace(/\\s+/g, ' ')]))`);
  const fits = (page, inside) => page.ev(`[...document.querySelectorAll('${inside} [data-plan], ${inside} [data-plan-line]')].every((row) => row.scrollWidth <= row.clientWidth + 1) && document.documentElement.scrollWidth <= innerWidth`);
  const { project, threads } = sandbox.projects[0];

  for (const size of ["desktop", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    const shot = async (name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}-${size}.jpg`)));
    const all = '[data-setting="What is left"]';
    await page.goto("/?settings=usage&tab=plans");
    await page.until(`document.querySelector('${all} [data-plan="mistral-own"]')`, 15_000);
    await page.settled();
    let rows = await said(page, all, "plan");
    check(`${size}: a balance in its own currency`, rows.kimi?.includes("$49.58") && /¥12\.40/.test(rows["kimi-cn"]), rows);
    check(`${size}: a limit nobody could read is unknown, not full or empty`, /Weekly Unknown/.test(rows["kimi-code"]) && rows["kimi-code"].includes("62%") && !/Weekly \d/.test(rows["kimi-code"]), rows["kimi-code"]);
    check(`${size}: Mistral's month against its limit`, /€41\.20 of €150 this month/.test(rows.mistral), rows.mistral);
    check(`${size}: a limit of the key itself, with its own time`, /€4\.50 of €5\.00 today/.test(rows["mistral-limit"]) && rows["mistral-limit"].includes("The limit for this key."), rows["mistral-limit"]);
    check(`${size}: and NB Code's own count is called that`, /At least \$3\.07 this month/.test(rows["mistral-own"]) && rows["mistral-own"].includes("NB Code's own count"), rows["mistral-own"]);
    check(`${size}: nothing sticks out`, await fits(page, all));
    await shot("maker-limits");
    await page.ev(`document.querySelector('${all} [data-plan=mistral]').scrollIntoView({ block: 'center' })`);
    await shot("maker-limits-more");

    await page.ev("[...document.querySelectorAll('button, [role=tab], [role=radio]')].find((b) => b.innerText.trim() === 'Prices').click()");
    const price = "document.querySelector('[data-price=\"deepseek/deepseek-v4-pro\"]')";
    check(`${size}: DeepSeek's price says that it doubles at busy hours`, await page.until(`${price}?.innerText.includes('Double at busy hours')`), await page.ev(`${price}?.innerText`));
    check(`${size}: and the prices fit`, await page.ev("document.documentElement.scrollWidth <= innerWidth"));
    await shot("prices");

    await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
    await page.until("document.querySelector('[data-usage-horizon]')", 10_000);
    await page.click("[data-usage-horizon]");
    await page.until("document.querySelector('[data-usage-popover] [data-plan-line=\"mistral-own\"]')", 10_000);
    await page.settled();
    rows = await said(page, "[data-usage-popover]", "plan-line");
    check(`${size}: the message box says that a count misses replies`, /At least \$3\.07 spent/.test(rows["mistral-own"]) && /€41\.20 spent/.test(rows.mistral) && !rows.mistral.includes("At least"), rows);
    check(`${size}: and nothing sticks out there`, await fits(page, "[data-usage-popover]"));
    await page.ev("document.querySelector('[data-usage-popover] [data-plan-line=\"mistral-own\"]').scrollIntoView({ block: 'center' })");
    await shot("maker-limits-message-box");
    await page.key("Escape");

    if (!(await page.ev("document.querySelector('[data-open-telemetry]')?.getBoundingClientRect().left >= 0"))) await page.ev("document.querySelector('[aria-label*=\"sidebar\" i], [aria-label*=\"menu\" i]').click()");
    await page.until("document.querySelector('[data-open-telemetry]')?.getBoundingClientRect().left >= 0", 5_000);
    await page.settled();
    await page.click("[data-open-telemetry]");
    await page.until("document.querySelector('[data-telemetry] [data-plan=\"mistral-own\"]')", 10_000);
    await page.settled();
    rows = await said(page, "[data-telemetry]", "plan");
    check(`${size}: the sidebar says so too`, /At least \$3\.07 This month, NB Code's own count/.test(rows["mistral-own"]), rows["mistral-own"]);
    check(`${size}: and names each limit by its time`, /€41\.20 This month, of €150/.test(rows.mistral) && /€4\.50 Today, of €5\.00/.test(rows["mistral-limit"]), rows);
    check(`${size}: a plan is not back with the five hours when nobody knows about the week`, /Used up.* 0%/.test(rows.glm) && !/Back/.test(rows.glm), rows.glm);
    check(`${size}: and an unknown week is named`, /Weekly unknown/.test(rows["kimi-code"]), rows["kimi-code"]);
    check(`${size}: nothing sticks out in the sidebar's list`, await fits(page, "[data-telemetry]"));
    await shot("maker-limits-sidebar");
    await page.ev("document.querySelector('[data-telemetry] [data-plan=\"mistral-own\"]').scrollIntoView({ block: 'center' })");
    await shot("maker-limits-sidebar-more");

    await page.goto("/");
    await page.key(",", "m");
    await page.until("document.querySelector('[data-settings-tab=providers]')");
    await page.ev("document.querySelector('[data-settings-tab=providers]').click()");
    const button = "[...document.querySelectorAll('button')].find((b) => b.innerText.trim() === 'Mistral')";
    await page.until(`!!${button}`, 15_000);
    await page.ev(`${button}.click()`);
    const form = "document.querySelector('[data-provider-editor]')";
    check(`${size}: the form for Mistral has a place for the key of its Admin API`, await page.until(`${form}?.querySelectorAll('input[type=password]').length === 2`), await page.ev(`${form}?.innerText`));
    check(`${size}: no page errors`, page.errors.length === 0, page.errors.join("; "));
    await page.close();
  }

  // No maker answers any more.
  const before = plans;
  silent = true;
  plans = await read();
  const { mistral, "kimi-code": code, "mistral-own": own } = plans;
  check("a silent Mistral keeps its own figure, and doesn't turn into NB Code's count", mistral.spent?.amount === 41.2 && mistral.spent.currency === "EUR" && !mistral.spent.counted_here && mistral.status === "stale" && !!mistral.error, mistral);
  check("a silent plan keeps its limits, marked as old", code.status === "stale" && code.windows.length === 2 && code.observed_at === before["kimi-code"].observed_at && !!code.error, code);
  check("who has only NB Code's count isn't told of a failure", own.spent?.counted_here && own.error === null, own);
  for (const server of [makers, internet]) {
    server.closeAllConnections();
    server.close();
  }
}
