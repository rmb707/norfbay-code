// An error of the page and one of a window are in Health, can be copied and noted as fixed, also on a phone. An agent can only read them.
import { appendFileSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { button, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

const LIST = "document.querySelector('[data-setting=\"Crashes and errors\"]')";
const SECRET = `sk-ant-api03-${"a1B2c3D4".repeat(6)}`;

export default async function ({ sandbox, chrome, check }) {
  const { api, home, base, restart } = sandbox;
  const entries = async () => (await api("GET", "/api/crashes")).entries;
  const find = async (text) => (await entries()).find((entry) => entry.text.includes(text));
  const page = await chrome.page(base);
  const says = (text) => page.until(`${LIST}?.innerText.includes(${JSON.stringify(text)})`, 10_000);
  const open = async (on = page) => {
    await on.goto("/");
    await on.key(",", "m");
    await on.until("document.querySelector('[data-settings-tab=health]')");
    await on.settled();
    await on.click("[data-settings-tab=health]");
    return on.until(LIST, 10_000);
  };

  await open();
  check("at first it says that nothing has failed", (await says("Nothing has failed so far.")) && (await entries()).length === 0, await entries());

  // Its address is that of the app's own program, as for an error in there. What `eval` runs would have none.
  const fail = (text) => page.ev(`setTimeout(() => { const error = new TypeError(${JSON.stringify(text)}); error.stack = "at " + location.origin + "/assets/index.js:3:14"; throw error; }) && 0`);
  await fail(`The list of 12 rows broke with ${SECRET}`);
  await fail(`The list of 7 rows broke with ${SECRET}`);
  check("what the page throws is recorded, the same error once", await poll(async () => (await find("rows broke"))?.count === 2), await entries());
  await page.ev(`void Promise.reject(Object.assign(new Error("Nobody waited for this"), { stack: "at " + location.origin + "/assets/index.js:9:9" }))`);
  check("also what a promise says that nobody waits for", await poll(() => find("Nobody waited for this")), await entries());
  await page.ev(`void Promise.reject(Object.assign(new TypeError("Failed to fetch dynamically imported module: x.js"), { stack: "at " + location.origin + "/assets/index.js:9:9" }))`);

  const at = Date.now();
  const window = (more) => appendFileSync(join(home, "logs/window.jsonl"), `${JSON.stringify({ id: `${at}-main`, at, version: "0.16.1", window: "main", failed: "no_picture", tried: ["new_page"], ...more })}\n`);
  mkdirSync(join(home, "logs"), { recursive: true });
  window({ came_back: null, after_ms: null });
  window({ came_back: true, after_ms: 7400 });
  check("and what the app wrote about its window", (await find("no picture"))?.count === 1, await entries());
  check("an update that took a part of the app away is no error", !(await find("dynamically imported")), await entries());

  await open();
  check("Health shows them", (await says("Page: The list of")) && (await says("2 times")) && (await says("The window came back after 7.4 s")), await page.ev(`${LIST}?.innerText`));
  await restart("SIGTERM");
  check("they are kept, and a key in them isn't", (await entries()).length === 3 && !readFileSync(join(home, "crashes.json"), "utf8").includes("a1B2c3D4"), await entries());

  const { fingerprint } = await find("rows broke");
  const row = `document.querySelector('[data-crash="${fingerprint}"]')`;
  const refused = await page.ev(`fetch("/api/crashes/${fingerprint}/fixed", { method: "POST", headers: { "x-nb-asker": "thread" } }).then((answer) => answer.status)`);
  check("an agent can't say that something is fixed", refused === 403 && !(await find("rows broke")).fixed_in, refused);

  // A phone
  const phone = await chrome.page(base, "phone");
  await open(phone);
  check("everything fits on a phone", await phone.until(`(() => { const row = ${row}; if (!row) return false; const main = row.closest("main"); return main.scrollWidth <= main.clientWidth && [...row.querySelectorAll("button")].every((b) => { const { left, right } = b.getBoundingClientRect(); return left >= 0 && right <= innerWidth; }); })()`, 10_000), await phone.ev(`${row}?.getBoundingClientRect().toJSON()`));
  await phone.ev(`${button("Mark as fixed", row)}.dataset.press = "1"`);
  await phone.click("[data-press]");
  check("“Mark as fixed” notes the version", (await phone.until(`${row}?.innerText.includes("Fixed in ")`)) && (await find("rows broke")).fixed_in === (await api("GET", "/api/crashes")).version, await find("rows broke"));
  check("and is done with then", await phone.until(`${row} && !${button("Mark as fixed", row)}`));
  await phone.close();
}
