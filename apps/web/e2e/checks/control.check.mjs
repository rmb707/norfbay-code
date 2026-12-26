// Usage is counted, priced and held to a limit; shortcuts can be changed; health and the log say what is wrong
// without telling on anyone; colours can be chosen and stay readable; no settings page is longer than two screens.
import { execFile } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { button, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

const MODAL = "document.querySelector('[data-settings-modal]')";
const MAIN = `${MODAL}?.querySelector('main')`;
const THEME = `{
  // The way VS Code writes them: with comments, and a comma too many.
  "name": "Foggy morning", "type": "light",
  "colors": { "editor.background": "#fdf6e3", "editor.foreground": "#93a1a1", "sideBar.background": "#eee8d5", "textLink.foreground": "#268bd2", },
  "tokenColors": [{ "scope": ["string"], "settings": { "foreground": "#2aa198" } }, { "scope": "keyword", "settings": { "foreground": "#859900" } }],
}`;

export default async function ({ sandbox, chrome, check }) {
  const { api, home, base, port } = sandbox;
  const { project } = sandbox.projects[0];
  const page = await chrome.page(base);
  const says = (text, scope = MAIN) => page.until(`${scope}?.innerText.includes(${JSON.stringify(text)})`, 10_000);
  // Something that still moves is somewhere else by the time the click arrives.
  const click = async (selector) => {
    await page.settled();
    await page.click(selector);
  };
  const press = async (text, scope = MODAL) => {
    const found = await page.until(`(()=>{const b=${button(text, scope)};if(b&&!b.disabled){document.querySelectorAll('[data-press]').forEach(e=>delete e.dataset.press);b.dataset.press='1';return true}})()`);
    if (!found) throw new Error(`no button “${text}”`);
    await click("[data-press]");
  };
  const choose = async (label) => {
    await page.until(`[...${MODAL}.querySelectorAll('[role=radio]')].some(e=>e.innerText.trim()===${JSON.stringify(label)})`);
    await page.ev(`[...${MODAL}.querySelectorAll('[role=radio]')].find(e=>e.innerText.trim()===${JSON.stringify(label)}).click()`);
  };
  const fill = async (label, text) => {
    // Settings takes the keyboard when it opens.
    await page.until(`document.querySelector('[aria-label="${label}"]')`);
    await page.settled();
    await page.ev(`(()=>{const i=document.querySelector('[aria-label="${label}"]');i.focus();i.select()})()`);
    await page.type(text);
  };
  const open = async (id) => {
    if (!(await page.ev(`!!${MODAL}`))) await page.key(",", "m");
    await page.until(`document.querySelector('[data-settings-tab="${id}"]')`);
    await click(`[data-settings-tab="${id}"]`);
    return page.until(`document.querySelector('[data-settings-tab="${id}"][aria-current]')`);
  };

  // Usage. A model that is paid with a key, and that nobody published a price for.
  await api("POST", "/api/settings/providers", { id: "acme", display_name: "Acme", driver: "open_ai_compat", enabled: true, provider_tier: "frontier", base_url: `http://127.0.0.1:${port + 1}/v1`, default_model: "quick-1", allowed_models: ["quick-1"] });
  const made = await api("POST", `/api/projects/${project.id}/threads`, { title: "Rebuild the header", provider_id: "acme", model: "quick-1" });
  const thread = made.thread ?? made;
  const report = () => api("GET", "/api/usage?days=1");
  const send = async (content) => {
    const before = (await api("GET", `/api/threads/${thread.id}/state`)).timeline.length;
    await api("POST", `/api/threads/${thread.id}/send`, { content });
    return poll(async () => {
      const state = await api("GET", `/api/threads/${thread.id}/state`);
      return !state.active_run && state.timeline.length > before + 1;
    }, 20_000);
  };
  await send("[[say first]]");
  await send("[[say second]]");
  const total = (await report()).total;
  check("every reply is counted once", total.replies === 2 && total.tokens_in > 0 && total.unpriced_tokens === total.tokens_in + total.tokens_out, total);

  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  await page.ev("document.querySelector('[data-title-menu]').click()");
  await page.until("[...document.querySelectorAll('[role=menuitem]')].some(e=>e.innerText.includes('What it used'))");
  await page.ev("[...document.querySelectorAll('[role=menuitem]')].find(e=>e.innerText.includes('What it used')).click()");
  check("a thread's menu leads to what it used", await says("Rebuild the header") && await says("2 replies"));
  check("a price nobody knows is not shown as nothing", await says("Unknown") && !(await page.ev(`${MAIN}.innerText.includes("$0")`)));
  await press("Set prices");
  await page.until("document.querySelector('[aria-label^=\"Change the price of\"]')");
  await click('[aria-label^="Change the price of"]');
  check("a price can be set", await page.until("document.querySelector('form[aria-label^=\"Price of\"] input')"));
  await page.ev("document.querySelector('form[aria-label^=\"Price of\"] input').focus()");
  await page.type("100");
  await page.ev("[...document.querySelectorAll('form[aria-label^=\"Price of\"] input')].at(-1).focus()");
  await page.type("200");
  await press("Save price");
  await says("Your price");
  const priced = (await report()).total;
  check("and counts for what was used before", Math.abs(priced.price_usd - (priced.tokens_in * 100 + priced.tokens_out * 200) / 1e6) < 1e-9 && priced.paid_usd === priced.price_usd && priced.unpriced_tokens === 0, priced);
  await choose("What was used");
  check("the chart has a bar for today", await page.until(`[...document.querySelectorAll('[data-usage-chart] [data-amount]')].at(-1)?.dataset.amount>0`));
  check("and a table for screen readers", await page.ev("document.querySelectorAll('[data-usage-chart] table tr').length===1"));
  const csv = await (await fetch(`${base}/api/usage/export?days=1`, { headers: { "x-nb-key": sandbox.key } })).text();
  check("the export has a line for the thread", csv.split("\r\n")[1]?.includes('"Rebuild the header","Acme","quick-1",API key,2,'), csv);

  // Limits
  await choose("Plans and limits");
  await fill("Limit per thread in dollars", String((priced.price_usd / 2).toFixed(4)));
  await page.key("Enter");
  await choose("Stop agents");
  check("a limit is saved", await poll(async () => (await report()).limits.thread?.stop === true), (await report()).limits);
  await page.key("Escape");
  await send("[[say third]]");
  const change = button("Change the limit", "document");
  check("a thread at its limit asks no model", (await report()).total.replies === 2 && await page.until(change, 10_000));
  await page.ev(`${change}.click()`);
  check("and leads to the limit", await page.until("document.querySelector('[aria-label=\"Limit per thread in dollars\"]')"));
  await fill("Limit per thread in dollars", "0");
  await page.key("Enter");
  check("a limit of nothing is no limit", await poll(async () => !(await report()).limits.thread), (await report()).limits);
  await send("[[say fourth]]");
  check("without the limit it goes on", (await report()).total.replies === 3, (await report()).total);
  await page.ev("window.__fetch=window.fetch;window.fetch=(url,init)=>String(url).startsWith('/api/usage')?Promise.reject(new Error('The computer is asleep')):window.__fetch(url,init)");
  await open("health");
  await open("usage");
  await choose("What was used");
  check("without an answer it says why", await says("The computer is asleep") && await page.ev(`!!${button("Try again", MODAL)}`));
  await page.ev("window.fetch=window.__fetch");
  await press("Try again");
  check("and tries again", await says("3 replies"));

  // Shortcuts
  const file = join(home, "shortcuts.json");
  const saved = () => (existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : {});
  const record = async (id, key, mods) => {
    await page.until(`document.querySelector('[data-shortcut="${id}"] button[aria-pressed]')`);
    await click(`[data-shortcut="${id}"] button[aria-pressed]`);
    await page.until(`document.querySelector('[data-shortcut="${id}"] [aria-pressed=true]')`);
    await page.key(key, mods);
  };
  const isOpen = () => page.until(MODAL, 1500);
  await open("shortcuts");
  await record("settings", ";", "m");
  check("new keys are saved where people can edit them", await poll(() => saved().settings === "mod+;"), saved());
  await page.key("Escape");
  await page.until(`!${MODAL}`);
  await page.key(",", "m");
  check("the old keys do nothing", !(await isOpen()));
  await page.key(";", "m");
  check("the new ones work", await isOpen());
  await page.key(";", "m");
  await page.until(`!${MODAL}`);
  await page.key("k", "m");
  await page.type("settings");
  check("the command palette shows them", await page.until("[...document.querySelectorAll('[role=dialog] [role=option],[role=dialog] button')].some(e=>/^Settings/.test(e.innerText)&&/(⌘|Ctrl\\+);/.test(e.innerText))"));
  await page.key("Escape");
  await page.until("!document.querySelector('[role=dialog]')");
  await page.key(";", "m");
  await open("shortcuts");
  await record("usage", ";", "m");
  check("keys in use are explained", await page.until("document.querySelector('[data-shortcut=\"usage\"] [role=alert]')?.innerText.includes('is already used for “Settings”')") && saved().usage === undefined);
  await press("Use it here instead");
  check("and can be taken over", await poll(() => saved().usage === "mod+;" && saved().settings === ""), saved());
  await page.key("Escape");
  await page.until(`!${MODAL}`);
  await page.key(";", "m");
  check("a command without standard keys runs too", await page.until(`${MAIN}?.querySelector('h1').textContent==='Usage'`));
  await open("shortcuts");
  await record("palette", "c", "m");
  check("keys every text box needs are refused", await page.until("document.querySelector('[data-shortcut=\"palette\"] [role=alert]')?.innerText.includes(\"can't be used\")") && saved().palette === undefined);
  await press("Reset all");
  await page.until(`${MODAL}.querySelector('[role=group][aria-label*="standard keys"]')`);
  await page.ev(`[...${MODAL}.querySelectorAll('[role=group][aria-label*="standard keys"] button')][0].click()`);
  check("all go back to standard at once", await poll(() => Object.keys(saved()).length === 0), saved());
  writeFileSync(file, JSON.stringify({ terminal: "mod+u", diff: "k", browsr: "mod+i" }));
  await open("health");
  await open("shortcuts");
  check("mistakes in the file are listed", await says("“browsr” is not a command") && await says("is needed for typing"), (await page.ev(`${MAIN}.innerText`)).slice(0, 400));
  check("and the rest of it counts", await page.until("/U$/.test(document.querySelector('[data-shortcut=\"terminal\"] button[aria-pressed]').innerText)"));

  // Health
  await open("health");
  check("health lists what NB Code needs", await page.until("document.querySelectorAll('[data-check]').length>=6", 30_000), await page.ev(`${MAIN}.innerText`));
  check("a mistake in the shortcuts is one of the things to look at", await page.until("document.querySelector('[data-check=\"shortcuts\"]')?.dataset.state==='warn'"), await page.ev("document.querySelector('[data-check=\"shortcuts\"]')?.innerText"));
  const { report: text, checks } = await api("GET", "/api/health/checks");
  check("the report names nobody and no place", !text.includes(home) && !text.includes("Acme") && !text.includes("Project 1") && !/\/(home|Users|tmp|private)\//.test(text) && !text.includes("127.0.0.1"), text);
  const doctor = await new Promise((resolve) => execFile(daemon(), ["cli", "doctor"], { env: { ...process.env, HOME: home, NB_CODE_HOME: home, NB_CODE_URL: base } }, (error, out) => resolve({ code: error?.code ?? 0, out })));
  check("nb doctor prints the same", checks.every((row) => doctor.out.includes(row.title)) && doctor.code === (checks.some((row) => row.state === "bad") ? 1 : 0), doctor);
  const alone = await new Promise((resolve) => execFile(daemon(), ["cli", "doctor"], { env: { ...process.env, HOME: home, NB_CODE_HOME: home, NB_CODE_URL: `http://127.0.0.1:${port + 9}` } }, (error, out) => resolve({ code: error?.code ?? 0, out })));
  check("and works while NB Code is closed", alone.code === 1 && /not running/.test(alone.out) && /Chats: .*no damage found/.test(alone.out), alone);
  await choose("Log");
  check("the log can be read", await page.until("document.querySelectorAll('[role=log] [data-level]').length>0", 10_000));
  await fill("Filter the log", "nothing says this");
  check("and filtered", await says("Nothing in the log matches."));
  check("without the home folder", !JSON.stringify(await api("GET", "/api/logs?level=detail")).includes(home));

  // Appearance
  await open("appearance");
  const drawn = (name) => page.ev(`getComputedStyle(document.documentElement).getPropertyValue(${JSON.stringify(name)}).trim()`);
  await page.ev(`(()=>{const list=new DataTransfer();list.items.add(new File([${JSON.stringify(THEME)}],"foggy-color-theme.json"));const field=document.querySelector('[aria-label="VS Code theme file"]');field.files=list.files;field.dispatchEvent(new Event("change",{bubbles:true}))})()`);
  check("a VS Code theme can be imported", await page.until("document.documentElement.dataset.theme==='light'") && await drawn("--bg") === "#fdf6e3" && await page.ev("document.querySelector('[aria-label=\"Name of the theme\"]').value==='Foggy morning'"));
  const contrast = await page.ev(`(()=>{const l=(n)=>{const c=getComputedStyle(document.documentElement).getPropertyValue(n).trim().slice(1).match(/../g).map(h=>parseInt(h,16)/255).map(v=>v<=.04045?v/12.92:((v+.055)/1.055)**2.4);return .2126*c[0]+.7152*c[1]+.0722*c[2]};
    return ["--fg","--fg-muted","--fg-subtle","--accent","--success","--warning","--danger"].flatMap(t=>["--bg","--sidebar","--surface","--message-surface"].map(s=>{const [a,b]=[l(t),l(s)].sort((x,y)=>y-x);return (a+.05)/(b+.05)})).reduce((a,b)=>Math.min(a,b))})()`);
  check("its faint colors are made readable", contrast >= 4.5 && await says("Too close to the background"), contrast);
  await page.ev(`(()=>{const list=new DataTransfer();list.items.add(new File(["{}"],"empty.json"));const field=document.querySelector('[aria-label="VS Code theme file"]');field.files=list.files;field.dispatchEvent(new Event("change",{bubbles:true}))})()`);
  check("a file without colors is refused with a reason", await says("empty.json has no “editor.background” color"));
  await choose("Larger");
  await choose("Compact");
  await page.key("Escape");
  await page.until(`!${MODAL}`);
  const sizes = () => page.ev("[parseFloat(getComputedStyle(document.querySelector('[data-composer-shell] textarea')).fontSize),parseFloat(getComputedStyle(document.querySelector('[data-global-search-trigger],aside button,nav button')).fontSize)]");
  const [reading] = await sizes();
  check("text to read gets bigger", reading > 17, reading);
  const theme = await page.ev("localStorage.getItem('nb-code-theme')");
  const again = await chrome.page(base, "desktop", { theme });
  await again.send("Page.addScriptToEvaluateOnNewDocument", { source: "new MutationObserver((_, o) => { if (document.body) { window.__first = getComputedStyle(document.documentElement).getPropertyValue('--bg').trim(); o.disconnect(); } }).observe(document, { childList: true, subtree: true })" });
  await again.goto("/");
  check("a theme of one's own is there from the first moment", await again.ev("window.__first==='#fdf6e3'"), await again.ev("window.__first"));
  await again.close();
  // Chrome slows down a page behind another one.
  await page.send("Page.bringToFront");
  await open("appearance");
  await press("Delete");
  await page.until(`${MODAL}.querySelector('[role=group][aria-label="Delete this theme?"]')`);
  await page.ev(`${MODAL}.querySelector('[role=group][aria-label="Delete this theme?"] button').click()`);
  check("deleting it goes back to a standard theme", await page.until("['obsidian','light'].includes(document.documentElement.dataset.theme)&&document.documentElement.style.getPropertyValue('--bg')===''"));

  // Length
  writeFileSync(file, "{}");
  const long = [];
  for (const id of await page.ev(`[...${MODAL}.querySelectorAll('[data-settings-tab]')].map(e=>e.dataset.settingsTab)`)) {
    await open(id);
    await page.settled();
    if (!(await page.until(`!${MAIN}.querySelector('.animate-pulse')`, 20_000))) long.push(`${id} goes on loading`);
    const screens = await page.ev(`${MAIN}.scrollHeight/${MAIN}.clientHeight`);
    if (screens > 2) long.push(`${id} ${screens.toFixed(2)}`);
  }
  check("no settings page is longer than two screens", !long.length, long);
  check("nothing went wrong in the page", !page.errors.length, page.errors);
}
