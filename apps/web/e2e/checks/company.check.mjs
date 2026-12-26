// A company's sign-in and its activity log, against a stand-in for the company's services: from the first set-up to
// someone who may not work there any more while an agent is still busy.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { button, poll } from "../helpers.mjs";
import { CLIENT, LOG_TOKEN, startIdentity } from "../stand-in-identity.mjs";

const env = { NB_COMPANY_CHECK_MS: "400" };
export const options = { projects: 1, threads: 2, messages: 0, env };

export default async function ({ sandbox, chrome, check }) {
  const identity = await startIdentity(sandbox.port + 10);
  try {
    await body();
  } finally {
    await identity.close();
  }

  async function body() {
    const { api, base, home } = sandbox;
    const { project, threads } = sandbox.projects[0];
    const page = await chrome.page(base);
    const shot = (it, name) => process.env.E2E_SHOTS && it.shot(join(process.env.E2E_SHOTS, `${name}.jpg`));
    const about = () => api("GET", "/api/company");
    const status = async (method, path, body, headers = {}) =>
      (await fetch(base + path, { method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, ...headers }, body: body && JSON.stringify(body) })).status;
    const LOCKED = "document.querySelector('[data-company-sign-in]')";
    const APP = "document.querySelector('textarea')";
    /** The page of the service opens in a tab in front of this one, and Chrome draws nothing behind it. */
    const front = (it) => it.send("Page.bringToFront");
    const at = `/?project=${project.id}&thread=${threads[0].id}`;
    const settings = async (it) => {
      await front(it);
      await it.goto(at);
      await it.key(",", process.platform === "darwin" ? "m" : "c");
      await it.until("document.querySelector('[data-settings-tab=company]')", 10_000);
      await it.ev("document.querySelector('[data-settings-tab=company]').click()");
      return it.until("document.querySelector('[data-setting=\"Company sign-in\"]')", 10_000);
    };
    const fill = async (name, text) => {
      await page.ev(`document.querySelector('[data-company-form] [name=${name}]').scrollIntoView({ block: "center" })`);
      await page.click(`[data-company-form] [name=${name}]`);
      await page.ev(`document.querySelector('[data-company-form] [name=${name}]').select()`);
      await page.type(text);
    };
    const submit = async () => {
      await page.ev("document.querySelector('[data-company-form] [type=submit]').scrollIntoView({ block: 'center' })");
      await page.click("[data-company-form] [type=submit]");
      await front(page);
    };
    const signIn = async () => {
      await page.click("[data-company-sign-in] button");
      await front(page);
    };

    check("without a company nothing asks and nothing is recorded", (await about()).closed === null && !existsSync(join(home, "activity.db")));
    check("the settings have a page for it", await settings(page));
    await page.click("[data-company-set-up]");
    await fill("name", "Acme");
    await fill("issuer", identity.url);
    await fill("client", CLIENT);
    await fill("domains", "other.com");
    await shot(page, "company-form");
    await submit();
    check("someone from elsewhere is refused with the reason", await page.until("document.querySelector('[data-company-form] [role=alert]')?.innerText.includes(\"doesn't belong to other.com\")", 15_000), await page.ev("document.querySelector('[data-company-form]').innerText.slice(-300)"));
    check("and settings that nobody could sign in with are not kept", (await about()).sign_in === null && (await about()).closed === null);
    await fill("domains", "acme.internal");
    await fill("groups", "Engineering");
    await submit();
    check("someone of the company gets in, which turns it on", await page.until("document.querySelector('[data-setting=\"Sam Rivera\"]')", 15_000));
    check("their sign-in is not in the settings file", !readFileSync(join(home, "company.json"), "utf8").includes("again"));

    // The record
    await api("PUT", "/api/company/activity-settings", { on: true, keep_days: 30, send_to: `${identity.url}/log`, send_token: LOG_TOKEN });
    check("the token of the log system is not in the settings file", !readFileSync(join(home, "company.json"), "utf8").includes(LOG_TOKEN));
    await api("POST", `/api/threads/${threads[1].id}/send`, { content: "My private question" });
    const found = async (q, kind = "") => (await api("GET", `/api/company/activity?${new URLSearchParams({ q, kind })}`)).rows;
    check("a message and the agent's turn are recorded with the person", await poll(async () => (await found("Agent finished", "turn")).some((row) => row.who === "sam@acme.internal" && row.agent) && (await found("Sent a message", "message")).length > 0, 20_000), await found(""));
    check("what was written is not", !["activity.db", "activity.db-wal"].some((name) => existsSync(join(home, name)) && readFileSync(join(home, name)).includes("private question")));
    check("entries reach the company's log system", await poll(() => identity.entries.some((entry) => entry.what === "Agent finished" && entry.seal), 15_000));
    identity.logRefuses = true;
    await api("PATCH", `/api/threads/${threads[1].id}`, { title: "Renamed" });
    check("while that is down, the settings say so", await poll(async () => !!(await about()).activity.sending?.problem, 15_000));
    identity.logRefuses = false;
    check("and what happened meanwhile comes later, once", (await poll(() => identity.entries.some((entry) => entry.detail.startsWith("PATCH")), 30_000)) && new Set(identity.entries.map((entry) => entry.id)).size === identity.entries.length);
    check("nothing was changed in it", (await api("GET", "/api/company/activity/check")).wrong === null);
    const csv = await (await fetch(`${base}/api/company/activity/export?format=csv`, { headers: { "x-nb-key": sandbox.key } })).text();
    check("it can be saved as a table", csv.startsWith("id,at,who") && csv.includes('"Signed in"'));
    await settings(page);
    check("the page shows it", await page.until("document.querySelectorAll('[data-activity]').length > 3", 10_000));
    await page.ev("document.querySelector('[data-setting=\"What happened\"]').scrollIntoView()");
    // The rows above it change their height while entries are being sent, so a click can miss.
    const checked = "document.querySelector('[data-activity-checked]')";
    for (let i = 0; i < 4; i++) {
      await page.click("[data-activity-check]");
      if (await page.until(checked, 2_500)) break;
    }
    check("and that it is whole", await page.ev(`${checked}?.dataset.activityChecked === "right"`), await page.ev(`${checked}?.innerText ?? "nothing was shown"`));
    await shot(page, "company-log");

    // What must not work
    const agent = { "x-nb-asker": threads[0].id };
    check("an agent can't turn it off", (await status("DELETE", "/api/company/sign-in", undefined, agent)) === 403 && (await status("PUT", "/api/company/activity-settings", { on: false, keep_days: 30 }, agent)) === 403 && !!(await about()).sign_in);
    check("a return that nobody waits for is refused", (await status("GET", "/api/company/callback?code=x&state=made-up")) === 400);

    // Anything on this computer can send these, also a container. It doesn't get to write who it is into the record.
    const pretend = async (headers) => (await fetch(`${base}/api/threads/${threads[0].id}/send`, { method: "POST", headers: { "content-type": "application/json", ...headers }, body: "{}" })).status;
    const names = [{}, { "x-forwarded-for": "100.64.0.9", "tailscale-user-login": "owner@example.com" }, { "x-nb-pair-token": "x" }, { origin: "https://code.norfbay.ai", "x-nb-pair-token": "x" }, { "x-nb-link": "x phone" }];
    const refusals = [];
    for (const headers of [...names, ...names]) refusals.push(await pretend(headers));
    const knocks = await found("", "refused");
    check("strangers are refused, and are one entry without a name", refusals.every((answer) => answer === 401 || answer === 403) && knocks.length === 1 && knocks[0].who === "unknown" && !knocks[0].from, { refusals, knocks });
    for (let round = 0; round < 3; round++) await fetch(`${base}/api/key/ask`, { method: "POST", headers: { "content-type": "application/json" }, body: "{}" });
    check("a browser that waits for its key fills no record", (await found("key/ask")).length === 0);

    // Someone may not work there any more, while an agent does.
    await front(page);
    await page.goto(at);
    await api("POST", `/api/threads/${threads[0].id}/send`, { content: "[[slow]] [[long]] Go on" });
    const working = await poll(async () => (await found("Agent started", "turn")).length === 2, 10_000);
    identity.asked = 0;
    const reached = await poll(() => identity.asked > 0, 10_000);
    identity.closed = true;
    check("access that was taken away closes the window", working && reached && (await page.until(LOCKED, 20_000)));
    await shot(page, "company-locked");
    check("and the API", (await status("GET", "/api/workspace/tree")) === 403 && (await status("POST", `/api/threads/${threads[0].id}/send`, { content: "x" })) === 403 && (await status("GET", "/api/company/activity")) === 403);
    check("and nobody can turn it off then", (await status("DELETE", "/api/company/sign-in")) === 403 && (await status("POST", "/api/company/sign-in", { settings: { name: "", sign_in: { issuer: identity.url, client_id: CLIENT } } })) === 403);
    const { address } = await api("POST", "/api/devices/link");
    const fresh = await chrome.page(base, "desktop", { key: null });
    await fresh.send("Page.navigate", { url: base });
    check("a new browser still needs a key first", (await fresh.until("document.querySelector('[data-get-in]')", 15_000)) && !(await fresh.ev(LOCKED)));
    // The open page notices the code and loads itself again. Loading it from here as well could use the code up for nothing.
    await fresh.send("Page.navigate", { url: base + new URL(address).hash });
    check("and can get one, which leads to the sign-in", await fresh.until(LOCKED, 15_000), await fresh.ev("document.body.innerText.slice(0, 300)"));
    await fresh.close();
    await front(page);
    await signIn();
    check("signing in again is refused too", await page.until(`${LOCKED}?.innerText.includes("This account was closed")`, 15_000));
    identity.closed = false;
    await signIn();
    check("until the company allows it, and then the app is back", await page.until(`!${LOCKED} && ${APP}`, 20_000));
    check("the agent had stopped", await poll(async () => (await api("GET", "/api/health")).active_thread_ids?.length === 0, 10_000));
    // The first refusal was before there was a log.
    check("the record has all of it", (await found("Access was taken back")).length === 1 && (await found("Sign-in refused")).length === 1 && (await found("Agent stopped")).some((row, at, all) => all.length === 1 && row.detail.includes("Nobody is signed in")), (await found("")).slice(0, 12).map((row) => `${row.what} ${row.detail}`));

    await sandbox.restart("SIGTERM");
    check("a restart keeps the person signed in", (await about()).person?.email === "sam@acme.internal" && (await status("GET", "/api/workspace/tree")) === 200);

    const phone = await chrome.page(base, "phone", { theme: "light" });
    await settings(phone);
    await phone.until("document.querySelectorAll('[data-activity]').length > 3", 10_000);
    check("the page fits on a phone", await phone.ev("document.documentElement.scrollWidth <= innerWidth"));
    await shot(phone, "company-phone");

    // The IT team's file
    env.NB_COMPANY_FILE = join(sandbox.root, "company.json");
    writeFileSync(env.NB_COMPANY_FILE, JSON.stringify({ name: "Acme", sign_in: { issuer: identity.url, client_id: CLIENT, domain: ["acme.internal"] } }));
    await sandbox.restart("SIGTERM");
    check("a file with a mistake closes NB Code instead of opening it", (await about()).problem?.includes("domain") && (await status("GET", "/api/workspace/tree")) === 403, (await about()).problem);
    writeFileSync(env.NB_COMPANY_FILE, JSON.stringify({ name: "Acme", sign_in: { issuer: identity.url, client_id: CLIENT, domains: ["acme.internal"] } }));
    check("once it is right, it asks for a new sign-in", await poll(async () => { const now = await about(); return !now.problem && now.managed && now.closed; }, 15_000));
    await front(page);
    await page.goto("/").catch(() => {});
    await page.until(LOCKED, 15_000);
    await signIn();
    check("which opens it", await poll(async () => !(await about()).closed, 15_000));
    check("nobody can change here what the file says", (await status("DELETE", "/api/company/sign-in")) === 409 && (await status("PUT", "/api/company/activity-settings", { on: false, keep_days: 1 })) === 409 && (await about()).activity.on);

    // Turning it off
    delete env.NB_COMPANY_FILE;
    await sandbox.restart("SIGTERM");
    await front(page);
    await page.goto("/").catch(() => {});
    if (await page.until(LOCKED, 8_000)) await signIn();
    await poll(async () => !(await about()).closed, 15_000);
    await settings(page);
    await page.until(button("Turn off"), 10_000);
    await page.ev(`${button("Turn off")}.click()`);
    await page.ev(`${button("Turn off")}.click()`);
    check("the person who set it up can turn it off", await poll(async () => (await about()).sign_in === null, 10_000));
    check("and that is recorded", (await found("Turned off company sign-in")).length === 1 && (await api("GET", "/api/company/activity/check")).wrong === null);
    check("no errors in the pages", ![...page.errors, ...phone.errors].some((error) => !/403|Failed to load/.test(String(error))), [...page.errors, ...phone.errors].slice(0, 5));
  }
}
