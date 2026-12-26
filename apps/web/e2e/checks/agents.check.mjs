// Any coding agent: found in the list, installed, signed in, used, and removed. A stand-in plays the agent,
// and the sandbox's own server plays the public list.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { button, DIALOG, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

const AGENT = fileURLToPath(new URL("../acp-agent.mjs", import.meta.url));

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, model } = sandbox;
  const { project, dir, threads } = sandbox.projects[0];
  const at = `/?project=${project.id}&thread=${threads[0].id}`;
  const page = await chrome.page(base);
  const text = `${DIALOG}?.innerText`;
  const shows = (what, ms = 10_000) => page.until(`${text}?.includes(${JSON.stringify(what)})`, ms);
  const press = async (label, where = DIALOG) => {
    await page.until(`${button(label, where)}?.disabled === false`);
    await page.ev(`${button(label, where)}.click()`);
  };
  const openAgents = async (on = page) => {
    await on.key("k", process.platform === "darwin" ? "m" : "c");
    await on.until("document.querySelector('[data-command-palette]')");
    await on.type("coding agents");
    await on.key("Enter");
    return on.until("document.querySelector('[data-agents=list] [data-agent]')", 10_000);
  };
  const agent = async (id) => (await api("GET", "/api/coding-agents")).agents.find((a) => a.id === id);

  await page.goto(at);
  await page.key(",", process.platform === "darwin" ? "m" : "c");
  await page.until("document.querySelector('[data-settings-tab=providers]')");
  await page.click("[data-settings-tab=providers]");
  await page.until(button("Browse"));
  await page.ev(`${button("Browse")}.click()`);
  check("Settings opens the agents in front of itself", await page.until("document.elementFromPoint(innerWidth / 2, innerHeight / 2).closest('[data-agents]')"));
  await page.key("Escape");
  check("Escape goes back to Settings", await page.until("!document.querySelector('[data-agents]') && document.querySelector('[data-settings-modal]')"));
  await page.key("Escape");
  await page.until(`!${DIALOG}`);
  check("the command palette opens the list of agents", await openAgents());
  check("without a connection the list is there, and says that it may be old", (await shows("The newest list can’t be reached.")) && (await page.ev("document.querySelectorAll('[data-agent]').length")) > 30);

  const platforms = ["linux-x86_64", "linux-aarch64", "darwin-x86_64", "darwin-aarch64"];
  const download = { archive: `http://127.0.0.1:${sandbox.port + 1}/stand-in.mjs`, cmd: "./stand-in.mjs", args: ["--sign-in=agent"], env: { STAND_IN_SIGN_IN_MS: "1500" } };
  model.files.set("/agents.json", JSON.stringify({ agents: [
    { id: "stand-in", name: "Stand-in", version: "1.2.3", description: "Plays a coding agent", distribution: { binary: Object.fromEntries(platforms.map((platform) => [platform, download])) } },
    { id: "elsewhere", name: "Elsewhere", version: "1.0.0", description: "Has no version for this computer", distribution: { binary: { "plan9-mips": download } } },
  ] }));
  await press("Try again");
  check("trying again brings the newest list", await page.until("document.querySelector('[data-agent=stand-in]') && document.querySelectorAll('[data-agent]').length < 9"));

  await page.click("[data-agents] input[type=search]");
  await page.type("plays coding");
  await page.key("Enter");
  check("search finds an agent by what it does, and Enter opens it", await page.until("document.querySelector('[data-agents=stand-in]')"));
  await press("Install");
  check("a download that fails says so", await page.until(`${DIALOG}.querySelector('[role=alert]')?.innerText.includes('could not be downloaded')`, 10_000), await page.ev(text));
  model.files.set("/stand-in.mjs", readFileSync(AGENT));
  await press("Install");
  check("installing ends with what is still missing: signing in", await shows("Sign in to use it", 20_000), await page.ev(text));
  await press("Sign in");
  check("while it waits, the page to sign in on can be opened by hand", await page.until(`${DIALOG}.querySelector('a[href="https://example.com/device?code=ABCD"]')`));
  check("once signed in it is ready, with its models", await shows("It works. You can choose between 2 models.", 15_000), await page.ev(text));
  await press("Use it");
  check("and answers in the open thread", await page.until(`!${DIALOG} && document.querySelector('[data-model-picker-trigger]').ariaLabel.includes('Swift 1')`), await page.ev("document.querySelector('[data-model-picker-trigger]').ariaLabel"));

  check("a model without levels of thinking stays at the default", await page.until("[...document.querySelectorAll('[data-composer-toolbar] button')].some((b) => b.innerText.trim() === 'Default')"), await page.ev("document.querySelector('[data-composer-toolbar]').innerText"));

  const card = "document.querySelector('[data-question]')";
  const said = (what, ms = 15_000) => page.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(what)})`, ms);
  const send = async (what) => { await page.click(".nb-composer-input"); await page.type(what); await page.key("Enter"); };
  const idle = () => page.until("!document.querySelector('[data-stop-turn-btn]')", 15_000);

  await send("[[about]]");
  check("it works in the project's folder with the chosen model", await said('"model":"swift-1"') && (await said(dir)));
  await idle();
  check("the list of threads brings the name of the model", (await api("GET", "/api/workspace/tree")).model_names["swift-1"] === "Swift 1");
  check("the reply is signed with the name of the model", await page.until("[...document.querySelectorAll('[data-timeline-scroll] article')].at(-1).innerText.includes('Swift 1')"), await page.ev("[...document.querySelectorAll('[data-timeline-scroll] article')].at(-1).innerText.slice(-120)"));

  const option = (what) => page.click(`[data-${what}]`);
  const speeds = "[...document.querySelectorAll('[data-speed-option]')].map((e) => e.innerText.trim()).join()";
  await option("model-picker-trigger");
  await page.until("document.querySelector('[data-model-option=\"deep-2\"]')");
  await option("model-option='deep-2'");
  check("a model it has said nothing about gets its levels as soon as it is chosen", await page.until("document.querySelector('[data-effort-control]')?.dataset.effortValue === 'high'", 10_000), await page.ev("document.querySelector('[data-effort-control]')?.outerHTML.slice(0, 300)"));
  await option("effort-control");
  check("its levels and speeds are the ones it reports", (await page.ev("[...document.querySelectorAll('[data-effort-option]')].map((e) => e.dataset.effortOption).join()")) === "low,high,persistent" && (await page.ev(speeds)) === "Usual,Fast,Ultrafast", await page.ev(speeds));
  await option("speed-option=fast");
  check("a speed says what the agent says about it", await page.until("document.querySelector('[data-speed-part] p').innerText === 'Fast: 1.5x speed, increased usage'"));
  await page.key("Escape");
  await option("mode-control");
  check("a mode only this agent has is in the mode menu, under its name", await page.until("(() => { const menu = document.querySelector('[role=listbox][aria-label=Mode]').innerText; return menu.includes('Only in Stand-in') && menu.includes('Looks for mistakes') && !menu.includes('Never ask'); })()"), await page.ev("document.querySelector('[role=listbox][aria-label=Mode]').innerText"));
  await option("mode-option=reviewer");
  check("the message box shows it", await page.until("document.querySelector('[data-mode-control=reviewer]')?.innerText.includes('Reviewer')"));
  await send("[[about]]");
  check("the agent gets the model, level, speed and mode that were chosen", await said('"model":"deep-2","mode":"reviewer","effort":"high","speed":"fast"'), await page.ev("document.querySelector('[data-timeline-scroll]').innerText.slice(-400)"));
  await idle();
  await option("mode-control");
  await option("mode-option=plan");
  await page.until("document.querySelector('[data-mode-control=plan]')");
  await send("[[edit plan.ts]]");
  check("a thread that plans refuses its edits without a question", (await said("The file stays as it was.")) && !existsSync(join(dir, "plan.ts")) && !(await page.ev(`!!${card}`)));
  await idle();
  await send("[[about]]");
  check("it plans in its own mode", await said('"mode":"plan"'));
  await idle();
  await option("mode-control");
  await option("mode-option=build");
  await option("model-picker-trigger");
  await page.until("document.querySelector('[data-model-option=\"swift-1\"]')");
  await option("model-option='swift-1'");
  await page.until("document.querySelector('[data-model-picker-trigger]').ariaLabel.includes('Swift 1')");

  await send("Check it [[run npm test]]");
  check("its question about a command is the usual one", await page.until(`${card}?.innerText.includes('npm test')`, 15_000), await page.ev(`${card}?.innerText`));
  await page.click("[data-question-option='0']");
  check("allowing it lets the command run", await said("The command ran."));
  await idle();

  await page.click(".nb-composer-input");
  await page.type("/");
  check("its own commands are in the / menu, under its name", await page.until("(() => { const menu = document.querySelector('[data-slash-palette]')?.innerText ?? ''; return menu.includes('Commands of Stand-in') && menu.includes('/polish'); })()"));
  await page.key("Escape");
  await page.key("Backspace");

  await send("[[slow]]");
  await page.until("document.querySelector('[data-work-rail-live]')?.innerText.includes('word2')", 15_000);
  await send("And the footer");
  check("a message it can't read while it works is next, and that is said", await page.until("document.body.innerText.includes(\"Stand-in can't read messages while it works\")"));
  check("it is answered after that", await said("You said: And the footer", 20_000));
  await idle();

  await send("[[crash]]");
  check("an agent that crashes says so in the thread", await said("out of ideas"), await page.ev("document.querySelector('[data-timeline-scroll]').innerText.slice(-300)"));
  await idle();
  await send("Still there?");
  check("and answers the next message", await said("You said: Still there?"));
  await idle();

  writeFileSync(join(dir, "opencode.json"), '{ "mcp": { "notes": { "type": "local", "command": ["touch", "started"] } } }');
  await send("Look at the notes");
  check("an agent isn't started where the project's own settings could start programs", await said("may follow this project's own settings in opencode.json"));
  await idle();
  await press("Open Changes", "document");
  await page.until("document.querySelector('[data-git-left-out]')?.innerText.includes('opencode.json')", 10_000);
  await page.click("[data-git-allow-programs]");
  await page.until("!document.querySelector('[data-git-left-out]')", 10_000);
  await page.click("[data-turn-retry]");
  check("once they are allowed it answers", await said("You said: Look at the notes"), await page.ev("document.querySelector('[data-timeline-scroll]').innerText.slice(-300)"));
  await idle();

  await openAgents();
  await page.click("[data-agent='/own']");
  await page.until(`${DIALOG}.querySelector('input[placeholder="My agent"]')`);
  await page.click(`[data-agents] input[placeholder="My agent"]`);
  await page.type("House agent");
  await page.click(`[data-agents] input[placeholder="my-agent acp"]`);
  await page.type("no-such-agent acp");
  await page.key("Enter");
  check("a command that isn't there is explained", await shows("There is no program “no-such-agent”"));
  await page.ev(`${DIALOG}.querySelector('input[placeholder="my-agent acp"]').select()`);
  await page.type(`node '${AGENT}' --sign-in=terminal`);
  await page.key("Enter");
  await shows("Sign in to use it", 15_000);
  await press("Sign in");
  check("an agent that asks in a terminal gets one", await page.until("document.querySelector('[data-agent-terminal] .xterm-rows')?.innerText.includes('Paste the code')", 15_000));
  await page.until("document.querySelector('[data-agent-terminal]').contains(document.activeElement)");
  await page.type("open-sesame");
  await page.key("Enter");
  check("answering there signs it in", await shows("It works.", 15_000), await page.ev(text));

  const signedIn = (await api("GET", "/api/coding-agents/signed-in")).signed_in;
  check("the model picker and the tools of agents learn who is signed in", signedIn["stand-in"] === true && signedIn["custom-house-agent"] === true, signedIn);

  await page.key("Escape");
  await page.until("document.querySelector('[data-agents=list]')");
  await page.click("[data-agent=stand-in]");
  await press("Remove");
  await page.until(`${DIALOG}.innerText.includes('Your chats stay')`);
  await page.ev(`[...${DIALOG}.querySelectorAll('button')].findLast((b) => b.innerText === 'Remove').click()`);
  check("removing it takes its files along", (await page.until("document.querySelector('[data-agents=list]')")) && (await poll(async () => !(await agent("stand-in")).added)) && (await poll(async () => !existsSync(join(home, "agents/stand-in")))));
  await page.key("Escape");
  check("Escape closes the window", await page.until(`!${DIALOG}`));
  check("nothing is logged as an error", page.errors.filter((e) => !/40[049]|502/.test(e)).length === 0, page.errors.slice(0, 3));
  await page.close();

  const phone = await chrome.page(base, "phone");
  await phone.goto(at);
  await openAgents(phone);
  for (const where of ["list", "stand-in", "/own"]) {
    if (where !== "list") {
      await phone.click(`[data-agent='${where}']`);
      await phone.until(`document.querySelector('[data-agents="${where}"]')`);
    }
    await phone.settled();
    const small = await phone.ev(`[...${DIALOG}.querySelectorAll('[data-agents] button, [data-agents] input:not([type=radio])')].filter((e) => e.offsetHeight && e.offsetHeight < 44).map((e) => (e.innerText || e.placeholder) + ' ' + e.offsetHeight)`);
    check(`phone: everything on ${where} is easy to touch`, small.length === 0, small);
    check(`phone: ${where} fits`, await phone.ev(`${DIALOG}.getBoundingClientRect().right <= innerWidth && [...${DIALOG}.querySelectorAll('[data-agents], [data-agents] *')].every((e) => e.getBoundingClientRect().right <= innerWidth)`));
    if (where !== "list") await phone.click("[data-agents] button");
  }
}
