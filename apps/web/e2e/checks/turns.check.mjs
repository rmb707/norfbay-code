// Two windows on one thread, failures, a full disk, and a daemon that goes away in the middle of a reply.
import { chmodSync, existsSync, mkdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 5, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const open = async (thread) => {
    const page = await chrome.page(sandbox.base);
    await page.goto(`/?project=${project.id}&thread=${thread.id}`);
    return page;
  };
  const say = async (page, text) => { await page.click(".nb-composer-input"); await page.type(text); await page.key("Enter"); };
  const shows = (text) => `document.querySelector('[data-timeline-scroll]').innerText.includes(${JSON.stringify(text)})`;
  const idle = (page) => page.until("!document.querySelector('[data-stop-turn-btn]')", 15_000);
  const timeline = async (thread) => (await sandbox.api("GET", `/api/threads/${thread.id}/state`)).timeline.filter((m) => m.role !== "reasoning");
  const until = (done, ms = 15_000) => poll(done, ms);

  const [first, second] = [await open(threads[0]), await open(threads[0])];
  await say(first, "[[slow]] first question");
  check("the other window shows the reply as it is written", await second.until("document.querySelector('[data-stop-turn-btn]')"));
  const sent = await sandbox.api("POST", `/api/threads/${threads[0].id}/send`, { content: "second question" });
  check("a message sent meanwhile waits its turn", sent.queued === true, sent);
  check("both are answered", await until(async () => (await timeline(threads[0])).filter((m) => m.role === "assistant").length === 2));
  const rows = await timeline(threads[0]);
  check("each message is there once, in order", rows.map((m) => m.role).join() === "user,assistant,user,assistant" && rows[2].content === "second question", rows.map((m) => `${m.role}: ${m.content.slice(0, 40)}`));
  check("both windows show the last answer", (await Promise.all([first, second].map((page) => page.until(shows("second question"))))).every(Boolean));

  const failing = await open(threads[1]);
  await say(failing, "[[error 401]] hello");
  check("a failure says what is wrong", await failing.until(shows("did not accept your sign-in"), 15_000));
  const failed = JSON.parse((await timeline(threads[1])).at(-1).metadata_json);
  check("and names its cause for the page", failed.failure?.cause === "sign_in", failed.failure);

  // The database refuses what agents write, as a full disk does.
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  db.exec("PRAGMA busy_timeout=5000; CREATE TRIGGER full BEFORE INSERT ON timeline_items WHEN new.role = 'assistant' BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END");
  const unsaved = await open(threads[4]);
  const reply = "document.querySelector('article[aria-label^=Reply]')";
  const kept = `${reply}?.querySelector("[data-unsaved]")?.innerText.includes("not saved: the disk is full") && ${reply}.querySelector("[data-message-text]").innerText.length > 20`;
  await say(unsaved, "is there room?");
  check("a reply that cannot be saved stays, and says so", await unsaved.until(kept, 15_000));
  check("and is not in the database", db.prepare("SELECT 1 FROM timeline_items WHERE thread_id = ? AND role = 'assistant'").all(threads[4].id).length === 0);
  await unsaved.goto(`/?project=${project.id}&thread=${threads[4].id}`);
  check("it is there after a reload as well", await unsaved.until(kept));
  db.exec("DROP TRIGGER full");
  await say(unsaved, "and now?");
  check("once there is room it is saved, and the warning goes", (await unsaved.until("document.querySelectorAll('article[aria-label^=Reply]').length === 2 && !document.querySelector('[data-unsaved]')", 15_000)) && (await until(() => db.prepare("SELECT role FROM timeline_items WHERE thread_id = ? AND role != 'reasoning' ORDER BY created_at, rowid").all(threads[4].id).map((m) => m.role).join() === "user,assistant,user,assistant")));
  db.close();

  const cut = await open(threads[2]);
  await say(cut, "[[slow]] [[long]] a long answer");
  await until(async () => (await sandbox.api("GET", `/api/threads/${threads[2].id}/state`)).active_run?.text?.length > 10);
  await new Promise((r) => setTimeout(r, 3500)); // The reply so far is written down every three seconds.
  await sandbox.restart("SIGKILL");
  const saved = (await timeline(threads[2])).at(-1);
  check("a crash keeps the reply so far", saved.role === "assistant" && saved.content.length > 60, saved.content);
  check("and says that it was cut off", JSON.parse(saved.metadata_json).failure?.cause === "app_closed");
  check("the open window shows it without a reload", await cut.until(shows("NB Code closed before this reply was finished"), 15_000));
  check("and the thread can be used again", await idle(cut));

  await sandbox.api("POST", `/api/threads/${threads[3].id}/send`, { content: "[[slow]] [[long]] work through a restart" });
  await until(async () => (await sandbox.api("GET", `/api/threads/${threads[3].id}/state`)).active_run?.text?.length > 10);
  await sandbox.restart("SIGTERM");
  const quit = (await timeline(threads[3])).at(-1);
  check("quitting keeps the reply so far too", quit.role === "assistant" && JSON.parse(quit.metadata_json).failure?.cause === "app_closed", quit.content);

  const updated = await open(threads[3]);
  await say(updated, "[[slow]] [[long]] work through an update");
  await until(async () => (await sandbox.api("GET", `/api/threads/${threads[3].id}/state`)).active_run?.text?.length > 10);
  const { version } = await sandbox.api("GET", "/api/health");
  await sandbox.api("POST", "/api/system/prepare-update-restart", { target_version: version });
  await sandbox.restart("SIGTERM");
  check("after an update the work goes on by itself", await updated.until("document.querySelectorAll('[data-update-resume-divider]').length === 1 && document.querySelector('[data-stop-turn-btn]')", 20_000));
  check("and one line says so", (await updated.ev("document.querySelector('[data-update-resume-divider]').innerText")).includes(`Updated to v${version}. The work goes on.`) && !(await updated.ev(shows("is being updated"))));
  const parts = await updated.ev("[...document.querySelectorAll('article[aria-label^=Reply]')].map((it) => it.innerText)");
  check("what was written before it is no failure", parts.at(-1).includes("Part 0") && !parts.at(-1).includes("closed before"), parts.at(-1));
  check("the one that quitting cut off still is", parts[0].includes("NB Code closed before this reply was finished"), parts[0]);
  await updated.click("[data-stop-turn-btn]");
  await idle(updated);

  // Everything runs at once: three replies, one with a message behind it, and a command-line agent at work.
  const many = sandbox.projects[1].threads.slice(0, 4);
  const [talk, agent] = [many.slice(0, 3), many[3]];
  const bin = join(sandbox.home, ".local/bin");
  const beat = join(sandbox.home, "beat");
  mkdirSync(bin, { recursive: true });
  writeFileSync(join(bin, "claude"), `#!/bin/bash
[ "$1" = auth ] && { echo '{"loggedIn":true}'; exit; }
[ "$1" = --version ] && { echo 9.9.9; exit; }
echo '{"type":"system","subtype":"init","session_id":"s"}'
while echo working >> '${beat}'; do sleep 0.1; done &
wait
`);
  chmodSync(join(bin, "claude"), 0o755);
  await sandbox.api("POST", "/api/settings/providers", { id: "agent", display_name: "Agent", driver: "claude_cli", enabled: true, default_model: "m", allowed_models: ["m"] });
  await sandbox.api("POST", `/api/threads/${agent.id}/send`, { content: "work on it", provider_id: "agent", model: "m" });
  await Promise.all(talk.map((thread, i) => sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: `[[slow]] [[long]] question ${i}` })));
  await sandbox.api("POST", `/api/threads/${talk[0].id}/send`, { content: "and then this" });
  check("they all work", await until(async () => existsSync(beat) && (await Promise.all(talk.map((t) => sandbox.api("GET", `/api/threads/${t.id}/state`)))).every((s) => s.active_run?.text?.length > 10)));
  await sandbox.restart("SIGKILL");
  const back = await Promise.all(many.map(timeline));
  check("after a crash each chat has its own question and reply, once", back.every((rows, i) => rows.length === 2 && rows[0].content.endsWith(i < 3 ? `question ${i}` : "work on it") && JSON.parse(rows[1].metadata_json).failure?.cause === "app_closed"), back.map((rows) => rows.map((m) => m.content.slice(0, 40))));
  const worked = () => statSync(beat).size;
  check("an agent does not go on without the app", await until(async () => { const before = worked(); await new Promise((r) => setTimeout(r, 500)); return worked() === before; }));

  const waiting = await chrome.page(sandbox.base);
  await waiting.goto(`/?project=${sandbox.projects[1].project.id}&thread=${talk[0].id}`);
  check("the message behind it still waits", await waiting.until("document.querySelector('[data-queued-item]')?.innerText.includes('and then this')"));
  await waiting.ev("(()=>{const b=document.querySelector('[data-send-queued-now]');b.click();b.click();})()");
  check("sent twice in a hurry, it is answered once", await until(async () => (await timeline(talk[0])).length === 4) && await waiting.until("!document.querySelector('[data-queued-item]')") && (await timeline(talk[0])).filter((m) => m.content === "and then this").length === 1);
  await idle(waiting);

  await waiting.ev("(()=>{const real=window.fetch;window.fetch=(url,init)=>/\\/send/.test(url)?(window.fetch=real,Promise.resolve(new Response('{\"error\":\"this model is gone\"}',{status:400,headers:{'content-type':'application/json'}}))):real(url,init);})()");
  await say(waiting, "keep my words");
  check("a message that can't be sent goes back into the message box", await waiting.until("document.querySelector('.nb-composer-input').textContent.includes('keep my words')&&document.body.innerText.includes('Could not send: this model is gone')"));
}
