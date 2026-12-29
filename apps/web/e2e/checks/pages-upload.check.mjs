// Pictures and films hold halves of letters. A page has to be able to send them, and an agent that has to ask still does.
import { createServer } from "node:http";
import { networkInterfaces } from "node:os";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 1, messages: 1 };

const LARGE = "a film of 36 MB";
const BODIES = {
  "the first half of a letter": "Uint8Array.of(65, 0xed, 0xa0, 0x80, 66)",
  "the second half": "Uint8Array.of(65, 0xed, 0xb0, 0x80, 66)",
  "both, each on its own": "Uint8Array.of(0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80)",
  "a whole letter": "new TextEncoder().encode('\\u{1f600} \\\\ud800')",
  "a film": "Uint8Array.from({ length: 300000 }, (_, i) => (Math.imul(i, 2654435761) ^ (i * i)) >>> 11)",
  [LARGE]: `(() => { const film = new Uint8Array(36 << 20); for (let at = 0; at < film.length; at += 65536) crypto.getRandomValues(film.subarray(at, at + 65536)); return film; })()`,
};

export default async function ({ sandbox, check }) {
  const { base, home, port, projects } = sandbox, came = [];
  const site = createServer(async (asked, answer) => {
    const parts = [];
    for await (const part of asked) parts.push(part);
    if (asked.method === "POST") came.push(asked.url);
    answer.setHeader("set-cookie", "session=ada; HttpOnly"); // An agent asks only where the site knows the person.
    answer.setHeader("content-type", asked.method === "POST" ? "application/octet-stream" : "text/html").end(asked.method === "POST" ? Buffer.concat(parts) : "<title>Upload</title><h1>Here</h1>");
  });
  await new Promise((resolve) => site.listen(port + 10, resolve));
  const host = Object.values(networkInterfaces()).flat().find((net) => net.family === "IPv4" && !net.internal).address;
  const url = `http://${host}:${port + 10}/`, { project, threads: [thread] } = projects[0];
  const works = (autonomy_policy) => sandbox.api("PATCH", `/api/projects/${project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy });
  const question = async () => (await sandbox.api("GET", `/api/threads/${thread.id}/state`)).active_run?.pending_input;
  /** The site sends back what it got, and the page compares each byte. */
  const sends = (path, body) => `(async () => { const sent = ${body};
    const got = await fetch("${path}", { method: "POST", body: new Blob([sent]), signal: AbortSignal.timeout(15000) }).then((it) => it.arrayBuffer()).catch((err) => String(err));
    const back = new Uint8Array(got); return typeof got === "string" ? got : back.length === sent.length && back.every((byte, i) => byte === sent[i]) ? "the same" : "something else"; })()`;
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: base, NB_CODE_HOME: home, HOME: home, NB_CODE_THREAD_ID: thread.id });
  try {
    await works("full_bypass");
    const page = (await agent.call("computer_open", { url })).data ?? {};
    const runs = (script) => agent.call("computer_act", { session_id: page.session_id, action: "eval_js", script });
    const look = () => agent.call("computer_observe", { session_id: page.session_id });
    const agentSends = async (where) => {
      for (const [what, body] of Object.entries(BODIES)) {
        // It sends that as well, but the copies that are compared here are more than one page of it may hold.
        if (what === LARGE && where === "by itself") continue;
        const { text } = await runs(sends("/agent", body));
        check(`an agent's page ${where} sends ${what}`, text.includes("the same"), text.slice(0, 300));
      }
    };
    await agentSends("by itself");
    const { session_id: own } = await sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url });
    await look(); // It goes on in the window's Chrome.
    await agentSends("beside a window");
    for (const [what, body] of Object.entries(BODIES)) {
      const { result } = await sandbox.api("POST", `/api/browser/sessions/${own}/evaluate`, { script: sends("/own", body) });
      check(`the person's page sends ${what}`, result?.value === "the same", result);
    }
    const said = await runs("'A' + String.fromCharCode(0xd800) + 'B'");
    check("a page can say half a letter", !said.failed && said.text.includes("A\ufffdB"), said.text.slice(0, 300));

    await works("propose");
    await look();
    came.length = 0;
    const waits = runs(sends("/asked", BODIES["the first half of a letter"]).replace("15000", "60000"));
    const asked = [];
    for (const answer of ["Allow", "Deny"]) {
      await poll(question);
      const it = await question();
      asked.push(it?.question);
      if (answer === "Deny") check("nothing goes out before the answer", asked[1]?.includes("/asked") && !came.length, [asked, came]);
      await sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer, request_id: it?.request_id });
      await poll(async () => (await question())?.request_id !== it?.request_id);
    }
    const { text } = await waits;
    check("and a no stops it", !came.length && !text.includes("the same"), [came, text.slice(0, 300)]);
  } finally {
    agent.close?.();
    site.closeAllConnections();
    site.close();
  }
}
