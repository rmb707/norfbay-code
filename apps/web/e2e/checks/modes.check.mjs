// How fast a model runs and what its agent may do: chosen in the message box, kept with the thread, and really sent.
import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 3, messages: 2 };

/** An older Codex as far as NB Code sees it: its models with their speeds, and a reply. It writes down how it was started. */
const codex = (log) => `#!/bin/bash
[ "$1" = app-server ] && exit 2
[ "$1" = --version ] && { echo codex-cli 0.46.0; exit; }
[ "$1 $2" = "login status" ] && { echo 'Logged in using ChatGPT' >&2; exit; }
[ "$1 $2" = "debug models" ] && { echo '${JSON.stringify({
  models: [
    { slug: "gpt-nova-9", display_name: "GPT Nova 9", context_window: 500000, supported_reasoning_levels: [{ effort: "low" }, { effort: "high" }], service_tiers: [{ id: "priority", name: "Fast", description: "1.5x speed, increased usage" }, { id: "ultrafast", name: "Ultrafast", description: "The fastest replies" }] },
    { slug: "gpt-nova-mini", display_name: "GPT Nova Mini", context_window: 500000, supported_reasoning_levels: [{ effort: "low" }, { effort: "high" }] },
  ],
})}'; exit; }
printf '%s\\n' "$@" >> ${log}
cat >> ${log}
echo '{"type":"thread.started","thread_id":"s1"}'
echo '{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"1. Rename the page\\n2. Check the links"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":5}}'
`;

