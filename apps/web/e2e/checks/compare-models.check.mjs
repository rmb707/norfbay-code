import { writeFileSync } from "node:fs";
import { join } from "node:path";

/** Giving one job to several models: three ways to get there, and each works beside the others. */
export default async function ({ sandbox, chrome, check }) {
  const { api, base, port, projects } = sandbox;
  const { project, threads } = projects[0];
  await api("POST", "/api/settings/providers", {
    id: "mock", display_name: "Mock model", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${port + 1}/v1`, default_model: "mock-1", allowed_models: ["mock-1", "mock-2"],
  });
  const page = await chrome.page(base);
  const empty = threads.at(-1);
  const dialog = "[data-compare-models]";
  const prompt = "document.querySelector('[data-compare-prompt]')?.value";
  const opens = () => page.until(`document.querySelector('${dialog}')`);
  const closed = async () => { await page.key("Escape"); return page.until(`!document.querySelector('${dialog}')`); };
  await page.goto(`/?project=${project.id}&thread=${empty.id}`);

  await page.click("[data-composer-more]");
  await page.click("[data-more-item=compare]");
  check("the + menu opens it without a message", await opens());
  check("and it can't be sent without a job", await page.ev("document.querySelector('[data-compare-send]').disabled && document.activeElement?.matches('[data-compare-prompt]')"));
  await page.settled();
  if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/compare-models.jpg`);
  check("Escape closes it", await closed());

  await page.key("k", process.platform === "darwin" ? "m" : "c");
  await page.type("compare models");
  await page.until("/Give one job to up to four/.test(document.body.innerText)");
  await page.key("Enter");
  check("the command palette opens it", await opens());
  await closed();

  await page.click(".nb-composer-input");
  await page.type("/compare Make the header smaller");
  await page.key("Enter");
  check("/compare takes the job along", (await opens()) && (await page.ev(prompt)) === "Make the header smaller", await page.ev(prompt));
  // Agents that are signed out, as all are here, can't answer. Which ones are is known after a moment.
  const rows = "[...document.querySelectorAll('[data-compare-row]')].map((row) => [...row.querySelectorAll('select')].slice(0, 2).map((s) => s.value).join('/')).join()";
  check("the second model is another one that can answer", await page.until(`/^mock\\/mock-1,mock\\/(?!mock-1$)/.test(${rows})`, 15_000), await page.ev(rows));
  const before = (await api("GET", `/api/projects/${project.id}/threads`)).threads.length;
  await page.click("[data-compare-send]");
  check("two models work, each in a thread of its own", await page.until(`!document.querySelector('${dialog}')`, 20_000)
    && (await api("GET", `/api/projects/${project.id}/threads`)).threads.length === before + 2);
  check("side by side", await page.until("document.querySelector('[data-split-view=\"2\"]') && document.querySelectorAll('[data-split-frame]').length === 1"));
  if (process.env.E2E_SHOTS) { await page.settled(); await page.shot(`${process.env.E2E_SHOTS}/compare-running.jpg`); }
  check("and the message box is empty again", await page.ev("[...document.querySelectorAll('.nb-composer-input')].every((box) => !box.value)"));

  // The copy began with the two changed files of the project folder. This is a third one, which only it has.
  const own = await page.ev("new URLSearchParams(location.search).get('thread')");
  const { thread } = await api("GET", `/api/threads/${own}/state`);
  writeFileSync(join(thread.worktree_path, "only-here.txt"), "one\n");
  await page.goto(`/?project=${project.id}&thread=${own}`);
  check("a thread with its own copy counts the changes there", await page.until("/^3 files\\b/.test(document.querySelector('[data-composer-diff-strip]')?.innerText)"), await page.ev("document.querySelector('[data-composer-diff-strip]')?.innerText"));

  const { thread: fresh } = await api("POST", `/api/projects/${project.id}/threads`, { kind: "task", title: "Log", provider_id: "mock", model: "mock-1", effort: "high" });
  await page.goto(`/?project=${project.id}&thread=${fresh.id}`);
  await page.click(".nb-composer-input");
  await page.ev(`(() => { const data = new DataTransfer(); data.setData("text/plain", "pasted line\\n".repeat(60)); document.activeElement.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true })); })()`);
  await page.type("Explain this log");
  await page.click("[data-composer-more]");
  await page.click("[data-more-item=compare]");
  await opens();
  check("what is attached to the message goes into the job", /^Explain this log[^]*pasted line/.test(await page.ev(prompt)), await page.ev(prompt));
}
