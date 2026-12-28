// Settings save at once and survive a restart, the search finds every setting, providers can be added,
// tested and removed, Escape closes one layer at a time, and phones get a full screen with room for fingers.
import { readFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const page = await chrome.page(sandbox.base);
  await page.goto("/");
  const modal = "document.querySelector('[data-settings-modal]')";
  const saved = () => JSON.parse(readFileSync(join(sandbox.home, "settings.json"), "utf8"));
  /** Waits for something outside the page. */
  const eventually = async (test) => {
    for (const end = Date.now() + 5000; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 40))) if (await test()) return true;
    return false;
  };
  // The window grows as it opens, so a switch is not where it will be until that is over.
  const open = async (on = page) => { await on.key(",", "m"); return (await on.until(modal)) && (await on.settled(), true); };
  const section = async (id, on = page) => { await on.click(`[data-settings-tab="${id}"]`); return on.until(`document.querySelector('[data-settings-tab="${id}"][aria-current]')`); };
  const tap = async (selector) => { await page.until(`document.querySelector(${JSON.stringify(selector)})?.matches(':enabled')`); await page.click(selector); };
  const flip = (label) => tap(`[data-settings-modal] main [role=switch][aria-label="${label}"]`);
  const isOn = (label) => page.ev(`document.querySelector('[data-settings-modal] main [role=switch][aria-label="${label}"]').getAttribute('aria-checked')==='true'`);
  const press = async (text) => {
    await page.until(`(()=>{document.querySelectorAll('[data-press]').forEach(e=>delete e.dataset.press);const b=[...${modal}.querySelectorAll('button:enabled')].find(e=>e.innerText.trim()===${JSON.stringify(text)});if(b)b.dataset.press='1';return b})()`);
    await page.click("[data-press]");
  };
  const fill = async (label, text) => {
    await page.ev(`(()=>{const l=[...document.querySelectorAll('[data-provider-editor] label')].find(l=>l.firstChild.textContent===${JSON.stringify(label)});const i=l.querySelector('input');i.focus();i.select()})()`);
    await page.type(text);
  };
  const row = (name) => `[...document.querySelectorAll('[data-provider]')].filter(e=>e.innerText.includes(${JSON.stringify(name)})&&!['fleet-local'].includes(e.dataset.provider))`;

  check("⌘, opens settings with the focus inside", await open() && await page.until(`${modal}.contains(document.activeElement)`));

  const stayed = await page.ev(`(async()=>{const m=${modal};document.querySelector('[data-settings-tab="integrations"]').click();for(const end=performance.now()+4000;performance.now()<end;await new Promise(r=>requestAnimationFrame(r))){if(!m.isConnected||!m.getClientRects().length)return false;if(m.querySelector("main h1").textContent==="Integrations"&&m.innerText.includes("Custom connector"))return true}return 'nothing loaded'})()`);
  check("settings stays on screen while a section loads", stayed === true, stayed);

  // Hooks
  await page.click("[data-settings-tab=hooks]");
  await page.until("document.querySelector('[data-hook-idea]')");
  await page.click("[data-hook-idea=needs_input]");
  check("an idea for a hook opens as a new hook", await page.until("document.querySelector('[data-hook-row=new] [aria-label=Command]')?.value.includes('NB_THREAD_TITLE')") && !(await page.ev("!!document.querySelector('[data-hook-idea]')")));
  check("which runs nothing before it is saved", (await sandbox.api("GET", "/api/hooks")).hooks.length === 0);
  await page.click("[data-save-hooks]");
  check("and is saved with its event", await page.until("document.querySelector('[data-hook-row]:not([data-hook-row=new])')") && (await sandbox.api("GET", "/api/hooks")).hooks[0]?.event === "needs_input");
  await sandbox.api("PUT", "/api/hooks", { hooks: [] });

  // Search
  const found = new Map();
  const search = async (text) => {
    await page.ev("(()=>{const i=document.querySelector('[aria-label=\"Search settings\"]');i.focus();i.select()})()");
    await page.type(text);
    return page.ev(`[...document.querySelectorAll('[aria-label="Search results"] button')].map(b=>b.innerText.split('\\n'))`);
  };
  for (const text of ["e", "a", "o"]) for (const [label, where] of await search(text)) found.set(`${where} / ${label}`, label);
  const lost = [];
  for (const [place, label] of found) {
    await search(label);
    await page.ev(`[...document.querySelectorAll('[aria-label="Search results"] button')].find(b=>b.innerText.split('\\n').join('|')===${JSON.stringify([label, place.split(" / ")[0]].join("|"))}).click()`);
    const there = await page.until(`${modal}.querySelector('main h1').textContent===${JSON.stringify(label)}||document.querySelector('.nb-setting-found')?.dataset.setting===${JSON.stringify(label)}`, 2000);
    if (!there) lost.push(place);
  }
  check("every search result leads to its setting", found.size > 25 && !lost.length, lost.length ? lost : `${found.size} settings`);

  // Saving
  await section("harness");
  const before = page.requests.length;
  await flip("Suggest the next message");
  check("a switch saves at once", await eventually(() => saved().harness.suggest_replies === true), { shown: await isOn("Suggest the next message"), sent: page.requests.slice(before).map((r) => `${r.method} ${r.url} ${r.body ?? ""}`), said: await page.ev("document.querySelector('[data-settings-modal] main [role=alert]')?.innerText??''") });
  const whenUsedUp = (text) => page.ev(`[...document.querySelectorAll('[role=radiogroup][aria-label="When a subscription is used up"] [role=radio]')].find(e=>e.innerText===${JSON.stringify(text)}).getAttribute('aria-checked')==='true'`);
  check("work waits when a subscription is used up", (await whenUsedUp("Wait")) && !saved().harness.failover_on_quota_limit);
  if (process.env.E2E_SHOTS) {
    await page.ev(`document.querySelector('[data-setting="When a subscription is used up"]').scrollIntoView({block:'center'})`);
    await page.shot(`${process.env.E2E_SHOTS}/when-used-up.jpg`);
  }
  await press("Go on with another one");
  check("unless the person lets it go on with another one", (await eventually(() => saved().harness.failover_on_quota_limit === true)) && (await whenUsedUp("Go on with another one")));
  await press("Wait");
  check("and it waits again after that", await eventually(() => saved().harness.failover_on_quota_limit === false));
  const atOnce = `document.querySelector('select[aria-label="Agents at once"]')`;
  check("the memory decides how many helpers work at once", (await page.ev(`${atOnce}.selectedOptions[0].innerText`)) === "As many as the memory allows");
  await page.ev(`(()=>{const list=${atOnce};Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype,'value').set.call(list,'8');list.dispatchEvent(new Event('change',{bubbles:true}))})()`);
  check("until the person chooses a number", (await eventually(() => saved().harness.most_helpers === 8)) && (await page.ev(`${atOnce}.value`)) === "8");
  await page.ev("window.__fetch=window.fetch;window.fetch=(url,init)=>init?.method==='PUT'?Promise.reject(new Error('The disk is full')):window.__fetch(url,init)");
  await flip("Keep one copy of each project");
  check("a failed save says why", await page.until("document.querySelector('[data-settings-modal] main [role=alert]')?.innerText.includes('The disk is full')"));
  check("and shows the value that is still saved", await isOn("Keep one copy of each project"));
  await page.ev("window.fetch=window.__fetch");
  const { harness, privacy } = await sandbox.api("GET", "/api/settings");
  let undone = 0;
  for (let i = 0; i < 25; i++) {
    await Promise.all([
      sandbox.api("PUT", "/api/settings/harness", { ...harness, most_helpers: 4 + (i % 13) }),
      sandbox.api("PUT", "/api/settings/privacy", { ...privacy, rclone_remote: `r${i}` }),
      sandbox.api("PUT", "/api/team/config", { member_name: `n${i}` }),
    ]);
    const now = saved();
    if (now.harness.most_helpers !== 4 + (i % 13) || now.privacy.rclone_remote !== `r${i}` || now.team.member_name !== `n${i}`) undone++;
  }
  check("changes saved at the same moment are all kept", !undone, `${undone} of 25 lost`);
  await section("providers");
  await tap('[data-effort-toggle="ultra"]');
  check("an effort can be turned off", await eventually(() => saved().model_governance.disabled_efforts.includes("ultra")));

  // Providers
  const model = `http://127.0.0.1:${sandbox.port + 1}`;
  await press("Add provider");
  await press("Save and test");
  check("an unfinished provider says what is missing", await page.until("document.querySelector('[data-settings-modal] main [role=alert]')?.innerText.includes('Give the provider a name')"));
  const add = async (name, url) => {
    await page.until("document.querySelector('[data-provider-editor]')?.contains(document.activeElement)");
    await fill("Name", name);
    await fill("Base URL", url);
    await press("Save and test");
  };
  await add("Acme", `${model}/v1`);
  check("a new provider is tested and gets its first model", await page.until(`${row("Acme")}[0]?.innerText.includes('mock-1')`, 10_000));
  check("the saved model is a real one", await eventually(() => saved().custom_providers.some((p) => p.id === "custom-acme" && p.default_model === "mock-1")));
  await press("Add provider");
  await add("Acme", `${model}/locked/v1`);
  check("a provider that wants a key says so", await page.until(`${row("Acme")}[1]?.innerText.includes('It needs an API key')`, 10_000));
  check("two providers can share a name", saved().custom_providers.filter((p) => p.display_name === "Acme").length === 2);
  // On a Mac this would save to the Keychain of whoever runs the checks.
  if (process.platform !== "darwin") {
    const id = saved().custom_providers.findLast((p) => p.display_name === "Acme").id;
    const key = async (value) => {
      await page.ev(`document.querySelector('[data-provider="${id}"] [aria-label^="Edit"]').click()`);
      await page.until("document.querySelector('[data-provider-editor]')?.contains(document.activeElement)");
      await fill("API key", value);
      await press("Save and test");
    };
    await key("wrong");
    check("a refused key says so", await page.until(`document.querySelector('[data-provider="${id}"]').innerText.includes('refused the API key')`, 10_000));
    await key("open-sesame");
    check("the right key connects", await page.until(`document.querySelector('[data-provider="${id}"]').innerText.includes('mock-1')`, 10_000));
    check("the key is not in the settings file", !JSON.stringify(saved()).includes("open-sesame"));
  }
  // When a test ends, the page scrolls to the provider that was tested. A click before that hits the row that moved there.
  await page.until("[...document.querySelectorAll('[data-provider] [aria-label^=\"Test \"]')].every((button) => button.matches(':enabled'))", 10_000);
  await page.settled();
  await tap('[data-provider="custom-acme"] [role=switch]');
  check("a provider can be turned off", await eventually(() => saved().disabled_provider_ids.includes("custom-acme")));
  await tap('[data-provider="custom-acme"] [aria-label="Remove Acme"]');
  check("removing asks first", await page.until(`${modal}.innerText.includes('Remove it?')`) && saved().custom_providers.some((p) => p.id === "custom-acme"));
  await press("Remove");
  check("a provider can be removed", await eventually(() => !saved().custom_providers.some((p) => p.id === "custom-acme")));

  // Escape
  await press("Add provider");
  await page.key("Escape");
  check("Escape closes the form first", await page.ev(`!document.querySelector('[data-provider-editor]')&&!!${modal}`));
  await search("theme");
  await page.key("Escape");
  check("then the search", await page.ev(`!document.querySelector('[aria-label="Search results"]')&&!!${modal}`));
  await page.key("Escape");
  check("then the settings", await page.until(`!${modal}`));

  // Themes
  await open();
  await section("appearance");
  await page.click('[data-theme-option="system"]');
  const shown = (theme) => page.until(`document.documentElement.dataset.theme===${JSON.stringify(theme)}`);
  await page.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "light" }] });
  check("the System theme follows a light system", await shown("light"));
  await page.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
  check("and a dark one", await shown("obsidian"));
  await page.click('[data-theme-option="midnight"]');
  check("a theme applies at once and is kept", await shown("midnight") && await page.ev("localStorage.getItem('nb-code-theme')==='midnight'"));

  const { profiles } = await sandbox.api("GET", "/api/settings");
  for (const { id } of profiles) await sandbox.api("DELETE", `/api/profiles/${id}`);
  check("deleted profiles stay deleted", !(await sandbox.api("GET", "/api/settings")).profiles.length);

  await section("updates");
  await page.ev("window.__fetch=window.fetch;window.fetch=async(url,init)=>{if(!String(url).includes('/api/updates/status'))return window.__fetch(url,init);const b=await(await window.__fetch('/api/updates/status')).json();Object.assign(b.app,{latest_version:null,update_available:false,error:'No connection'});return Response.json(b)}");
  await page.click("[data-check-updates-now]");
  check("a failed update check does not claim to be up to date", await page.until("(t=>t.includes('No connection')&&!/NB Code [\\d.]+\\s+Up to date/.test(t))(document.querySelector('[data-updates-panel]').innerText)"));
  await page.ev("window.fetch=window.__fetch");

  // Where saved chats are copied to. A folder that isn't there says so and doesn't look like a success.
  const place = await chrome.page(sandbox.base);
  await place.goto("/");
  await open(place);
  await section("privacy", place);
  const says = (text) => place.until(`document.querySelector('[data-settings-modal] main').innerText.includes(${JSON.stringify(text)})`);
  const choose = (text) => place.ev(`[...document.querySelectorAll('[data-settings-modal] main button')].find((b) => b.innerText.trim() === ${JSON.stringify(text)}).click()`);
  check("without another place nothing waits to be copied", (await says("0 replies saved")) && !(await place.ev(`document.querySelector('[data-settings-modal] main').innerText.includes("still to copy")`)));
  await choose("A folder");
  check("a folder has to be named first", await says("Enter a folder to start copying."));
  const enter = async (path) => {
    await place.ev(`(()=>{const i=document.querySelector('[data-settings-modal] main input[placeholder^="/Volumes/"]');i.focus();i.select()})()`);
    await place.type(path);
    await place.key("Enter");
    return eventually(() => saved().privacy.local_export_folder === path);
  };
  check("the folder is saved", (await enter(join(sandbox.home, "unplugged/drive/chats"))) && saved().privacy.training_destination === "folder");
  await choose("Copy now");
  check("a drive that isn't there is a problem", (await says("isn't there")) && (await place.ev(`!!document.querySelector('[data-settings-modal] main [role=alert]')`)));
  await enter(join(sandbox.home, "copies"));
  await choose("Copy now");
  check("copying to a folder works", await says("Everything is in"));
  await choose("This computer");
  check("and can be switched off again", await eventually(() => saved().privacy.training_destination === "local"));

  // Phone
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto("/");
  await open(phone);
  const tight = [];
  for (const id of ["appearance", "privacy", "providers", "local", "harness", "tailscale", "profiles", "integrations"]) {
    await section(id, phone);
    await phone.settled();
    tight.push(...await phone.ev(`(()=>{
      const box=${modal}.getBoundingClientRect(),main=${modal}.querySelector('main'),out=[];
      if(box.x>0||box.width<innerWidth||box.height<innerHeight)out.push('${id}: not the full screen');
      if(main.scrollWidth>main.clientWidth)out.push('${id}: wider than the screen');
      for(const e of main.querySelectorAll('[data-setting] > div:first-child, section > div:first-child'))if(e.clientWidth&&e.clientWidth<96&&e.innerText.length>20)out.push('${id}: squeezed: '+e.innerText.slice(0,30));
      for(const e of ${modal}.querySelectorAll('button,select,input:not([type=range],[type=radio],[type=checkbox])')){
        const b=e.getBoundingClientRect(),extra=e.classList.contains('nb-switch')?getComputedStyle(e,'::after'):null;
        const w=extra?parseFloat(extra.width):b.width,h=extra?parseFloat(extra.height):b.height;
        if(b.width&&(w<43.5||h<43.5))out.push('${id}: '+(e.ariaLabel||e.innerText||e.placeholder)+' '+Math.round(w)+'x'+Math.round(h));
      }
      return out})()`));
  }
  check("on a phone everything fits and is big enough to tap", !tight.length, tight.length ? tight.slice(0, 8) : "");
  check("nothing is logged as an error", !page.errors.length && !phone.errors.length, [...page.errors, ...phone.errors].slice(0, 3));
}
