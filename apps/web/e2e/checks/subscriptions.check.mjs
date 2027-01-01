// What is left of every provider shows the same in the message box, the sidebar, the usage page and the model picker:
// each account of a server of your own, also the used up and switched off ones, a balance, rented hours and your own
// computers. When that server's script fails, the figures from before stay and are marked as old.
import { chmodSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 0 };

const inDays = (days) => new Date(Date.now() + days * 86_400_000).toISOString();
const limit = (id, left, days, model = null) => ({ id, model, usedPercent: 100 - left, leftPercent: left, resetsAt: inDays(days) });
const week = (left, days, model = null) => ({ ...limit("seven_day", left, days, model), durationMinutes: 10080 });
const fiveHours = (days) => ({ ...limit("five_hour", 0, days), durationMinutes: 300 });
const account = (hub, email, left, windows, more = {}) => ({ provider: hub.split("-")[0], hub, email, enabled: true, leftPercent: left, windows, ...more });
const REPORT = {
  pools: {},
  accounts: [
    account("team-hub", "empty@example.com", 0, [week(0, 1), week(54, 1, "Fable")]),
    account("team-hub", "a.rather.long.name.for.one.account@example.com", 22, [week(22, 4), week(43, 4, "Fable")]),
    account("team-hub", "low@example.com", 4, [week(4, 5), week(54, 5, "Fable")]),
    account("waiting-hub", "first@example.com", 70, [fiveHours(0.1), week(70, 5)]),
    account("waiting-hub", "second@example.com", 50, [fiveHours(0.15), week(50, 6)]),
    account("codex-team", "off@example.com", null, [limit("primary", 0, 3)], { enabled: false, disabled_reason: "weekly limit", resetsAt: inDays(3) }),
    account("codex-team", "codex@example.com", 61, [limit("primary", 61, 2)]),
  ],
  directProviders: {
    antigravity: { windows: [limit("gemini-weekly", 80, 5), limit("3p-weekly", 35, 6), limit("gemini-5h", 90, 0.1), limit("3p-5h", 70, 0.15)] },
    grok: { windows: [limit("grok", 88, 5)] },
    "grok-work": { windows: [limit("grok-weekly", 31, 5)] },
    "extra-hub": { windows: [limit("extra-hub", 77, 5)] },
  },
  cursor: { status: "available" },
  "compute-hours": { remainingHours: 1531, includedHours: 2917, activeHosts: 58, periodEnd: inDays(9) },
};
const ORDER = ["a.rather.long.name.for.one.account@example.com", "low@example.com", "empty@example.com"];
const EVERYONE = ["antigravity", "compute-hours", "team-hub", "waiting-hub", "codex-team", "cursor", "fleet-local", "grok", "grok-work", "grok-home", "extra-hub", "near"];

