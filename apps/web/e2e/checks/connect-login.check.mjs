// Only the owner's selection goes into NB Code. All credentials and the keychain here belong to this sandbox.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { button } from "../helpers.mjs";
import { keyFor } from "../sandbox.mjs";

export const options = { projects: 1, threads: 1, messages: 0, opensPages: false };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads: [thread] } = sandbox.projects[0];
  const site = "shop.example";
  const account = "alex@example.com";
  const secret = "demo login only";
  const list = () => sandbox.api("GET", "/api/sign-ins");
  const page = await chrome.page(sandbox.base, "desktop");
  const sheet = 'document.querySelector(\'[role="dialog"][aria-label="Connect a saved login"]\')';
  const press = async (name, within) => {
    const item = button(name, within);
    if (!await page.until(item)) throw new Error("Missing button " + name);
    await page.ev(item + ".click()");
  };
  const open = async () => {
    await press("Connect login");
    if (!await page.until(sheet)) throw new Error("No login dialog");
    await page.click('[placeholder="example.com"]');
    await page.type(site);
  };
  await page.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
  for (const path of ["autofill", "keychain/accounts", "keychain/connect"]) {
    const response = await fetch(`${sandbox.base}/api/sign-ins/${path}`, {
      method: "POST", headers: { "content-type": "application/json", "x-nb-key": keyFor(sandbox.base), "x-nb-asker": thread.id },
      body: JSON.stringify({ site, account, password: secret }),
    });
    check("agents cannot use " + path, response.status === 403);
  }
  if ((await list()).site_keychain) {
    writeFileSync(join(sandbox.home, "secrets.json"), JSON.stringify([
      { service: "dev.nbcode.site.shop.example", account, secret },
      { service: "dev.nbcode.site.other.example", account: "different@example.com", secret: "other dummy" },
    ]), { mode: 0o600 });
    await open();
    await press("Find accounts in Mac Keychain", sheet);
    await page.until(button(account, sheet));
    check("only the selected host's account appears", await page.ev(`${sheet}.innerText.includes("${account}") && !${sheet}.innerText.includes("different@example.com")`));
    await press(account, sheet);
    if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "confirm.jpg"));
    await press("Cancel", sheet);
    check("cancel copies nothing", (await list()).sign_ins.length === 0);
    await open();
    await press("Find accounts in Mac Keychain", sheet);
    await press(account, sheet);
    await press("Allow on this site", sheet);
    check("Keychain selection works after approval", await page.until("!" + sheet) && (await list()).sign_ins.some(s => s.account === account && s.hands_free));
  }
  await open();
  await press("Use password manager AutoFill", sheet);
  const fields = await page.ev(`[...${sheet}.querySelectorAll("form input")].map(x => x.autocomplete)`);
  check("AutoFill sees the user name and current password", fields.join() === "username,current-password");
  // A manager can fill the controls without sending React input events.
  await page.ev(`(()=>{const f=${sheet}.querySelector("form");f.elements.username.value="sam@example.com";f.elements.password.value="fixture only"})()`);
  await press("Review login", sheet);
  check("nothing saved before the final confirmation", !(await list()).sign_ins.some(s => s.account === "sam@example.com"));
  await press("Allow on this site", sheet);
  check("approval closes the selection", await page.until("!" + sheet));
  const kept = await list();
  check("only the approved account is connected", kept.sign_ins.some(s => s.account === "sam@example.com" && s.site === site && s.hands_free));
  check("no password comes back from the API", !JSON.stringify(kept).includes("fixture only") && !JSON.stringify(kept).includes(secret));
  await open();
  const csv = "name,url,username,password,note\nStore,https://shop.example,one@example.com,first fixture,\nStore,https://shop.example,two@example.com,second fixture,\nMail,https://mail.example,other@example.com,private fixture,";
  await page.ev(`(() => {
    const change = new DataTransfer();
    change.items.add(new File([${JSON.stringify(csv)}], "saved.csv", {type:"text/csv"}));
    const input = ${sheet}.querySelector("input[type=file]");
    input.files = change.files;
    input.dispatchEvent(new Event("change", { bubbles: true }));
  })()`);
  if (!await page.until(button("one@example.com", sheet))) throw new Error("No accounts found in CSV");
  check("the password file lists only matching accounts", await page.ev(`${sheet}.innerText.includes("two@example.com") && !${sheet}.innerText.includes("other@example.com")`));
  await press("one@example.com", sheet);
  check("reviewing the password file stores nothing", (await list()).sign_ins.length === kept.sign_ins.length);
  await press("Allow on this site", sheet);
  check("the selected login was saved", await page.until("!" + sheet) && (await list()).sign_ins.some(s => s.account === "one@example.com" && s.hands_free));
  check("the other accounts were not imported", (await list()).sign_ins.length === kept.sign_ins.length + 1);
  await sandbox.restart("SIGTERM");
  check("the grant survives restart", (await list()).sign_ins.some(s => s.account === "sam@example.com" && s.hands_free));
}
