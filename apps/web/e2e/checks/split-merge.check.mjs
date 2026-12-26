/** In a split view every thread that works in its own copy has its own Merge, so the one that is pressed is the one that lands. */
import { existsSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { sleep } from "../browser.mjs";

export const options = { projects: 2, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { api, base, projects } = sandbox;
  // The first project has changes of its own, and a merge leaves those alone.
  const { project, dir, threads } = projects[1];
  const page = await chrome.page(base);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await page.click(".nb-composer-input");
  await page.type("/compare Make the header smaller");
  await page.key("Enter");
  await page.until("document.querySelector('[data-compare-models]')");
  await page.click("[data-compare-send]");
  await page.until("document.querySelector('[data-split-frame]')", 20_000);
  const [left, right] = await page.ev("(() => { const at = new URLSearchParams(location.search); return [at.get('thread'), document.querySelector('[data-split-frame]').dataset.splitFrame]; })()");
  const copy = async (id) => (await api("GET", `/api/threads/${id}/state`)).thread;
  // Both have answered, so nothing changes in their folders any more.
  for (const id of [left, right]) for (let i = 0; i < 150 && !(await api("GET", `/api/threads/${id}/state`)).timeline.some((item) => item.role === "assistant"); i++) await sleep(200);
  writeFileSync(join((await copy(left)).worktree_path, "left.txt"), "left\n");
  writeFileSync(join((await copy(right)).worktree_path, "right.txt"), "right\n");

  const both = `/?project=${project.id}&thread=${left}&split=${right}`;
  const frame = "document.querySelector('[data-split-frame]').contentDocument";
  /** A real click on something in the right pane. */
  const clickRight = async (find) => {
    if (!(await page.until(`(() => { const it = ${find}; return it && !it.disabled; })()`, 15_000))) throw new Error(`not in the right pane: ${find}`);
    const [x, y] = await page.ev(`(() => { const pane = document.querySelector('[data-split-frame]').getBoundingClientRect(), it = ${find}.getBoundingClientRect(); return [pane.x + it.x + it.width / 2, pane.y + it.y + it.height / 2]; })()`);
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    for (const type of ["mousePressed", "mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
    await sleep(200);
  };
  const button = (text, scope) => `[...${frame}.querySelectorAll('${scope} button')].find((b) => b.textContent.trim() === '${text}')`;

  await page.goto(both);
  const branches = `[document, ${frame}].map((d) => [...d.querySelectorAll('[data-thread-worktree-bar] [aria-label^="Copy branch name"]')].map((b) => b.getAttribute("aria-label").split(" ").at(-1)).join("+")).join()`;
  const wanted = [(await copy(left)).branch, (await copy(right)).branch].join();
  check("each thread has the bar of its own copy", await page.until(`${branches} === ${JSON.stringify(wanted)}`, 15_000), await page.ev(branches));
  check("the left one stands above the left thread only", await page.ev("document.querySelector('[data-thread-worktree-bar]').getBoundingClientRect().right <= document.querySelector('[data-split-frame]').getBoundingClientRect().left + 1"));
  await page.until(`!!${button("Merge", "[data-thread-worktree-bar]")}`);
  if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/split-merge.jpg`);

  await clickRight(button("Merge", "[data-thread-worktree-bar]"));
  await clickRight(button("Merge", '[role="dialog"]'));
  for (let i = 0; i < 100 && !existsSync(join(dir, "right.txt")); i++) await sleep(200);
  check("Merge above the right thread adds its work", existsSync(join(dir, "right.txt")), await page.ev(`${frame}.querySelector('[role="alert"]')?.innerText ?? ""`));
  check("and not that of the left one", !existsSync(join(dir, "left.txt")));

  // The left one goes to the right side, where Review has no side panel to open.
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}&split=${left}`);
  await clickRight(`${frame}.querySelector('[data-composer-diff-strip]')`);
  check("Review in a pane opens its changes in the window", await page.until(`(() => { const at = new URLSearchParams(location.search); return at.get("thread") === ${JSON.stringify(left)} && at.get("panel") === "diff" && document.querySelector("[data-diff-inspector]")?.innerText.includes("left.txt"); })()`, 10_000), await page.ev("location.search + ' ' + (document.querySelector('[data-diff-inspector]')?.innerText ?? '').slice(0, 200)"));
  check("nothing broke", page.errors.length === 0, page.errors);
}
