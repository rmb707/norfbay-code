// Comparing models on a stranger's pull request: the check is the person's, but it runs the stranger's files, so it waits
// for a yes for each copy, and merging one takes a yes of its own. In the person's own project nothing asks.
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";
import { putGitHub } from "../stand-in-gh.mjs";

export const options = { projects: 1, threads: 2, messages: 0, apart: true };

export default async function ({ sandbox, chrome, check }) {
  const { api, base } = sandbox;
  const [{ project, threads, dir }] = sandbox.projects;
  await api("PATCH", `/api/projects/${project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy: "propose" });
  const github = await putGitHub(sandbox, { dir });
  github.push("stranger-pr", "check.sh", "echo theirs > ran.txt\n");
  github.pull(54, "stranger-pr", { title: "Tidy up", author: "rita", fork: "rita/site" });

  const compare = async (thread, verify_cmd) => {
    const target = { provider_id: "mock", model: "mock-1" };
    const { arena_id } = await api("POST", `/api/threads/${thread.id}/compare`, { content: "[[say Done.]] Tidy up", verify_cmd, targets: [target, target] });
    const now = () => api("GET", `/api/arenas/${arena_id}`);
    await poll(async () => (await now()).status === "ready", 30_000);
    return { id: arena_id, now, copies: (await now()).candidates };
  };
  const ran = ({ worktree_path }) => existsSync(join(worktree_path, "ran.txt"));

  const own = await compare(threads[0], "echo mine > ran.txt");
  check("in the person's own project the check runs by itself", own.copies.every(ran) && own.copies.every((it) => it.check.status === "passed" && !it.check.asks), own.copies.map((it) => it.check));

  const { thread } = await api("POST", `/api/projects/${project.id}/pull-requests/work-on`, { url: "https://github.com/acme/site/pull/54" });
  const theirs = await compare(thread, "sh check.sh");
  check("in copies of a stranger's pull request it doesn't", !theirs.copies.some(ran) && theirs.copies.every((it) => it.check.status === "none"), theirs.copies.map((it) => it.check));

  const branch = execFileSync("git", ["-C", dir, "branch", "--show-current"], { encoding: "utf8" }).trim();
  const merged = () => existsSync(join(dir, "check.sh"));
  const open = async (page, copy) => {
    await page.goto(`/?project=${project.id}&thread=${copy.thread_id}`);
    await page.until("document.querySelector('[data-open-arena=\"true\"]')", 10_000);
    await page.click("[data-open-arena='true']");
    await page.until("document.querySelector('[data-arena-merge-toggle]')", 10_000);
  };
  const box = (page) => page.ev(`(() => { const it = document.querySelector('[data-arena-merge-toggle]'); return { on: it.checked, text: it.closest("label").innerText.trim() }; })()`);
  // As an older page sends it, with the box ticked.
  const pick = (copy) => api("POST", `/api/arenas/${theirs.id}/pick`, { winner_thread_id: copy.thread_id, merge_into_source: true, cleanup_losers: true }).then(() => "merged", (e) => String(e.message ?? e));

  const page = await chrome.page(base, "desktop", { theme: process.env.E2E_THEME });
  const [first, second] = theirs.copies;
  const asks = (copy) => `document.querySelector('[data-arena-check-asks="${copy.thread_id}"]')`;
  await open(page, own.copies[0]);
  const mine = await box(page);
  check("the person's own winner is merged unless they say otherwise", mine.on && mine.text === "Merge it into the project", mine);
  await open(page, first);
  const inChat = await box(page);
  check("a stranger's isn't, and the box says that it goes into the pull request's chat", !inChat.on && inChat.text === "Merge it into stranger-pr, the branch of pull request #54 by rita", inChat);
  const said = await page.until(`${asks(first)} && ${asks(second)}`, 10_000) && await page.ev(`${asks(first)}.innerText`);
  check("the comparison says why, and shows what it would run", said && ["The check hasn't run", "didn't all come from you", "sh check.sh", "echo theirs > ran.txt"].every((text) => said.includes(text)), said);
  if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/compare-outside.jpg`);

  await page.click("[data-arena-run-check='true']");
  await page.until("!document.querySelector('[data-arena-run-check=\"true\"]').disabled");
  check("Run checks is no yes to that", !theirs.copies.some(ran) && await page.ev(`!!${asks(first)} && !!${asks(second)}`));

  await page.click(`[data-arena-check-asks="${first.thread_id}"] button`);
  check("a yes runs it in that copy", await page.until(`!${asks(first)}`) && ran(first) && (await theirs.now()).candidates.find((it) => it.thread_id === first.thread_id).check.status === "passed");
  check("and in no other", !ran(second) && await page.ev(`!!${asks(second)}`));

  // Without the chat's own copy, a winner goes into the project's own branch.
  await page.click("[data-arena-merge-toggle]");
  await api("POST", `/api/threads/${thread.id}/worktree/discard`, {});
  await page.click(`[data-arena-pick="${first.thread_id}"]`);
  await page.until(`document.querySelector('[data-arena-merge-toggle]').closest("label").innerText.includes("commits of")`, 10_000);
  const moved = await box(page);
  check("a yes to the chat's copy is none to the project's branch", !moved.on && !merged() && existsSync(second.worktree_path), moved);
  const phone = await chrome.page(base, "phone");
  await open(phone, second);
  await phone.until(asks(second));
  const inProject = await box(phone);
  check("the box says whose commits would come into the project's branch, and isn't ticked", !inProject.on && inProject.text === `Merge it into ${branch}, with the commits of pull request #54 by rita`, inProject);
  check("on a phone that fits", await phone.ev(`(() => { const it = document.querySelector('[data-arena-merge-toggle]').closest("label").getBoundingClientRect(); return it.left >= 0 && it.right <= innerWidth; })()`));
  check("on a phone the question fits", await phone.ev(`(() => { const box = ${asks(second)}, edge = box.getBoundingClientRect(); return edge.right <= innerWidth && [...box.querySelectorAll("*")].every((it) => it.getBoundingClientRect().right <= edge.right + 1); })()`));
  if (process.env.E2E_SHOTS) { await phone.ev(`${asks(second)}.scrollIntoView({ block: "center" })`); await phone.shot(`${process.env.E2E_SHOTS}/compare-outside-phone.jpg`); }

  const refused = await pick(first);
  check("NB Code merges nothing of a stranger's without a yes to that", /didn't all come from you/.test(refused) && !merged() && theirs.copies.every((it) => existsSync(it.worktree_path)), refused);

  const last = await chrome.page(base, "desktop", { theme: process.env.E2E_THEME });
  await open(last, first);
  if (process.env.E2E_SHOTS) { await last.ev("document.querySelector('[data-arena-merge-toggle]').scrollIntoView({ block: 'center' })"); await last.shot(`${process.env.E2E_SHOTS}/compare-outside-merge.jpg`); }
  await last.click("[data-arena-merge-toggle]");
  check("the box can be ticked", (await box(last)).on);
  await last.click(`[data-arena-pick="${first.thread_id}"]`);
  check("then the winner is merged", await last.until("document.querySelector('[data-arena-picked=\"true\"]')", 15_000) && merged());
  const errors = [page, phone, last].flatMap((it) => it.errors);
  check("nothing is logged as an error", !errors.length, errors.slice(0, 3));
}