export default async function ({ sandbox, chrome, check }) {
  const { api, home, base } = sandbox;
  const { project } = sandbox.projects[0];

  // A balance to ask for, and a computer of one's own that answers.
  const service = createServer((request, response) => {
    const body = request.url === "/v1/credits" ? { total_credits: 40, total_usage: 34.87 } : request.url === "/v1/models" ? { data: [{ id: "tiny" }] } : null;
    response.writeHead(body ? 200 : 404, { "content-type": "application/json" }).end(JSON.stringify(body ?? {}));
  });
  await new Promise((listening) => service.listen(sandbox.port + 10, "127.0.0.1", listening));
  const serviceUrl = `http://127.0.0.1:${sandbox.port + 10}/v1`;

  const bin = join(home, ".local/bin");
  const reportFile = join(home, "fake-usage.json");
  const broken = join(home, "fake-usage-fails");
  const asked = join(home, "fake-usage-asked");
  const report = (value) => writeFileSync(reportFile, JSON.stringify(value));
  mkdirSync(bin, { recursive: true });
  report(REPORT);
  writeFileSync(join(bin, "fake-usage-cli"), `#!/bin/sh\necho "$@" >> '${asked}'\ntest -f '${broken}' && exit 1\ncat '${reportFile}'\n`);
  chmodSync(join(bin, "fake-usage-cli"), 0o755);
  const settings = (more) => writeFileSync(join(home, "settings.json"), JSON.stringify({ ...JSON.parse(readFileSync(join(home, "settings.json"), "utf8")), ...more }));

  // A clean runner may have no subscription CLIs installed. Give it a known plan.
  await api("POST", "/api/settings/providers", { id: "team-hub", display_name: "Team Hub", driver: "claude_cli", enabled: true, default_model: "claude-opus-5-6", allowed_models: ["claude-opus-5-6"] });
  await api("POST", "/api/settings/providers", { id: "waiting-hub", display_name: "Waiting Hub", driver: "claude_cli", enabled: true, default_model: "claude-opus-5-6", allowed_models: ["claude-opus-5-6"] });
  // Most people have no such program.
  for (const usage_command of [undefined, "  "]) {
    settings({ usage_command });
    const { plans, error } = await api("GET", "/api/usage/plans?refresh=1");
    const { providers } = await api("GET", "/api/settings");
    const named = Object.fromEntries(providers.map((p) => [p.id, p.display_name]));
    check(`${usage_command === undefined ? "no" : "a blank"} usage command: every plan is a provider here, and nothing failed`, plans.some(plan => plan.id === "team-hub") && error === null && plans.every((plan) => plan.error === null && plan.name === named[plan.id]), { error, plans: plans.map((plan) => [plan.id, plan.name, plan.error]) });
  }
  check("and no program ran", !existsSync(asked));
  {
    const page = await chrome.page(base, "desktop");
    await page.goto("/?settings=usage&tab=plans");
    check("Plans and limits is then without an error", (await page.until("document.querySelectorAll('[data-setting=\"What is left\"] [data-plan]').length > 0", 10_000)) && !(await page.ev("!!document.querySelector('[data-setting=\"What is left\"] [role=alert]')")));
    await page.close();
  }
  settings({ usage_command: "~/.local/bin/fake-usage-cli --json", usage_labels: { "compute-hours": "Cloud machines", "extra-hub": "Spare accounts" } });

  // A new NB Code only has it where its program is installed.
  await api("POST", "/api/settings/providers", { id: "antigravity", display_name: "Antigravity", driver: "antigravity_acp", enabled: true, default_model: "gemini-4-neon", allowed_models: [] });
  // Two more accounts of one maker, each with a sign-in of its own. Only one of them says what it has left.
  for (const [id, name] of [["grok", "Grok"], ["grok-work", "Grok (Work)"], ["grok-home", "Grok (Home)"]])
    await api("POST", "/api/settings/providers", { id, display_name: name, driver: "grok_acp", enabled: true, default_model: "auto", allowed_models: [] });
  await api("POST", "/api/settings/providers", { id: "near", display_name: "NEAR", driver: "open_ai_compat", enabled: true, provider_tier: "open_router", base_url: serviceUrl, api_key: "sk-made-up", default_model: "tiny", allowed_models: ["tiny"] });
  await api("POST", "/api/settings/local-nodes", { id: "tower", name: "Test Tower", base_url: serviceUrl, model: "tiny", context_window: 131072, slots: 2, kv_quant: "q8_0", default_effort: "high", enabled: true, priority: 1 });
  // Only the file says where an account is signed in.
  const { custom_providers } = JSON.parse(readFileSync(join(home, "settings.json"), "utf8"));
  settings({ custom_providers: custom_providers.map((p) => (/^grok-/.test(p.id) ? { ...p, home_path: join(home, p.id) } : p)) });
  await sandbox.restart("SIGTERM");
  const made = await api("POST", `/api/projects/${project.id}/threads`, { title: "On the hub", provider_id: "team-hub", model: "claude-opus-5-6" });
  const thread = made.thread ?? made;
  const at = `/?project=${project.id}&thread=${thread.id}`;
  const held = await api("POST", `/api/projects/${project.id}/threads`, { title: "On the one that waits", provider_id: "waiting-hub", model: "claude-opus-5-6" });

  const pick = (page, what) => page.until(`(()=>{const it=${what};it?.click();return !!it})()`, 10_000);
  /** Each subscription in a window: whose it is, and everything it says. */
  const listed = (page, inside) => page.ev(`[...document.querySelectorAll('${inside} [data-subscription]')].map((row) => [row.dataset.subscription, row.innerText.replace(/\\s+/g, ' ')])`);
  /** Each provider in a window, by its id. */
  const rows = (page, inside) => page.ev(`Object.fromEntries([...document.querySelectorAll('${inside} [data-plan]')].map((row) => [row.dataset.plan, { status: row.dataset.planStatus, text: row.innerText.replace(/\\s+/g, ' '), windows: [...row.querySelectorAll('[data-window]')].map((w) => w.dataset.window) }]))`);
  const fits = (page, inside) => page.ev(`(()=>{const w=document.querySelector('${inside}');return !!w&&w.scrollWidth<=w.clientWidth+1&&[...w.querySelectorAll('[data-subscription],[data-plan],[data-plan-line]')].every((r)=>r.scrollWidth<=r.clientWidth+1)&&document.documentElement.scrollWidth<=innerWidth})()`);
  const plansTab = "[...document.querySelectorAll('[role=radio]')].find((tab) => tab.innerText.trim() === 'Plans and limits')?.getAttribute('aria-checked') === 'true'";

  for (const size of ["desktop", "phone"]) {
    const page = await chrome.page(base, size);
    const shot = (name) => process.env.E2E_SHOTS && page.shot(`${process.env.E2E_SHOTS}/subscriptions-${name}-${size}.jpg`);

    await page.goto(at);
    check(`${size}: the message box shows what all subscriptions have left together`, await page.until("document.querySelector('[data-usage-horizon]')?.innerText.includes('9%')", 10_000));
    await page.settled();
    check(`${size}: and its button is in reach`, await page.ev("(()=>{const r=document.querySelector('[data-usage-horizon]').getBoundingClientRect();return r.width>20&&r.left>=0&&r.right<=innerWidth})()"));
    await page.click("[data-usage-horizon]");
    check(`${size}: behind it are all the other providers`, await page.until("document.querySelectorAll('[data-usage-popover] [data-plan-line]').length >= 8", 10_000));
    await page.settled();
    let subscriptions = await listed(page, "[data-usage-popover]");
    check(`${size}: and every subscription of the hub, the one with the most first`, JSON.stringify(subscriptions.map(([name]) => name)) === JSON.stringify(ORDER), subscriptions);
    check(`${size}: with the limit of single models and when a used one is back`, subscriptions[0]?.[1].includes("22%") && subscriptions[0]?.[1].includes("Fable 43%") && subscriptions[2]?.[1].includes("Used up, back"), subscriptions);
    check(`${size}: above them what they have together`, /9% left in total · 3 subscriptions/.test(await page.ev("document.querySelector('[data-usage-popover]').innerText.replace(/\\s+/g, ' ')")));
    const lines = await page.ev("Object.fromEntries([...document.querySelectorAll('[data-usage-popover] [data-plan-line]')].map((l) => [l.dataset.planLine, l.innerText.replace(/\\s+/g, ' ')]))");
    check(`${size}: cloud hours, the balance, Cursor and the computers are not left out`, /1,531 h/.test(lines["compute-hours"]) && /NEAR.*\$5\.13/.test(lines.near) && /Low/.test(lines.near) && /Not reported/.test(lines.cursor) && /1\/1 online/.test(lines["fleet-local"]), lines);
    check(`${size}: nothing sticks out`, await fits(page, "[data-usage-popover]"));
    check(`${size}: and all of it is on the screen`, await page.ev("(()=>{const r=document.querySelector('[data-usage-popover]').getBoundingClientRect();return r.top>=44&&r.bottom<=innerHeight})()"));
    await shot("popover");

    await page.click("[data-usage-popover] [data-open-plans]");
    check(`${size}: from there it opens Plans and limits`, (await page.until(plansTab, 10_000)) && (await page.until("document.querySelector('[data-plan=\"compute-hours\"]')", 10_000)));
    await page.settled();
    let plans = await rows(page, "body");
    check(`${size}: the page has a row for every one`, EVERYONE.every((id) => plans[id]), Object.keys(plans));
    check(`${size}: Antigravity's four limits each on their own`, JSON.stringify(plans.antigravity?.windows) === JSON.stringify(["gemini-weekly", "3p-weekly", "gemini-5h", "3p-5h"]) && ["Weekly (Gemini)", "Weekly (Claude/GPT)", "5-hour (Gemini)", "5-hour (Claude/GPT)"].every((label) => plans.antigravity.text.includes(label)), plans.antigravity);
    subscriptions = await listed(page, '[data-plan="team-hub"]');
    check(`${size}: the hub's accounts`, JSON.stringify(subscriptions.map(([name]) => name)) === JSON.stringify(ORDER) && subscriptions[1][1].includes("4% left") && subscriptions[1][1].includes("54% left"), subscriptions);
    subscriptions = await listed(page, '[data-plan="codex-team"]');
    check(`${size}: also the switched off one, with why and when it is back`, subscriptions.length === 2 && subscriptions[0][1].includes("61% left") && subscriptions[1][0] === "off@example.com" && /Switched off in the hub: weekly limit\. Back /.test(subscriptions[1][1]), subscriptions);
    check(`${size}: cloud hours`, plans["compute-hours"]?.text.includes("1,531 / 2,917 h left · 58 active"), plans["compute-hours"]);
    check(`${size}: the balance under its own name, as low`, /^NEAR .*Low .*\$5\.13 left/.test(plans.near?.text), plans.near);
    check(`${size}: Cursor says that it reports nothing`, plans.cursor?.status === "not_reported" && plans.cursor.text.includes("Doesn't report quota"), plans.cursor);
    check(`${size}: Grok by its name`, /^Grok Active/.test(plans.grok?.text), plans.grok);
    check(`${size}: every account of Grok has figures of its own, or none`, plans.grok?.text.includes("88%") && plans["grok-work"]?.text.includes("31%") && plans["grok-home"]?.status === "not_reported" && !plans["grok-home"].text.includes("%"), [plans["grok-work"], plans["grok-home"]]);
    check(`${size}: a hub's total is over its subscriptions`, /9% left in total, over 3 subscriptions/.test(plans["team-hub"]?.text), plans["team-hub"]);
    check(`${size}: nothing right now when all of them wait`, /0% left right now, over 2 subscriptions The first one is back /.test(plans["waiting-hub"]?.text) && !/60% left/.test(plans["waiting-hub"].text), plans["waiting-hub"]);
    check(`${size}: and one with a single subscription in use has none`, !/in total/.test(plans["codex-team"]?.text), plans["codex-team"]);
    check(`${size}: one that is no provider here by its label, or else by its id`, /^Spare accounts Active/.test(plans["extra-hub"]?.text) && /^Codex Team Active/.test(plans["codex-team"]?.text), [plans["extra-hub"], plans["codex-team"]]);
    check(`${size}: the computers`, plans["fleet-local"]?.text.includes("1 of 1 online") && plans["fleet-local"].text.includes("Test Tower"), plans["fleet-local"]);
    check(`${size}: and says how old it is`, /As of \d/.test(await page.ev("document.querySelector('[data-as-of]')?.innerText ?? ''")) && plans["compute-hours"].text.includes("Updated "));
    check(`${size}: nothing sticks out there`, await fits(page, '[data-setting="What is left"]'));
    await shot("page");

    await page.goto(`/?project=${project.id}&thread=${(held.thread ?? held).id}`);
    check(`${size}: a hub whose accounts all wait for their 5 hours has nothing left right now`, await page.until("/Waiting Hub, 0% left right now over 2 subscriptions/.test(document.querySelector('[data-usage-horizon]')?.getAttribute('aria-label') ?? '')", 10_000), await page.ev("document.querySelector('[data-usage-horizon]')?.getAttribute('aria-label')"));
    await page.click("[data-usage-horizon]");
    await page.until("document.querySelector('[data-usage-popover] [data-subscription]')", 10_000);
    await page.settled();
    const waits = await page.ev("document.querySelector('[data-usage-popover]').innerText.replace(/\\s+/g, ' ')");
    check(`${size}: and says when the first is back, not when a week resets`, /0% left right now · 2 subscriptions Used up The first one is back .+ Apart from the short limits, 60% is left in total\./.test(waits) && !waits.includes("The next one resets"), waits);
    check(`${size}: and so does each account`, (await listed(page, "[data-usage-popover]")).every(([, text]) => /5-hour used up, back /.test(text)), await listed(page, "[data-usage-popover]"));
    check(`${size}: and nothing sticks out of it`, await fits(page, "[data-usage-popover]"));
    await shot("waiting");

    await page.goto("/?settings=usage&tab=plans");
    check(`${size}: a link leads to Plans and limits`, await page.until(plansTab, 10_000));
    check(`${size}: no page errors`, page.errors.length === 0, page.errors.join("; "));
    await page.close();
  }

  const page = await chrome.page(base, "desktop");
  const shot = (name) => process.env.E2E_SHOTS && page.shot(`${process.env.E2E_SHOTS}/subscriptions-${name}.jpg`);
  // The sandbox isn't signed in to Antigravity, so the page is told its models.
  const model = (id, name) => ({ id, name, reasoning_efforts: [] });
  await page.serve(`${base}/api/providers/antigravity`, () => Response.json({ live: true, models: [model("gemini-4-neon", "Gemini Neon"), model("claude-opus-4-6", "Claude Opus 4.6")] }));
  await page.goto(at);
  await page.until("document.querySelector('[data-usage-horizon]')?.innerText.includes('9%')", 10_000);
  await page.click("[data-model-picker-trigger]");
  const quota = (model) => page.ev(`document.querySelector('[data-model-quota="${model}"]')?.innerText`);
  await pick(page, "document.querySelector('[data-model-provider=\"antigravity\"]')");
  await page.until("document.querySelector('[data-model-quota=\"claude-opus-4-6\"]')", 10_000);
  check("picker: a Claude model on Antigravity has the Claude and GPT week, a Gemini model Google's", (await quota("claude-opus-4-6")) === "35%" && (await quota("gemini-4-neon")) === "80%", [await quota("claude-opus-4-6"), await quota("gemini-4-neon")]);
  check("picker: and when it resets", /Resets /.test(await page.ev("document.querySelector('[data-model-row=\"claude-opus-4-6\"]').innerText")));
  await shot("picker");
  await pick(page, "document.querySelector('[data-model-provider=\"team-hub\"]')");
  await page.until("document.querySelector('[data-model-quota=\"claude-opus-5-6\"]')", 10_000);
  check("picker: how many accounts of a hub have something left", (await quota("claude-opus-5-6")) === "2/3 active · 9%", await quota("claude-opus-5-6"));
  await pick(page, "document.querySelector('[data-model-provider=\"near\"]')");
  await page.until("document.querySelector('[data-model-quota=\"tiny\"]')", 10_000);
  check("picker: what is left of a balance", (await quota("tiny")) === "$5.13", await quota("tiny"));
  await page.key("Escape");

  await page.click("[data-open-telemetry]");
  await page.until("document.querySelector('[data-telemetry] [data-plan=\"compute-hours\"]')", 10_000);
  await page.settled();
  let plans = await rows(page, "[data-telemetry]");
  check("sidebar: every provider", EVERYONE.every((id) => plans[id]), Object.keys(plans));
  check("sidebar: collapsed by default so every provider fits compactly", (await listed(page, "[data-telemetry]")).length === 0);
  check("sidebar: a hub says the total of its subscriptions", /9%/.test(plans["team-hub"]?.text) && /Total of 3 subscriptions · Next reset /.test(plans["team-hub"].text), plans["team-hub"]);
  await shot("status-collapsed");
  await page.click('[data-telemetry] [data-plan-toggle="antigravity"]');
  await page.click('[data-telemetry] [data-plan-toggle="team-hub"]');
  await page.click('[data-telemetry] [data-plan-toggle="codex-team"]');
  await page.click('[data-telemetry] [data-plan-toggle="waiting-hub"]');
  await page.settled();
  plans = await rows(page, "[data-telemetry]");
  check("sidebar: expanding shows all of Antigravity's limits and the accounts of every hub", plans.antigravity?.windows.length === 4 && (await listed(page, "[data-telemetry]")).length === 7, plans.antigravity);
  check("sidebar: an account out of its 5 hours says when it is back", (await listed(page, '[data-telemetry] [data-plan="waiting-hub"]')).every(([, text]) => /Waits for a short limit, back /.test(text)), await listed(page, '[data-telemetry] [data-plan="waiting-hub"]'));
  check("sidebar: nothing shows through", /^rgb\(/.test(await page.ev("getComputedStyle(document.querySelector('[data-telemetry]')).backgroundColor")));
  check("sidebar: nothing sticks out", await fits(page, "[data-telemetry]"));
  await shot("status");

  // Cursor starts to report.
  report({ ...REPORT, cursor: { windows: [limit("cursor-plan", 93, 20), limit("cursor-auto", 71, 20)] } });
  const refresh = () => page.click("[data-telemetry] [data-refresh-plans]");
  const calls = () => readFileSync(asked, "utf8").trim().split("\n");
  const before = calls();
  await refresh();
  check("Refresh asks again, and Cursor shows what it now reports", await page.until("document.querySelector('[data-telemetry] [data-plan=\"cursor\"][data-plan-status=\"ok\"]')", 10_000));
  await page.click('[data-telemetry] [data-plan-toggle="cursor"]');
  check("expanding Cursor shows its limits", await page.until("document.querySelector('[data-telemetry] [data-plan=\"cursor\"] [data-window=\"cursor-auto\"]')", 10_000));
  plans = await rows(page, "[data-telemetry]");
  // The page asks by itself as well, before and after.
  check("and only then the program is told to ask again itself", before.length > 0 && before.every((call) => call === "--json") && calls().includes("--json --refresh"), [before, calls()]);
  check("under the names of its limits", /Plan.*93%.*Auto.*71%/.test(plans.cursor?.text), plans.cursor);

  // The script stops working.
  writeFileSync(broken, "");
  await refresh();
  check("a script that fails is said", await page.until("/could not be asked: the usage program failed/.test(document.querySelector('[data-telemetry] [role=alert]')?.innerText ?? '')", 10_000), await page.ev("document.querySelector('[data-telemetry] [role=alert]')?.innerText"));
  plans = await rows(page, "[data-telemetry]");
  check("and the figures from before stay, marked as old", plans["team-hub"]?.status === "stale" && plans["team-hub"].text.includes("Stale") && plans["team-hub"].text.includes("9%") && plans["compute-hours"]?.text.includes("1,531"), plans["team-hub"]);
  await shot("stale");
  await page.click("[data-telemetry] [data-open-plans]");
  check("sidebar: Plans and limits opens on it, and says so there too", (await page.until(plansTab, 10_000)) && (await page.until("/could not be asked/.test(document.querySelector('[data-setting=\"What is left\"] [role=alert]')?.innerText ?? '') && !!document.querySelector('[data-plan=\"team-hub\"]')", 10_000)));

  const refused = await fetch(`${base}/api/usage/plans`);
  check("nobody reads the plans without the key", refused.status === 401 || refused.status === 403, refused.status);
  const answer = await api("GET", "/api/usage/plans");
  check("the plans say how many have something left", answer.plans.find((plan) => plan.id === "team-hub")?.with_some_left === 2, answer.plans.map((plan) => [plan.id, plan.with_some_left]));
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
  rmSync(broken);
  service.close();
}
