// Dev servers: the ones of a project are listed, stopping one takes a second click, and only its own project does it.
import { spawn } from "node:child_process";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 1, messages: 2 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const port = sandbox.port + 10;
  const serve = (at) => spawn("python3", ["-m", "http.server", String(at), "--bind", "127.0.0.1"], { cwd: dir, stdio: "ignore" });
  const server = serve(port);
  let second;
  let ended = false;
  server.once("exit", () => (ended = true));
  try {
    await poll(() => fetch(`http://127.0.0.1:${port}/`).then((r) => r.ok, () => false));
    const other = sandbox.projects[1].project;
    const refused = await sandbox.api("POST", `/api/projects/${other.id}/dev-servers/${server.pid}/stop`).then(() => "stopped", String);
    check("another project can't stop it", refused.includes("belong") && !ended, refused);
    const page = await chrome.page(sandbox.base, "desktop");
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
    await page.click("[data-title-menu]");
    check("a running server is counted in the menu of the title", await page.until("/\\d/.test(document.querySelector('[data-dev-server-pill]').innerText)", 15_000));
    await page.click("[data-dev-server-pill]");
    const stop = `document.querySelector('[data-dev-server-stop="${server.pid}"]')`;
    check("it is listed with its port", await page.until(`${stop} && document.body.innerText.includes(":${port}")`));
    await page.click(`[data-dev-server-stop="${server.pid}"]`);
    check("the first click only asks", (await page.until(`${stop}?.textContent.includes("Stop now?")`)) && !ended);
    second = serve(port + 1);
    await poll(() => fetch(`http://127.0.0.1:${port + 1}/`).then((r) => r.ok, () => false));
    await page.until(`document.querySelector('[data-dev-server-stop="${second.pid}"]')`, 15_000);
    await page.settled();
    check("a list that changes meanwhile keeps the question and the focus", await page.ev(`${stop}.textContent.includes("Stop now?") && document.activeElement === ${stop}`));
    await page.click(`[data-dev-server-stop="${server.pid}"]`);
    check("the second one stops it", await poll(() => ended, 15_000));
    check("and it leaves the list", await page.until(`!${stop}`, 10_000));
    check("no page errors with servers", page.errors.length === 0, page.errors.join("; "));
  } finally {
    server.kill();
    second?.kill();
  }
}
