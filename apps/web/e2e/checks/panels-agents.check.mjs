// Agents and the shared board: finished agents stay listed, and nothing you typed is lost.
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 4 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const root = `/api/projects/${project.id}`;
  await sandbox.api("PUT", "/api/team/config", { enabled: true });
  await sandbox.api("POST", `${root}/lanes`, { role: "builder", title: "Read the notes", prompt: "Say hello", parent_thread_id: threads[0].id, provider_id: "mock", model: "mock-1" });
  const feed = async () => (await sandbox.api("GET", `${root}/team`)).events;
  check("the agent finishes", await poll(async () => (await feed()).some((event) => event.kind === "turn_receipt"), 20_000));
  check("the feed claims no checks that never ran", (await feed()).every((event) => event.verify_passed == null));

  const page = await chrome.page(sandbox.base, "desktop");
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=agents`);
  const drawer = `document.querySelector('[data-agents-panel]')`;
  check("a finished agent is still listed", await page.until(`${drawer}?.textContent.includes("Read the notes") && ${drawer}.textContent.includes("Finished")`, 10_000));

  // Beside the chat like the other panels, with nothing of it over the conversation.
  const beside = `(() => { const chat = document.querySelector("[data-timeline-scroll]").getBoundingClientRect(), panel = ${drawer}?.closest("aside").getBoundingClientRect(); return !!panel && panel.width >= 360 && panel.left >= chat.right && panel.right <= innerWidth; })()`;
  const tab = (view) => `document.querySelector('[data-panel-view="${view}"]')?.ariaSelected === "true"`;
  check("the subagents stand beside the chat at 1280 by 800", (await page.ev(beside)) && (await page.ev(tab("agents"))));
  await page.click('[data-panel-view="changes"]');
  check("the panel's tabs lead from them to the changes", await page.until(`!${drawer} && ${tab("changes")} && !new URLSearchParams(location.search).get("panel")?.includes("agents")`));
  await page.click('[data-panel-view="agents"]');
  check("and back", await page.until(`${beside} && location.search.includes("panel=agents")`));

  await page.ev(`[...${drawer}.querySelectorAll("button")].find((b) => b.textContent.includes("Read the notes")).click()`);
  await page.until(`document.querySelector('[aria-label="Instruction for this agent"]')`);
  const running = "document.querySelector('[data-stop-turn-btn]')";
  await page.click("[data-composer-shell] textarea");
  await page.type("[[slow]] [[long]] Take your time");
  await page.key("Enter");
  await page.until(running, 10_000);
  await page.click('[aria-label="Instruction for this agent"]');
  await page.type("Read them again");
  await page.key("Escape");
  await new Promise((r) => setTimeout(r, 500));
  check("Escape keeps an instruction that is being written", await page.ev(`${drawer}?.querySelector("textarea").value === "Read them again"`));
  const typed = `${drawer}?.querySelector("textarea")?.value === "Read them again"`;
  await page.click('[data-panel-view="changes"]');
  await page.until(`!${drawer}`);
  await page.click('[data-panel-view="agents"]');
  check("so does another tab of the panel", await page.until(typed));
  // Sent, but the answer takes its time and then says no.
  await page.ev(`(() => { const real = window.fetch; window.fetch = (url, init) => /\\/lanes\\/[^/]+\\/message$/.test(String(url)) ? new Promise((done) => { window.refuse = () => { window.fetch = real; done(new Response('{"error":"The agent is away"}', { status: 503, headers: { "content-type": "application/json" } })); }; }) : real(url, init); })()`);
  await page.click('[aria-label="Instruction for this agent"]');
  await page.key("Enter");
  await page.until("!!window.refuse");
  await page.click('[data-panel-view="changes"]');
  await page.until(`!${drawer}`);
  await page.click('[data-panel-view="agents"]');
  check("one that is on its way is not in the box again", await page.until(`${drawer}?.querySelector("textarea")?.value === ""`), await page.ev(`${drawer}?.querySelector("textarea")?.value`));
  await page.ev("window.refuse()");
  check("and is back when it could not be sent", await page.until(typed));
  await page.click("[data-composer-shell] textarea");
  await page.key("Escape");
  check("Escape closes the panel with the agents and nothing else", (await page.until(`!${drawer}`)) && (await page.ev(`!!${running}`)));
  await page.key("Escape");
  check("the next Escape stops the turn", await page.until(`!${running}`));

  await sandbox.api("POST", `${root}/lanes`, { role: "builder", title: "Count slowly", prompt: "[[slow]] [[long]] Count", parent_thread_id: threads[0].id, provider_id: "mock", model: "mock-1" });
  const row = "[data-crew-open]";
  check("a subagent at work has its line in the chat", await page.until(`document.querySelector("${row}")?.innerText.includes("Count slowly")`, 10_000));
  check("and is counted at the button of the panel", await page.until(`document.querySelector("[data-topbar-sidepanel-btn]").innerText.trim() === "1"`));
  const topRight = `(() => { const box = document.querySelector("[data-timeline-scroll]").getBoundingClientRect(); return [20, 60, 140].every((left) => !!document.elementFromPoint(box.right - left, box.top + 24)?.closest("[data-timeline-scroll]")); })()`;
  check("nothing lies over the chat for it", await page.ev(topRight));
  await page.click(row);
  check("a click opens its work beside the chat", await page.until(`${beside} && ${drawer}.innerText.includes("Count slowly")`));
  await page.click("[data-composer-shell] textarea");
  await page.key("Escape");
  await page.until(`!${drawer}`);

  const phone = await chrome.page(sandbox.base, "phone");
  const written = `document.querySelector('[aria-label="Instruction for this agent"]')`;
  for (const [moment, value] of [["first", "Read them again"], ["again", "Read them again, please"]]) {
    await phone.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=agents`);
    const opens = await phone.until(`${drawer}?.innerText.includes("Read the notes")`, 15_000);
    check(`phone: the address opens the panel, ${moment}`, opens, await phone.ev(`location.href + " " + document.body.innerText.slice(0, 300)`));
    await phone.ev(`[...${drawer}.querySelectorAll("button")].find((b) => b.textContent.includes("Read the notes")).click()`);
    check(`phone: the box of a subagent has what was written there, ${moment}`, await phone.until(`${written}?.value === ${JSON.stringify(value)}`), await phone.ev(`${written}?.value`));
    if (moment === "again") break;
    await phone.click('[aria-label="Instruction for this agent"]');
    await phone.type(", please");
    await phone.key("Escape");
    check("phone: Escape closes the panel over the chat", await phone.until(`!${drawer}`));
  }
  check("phone: no page errors", phone.errors.length === 0, phone.errors.join("; "));
  await phone.close();

  const { thread } = await sandbox.api("POST", `${root}/master/enable`, {});
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const board = `[...document.querySelectorAll("button")].find((b) => /^(Board|Focus)$/.test(b.textContent.trim()))`;
  await page.until(board, 10_000);
  await page.ev(`${board}.click()`);
  const shared = `[...document.querySelectorAll("button")].find((b) => /^(Swarm Blackboard|Shared by agents)$/.test(b.textContent.trim()))`;
  await page.until(shared);
  await page.ev(`${shared}.click()`);
  const note = `document.querySelector('[aria-label="Add note"]')`;
  await page.until(note);
  await page.send("Network.setBlockedURLs", { urls: ["*/swarm/tools/nb_swarm_note*"] });
  await page.click('[aria-label="Add note"]');
  await page.type("ports: use 7700");
  await page.key("Enter");
  check("a note that can't be saved says so", await page.until(`document.querySelector('[role="alert"]')?.textContent.includes("was not saved")`));
  check("and stays in the box", (await page.ev(`${note}.value`)) === "ports: use 7700");
  await page.send("Network.setBlockedURLs", { urls: [] });
  await page.click('[aria-label="Add note"]');
  await page.key("Enter");
  check("saving it again clears the box", await page.until(`${note}.value === "" && document.querySelector('section[aria-label="Notes"]').textContent.includes("use 7700")`), await page.ev(`[${note}.value, document.querySelector('[role="alert"]')?.textContent, document.querySelector('section[aria-label="Notes"]').textContent]`));
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
