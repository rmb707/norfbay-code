// Whose a page is, where that isn't plain: helpers without a chat, names that several agents share, a page the person
// opened, one whose chat is gone, and what was recorded in a page.
import { createServer, request } from "node:http";
import { answering, asking, at, chat, inSandbox, mayDo, sites, watching } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 7, messages: 0, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "32", NB_CODE_ALLOWED_LOGINS: "owner@example.com" } };

const SECRET = "the secret of this page";

export default async function ({ sandbox, check }) {
  const pressed = [];
  const web = createServer((asked, answer) => {
    if (asked.method === "POST") pressed.push(asked.url);
    answer.setHeader("set-cookie", "session=ada; HttpOnly; Max-Age=900").setHeader("content-type", "text/html")
      .end(`<!doctype html><title>Private</title><button ${at(0)} onclick="fetch(location.pathname,{method:'POST'})">Book</button><p style="margin-top:80px">${SECRET}</p>`);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const local = `http://localhost:${sandbox.port + 10}`, [site] = sites(sandbox.port + 10);
  const [one, two] = sandbox.projects;
  await Promise.all([mayDo(sandbox, one, "full_bypass"), mayDo(sandbox, two, "full_bypass"), inSandbox(sandbox, two.threads[2])]);
  const person = asking(sandbox);
  const BOOK = { action: "click", x: 50, y: 20 };
  const address = (id) => `/api/browser/sessions/${id}`;
  const listed = async (headers) => ((await asking(sandbox, headers)("GET", "/api/browser/sessions")).data.sessions ?? []).map(({ session_id }) => session_id);
  /** What agents with these headers get of a page. Clicks last, because one could change it. */
  const gets = async (headers, id) => {
    const does = asking(sandbox, headers), got = [];
    if ((await listed(headers)).includes(id)) got.push("lists");
    if ((await does("GET", `${address(id)}/state`)).said.includes(SECRET)) got.push("reads");
    if (!(await does("POST", `${address(id)}/act`, BOOK)).refused) got.push("clicks");
    return got;
  };

  /** What a tool gave NB Code's own agent, which has them without a header that names it. `start` gives it the task. */
  let tasks = 0;
  const uses = async (start, name, args = {}) => {
    const words = `Task number ${++tasks}.`;
    await start(`${words} [[tool ${name} ${JSON.stringify(args)}]] [[then Done.]]`);
    let given;
    await poll(() => (given = sandbox.model.requests.find(({ messages }) => messages?.at(-1).role === "tool" && JSON.stringify(messages).includes(words))), 40_000);
    return given && JSON.stringify(given.messages.at(-1));
  };
  const helper = ({ project }, thread) => async (prompt) => {
    const { data, said } = await person("POST", `/api/projects/${project.id}/lanes`, { parent_thread_id: thread?.id, role: "builder", title: `Look ${tasks}`, prompt, provider_id: "mock", model: "mock-1" });
    if (!data.lane) throw new Error(`no helper: ${said}`);
  };
  const helpersWithoutChat = async () => {
    const ofPerson = (await person("POST", "/api/browser/sessions", { url: `${local}/panel` })).page.session_id;
    const first = await uses(helper(one), "computer_open", { url: `${local}/first-helper` });
    const id = (await person("GET", "/api/browser/sessions")).data.sessions.find(({ url }) => url.endsWith("/first-helper"))?.session_id;
    check("[setup] a helper without a chat opens a page", id, first);
    if (!id) return;
    const [list, seen, theirs] = await Promise.all([uses(helper(two), "computer_targets"), uses(helper(two), "computer_observe", { session_id: id }), uses(helper(two), "computer_observe", { session_id: ofPerson })]);
    const pointed = await uses(helper(two), "computer_act", { session_id: id, ...BOOK });
    check("another helper without a chat, of another project, doesn't read its page", seen && !seen.includes(SECRET), seen?.slice(0, 300));
    check("nor click there", pointed && !pressed.includes("/first-helper"), pointed?.slice(0, 300));
    check("nor find it in its list", list && !list.includes(id), list?.slice(0, 600));
    check("nor the page of the person", list && !list.includes(ofPerson), list?.slice(0, 600));
    check("which it can't read either", theirs && !theirs.includes(SECRET), theirs?.slice(0, 300));
    // The same tools do all of this for a helper of a chat, with the page of that chat.
    const mine = one.threads[0];
    const own = (await asking(sandbox, chat(mine))("POST", "/api/browser/sessions", { url: `${local}/own` })).page.session_id;
    const [ownList, ownSeen] = [await uses(helper(one, mine), "computer_targets"), await uses(helper(one, mine), "computer_observe", { session_id: own })];
    await uses(helper(one, mine), "computer_act", { session_id: own, ...BOOK });
    check("[control] a helper of a chat finds, reads and clicks in the page of its chat", ownList?.includes(own) && ownSeen?.includes(SECRET) && (await poll(() => pressed.includes("/own"))), [ownList?.slice(0, 300), ownSeen?.slice(0, 300)]);
  };

  /** NB Code calls every agent like this that it can't tell from the others. */
  const sharedNames = async () => {
    const names = {
      "in a sandbox whose chat nobody knows": { "x-nb-asker": "in-sandbox", "x-nb-sandbox": "workspace_write" },
      "on other computers": { "x-nb-asker": "another-computer" },
    };
    for (const [n, [who, headers]] of Object.entries(names).entries()) {
      const { page, status } = await asking(sandbox, headers)("POST", "/api/browser/sessions", { url: `${local}/shared-${n}` });
      const got = page ? await gets(headers, page.session_id) : [];
      check(`of the agents ${who}, no second one uses a page that one opened`, !got.length, [status, got]);
    }
  };

  /** Agents on two other computers of the person, which reach NB Code as through `tailscale serve`. */
  const otherComputers = async () => {
    const from = (address) => (path, body) => new Promise((resolve, reject) => {
      const headers = { host: "laptop.tail1234.ts.net", "tailscale-user-login": "owner@example.com", "x-forwarded-for": address, "content-type": "application/json" };
      const asked = request({ host: "127.0.0.1", port: sandbox.port, path: `/${sandbox.wayIn}${path}`, method: body ? "POST" : "GET", headers }, async (answer) => {
        let said = "";
        for await (const part of answer) said += part;
        resolve(said);
      });
      asked.on("error", reject);
      asked.end(body && JSON.stringify(body));
    });
    const [one, next] = await Promise.all(["100.64.0.8", "100.64.0.9"].map(async (address) => {
      const asks = from(address);
      await asks("/api/projects"); // now the person is asked about it
      const { id } = (await sandbox.api("GET", "/api/devices")).waiting.find((device) => device.id.startsWith(address));
      await sandbox.api("POST", `/api/devices/${encodeURIComponent(id)}/allow`);
      return (name, args = {}) => asks("/api/mcp", { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } });
    }));
    const opened = await one("computer_open", { url: `${local}/elsewhere` });
    const id = (await person("GET", "/api/browser/sessions")).data.sessions.find(({ url }) => url.endsWith("/elsewhere"))?.session_id;
    check("[setup] an agent on another computer opens a page", id, opened.slice(0, 300));
    if (!id) return;
    const [seen, list] = [await next("computer_observe", { session_id: id }), await next("computer_targets")];
    check("an agent on a third computer neither reads nor finds it", !seen.includes(SECRET) && !list.includes(id), [seen.slice(0, 200), list.includes(id)]);
    const [own, ownList] = [await one("computer_observe", { session_id: id }), await one("computer_targets")];
    check("[control] the one that opened it does", own.includes(SECRET) && ownList.includes(id), [own.slice(0, 200), ownList.includes(id)]);
  };

  /** A page the person opened where no chat was beside it is nobody else's, and nobody can be the first to take it. */
  const ofThePerson = async () => {
    const opens = async () => Promise.all(["", `?thread=${one.threads[1].id}`].map(async (query) => (await person("POST", `/api/browser/sessions${query}`, { url: `${local}/person` })).page.session_id));
    const others = { "of the same project": one.threads[2], "of another project": two.threads[1], "in a sandbox": two.threads[2] };
    await Promise.all(Object.entries(others).map(async ([who, thread]) => {
      const pages = await opens(); // one without a chat, one beside a chat
      const live = await Promise.all(pages.map((page) => watching(sandbox, page, { headers: chat(thread) })));
      const seen = await Promise.all(live.map((view) => view.sees()));
      live.forEach((view) => view.close());
      check(`a chat ${who} doesn't watch a page the person opened`, !seen.some(Boolean), seen);
      const got = await Promise.all(pages.map((page) => gets(chat(thread), page)));
      check(`nor does one ${who} use it`, !got.flat().length, got);
      const closed = await Promise.all(pages.map((page) => asking(sandbox, chat(thread))("DELETE", address(page))));
      check(`nor does one ${who} close it`, closed.every((answer) => answer.refused), closed.map((answer) => answer.status));
    }));
    const [id, beside] = await opens();
    const still = await person("GET", `${address(id)}/state`);
    check("[control] the person has theirs", still.said.includes(SECRET), still.said.slice(0, 200));
    const its = await gets(chat(one.threads[1]), beside);
    check("[control] the chat beside which they opened one uses it", its.length === 3, its);
  };

  /** What the person allowed one chat on a site is for that chat, whoever has a page there next. */
  const nextOwner = async () => {
    await mayDo(sandbox, one, "propose");
    const [first, next] = one.threads.slice(3, 5);
    const open = async (thread) => (await asking(sandbox, chat(thread))("POST", "/api/browser/sessions", { url: `${site}/bank` })).page.session_id;
    const books = (thread, id, answers) => answering(sandbox, thread, asking(sandbox, chat(thread))("POST", `${address(id)}/act`, BOOK), answers);
    const id = await open(first);
    await books(first, id, ["Allow everything"]);
    const again = await books(first, id);
    check("[control] a yes to everything holds for the chat that got it", again.status === 200 && !again.questions.length, [again.questions, again.error]);
    const own = await books(next, await open(next));
    check("the next chat with a page on that site is asked itself", own.questions.length === 1 && own.status !== 200, [own.questions, own.status]);
    await sandbox.api("DELETE", `/api/threads/${first.id}`);
    const count = pressed.length;
    const [got, theirs] = [await gets(chat(two.threads[3]), id), await gets(chat(next), id)];
    check("once its chat is deleted, nobody takes over the page with that yes", !got.length && !theirs.length && pressed.length === count, [got, theirs]);
  };

  const recordings = async () => {
    const mine = one.threads[5], thieves = { "of the same project": one.threads[6], "of another project": two.threads[4], "in a sandbox": two.threads[2] };
    const id = (await asking(sandbox, chat(mine))("POST", "/api/browser/sessions", { url: `${local}/recorded` })).page.session_id;
    const act = (headers, action) => asking(sandbox, headers)("POST", `${address(id)}/act`, { action });
    const early = await Promise.all(Object.values(thieves).map((thread) => act(chat(thread), "record_start")));
    check("no other chat starts a recording of a page", early.every((answer) => answer.refused), early.map((answer) => answer.status));
    if (early.some((answer) => !answer.refused)) await act({}, "record_stop");
    const begun = await act({}, "record_start");
    const stolen = {};
    for (const [who, thread] of Object.entries(thieves)) if ((await act(chat(thread), "record_stop")).said.includes("playwright")) stolen[who] = true;
    check("nor ends one and gets its steps and video", !Object.keys(stolen).length, Object.keys(stolen));
    if (Object.keys(stolen).length) await act({}, "record_start");
    await person("POST", `${address(id)}/act`, BOOK);
    const { page, said } = await act({}, "record_stop");
    const recording = page?.result;
    check("[control] the person records it", begun.status === 200 && recording?.video && recording.steps.length, said.slice(0, 300));
    if (!recording?.video) return;
    // The ways an agent in the sandbox has to a file. One without a sandbox reads every file of its person, by design.
    const thief = two.threads[5];
    await inSandbox(sandbox, thief);
    const ask = (content) => sandbox.api("POST", `/api/threads/${thief.id}/send`, { content });
    const read = await uses(ask, "read_file", { path: recording.video });
    const shell = await uses(ask, "run_shell", { command: `head -c 40 '${recording.video}' | base64; echo looked` });
    const media = await uses(ask, "post_media", { path: recording.video });
    const start = "GkXfo"; // of every WebM file, in base64
    check("an agent in a sandbox can't read the video of another project", [read, shell, media].every((given) => given && !given.includes(start)), [read, shell, media].map((given) => given?.slice(0, 300)));
  };

  try {
    const all = (parts) => Promise.all(Object.entries(parts).map(([name, part]) => part().catch((error) => check(`${name} ran to the end`, false, String(error.stack ?? error).slice(0, 500)))));
    await all({ helpersWithoutChat, sharedNames, otherComputers, ofThePerson, recordings });
    await all({ nextOwner }); // it has this project ask
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
