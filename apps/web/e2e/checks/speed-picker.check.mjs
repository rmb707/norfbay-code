// A subscription can list different service tiers on each model, even with the same effort options.
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 3, opensPages: false };

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home } = sandbox;
  const [{ project, threads }] = sandbox.projects;
  const bin = join(home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  const fast = { id: "priority", name: "Fast", description: "2x speed, increased usage" };
  const ultra = { id: "ultrafast", name: "Ultrafast", description: "Extra usage credits", costs_extra: true };
  const models = [
    { slug: "gpt-6.3-astra", service_tiers: [fast], supported_reasoning_levels: [{ effort: "high" }] },
    { slug: "gpt-6.2-astra", service_tiers: [fast, ultra] },
    { slug: "nova-standard", service_tiers: [] },
  ];
  writeFileSync(join(bin, "codex"), `#!/bin/sh
case "$1" in
  debug) printf '%s\\n' '${JSON.stringify({models})}' ;;
  login) echo 'Logged in using ChatGPT' >&2 ;;
  --version) echo codex-cli 0.180.0 ;;
  *) exit 1 ;;
esac
`, {mode: 0o755});
  const provider = "team-codex";
  await api("POST", "/api/settings/providers", {
    id: provider, display_name: "Team Codex", driver: "codex_cli", enabled: true,
    default_model: models[0].slug, allowed_models: models.map(m => m.slug),
  });
  await api("POST", "/api/settings/providers", {
    id: "other-plan", display_name: "Other plan", driver: "codex_cli", enabled: true,
    default_model: models[1].slug, allowed_models: [models[1].slug],
  });
  const catalog = (await api("GET", `/api/providers/${provider}/models`)).models;
  check("the subscription keeps its own tier IDs and prices",
    catalog.find(m => m.id === models[0].slug)?.speeds?.[0]?.id === "priority" &&
    catalog.find(m => m.id === models[1].slug)?.speeds?.[1]?.costs_extra === true);
  const dialog = "[data-model-picker-dialog]";
  const speed = dialog + " [data-speed-part]";
  for (const [i, size] of ["desktop", "phone"].entries()) {
    const id = threads[i].id;
    const state = async () => (await api("GET", `/api/threads/${id}/state`)).thread;
    await api("PATCH", `/api/threads/${id}`, { provider_id: provider, model: models[0].slug, effort:"high" });
    const page = await chrome.page(base, size);
    const url = `/?project=${project.id}&thread=${id}`;
    await page.goto(url);
    const open = async () => {
      await page.click("[data-model-picker-trigger]");
      await page.until(`document.querySelector('${dialog} [data-model-option="nova-standard"]')`);
    };
    const choices = `[...document.querySelectorAll('${speed} [data-speed-option]')].map(e=>e.dataset.speedOption).join()`;
    await open();
    const ready = await page.until(`${choices} === 'usual,priority'`, 3000);
    check(size + ": Codex Fast is visible without opening Effort", ready, await page.ev(choices));
    if (!ready) { await page.close(); continue; }
    check(size + ": no costlier tier is preselected", await page.ev(
      `document.querySelector('${speed} [data-speed-option=usual]')?.ariaChecked === 'true'`));
    check(size + ": the provider usage warning is visible before selection", await page.ev(
      `document.querySelector('${speed}').innerText.includes('increased usage')`));
    await page.click(speed + " [data-speed-option=priority]");
    check(size + ": speed changes without changing effort", await poll(async () => {
      const t = await state();
      return t.speed === "priority" && t.effort === "high";
    }));
    await page.goto(url);
    await open();
    check(size + ": reloading keeps Fast", await page.until(
      `document.querySelector('${speed} [data-speed-option=priority]')?.ariaChecked === 'true'`));
    await page.click('[data-model-option="gpt-6.2-astra"]');
    await open();
    check(size + ": a different model has its own speeds", await page.until(`${choices} === 'usual,priority,ultrafast'`));
    check(size + ": buttons fit the screen", await page.ev(
      `[...document.querySelectorAll('${speed} button')].every(e=>{const r=e.getBoundingClientRect();return r.width>0&&r.left>=0&&r.top>=0&&r.right<=innerWidth&&r.bottom<=innerHeight})`));
    check(size + ": there is room to browse while choosing a speed",await page.ev(
      `document.querySelector('#nb-model-list').clientHeight >= 130`));
    check(size + ": extra charges are shown before choosing",await page.until(
      `document.querySelector('[data-speed-cost]')?.innerText.includes("Ultrafast")`));
    if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "speed-" + size + ".jpg"));
    await page.click(speed + " [data-speed-option=ultrafast]");
    check(size + ": the explicit paid choice sticks to its model",await poll(async () => (await state()).speed === "ultrafast"));
    await page.click("[data-model-provider=other-plan]");
    await page.click('[data-model-option="gpt-6.2-astra"]');
    check(size + ": changing subscriptions clears a paid tier even for the same model",await poll(async () => {
      const t = await state();
      return t.provider_id === "other-plan" && t.speed === "";
    }));
    await open();
    await page.click(speed + " [data-speed-option=priority]");
    check(size + ": the second subscription can select Fast", await poll(async () => (await state()).speed === "priority"));
    await page.click(speed + " [data-speed-option=usual]");
    check(size + ": selecting Usual clears speed", await poll(async () => (await state()).speed === ""));
    await page.click(speed + " [data-speed-option=priority]");
    check(size + ": Fast can be selected again", await poll(async () => (await state()).speed === "priority"));
    await page.click('[data-model-option="nova-standard"]');
    await open();
    check(size + ": unsupported speeds disappear and clear", !await page.ev(choices) && (await state()).speed === "");
    check(size + ": no page errors", !page.errors.length, page.errors);
    await page.close();
  }
}
