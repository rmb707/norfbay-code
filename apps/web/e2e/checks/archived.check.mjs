// A list that opens at the end of a long sidebar has to be seen, and what was archived comes back from it.
export const options = { projects: 6, threads: 5, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { api, base, projects } = sandbox;
  // The oldest project, which is the last one in the sidebar.
  const { project, threads } = projects[0];
  await api("POST", "/api/threads/organize", { thread_ids: [threads[1].id], action: "archive" });
  const page = await chrome.page(base, "laptop");
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await page.ev(`document.querySelector('[data-project-menu-btn="${project.id}"]').click()`);
  await page.until(`document.querySelector('[data-show-archived="${project.id}"]')`);
  await page.click(`[data-show-archived="${project.id}"]`);
  const restore = `document.querySelector('[data-restore-thread="${threads[1].id}"]')`;
  check("the archived threads are in view as soon as they are listed", await page.until(`(() => { const at = ${restore}?.getBoundingClientRect(); return at && document.elementFromPoint(at.x + at.width / 2, at.y + at.height / 2)?.closest("[data-restore-thread]") === ${restore}; })()`));
  if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/archived.jpg`);
  await page.click(`[data-restore-thread="${threads[1].id}"]`);
  check("Restore brings one back to its project", await page.until(`!${restore}`)
    && (await api("GET", `/api/threads/${threads[1].id}/state`)).thread.status === "active");
  check("nothing broke", page.errors.length === 0, page.errors);
}