/** Runs in the page: both models have both speeds, and the fastest one costs extra. */
function costly() {
  const real = window.fetch;
  window.fetch = async (url, init) => {
    const answer = await real(url, init);
    if (!String(url).endsWith("/api/providers/codex/models")) return answer;
    const body = await answer.json();
    const speeds = body.models.find((one) => one.speeds?.length)?.speeds.map((one) => ({ ...one, costs_extra: one.id === "ultrafast" }));
    return Response.json({ ...body, models: body.models.map((one) => ({ ...one, speeds })) });
  };
}

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, projects } = sandbox;
  const { threads, project } = projects[0];
  const bin = join(home, ".local/bin");
  const log = join(home, "codex.log");
  mkdirSync(bin, { recursive: true });
  writeFileSync(join(bin, "codex"), codex(log));
  chmodSync(join(bin, "codex"), 0o755);
  // Saving a provider makes NB Code look for the installed CLIs again.
  await api("POST", "/api/settings/providers", { id: "mock", display_name: "Mock model", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${sandbox.port + 1}/v1`, default_model: "mock-1", allowed_models: ["mock-1"] });
  const [thread, other] = threads;
  await api("PATCH", `/api/threads/${thread.id}`, { provider_id: "codex", model: "gpt-nova-9", effort: "high" });
  const now = async () => (({ mode, speed, model }) => ({ mode, speed, model }))((await api("GET", `/api/threads/${thread.id}/state`)).thread);
  const sent = () => (existsSync(log) ? readFileSync(log, "utf8") : "");
  const until = (test) => poll(test);

  const page = await chrome.page(base);
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  await page.settled();

  await page.click("[data-effort-control]");
  const speeds = "[...document.querySelectorAll('[data-speed-option]')].map((e) => e.innerText.trim())";
  check("the model's own speeds are offered", await page.until(`${speeds}.join() === "Usual,Fast,Ultrafast"`), await page.ev(speeds));
  check("the usual speed is on until the person chooses", await page.ev("document.querySelector('[data-speed-option=usual]').ariaChecked === 'true'"));
  await page.click("[data-speed-option=ultrafast]");
  check("the message box shows a faster speed", await page.until("document.querySelector('[data-speed-on]')?.dataset.speedOn === 'ultrafast'"));
  check("it is saved with the thread", await until(async () => (await now()).speed === "ultrafast"), await now());
  await page.key("Escape");

  await page.click("[data-mode-control]");
  await page.click("[data-mode-option=plan]");
  check("the thread plans", await until(async () => (await now()).mode === "plan"), await now());
  check("the message box says so", await page.until("document.querySelector('[data-mode-control]').dataset.modeControl === 'plan' && document.querySelector('.nb-composer-input').placeholder.startsWith('What should be planned')"));
  await page.click(".nb-composer-input");
  await page.type("Rename the about page");
  await page.key("Enter");
  check("Codex gets the speed, and can't change a file", (await until(() => sent().includes("Rename the about page"))) && sent().includes('service_tier="ultrafast"') && sent().includes('sandbox_mode="read-only"'), sent());
  check("it is told to plan", sent().includes("[Plan mode."));
  check("the instructions stay out of the conversation", !(await page.ev("document.querySelector('[data-timeline-scroll]').innerText.includes('Plan mode')")));
  check("a finished plan can be started from the message box", await page.until("document.querySelector('[data-start-building]')"));

  writeFileSync(log, "");
  await page.click(".nb-composer-input");
  await page.type("Keep the old address working");
  await page.click("[data-start-building]");
  check("starting it goes back to building, with what was typed", (await until(() => sent().includes("Go ahead with the plan.") && sent().includes("Keep the old address working"))) && !sent().includes("read-only") && !sent().includes("[Plan mode."), sent());
  check("the thread builds again", (await now()).mode === "build", await now());
  check("the row is gone and the box is empty", await page.until("!document.querySelector('[data-plan-ready]') && document.querySelector('.nb-composer-input').value === ''"));

  await page.click("[data-model-picker-trigger]");
  await page.until("document.querySelector('[data-model-option=\"gpt-nova-mini\"]')");
  check("the picker marks the models that have faster speeds", await page.ev("[...document.querySelectorAll('[data-model-option]')].filter((e) => e.querySelector('[aria-label=\"Has faster speeds\"]')).map((e) => e.dataset.modelOption).join() === 'gpt-nova-9'"));
  await page.click("[data-model-option='gpt-nova-mini']");
  check("a model without that speed runs at the usual one", await until(async () => JSON.stringify(await now()) === JSON.stringify({ mode: "build", speed: "", model: "gpt-nova-mini" })), await now());
  await page.click("[data-effort-control]");
  check("and offers no speeds", await page.until("document.querySelector('[data-effort-popover]') && !document.querySelector('[data-speed-part]')"));
  await page.key("Escape");

  // /plan is for one message.
  await page.goto(`/?project=${project.id}&thread=${other.id}`);
  await page.settled();
  await page.click(".nb-composer-input");
  await page.type("/plan the footer ");
  await page.key("Enter");
  check("/plan plans once, in a thread that builds", (await until(() => sandbox.model.requests.some((r) => JSON.stringify(r).includes("[Plan mode.")))) && (await api("GET", `/api/threads/${other.id}/state`)).thread.mode === "build");
  check("its plan can be started as well", await page.until("document.querySelector('[data-start-building]')"));
  await page.click("[data-mode-control]");
  await page.click("[data-mode-option=plan]");
  await page.goto(`/?project=${project.id}&thread=${threads[2].id}`);
  await page.settled();
  await page.click("[data-mode-control]");
  await page.click("[data-mode-option=plan]");
  await page.until("document.querySelector('[data-mode-control=plan]')");
  check("an ordinary reply isn't taken for a plan", !(await page.ev("!!document.querySelector('[data-plan-ready]')")));
  await page.close();

  // Try again with another model, here with one speed that costs extra.
  await api("PATCH", `/api/threads/${thread.id}`, { provider_id: "codex", model: "gpt-nova-9", effort: "high", speed: "ultrafast" });
  const again = await chrome.page(base);
  await again.send("Page.addScriptToEvaluateOnNewDocument", { source: `(${costly})()` });
  await again.goto(`/?project=${project.id}&thread=${thread.id}`);
  await again.settled();
  const dialog = "document.querySelector('[role=dialog][aria-label=\"Try again with another model\"]')";
  const choose = async (label, value) => {
    await again.until(`[...${dialog}.querySelectorAll('[aria-label=${label}] option')].some((o) => o.value === '${value}')`);
    await again.ev(`(() => { const s = ${dialog}.querySelector('[aria-label=${label}]'); Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(s, '${value}'); s.dispatchEvent(new Event('change', { bubbles: true })); })()`);
  };
  const speedOn = `${dialog}.querySelector('[data-speed-option][aria-checked=true]')?.dataset.speedOption`;
  await again.ev("[...document.querySelectorAll('[data-assistant-other-model]')].at(-1).click()");
  check("trying again starts from the thread's own speed", await again.until(`${dialog} && ${speedOn} === 'ultrafast'`));
  await choose("Model", "gpt-nova-mini");
  check("another model never keeps one that costs extra", await again.until(`${speedOn} === 'usual'`), await again.ev(speedOn));
  await choose("Provider", "mock");
  check("a model without levels or speeds shows neither", await again.until(`!${dialog}.querySelector('[aria-label=Effort]') && !${dialog}.querySelector('[data-speed-part]')`), await again.ev(`${dialog}.innerText`));
  await choose("Provider", "codex");
  await choose("Model", "gpt-nova-9");
  await again.until(`${speedOn} === 'usual'`);
  await again.click("[role=dialog] [data-speed-option=priority]");
  await choose("Model", "gpt-nova-mini");
  check("one without extra cost stays", await again.until(`${dialog}.querySelector('[aria-label=Model]').value === 'gpt-nova-mini' && ${speedOn} === 'priority'`), await again.ev(speedOn));
  writeFileSync(log, "");
  await again.click("[data-try-again-confirm]");
  check("the message is sent again with that model and speed", (await until(() => sent().includes("Go ahead with the plan."))) && sent().includes("gpt-nova-mini") && sent().includes('service_tier="priority"'), sent());
  check("and the thread goes on with them", JSON.stringify(await now()) === JSON.stringify({ mode: "build", speed: "priority", model: "gpt-nova-mini" }), await now());
  await again.close();

  const phone = await chrome.page(base, "phone");
  await phone.goto(`/?project=${project.id}&thread=${thread.id}`);
  await phone.settled();
  await phone.click("[data-composer-more]");
  await phone.click("[data-more-item=mode]");
  await phone.click("[data-more-choice=Ask]");
  check("on a phone the + menu has the mode", await until(async () => (await now()).mode === "ask"), await now());
  check("and a mode that is on stays in sight", await phone.until("document.querySelector('[data-mode-control=ask]')?.getBoundingClientRect().width > 0"));
  // The narrowest a message box gets: a mode, a draft to send, and a model that thinks at a level of its own.
  await phone.click(".nb-composer-input");
  await phone.type("Which pages use the header?");
  for (const width of [360, 390]) {
    await phone.send("Emulation.setDeviceMetricsOverride", { width, height: 844, deviceScaleFactor: 2, mobile: true });
    await phone.settled();
    const row = await phone.ev(`(() => { const name = document.querySelector("[data-fit-name]").getBoundingClientRect(); return { name: [name.left, name.right], buttons: [...document.querySelectorAll("[data-composer-toolbar] button")].filter((e) => e.offsetWidth > 0).map((e) => { const r = e.getBoundingClientRect(); return [r.left, r.right]; }) }; })()`);
    const over = row.buttons.some(([left], i) => i > 0 && left + 4 < (i === 2 ? row.name[1] : row.buttons[i - 1][1]));
    check(`nothing in the message box covers anything at ${width} pixels`, row.name[1] - row.name[0] >= 40 && !over && row.buttons.at(-1)[1] <= width, row);
  }
  await phone.close();
}
