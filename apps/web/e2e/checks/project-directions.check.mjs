// Keep an instruction that began in another chat. Exercise real storage, owner controls, and fresh provider requests.
import assert from "node:assert/strict";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 2, threads: 2, messages: 0 };
export default async function ({ sandbox, chrome, check }) {
  const [{ project, threads }, foreign] = sandbox.projects;
  const root = "/api/projects/" + project.id;
  const dir = root + "/directions";
  const { api } = sandbox;
  const { thread } = await api("POST", root + "/master/enable", {});
  const original = "The old crossing is open. " + "More detail. ".repeat(450) + "The observatory is optional.";
  const updated = "The new crossing stays open after midnight. The observatory is optional.";
  const send = (id, content, extra = {}) => api("POST", "/api/threads/" + id + "/send", { content, ...extra });
  const find = (view, q = "") => api("GET", dir + "?view=" + view + "&q=" + encodeURIComponent(q));
  await send(threads[0].id, original);
  await send(threads[1].id, "An assistant invented another crossing.", { by_agent: true });
  await send(foreign.threads[0].id, "Unrelated crossing in another project.");
  check("the project index finds text from the middle of a long source", await poll(async () => (await find("messages", "observatory")).items.length === 1, 10000));
  const records = (await find("messages", "crossing")).items;
  check("only the person's message from this project is returned", records.length === 1 && records[0].thread === threads[0].id, records.length);
  const open = async (p, id) => {
    await p.goto(`/?project=${project.id}&thread=${id}`);
    await p.until("document.querySelector('.nb-project-tabs button:last-child')");
    await p.click(".nb-project-tabs button:last-child");
    await p.until("document.querySelector('.direction-toggle')");
    await p.click(".direction-toggle");
  };
  const desktop = await chrome.page(sandbox.base, "desktop");
  await open(desktop, thread.id);
  const click = async (p, label) => {
    const target = `[...document.querySelectorAll('.nb-directions button')].find(b=>!b.disabled && b.textContent.trim()===${JSON.stringify(label)})`;
    assert.ok(await p.until(target), "Missing " + label);
    await p.ev(`${target}.click()`);
  };
  await click(desktop, "Original messages");
  await desktop.click(".direction-search input");
  await desktop.type("observatory");
  check("an owner can open the result", await desktop.until("document.querySelector('.direction-results button')"));
  await desktop.click(".direction-results button");
  check("the complete text is available", await desktop.until(`document.querySelector('.nb-directions .words')?.textContent.length===${original.length}`));
  await click(desktop, "Keep for project");
  await desktop.click(".nb-directions [name=title]");
  await desktop.type("Crossing rules");
  await click(desktop, "Save direction");
  check("the saved decision is current", await desktop.until("document.querySelector('.direction-results strong')?.textContent==='Crossing rules'"));
  const saved = (await find("current")).items[0];
  const detail = await api("GET", dir + "?id=" + saved.id);
  check("save uses the original, not the preview", detail.body === original && detail.source_message === records[0].id);
  await assert.rejects(api("POST", dir, { action: "save", title: "Wrong project", source_message: "missing" }), /409/);
  // Hold a detail request open while switching tabs. An old response cannot populate a different view.
  await desktop.ev(`(() => {
    const fetchNow = window.fetch;
    window.fetch = async (...args) => {
      const result = await fetchNow(...args);
      if (String(args[0]).includes("directions?") && String(args[0]).includes("id=")) {
        await new Promise(resolve => window.releaseDetail = resolve);
        window.fetch = fetchNow;
      }
      return result;
    };
  })()`);
  await desktop.click(".direction-results button");
  assert.ok(await desktop.until("!!window.releaseDetail"));
  await click(desktop, "Original messages");
  await desktop.ev("window.releaseDetail()");
  check("an old response cannot change the view", await desktop.until("document.querySelector('.direction-search input')?.placeholder==='Search all project chats' && document.querySelector('.direction-results button') && !document.querySelector('.nb-directions .words')"));
  await click(desktop, "Current");
  assert.ok(await desktop.until("document.querySelector('.direction-results strong')?.textContent==='Crossing rules'"));
  await desktop.click(".direction-results button");
  await click(desktop, "Revise");
  await desktop.click(".nb-directions [name=body]");
  await desktop.ev("document.querySelector('.nb-directions textarea').select()");
  await desktop.type(updated);
  await desktop.click(".direction-toggle");
  await desktop.click(".direction-toggle");
  check("closing the section preserves a revision draft", await desktop.ev("document.querySelector('.nb-directions textarea')?.value") === updated);
  await click(desktop, "Save replacement");
  check("a correction replaces only its target", await poll(async () => (await find("current")).items[0]?.replaces === saved.id));
  await assert.rejects(api("POST", dir, { action: "save", title: "Late edit", body: "Stale.", replaces: saved.id }), /409/);
  await click(desktop, "History");
  check("the earlier version is retained", await desktop.until("document.querySelector('.direction-results span')?.textContent.includes('old crossing')"));
  check("no desktop errors", !desktop.errors.length, desktop.errors.join("; "));
  await desktop.close();
  await sandbox.restart("SIGTERM");
  const { thread: fresh } = await api("POST", root + "/threads", { title: "New chat", provider_id: "mock", model: "mock-1" });
  await api("POST", root + "/master", { thread_id: fresh.id });
  await send(fresh.id, "Describe access to the crossing.");
  const heard = what => sandbox.model.requests.find(r => r.messages?.some(m => m.role === "user" && JSON.stringify(m.content).includes(what)));
  check("a replacement master gets the current direction after restart", await poll(() => !!heard("Describe access to the crossing.")));
  const brief = JSON.stringify(heard("Describe access to the crossing.").messages);
  check("superseded wording stays out of the fresh brief", brief.includes(updated) && !brief.includes("old crossing"));
  const current = (await find("current")).items[0];
  const mcp = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, NB_CODE_THREAD_ID: fresh.id, HOME: sandbox.home });
  try {
    await mcp.request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "check", version: "1" } });
    const read = args => mcp.call("nb_swarm_read", { project_id: project.id, ...args });
    const result = await read({ direction_id: current.id });
    check("project agent can read the current source", result.data?.content === updated, result.failed ? result.text : "");
    check("project agent cannot request a retired version", (await read({ direction_id: saved.id })).failed);
    check("an unrelated project cannot be selected", (await read({ project_id: foreign.project.id, direction_query: "" })).failed);
  } finally { mcp.close(); }
  await api("POST", root + "/lanes", { role: "scout", title: "Inspect the crossing", prompt: "Find the crossing gate", parent_thread_id: fresh.id, provider_id: "mock", model: "mock-1" });
  check("a new worker also receives the owner correction", await poll(() => JSON.stringify(heard("Find the crossing gate")?.messages ?? []).includes(updated), 12000));
  const phone = await chrome.page(sandbox.base, "phone");
  await open(phone, fresh.id);
  check("saved directions are accessible on a phone", await phone.until("document.querySelector('.direction-results strong')?.textContent==='Crossing rules'"));
  check("no horizontal overflow", await phone.ev("document.querySelector('.nb-directions').scrollWidth <= document.querySelector('.nb-directions').clientWidth + 1"));
  await phone.click(".direction-results button");
  await click(phone, "Retire");
  await click(phone, "Move to history");
  check("retirement excludes both versions from active direction", await poll(async () => !(await find("current")).items.length && (await find("history")).items.length === 2));
  check("no phone errors", !phone.errors.length, phone.errors.join("; "));
  await phone.close();
}
