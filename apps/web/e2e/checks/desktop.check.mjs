// The message box, the places to delete things, and the first paint, on a computer.
import { existsSync } from "node:fs";
import { join } from "node:path";

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const [thread] = threads;
  const empty = sandbox.projects[1].threads.at(-1).id;
  const at = (id) => `/?project=${id === empty ? sandbox.projects[1].project.id : project.id}&thread=${id}`;
  const box = "document.querySelector('[data-composer-shell] textarea')";

  const page = await chrome.page(sandbox.base);
  await page.goto(at(thread.id));
  await page.settled();

  const shown = await page.ev("document.querySelector('[data-timeline-scroll]').innerText");
  check("an old message says which day it is from", /Jan 5/.test(shown), shown.slice(0, 160));

  // Headings that the reply answers itself are not questions for the person.
  const reply = "### Why did the test fail?\nThe port was taken.\n\n### What changed?\nIt now picks a free one.\n\nShould I push the fix?";
  await sandbox.api("POST", `/api/threads/${threads.at(-1).id}/send`, { content: `[[say ${reply}]]` });
  await page.goto(at(threads.at(-1).id));
  const card = "document.querySelector('[data-question]')?.innerText ?? ''";
  await page.until(`(${card}).includes('Should I push the fix?')`, 8000);
  const asks = await page.ev(card);
  check("only what is still open is asked", asks.includes("Should I push the fix?") && !asks.includes("Why did the test"), asks);

  for (const size of ["desktop", "laptop"]) {
    const view = await chrome.page(sandbox.base, size);
    for (const [place, id] of [["a thread", threads[2].id], ["a new thread", empty]]) {
      await view.goto(at(id));
      await view.settled();
      for (const [name, button, popover] of [["context", "[data-context-bar]", "[data-context-popover]"], ["usage", "[data-usage-horizon]", "[data-usage-popover]"]]) {
        if (!(await view.ev(`!!document.querySelector('${button}')`))) continue;
        await view.click(button);
        await view.until(`document.querySelector('${popover}')`);
        const [bottom, top, input] = await view.ev(`(()=>{const p=document.querySelector('${popover}').getBoundingClientRect();return [p.bottom,p.top,${box}.getBoundingClientRect().top]})()`);
        check(`${size}, ${place}: the ${name} details leave the message in view`, bottom <= input && top >= 0, { bottom, top, input });
        await view.key("Escape");
      }
    }
    await view.close();
  }

  await page.goto(at(threads[2].id));
  await page.settled();
  await page.click(".nb-composer-input");
  await page.type("/usr/bin");
  check("a path doesn't open the command list", await page.ev("!document.querySelector('[data-slash-palette]')"));
  for (let i = 0; i < 6; i++) await page.key("Backspace");
  check("a slash does", await page.until("document.querySelector('[data-slash-palette]')"));

  // /clear starts over: in a thread that is a new thread, not a message to the model.
  await page.goto(at(threads[3].id));
  await page.settled();
  await page.click(".nb-composer-input");
  await page.type("/clear");
  await page.until("document.querySelector('[data-slash-item=clear]')");
  await page.key("Enter");
  check("/clear opens a new thread", await page.until(`!location.search.includes('${threads[3].id}') && location.search.includes('thread=')`), await page.ev("location.search"));

  // Deleting for good: an archived thread, then a hidden project.
  const [old, kept] = sandbox.projects[2].threads;
  const gone = sandbox.projects[3].project;
  await sandbox.api("PATCH", `/api/threads/${old.id}`, { status: "archived" });
  await sandbox.api("POST", `/api/projects/${gone.id}/archive`, { archived: true });
  await page.goto(`/?project=${sandbox.projects[2].project.id}&thread=${kept.id}`);
  await page.settled();
  // The button shows while the pointer is on the row.
  await page.ev(`document.querySelector('[data-project-menu-btn="${sandbox.projects[2].project.id}"]').click()`);
  await page.until("document.querySelector('[data-show-archived]')");
  await page.click("[data-show-archived]");
  await page.until(`document.querySelector('[data-delete-archived="${old.id}"]')`);
  await page.click(`[data-delete-archived="${old.id}"]`);
  await page.until("document.querySelector('[role=dialog] [data-deletion-contents]')");
  check("deleting a thread names it and says that files stay", await page.until(`(t=>t.includes(${JSON.stringify(old.title)}) && t.includes("files in your project stay"))(document.querySelector('[role=dialog]').innerText)`), await page.ev("document.querySelector('[role=dialog]').innerText"));
  await page.key("Escape");
  const saved = async () => (await sandbox.api("GET", `/api/projects/${sandbox.projects[2].project.id}/threads?status=archived`)).threads.some((t) => t.id === old.id);
  check("Escape keeps it", (await saved()) && (await page.ev(`!document.querySelector('[role=dialog]') && !!document.querySelector('[data-delete-archived="${old.id}"]')`)));
  await page.click(`[data-delete-archived="${old.id}"]`);
  await page.click("[data-delete-thread-confirm]");
  check("the thread is gone", (await page.until(`!document.querySelector('[data-delete-archived="${old.id}"]') && !document.querySelector('[role=dialog]')`)) && !(await saved()));

  await page.click("[data-sidebar-view-btn]");
  await page.click("[data-open-organizer]");
  await page.until("document.querySelector('[data-organizer-view=hidden]:enabled')");
  await page.click("[data-organizer-view=hidden]");
  await page.click(`[data-delete-project="${gone.id}"]`);
  check("deleting a project asks first", await page.until("document.querySelector('[data-delete-project-confirm]')") && (await sandbox.api("GET", "/api/projects?hidden=true")).projects.length === 1);
  await page.click("[data-delete-project-confirm]");
  check("the project is gone, its folder is not", (await page.until(`!document.querySelector('[data-delete-project="${gone.id}"]')`)) && (await sandbox.api("GET", "/api/projects?hidden=true")).projects.length === 0 && existsSync(join(sandbox.projects[3].dir, "README.md")));

  // Denying ends the matter. The page used to say "Thinking…" from then on.
  const { project: other, threads: [asking] } = sandbox.projects[4];
  await sandbox.api("POST", `/api/threads/${asking.id}/send`, { content: '[[tool run_shell {"command":"git push origin main --force"}]]' });
  await page.goto(`/?project=${other.id}&thread=${asking.id}`);
  await page.until("document.querySelector('[data-deny-approval]')", 15_000);
  const waiting = await page.ev("document.querySelector('[data-timeline-scroll]').innerText");
  check("a command that waits for an answer has not failed", !waiting.includes("failed"), waiting.slice(-200));
  await page.click("[data-deny-approval]");
  await page.until("!document.querySelector('[data-inline-approvals]')");
  await new Promise((r) => setTimeout(r, 600));
  check("after a denial nothing is running", await page.ev("!document.querySelector('[data-stop-turn-btn]') && !document.querySelector('[data-timeline-scroll]').innerText.includes('Thinking')"));
  const node = (await sandbox.api("GET", "/api/workspace/tree")).nodes.flatMap((p) => p.threads).find((t) => t.thread.id === asking.id);
  check("and the thread asks for nothing", node.live_status === "idle", [node.live_status, node.live_detail]);

  const light = await chrome.page(sandbox.base, "desktop", { theme: "light" });
  await light.send("Page.addScriptToEvaluateOnNewDocument", { source: "new MutationObserver((_, o) => { if (document.body) { window.__firstTheme = document.documentElement.dataset.theme; o.disconnect(); } }).observe(document, { childList: true, subtree: true })" });
  await light.goto(at(threads[2].id));
  check("a light theme never starts dark", (await light.ev("window.__firstTheme")) === "light", await light.ev("window.__firstTheme"));

  const { providers } = await sandbox.api("GET", "/api/status");
  check("the interface knows what supervision means for each agent", providers.every((p) => p.harness_capabilities?.permission_detail), providers.length);
  // The sentence is a promise about safety, so it has to match what a supervised project does.
  const { dir, threads: [plain] } = sandbox.projects[5];
  await sandbox.api("POST", `/api/threads/${plain.id}/send`, { content: '[[tool run_shell {"command":"touch made-by-shell"}]]' });
  for (let i = 0; i < 40 && !existsSync(join(dir, "made-by-shell")); i++) await new Promise((r) => setTimeout(r, 250));
  const promise = providers.find((p) => p.id === "mock").harness_capabilities.permission_detail;
  check("a supervised project runs an ordinary command, and says so", existsSync(join(dir, "made-by-shell")) && promise.includes("runs ordinary commands without asking"), promise);
  check("the size of the saved chats is not zero", (await sandbox.api("GET", "/api/storage")).bytes > 500_000);
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
