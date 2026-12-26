// Chats and settings survive crashes and damaged files, and search, deleting and backups work from the outside.
import { existsSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { DIALOG, poll } from "../helpers.mjs";

export default async function ({ sandbox, chrome, check }) {
  const { api, home, projects, restart } = sandbox;
  const [{ project, threads }] = projects;
  const file = (name) => join(home, name);
  const rows = (sql, ...args) => {
    const db = new DatabaseSync(file("nb-code.sqlite"), { readOnly: true });
    const found = db.prepare(sql).all(...args);
    db.close();
    return found;
  };
  const search = async (words) => (await api("GET", `/api/search?q=${encodeURIComponent(words)}&limit=5`)).hits.length;

  check("the size of the chats counts what was just written", (await api("GET", "/api/storage")).bytes > 100_000);

  // A thread with words in several languages and a tool call, written the way the app writes them.
  const texts = ["Fix the naïve parser's \"off by one\" bug", "数据库连接失败，请重试", "Обновление базы данных", "ERR_TOO_MANY_REDIRECTS in store.rs"];
  const thread = threads.at(-1);
  for (const text of texts) {
    await api("POST", `/api/threads/${thread.id}/send`, { content: text });
    // Its own reply: a message sent while the one before it still waits is joined to it.
    await until(async () => {
      const [asked, reply] = (await api("GET", `/api/threads/${thread.id}/state`)).timeline.slice(-2);
      return asked?.content === text && reply?.role === "assistant";
    });
  }
  const misses = [];
  for (const words of ["naive pars", "\"off by one\"", "parser's bug", "数据库", "连接", "базы дан", "err_too_many", "store.rs", "bug naïve"]) if (!(await search(words))) misses.push(words);
  check("search finds prefixes, quotes, punctuation and other languages", misses.length === 0, misses);
  check("search copes with input that is not words", (await search("\" OR * ( -")) === 0 && (await search("zebra-that-is-nowhere")) === 0);

  const seeded = threads[0].id;
  const full = await api("GET", `/api/threads/${seeded}/state`);
  const brief = await api("GET", `/api/threads/${seeded}/state?tools=brief`);
  const last = brief.timeline.at(-1);
  const [step] = JSON.parse(last.metadata_json).tools;
  check("tool output is left out when asked", step.has_output === true && step.output === undefined && JSON.parse(full.timeline.at(-1).metadata_json).tools[0].output === "export const a = 1;");
  check("and comes when a step is opened", (await api("GET", `/api/messages/${last.id}/tools`)).tools[0].output === "export const a = 1;");
  const nodes = JSON.stringify((await api("GET", "/api/workspace/tree")).nodes);
  check("the project list has no empty fields", nodes.length > 2 && !nodes.includes(":null"), nodes.match(/"\w+":null/g)?.slice(0, 5));

  await api("DELETE", `/api/threads/${threads[1].id}`);
  check("a deleted thread leaves no messages", rows("SELECT 1 FROM timeline_items WHERE thread_id = ?", threads[1].id).length === 0);
  check("deleting it again says it is gone", await api("DELETE", `/api/threads/${threads[1].id}`).then(() => false, (e) => e.message.includes("404")));
  await api("POST", `/api/threads/${threads[2].id}/send`, { content: "[[slow]] Take your time" });
  check("a working thread cannot be deleted", await api("DELETE", `/api/threads/${threads[2].id}`).then(() => false, (e) => e.message.includes("Stop it first")));
  await api("DELETE", `/api/projects/${projects[5].project.id}`);
  check("a deleted project leaves no threads, and its folder stays", rows("SELECT 1 FROM threads WHERE project_id = ?", projects[5].project.id).length === 0 && statSync(projects[5].dir).isDirectory());

  // Deleting in the app: it says what goes, and then no file in the folder has it any more.
  const doomed = { project: projects[1].project, thread: projects[1].threads[0] };
  const { path: attached } = await api("POST", "/api/fs/attachments", { filename: "okapi.txt", data_base64: Buffer.from("the okapi file").toString("base64") });
  await api("POST", `/api/threads/${doomed.thread.id}/send`, { content: `Quaggas are striped. Attached file: \`okapi.txt\` (\`${attached}\`)` });
  await until(async () => (await api("GET", `/api/threads/${doomed.thread.id}/state`)).timeline.at(-1)?.role === "assistant");
  const { contents } = await api("GET", `/api/threads/${doomed.thread.id}/contents`);
  const app = await chrome.page(sandbox.base);
  await app.goto(`/?project=${doomed.project.id}&thread=${doomed.thread.id}`);
  const ask = async () => {
    await app.ev(`document.querySelector('[data-thread-id="${doomed.thread.id}"]').dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 90, clientY: 200 }))`);
    await app.click(`[data-delete-thread="${doomed.thread.id}"]`);
    return app.until(`${DIALOG}?.querySelector("[data-deletion-contents]")`);
  };
  check("deleting a thread asks first and says what goes", (await ask()) && (await app.ev(`${DIALOG}.innerText.includes(${JSON.stringify(`This deletes ${contents.messages} messages and 1 attached file. You can't undo it.`)})`)), contents);
  await app.key("Escape");
  check("Escape keeps the thread", await app.until(`!${DIALOG}`) && (await api("GET", `/api/threads/${doomed.thread.id}/state`)).timeline.length > 0);
  await ask();
  await app.click(`[data-delete-thread-confirm="${doomed.thread.id}"]`);
  check("the deleted thread is gone from the list and the page", await app.until(`!${DIALOG} && !document.querySelector('[data-thread-id="${doomed.thread.id}"]') && !document.body.innerText.includes("Quaggas")`));
  const holding = (words) => readdirSync(home, { withFileTypes: true, recursive: true }).filter((entry) => entry.isFile()).map((entry) => join(entry.parentPath, entry.name)).filter((path) => {
    // Temporary files come and go while this reads.
    try { return words.test(readFileSync(path, "latin1")); } catch (e) { if (e.code === "ENOENT") return false; throw e; }
  });
  check("its message and its file are gone at once", !existsSync(attached) && holding(/Quaggas are striped/).length === 0, holding(/Quaggas are striped/));
  // The words in the search index are taken out in the background, a few seconds later.
  check("and soon nothing in the folder has a word of it", await poll(() => holding(/quagga|okapi/i).length === 0, 60_000), holding(/quagga|okapi/i));
  await api("POST", `/api/projects/${doomed.project.id}/archive`, { archived: true });
  await app.goto("/");
  await app.click("[data-sidebar-view-btn]");
  await app.click("[data-open-organizer]");
  await app.until("document.querySelector('[data-organizer-view=hidden]')?.innerText.includes('1')");
  await app.click("[data-organizer-view=hidden]");
  await app.click(`[data-delete-project="${doomed.project.id}"]`);
  check("deleting a hidden project says what goes", await app.until(`document.querySelector("dialog [data-deletion-contents]")?.innerText.includes("This deletes ${projects[1].threads.length - 1} threads")`));
  await app.key("Escape");
  check("Escape closes the question and not the window", await app.until(`!document.querySelector("dialog [data-deletion-contents]") && document.querySelector("dialog[open]")`));
  await app.click(`[data-delete-project="${doomed.project.id}"]`);
  await app.until(`document.querySelector("dialog [data-deletion-contents]")`);
  await app.click(`[data-delete-project-confirm="${doomed.project.id}"]`);
  check("the project is gone and its folder stays", await app.until(`document.querySelector("dialog").innerText.includes("No hidden projects")`, 15_000) && rows("SELECT 1 FROM projects WHERE id = ?", doomed.project.id).length === 0 && statSync(projects[1].dir).isDirectory());
  check("deleting logs no errors", app.errors.length === 0, app.errors.slice(0, 3));
  await app.close();

  // Several windows save at once.
  const hooks = (n) => ({ hooks: Array.from({ length: n }, () => ({ event: "run_finished", command: "true", enabled: false })) });
  const saves = await Promise.allSettled(Array.from({ length: 40 }, (_, i) => api("PUT", "/api/hooks", hooks(1 + (i % 9)))));
  check("saving the same file at the same time works", saves.every((save) => save.status === "fulfilled") && (await api("GET", "/api/hooks")).hooks.length > 0, saves.find((save) => save.reason)?.reason.message);

  // A crash in the middle of a reply.
  const before = rows("SELECT COUNT(*) AS n FROM timeline_items")[0].n;
  await restart("SIGKILL");
  check("a crash loses no message", rows("SELECT COUNT(*) AS n FROM timeline_items")[0].n >= before && rows("PRAGMA integrity_check")[0].integrity_check === "ok");
  check("files are readable by their owner only", ["nb-code.sqlite", "settings.json"].every((name) => (statSync(file(name)).mode & 0o077) === 0));

  // Damaged settings: half a file, as a full disk leaves it.
  const saved = readFileSync(file("settings.json"), "utf8");
  await api("POST", "/api/settings/onboarding", { completed: true });
  writeFileSync(file("settings.json"), saved.slice(0, saved.length / 2));
  await restart("SIGTERM");
  const settings = await api("GET", "/api/settings");
  check("damaged settings come back from the copy", JSON.stringify(settings).includes("Mock model"));

  // A damaged database, with the backup made while the app was running.
  const { backup } = await api("POST", "/api/storage/backup");
  check("a backup is a complete database", new DatabaseSync(backup.path, { readOnly: true }).prepare("SELECT COUNT(*) AS n FROM threads WHERE id = ?").get(thread.id).n === 1);
  writeFileSync(file("nb-code.sqlite"), "not a database ".repeat(1000));
  for (const rest of ["-wal", "-shm"]) rmSync(file(`nb-code.sqlite${rest}`), { force: true });
  await restart("SIGKILL");
  const state = await api("GET", `/api/threads/${thread.id}/state`);
  check("a damaged database is replaced by the backup", state.timeline.some((item) => item.content === texts[1]));
  check("and kept", readdirSync(home).some((name) => name.startsWith("nb-code.damaged-") && name.endsWith(".sqlite")));

  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  check("the app says so", await page.until("document.body.innerText.includes('Chats restored from a backup')"));
  await page.ev("[...document.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Details').click()");
  check("settings show the damaged file and the backup", await page.until("document.body.innerText.includes('The damaged file is kept') && document.body.innerText.includes('Backup from')"));
  const count = () => page.ev("(document.body.innerText.match(/Backup from/g) ?? []).length");
  const shown = await count();
  await page.ev("[...document.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Back up now').click()");
  check("a backup can be made by hand", await page.until("[...document.querySelectorAll('button')].some((b) => b.textContent.trim() === 'Back up now' && !b.disabled)") && (await count()) >= shown);
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  await page.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(texts[1])})`);
  check("the notice comes once", !(await page.ev("document.body.innerText.includes('Chats restored from a backup')")));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));

  // Going back to a backup after deleting the wrong project, with an agent at work and a second window open.
  const nameOf = (backup) => backup.path.split("/").at(-1);
  const storage = () => api("GET", "/api/storage");
  const restore = (backup, stop_work) => api("POST", "/api/storage/restore", { backup: nameOf(backup), stop_work });
  const now = () => JSON.stringify(rows("SELECT id, (SELECT COUNT(*) FROM timeline_items WHERE thread_id = threads.id) AS messages FROM threads ORDER BY id"));
  const old = { backup: (await api("POST", "/api/storage/backup")).backup, chats: now() };
  await api("DELETE", `/api/projects/${project.id}`);
  const other = projects[3], working = other.threads[0].id;
  await api("POST", `/api/threads/${other.threads[1].id}/send`, { content: "Narwhals came later" });
  await until(async () => (await api("GET", `/api/threads/${other.threads[1].id}/state`)).timeline.at(-1)?.role === "assistant");
  await api("POST", `/api/threads/${working}/send`, { content: "[[slow]] [[long]] Take your time" });
  await until(async () => (await api("GET", `/api/threads/${working}/state`)).active_run?.text.includes("Part 0"));
  const deleted = now();
  check("a restore is refused while an agent works", (await restore(old.backup).then(() => "", (e) => e.message)).includes("409") && now() === deleted && !(await storage()).backups.some((b) => b.before_restore));
  check("a file that is no backup is refused, and the agent goes on", (await restore({ path: "nb-code.sqlite" }, true).then(() => "", (e) => e.message)).includes("not there any more") && (await storage()).working === 1);

  const second = await chrome.page(sandbox.base);
  await second.goto(`/?project=${other.project.id}&thread=${other.threads[1].id}`);
  await second.until("document.body.innerText.includes('Narwhals')");
  await page.send("Page.bringToFront");
  await page.goto("/");
  await page.key(",", "m");
  const privacy = `[...document.querySelectorAll("[role=dialog] button")].find((b) => b.textContent.trim() === "Privacy")`;
  await page.until(privacy);
  await page.ev(`${privacy}.click()`);
  await page.until(`document.querySelector('[data-restore-backup="${nameOf(old.backup)}"]')`);
  await page.click(`[data-restore-backup="${nameOf(old.backup)}"]`);
  const question = `document.querySelector("[data-restore-confirm]")?.closest("[role=dialog]")?.innerText`;
  check("restoring asks first and says what happens", await page.until(`${question}?.includes("It had ${old.backup.chats} chats then and has ${(await storage()).chats} now") && ${question}.includes("1 agent is working. Restoring stops it.")`), await page.ev(question));
  await page.key("Escape");
  check("Escape changes nothing", await page.until(`!${question} && document.querySelector("[role=dialog]")`) && now() === deleted);
  await page.click(`[data-restore-backup="${nameOf(old.backup)}"]`);
  await page.until(question);
  await page.click("[data-restore-confirm]");
  check("every window shows the restored chats", (await page.until("document.body.innerText.includes('Backup restored')")) && (await second.until("document.body.innerText.includes('Backup restored') && !document.body.innerText.includes('Narwhals')")));
  check("the deleted project is back with its messages", now() === old.chats && (await api("GET", `/api/threads/${thread.id}/state`)).timeline.some((item) => item.content === texts[1]) && (await search("数据库")) > 0);
  check("the agent was stopped", (await storage()).working === 0);
  check("restoring logs no errors", page.errors.length + second.errors.length === 0, [...page.errors, ...second.errors].slice(0, 3));

  const kept = (await storage()).backups.find((b) => b.before_restore);
  await restore(kept);
  const [stopped] = rows("SELECT content FROM timeline_items WHERE thread_id = ? ORDER BY created_at DESC LIMIT 1", working);
  check("nothing since the backup is lost, not even the stopped reply", (await search("Narwhals")) > 0 && rows("SELECT 1 FROM projects WHERE id = ?", project.id).length === 0 && /Part 0[^]*Stopped/.test(stopped.content), stopped.content.slice(-80));

  // Killed at any moment, the chats are those of before or those of the backup, and the others are still in a file.
  let at = { backup: kept, chats: now() }, to = old;
  const started = Date.now();
  await restore(to.backup);
  [at, to] = [to, at];
  const takes = Date.now() - started, broken = [], ends = new Set();
  for (const part of [0.1, 0.3, 0.5, 0.6, 0.7, 0.8, 0.9, 1]) {
    const known = (await storage()).backups.length;
    const cut = restore(to.backup).catch(() => {});
    await new Promise((resolve) => setTimeout(resolve, takes * part));
    await restart("SIGKILL");
    await cut;
    const found = now(), { backups } = await storage();
    if (found === to.chats && backups.length > known) [at, to] = [to, at];
    else if (found !== at.chats) broken.push(part);
    if (rows("PRAGMA integrity_check")[0].integrity_check !== "ok" || existsSync(file("nb-code.part"))) broken.push(part);
    ends.add(at);
  }
  check("a kill during a restore leaves one of the two states", broken.length === 0, { broken, takes, ends: ends.size });
}

async function until(done, ms = 15_000) {
  if (!(await poll(done, ms))) throw new Error("waited too long");
}
