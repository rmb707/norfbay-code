// Choosing a model: found from any provider by name, with the keyboard, and on a phone where the row has one line. Each
// has an icon, the marked ones come first, and the owner's machines offer what their router can run.
import { sleep } from "../browser.mjs";
import { trainOwnModels } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 4, router: true };

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const at = `/?project=${project.id}&thread=${threads[0].id}`;
  trainOwnModels(sandbox);
  await sandbox.api("POST", "/api/settings/providers", {
    id: "second", display_name: "Second provider", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${sandbox.port + 1}/v1`, default_model: "mock-1", allowed_models: ["mock-1", "quick-1"],
  });
  const trigger = "document.querySelector('[data-model-picker-trigger]')";
  const dialog = "document.querySelector('[data-model-picker-dialog]')";

  const page = await chrome.page(sandbox.base);
  await page.goto(at);
  await page.settled();
  await page.click("[data-model-picker-trigger]");
  check("the picker opens on the search box", await page.until(`${dialog}?.contains(document.activeElement) && document.activeElement.tagName === 'INPUT'`));
  await page.type("second quick");
  check("search finds a model from another provider", await page.until("document.querySelectorAll('[data-model-option]').length === 1 && document.querySelector('[data-model-option=\"quick-1\"]')"));
  await page.key("Enter");
  check("Enter chooses it and closes the picker", await page.until(`!${dialog} && /quick/i.test(${trigger}.ariaLabel)`), await page.ev(`${trigger}.ariaLabel`));
  await page.click("[data-model-picker-trigger]");
  await page.until(dialog);
  check("a model behind an API is not said to run in a harness of its own", await page.until(`${dialog}.querySelector('footer').innerText.includes('Second provider answers, and NB Code does the work')`));
  await page.key("Escape");
  check("Escape closes it and returns to the button", await page.until(`!${dialog} && document.activeElement === ${trigger}`));
  const LONG = ["lab-one/deepseek-v4.1-flash-instruct-preview-2026-12-14", "lab-one/deepseek-v4.1-flash-instruct-preview-2026-12-14-thinking"];
  sandbox.model.models.push("brand-new-1", ...LONG);
  const local = (id, extra) => ({ id, object: "model", context_length: 131_072, supports_vision: true, reasoning_effort_levels: ["low", "medium", "high", "xhigh", "persistent"], ...extra });
  sandbox.model.models.push(local("Acme-30b-Tuned"), local("acme-30b-tuned"), local("local-coder"), local("local-fast"), local("local-audio", { context_length: 16_384 }), local("pc-7-glimmer"));
  // The daemon gives the same list to everyone who asks within ten seconds.
  await sleep(10_000);
  await page.ev("{ const now = Date.now; Date.now = () => now() + 6 * 60_000 }");
  await page.click("[data-model-picker-trigger]");
  await page.until(dialog);
  await page.type("second brand");
  check("a model that came out since is there without a reload", await page.until("document.querySelector('[data-model-option=\"brand-new-1\"]')"));
  // Two models can differ only in the last word.
  const cut = (on) => on.ev(`[...document.querySelectorAll('[data-model-option]')].flatMap((row) => [...row.querySelectorAll('.font-medium')]).filter((name) => name.scrollWidth > name.clientWidth + 1 || getComputedStyle(name).textOverflow === "ellipsis").map((name) => name.textContent)`);
  const search = async (on, words) => {
    await on.ev(`${dialog}.querySelector('input').select()`);
    await on.type(words);
    return on.until("document.querySelectorAll('[data-model-option]').length === 2");
  };
  check("a long name is there to its end", (await search(page, "second 2026-12-14")) && (await cut(page)).length === 0, await cut(page));
  if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/picker-long.jpg`);
  await page.key("Escape");
  await page.until(`!${dialog}`);
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));

  // The owner's machines, their own model and the favorites.
  const rows = `[...${dialog}.querySelectorAll('[data-model-row]')].map(row=>row.dataset.modelRow)`;
  await page.goto(at);
  await page.settled();
  await page.click("[data-model-picker-trigger]");
  await page.until(dialog);
  check("without favorites the picker opens on the provider in use", await page.ev(`!${dialog}.querySelector('[data-model-provider=favorites]') && ${dialog}.querySelector('[data-model-provider=second]').ariaPressed === 'true'`));
  await page.click("[data-model-provider='fleet-local']");
  check("the owner's machines offer what the router can run, and their own model once", await page.until(`JSON.stringify(${rows}) === '["local-auto","Acme-30b-Tuned","local-coder","local-fast","local-audio"]'`), await page.ev(rows));
  const own = `${dialog}.querySelector('[data-model-row="Acme-30b-Tuned"]')`;
  check("the own model has its name, its badge, its fist and its real size", await page.ev(`/ACME 30B Tuned/.test(${own}.innerText) && ${own}.querySelector('[data-own-model]').innerText === 'ACM' && !!${own}.querySelector('[data-own-mark]') && /131K|128K/.test(${own}.innerText)`), await page.ev(`${own}.innerText`));
  const bare = `[...${dialog}.querySelectorAll('[data-model-row],[data-model-provider]')].filter(e=>!e.querySelector('svg:not(.invisible):not([data-star]),[data-agent-logo],[data-provider-sign]')).map(e=>e.innerText)`;
  check("every model and provider has an icon", (await page.ev(bare)).length === 0, await page.ev(bare));
  await page.click("[data-model-star='Acme-30b-Tuned']");
  check("a star makes it a favorite, and the picker stays open", await page.until(`${dialog}.querySelector('[data-model-provider=favorites]') && ${own}.querySelector('[data-model-star]').ariaPressed === 'true' && ${dialog}.contains(document.activeElement)`));
  await page.type("second quick");
  await page.until(`${rows}.length === 1`);
  await page.key("Enter", "a");
  check("⌥↵ marks the row the arrow keys are on", await page.until(`${dialog}?.querySelector('[data-model-star="quick-1"]').ariaPressed === 'true'`));
  check("and says so", await page.until(`/quick-1 is a favorite now/.test(${dialog}.querySelector('footer').innerText)`), await page.ev(`${dialog}?.querySelector('footer').innerText`));
  await page.key("Escape");
  await page.until(`!${dialog}`);
  // The star shows before the daemon has answered.
  let saved, kept = false;
  for (let i = 0; i < 100 && !kept; i++) {
    if (i) await new Promise((go) => setTimeout(go, 50));
    saved = await sandbox.api("GET", "/api/favorite-models");
    kept = saved.favorite_models.map((one) => `${one.provider_id} ${one.model}`).join() === "fleet-local Acme-30b-Tuned,second quick-1";
  }
  check("the daemon keeps them, in the order they were marked", kept, saved);

  const other = await chrome.page(sandbox.base);
  await other.goto(at);
  await other.settled();
  await other.click("[data-model-picker-trigger]");
  check("another window opens on them, and says whose they are", await other.until(`JSON.stringify(${rows}) === '["Acme-30b-Tuned","quick-1"]' && /Local Cluster/.test(${own}.innerText)`), await other.ev(rows));
  await sandbox.api("PUT", "/api/favorite-models", { provider_id: "second", model: "brand-new-1", favorite: true });
  check("one that was marked elsewhere shows up at once", await other.until(`${rows}.length === 3`));
  await other.click("[data-model-star='quick-1']");
  check("one that loses its star stays in place, in case that was a slip", await other.until(`${dialog}.querySelector('[data-model-star="quick-1"]')?.ariaPressed === 'false'`));
  await other.key("ArrowRight");
  await other.key("ArrowLeft");
  check("and is gone when the list is opened again", await other.until(`JSON.stringify(${rows}) === '["Acme-30b-Tuned","brand-new-1"]'`), await other.ev(rows));
  await other.click("[data-model-option='Acme-30b-Tuned']");
  check("choosing it shows its badge and fist beside the box", await other.until(`!${dialog} && /ACME 30B Tuned/.test(${trigger}.ariaLabel) && ${trigger}.querySelector('[data-own-model]') && ${trigger}.querySelector('[data-own-mark]')`), await other.ev(`${trigger}.ariaLabel`));
  await other.click("textarea");
  await other.type("[[slow]] [[long]] build it");
  await other.key("Enter");
  check("it throws punches while it works", await other.until("document.querySelector('[data-work-rail-live] [data-own-mark][data-punching=true]')"));
  await other.until("document.querySelector('[data-work-rail-live]')?.innerText.includes('item 1')", 30_000);
  const asked = sandbox.model.requests.map((request) => request.model);
  check("the router is asked for it by its own name", asked.includes("Acme-30b-Tuned"), asked);

  // Its computers take a few chats at a time, so a turn can be silent for minutes.
  await other.goto(`/?project=${project.id}&thread=${threads[1].id}`);
  await other.settled();
  await other.click("[data-model-picker-trigger]");
  await other.until(dialog);
  await other.click("[data-model-option='Acme-30b-Tuned']");
  await other.click("textarea");
  await other.type("[[wait 26]] [[slow]] [[long]] build it");
  await other.key("Enter");
  const live = "document.querySelector('[data-work-rail-live]')";
  check("a turn that just began thinks", await other.until(`${live}?.innerText.includes('Thinking') && !${live}.querySelector('[data-work-rail-queued]')`));
  check("one that hears nothing for long says that it waits for its turn, and its fist rests", await other.until(`${live}.querySelector('[data-work-rail-queued]')?.innerText.includes('waiting for its turn') && !${live}.innerText.includes('Thinking') && !${live}.querySelector('[data-punching=true]')`, 24_000), await other.ev(`${live}?.innerText`));
  if (process.env.E2E_SHOTS) await other.shot(`${process.env.E2E_SHOTS}/queued.jpg`);
  check("and goes on when the answer comes", await other.until(`${live}.innerText.includes('item 1') && !${live}.querySelector('[data-work-rail-queued]')`, 12_000));

  check("nothing is logged as an error with favorites", page.errors.length + other.errors.length === 0, [...page.errors, ...other.errors].slice(0, 3));
  await other.close();
  await page.close();

  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(at);
  await phone.settled();
  const tops = await phone.ev(`(()=>{const row=${trigger}.closest('[data-composer-toolbar]');return [...new Set([...row.querySelectorAll('button')].filter(b=>b.offsetWidth).map(b=>Math.round(b.getBoundingClientRect().top)))]})()`);
  check("phone: the controls share one line", tops.length === 1, tops);
  await phone.click("[data-composer-more]");
  const items = await phone.ev("[...document.querySelectorAll('[data-more-item]')].map(b=>b.dataset.moreItem)");
  check("phone: the + menu has what the line has no room for", ["attach", "commands", "goal", "approvals"].every((id) => items.includes(id)), items);
  const approvals = "document.querySelector('[data-more-item=\"approvals\"]').innerText";
  const before = await phone.ev(approvals);
  await phone.click("[data-more-item='approvals']");
  check("phone: approvals switch without closing the menu", await phone.until(`${approvals} !== ${JSON.stringify(before)}`), before);
  await phone.click("[data-more-item='commands']");
  check("phone: commands open from the menu", await phone.until("document.querySelector('[data-slash-palette]')"));
  await phone.key("Escape");
  await phone.click("[data-model-picker-trigger]");
  await phone.until(dialog);
  await phone.settled();
  const box = await phone.ev(`(()=>{const b=${dialog}.getBoundingClientRect();return [b.left,b.top,innerWidth-b.right,innerHeight-b.bottom]})()`);
  check("phone: the picker fits the screen", box.every((gap) => gap >= 0), box);
  // A new thread has its message box in the middle of the page.
  await phone.goto(`/?project=${project.id}&thread=${threads[1].id}`);
  await phone.settled();
  await phone.click("[data-model-picker-trigger]");
  await phone.until(dialog);
  await phone.settled();
  const slid = await phone.ev(`(()=>{const d=${dialog},b=d.getBoundingClientRect();let by=0;for(let e=d.parentElement;e;e=e.parentElement)by+=Math.abs(e.scrollLeft);return [by,b.left,innerWidth-b.right]})()`);
  check("phone: a long name is there to its end", (await search(phone, "second 2026-12-14")) && (await cut(phone)).length === 0, await cut(phone));
  if (process.env.E2E_SHOTS) await phone.shot(`${process.env.E2E_SHOTS}/picker-long-phone.jpg`);
  check("phone: in a new thread it opens without moving the page sideways", slid[0] === 0 && slid[1] >= 0 && slid[2] >= 0, slid);
  check("phone: nothing is logged as an error", phone.errors.length === 0, phone.errors.slice(0, 3));
  await phone.close();
}
