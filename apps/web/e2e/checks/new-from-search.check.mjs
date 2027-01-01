import { join } from "node:path";

export const options = { projects: 5, threads: 10, messages: 0 };
export default async function ({ sandbox, chrome, check }) {
  const { api, base, projects } = sandbox;
  const [home, other, target] = projects;
  const settled = target.threads.map(t => t.id);
  await api("POST", "/api/threads/organize", { thread_ids: settled, action: "settle" });
  const page = await chrome.page(base);
  await page.send("Emulation.setFocusEmulationEnabled", {enabled:true});
  await page.goto(`/?project=${home.project.id}&thread=${home.threads[0].id}`);
  const pick = async () => {
    await page.click("[data-sidebar-view-btn]");
    await page.click("[data-sidebar-filter-btn]");
    await page.until("document.activeElement.matches('[data-sidebar-filter]')");
    await page.type(target.project.title);
    await page.until("!!document.querySelector('[data-settled-list] [data-thread-id]')");
  };
  const place = `new URLSearchParams(location.search).get("thread")`;
  const visible = `(() => {
    const list = document.querySelector('[aria-label="Projects and threads"]');
    const row = list?.querySelector('[data-project-block] [data-thread-id="'+${place}+'"]');
    if (!row) return false;
    const a = row.getBoundingClientRect(), b = list.getBoundingClientRect();
    return a.height > 0 && a.top >= b.top - 1 && a.bottom <= b.bottom + 1;
  })()`;
  await pick();
  await page.key("Enter");
  await page.settled();
  check("a project search never opens a settled thread on Enter", !settled.includes(await page.ev(place)), await page.ev(place));
  const rect = await page.ev(`document.querySelector('[data-project-id="${target.project.id}"]').getBoundingClientRect().toJSON()`);
  await page.send("Input.dispatchMouseEvent", { type:"mouseMoved", x:rect.x+rect.width/2, y:rect.y+rect.height/2 });
  await page.until(`document.querySelector('[data-new-thread-btn="${target.project.id}"]')?.checkVisibility()`);
  await page.click(`[data-new-thread-btn="${target.project.id}"]`);
  await page.ev("document.querySelector('[data-start-thread-host]')?.click()");
  await page.until(`${place} && !${JSON.stringify(settled)}.includes(${place}) && location.search.includes('${target.project.id}')`);
  await page.settled();
  check("the new thread is visible among live threads", await page.until(visible,3000));
  check("search and settled results give way to the new conversation",await page.ev("!document.querySelector('[data-sidebar-filter], [data-settled-list]')"));
  check("the composer is ready for typing",await page.until("document.activeElement.matches('.nb-composer-input')",2000));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS,"new-thread.jpg"));
  const before = await page.ev(place);
  await page.click("[data-triage-filter=pinned]");
  await page.key("n",process.platform === "darwin" ? "m" : "c");
  check("reusing the same blank thread exits a filter that hides it",await page.until(visible,3000) && await page.ev(place) === before);
  await page.click(".nb-composer-input");
  await page.type("Keep my draft in this project");
  await page.click("[data-open-cmdk-btn]");
  await page.until("document.activeElement.matches('[data-command-palette] input')");
  await page.type(other.project.title);
  check("a project result offers New thread",await page.until(
    `document.querySelector('[data-palette-row][aria-selected=true]')?.innerText.includes('New thread')`));
  await page.key("n",process.platform === "darwin" ? "m" : "c");
  check("the palette shortcut creates in the highlighted project",await page.until(
    `location.search.includes('${other.project.id}') && ${visible} && document.activeElement.matches('.nb-composer-input')`,5000));
  check("the outgoing draft does not follow",await page.ev("document.querySelector('.nb-composer-input').value === ''"));
  // The list still moves to the new thread. A row that moves between press and release gets no click.
  const row = `document.querySelector('[data-thread-id="${before}"] [data-nav-row]')?.getBoundingClientRect().y`;
  await page.until(`(async () => { const was = ${row}; await new Promise((done) => setTimeout(done, 400)); return was !== undefined && ${row} === was; })()`);
  await page.click(`[data-thread-id="${before}"] [data-nav-row]`);
  check("returning restores the original draft", await page.until(
    `document.querySelector('.nb-composer-input')?.value === 'Keep my draft in this project'`),
    await page.ev(`({ back: ${place} === '${before}', box: document.querySelector('.nb-composer-input')?.value, kept: localStorage.getItem('nb-code-drafts:v1') })`));
  await page.click("[data-find-project]");
  await page.type(target.project.title);
  await page.key("n",process.platform === "darwin" ? "m" : "c");
  check("filtered shortcut skips a nonempty draft", await page.until(
    `${place} !== '${before}' && location.search.includes('${target.project.id}') && ${visible} && !document.querySelector('[data-sidebar-filter]')`));
  check("no errors", !page.errors.length, page.errors);
  await page.close();
}
