import { join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 3 };
export default async function ({ sandbox, chrome, check }) {
  const [{project,threads}] = sandbox.projects;
  for (const size of ["desktop","phone"]) {
    const page = await chrome.page(sandbox.base,size);
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
    await page.click(".nb-composer-input");
    await page.type("Keep this draft");
    await page.click("[data-model-picker-trigger]");
    const group = "[data-model-picker-dialog] [data-model-controls]";
    await page.until(`document.querySelector('${group}')`);
    for (const [name,option] of [["mode","mode"],["effort","effort"],["sandbox","sandbox"]]) {
      const control = group + " [data-" + name + "-control]";
      const inside = `(e => {const r=e?.getBoundingClientRect();return r && r.width>10 && r.height>10 && r.left>=-1 && r.top>=-1 && r.right<=innerWidth+1 && r.bottom<=innerHeight+1;})`;
      check(size + ": " + name + " fits in the selector", await page.ev(`${inside}(document.querySelector('${control}'))`));
      await page.click(control);
      const choice = "[data-" + option + "-option]";
      check(size + ": the choices are reachable", await page.until(`${inside}(document.querySelector('${choice}'))`,2500));
      if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS,`${name}-${size}.jpg`));
      await page.key("Escape");
      check(size + ": Escape closes only " + name, await page.until(`!!document.querySelector('${control}') && !document.querySelector('${choice}')`,2000));
    }
    await page.click(group + " [data-mode-control]");
    await page.click("[data-mode-option=plan]");
    check(size + ": the selected mode changes in place",await page.until(`document.querySelector('${group} [data-mode-control="plan"]')`));
    await page.key("Escape");
    check(size + ": mode and draft survive closing",await page.until(`!document.querySelector('[data-model-picker-dialog]') && document.querySelector('[data-mode-control=plan]') && document.querySelector('.nb-composer-input').value.includes("Keep this draft")`));
    check(size + ": no page errors",page.errors.length===0,page.errors);
    await page.close();
  }
}
