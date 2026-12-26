// Changes and files: staging, discarding with a way back, committing, finding files, links out of the desktop window.
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { button, poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 2, messages: 4 };

export default async function (kit) {
  await changes(kit);
  await files(kit);
}

async function changes({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const git = (...args) => execFileSync("git", ["-C", dir, ...args], { encoding: "utf8" });
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.com");
  const slug = "app/[...slug]/page é.tsx";
  mkdirSync(join(dir, "app/[...slug]"), { recursive: true });
  writeFileSync(join(dir, slug), "export default 1;\n");
  const page = await chrome.page(sandbox.base, "desktop");
  const row = (path) => `document.querySelector('[data-diff-file=${JSON.stringify(path)}]')`;
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=diff`);
  check("a file in a new folder is listed by its real name", await page.until(row(slug), 10_000));

  await page.ev(`${row(slug)}.querySelector('[data-diff-stage-file]').click()`);
  check("it can be staged", await poll(() => git("diff", "--cached", "--name-only", "-z") === `${slug}\0`));
  // The page hears of it later than Git, and what is below moves down then.
  await page.until(`${row(slug)}.innerText.includes("Unstage part")`);

  // Git takes a file away for a moment when it puts back another version.
  const read = () => (existsSync(join(dir, "src/app.ts")) ? readFileSync(join(dir, "src/app.ts"), "utf8") : "");
  const before = read();
  await page.click('[data-diff-file-menu="src/app.ts"]');
  await page.until("document.querySelector('[data-diff-discard-file]:enabled')");
  await page.click("[data-diff-discard-file]");
  await page.until("document.querySelector('[data-diff-discard-confirm]')");
  check("discarding a file asks first", read() === before);
  await page.click("[data-diff-discard-confirm]");
  check("then the file is as it was in the last commit", await poll(() => git("diff", "HEAD", "--name-only", "--", "src/app.ts") === ""));
  await page.until(button("Undo"));
  // The answer takes its time, as in a big repository, and Enter comes before it.
  await page.ev("window.__fetch = fetch; window.fetch = async (...asks) => { const answer = await __fetch(...asks); await new Promise((then) => setTimeout(then, 1500)); return answer; }");
  await page.ev(`${button("Undo")}.click()`);
  check("and Undo brings the change back", await poll(() => read() === before));

  await page.click('[aria-label="Commit message"]');
  await page.type("Add a page");
  await page.key("Enter");
  check("Enter during another action is not lost", await page.until("document.querySelector('[data-git-commit-btn]')?.innerText.includes('Committing')"));
  await page.ev("window.fetch = window.__fetch");
  check("only the staged file is committed", await poll(() => git("log", "-1", "--format=%s", "--name-only", "-z").includes(`Add a page\0\n${slug}`)));
  check("the others are still listed", (await page.until(`!${row(slug)}`)) && (await page.ev(`!!${row("src/app.ts")}`)));

  writeFileSync(join(dir, slug), "export default 2;\n");
  chmodSync(join(dir, slug), 0);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=diff`);
  check("a file nobody may read says so", await page.until(`${row(slug)}?.innerText.includes("Could not read the changes")`, 10_000));
  check("and the others still show theirs", await page.until(`${row("src/app.ts")}?.innerText.includes("Stage part")`));
  chmodSync(join(dir, slug), 0o644);
  check("no page errors in changes", page.errors.length === 0, page.errors.join("; "));
}

async function files({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[1];
  const page = await chrome.page(sandbox.base, "phone");
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=files`);
  await page.until("document.querySelector('[data-file-row]')", 10_000);
  await page.settled();
  check("fingers can hit every button of the panel", await page.ev(`[...document.querySelectorAll(".nb-tool-btn")].filter((b) => b.offsetParent).every((b) => b.offsetWidth >= 44 && b.offsetHeight >= 44)`));
  await page.click('[aria-label="Find a file"]');
  await page.type("app.ts");
  check("a file can be found", await page.until("document.querySelector('[data-file-row]')?.textContent.includes('app.ts')"));
  await page.click('[aria-label="Add app.ts to your message"]');
  check("and added to the message", await page.until("[...document.querySelectorAll('textarea')].some((t) => t.value.includes('src/app.ts'))"));

  // The desktop window can't open web pages itself: links go through the daemon there.
  const desktop = await chrome.page(sandbox.base, "desktop");
  await desktop.send("Page.addScriptToEvaluateOnNewDocument", {
    source: `window.__TAURI_INTERNALS__ = { invoke: () => Promise.resolve(null), transformCallback: () => 0, metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } } };
      window.__opened = []; const real = window.fetch;
      window.fetch = (url, init) => String(url).endsWith("/api/fs/open") ? (window.__opened.push(JSON.parse(init.body).path), Promise.resolve(new Response('{"ok":true}'))) : real(url, init);`,
  });
  await desktop.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await desktop.ev(`(() => { const a = document.createElement("a"); a.href = "https://example.com/docs"; a.target = "_blank"; a.textContent = "x"; document.body.append(a); a.click(); window.open("https://example.com/pr"); })()`);
  check("web links open outside the desktop window", await desktop.until(`window.__opened.join() === "https://example.com/docs,https://example.com/pr"`));
}
