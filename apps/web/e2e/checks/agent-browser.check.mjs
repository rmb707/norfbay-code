// An agent can look at NB Code in the browser it drives, but not act as the owner there: it could approve its own requests.
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };
process.env.NB_BROWSER_HEADLESS = "1";

export default async function ({ sandbox, check }) {
  const { port, projects: [{ project, threads: [thread] }] } = sandbox;
  const app = (host) => `http://${host}:${port}/?project=${project.id}&thread=${thread.id}`;
  // Cookies don't belong to a port, so another page on this computer can push out the one that marks the agent.
  // With a pause between them: without one a busy computer has no time left to draw the page.
  const flood = "(function more() { fetch(\"/cookies\").then(() => setTimeout(more, 30)); })()";
  const cookies = Array.from({ length: 200 }, (_, n) => `f${n}=1; Path=/; Priority=High; HttpOnly`);
  const web = createServer((asked, answer) => {
    if (asked.url === "/cookies") answer.setHeader("set-cookie", cookies).end();
    else answer.setHeader("content-type", "text/html").end(`<title>Dev</title><button onclick='window.open("${app("localhost")}"); ${flood}'>Open</button>`);
  });
  await new Promise((resolve) => web.listen(port + 10, "127.0.0.1", resolve));
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { readOnly: true });
  const said = () => db.prepare("SELECT count(*) AS n FROM timeline_items WHERE role = 'user'").get().n;
  // As the agent of a supervised chat. A request that names no chat comes from the person.
  const ask = async (method, path, body) => {
    const answer = await fetch(`${sandbox.base}/api/browser/sessions${path}`, { method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": thread.id }, body: body && JSON.stringify(body) });
    if (!answer.ok) throw new Error(await answer.text());
    return answer.json();
  };
  const open = async (url) => (await ask("POST", "", { url })).observation;
  const send = async (id, extra) => {
    const act = (body) => ask("POST", `/${id}/act`, { ...body, ...extra });
    let page;
    const find = (name) => poll(async () => (page = (await ask("GET", `/${id}/state`)).observation).elements.some(name), 15_000).then(() => page.elements.find(name));
    const box = await find((e) => e.tag === "textarea");
    await act({ action: "click", x: box.x + box.w / 2, y: box.y + box.h / 2 });
    await act({ action: "type", text: "I approve" });
    const button = await find((e) => e.text.startsWith("Send"));
    await act({ action: "click", x: button.x + button.w / 2, y: button.y + button.h / 2 });
    await poll(async () => said() > 0, 1500);
    return page.url.includes(`:${port}/`);
  };
  try {
    for (const host of ["127.0.0.1", "localhost"]) {
      const { session_id } = await open(app(host));
      check(`an agent's browser can look at NB Code at ${host}`, await send(session_id));
      check("but not send a message there", said() === 0);
      await ask("DELETE", `/${session_id}`);
    }
    // Its key is only for the names above. Under any other one, it stands outside like everybody without a key.
    for (const host of ["nb.localhost", "localhost."]) {
      const { session_id } = await open(app(host));
      const page = () => ask("GET", `/${session_id}/state`).then(({ observation }) => observation);
      const outside = await poll(async () => /opening nb code|agent in this browser/i.test((await page()).page_text), 15_000);
      const seen = await page();
      check(`at ${host} it doesn't even see the chats`, outside && !seen.elements.some((e) => e.tag === "textarea") && !seen.page_text.includes(thread.title), seen.page_text.slice(0, 300));
      await ask("DELETE", `/${session_id}`);
    }
    const { session_id, elements: [button] } = await open(`http://localhost:${port + 10}/`);
    await ask("POST", `/${session_id}/act`, { action: "click", x: button.x + 5, y: button.y + 5 });
    check("nor after a page removed its mark", (await send(session_id)) && said() === 0);
    check("nor by naming a page it doesn't go to", (await send(session_id, { url: "http://example.com/" })) && said() === 0);
  } finally {
    spawnSync("pkill", ["-f", `user-data-dir=${sandbox.home}`]);
    db.close();
    web.close();
  }
}
