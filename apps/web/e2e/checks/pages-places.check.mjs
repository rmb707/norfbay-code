// What a browser remembers: a new tab with the sites someone uses, addresses that complete themselves, bookmarks, the
// history, and all of it brought over from Chrome or from a file. Nothing of that is for agents.
import { mkdirSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1" } };

const HISTORY = process.platform === "darwin" ? ["y", "m"] : ["h", "c"];
const DOT = (color) => `<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><circle cx="16" cy="16" r="16" fill="${color}"/></svg>`;
const PIXEL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const HTML = (title) => `<!doctype html><title>${title}</title><link rel="icon" href="/icon.svg"><body style="font:20px sans-serif"><h1>${title}</h1>`;
const PAGES = { "/": "Lamp shop", "/lamps": "All lamps", "/care": "Care for lamps", "/agent": "An agent was here", "/router": "Router", "/slow": "Slow" };
// Links next to an address with a password in it have it as well.
const NEXT = '<a href="/lamps" style="position:fixed;left:0;top:0;width:200px;height:100px">All lamps</a>';

export default async function ({ sandbox, chrome, check }) {
  const signedIn = `Basic ${Buffer.from("admin:secret").toString("base64")}`;
  const web = createServer(({ url, headers }, answer) => {
    if (url === "/moved") return answer.writeHead(302, { location: "/router" }).end();
    if (url === "/router" && headers.authorization !== signedIn) return answer.writeHead(401, { "www-authenticate": 'Basic realm="Router"' }).end();
    if (url === "/icon.svg") return answer.setHeader("content-type", "image/svg+xml").end(DOT("#e23"));
    answer.setHeader("content-type", "text/html; charset=utf-8");
    setTimeout(() => answer.end(HTML(PAGES[url] ?? "Elsewhere") + (url === "/router" ? NEXT : "")), url === "/slow" ? 1500 : 0);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const site = `127.0.0.1:${sandbox.port + 10}`;

  // Someone's Chrome, which is open.
  const theirs = join(sandbox.home, process.platform === "darwin" ? "Library/Application Support/Google/Chrome" : ".config/google-chrome");
  mkdirSync(join(theirs, "Profile 1"), { recursive: true });
  writeFileSync(join(theirs, "Local State"), JSON.stringify({ profile: { info_cache: { "Profile 1": { name: "Ada", user_name: "ada@example.com" } } } }));
  const link = (name, url) => ({ type: "url", name, url });
  writeFileSync(join(theirs, "Profile 1/Bookmarks"), JSON.stringify({ roots: { bookmark_bar: { children: [link("Bank", "https://bank.example/"), { type: "folder", name: "Work", children: [link("Invoices", "https://invoices.example/")] }] }, other: { children: [] } } }));
  const db = (name) => new DatabaseSync(join(theirs, "Profile 1", name));
  const history = db("History"), icons = db("Favicons");
  history.exec("CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER, typed_count INTEGER, last_visit_time INTEGER, hidden INTEGER)");
  history.prepare("INSERT INTO urls VALUES (1, 'https://recipes.example/soup', 'Soup of the day', 9, 1, ?, 0)").run((BigInt(Date.now() - 86_400_000) + 11_644_473_600_000n) * 1000n);
  icons.exec("CREATE TABLE icon_mapping (id INTEGER PRIMARY KEY, page_url TEXT, icon_id INTEGER); CREATE TABLE favicon_bitmaps (id INTEGER PRIMARY KEY, icon_id INTEGER, image_data BLOB, width INTEGER); INSERT INTO icon_mapping VALUES (1, 'https://bank.example/', 1)");
  icons.prepare("INSERT INTO favicon_bitmaps VALUES (1, 1, ?, 32)").run(Buffer.from(PIXEL, "base64"));
  for (const one of [history, icons]) one.exec("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE");

  const { project, threads } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base, "desktop");
  const shot = (name) => process.env.SHOTS && page.shot(join(process.env.SHOTS, `${name}.jpg`));
  const BOX = `document.querySelector('[aria-label="Address"]')`;
  const CHOICES = `[...document.querySelectorAll('[aria-label="What you may mean"] [role="option"]')]`;
  const DIALOG = `document.querySelector('[role="dialog"][aria-label="History and bookmarks"]')`;
  const drawn = (name) => page.until(`document.querySelector('canvas[aria-label="Page: ${name}"]:not([aria-busy="true"])')?.width > 100`, 10_000);
  const newTab = async () => {
    await page.ev(`document.querySelector('button[aria-label="New tab"]').click()`);
    await page.until(`document.activeElement === ${BOX}`);
  };
  const inDialog = (text) => page.until(`${DIALOG}?.innerText.includes(${JSON.stringify(text)})`);
  const press = (within, text) => page.ev(`[...${within}.querySelectorAll("button")].find((one) => one.innerText.trim().startsWith(${JSON.stringify(text)})).click()`);
  const places = async (path) => (await sandbox.api("GET", `/api/browser/places${path}`));

  try {
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);
    await page.until(BOX, 15_000);
    await page.click('[aria-label="Address"]');
    await page.type(`${site}/`);
    await page.key("Enter");
    await drawn("Lamp shop");
    await page.until(`document.querySelector('[aria-label="Open pages"] img')`);
    await newTab();
    check("a new tab offers to bring bookmarks and history", await page.until(`[...document.querySelectorAll("button")].some((one) => one.innerText.startsWith("Bring your bookmarks and history"))`));
    check("and has the site that was open, with its icon", await page.until(`document.querySelector('[aria-label="Sites you use most"] img')?.naturalWidth > 0 && document.querySelector('[aria-label="Sites you use most"]').innerText.trim() === "Lamp shop"`, 10_000));

    await page.type("care");
    check("a word without a page is a search", await page.until(`${CHOICES}[0]?.innerText.includes("Search with Google")`));
    await page.key("Escape");
    check("Escape leaves the address, and the keys of the browser work on", (await page.until(`!${CHOICES}.length && document.activeElement !== ${BOX} && document.activeElement !== document.body`)) && (await page.key("l", "c"), await page.until(`document.activeElement === ${BOX}`)));
    await page.type(`${site}/lamps`);
    await page.key("Enter");
    await drawn("All lamps");
    await page.key("l", "c");
    await page.type(`${site}/care`);
    await page.key("Enter");
    await drawn("Care for lamps");

    await newTab();
    await page.type("127.0");
    check("an address completes itself", await page.until(`${BOX}.value === "${site}" && ${BOX}.selectionStart === 5 && ${BOX}.selectionEnd === ${site.length}`), await page.ev(`${BOX}.value`));
    await page.type(".");
    check("and typing goes on over what was filled in", await page.until(`${BOX}.value === "${site}" && ${BOX}.selectionStart === 6`), await page.ev(`[${BOX}.value, ${BOX}.selectionStart]`));
    await page.key("Backspace");
    check("deleting it brings nothing back", !(await page.until(`${BOX}.value !== "127.0."`, 500)), await page.ev(`${BOX}.value`));
    await page.ev(`${BOX}.select()`);
    await page.type("lamps all");
    check("words from its name find a page", await page.until(`${CHOICES}.some((one) => one.innerText.startsWith("All lamps"))`), await page.ev(`${CHOICES}.map((one) => one.innerText)`));
    await page.ev(`${BOX}.select()`);
    await page.type("care");
    check("a page that is open is offered as a tab", await page.until(`${CHOICES}[1]?.innerText.includes("Go to this tab")`), await page.ev(`${CHOICES}.map((one) => one.innerText)`));
    await shot("6-suggestions");
    await page.key("ArrowDown");
    check("the arrows choose, and the box shows it", await page.until(`${CHOICES}[1].getAttribute("aria-selected") === "true" && ${BOX}.value.endsWith("/care")`));
    await page.key("Enter");
    check("Enter goes to that tab", await page.until(`document.querySelector('[aria-label="Open pages"] [aria-selected="true"]')?.innerText.trim() === "Care for lamps"`));

    await drawn("Care for lamps");
    await page.click('button[aria-label="Bookmark this page"]');
    check("the star keeps a page", (await page.until(`document.querySelector('button[aria-label="Bookmark this page"]').getAttribute("aria-pressed") === "true"`)) && (await places("/bookmarks")).bookmarks[0]?.title === "Care for lamps");
    await page.key("d", "c");
    check("Ctrl+D takes it back", (await poll(async () => (await places("/bookmarks")).bookmarks.length === 0)) && (await page.until(`document.querySelector('button[aria-label="Bookmark this page"]').getAttribute("aria-pressed") === "false"`)));
    await page.key("d", "c");
    await poll(async () => (await places("/bookmarks")).bookmarks.length === 1);

    await page.key(...HISTORY);
    check("its keys show the history by day", (await inDialog("Today")) && (await inDialog("All lamps")) && (await inDialog("Care for lamps")));
    const visited = (await places(`/history?account=nb-default`)).places;
    check("each page is in it once, the newest first", visited.map((one) => one.title).join() === "Care for lamps,All lamps,Lamp shop", visited);
    await page.ev(`${DIALOG}.querySelector('button[aria-label="Remove All lamps"]').click()`);
    check("one page can be removed", await poll(async () => (await places(`/history?account=nb-default`)).places.length === 2));

    await press(DIALOG, "Bring over");
    check("the import knows the Chrome of this computer", (await inDialog("Chrome: Ada")) && (await inDialog("ada@example.com")));
    await press(DIALOG, "Chrome: Ada");
    check("bookmarks come over in their folders, also while Chrome is open", (await inDialog("Bank")) && (await inDialog("Work")) && (await inDialog("Invoices")), await page.ev(`${DIALOG}?.innerText`));
    check("with their icons", await page.until(`${DIALOG}.querySelector('[title="https://bank.example/"] img')?.naturalWidth === 1`));
    await shot("7-bookmarks");
    const file = `<!DOCTYPE NETSCAPE-Bookmark-file-1><DL><p><DT><H3 PERSONAL_TOOLBAR_FOLDER="true">Bookmarks bar</H3><DL><p><DT><A HREF="https://news.example/" ICON="data:image/png;base64,${PIXEL}">News</A><DT><H3>Home &amp; garden</H3><DL><p><DT><A HREF="https://seeds.example/">Seeds</A><DT><A HREF="javascript:alert(1)">A script</A></DL><p></DL><p></DL><p>`;
    await press(DIALOG, "Bring over");
    await inDialog("A file with bookmarks");
    await page.ev(`(() => { const box = ${DIALOG}.querySelector('input[type="file"]'), all = new DataTransfer(); all.items.add(new File([${JSON.stringify(file)}], "bookmarks.html", { type: "text/html" })); box.files = all.files; box.dispatchEvent(new Event("change", { bubbles: true })); })()`);
    check("and from a file of any browser", (await inDialog("Home & garden")) && (await inDialog("Seeds")) && (await inDialog("News")));
    const kept = (await places("/bookmarks")).bookmarks.map((one) => `${one.folder}|${one.title}`);
    check("nothing else is in them", kept.join() === "|Care for lamps,|Bank,Work|Invoices,|News,Home & garden|Seeds", kept);
    await press(DIALOG, "Bring over");
    await inDialog("A file with passwords");
    const table = "name,url,username,password\nShop,https://shop.example/login,ada,made-up-for-this-check\nNothing,,,";
    await page.ev(`(() => { const box = ${DIALOG}.querySelector('input[accept*="csv"]'), all = new DataTransfer(); all.items.add(new File([${JSON.stringify(table)}], "Passwords.csv", { type: "text/csv" })); box.files = all.files; box.dispatchEvent(new Event("change", { bubbles: true })); })()`);
    const listed = await poll(async () => (await sandbox.api("GET", "/api/sign-ins")).sign_ins.find((one) => one.site === "shop.example" && one.account === "ada"));
    check("passwords come over from the file that Chrome exports", listed && !JSON.stringify(listed).includes("made-up") && (await page.until(`document.body.innerText.includes("1 password imported, 1 left out")`)), await page.ev(`document.querySelector('[role="status"], [role="alert"]')?.innerText`));
    await page.key("Escape");
    await page.until(`!${DIALOG}`);

    await newTab();
    check("a new tab shows the bookmarks", await page.until(`document.querySelector('section[aria-label="Bookmarks"]')?.innerText.replace(/\\s+/g, " ").includes("Work Home & garden Care for lamps Bank News")`), await page.ev(`document.querySelector('section[aria-label="Bookmarks"]')?.innerText`));
    await shot("8-new-tab");
    await page.type("soup");
    check("what they read in Chrome is found here", await page.until(`${CHOICES}.some((one) => one.innerText.startsWith("Soup of the day"))`));
    await page.key("Escape");
    await page.ev(`[...document.querySelectorAll('section[aria-label="Bookmarks"] button')].find((one) => one.innerText.trim() === "Care for lamps").click()`);
    check("a bookmark opens in the tab", await page.until(`document.querySelector('[aria-label="Open pages"] [aria-selected="true"]')?.innerText.trim() === "Care for lamps"`, 10_000));

    // Agents
    const agent = (method, path, body) => fetch(`${sandbox.base}${path}`, { method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": threads[0].id }, body });
    await agent("POST", "/api/browser/sessions", JSON.stringify({ url: `http://${site}/agent` }));
    await page.until("false", 3000);
    check("what an agent opens is not in the person's history", !(await places(`/history?account=nb-default&find=agent`)).places.length);
    const refused = await fetch(`${sandbox.base}/api/browser/places/history?account=nb-default`, { headers: { "x-nb-key": sandbox.key, cookie: `nb_agent_browser=${sandbox.port}` } });
    check("an agent in the interface can't read it", refused.status === 403, [refused.status, await refused.text()]);

    await newTab();
    await page.type(`admin:secret@${site}/router`);
    check("an address with a password is no search", (await page.until(`${CHOICES}.length > 0`)) && !(await page.ev(`${CHOICES}[0].innerText.includes("Search with")`)), await page.ev(`${CHOICES}.map((one) => one.innerText)`));
    await page.key("Enter");
    check("it opens, signed in", await drawn("Router"));
    let router = [];
    await poll(async () => (router = (await places(`/history?account=nb-default&find=router`)).places).length);
    let sessions = [];
    const shown = () => sessions.find((one) => one.title === "Router");
    await poll(async () => (({ sessions } = await sandbox.api("GET", "/api/browser/sessions")), shown()?.icon));
    const seen = await sandbox.api("GET", `/api/browser/sessions/${shown()?.session_id}/state`);
    const open = JSON.stringify([sessions, seen, await page.ev(`${BOX}.value`)]);
    check("its requests are listed", JSON.stringify(seen).includes('"status":200'), seen);
    check("and the password is kept nowhere", router.map((one) => one.url).join() === `http://${site}/router` && open.includes("/router") && shown()?.icon === `http://${site}/icon.svg` && !open.includes("secret"), [router, shown()?.icon, open.match(/.{0,80}secret.{0,80}/g)]);
    const reads = async (id) => (await sandbox.api("POST", `/api/browser/sessions/${id}/evaluate`, { script: "[document.title, document.URL, document.baseURI, document.links[0].href, ...performance.getEntries().map(({ name }) => name)].join(' ')" })).result.value;
    const inPage = [await reads(shown()?.session_id)];
    const { observation: moved } = await sandbox.api("POST", "/api/browser/sessions", { label: "Tab", url: `http://admin:secret@${site}/moved` });
    inPage.push(await reads(moved.session_id));
    check("a script in the page can't read it either, nor where the site sends it on", inPage.every((text) => text.startsWith(`Router http://${site}/router `) && !text.includes("secret")), inPage);
    await page.ev(`navigator.clipboard.writeText = async (text) => void (self.copied = text)`);
    const corner = await page.ev(`(b=>({ x: b.x + 40, y: b.y + 20 }))(document.querySelector('canvas[aria-label="Page: Router"]').getBoundingClientRect())`);
    for (const type of ["mousePressed", "mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, ...corner, button: "right", clickCount: 1, buttons: type === "mousePressed" ? 2 : 0 });
    const COPY = `[...document.querySelectorAll('[data-page-context] [role="menuitem"]')].find((one) => one.innerText.includes("Copy link"))`;
    await page.until(COPY);
    await page.ev(`${COPY}?.click()`);
    check("nor does a copied link have it", (await page.until("self.copied")) && (await page.ev("self.copied")) === `http://${site}/lamps`, await page.ev("self.copied"));
    await newTab();
    await page.type(`admin:secret@${site}/slow`);
    await page.key("Enter");
    const going = (await page.until(`document.activeElement !== ${BOX} && ${BOX}.value.endsWith("/slow")`)) && (await page.ev(`[${BOX}.value, document.querySelector('canvas[aria-label="Page: Slow"]') !== null]`));
    check("nor the address box, also while the page is on its way", going?.[0] === `http://${site}/slow` && !going[1], going);
    await drawn("Slow");
    const { observation: missing } = await sandbox.api("POST", "/api/browser/sessions", { label: "Tab", url: `http://admin:secret@127.0.0.1:${sandbox.port + 11}/` });
    check("nor what is said about a page that didn't load", missing.load_error?.startsWith(`http://127.0.0.1:${sandbox.port + 11}/ did not load`) && !JSON.stringify(missing).includes("secret"), missing.load_error);

    await page.key(...HISTORY);
    await inDialog("Delete all history");
    await press(DIALOG, "Delete all history");
    await press(DIALOG, "Really delete");
    check("all of it can be deleted, and the bookmarks stay", (await poll(async () => !(await places(`/history?account=nb-default`)).places.length)) && (await places("/bookmarks")).bookmarks.length === 5);
  } finally {
    web.close();
    for (const one of [history, icons]) one.close();
  }
  check("no errors in the console", page.errors.length === 0, page.errors.join("\n"));
}
