// A non-decryptable record from another machine is visible only as an
// account to reconnect. No test interacts with the user's password manager.
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { button, poll } from "../helpers.mjs";

export const options = { projects:1, threads:1, messages:0, opensPages:false };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const file = join(sandbox.home, "sign-ins.json");
  const record = {
    id:"sgn_unavailable", kind:"password", site:"books.example", account:"reader@example.com",
    created_at:"2026-01-01T00:00:00Z", sealed:"test-envelope-only", hands_free:true,
  };
  const original = JSON.stringify({sign_ins:[record]});
  writeFileSync(file, original);
  const saved = await sandbox.api("GET","/api/sign-ins");
  check("no automatic use of a login sealed elsewhere",saved.sign_ins.length===0 && saved.reconnect?.length===1 &&
    saved.reconnect[0].hands_free===false && !JSON.stringify(saved).includes(record.sealed));
  const page=await chrome.page(sandbox.base,"desktop");
  try {
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);
    const box = "document.querySelector('[data-reconnect-logins]')";
    check("the owner sees which login needs reconnection",await page.until(`${box}?.innerText.includes("reader@example.com")`));
    check("unavailable login offers no standing permission",await page.ev(`!${box}.querySelector('[aria-pressed]')`));
    if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS,"reconnect-login.jpg"));
    await page.ev(`${button("Reconnect",box)}.click()`);
    const form="document.querySelector('section[aria-label=\"Sign-ins\"] form')";
    check("reconnecting preselects only the original site and account",await page.until(
      `${form}?.querySelector('input[inputmode=url]')?.value==="books.example" &&
       ${form}.querySelector('input[aria-label="Email or user name"]')?.value==="reader@example.com" &&
       !${form}.querySelector('input[type=password]').value &&
       !${form}.querySelector('input[type=checkbox]').checked`));
    check("opening reconnect changes no saved data",readFileSync(file,"utf8")===original);
    const add = site => sandbox.api("POST","/api/sign-ins",{site,account:"test@example.org",password:"fixture"});
    await add("a.example");
    await add("b.example");
    await page.until("document.querySelector('[data-review-logins]')",10000);
    await page.click("[data-review-logins]");
    const review = "document.querySelector('[role=dialog]')";
    check("only available logins appear for review",await page.until(
      `${review}?.innerText.includes('https://a.example') && ${review}.innerText.includes('https://b.example') && !${review}.innerText.includes('books.example')`));
    await add("later.example");
    await page.click("[data-approve-logins]");
    check("the owner grants only the accounts reviewed before a later import",await poll(async ()=>{
      const state=await sandbox.api("GET","/api/sign-ins");
      return state.sign_ins.length===3 && state.sign_ins.every(one=>one.hands_free===["a.example","b.example"].includes(one.site))
        && state.reconnect.length===1 && !state.reconnect[0].hands_free;
    }));
    // The reconnect form stayed open while the review was in progress.
    await page.until("!document.querySelector('[data-approve-logins]')");
    await page.click('section[aria-label="Sign-ins"] form [aria-label="Password"]');
    await page.type("disposable test password");
    await page.key("Enter");
    check("saving replaces the unavailable login without its old permission", await poll(async () => {
      const next = await sandbox.api("GET", "/api/sign-ins");
      const matching = next.sign_ins.filter(one => one.site === record.site && one.account === record.account);
      return !next.reconnect.length && matching.length === 1 && matching[0].id !== record.id && !matching[0].hands_free;
    }));
    check("no page errors",!page.errors.length,page.errors);
  } finally { await page.close(); }
}
