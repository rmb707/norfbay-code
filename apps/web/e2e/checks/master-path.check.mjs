// The chat of a project shows the path of its folder. Chrome 151 returns a promise from scrollTo, which React must not get from an effect.
export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads: [other] } = sandbox.projects[0];
  const { thread: master } = await sandbox.api("POST", `/api/projects/${project.id}/master/enable`);
  const page = await chrome.page(sandbox.base, "laptop");
  await page.goto(`/?project=${project.id}&thread=${master.id}`);
  const path = `document.querySelector('nav[aria-label="Project folder"]')`;
  check("the project's chat shows its folder", await page.until(path));
  await page.click(`[data-thread-id="${other.id}"]`);
  check("another thread opens from there", await page.until(`!${path} && document.querySelector(".nb-composer-input")`), await page.ev("document.body.innerText.slice(0, 200)"));
  check("nothing broke", page.errors.length === 0, page.errors);
}
