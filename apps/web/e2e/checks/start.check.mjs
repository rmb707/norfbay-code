// Right after a start the agent programs haven't said yet what is left of their subscriptions. That takes them seconds,
// and nothing on the first screen waits for it or says something wrong meanwhile.
import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll, trainOwnModels } from "../helpers.mjs";

export const options = { projects: 2, threads: 2, messages: 2, router: true };

// The status doesn't come while `__status` is "held", then "without" the limits, then as it is. `__name` is what an agent calls the model.
// `trained` is a thread with a model that the owner trained.
const hold = (trained) => `(() => {
  const real = window.fetch;
  window.__status = "held";
  window.__name = "Swift 1";
  window.fetch = async (url, init) => {
    const path = new URL(url, location.href).pathname;
    // The limits of every plan, and who is signed in, come when the programs have answered. Some on this computer are signed out.
    while (["/api/usage/plans", "/api/coding-agents/signed-in"].includes(path) && window.__status !== "all") await new Promise((r) => setTimeout(r, 20));
    if (path !== "/api/status" && path !== "/api/workspace/tree") return real(url, init);
    while (path === "/api/status" && window.__status === "held") await new Promise((r) => setTimeout(r, 20));
    const body = await (await real(url, init)).json();
    body.model_names = { "mock-1": window.__name };
    for (const { threads } of body.nodes ?? []) for (const { thread } of threads) if (thread.id === "${trained}") thread.model = "acme-30b-tuned";
    // As if it were a subscription: what runs on this computer is always free.
    if (path === "/api/status") body.providers.find((it) => it.id === "mock").provider_tier = "frontier";
    if (path === "/api/status" && window.__status === "without") for (const limit of ["cluster", "provider_balances", "orchestrator_preview"]) delete body[limit];
    return Response.json(body);
  };
  new MutationObserver(() => { if (document.querySelector("nav")?.textContent.includes("mock-1")) window.__sawId = true; }).observe(document, { childList: true, subtree: true, characterData: true });
})()`;

export default async function ({ sandbox, chrome, check }) {
  const { api, home, projects } = sandbox;
  const { project, threads, dir } = projects[0];
  trainOwnModels(sandbox);
  const page = await chrome.page(sandbox.base);
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: hold(threads[1].id) });
  await page.send("Page.navigate", { url: `${sandbox.base}/?project=${project.id}&thread=${threads[0].id}` });
  const row = `document.querySelector('nav [data-thread-id="${threads[0].id}"]')`;
  check("the projects are listed before the status is there", await page.until(row, 10_000));
  check("with the names of their models from the start", (await page.ev(`${row}?.textContent.includes("Swift 1")`)) && !(await page.ev("window.__sawId")), await page.ev(`${row}?.textContent`));

  const trained = `document.querySelector('nav [data-thread-id="${threads[1].id}"]')?.textContent`;
  check("also one that the owner trained", (await page.ev(trained))?.includes("ACME 30B Tuned"), await page.ev(trained));

  await page.ev("window.__status = 'without'");
  const picker = "document.querySelector('[data-model-picker-trigger]')";
  check("the message box knows its model before the limits are there", await page.until(`${picker}?.ariaLabel === "Model: mock-1"`), await page.ev(`${picker}?.ariaLabel`));
  await page.click("[data-model-picker-trigger]");
  const wrong = /offline|signed out|can't be reached|doesn't say|no subscription|none is running|not reported/i;
  const says = () => page.ev("document.body.innerText");
  check("no provider is called signed out or offline", (await page.until("document.querySelector('[data-model-provider=fleet-local]')")) && !wrong.test(await says()), (await says()).match(wrong)?.[0]);
  await page.key("Escape");
  await page.click("[data-usage-horizon]");
  check("what is left is being looked up", await page.until("document.querySelector('[data-usage-popover]')?.innerText.includes('Checking')"), await page.ev("document.querySelector('[data-usage-popover]')?.innerText"));
  await page.key("Escape");
  await page.click("[data-open-telemetry]");
  const telemetry = "document.querySelector('[data-telemetry]')";
  check("the same where all of them are listed", (await page.until(`${telemetry}?.innerText.includes("Asking")`)) && !wrong.test(await page.ev(`${telemetry}.innerText`)), await page.ev(`${telemetry}?.innerText`));

  await page.ev("window.__name = 'Swift 2'");
  check("a name that arrives later is in the list", await page.until(`${row}.textContent.includes("Swift 2")`));
  check("and under the replies", await page.until("document.querySelector('[data-reply]')?.ariaLabel === 'Reply from Swift 2'"), await page.ev("document.querySelector('[data-reply]')?.ariaLabel"));
  await page.ev("window.__status = 'all'");
  check("the limits come by themselves", await page.until(`${telemetry}.innerText.includes("Updated") && !${telemetry}.innerText.includes("Asking")`), await page.ev(`${telemetry}?.innerText`));
  check("nothing went wrong on the page", page.errors.length === 0, page.errors);

  // A usage program of the person that takes its time.
  mkdirSync(join(home, ".local/bin"), { recursive: true });
  writeFileSync(join(home, ".local/bin/sub-usage"), `#!/bin/sh\ntouch "${join(home, "asked")}"\nexec sleep 10\n`);
  chmodSync(join(home, ".local/bin/sub-usage"), 0o755);
  const file = join(home, "settings.json");
  writeFileSync(file, JSON.stringify({ ...(existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : {}), usage_command: "~/.local/bin/sub-usage --json" }));
  await sandbox.restart("SIGTERM");
  const answered = [];
  const whole = api("GET", "/api/status").then((status) => (answered.push("whole"), status));
  const { cluster, providers } = await api("GET", "/api/status?at_once=true");
  check("the daemon says at once what it knows", answered.length === 0 && !cluster && providers.some(({ id }) => id === "mock"));
  mkdirSync(join(dir, "inside"));
  await api("POST", "/api/projects", { title: "Meanwhile", workspace_root: join(dir, "inside") });
  check("a project can be added meanwhile", answered.length === 0);
  check("and the whole status waits for the program", Boolean((await whole).cluster) && existsSync(join(home, "asked")));
  check("then both are the same", await poll(async () => (await api("GET", "/api/status?at_once=true")).cluster, 20_000));
}
