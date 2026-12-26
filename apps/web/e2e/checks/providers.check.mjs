// The agent CLIs, the model lists and the connectors, played by small scripts that print what the real ones print.
import { execFileSync } from "node:child_process";
import { chmodSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 0 };

const say = (text) => `echo '${JSON.stringify({ type: "assistant", session_id: "s1", message: { role: "assistant", content: [{ type: "text", text }] } })}'`;
const CLAUDE = `
[ "$1 $2" = "auth status" ] && { echo '{"loggedIn": true}'; exit; }
read -r line
case "$line" in
  *'"initialize"'*)
    echo '{"type":"control_response","response":{"subtype":"success","response":{"models":[{"resolvedModel":"claude-nova-9","supportedEffortLevels":["low","high"]}]}}}'
    cat >/dev/null; exit;;
esac
echo '{"type":"system","subtype":"init","session_id":"s1"}'
case "$line" in
  *"run the tests"*)
    echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"npm test -- --coverage"}}}'
    read -r reply
    case "$reply" in *'"allow"'*) ${say("The tests ran.")};; *) ${say("The tests did not run.")};; esac;;
  *"dev server"*) sleep "$DEV_SERVER" & wait;;
  *"which server"*) [ "$ANTHROPIC_BASE_URL $ANTHROPIC_AUTH_TOKEN" = "$HUB the-hub-key" ] && ${say("This went to the hub.")} || ${say("This went to the maker.")};;
esac
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"s1","result":""}'`;
const CODEX = `
[ "$1 $2" = "debug models" ] && { echo '{"models":[{"slug":"gpt-nova-9","display_name":"GPT Nova 9","context_window":500000,"supported_reasoning_levels":[{"effort":"low"}]}]}'; exit; }
echo 'Not logged in' >&2; exit 1`;
const CONNECTOR = `
while read -r line; do
  id=$(sed 's/.*"id":\\([0-9]*\\).*/\\1/' <<<"$line")
  case "$line" in
    *'"initialize"'*) echo "{\\"jsonrpc\\":\\"2.0\\",\\"id\\":$id,\\"result\\":{\\"protocolVersion\\":\\"2025-06-18\\"}}";;
    *'"tools/list"'*) echo "{\\"jsonrpc\\":\\"2.0\\",\\"id\\":$id,\\"result\\":{\\"tools\\":[{\\"name\\":\\"find_ticket\\",\\"inputSchema\\":{\\"type\\":\\"object\\"}}]}}";;
  esac
done`;

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, projects } = sandbox;
  const { threads, dir } = projects[0];
  const made = await api("POST", "/api/projects", { title: "Supervised", workspace_root: dir, autonomy_policy: "propose", default_provider: "mock", default_model: "mock-1" });
  const project = made.project ?? made;
  const devServer = `4242.${sandbox.port}`;
  const bin = join(home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  for (const [name, script] of Object.entries({ claude: CLAUDE, codex: CODEX, "ticket-server": CONNECTOR, "broken-server": "echo 'TICKET_KEY is not set' >&2; exit 1" })) {
    writeFileSync(join(bin, name), `#!/bin/bash\nDEV_SERVER=${devServer}\nHUB=http://127.0.0.1:${sandbox.port + 1}\n${script}\n`);
    chmodSync(join(bin, name), 0o755);
  }
  // Saving a provider makes NB Code look for the installed CLIs again.
  await api("POST", "/api/settings/providers", { id: "mock", display_name: "Mock model", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${sandbox.port + 1}/v1`, default_model: "mock-1", allowed_models: ["mock-1"] });

  const names = async (id) => (await api("GET", `/api/providers/${id}/models`)).models.map((model) => model.id);
  check("a model Claude Code just learned about can be picked", (await names("claude-code"))[0] === "claude-nova-9");
  check("Codex offers what the installed version offers", (await names("codex")).join() === "gpt-nova-9");
  const test = (id) => api("POST", `/api/settings/providers/${id}/test`);
  check("a signed-in CLI passes the test", (await test("claude-code")).ok);
  const codex = await test("codex");
  check("a signed-out CLI fails it and says where to sign in", !codex.ok && codex.message.includes("Settings, Providers"), codex.message);
  const refused = await api("POST", "/api/settings/providers", { display_name: "Typo", driver: "open_ai_compat", enabled: true, base_url: "localhost:11434", default_model: "m", allowed_models: [], provider_tier: "local", is_open_weight: true }).catch((error) => String(error));
  check("a base URL that can't work is refused", String(refused).includes("base URL in full"), refused);

  const local = await api("POST", "/api/settings/providers", { display_name: "My server", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${sandbox.port + 1}/v1`, default_model: "local-model", allowed_models: ["local-model"], provider_tier: "local", is_open_weight: true });
  check("a new local server starts with a model it really has", local.provider.default_model === "mock-1", local.provider.default_model);

  const start = async (title, provider_id, model) => {
    const made = await api("POST", `/api/projects/${project.id}/threads`, { title, provider_id, model });
    return made.thread ?? made;
  };
  const page = await chrome.page(base);
  const open = (thread) => page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const send = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.key("Enter"); };
  const shows = (text, ms = 10_000) => page.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(text)})`, ms);
  const idle = () => page.until("!document.querySelector('[data-stop-turn-btn]')", 10_000);

  await open(await start("Tests", "claude-code", "claude-nova-9"));
  await send("Please run the tests");
  check("Claude Code asks before it runs a command", await page.until("document.querySelector('[data-question]')?.innerText.includes('npm test -- --coverage')", 10_000));
  await page.click("[data-question-option='0']");
  check("allowing it lets the command run", await shows("The tests ran."));
  await idle();

  await send("Start the dev server");
  const servers = () => execFileSync("ps", ["-A", "-o", "args="], { encoding: "utf8", maxBuffer: 64 << 20 }).split("\n").filter((line) => line.trim() === `sleep ${devServer}`).length;
  const before = Date.now();
  while (!servers() && Date.now() - before < 10_000) await new Promise((resolve) => setTimeout(resolve, 50));
  check("the agent's own command is running", servers() === 1);
  // A button that changed a moment ago ignores a click, which was meant for what was there before.
  await new Promise((resolve) => setTimeout(resolve, 400));
  await page.click("[data-stop-turn-btn]");
  const stopped = Date.now();
  while (servers() && Date.now() - stopped < 8000) await new Promise((resolve) => setTimeout(resolve, 50));
  const { active_thread_ids: working } = await sandbox.api("GET", "/api/health");
  check("stopping the turn stops that command too", servers() === 0, { working, button: await page.ev("!!document.querySelector('[data-stop-turn-btn]')") });
  await idle();

  await open(await start("Signed out", "codex", "gpt-nova-9"));
  await send("Hello");
  check("a signed-out Codex says how to sign in", await shows("Press Test in Settings, Providers"));

  await api("POST", "/api/settings/providers", { id: "work-hub", display_name: "Work hub", driver: "claude_cli", enabled: true, default_model: "claude-nova-9", allowed_models: ["claude-nova-9"] });
  await open(await start("Hub", "work-hub", "claude-nova-9"));
  await send("Tell me which server this is");
  check("a hub without an address says so and doesn't go to the maker", await shows("Add the address of your server") && !(await shows("This went to", 1)));
  await page.key(",", "m");
  await page.until("document.querySelector('[data-settings-tab=providers]')");
  await page.click("[data-settings-tab=providers]");
  await page.until("document.querySelector('[aria-label=\"Edit Work hub\"]')");
  await page.ev("document.querySelector('[aria-label=\"Edit Work hub\"]').click()");
  const form = "document.querySelector('[data-provider-editor]')";
  for (const [type, text] of [["url", `http://127.0.0.1:${sandbox.port + 1}/v1`], ["password", "the-hub-key"]]) {
    await page.until(`!!${form}?.querySelector('input[type=${type}]')`);
    await page.click(`[data-provider-editor] input[type=${type}]`);
    await page.type(text);
  }
  await page.key("Enter");
  check("its address and key can be entered", await page.until(`!${form}`));
  await open(await start("Hub again", "work-hub", "claude-nova-9"));
  await send("Tell me which server this is");
  check("and its next message goes there with the key", await shows("This went to the hub."));
  await idle();

  await page.goto(`/?project=${projects[0].project.id}&thread=${threads[0].id}`);
  const effort = (value) => page.until(`document.querySelector('[data-effort-control]')?.dataset.effortValue === '${value}'`);
  check("a model without reasoning levels isn't told to keep going until it's done", await effort(""));
  for (const [choice, about] of [["persistent", "it can be"], ["", "and that can be undone"]]) {
    await page.click("[data-effort-control]");
    await page.click(`[data-effort-option="${choice}"]`);
    check(about, await effort(choice));
  }
  await page.key(",", "m");
  await page.until("document.querySelector('[data-settings-tab=providers]')");
  await page.click("[data-settings-tab=providers]");
  await page.until("[...document.querySelectorAll('button')].some((b) => b.innerText === 'Anthropic API')");
  await page.ev("[...document.querySelectorAll('button')].find((b) => b.innerText === 'Anthropic API').click()");
  await page.until(form);
  await page.ev(`${form}.querySelector('button[type=submit]').click()`);
  check("a service that needs a key asks for it before it is saved", await page.until(`${form} && document.body.innerText.includes('Paste your API key')`));
  await page.ev(`${form}.querySelector('[data-escape]').click()`);
  await page.until("document.querySelector('[data-settings-tab=\"integrations\"]')");
  await page.click('[data-settings-tab="integrations"]');
  const panel = "document.querySelector('section[aria-label=Integrations]')";
  const add = `[...${panel}?.querySelectorAll('button') ?? []].find(b => b.innerText.includes('Custom connector') && !b.disabled)`;
  const connect = async (name, command) => {
    await page.until(`!!${add}`);
    await page.ev(`${add}.click()`);
    for (const [field, text] of [["name", name], ["command", command]]) { await page.until(`${panel}.querySelector('[name=${field}]')`); await page.click(`[name=${field}]`); await page.type(text); }
    await page.key("Enter");
    await page.until(`!${panel}.querySelector('form') && [...${panel}.querySelectorAll('article')].some(a => a.innerText.toLowerCase().includes('${name}'))`);
    await page.ev(`[...${panel}.querySelectorAll('article')].find(a => a.innerText.toLowerCase().includes('${name}')).querySelector('button').click()`);
    await page.until(`[...${panel}.querySelectorAll('button')].some(b => b.innerText === 'Test' && !b.closest('fieldset').disabled)`);
    await page.ev(`[...${panel}.querySelectorAll('button')].find(b => b.innerText === 'Test').click()`);
  };
  await connect("tickets", join(bin, "ticket-server"));
  check("a connector added by hand shows its tools", await page.until(`${panel}.innerText.includes('find_ticket') && ${panel}.innerText.includes('Connected · 1 tool')`));
  await connect("broken", join(bin, "broken-server"));
  check("a broken connector shows the reason", await page.until(`${panel}.innerText.includes('TICKET_KEY is not set')`));
  const shown = () => page.ev(`[...${panel}.querySelectorAll('[data-connector]')].map(a => a.dataset.connector)`);
  const only = (category) => page.ev(`[...${panel}.querySelectorAll('[aria-label=Category] button')].find(b => b.innerText === '${category}').click()`);
  const all = (await shown()).length;
  await only("Local");
  check("a category shows its own connectors", await page.until(`${panel}.querySelectorAll('[data-connector]').length > 1`) && (await shown()).includes("tickets"), await shown());
  await only("Work");
  check("and only those", !(await shown()).includes("tickets"), await shown());
  await only("All");
  check("All brings back the rest", (await shown()).length === all, [all, await shown()]);
  await page.until(`!!${add}`);
  await page.ev(`${add}.click()`);
  for (const [field, text] of [["env", "just-the-key"], ["command", "npx"], ["name", "keyed"]]) { await page.until(`${panel}.querySelector('[name=${field}]')`); await page.click(`[name=${field}]`); await page.type(text); }
  await page.key("Enter");
  check("a key without its name is explained, not dropped", await page.until(`${panel}.innerText.includes('NAME=value')`));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
