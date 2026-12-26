// What GitHub Copilot brings besides its models: custom agents, a mode that asks nobody, and the conversations
// someone had with it in a terminal. A stand-in with the same options plays it.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

const AGENT = fileURLToPath(new URL("../acp-agent.mjs", import.meta.url));

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home } = sandbox;
  const { project, dir, threads } = sandbox.projects[0];
  mkdirSync(join(home, ".stand-in-agent"), { recursive: true });
  const saved = join(home, ".stand-in-agent/sessions.json");
  const old = (id, cwd, title) => ({ id, cwd, title, updated: "2026-12-20T10:00:00Z", history: [title], mode: "ask", model: "swift-1", effort: "low", speed: "standard", tone: "plain", tests: false, agent: "", allow_all: "off" });
  const known = existsSync(saved) ? JSON.parse(readFileSync(saved, "utf8")) : {};
  writeFileSync(saved, JSON.stringify({ ...known, one: old("one", dir, "Why is the login slow?"), far: old("far", home, "Somewhere else") }));

  const { id } = await api("POST", "/api/coding-agents", { name: "Helper", command: `${process.execPath} ${AGENT} --copilot` });
  let ready;
  check("the agent is ready", await poll(async () => (ready = (await api("GET", "/api/coding-agents")).agents.find((one) => one.id === id && one.added?.said.signed_in)), 20_000));
  check("its switch for asking nobody isn't a setting", ready.added.said.settings.every((one) => one.id !== "allow_all" && one.id !== "agent"), ready.added.said.settings);
  await api("PATCH", `/api/threads/${threads[0].id}`, { provider_id: id, model: "swift-1" });

  const page = await chrome.page(base);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  const send = async (text) => {
    await page.click("textarea");
    await page.type(text);
    await page.key("Enter");
  };
  const said = (what) => page.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(what)})`, 20_000);
  const pick = async (value) => {
    await page.until("document.querySelector('[data-mode-control]')");
    await page.click("[data-mode-control]");
    const there = await page.until(`document.querySelector('[data-mode-option="${value}"]')`, 15_000);
    if (there) await page.click(`[data-mode-option="${value}"]`);
    return there;
  };

  check("its custom agents are in the mode menu", await pick("agent:security"));
  check("the message box shows the chosen one", await page.until("document.querySelector('[data-mode-control=\"agent:security\"]')?.innerText.includes('security')"));
  await send("[[about]]");
  check("the custom agent takes the message, and the project decides what it may do alone", (await said('"agent":"security"')) && (await said('"allow_all":"off"')));
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  check("it is still chosen after a reload, before the agent was asked again", await page.until("document.querySelector('[data-mode-control=\"agent:security\"]')?.innerText.includes('security')", 10_000));

  await page.key("k", process.platform === "darwin" ? "m" : "c");
  await page.until("document.querySelector('[data-command-palette]')");
  await page.type("earlier agent");
  await page.key("Enter");
  check("the conversations from a terminal are listed", await page.until("document.querySelector('[data-past-conversation=one]')?.innerText.includes('Why is the login slow?')", 15_000));
  check("those of another folder are not", !(await page.ev("document.querySelector('[data-past-conversation=far]')")));
  await page.click("[data-past-conversation=one]");
  check("opening one shows it as a thread", (await said("Why is the login slow?")) && (await said("An old answer.")));
  await send("[[about]]");
  check("and the agent goes on with the same conversation", (await said('"opened":"resumed"')) && (await said('"history":2')), await page.ev("document.querySelector('[data-timeline-scroll]').innerText.slice(-600)"));

  const open = (conversation) => api("POST", `/api/coding-agents/${id}/conversations/open`, { project_id: project.id, conversation, title: "Why is the login slow?" });
  const [first, second] = await Promise.all([open("one"), open("one")]);
  check("it is one thread however often it is opened", first.thread.id === second.thread.id);
  const threadsBefore = (await api("GET", `/api/projects/${project.id}/threads`).catch(() => null))?.threads?.length;
  const gone = await open("gone").then(() => "", (e) => String(e));
  check("one that is gone is refused and leaves nothing behind", gone && (await api("GET", `/api/projects/${project.id}/threads`).catch(() => null))?.threads?.length === threadsBefore, gone);
  check("nothing is logged as an error", page.errors.filter((e) => !/40[049]/.test(e)).length === 0, page.errors.slice(0, 3));
}
