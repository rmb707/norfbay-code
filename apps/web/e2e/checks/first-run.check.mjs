// A person who has never used NB Code gets from the first screen to a reply, and can leave setup at any point.
import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 0, messages: 0, onboarded: false };

export default async function ({ sandbox, chrome, check }) {
  const shop = join(sandbox.home, "Projects", "shop");
  mkdirSync(shop, { recursive: true });
  writeFileSync(join(shop, "README.md"), "# Shop\n");
  for (const args of [["init", "-qb", "main"], ["add", "."]]) execFileSync("git", ["-C", shop, ...args]);

  // NB Code looks here first, when the folder is there as it starts. This one says that it is older.
  const git = join(sandbox.home, ".local/bin/git");
  mkdirSync(join(git, ".."), { recursive: true });
  writeFileSync(git, "#!/bin/sh\necho 'git version 2.34.1'\n", { mode: 0o755 });
  await sandbox.restart();

  const page = await chrome.page(sandbox.base);
  const next = () => page.click("[data-onboarding-next]");
  const pick = (title) => page.ev(`[...document.querySelectorAll('[data-onboarding] label')].find((l) => l.innerText.startsWith(${JSON.stringify(title)}))?.click()`);

  await page.goto("/");
  check("setup opens on the first run", await page.until("document.querySelector('[data-onboarding=agent] [role=radiogroup] input')", 15_000));
  await pick("Mock model");
  await next();
  check("projects on this computer are found", await page.until("document.querySelector('[data-onboarding=project]')?.innerText.includes('shop')"));
  check("a Git that is too old is named, with the one that is needed", await page.ev("document.querySelector('[data-onboarding=project]').innerText.includes('This computer has Git 2.34.1, and NB Code needs 2.38 or newer.')"));
  rmSync(git);

  await pick("Another folder");
  const inList = (name) => `[...document.querySelectorAll('[data-onboarding] [data-folder-list] button')].find((b) => b.innerText.trim() === '${name}')`;
  check("folders can be picked from a list", await page.until(inList("Projects")));
  await page.ev(`${inList("Projects")}.click()`);
  check("and the ones inside them", await page.until(inList("shop")) && await page.ev("document.querySelector('[data-onboarding] [aria-label=\"Folder path\"]').value.endsWith('/Projects')"));
  await page.ev("document.querySelector('[data-onboarding] [aria-label=\"Folder path\"]').select()");
  await page.until("document.activeElement.matches('[data-onboarding] input:not([type=radio])')");
  await page.type("~/nowhere/at-all");
  await next();
  check("a wrong path is explained and setup stays open", await page.until("document.querySelector('[data-onboarding] [role=alert]')?.innerText.length > 5"));

  await pick("shop");
  await next();
  check("the project opens with a first message ready", await page.until("!document.querySelector('[data-onboarding]') && document.querySelector('.nb-composer-input')?.value.includes('Explain what this project does')", 10_000));
  await page.click(".nb-composer-input");
  await page.key("Enter");
  check("the first reply arrives", await page.until("document.querySelector('[data-timeline-scroll]')?.innerText.includes('Here is the plan')", 15_000));

  const [project] = (await sandbox.api("GET", "/api/projects")).projects;
  check("the project uses the chosen agent and asks first", project.default_provider === "mock" && project.default_model === "mock-1" && project.autonomy_policy === "propose", project);

  const again = await sandbox.api("POST", "/api/projects", { title: "Other name", workspace_root: "~/Projects/shop", default_provider: "codex" });
  check("adding the folder again keeps the project as it is", again.project.id === project.id && again.project.title === "shop" && again.project.default_provider === "mock", again.project);

  await page.goto("/");
  await page.settled();
  check("setup does not come back", !(await page.ev("!!document.querySelector('[data-onboarding]')")));

  await sandbox.api("POST", "/api/settings/onboarding", { completed: false });
  await page.goto("/");
  await page.until("document.querySelector('[data-onboarding=agent] [role=radiogroup] input')", 15_000);
  await pick("Mock model");
  await next();
  await page.until("document.querySelector('[data-onboarding=project]')?.innerText.includes('shop')");
  await pick("shop");
  await next();
  check("setup for a project that has a thread has its first message ready too, apart from that thread", await page.until("!document.querySelector('[data-onboarding]') && document.querySelector('.nb-composer-input')?.value.includes('Explain what this project does') && !location.search.includes('thread=') && !document.querySelector('[data-timeline-item-id]')", 10_000), await page.ev("location.search + ' ' + document.querySelector('.nb-composer-input')?.value"));
  await sandbox.api("POST", "/api/settings/onboarding", { completed: true });

  await sandbox.api("POST", "/api/settings/onboarding", { completed: false });
  await page.goto("/");
  await page.until("document.querySelector('[data-onboarding] input')", 15_000);
  await page.key("Escape");
  check("Escape leaves setup", await page.until("!document.querySelector('[data-onboarding]')"));

  for (const { id, provider_tier } of (await sandbox.api("GET", "/api/providers")).providers) if (provider_tier !== "orchestrator") await sandbox.api("DELETE", `/api/settings/providers/${id}`);
  const { thread } = await sandbox.api("POST", `/api/projects/${project.id}/threads`, { title: "No agent", provider_id: "frontier-orchestrator", model: "auto" });
  await page.goto(`/?thread=${thread.id}`);
  await page.settled();
  await page.click(".nb-composer-input");
  await page.type("Hello");
  await page.key("Enter");
  const setUp = "[...document.querySelectorAll('button')].find((b) => b.innerText === 'Set up an agent')";
  check("without an agent a message says so", await page.until(`${setUp} && document.body.innerText.includes('no agent is ready')`));
  await page.ev(`${setUp}.click()`);
  check("and setup is one click away", await page.until("document.querySelector('[data-onboarding=agent]')"));
  await page.key("Escape");
  await page.until("!document.querySelector('[data-onboarding]')");

  await page.ev("history.replaceState(null, '', '/'); localStorage.clear()");
  await sandbox.api("DELETE", `/api/projects/${project.id}`);
  await sandbox.api("POST", "/api/settings/providers", { display_name: "Office server", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${sandbox.port + 1}/v1`, default_model: "mock-1", allowed_models: [], provider_tier: "local", is_open_weight: true });
  await page.goto("/");
  check("without a project a question can be asked", await page.until("document.querySelector('[data-ask-without-project]')", 10_000));
  await page.click("[data-ask-without-project]");
  await page.until("document.querySelector('.nb-composer-input')");
  await page.click(".nb-composer-input");
  await page.type("What is a closure?");
  await page.key("Enter");
  check("and the model that is set up answers it", await page.until("document.querySelector('[data-timeline-scroll]')?.innerText.includes('Here is the plan')", 15_000), await page.ev("document.body.innerText.slice(-300)"));

  await page.until("!document.querySelector('[data-stop-turn-btn]')");
  await page.click(".nb-composer-input");
  await page.type('[[tool run_shell {"command":"git push origin main"}]]');
  await page.key("Enter");
  await page.until("document.querySelector('[data-approve-resume]')", 15_000);
  const card = await page.ev("document.querySelector('[data-inline-approval-card]').innerText");
  check("the first approval is in plain words", card.includes("git push origin main") && !/run_shell|`/.test(card), card);
  await page.click("[data-approve-resume]");
  check("and so is the answer to it", await page.until("document.querySelector('[data-timeline-scroll]')?.innerText.includes('You approved: run git push origin main')", 10_000) && !(await page.ev("document.body.innerText.includes('call_digest')")), await page.ev("document.querySelector('[data-timeline-scroll]')?.innerText.slice(-400)"));
  await page.until("!document.querySelector('[data-stop-turn-btn]')", 15_000);

  const { thread: undecided } = await sandbox.api("POST", "/api/projects/no-project/threads", { title: "Undecided", provider_id: "frontier-orchestrator", model: "auto" });
  await page.goto(`/?thread=${undecided.id}`);
  await page.settled();
  await page.click(".nb-composer-input");
  await page.type("Hello");
  await page.key("Enter");
  const choose = "[...document.querySelectorAll('button')].find((b) => b.innerText === 'Choose a model')";
  check("when nothing can be chosen for the person, they can choose", await page.until(choose), await page.ev("document.body.innerText.slice(-300)"));

  check("nothing is logged as an error", page.errors.filter((e) => !e.includes("400")).length === 0, page.errors.slice(0, 3));
}
