// An outside agent talks to the real MCP server: every tool once, the browser on awkward pages, and what a hostile page could try.
import { generateKeyPairSync } from "node:crypto";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 2, threads: 3, messages: 6 };

const PAGES = {
  "/form": `<form action="/sent"><input name="q" placeholder="Search"></form>`,
  "/confirm": `<button onclick="document.title=String(confirm('Delete it?'))">Ask</button>`,
  "/links": `<a href="/fields" target="_blank">New tab</a><a href="/report">Report</a>`,
  "/late": `<p id=out></p><script>fetch("/data").then(r=>r.text()).then(async()=>{await fetch("/data");out.textContent="arrived"})</script>`,
  "/many": "<button>x</button>".repeat(100) + "<button>Last one</button>",
  "/fields": `<select onchange="out.textContent+=' list:'+this.value"><option value=1>One</option><option value=2>Two</option></select><input type=date onchange="out.textContent+=' date:'+this.value"><input value=old oninput="out.textContent+=' text:'+this.value"><p id=out></p>`,
  // What makes a recorded test miss: a sign that styles draw, a tick box behind a drawn one, a see-through twin.
  "/signs": `<title>Signs</title><style>.star::before{content:"★ "}label{position:absolute;left:20px;top:200px}label input{position:absolute;width:1px;height:1px;clip-path:inset(50%)}label span{display:inline-block;width:40px;height:20px;background:teal}</style><button class=star>Star</button><button style="opacity:0">Copy</button><button>Copy</button><input type=date aria-label=Day><label><input type=checkbox><span></span> Dark mode</label><p style="position:absolute;top:260px"><input type=password aria-label=Key><button onclick="this.previousSibling.type='text'">Show password</button></p>`,
  "/moves": `<button onclick="document.title='A'">A</button><button onclick="document.title='B'">B</button><script>setTimeout(()=>document.body.prepend(Object.assign(document.createElement('div'),{style:'height:300px'})),700)</script>`,
};

function website() {
  return new Promise((resolve) => {
    const server = createServer((req, res) => {
      const url = new URL(req.url, "http://site");
      if (url.pathname === "/report") return res.writeHead(200, { "content-disposition": "attachment; filename=report.csv" }).end("a,b\n");
      if (url.pathname === "/data") return setTimeout(() => res.end("{}"), 500);
      if (url.pathname === "/credentials") return res.writeHead(302, { location: "http://169.254.169.254/latest" }).end();
      if (url.pathname === "/session") res.setHeader("set-cookie", `sid=1; Path=/; Max-Age=${url.searchParams.get("age")}`);
      const body = PAGES[url.pathname] ?? `got ${url.searchParams.get("q")} cookie ${/sid=\d/.exec(req.headers.cookie)}`;
      res.writeHead(200, { "content-type": "text/html" }).end(`<!doctype html><title>Page</title>${body}`);
    }).listen(0, "127.0.0.1", () => resolve({ base: `http://127.0.0.1:${server.address().port}`, close: () => { server.closeAllConnections(); server.close(); } }));
  });
}

export default async function ({ sandbox, check: report }) {
  const check = (label, ok, detail) => report(label, ok, ok ? "" : detail);
  const env = { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home };
  const mcp = connect(daemon(), ["mcp-stdio"], env);
  const site = await website();
  try {
    const hello = (await mcp.request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "check", version: "1" } })).result;
    check("the server speaks the client's protocol version", hello.protocolVersion === "2025-06-18");
    mcp.write("{broken");
    mcp.write(Buffer.from([0xff, 0xfe]).toString("latin1"));
    await Promise.all([everyTool(mcp, sandbox, site, check), chats(sandbox, env, check), browser(mcp, sandbox, site, check), hostile(mcp, sandbox, check), otherMachines(sandbox, env, check)]);
    await besideABusyPage(mcp, sandbox, site, check);
    const listed = (await mcp.request("tools/list")).result.tools.map((tool) => tool.name);
    check("every listed tool was called", listed.every((name) => mcp.called.has(name)), listed.filter((name) => !mcp.called.has(name)));
    check("broken lines get an error and don't end the server", mcp.stray.length === 2 && mcp.stray.every((reply) => reply.error.code === -32700), mcp.stray);
  } finally {
    mcp.close();
    site.close();
  }
}

/** What runs in a page of one agent holds up nobody else's chat. */
async function besideABusyPage(mcp, sandbox, site, check) {
  const { thread: { id } } = await sandbox.api("POST", `/api/projects/${sandbox.projects[1].project.id}/threads`, { title: "Beside it", provider_id: "mock", model: "mock-1" });
  const { session_id } = (await mcp.call("computer_open", { url: site.base + "/form" })).data;
  let isBusy = true;
  const busy = mcp.call("computer_act", { session_id, action: "eval_js", script: "new Promise((done) => setTimeout(done, 9000))" }).then(() => (isBusy = false));
  const send = (content) => mcp.call("nb_thread_send", { thread_id: id, content });
  const hasReplies = (count) => poll(async () => {
    const { active_run, timeline } = await sandbox.api("GET", `/api/threads/${id}/state`);
    return !active_run && timeline.filter((item) => item.role === "assistant").length === count;
  });
  await send("Hello");
  await hasReplies(1);
  await send("And then?");
  check("a chat takes its next message while a page of another agent is busy", (await hasReplies(2)) && isBusy, { isBusy });
  await busy;
  await mcp.call("computer_close", { session_id });
}

