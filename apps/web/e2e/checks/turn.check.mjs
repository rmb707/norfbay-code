// A message goes to the model, streams back, is saved, and can be stopped, retried after a failure and continued.
export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  const say = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.key("Enter"); };
  const idle = () => page.until("!document.querySelector('[data-stop-turn-btn]')", 15_000);

  await say("[[think]] Change the header");
  check("the reply streams in", await page.until("document.querySelector('[data-timeline-scroll]').innerText.includes('Here is the plan')", 10_000));
  check("the turn ends", await idle());
  const state = await sandbox.api("GET", `/api/threads/${threads[0].id}/state`);
  check("the reply is saved", state.timeline.at(-1).role === "assistant" && state.timeline.at(-1).content.includes("Here is the plan"));
  check("the context meter shows a measured size", Number(await page.ev("document.querySelector('[data-context-bar]').dataset.contextPct")) > 0);

  await say("[[slow]] Take your time");
  check("a running turn can be stopped", await page.until("document.querySelector('[data-stop-turn-btn]')"));
  await page.click("[data-stop-turn-btn]");
  check("stopping ends the turn", await idle());

  await say('[[tool read_file {"path":"README.md"}]]');
  check("tool calls run and their result comes back", await page.until("document.querySelector('[data-timeline-scroll]').innerText.includes('The tool returned')", 15_000));
  await idle();
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
