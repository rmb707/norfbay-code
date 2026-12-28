// Replies come in while someone looks through the list of threads. The rows they look at stay where they are.
export const options = { projects: 7, threads: 5, messages: 2 };

const NAV = "document.querySelector('[aria-label=\"Projects and threads\"]')";

export default async function ({ sandbox, chrome, check }) {
  const { projects } = sandbox;
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${projects[0].project.id}&thread=${projects[0].threads[0].id}`);
  await page.until(`${NAV}?.querySelectorAll('[data-project-id]').length >= 7`);
  await page.ev(`(${NAV}.querySelectorAll('[data-project-id] [data-nav-toggle][aria-expanded=false]').forEach((fold) => fold.click()), 1)`);
  await page.until(`${NAV}.querySelectorAll('[data-thread-id]').length >= 30 && ${NAV}.scrollHeight > ${NAV}.clientHeight + 300`);
  await page.settled();
  await page.settled();
  const order = () => page.ev(`[...${NAV}.querySelectorAll('[data-project-id]')].map((row) => row.dataset.projectId)`);
  /** The rows on screen, and how far from the top of the window each is. */
  const rows = () => page.ev(`(()=>{const e=${NAV},v=e.getBoundingClientRect();return Object.fromEntries([...e.querySelectorAll('[data-thread-id]')].map((r)=>[r.dataset.threadId,Math.round(r.getBoundingClientRect().top)]).filter(([,top])=>top>=v.top&&top<v.bottom-30))})()`);
  const move = (x, y) => page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const reply = (place) => sandbox.api("POST", `/api/threads/${projects[place].threads[1].id}/send`, { content: "[[say Done.]]" });
  /** Of the rows before, only the thread that replied may be somewhere else. */
  const same = (before, after, replied) => Object.keys(before).length > 10 && Object.entries(before).every(([id, top]) => id === replied || Math.abs(after[id] - top) <= 1);

  await move(900, 400);
  await page.ev(`${NAV}.scrollTop = 250`);
  await page.settled();
  const below = (await order()).at(-1);
  const last = projects.findIndex(({ project }) => project.id === below);
  let before = await rows();
  await reply(last);
  check("a project with a new reply goes to the top", await page.until(`${NAV}.querySelector('[data-project-id]').dataset.projectId === ${JSON.stringify(below)}`, 15_000), [below, await order()]);
  await page.settled();
  let after = await rows();
  check("and the rows on screen stay where they are", same(before, after, projects[last].threads[1].id), { before, after });

  // Someone moves over the list.
  await move(120, 400);
  const [names, next] = [await order(), projects.findIndex(({ project }) => project.id !== below && project.id !== projects[0].project.id)];
  before = await rows();
  const replied = projects[next].threads[1].id;
  const answers = async () => (await sandbox.api("GET", `/api/threads/${replied}/state`)).timeline.filter((it) => it.role === "assistant" && it.content?.includes("Done.")).length;
  await reply(next);
  let came = false;
  for (let i = 0; i < 300 && !came; i++) { // on a busy computer an answer takes a while
    await move(120 + (i % 2), 400);
    came = (await answers()) > 0;
    await page.ev("new Promise((r)=>setTimeout(r,150))");
  }
  await move(120, 401);
  await page.ev("new Promise((r)=>setTimeout(r,500))");
  const during = await order();
  after = await rows();
  check("while the pointer is on the list, a reply shows but moves nothing", came && JSON.stringify(during) === JSON.stringify(names) && same(before, after), { came, names, during, before, after });
  await move(900, 400);
  check("its project goes to the top once the list is left", await page.until(`${NAV}.querySelector('[data-project-id]').dataset.projectId === ${JSON.stringify(projects[next].project.id)}`, 5_000), await order());
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
