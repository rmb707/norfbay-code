// Integrations settings (GitLab, Linear, Jira, Slack), the Linear tab in the list, Linear under #,
// and phone-width layout. The pages get mocked answers; requests from Slack reach the real server, signed with a made-up secret.
import { execFileSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

const MOCK_TEAMS = [
  {
    id: "team-eng",
    key: "ENG",
    name: "Engineering",
    states: [
      { id: "state-todo", name: "Todo", type: "unstarted" },
      { id: "state-prog", name: "In Progress", type: "started" },
    ],
  },
  {
    id: "team-ops",
    key: "OPS",
    name: "Operations",
    states: [{ id: "state-ops-todo", name: "Todo", type: "unstarted" }],
  },
];

const MOCK_ISSUES = [
  {
    id: "issue-1",
    identifier: "ENG-101",
    title: "Fix login redirect loop",
    description: "Redirect loses the return URL after sign-in.",
    url: "https://linear.example.com/example/issue/ENG-101",
    branch_name: "eng-101-fix-login-redirect",
    priority: 2,
    state: { id: "state-prog", name: "In Progress", type: "started" },
    team: { id: "team-eng", key: "ENG", name: "Engineering" },
    assignee: "demo-user",
    updated_at: new Date().toISOString(),
  },
  {
    id: "issue-2",
    identifier: "OPS-204",
    title: "Rotate webhook health check",
    description: "Keep the check quiet during deploys.",
    url: "https://linear.example.com/example/issue/OPS-204",
    branch_name: "ops-204-rotate-webhook-health-check",
    priority: 3,
    state: { id: "state-todo", name: "Todo", type: "unstarted" },
    team: { id: "team-ops", key: "OPS", name: "Operations" },
    assignee: null,
    updated_at: new Date().toISOString(),
  },
];

function createMockState(projectId, threadTemplate) {
  return {
    github: {
      host: "github.com",
      installed: true,
      signed_in: true,
      active_account: "demo-gh",
      accounts: [{ login: "demo-gh", active: true }],
      sign_in_command: "gh auth login",
      mcp_configured: false,
      mcp_enabled: false,
      mcp_connected: false,
      mcp_tool_count: 0,
    },
    gitlab: { enabled: false, host: "gitlab.com", configured: false, auth_source: "none", viewer: null },
    linear: { enabled: false, configured: false, auth_source: "none", default_team_id: null, viewer: null },
    slack: {
      enabled: false,
      mode: "socket",
      allowed_users: [],
      allowed_channels: [],
      default_project_id: null,
      channel_projects: {},
      workspace: null,
      has_signing_secret: false,
      has_bot_token: false,
      has_app_token: false,
      socket_status: "disconnected",
      socket_error: null,
      webhook_path: "/api/webhooks/slack",
      port: "7337",
    },
    calls: [],
    projectId,
    threadTemplate,
  };
}

function attachMock(page, base, state) {
  return page.serve(`${base}/api/integrations`, async (request) => {
    const url = new URL(request.url);
    const path = url.pathname;
    const method = request.method.toUpperCase();
    const rawBody = method === "PUT" || method === "POST" ? await request.text() : "";
    const body = rawBody ? JSON.parse(rawBody) : {};
    state.calls.push({ method, path, search: url.search, body });

    if (path === "/api/integrations/github") {
      return Response.json(state.github);
    }

    if (path === "/api/integrations/github/test" && method === "POST") {
      return Response.json({ ...state.github, ok: state.github.signed_in });
    }

    if (path === "/api/integrations/gitlab") {
      if (method === "GET") return Response.json(state.gitlab);
      if (method === "PUT") {
        if (typeof body.enabled === "boolean") state.gitlab.enabled = body.enabled;
        if (typeof body.host === "string") state.gitlab.host = body.host;
        if (typeof body.token === "string" && body.token.length > 0) state.gitlab.configured = true;
        return Response.json(state.gitlab);
      }
      if (method === "DELETE") {
        state.gitlab = { enabled: false, host: "gitlab.com", configured: false, viewer: null };
        return Response.json(state.gitlab);
      }
    }

    if (path === "/api/integrations/gitlab/test" && method === "POST") {
      state.gitlab.viewer = "demo-reviewer";
      state.gitlab.host = body.host || state.gitlab.host;
      return Response.json({ ok: true, viewer: state.gitlab.viewer, host: state.gitlab.host });
    }

    if (path === "/api/integrations/linear") {
      if (method === "GET") return Response.json(state.linear);
      if (method === "PUT") {
        if (typeof body.enabled === "boolean") state.linear.enabled = body.enabled;
        if (typeof body.api_key === "string" && body.api_key.length > 0) state.linear.configured = true;
        if ("default_team_id" in body) state.linear.default_team_id = body.default_team_id ?? null;
        return Response.json(state.linear);
      }
      if (method === "DELETE") {
        state.linear = { enabled: false, configured: false, default_team_id: null, viewer: null };
        return Response.json(state.linear);
      }
    }

    if (path === "/api/integrations/linear/test" && method === "POST") {
      state.linear.viewer = "Demo Member";
      return Response.json({
        ok: true,
        viewer: state.linear.viewer,
        teams: MOCK_TEAMS.map(({ id, key, name }) => ({ id, key, name })),
      });
    }

    if (path === "/api/integrations/linear/teams" && method === "GET") {
      return Response.json({ teams: state.linear.configured ? MOCK_TEAMS : [] });
    }

    if (path === "/api/integrations/linear/issues" && method === "GET") {
      const q = (url.searchParams.get("q") ?? "").trim().toLowerCase();
      const mine = url.searchParams.get("mine") === "true";
      const issues = MOCK_ISSUES.filter((issue) => {
        if (mine && !issue.assignee) return false;
        if (!q) return true;
        return `${issue.identifier} ${issue.title}`.toLowerCase().includes(q);
      });
      return Response.json({ issues });
    }

    if (path === "/api/integrations/linear/start-thread" && method === "POST") {
      const issue = MOCK_ISSUES.find((item) => item.id === body.issue_id) ?? MOCK_ISSUES[0];
      return Response.json({
        thread: {
          ...state.threadTemplate,
          project_id: body.project_id ?? state.projectId,
          title: `${issue.identifier} ${issue.title}`,
        },
        issue,
      });
    }

    if (path === "/api/integrations/slack") {
      if (method === "GET") return Response.json(state.slack);
      if (method === "PUT") {
        if (typeof body.enabled === "boolean") state.slack.enabled = body.enabled;
        if (body.mode === "socket" || body.mode === "webhook") state.slack.mode = body.mode;
        if (Array.isArray(body.allowed_users)) state.slack.allowed_users = body.allowed_users;
        if (Array.isArray(body.allowed_channels)) state.slack.allowed_channels = body.allowed_channels;
        if ("default_project_id" in body) state.slack.default_project_id = body.default_project_id ?? null;
        if (body.channel_projects && typeof body.channel_projects === "object") state.slack.channel_projects = body.channel_projects;
        if (typeof body.signing_secret === "string" && body.signing_secret.length > 0) {
          state.slack.has_signing_secret = true;
        }
        if (typeof body.bot_token === "string" && body.bot_token.length > 0) {
          state.slack.has_bot_token = true;
        }
        if (typeof body.app_token === "string" && body.app_token.length > 0) {
          state.slack.has_app_token = true;
          state.slack.socket_status = "connected";
        }
        return Response.json(state.slack);
      }
      if (method === "DELETE") {
        state.slack = {
          enabled: false,
          allowed_users: [],
          allowed_channels: [],
          default_project_id: null,
          workspace: null,
          has_signing_secret: false,
          has_bot_token: false,
          webhook_path: "/api/webhooks/slack",
          port: "7337",
        };
        return Response.json(state.slack);
      }
    }

    if (path === "/api/integrations/slack/test" && method === "POST") {
      state.slack.workspace = "example-workspace";
      return Response.json({
        ok: true,
        workspace: "example-workspace",
        user: "example-bot",
        bot_id: "BEXAMPLE1",
      });
    }

    if (path === "/api/integrations/slack/directory" && method === "GET") {
      return Response.json({
        users: [
          { id: "UEXAMPLE1", name: "alex", real_name: "Alex Chen", display_name: "Alex" },
          { id: "UEXAMPLE2", name: "zoe", real_name: "Zoe Smith", display_name: "Zoe" },
        ],
        channels: [
          { id: "CEXAMPLE1", name: "engineering", is_private: false, is_im: false },
          { id: "CEXAMPLE2", name: "releases", is_private: true, is_im: false },
        ],
        warning: null,
      });
    }

    return Response.json({ error: `Unexpected mocked route: ${method} ${path}` }, { status: 404 });
  });
}

export default async function ({ sandbox, chrome, check }) {
  const [{ project, threads }] = sandbox.projects;
  const state = createMockState(project.id, threads[0]);
  await fromSlack({ sandbox, chrome, check, project });
  const page = await chrome.page(sandbox.base, "desktop");
  await attachMock(page, sandbox.base, state);

  const modal = "document.querySelector('[data-settings-modal]')";
  const card = (id) => `document.querySelector('[data-integration-card="${id}"]')`;
  const expandCard = async (id) => {
    const isOpen = await page.ev(`${card(id)}.querySelector('button[aria-expanded]')?.getAttribute('aria-expanded') === 'true'`);
    if (!isOpen) await page.ev(`${card(id)}.querySelector('button[aria-expanded]').click()`);
    await page.until(`${card(id)}.querySelector('button[aria-expanded="true"]')`);
  };
  const clickInCard = async (id, text) => {
    await page.ev(
      `[...${card(id)}.querySelectorAll('button')].find((b) => b.textContent.trim() === ${JSON.stringify(text)}).click()`,
    );
  };
  const fill = async (selector, text) => {
    await page.ev(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); el.focus(); el.select(); })()`);
    await page.type(text);
  };

  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await page.key(",", "m");
  await page.until(modal);
  await page.settled();
  await page.click('[data-settings-tab="integrations"]');
  await page.until("document.querySelector('[data-integrations-settings]')");
  await page.until(`${card("github")} && ${card("gitlab")} && ${card("linear")} && ${card("jira")} && ${card("slack")}`);

  // 1. Unified Integrations tab renders all 5 built-in cards (GitHub, GitLab, Linear, Jira, Slack) without a separate Connectors tab or duplicate catalog entries.
  const unifiedOk = await page.ev(`(() => {
    const ids = ['github', 'gitlab', 'linear', 'jira', 'slack'];
    const allPresent = ids.every((id) => {
      const el = document.querySelector('[data-integration-card="' + id + '"]');
      return el && el.querySelector('[data-integration-status]');
    });
    const noSeparateConnectorsTab = !document.querySelector('[data-settings-tab="connectors"]');
    const noDuplicateCatalog = !document.querySelector('[data-catalog-server="github"]') && !document.querySelector('[data-catalog-server="linear"]');
    const githubConnected = document.querySelector('[data-integration-card="github"]').textContent.includes('@demo-gh');
    return allPresent && noSeparateConnectorsTab && noDuplicateCatalog && githubConnected;
  })()`);
  check("Unified Integrations renders GitHub, GitLab, Linear, Jira and Slack with no duplicate Connectors tab or catalog entries", unifiedOk);

  // 2. GitLab save (self-hosted host + token) + Test connection -> Connected badge + viewer shown + token cleared.
  await expandCard("gitlab");
  const gitlabSecret = "example-gl-token";
  await fill('[data-integration-card="gitlab"] input[aria-label="GitLab host"]', "gitlab.example.com");
  await fill('[data-integration-card="gitlab"] input[aria-label="GitLab personal access token"]', gitlabSecret);
  await clickInCard("gitlab", "Save");
  await page.until(`${card("gitlab")}.textContent.includes("GitLab settings saved.")`);
  // Saving a first token turns the connection on.
  await page.until(`${card("gitlab")}.querySelector('[data-integration-status="Connected"]')`);
  await clickInCard("gitlab", "Test connection");
  await page.until(`${card("gitlab")}.textContent.includes("demo-reviewer")`);
  const gitlabTokenValue = await page.ev(
    `document.querySelector('[data-integration-card="gitlab"] input[aria-label="GitLab personal access token"]').value`,
  );
  const gitlabText = await page.ev(`${card("gitlab")}.textContent`);
  check(
    "GitLab save and test shows Connected badge, viewer handle, and clears the token input",
    gitlabTokenValue === "" && gitlabText.includes("demo-reviewer") && !gitlabText.includes(gitlabSecret),
  );

  // 3. Linear save API key + Test connection -> team selector populates.
  await expandCard("linear");
  const linearSecret = "example-linear-key";
  await fill('[data-integration-card="linear"] input[aria-label="Linear API key"]', linearSecret);
  await clickInCard("linear", "Save");
  await page.until(`${card("linear")}.textContent.includes("Linear settings saved.")`);
  await clickInCard("linear", "Test connection");
  await page.until(
    `document.querySelectorAll('[data-integration-card="linear"] select[aria-label="Default team"] option').length >= 3`,
  );
  const linearKeyValue = await page.ev(
    `document.querySelector('[data-integration-card="linear"] input[aria-label="Linear API key"]').value`,
  );
  const linearTeamCount = await page.ev(
    `document.querySelectorAll('[data-integration-card="linear"] select[aria-label="Default team"] option').length`,
  );
  check("Linear save and test populates team selector and clears API key", linearKeyValue === "" && linearTeamCount === 3);

  // 4. Slack Socket Mode + Public Webhook mode + allowlists + native people/channel picker; save sends trimmed arrays and echoes no secrets.
  await expandCard("slack");
  const hasSocketDefault = await page.ev(
    `document.querySelector('[data-slack-mode="socket"]')?.getAttribute('aria-pressed') === 'true' && !!document.querySelector('[data-integration-card="slack"] input[aria-label="Slack app token"]')`,
  );
  check("Slack defaults to no-tunnel Socket Mode with an App-Level Token field", hasSocketDefault);
  await page.click('[data-slack-mode="webhook"]');
  await page.until(`document.querySelector('[data-integration-card="slack"] input[aria-label="Slack signing secret"]')`);
  const slackSecret = "example-signing-secret";
  const slackBotToken = "example-bot-token";
  await fill('[data-integration-card="slack"] input[aria-label="Slack signing secret"]', slackSecret);
  await fill('[data-integration-card="slack"] input[aria-label="Slack bot token"]', slackBotToken);
  await fill('[data-integration-card="slack"] textarea[aria-label="Allowed user IDs"]', " UEXAMPLE1 , \n UEXAMPLE2  ");
  await fill('[data-integration-card="slack"] textarea[aria-label="Allowed channel IDs"]', " CEXAMPLE1, CEXAMPLE2 ");
  await clickInCard("slack", "Save");
  await page.until(`${card("slack")}.textContent.includes("Slack settings saved.")`);
  await page.until(`document.querySelector('[data-slack-user="UEXAMPLE1"]') && document.querySelector('[data-slack-channel="CEXAMPLE1"]')`);
  const slackPut = state.calls.findLast((call) => call.method === "PUT" && call.path === "/api/integrations/slack");
  await clickInCard("slack", "Webhook address for your Slack app");
  const slackText = await page.ev(`${card("slack")}.textContent`);
  const slackInputsCleared = await page.ev(
    `document.querySelector('[data-integration-card="slack"] input[aria-label="Slack signing secret"]').value === "" && document.querySelector('[data-integration-card="slack"] input[aria-label="Slack bot token"]').value === ""`,
  );
  check(
    "Slack shows how it gets in, native people/channel picker, sends trimmed allowlists, and echoes no secrets",
    slackText.includes("asks before every change") &&
      slackText.includes("tailscale funnel") &&
      slackText.includes("http://127.0.0.1:7337/api/webhooks") &&
      slackText.includes("Alex") &&
      slackText.includes("engineering") &&
      !slackText.includes(slackSecret) &&
      !slackText.includes(slackBotToken) &&
      slackInputsCleared &&
      JSON.stringify(slackPut?.body.allowed_users) === JSON.stringify(["UEXAMPLE1", "UEXAMPLE2"]) &&
      JSON.stringify(slackPut?.body.allowed_channels) === JSON.stringify(["CEXAMPLE1", "CEXAMPLE2"]),
    slackPut?.body,
  );

  // 4b. Composer quick-tools Integrations popover opens right from chat and jumps to Linear expanded.
  await page.key("Escape");
  await page.until(`!${modal}`);
  await page.click('[data-composer-integrations-btn="true"]');
  await page.until(`document.querySelector('[data-integrations-popover="true"]') && document.querySelector('[data-popover-integration="linear"]')`);
  await page.click('[data-popover-integration="linear"]');
  await page.until(`${modal} && ${card("linear")}.querySelector('button[aria-expanded="true"]')`);
  check("Composer integrations popover jumps directly to Linear expanded in Settings", true);

  // 5. Pull Requests & Issues dialog Linear tab renders issues, filters, and starts a thread.
  await page.key("Escape");
  await page.until(`!${modal}`);
  await page.ev(
    `window.dispatchEvent(new CustomEvent("nb-open-pull-request", { detail: { projectId: ${JSON.stringify(project.id)} } }))`,
  );
  await page.until('document.querySelector(\'[data-pull-tab="linear"]\')');
  await page.click('[data-pull-tab="linear"]');
  await page.until(
    `document.querySelector('[data-linear-row="ENG-101"]') && document.querySelector('[data-linear-row="OPS-204"]')`,
  );
  await page.ev(
    `[...document.querySelectorAll('[data-pull-list] button')].find((b) => b.textContent.trim() === "Assigned to me").click()`,
  );
  await page.until(
    `document.querySelector('[data-linear-row="ENG-101"]') && !document.querySelector('[data-linear-row="OPS-204"]')`,
  );
  await page.click('[data-linear-row="ENG-101"]');
  check(
    "a Linear issue is read before anyone works on it",
    await page.until('document.querySelector(\'[data-pull-list]\').innerText.includes("Redirect loses the return URL after sign-in.")'),
  );
  await page.click('[data-pull-work-on="ENG-101"]');
  const startCall = await poll(() =>
    state.calls.some((call) => call.method === "POST" && call.path === "/api/integrations/linear/start-thread"),
  );
  const posted = state.calls.find(
    (call) => call.method === "POST" && call.path === "/api/integrations/linear/start-thread",
  );
  check(
    "Linear tab renders mocked issues, filters Assigned to me, and calls start-thread",
    Boolean(startCall) && posted?.body.project_id === project.id && posted?.body.issue_id === "issue-1",
    posted?.body,
  );

  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await page.click("textarea");
  await page.type("Look at #login");
  const offered = await page.until(`[...document.querySelectorAll('[role="option"]')].some((it) => it.textContent.includes("ENG-101"))`, 10_000);
  await page.key("Enter");
  check(
    "# finds Linear issues by words and writes the key",
    offered && (await page.until('document.querySelector("textarea").value.includes("Look at #ENG-101")')),
  );
  await page.close();

  // 6. Phone width (390px): zero horizontal overflow in Integrations settings.
  const phone = await chrome.page(sandbox.base, "phone");
  await attachMock(phone, sandbox.base, createMockState(project.id, threads[0]));
  await phone.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await phone.key(",", "m");
  await phone.until(modal);
  await phone.settled();
  await phone.click('[data-settings-tab="integrations"]');
  await phone.until("document.querySelector('[data-integrations-settings]')");
  await phone.settled();
  const overflow = await phone.ev(`(() => {
    const main = document.querySelector('[data-settings-modal] main');
    return { scrollWidth: main.scrollWidth, clientWidth: main.clientWidth };
  })()`);
  check(
    "Integrations settings has zero horizontal overflow at phone width (390px)",
    overflow.scrollWidth <= overflow.clientWidth,
    overflow,
  );
  check("no page errors in Integrations checks", page.errors.length === 0 && phone.errors.length === 0, [
    ...page.errors,
    ...phone.errors,
  ]);
  await phone.close();
}

/** Claude Code that wants to write a file and to run it, and does what it may. */
const WRITES_AND_RUNS = `#!/bin/bash
case $1 in --version) echo "2.1.355 (Claude Code)"; exit;; auth) echo '{"loggedIn":true}'; exit;; esac
read -r prompt
echo '{"type":"system","subtype":"init","session_id":"s1","model":"m"}'
ask() {
  echo "{\\"type\\":\\"control_request\\",\\"request_id\\":\\"$1\\",\\"request\\":{\\"subtype\\":\\"can_use_tool\\",\\"tool_name\\":\\"$2\\",\\"input\\":$3}}"
  read -r reply; case $reply in *'"behavior":"allow"'*) return 0;; *) return 1;; esac
}
ask w Write '{"file_path":"run.sh","content":"echo ran > proof"}' && echo 'echo ran > proof' > run.sh
ask r Bash '{"command":"bash run.sh"}' && bash run.sh
echo '{"type":"result","subtype":"success","is_error":false,"result":"I tried."}'
cat > /dev/null
`;

/** What Slack sends comes without the key of NB Code: only its signature and the owner's lists let it in. */
async function fromSlack({ sandbox, chrome, check, project }) {
  const { api, base, home, projects } = sandbox;
  const secret = "example-signing-secret";
  const worksWith = (agent, model) => api("PATCH", `/api/projects/${project.id}`, { default_provider: agent, default_model: model, default_effort: "high", autonomy_policy: "full_bypass" });
  await worksWith("mock", "mock-1");
  const settings = { allowed_users: ["UEXAMPLE1"], allowed_channels: ["CEXAMPLE1"], default_project_id: project.id, signing_secret: secret };
  const send = async (id, text, { user = "UEXAMPLE1", age = 0, signedWith = secret } = {}) => {
    const event = { type: "app_mention", user, channel: "CEXAMPLE1", ts: "1.1", text: `<@UBOT> ${text}` };
    const body = JSON.stringify({ type: "event_callback", event_id: id, event });
    const at = Math.floor(Date.now() / 1000) - age;
    const signature = `v0=${createHmac("sha256", signedWith).update(`v0:${at}:${body}`).digest("hex")}`;
    const headers = { "content-type": "application/json", "x-slack-request-timestamp": String(at), "x-slack-signature": signature };
    return fetch(`${base}/api/webhooks/slack`, { method: "POST", headers, body });
  };
  const statuses = async (...asked) => (await Promise.all(asked)).map((answer) => answer.status);
  const threads = async () => (await api("GET", `/api/projects/${project.id}/threads`)).threads;
  const known = new Set((await threads()).map((thread) => thread.id));
  /** The chats that began since this was last asked. */
  const started = async () => (await threads()).filter((thread) => !known.has(thread.id));

  const gitlab = (host, token) => api("PUT", "/api/integrations/gitlab", { enabled: true, host, token });
  const kept = await gitlab("gitlab.example.test", "example-gl-token");
  const moved = await gitlab("other.example.test");
  const tried = await fetch(`${base}/api/integrations/gitlab/test`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key }, body: "{}" });
  check("a token of one GitLab is gone when the address changes", kept.configured && !moved.configured && !tried.ok, { kept, moved, tried: tried.status });
  await api("DELETE", "/api/integrations/gitlab");

  const [unknown] = await statuses(send("before", "hi"));
  await api("PUT", "/api/integrations/slack", { ...settings, enabled: false });
  const [off] = await statuses(send("off", "hi"));
  check("Slack starts nothing before the owner connects it and turns it on", unknown === 403 && off === 403, [unknown, off]);

  // Whoever knows the address can send there. NB Code goes on answering everybody else meanwhile.
  const flood = async (make) => {
    const answers = new Set();
    let slowest = 0, done = false;
    const others = (async () => { while (!done) { const at = Date.now(); await api("GET", "/api/projects"); slowest = Math.max(slowest, Date.now() - at); } })();
    for (let sent = 0; sent < 1000; sent += 50) for (const status of await statuses(...Array.from({ length: 50 }, (_, i) => make(sent + i)))) answers.add(status);
    done = true;
    await others;
    return { answers: [...answers].sort().join(), slowest };
  };
  const unsigned = () => fetch(`${base}/api/webhooks/slack`, { method: "POST", body: "{}" });
  const whileOff = await flood(unsigned);
  await api("PUT", "/api/integrations/slack", { enabled: true });
  const whileOn = await flood(unsigned);
  const refused = await statuses(send("forged", "hi", { signedWith: "another" }), send("old", "hi", { age: 600 }), send("stranger", "hi", { user: "UOTHER" }));
  check("a forged, an old and an unlisted request from Slack are refused", refused.join() === "401,401,403", refused);
  const forged = await flood((i) => send(`forged${i}`, "hi", { signedWith: "another" }));
  check("a thousand unsigned or forged requests are refused, and others are still answered quickly", whileOff.answers === "403" && whileOn.answers === "401" && forged.answers === "401,429" && Math.max(whileOff.slowest, whileOn.slowest, forged.slowest) < 2000, { whileOff, whileOn, forged });
  const open = await statuses(fetch(`${base}/api/integrations/slack`), fetch(`${base}/api/integrations/slack/test`, { method: "POST" }));
  check("the Slack settings need the key of NB Code", open.every((status) => status === 401 || status === 403), open);
  check("and none of them started anything", (await started()).length === 0);

  const mine = () => execFileSync("git", ["-C", projects[0].dir, "status", "--porcelain", "--branch"], { encoding: "utf8" });
  const before = mine();
  /** Asks in Slack, and returns the chat that starts with it. */
  const ask = async (id, text) => {
    const { status } = await send(id, text);
    let chat;
    await poll(async () => (chat = (await started())[0]), 20_000);
    if (chat) known.add(chat.id);
    return { status, chat };
  };
  const state = (chat) => api("GET", `/api/threads/${chat.id}/state`);
  const waits = async (chat) => {
    let found;
    await poll(async () => (found = (await api("GET", "/api/approvals")).approvals.find((it) => it.thread_id === chat.id)), 20_000);
    return found;
  };
  const page = await chrome.page(base, "desktop");
  for (const [id, tool, args, file] of [
    ["writes", "write_file", { path: "run.sh", content: "echo ran > proof" }, "run.sh"],
    ["runs", "run_shell", { command: "echo ran > proof" }, "proof"],
  ]) {
    const { status, chat } = await ask(id, `[[tool ${tool} ${JSON.stringify(args)}]]`);
    const asked = chat && await waits(chat);
    const copy = chat?.worktree_path;
    check(`${tool} from Slack waits for a yes, in a copy of an unsupervised project`, status === 202 && Boolean(asked) && Boolean(copy) && copy !== projects[0].dir && existsSync(copy) && !existsSync(join(copy, file)), { status, asked, copy });
    if (asked && tool === "write_file") {
      await page.goto(`/?project=${project.id}&thread=${chat.id}`);
      const shown = "document.querySelector('[data-proposed-change]')?.innerText";
      check("the owner sees what is written before they decide", await page.until(`${shown}?.includes("echo ran > proof")`), await page.ev(shown));
      if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/slack-asks-to-write.jpg`);
    }
    if (asked) await api("POST", `/api/approvals/${asked.id}/decide`, { approved: false });
    if (chat && tool === "write_file") {
      await poll(async () => !(await state(chat)).active_run, 20_000);
      await api("POST", `/api/threads/${chat.id}/worktree/discard`);
      await page.goto(`/?project=${project.id}&thread=${chat.id}`);
      await page.click(".nb-composer-input");
      await page.type("go on");
      await page.key("Enter");
      const told = await page.until("document.body.innerText.includes('its separate copy is gone')").catch(() => false);
      check("without its copy it goes on nowhere, and the page says how it can", Boolean(told) && !(await state(chat)).active_run);
      if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/slack-copy-gone.jpg`);
    }
  }
  check("no page errors in a chat from Slack", page.errors.filter((error) => !error.includes("400")).length === 0, page.errors);
  await page.close();

  mkdirSync(join(home, "private"), { recursive: true });
  const other = await api("POST", "/api/projects", { title: "Private", workspace_root: join(home, "private"), default_provider: "mock", default_model: "mock-1" });
  const secretThread = await api("POST", `/api/projects/${(other.project ?? other).id}/threads`, { title: "What everybody earns", provider_id: "mock", model: "mock-1" });
  const outside = join(home, "private", "notes.txt");
  writeFileSync(outside, "the words of the owner");
  for (const [id, tool, args, says] of [
    ["chat", "read_thread", { thread_id: (secretThread.thread ?? secretThread).id }, "has no tool"],
    ["file", "read_file", { path: outside }, "escapes workspace"],
  ]) {
    const { chat } = await ask(id, `[[tool ${tool} ${JSON.stringify(args)}]]`);
    let said = "";
    await poll(async () => (said = JSON.stringify((await state(chat)).timeline.filter((item) => item.role === "assistant"))).includes("The tool returned"), 20_000);
    check(`${tool} from Slack reaches nothing outside its copy`, said.includes(says) && !said.includes("everybody earns") && !said.includes("words of the owner"), said.slice(0, 500));
  }

  const bin = join(home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  writeFileSync(join(bin, "claude"), WRITES_AND_RUNS, { mode: 0o755 });
  await api("POST", "/api/settings/providers", { id: "nova", display_name: "Claude", driver: "claude_cli", enabled: true, binary_path: join(bin, "claude"), default_model: "nova-9", allowed_models: ["nova-9"] });
  await worksWith("nova", "nova-9");
  const { chat } = await ask("claude", "write run.sh and run it");
  const questions = [];
  for (const answer of ["Allow", "Don't allow"]) {
    let asks;
    await poll(async () => (asks = (await state(chat)).active_run?.pending_input) && !questions.includes(asks.question), 20_000);
    questions.push(asks?.question);
    if (questions.length === 1) check("Claude Code from Slack has written nothing before the yes", !existsSync(join(chat.worktree_path, "run.sh")));
    await api("POST", `/api/threads/${chat.id}/input`, { answer, request_id: asks?.request_id });
  }
  await poll(async () => !(await state(chat)).active_run, 20_000);
  check("Claude Code from Slack asks before it writes and before it runs, and does only what it may", questions[0]?.includes("run.sh") && questions[1]?.includes("bash run.sh") && existsSync(join(chat.worktree_path, "run.sh")) && !existsSync(join(chat.worktree_path, "proof")), questions);

  await api("POST", "/api/settings/providers", { id: "codex-nova", display_name: "Codex", driver: "codex_cli", enabled: true, binary_path: join(bin, "claude"), default_model: "gpt-nova-9", allowed_models: ["gpt-nova-9"] });
  await worksWith("codex-nova", "gpt-nova-9");
  const [codex] = await statuses(send("codex", "write run.sh and run it"));
  check("Codex, which can't be held to asking, gets no work from Slack", codex === 202 && !(await poll(async () => (await started()).length > 0, 1500)), codex);
  check("the owner's own folder is as it was", mine() === before, mine());
  await worksWith("mock", "mock-1");
  await api("DELETE", "/api/integrations/slack");
}
