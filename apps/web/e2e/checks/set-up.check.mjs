// A new person installs an agent and signs in to it without leaving NB Code, and adds a second account that stays apart.
import { chmodSync, existsSync, mkdirSync, writeFileSync } from "node:fs";
import { delimiter, join } from "node:path";

// One that isn't here, whatever its developer has.
const PATH = process.env.PATH.split(delimiter).filter((folder) => !existsSync(join(folder, "grok"))).join(delimiter);
export const options = { projects: 1, threads: 1, messages: 0, onboarded: false, env: { PATH } };

// Signed in once `claude auth login` ran with the same folder for its settings.
const CLAUDE = `#!/bin/bash
settings="\${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
case "$1 $2" in
  "auth status") [ -e "$settings/signed-in" ] && echo '{"loggedIn": true}' || echo '{"loggedIn": false}';;
  "auth login") echo "Paste the code here:"; read -r code; [ "$code" = "a-code" ] || { echo "That code is not valid"; exit 1; }; mkdir -p "$settings"; touch "$settings/signed-in";;
  *) read -r line; echo '{"type":"control_response","response":{"subtype":"success","response":{"models":[{"resolvedModel":"claude-nova-9"}]}}}'; cat >/dev/null;;
esac
`;

export default async function ({ sandbox, chrome, check }) {
  const { api, home } = sandbox;
  const bin = join(home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  writeFileSync(join(bin, "claude"), CLAUDE);
  chmodSync(join(bin, "claude"), 0o755);
  await api("POST", "/api/settings/providers", { id: "mock", display_name: "Mock model", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${sandbox.port + 1}/v1`, default_model: "mock-1", allowed_models: ["mock-1"] });

  const page = await chrome.page(sandbox.base);
  const agent = (id) => `document.querySelector('[data-set-up-agent="${id}"]')`;
  const signIn = async (id) => {
    await page.ev(`${agent(id)}.querySelector('button').click()`);
    await page.until(`${agent(id)}.querySelector('.xterm-helper-textarea')`, 15_000);
    await page.until(`${agent(id)}.innerText.includes('Paste the code')`, 5_000);
    await page.ev(`${agent(id)}.querySelector('.xterm-helper-textarea').focus()`);
    await page.type("a-code");
    await page.key("Enter");
    return page.until(`!${agent(id)}`, 20_000);
  };

  await page.goto("/");
  await page.until("document.querySelector('[data-onboarding=agent] [role=radiogroup] input')", 15_000);
  await page.ev("document.querySelectorAll('[data-onboarding] details').forEach((more) => (more.open = true))");
  check("setup offers to sign in to an agent that is here", await page.until(`${agent("claude-code")}?.innerText.includes('Sign in to Claude Code')`, 10_000), await page.ev("document.querySelector('[data-onboarding]')?.innerText"));
  check("and to install one that isn't", await page.ev(`!!${agent("grok-cli")}?.innerText.includes('Install Grok')`));
  // Nothing is downloaded here: the page hears that it ended before it could ask how it goes.
  await page.ev(`(() => {
    const real = window.fetch;
    const answer = (body) => Promise.resolve(new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } }));
    window.fetch = (url, ...rest) =>
      /grok-cli\\/set-up/.test(url) ? answer({ id: "grok-cli" })
        : /grok-cli\\/job/.test(url) ? answer({ job: { doing: "installing", terminal: false, error: "The download failed." } })
          : real(url, ...rest);
  })()`);
  await page.ev(`${agent("grok-cli")}.querySelector('button').click()`);
  check("an installation that fails at once says so", await page.until(`${agent("grok-cli")}?.querySelector('[role=alert]')?.innerText === 'The download failed.'`), await page.ev(`${agent("grok-cli")}?.innerText`));
  if (process.env.E2E_LOGS) await page.shot(join(process.env.E2E_LOGS, "set-up.jpg"));
  await page.ev(`${agent("claude-code")}.querySelector('button').click()`);
  await page.until(`${agent("claude-code")}?.innerText.includes('Paste the code')`, 15_000);
  await page.ev(`${agent("claude-code")}.querySelector('.xterm-helper-textarea').focus()`);
  await page.type("wrong");
  await page.key("Enter");
  check("a sign-in that fails shows what the program said", await page.until(`${agent("claude-code")}?.querySelector('[role=alert]')?.innerText.includes('That code is not valid')`, 15_000), await page.ev(`${agent("claude-code")}?.innerText`));
  await page.ev(`${agent("claude-code")}.querySelector('button').click()`);
  await page.until(`${agent("claude-code")}?.innerText.includes('Paste the code')`, 15_000);
  await page.goto("/");
  check("a sign-in that was left open is there again", await page.until(`${agent("claude-code")}?.innerText.includes('Paste the code')`, 20_000), await page.ev(`${agent("claude-code")}?.innerText`));
  await page.ev(`[...${agent("claude-code")}.querySelectorAll('button')].find((b) => b.innerText === 'Stop').click()`);
  check("and can be stopped", await page.until(`${agent("claude-code")}?.innerText.includes('Sign in to Claude Code')`));
  check("signing in works right there", await signIn("claude-code"), await page.ev(`${agent("claude-code")}?.innerText`));
  check("and the agent can then be chosen", await page.until("[...document.querySelectorAll('[data-onboarding] [role=radiogroup] label')].some((l) => l.innerText.startsWith('Claude'))"));
  check("an agent NB Code doesn't know can't be installed", await api("POST", "/api/coding-agents/nothing-here/set-up", { step: "install" }).then(() => false, (e) => /404/.test(e.message)));

  // An agent that was found here is added on the way to the project, once, also when the folder was wrong at first.
  await page.ev(`(() => {
    const real = window.fetch;
    let added = 0;
    window.fetch = async (url, init) => {
      const path = String(url);
      if (path.endsWith("/api/coding-agents") && init?.method === "POST") {
        const body = added++ ? { error: "This agent was added already." } : { id: "found-here" };
        return new Response(JSON.stringify(body), { status: body.error ? 409 : 200, headers: { "content-type": "application/json" } });
      }
      const answer = await real(url, init);
      if (!path.endsWith("/api/setup")) return answer;
      const setup = await answer.json();
      setup.agents.push({ id: "found-here", name: "Found here", installed: true, signed_in: null, install: null, sign_in: null, to_add: true });
      return new Response(JSON.stringify(setup), { headers: { "content-type": "application/json" } });
    };
  })()`);
  const pick = async (title) => {
    const row = `[...document.querySelectorAll('[data-onboarding] label')].find((l) => l.innerText.startsWith(${JSON.stringify(title)}))`;
    await page.until(row, 15_000);
    await page.ev(`${row}.click()`);
  };
  await page.ev("[...document.querySelectorAll('[data-onboarding] button')].find((b) => b.innerText === 'Look again').click()");
  await pick("Found here");
  await page.until("!document.querySelector('[data-onboarding-next]').disabled", 15_000);
  await page.click("[data-onboarding-next]");
  await pick("Another folder");
  const path = "document.querySelector('[data-onboarding] [aria-label=\"Folder path\"]')";
  for (const folder of [join(home, "not-there"), sandbox.projects[0].dir]) {
    await page.until(path);
    await page.ev(`(${path}.focus(), ${path}.select())`);
    await page.type(folder);
    await page.click("[data-onboarding-next]");
    if (folder.endsWith("not-there")) await page.until("document.querySelector('[data-onboarding] [role=alert]:not([data-folder-list] *)')", 10_000);
  }
  check("a wrong folder can be corrected after an agent was added", await page.until("!document.querySelector('[data-onboarding]')", 10_000), await page.ev("document.querySelector('[data-onboarding]')?.innerText"));

  await api("POST", "/api/settings/onboarding", { completed: true });
  const { provider } = await api("POST", "/api/settings/providers", { display_name: "Work Claude", driver: "claude_cli", enabled: true, default_model: "auto", allowed_models: [] });
  const { default_model: chosen } = (await api("GET", "/api/providers")).providers.find((p) => p.id === provider.id);
  check("a second account starts with a model that exists", chosen.startsWith("claude-"), chosen);
  const test = () => api("POST", `/api/settings/providers/${provider.id}/test`).catch((e) => ({ ok: false, message: e.message }));
  const before = await test();
  check("a second account isn't signed in because the first one is", !before.ok && !/address of your server/.test(JSON.stringify(before)), before);
  await page.goto("/");
  await page.until("document.querySelector('[data-open-settings]')");
  await page.click("[data-open-settings]");
  await page.until("document.querySelector('[data-settings-tab=providers]')");
  await page.click("[data-settings-tab=providers]");
  await page.until(`document.querySelector('li[data-provider="${provider.id}"]')`, 10_000);
  await page.ev(`[...document.querySelectorAll('li[data-provider="${provider.id}"] button')].find((b) => /^Test/.test(b.innerText))?.click()`);
  check("Settings offers its sign-in", await page.until(`${agent(provider.id)}?.innerText.includes('Sign in to Work Claude')`, 10_000), await page.ev(`document.querySelector('li[data-provider="${provider.id}"]')?.innerText`));
  if (process.env.E2E_LOGS) await page.shot(join(process.env.E2E_LOGS, "settings-sign-in.jpg"));
  check("which works there too", await signIn(provider.id));
  check("in a folder of its own", existsSync(join(home, "accounts", provider.id, "signed-in")));
  check("and the account passes the test", (await test()).ok, await test());
}
