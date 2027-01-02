// The browser: a person clicks, types, picks and answers in the live page, and gets it back after a crash.
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { DIALOG, button, crash, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 2 };
process.env.NB_BROWSER_HEADLESS = "1";

const LIST_BLUE = button("Blue", `document.querySelector('[role="listbox"]')`);
const SHOP = `<!doctype html><title>Shop</title><body style="margin:40px;height:3000px">
<input id="name"> <button id="buy" onclick="this.textContent='Bought'">Buy</button>
<button id="empty" onclick="document.body.dataset.emptied=confirm('Empty the cart?')">Empty</button>
<select id="colour" onchange="document.body.dataset.colour=this.value"><option>Red<option>Green<option>Blue</select>`;

export default async function ({ sandbox, chrome, check }) {
  const web = createServer((_, answer) => answer.setHeader("content-type", "text/html").end(SHOP));
  await new Promise((resolve) => web.listen(0, "127.0.0.1", resolve));
  const { project, threads } = sandbox.projects[0];
  const address = `/?project=${project.id}&thread=${threads[0].id}&panel=browser`;
  const page = await chrome.page(sandbox.base, "desktop");
  const stopBrowser = () => spawnSync("pkill", ["-f", `user-data-dir=${sandbox.home}`]);
  try {
    await page.goto(address);
    await page.until(`document.querySelector('[aria-label="Address"]')`, 15_000);
    await page.click('[aria-label="Address"]');
    await page.type(`127.0.0.1:${web.address().port}`);
    await page.key("Enter");
    const live = () => page.until(`document.querySelector('canvas[aria-label="Page: Shop"]:not([aria-busy="true"])')?.width > 300`, 15_000);
    check("an address opens as a live page", await live());

    const [{ session_id: id }] = (await sandbox.api("GET", "/api/browser/sessions")).sessions;
    const inPage = async (script) => (await sandbox.api("POST", `/api/browser/sessions/${id}/evaluate`, { script })).result.value;
    // A script can't run while the page still shows a question.
    const becomes = (script, value) => poll(() => inPage(script).then((now) => now === value, () => false));
    const click = async (selector) => {
      const [x, y] = JSON.parse(await inPage(`JSON.stringify((b=>[(b.x+b.width/2)/innerWidth,(b.y+b.height/2)/innerHeight])(document.querySelector("${selector}").getBoundingClientRect()))`));
      const box = await page.ev(`(b=>[b.x,b.y,b.width,b.height])(document.querySelector('canvas[aria-label="Page: Shop"]').getBoundingClientRect())`);
      const at = { x: box[0] + x * box[2], y: box[1] + y * box[3], button: "left", clickCount: 1 };
      for (const type of ["mousePressed", "mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, ...at });
    };

    await click("#buy");
    check("a click reaches the page", await becomes("buy.textContent", "Bought"));
    await click("#name");
    for (const letter of "Ada") await page.key(letter);
    check("keys go to the page, not to NB Code's shortcuts", await becomes("name.value || document.querySelector('#name').value", "Ada"));
    await click("#colour");
    check("a dropdown shows its choices", await page.until(LIST_BLUE));
    await page.ev(`${LIST_BLUE}.click()`);
    check("choosing one changes the page", await becomes("document.body.dataset.colour", "Blue"));
    await click("#empty");
    check("a question from the page can be answered", await page.until(`document.querySelector('[role="alertdialog"]')?.innerText.includes("Empty the cart?")`));
    // The panel looks at the page again shortly after a click.
    const looks = () => page.requests.filter((r) => r.url.endsWith(`/${id}/state`)).length;
    const before = looks();
    await poll(() => looks() > before);
    await page.until("false", 300);
    check("and waits until it is", await page.ev(`!!document.querySelector('[role="alertdialog"]')`));
    const act = await sandbox.api("POST", `/api/browser/sessions/${id}/act`, { action: "scroll", dy: 9 }).catch((refused) => String(refused));
    check("an agent is told to leave it to the person", String(act).includes("waits for the person"), act);
    const late = await chrome.page(sandbox.base, "desktop");
    await late.goto(address);
    await late.until(`document.querySelector('[aria-label="Show Shop"]')`, 15_000);
    await late.ev(`document.querySelector('[aria-label="Show Shop"]').click()`);
    // The first window is now behind this one and has left the page.
    check("someone who comes later sees it too", await late.until(`document.querySelector('[role="alertdialog"]')?.innerText.includes("Empty the cart?")`));
    await late.ev(`document.querySelector('[role="alertdialog"] [type="submit"]').click()`);
    check("the answer reaches the page", await becomes("document.body.dataset.emptied", "true"));
    await late.close();
    await page.send("Page.bringToFront");
    check("and whoever comes back sees that it is answered", await page.until(`!document.querySelector('[role="alertdialog"]')`));

    crash(sandbox.home);
    check("a crashed page says so", await page.until(`document.querySelector('[role="alert"]')?.textContent.includes("This page crashed")`));
    await page.click('[aria-label="Reload"]');
    check("and works again after a reload", (await page.until(`!document.querySelector('[role="alert"]')?.textContent.includes("crashed")`)) && (await live()));

    stopBrowser();
    check("a browser that stopped is reported", await page.until(`${button("Open it again")} && document.body.innerText.includes("This page stopped")`, 15_000));
    await page.ev(`${button("Open it again")}.click()`);
    check("and opens again on the same page", await live());

    // Seamless native in-tab profile switching: create/switch profiles in-place without separate windows.
    await inPage(`localStorage.setItem("who", "default-user")`);
    await page.until(`document.querySelector('[aria-label="Browser profile: Default"]')`, 10_000);
    await page.click('[aria-label="Browser profile: Default"]');
    await page.until(`document.querySelector('[role="dialog"][aria-label="Browser profiles"]')`);
    await page.click('[aria-label="Name of the new profile"]');
    await page.type("NorfBay");
    await page.key("Enter");
    check(
      "creating a profile from the tab bar switches in-place to a fresh tab",
      (await page.until(`document.querySelector('[aria-label="Browser profile: NorfBay"]')`, 10_000))
        && (await page.until(`document.querySelector('[aria-label="Address"]')`, 10_000))
        && (await page.ev(`[...document.querySelectorAll('[aria-label="Open pages"] [role="tab"]')].map((t) => t.innerText.trim()).join(",")`)) === "New tab",
    );
    await page.click('[aria-label="Address"]');
    await page.type(`127.0.0.1:${web.address().port}`);
    await page.key("Enter");
    check("the switched profile loads its own page in-place", await live());
    const bothSessions = (await sandbox.api("GET", "/api/browser/sessions")).sessions;
    const norfSession = bothSessions.find((s) => s.profile_id !== "nb-default");
    const norfWho = norfSession
      ? (await sandbox.api("POST", `/api/browser/sessions/${norfSession.session_id}/evaluate`, { script: `localStorage.getItem("who")` })).result?.value
      : "missing";
    check("profiles stay isolated with no separate OS windows", Boolean(norfSession) && norfWho === null && bothSessions.every((s) => s.mode !== "window" && s.mode !== "real_chrome"), { norfWho, modes: bothSessions.map((s) => s.mode) });

    // Switch back to Default in-place and confirm its tab & sign-in state were kept alive.
    await page.click('[aria-label="Browser profile: NorfBay"]');
    await page.until(`document.querySelector('[data-profile-row="nb-default"]')`);
    await page.ev(`document.querySelector('[data-profile-row="nb-default"]').click()`);
    check(
      "switching back restores the previous profile's tab immediately",
      (await page.until(`document.querySelector('[aria-label="Browser profile: Default"]')`, 10_000))
        && (await live())
        && (await inPage(`localStorage.getItem("who")`)) === "default-user",
    );

    // Toggle All profiles view and confirm tabs from both profiles show together.
    await page.click('[aria-label="Browser profile: Default"]');
    await page.until(`document.querySelector('[data-profile-row="__all__"]')`);
    await page.ev(`document.querySelector('[data-profile-row="__all__"]').click()`);
    check(
      "All profiles shows tabs from every profile together",
      (await page.until(`document.querySelector('[aria-label="Browser profile: All profiles"]')`, 10_000))
        && (await page.ev(`document.querySelectorAll('[aria-label="Open pages"] [role="tab"]').length === 2`)),
    );

    await page.click('[aria-label="Back to all pages and computers"]');
    await page.until(`document.querySelector('[aria-label^="Browser profile"]')`);
    await page.click('[aria-label^="Browser profile"]');
    await page.click('[aria-label="Name of the new profile"]');
    await page.type("Work");
    await page.key("Enter");
    await page.until(`document.querySelector('[aria-label="Delete profile Work"]')`);
    await page.ev(`document.querySelector('[aria-label="Delete profile Work"]').click()`);
    const profiles = async () => (await sandbox.api("GET", "/api/browser/profiles")).profiles.map((p) => p.name);
    check("deleting a profile asks first", (await page.until(DIALOG)) && (await profiles()).includes("Work"));
    await page.ev(`${button("Delete profile", DIALOG)}.click()`);
    check("and then deletes it", await poll(async () => !(await profiles()).includes("Work")));
  } finally {
    stopBrowser();
    web.close();
  }
  check("no errors in the console", page.errors.length === 0, page.errors.join("\n"));
}
