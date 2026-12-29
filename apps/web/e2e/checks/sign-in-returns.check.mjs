// A saved sign-in can finish in the background while an agent is waiting, without the owner opening NB Code again.
import { createServer } from "node:http";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, check }) {
  const { threads: [thread] } = sandbox.projects[0];
  const agent = connect(daemon(), ["mcp-stdio"], {
    NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: thread.id,
  });
  let finish, posted = 0;
  const site = createServer((req, res) => {
    if (req.method !== "GET") posted++;
    if (req.url === "/ready") {
      finish = () => res.end("ready");
      return;
    }
    res.setHeader("content-type", "text/html");
    if (req.url === "/home") return res.end("<title>Projects</title><h1>Projects</h1>");
    res.end(`<title>Sign in</title><form><input autocomplete="username"><input type="password"><button>Sign in</button></form>
      <script>fetch('/ready').then(() => location.replace('/home'))</script>`);
  });
  const port = sandbox.port + 10;
  await new Promise((ok) => site.listen(port, "127.0.0.1", ok));
  try {
    const opened = await agent.call("computer_open", { url: `http://127.0.0.1:${port}/login` });
    const session_id = opened.data?.session_id;
    if (!session_id || !opened.data.auth_gate) throw new Error("the test page did not reach sign-in");
    let reply;
    const signingIn = agent.call("computer_sign_in", { session_id }).then((r) => { reply = r; });
    const waiting = async () => (await sandbox.api("GET", "/api/status")).browser_checkpoints.some((item) => item.ask?.session_id === session_id);
    if (!(await poll(async () => finish && await waiting(), 10000))) throw new Error("the agent never reached the sign-in prompt");
    check("no success before the site changes", !reply);
    finish();
    const answered = await poll(() => !!reply, 10000);
    check("the site can finish sign-in without another click", answered && reply.data?.result?.signed_in && reply.data.title === "Projects");
    check("no password prompt remains", !(await waiting()));
    check("no credentials were submitted", posted === 0);
    if (answered) await signingIn;
  } finally {
    agent.close();
    site.close();
    site.closeAllConnections();
  }
}
