// A page that hangs or crashes says so, costs one wait instead of one for every step, and can always be left.
import { existsSync, readdirSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { crash, drawing, patient, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 1 };
process.env.NB_BROWSER_HEADLESS = "1";

export default async function ({ sandbox, check }) {
  const web = createServer((asked, answer) => {
    // Chrome waits for more of a file whose kind nobody named, and until then the page answers nothing.
    if (asked.url === "/file") return answer.setHeader("content-disposition", "attachment").write("x");
    answer.setHeader("content-type", "text/html").end('<!doctype html><title>Stuck</title><a href="/file" style="position:absolute;left:0;top:0;width:200px;height:50px">Get</a>');
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const url = `http://localhost:${sandbox.port + 10}/`;
  const timed = async (method, path, body) => {
    const started = Date.now();
    const answer = await sandbox.api(method, `/api/browser/sessions${path}`, body).catch((problem) => ({ error: problem.message }));
    return { ...answer, took: Date.now() - started };
  };
  const open = async () => (await timed("POST", "", { url })).observation.session_id;
  const act = (id, body) => timed("POST", `/${id}/act`, body);
  try {
    const [file, endless, crashed] = [await open(), await open(), await open()];
    const [clicked, looped] = await Promise.all([
      act(file, { action: "click", x: 50, y: 20 }),
      timed("POST", `/${endless}/evaluate`, { script: "for (;;);" }),
    ]);
    check("a download that never arrives gives the page back", !clicked.error && clicked.took < patient(15000), [clicked.error, clicked.took]);
    let next = await act(file, { action: "scroll" });
    check("and the next step doesn't wait again", !next.error && next.took < patient(5000), [next.error, next.took]);
    check("a script that never ends is stopped", /what kept it busy was stopped/.test(looped.error), looped);
    next = await act(endless, { action: "scroll" });
    check("and the page works again", !next.error && next.took < patient(5000), [next.error, next.took]);

    // On another site, so in a process of its own.
    const two = await open();
    await act(two, { action: "click", x: 300, y: 300 }); // A page can open another one after that.
    await timed("POST", `/${two}/evaluate`, { script: `void window.open("http://127.0.0.1:${sandbox.port + 10}/")` });
    await act(two, { action: "switch_tab", index: 2 });
    await timed("POST", `/${two}/evaluate`, { script: "void setTimeout(() => { for (;;); }, 500)" });
    const other = await act(two, { action: "switch_tab", index: 1 });
    await new Promise((later) => setTimeout(later, 1500)); // A timer runs late in a page that is not shown.
    next = await timed("POST", `/${two}/evaluate`, { script: "location.hostname" });
    check("another page that hangs doesn't hold up a script", other.observation?.tabs?.length === 2 && next.result?.value === "127.0.0.1" && next.took < patient(8000), [other.error, other.observation?.tabs, next]);

    crash(sandbox.home);
    const steps = async () => [await act(crashed, { action: "scroll" }), await act(crashed, { action: "scroll" })];
    const told = await poll(async () => (await steps()).every((step) => /The page crashed/.test(step.error) && step.took < patient(5000)));
    check("a crashed page says so at once", told, await steps());
    next = await act(crashed, { action: "reload" });
    check("and loads again", next.observation?.title === "Stuck" && next.took < patient(8000), [next.error, next.took]);

    await act(crashed, { action: "record_start" });
    const closed = await Promise.all([file, endless, two, crashed].map((id) => timed("DELETE", `/${id}`)));
    check("each closes at once, also while it is recorded", closed.every((one) => one.took < patient(4000)), closed);
    const left = () => readdirSync(join(sandbox.home, "browser-sessions")).filter((name) => name !== "arriving");
    check("nothing of them stays behind", !existsSync(join(sandbox.home, "browser-sessions")) || (await poll(() => !left().length && !drawing(sandbox.home).length, 20_000)), [left(), drawing(sandbox.home)]);
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