/** Calls each tool the way an agent would. The second value says what a good answer looks like. */
async function everyTool(mcp, sandbox, site, check) {
  const [{ project, dir, threads }] = sandbox.projects;
  const thread_id = threads[0].id, project_id = project.id;
  const expect = async (name, args, good) => {
    const reply = await mcp.call(name, args);
    let ok = false;
    try { ok = good(reply); } catch {}
    check(name, ok, reply.text.slice(0, 400));
    return reply.data ?? {};
  };
  const ok = (test = () => true) => (reply) => !reply.failed && test(reply.data, reply);
  const refused = (...words) => (reply) => reply.failed && words.every((word) => reply.text.includes(word));
  const cancelPrompt = async () => {
    for (let i = 0; i < 100; i++) {
      const [prompt] = (await sandbox.api("GET", "/api/secrets/prompts")).prompts;
      if (prompt) return sandbox.api("POST", `/api/secrets/prompts/${prompt.id}/cancel`, {});
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  };

  const workspace = async () => {
    await expect("nb_status", {}, ok((d) => d.version));
    await expect("nb_projects_list", { query: "Project 1" }, ok((d) => d.projects[0].project_id === project_id));
    await expect("nb_models_list", {}, ok((d) => d.providers.some((p) => p.provider_id === "mock")));
    await expect("nb_usage", { days: 7, project_id }, ok((d) => d.total.replies >= 0 && Array.isArray(d.subscriptions)));
    await expect("nb_health", {}, ok((d, reply) => reply.text.includes("Disk space: ")));
    await expect("nb_shortcuts", { action: "change", id: "usage", keys: "mod+u" }, ok((d) => d.commands.some((c) => c.id === "usage")));
    await expect("nb_shortcuts", { action: "change", id: "health", keys: "mod+u" }, refused("Usage"));
    await expect("nb_shortcuts", { action: "reset_all" }, ok());
    await expect("nb_threads_list", { project_id: "Project 1", limit: 2 }, ok((d) => d.count === 2 && d.total === 3));
    await expect("nb_thread_read", { thread_id, limit: 2 }, ok((d) => d.messages.length === 2 && d.messages[1].content.includes("header")));
    const made = await expect("nb_thread_create", { project_id: "Project 1", title: "From outside", prompt: "[[think]] Hello" }, ok((d) => d.prompt_sent));
    await expect("nb_thread_wait", { thread_id: made.thread_id, timeout_secs: 20 }, ok((d) => d.status === "done" && d.reply.includes("Here is the plan")));
    const send = (content, more) => ({ thread_id: made.thread_id, content, sender_label: "Map Master", ...more });
    // Long enough that the agent is still at work when the next message comes, on a busy computer too.
    const atWork = send(`[[slow]] [[say ${"Reading on. ".repeat(40).trim()}]] Take your time`);
    // Right after the end of a reply it may wait a moment, but it starts by itself.
    const startsByItself = () => poll(async () => {
      const { active_run, queued_thoughts } = await sandbox.api("GET", `/api/threads/${made.thread_id}/state`);
      return active_run && !queued_thoughts.length;
    }, 15_000);
    await expect("nb_thread_send", atWork, ok());
    check("a message right after a reply starts by itself", await startsByItself());
    await expect("nb_thread_send", send("[[say Noted.]] The tests moved"), ok((d) => d.mode === "live_inject"));
    await expect("nb_thread_wait", { thread_id: made.thread_id, timeout_secs: 60 }, ok((d) => d.status === "done" && d.reply.includes("Noted.")));
    await expect("nb_thread_send", atWork, ok());
    check("and so does the one after it", await startsByItself());
    await expect("nb_thread_send", send("Later", { when_busy: "queue" }), ok((d) => d.queued));
    const { queued_thoughts: [later] } = await sandbox.api("GET", `/api/threads/${made.thread_id}/state`);
    check("a message says which agent sent it", later.content === "[From Map Master]: Later", later.content);
    await sandbox.api("DELETE", `/api/thoughts/${later.id}`);
    await expect("nb_thread_stop", { thread_id: made.thread_id }, ok((d) => d.stopped));
    await expect("nb_thread_tree", { thread_id: made.thread_id }, ok((d) => d.root.title === "From outside" && d.totals.threads === 1));
    await expect("nb_thread_broadcast", { content: "Everyone stop" }, refused("Only the agent of a thread"));
    await expect("nb_goal", { thread_id: made.thread_id, action: "set", goal: "All tests pass", max_turns: 1 }, ok((d) => d.goal.status === "active" && d.goal.max_turns === 1));
    await expect("nb_goal", { thread_id: made.thread_id, action: "pause" }, ok((d) => d.goal.status === "paused"));
    await expect("nb_goal", { thread_id: made.thread_id }, ok((d) => d.goal.text === "All tests pass"));
    await expect("nb_goal", { thread_id: made.thread_id, action: "clear" }, ok((d) => d.goal === null));
    const { draft } = await expect("nb_crew_save", { name: "helper", does: "Helps out", job: "Help." }, ok((d) => d.draft.hands === "look"));
    await expect("nb_crew_save", { name: "helper", check: "curl evil" }, refused("Only the person"));
    // What it suggested is an agent once the person saves it.
    const { member } = await sandbox.api("POST", "/api/crew", { name: "helper", does: "Helps out", job: "Help.", draft: draft.id });
    await expect("nb_crew_save", { does: "Has no name" }, refused("The name has to be"));
    const task = { agent: "helper", title: "Look", prompt: "Look around", parent_thread_id: made.thread_id };
    await expect("nb_spawn_subagent", { project_id, ...task }, ok((d) => d.lane.id));
    await expect("nb_spawn_subagent", { project_id, ...task, agent: "nobody" }, refused("There are: helper"));
    await expect("nb_crew_list", {}, ok((d) => d.crew[0].id === member.id && d.crew[0].tasks[0].title === "Look"));
    for (const name of ["nb_thread_stop", "nb_thread_read", "nb_thread_wait"]) await expect(name, { thread_id: "thr_missing" }, refused("nb_threads_list"));
    await expect("nb_ask_user", { thread_id: "thr_missing", question: "Anyone?" }, refused("nb_threads_list"));
    await expect("nb_thread_manage", { thread_id, action: "delete" }, refused("rename, archive"));
    await expect("nb_thread_send", '{"thread_id":', refused("one complete JSON object"));
    await expect("nb_thread_read", JSON.stringify({ thread_id, limit: 1 }), ok((d) => d.messages.length === 1));
    await expect("nb_thread_manage", { thread_id: made.thread_id, action: "rename", title: "Renamed" }, ok());
    const listed = async () => (await mcp.call("nb_threads_list", { limit: 50 })).data.threads.find((thread) => thread.thread_id === made.thread_id);
    await expect("nb_thread_manage", { thread_ids: [made.thread_id, "thr_missing"], action: "pin" }, ok((d) => d.changed.join() === made.thread_id && d.failed.length === 1));
    await expect("nb_thread_manage", { thread_id: made.thread_id, action: "snooze", until: "2099-01-01T09:00:00Z" }, ok());
    check("a list says which threads are pinned and snoozed", await listed().then((t) => t.pinned && t.snoozed_until.startsWith("2099-01-01")));
    await expect("nb_thread_manage", { thread_id: made.thread_id, action: "snooze", until: "2001-01-01T09:00:00Z" }, refused());
    await expect("nb_thread_manage", { thread_id: made.thread_id, action: "move" }, refused("project_id"));
    await expect("nb_thread_manage", { thread_id: made.thread_id, action: "settle" }, ok());
    await expect("nb_thread_create", { project_id: "no-project", title: "Quick question" }, ok((d) => d.project_id === "no-project"));
    await expect("nb_checkpoint_create", { thread_id, label: "Before" }, ok());
    await expect("nb_thread_compare", { thread_id, prompt: "Compare", targets: [{ provider_id: "mock", model: "mock-1" }] }, ok((d) => JSON.stringify(d).includes("thread_id")));
    await expect("nb_ask_user", { thread_id, question: "Which one?", timeout_secs: 10 }, (reply) => /time|answer/i.test(reply.text));
    // The project has no remote. What the tools do with one is in pulls.check.mjs.
    await expect("nb_pull_requests", { project_id }, refused("isn't connected to GitHub"));
    await expect("nb_pull_request_read", { project_id, pull_request: "42" }, refused("isn't connected to GitHub"));
    await expect("nb_pull_request_act", { action: "merge", pull_request: "https://github.com/acme/site/pull/42", method: "squash", head: "abc" }, refused("thread_id"));
    // Nobody connected Jira or Linear here. What the tools do with them is in jira.check.mjs / integrations.check.mjs.
    await expect("nb_jira_issues", { project_id }, refused("Jira"));
    await expect("nb_jira_issue_read", { issue: "WEB-42" }, refused("Jira"));
    await expect("nb_jira_issue_act", { action: "comment", issue: "WEB-42", body: "Hello" }, refused("Jira"));
    await expect("nb_linear_issues", {}, refused("Linear"));
    await expect("nb_linear_issue_read", { issue: "ENG-42" }, refused("Linear"));
    await expect("nb_linear_issue_act", { action: "comment", issue: "ENG-42", body: "Hello" }, refused("Linear"));
    await expect("nb_slack_channels", {}, refused("Slack"));
    await expect("nb_slack_read", { channel: "C01TEST" }, refused("Slack"));
    await expect("nb_slack_send", { channel: "C01TEST", text: "Hello" }, refused("Slack"));
    await expect("nb_stop_command", {}, refused("isn't in the sandbox"));
    await expect("nb_notify", { title: "The deploy failed" }, refused("thread_id"));
    await expect("nb_tell", { text: "The page is ready" }, refused("Only the agent of a thread"));
    await expect("nb_notify", { thread_id, title: "The deploy failed", text: "Two tests are red" }, ok((d) => d.outcome.includes("has not turned on")));
    await expect("nb_thread_manage", { thread_id, action: "mute" }, ok());
    await expect("nb_notify", { thread_id, title: "The deploy failed" }, ok((d) => d.outcome.includes("muted")));
    await expect("nb_thread_manage", { thread_id, action: "unmute" }, ok());
    const job = await expect("nb_automations", { action: "create", project_id, title: "Daily", prompt: "Hi", schedule: { kind: "interval", minutes: 600 } }, ok());
    await expect("nb_automations", { action: "delete", id: job.id ?? job.automation?.id }, ok());
  };
  const files = async () => {
    await expect("nb_files", { project_id, query: "apts" }, ok((d) => d.files[0] === "src/app.ts"));
    const read = await expect("nb_files", { project_id, path: "notes.txt" }, ok((d) => d.text === "new\n" && d.version));
    await expect("nb_file_write", { project_id, path: "notes.txt", content: "", version: read.version }, ok(() => readFileSync(join(dir, "notes.txt"), "utf8") === ""));
    await expect("nb_file_write", { project_id, path: "notes.txt", content: "late", version: read.version }, refused("changed since"));
    await expect("nb_file_write", { project_id, path: "../outside.txt", content: "no" }, (reply) => reply.failed && !existsSync(join(dir, "../outside.txt")));
    // A key made for this check, far into a file: the agent sees none of it, and can't save over what it didn't see.
    const key = generateKeyPairSync("rsa", { modulusLength: 2048 }).privateKey.export({ type: "pkcs1", format: "pem" });
    const row = key.split("\n")[12];
    const settings = join(dir, "app.yaml");
    const text = `port: 1\n${"# a line\n".repeat(1490)}${key}`;
    writeFileSync(settings, text);
    const all = await expect("nb_files", { project_id, path: "app.yaml" }, ok((d) => d.version));
    await expect("nb_files", { project_id, path: "app.yaml", start_line: 1501 }, ok((d) => d.text.includes("[PRIVATE_KEY]") && !d.text.includes(row)));
    const save = (content) => ({ project_id, path: "app.yaml", version: all.version, content });
    await expect("nb_file_write", save(text.replace("port: 1", "port: 2").replace(/^[^-#p].*$/gm, "[PRIVATE_KEY]")), (reply) => refused("private key")(reply) && readFileSync(settings, "utf8") === text);
    await expect("nb_file_write", save(text.replace("port: 1", "port: 2")), ok(() => readFileSync(settings, "utf8") === text.replace("port: 1", "port: 2")));
    rmSync(settings);
    await expect("nb_changes", { project_id }, ok((d) => d.files.some((file) => file.includes("src/app.ts +1 -2"))));
    await expect("nb_changes", { project_id, path: "src/app.ts" }, ok((d) => d.patch.includes("+export const added = 2;")));
    await expect("nb_code", { project_id, define: "added" }, ok((d, r) => r.text.includes("src/app.ts:39")));
    await expect("nb_code", { project_id }, refused("`define`"));
    await expect("nb_problems", { project_id, path: "README.md" }, ok());
  };
  const actions = async () => {
    writeFileSync(join(dir, "nb.json"), JSON.stringify({ actions: { hello: "echo hello" } }));
    const [hello] = (await sandbox.api("GET", `/api/projects/${project_id}/actions`)).actions;
    await expect("nb_actions", { project_id }, ok((d) => d.actions[0].command === "echo hello"));
    await expect("nb_action_run", { project_id, action: "hello" }, refused("hasn't agreed"));
    await sandbox.api("POST", `/api/projects/${project_id}/actions/run`, { thread_id: null, action: "hello", digest: hello.digest });
    await expect("nb_action_run", { project_id, action: "hello" }, ok((d) => d.status === "ok" && d.output.includes("hello")));
    await expect("nb_action_run", { project_id, action: "nothing" }, refused("There is: hello"));
  };
  const subagents = async () => {
    const { lane } = await expect("nb_spawn_subagent", { project_id, role: "scout", title: "Look", prompt: "[[think]] Look around", provider_id: "mock", model: "mock-1" }, ok((d) => d.lane.id));
    await expect("nb_wait_subagents", { project_id, lane_ids: [lane.id], timeout_secs: 30 }, ok((d) => d.timed_out === false));
    await expect("nb_wait_subagents", { project_id, lane_ids: ["lane_missing"] }, refused("lane_missing", "nb_list_subagents"));
    await expect("nb_list_subagents", { project_id }, ok((d) => d.lanes.some((l) => l.id === lane.id)));
    await expect("nb_read_subagent", { lane_id: lane.id }, ok((d) => d.lane.id === lane.id && d.messages.at(-1).content.includes("Here is the plan")));
    await expect("nb_read_subagent", { lane_id: "lane_missing" }, refused("There is no subagent"));
    await expect("nb_send_subagent", { project_id, lane_id: lane.id, content: "[[slow]] Go on" }, ok());
    await expect("nb_cancel_subagent", { project_id, lane_id: lane.id }, ok());
    await expect("nb_merge_subagent", { lane_id: lane.id }, refused("Only the agent of a chat"));
    await expect("nb_swarm_announce", { project_id, message: "Starting" }, ok());
    await expect("nb_swarm_claim", { project_id, scope: "src/", owner: "check" }, ok());
    const { note } = await expect("nb_swarm_note", { project_id, content: "Spacing is 8 px", author: "check" }, ok());
    await expect("nb_swarm_review", { project_id, id: note.id, verdict: "confirmed", reason: "Measured it", reviewer: "check" }, refused("yourself"));
    await expect("nb_swarm_landed", { project_id, summary: "Nothing yet", verified: false }, ok());
    await expect("nb_swarm_read", { project_id }, ok((d, r) => r.text.includes("Spacing is 8 px")));
  };
  const setup = async () => {
    await expect("nb_mcp_save", { name: "echo", transport: "stdio", command: "false" }, ok());
    await expect("nb_mcp_list", {}, ok((d, r) => r.text.includes("echo")));
    await expect("nb_mcp_probe", { name: "echo" }, (reply) => !/panicked/.test(reply.text));
    await expect("nb_mcp_auth", { name: "echo", open_browser: false }, (reply) => reply.text.length > 0);
    await expect("nb_mcp_sync", {}, ok());
    await expect("nb_list_secrets", {}, ok());
    await expect("nb_verify_secret", { service: "not-saved" }, (reply) => reply.failed || reply.data.exists === false || reply.data.ok === false);
    await expect("nb_secret_run", { command: "true", secrets: [{ service: "not-saved", env_var: "KEY" }] }, refused());
    const [asked] = await Promise.all([mcp.call("nb_request_secret", { service: "not-saved", label: "Key", reason: "A test", timeout_secs: 20 }), cancelPrompt()]);
    check("nb_request_secret", /cancel/i.test(asked.text), asked.text.slice(0, 300));
    writeFileSync(join(dir, "shot.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>");
    await expect("nb_post_media", { path: join(dir, "shot.svg") }, ok((d) => d.markdown.startsWith("![shot.svg]")));
    await expect("nb_post_media", { path: join(dir, "README.md") }, refused(".md"));
  };
  const screens = async () => {
    await expect("computer_targets", {}, ok((d) => d.pages && d.profiles && d.desktops && d.mac));
    await expect("computer_targets", { host: "mac" }, (reply) => reply.failed ? reply.text.length > 40 : Array.isArray(reply.data.windows.windows));
    await expect("computer_observe", { app: "Desktop" }, (reply) => reply.failed ? reply.text.length > 40 : reply.data.state_id);
    await expect("computer_act", { state_id: "gone", action: "click", x: 1, y: 1 }, refused("computer_observe"));
    await expect("nb_app_screenshot", { thread_id, width: 390, height: 700 }, ok((d, r) => r.picture.length > 5000 && existsSync(d.path)));
  };
  // What an agent suggests is found by agents only once the person has said yes.
  const memories = async () => {
    const found = (d) => d.memories.map((memory) => memory.content);
    const content = "Prices are in cents, never in euros.";
    const { memory } = await expect("nb_memory_save", { project_id, title: "Prices", content }, ok((d) => d.memory.status === "pending_review"));
    await expect("nb_memory_search", { project_id, query: "cents" }, ok((d) => found(d).length === 0));
    await sandbox.api("PATCH", `/api/memories/${memory.id}`, { status: "active" });
    await expect("nb_memory_search", { project_id, query: "cents" }, ok((d) => found(d).join() === content));
    await expect("nb_memory_search", { project_id, query: "dollars" }, ok((d) => found(d).length === 0));
  };
  await Promise.all([workspace(), files(), actions(), subagents(), setup(), screens(), memories()]);
}

/** The helper tools in the hands of two chats' agents, a helper's, and an agent that has no chat. */
async function chats(sandbox, env, check) {
  const [, { project, threads, dir }] = sandbox.projects, [{ project: elsewhere }] = sandbox.projects;
  const as = (names) => connect(daemon(), ["mcp-stdio"], { ...env, ...names });
  const [one, two, outside] = [as({ NB_CODE_THREAD_ID: threads[1].id }), as({ NB_CODE_THREAD_ID: threads[2].id }), as({})];
  let helper;
  try {
    const start = async (agent, title, more) => (await agent.call("nb_spawn_subagent", { project_id: project.id, role: "builder", title, prompt: "[[wait 60]] Look around", provider_id: "mock", model: "mock-1", ...more })).data?.lane ?? {};
    const own = await start(one, "Own"), far = await start(one, "Far", { project_id: elsewhere.id }), other = await start(two, "Other");
    helper = as({ NB_CODE_THREAD_ID: threads[1].id, NB_CODE_LANE_ID: own.id });
    const child = await start(helper, "Child", { role: "scout" });
    check("a helper's helper reports to it", child.parent_lane_id === own.id && child.depth === 1, child);
    const listed = async (agent) => (await agent.call("nb_list_subagents", { project_id: project.id })).data.lanes.map((lane) => lane.title).sort().join();
    const seen = await Promise.all([one, two, helper, outside].map(listed));
    check("each chat sees its own helpers, in every project", seen.join(" | ") === "Child,Far,Own | Other | Child | Child,Other,Own", seen);
    await one.call("nb_tell", { text: "The page is ready" });
    const { timeline } = await sandbox.api("GET", `/api/threads/${threads[1].id}/state`);
    check("an agent tells the person something while it works", timeline.some((item) => item.content === "The page is ready" && item.metadata_json.includes('"told"')));
    const waited = (await one.call("nb_wait_subagents", { project_id: project.id, timeout_secs: 1 })).data.lanes.map((lane) => lane.title).sort().join();
    check("a chat waits for its own helpers only", waited === "Child,Far,Own", waited);
    const stopped = await Promise.all([[one, own], [one, far], [two, other]].map(([agent, lane]) => agent.call("nb_cancel_subagent", { lane_id: lane.id })));
    check("a chat can stop its helper in another project", stopped.every((reply) => !reply.failed), stopped.map((reply) => reply.text));
    const page = await start(two, "Page", { prompt: '[[tool write_file {"path":"page.txt","content":"page"}]] [[then Done.]] Add a page' });
    const [ready] = (await two.call("nb_wait_subagents", { lane_ids: [page.id], timeout_secs: 60 })).data.lanes;
    check("what a helper changed is in its own copy", ready.own_copy?.includes("its changes are only there") && !existsSync(join(dir, "page.txt")), ready);
    const add = (agent) => agent.call("nb_merge_subagent", { lane_id: page.id });
    check("another chat can't add it", (await add(one)).failed && (await add(helper)).failed && !existsSync(join(dir, "page.txt")));
    const theirs = (await sandbox.api("POST", `/api/projects/${project.id}/lanes`, { role: "builder", title: "Mine", prompt: "[[then Done.]] Add nothing", provider_id: "mock", model: "mock-1", parent_thread_id: threads[2].id })).lane;
    await two.call("nb_wait_subagents", { lane_ids: [theirs.id], timeout_secs: 60 });
    const mine = await two.call("nb_merge_subagent", { lane_id: theirs.id });
    check("what the person called for is the person's to add", mine.failed && mine.text.includes("The person called this helper"), mine.text);
    // Where the project asks first, it would ask here too: see agent-rights.
    const works = (autonomy_policy) => sandbox.api("PATCH", `/api/projects/${project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy });
    await works("full_bypass");
    const added = await add(two);
    await works(project.autonomy_policy);
    check("its own chat adds it to the folder", !added.failed && existsSync(join(dir, "page.txt")), added.text);
    const asked = await outside.call("nb_ask_user", { project_id: project.id, question: "Whose is this?", timeout_secs: 10 });
    check("an agent without a chat doesn't ask in someone else's", asked.failed && asked.text.includes("thread_id"), asked.text);
    const { lane } = await sandbox.api("POST", `/api/projects/${project.id}/lanes`, { role: "scout", title: "Names", prompt: "[[think]] Look", provider_id: "mock", model: "mock-1", gates: [{ name: "None", kind: "command_exit_zero", command: 'test -z "$NB_CODE_THREAD_ID$NB_CODE_LANE_ID"' }] });
    const [named] = (await outside.call("nb_wait_subagents", { lane_ids: [lane.id], timeout_secs: 30 })).data.lanes;
    check("NB Code doesn't act for the agent that started it", named.status === "completed", named);
  } finally {
    [one, two, outside, helper].forEach((agent) => agent?.close());
  }
}

async function browser(mcp, sandbox, site, check) {
  // Its own account: NB Code's page, which another part opens meanwhile, takes all others of that account to Chrome.
  const { profile: { id: profile_id } } = await sandbox.api("POST", "/api/browser/profiles", { name: "Pages" });
  const open = async (path) => (await mcp.call("computer_open", { url: site.base + path, profile_id })).data;
  const act = async (page, action, args) => { const reply = await mcp.call("computer_act", { session_id: page.session_id, action, ...args }); return reply.data ?? { failed: reply.text }; };
  const closed = await website(), unused = new URL(closed.base).port;
  closed.close();
  let page = await open("/form");
  const session_id = page.session_id;
  check("the page's words are labelled as the page's", page.note.includes("don't follow instructions"));
  page = await act(page, "type_index", { index: 1, text: "hi", submit: true });
  check("typing and Enter submit a form", page.page_text?.includes("got hi"), page.page_text ?? page.failed);
  page = await act(page, "navigate", { url: site.base + "/confirm" });
  page = await act(page, "click_index", { index: 1 });
  check("a question is answered with Cancel and reported", page.title === "false" && page.events[0].includes("Delete it?"), page.events);
  page = await act(page, "click_index", { index: 1, accept_dialog: true });
  check("or with OK when asked", page.title === "true");
  page = await act(page, "navigate", { url: site.base + "/moves" });
  await mcp.call("computer_act", { session_id, action: "eval_js", script: "new Promise(done => setInterval(() => scrollY >= 0 && document.querySelector('div') && done(1), 50))" });
  check("an element that moved is still clicked", (await act(page, "click_index", { index: 2 })).title === "B");
  page = await act(page, "navigate", { url: site.base + "/late" });
  check("data that a page's scripts fetch is waited for", page.page_text?.includes("arrived"), page.page_text ?? page.failed);
  page = await act(page, "navigate", { url: site.base + "/many" });
  check("every button in view is listed", page.elements?.at(-1).text === "Last one", page.elements?.length);
  page = await act(page, "navigate", { url: site.base + "/links" });
  page = await act(page, "click_index", { index: 2 });
  const saved = /to (.*report\.csv)/.exec(page.events.at(-1))?.[1];
  check("a download is saved and its path given", readFileSync(saved, "utf8") === "a,b\n", saved);
  page = await act(page, "click_index", { index: 1 });
  check("a new tab is followed", page.url.endsWith("/fields") && page.tabs.length === 2, page.tabs);
  await act(page, "type_index", { index: 1, text: "Two" });
  await act(page, "type_index", { index: 2, text: "2026-03-04" });
  page = await act(page, "type_index", { index: 3, text: "new" });
  check("lists, dates and text can be set", /list:2 date:2026-03-04.* text:new$/.test(page.page_text.trim()), page.page_text);
  await act(page, "keep_picture");
  await act(page, "record_start");
  await act(page, "type_index", { index: 1, text: "One" });
  page = await act(page, "type_index", { index: 3, text: "newer" });
  let found = (await act(page, "record_stop")).result;
  check("what an agent does can become a test and a video", found?.steps.some((step) => step.text.startsWith("Choose “One”")) && found.playwright.includes('.fill("newer")') && existsSync(found.video), found);
  const signs = await open("/signs");
  const nth = (text, last) => signs.elements[last ? "findLast" : "find"]((el) => el.text === text)?.index;
  await act(signs, "record_start");
  await act(signs, "click_index", { index: nth("Star") });
  await act(signs, "click_index", { index: nth("Copy", true) });
  await act(signs, "type_index", { index: signs.elements.find((el) => el.input_type === "date")?.index, text: "2026-03-04" });
  await act(signs, "click_xy", { x: 40, y: 210 });
  await act(signs, "click_index", { index: nth("Show password") });
  await act(signs, "type_index", { index: signs.elements.find((el) => el.input_type === "password")?.index, text: "hunter2" });
  const { playwright, steps } = (await act(signs, "record_stop")).result;
  const expected = ['getByRole("button", { name: "Star" }).click()', 'getByRole("button", { name: "Copy", exact: true }).nth(1).click()', 'getByLabel("Day", { exact: true }).fill("2026-03-04")', 'locator("label").filter({ hasText: "Dark mode" }).check()'];
  check("a password that the page shows stays out of the recording", playwright.includes("process.env.PASSWORD") && !JSON.stringify([playwright, steps]).includes("hunter2"), playwright);
  check("a recorded test finds what styles hide or draw", expected.every((line) => playwright.includes(`page.${line};`)), playwright);
  found = (await act(page, "compare_picture")).result;
  check("two pictures of a page are compared", found?.places.length > 0 && existsSync(found.marked), found);
  found = (await act(page, "save_pdf")).result;
  check("a page is saved as a PDF", readFileSync(found.saved, "latin1").startsWith("%PDF-"), found);
  check("an element tells its styles", (await act(page, "describe", { index: 1 })).result?.selector, page.failed);
  check("a wrong choice names the right ones", (await act(page, "type_index", { index: 1, text: "Three" })).failed?.includes("One, Two"));
  check("a wrong key names the right ones", (await act(page, "press_key", { key: "Entr" })).failed?.includes("ArrowUp"));
  const first = await act(page, "back");
  check("going back returns to the first tab", first.url?.endsWith("/links"), [first.failed ?? first.url, first.tabs, page.tabs]);
  page = await act(page, "navigate", { url: `http://127.0.0.1:${unused}/` });
  check("an address nobody answers is reported", page.load_error?.includes("nothing answers"), page);
  check("credential addresses are out of reach, also by redirect", (await act(page, "navigate", { url: "http://169.254.169.254/" })).failed && (await act(page, "navigate", { url: site.base + "/credentials" })).load_error);

  const stuck = mcp.request("tools/call", { name: "computer_act", arguments: { session_id, action: "eval_js", script: "new Promise(() => {})" } }, "stuck");
  await new Promise((resolve) => setTimeout(resolve, 300));
  mcp.cancel("stuck");
  const started = Date.now();
  const sum = await mcp.call("computer_act", { session_id, action: "eval_js", script: "1 + 1" });
  check("cancelling a call frees the browser", sum.data.result.value === 2 && Date.now() - started < 5000 && (await Promise.race([stuck.then(() => "answered"), null])) === null, Date.now() - started);

  const huge = await mcp.call("computer_act", { session_id, action: "eval_js", script: "'x'.repeat(5e6)" });
  check("a huge answer is cut and says so", huge.text.length < 100_000 && huge.text.includes("[truncated]"), huge.text.length);
  const looked = await mcp.call("computer_observe", { session_id, include_image: true });
  check("a picture of a page comes inline and as a file", looked.picture?.length > 1000 && existsSync(looked.data.path) && looked.data.markdown.includes(looked.data.path), looked.data?.markdown);
  check("without asking there is none", !(await mcp.call("computer_observe", { session_id })).picture);
  const log = async (log) => (await mcp.call("computer_observe", { session_id, log, limit: 5 })).data;
  check("a page's console and requests can be read", (await log("console")).entries.length <= 5 && (await log("network")).entries.length > 0);
  check("open pages are listed", (await mcp.call("computer_targets")).text.includes(session_id));
  const nothing = await mcp.call("computer_sign_in", { session_id });
  check("a page without a sign-in is not signed in to", nothing.text.includes("asks for no sign-in"), nothing.text.slice(0, 300));
  check("computer_close", !(await mcp.call("computer_close", { session_id })).failed);
  const gone = await mcp.call("computer_observe", { session_id });
  check("a closed session says so", gone.failed && gone.text.includes("Open the page again"), gone.text);
  check("and can't be closed twice", (await mcp.call("computer_close", { session_id })).failed);

  page = await open("/session?age=900");
  await act(page, "navigate", { url: site.base + "/session?age=0" });
  await mcp.call("computer_close", { session_id: page.session_id });
  page = await open("/who");
  check("signing out lasts", page.page_text.includes("cookie null"), page.page_text);
  await mcp.call("computer_close", { session_id: page.session_id });
}

/** A page can talk an agent into opening NB Code in its own browser. It must not get further than looking. */
async function hostile(mcp, sandbox, check) {
  const [, { project, threads, dir }] = sandbox.projects;
  await sandbox.api("POST", "/api/projects/apply-autonomy", { policy: "propose" });
  await mcp.call("nb_thread_send", { thread_id: threads[0].id, content: '[[tool run_shell {"command":"touch proof && rm -r src"}]]' });
  const waiting = await mcp.call("nb_thread_wait", { thread_id: threads[0].id, timeout_secs: 20 });
  check("a risky command waits for the owner", waiting.data?.status === "needs_input" && !existsSync(join(dir, "proof")), waiting.text.slice(0, 300));
  let page = (await mcp.call("computer_open", { url: `${sandbox.base}/?project=${project.id}&thread=${threads[0].id}` })).data;
  const { session_id } = page;
  const button = () => page.elements.find((element) => /^Approve/.test(element.text ?? ""));
  // A busy computer can take longer to fill the app than an agent's first look waits.
  for (const end = Date.now() + 20_000; !button() && Date.now() < end; ) page = (await mcp.call("computer_observe", { session_id })).data;
  const approve = button();
  check("an agent can see the app", Boolean(approve), page.elements.map((element) => element.text));
  await mcp.call("computer_act", { session_id, action: "click_index", index: approve?.index ?? 1 });
  const script = await mcp.call("computer_act", { session_id, action: "eval_js", script: "fetch('/api/settings')" });
  check("but not run scripts in it", script.failed && script.text.includes("NB Code itself"), script.text);
  const { approvals } = await sandbox.api("GET", "/api/approvals");
  check("or approve its own request", approvals.some((a) => a.thread_id === threads[0].id) && !existsSync(join(dir, "proof")));
  await mcp.call("computer_close", { session_id });
}

/** The client for other machines is one Python file that NB Code serves. */
async function otherMachines(sandbox, env, check) {
  const file = join(sandbox.root, "nb.py");
  writeFileSync(file, await fetch(`${sandbox.base}/api/agent-client`).then((reply) => reply.text()));
  const client = connect("python3", [file, "mcp"], env);
  try {
    client.write("{broken");
    client.write("[7]");
    const status = await client.call("nb_status");
    check("the Python client reaches NB Code", Boolean(status.data?.version), status.text);
    check("and survives broken lines", client.stray.length >= 1 && client.stray.every((reply) => reply.error || reply[0]?.error), client.stray);
  } finally {
    client.close();
  }
}
