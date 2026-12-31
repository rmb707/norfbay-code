// While a large file covers the app, nothing that was typed gets lost and no key press does something unseen.
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 3, messages: 2 };

const WINDOW = "document.querySelector('[role=dialog][aria-label=File]')";
const TEXT = "document.querySelector('.cm-content')?.textContent";
/** Whether a person sees this in the middle of the window, and nothing lies over it. */
const onTop = (selector) => `(() => { const el = document.querySelector('${selector}'); if (!el) return false; const box = el.getBoundingClientRect(); return el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)); })()`;

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const [ONE, TWO, GONE] = ["one.ts", "two.ts", "gone.ts"].map((name) => join(dir, "src", name));
  writeFileSync(ONE, Array.from({ length: 60 }, (_, i) => `export const line${i + 1} = ${i + 1};`).join("\n") + "\n");
  writeFileSync(TWO, "export const two = 2;\n");
  writeFileSync(GONE, "export const gone = true;\n");
  writeFileSync(join(dir, "notes.md"), `# Notes\n\nThe word needle is here. See [the second file](${TWO}).\n`);
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  db.exec("PRAGMA busy_timeout=5000");
  db.prepare("UPDATE timeline_items SET content=? WHERE thread_id=? AND role='assistant'").run(
    "See [one](src/one.ts), [two](src/two.ts), [gone](src/gone.ts) and [the notes](notes.md).", threads[0].id);
  db.close();

  const page = await chrome.page(sandbox.base, "desktop");
  const MOD = process.platform === "darwin" ? "m" : "c";
  const link = (name) => `[data-file-link$="${name}"]`;
  const open = async (name) => {
    await page.click(link(name));
    if (!(await page.until(`${WINDOW}?.querySelector('[data-file-view$="${name}"]:not([data-nb-loading])') && (${WINDOW}.querySelector('.cm-content') || '${name}'.endsWith('.md'))`))) throw new Error(`${name} did not open`);
    await page.settled();
  };
  const gone = () => page.until(`!${WINDOW}`);
  const says = (words) => page.until(`document.body.innerText.includes(${JSON.stringify(words)})`);
  const write = async (words) => { for (const letter of words) await page.key(letter); };
  const saved = (file, words) => poll(() => readFileSync(file, "utf8").includes(words));
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await page.until(`document.querySelector('${link("one.ts")}')`);

  // What opens over it
  await open("one.ts");
  await page.ev(`${WINDOW}.focus()`);
  for (let i = 0; i < 20 && !(await page.ev("Boolean(document.activeElement.closest('.cm-content'))")); i++) await page.key("Tab");
  check("Tab goes into the text of a file", await page.ev("Boolean(document.activeElement.closest('.cm-content'))"));
  await page.click(".cm-line");
  await page.key("Tab");
  check("Tab indents in the editor", await page.until(`document.querySelector('.cm-line').textContent.startsWith('  export') && document.activeElement.closest('.cm-editor')`), await page.ev("document.querySelector('.cm-line').textContent"));
  await write("ab");
  // Answered only once someone enters the key.
  void sandbox.api("POST", "/api/secrets/prompts", { label: "Test key", service: "nb-code-check", fields: [{ key: "value", label: "Test key", service: "nb-code-check" }], reason: "For a test.", timeout_secs: 60 }).catch(() => {});
  // The app asks for news every few seconds, so it knows of the question while someone goes on writing.
  const SHEET = "document.querySelector('[data-keychain-prompt-sheet]')";
  let [written, seen] = ["ab", false];
  for (const end = Date.now() + 7000; Date.now() < end && !seen; seen = await page.ev(`Boolean(${SHEET})`)) {
    await page.key("c");
    written += "c";
  }
  await page.key("Enter");
  await write("next line");
  seen ||= await page.ev(`Boolean(${SHEET})`);
  check("a question for a key waits until someone stops writing", !seen && (await page.until(`document.querySelector('.cm-line').textContent.includes('${written}')`)));
  check("then it lies over the large file", await page.until(onTop("[data-keychain-prompt-sheet]")));
  check("ready for the key, and empty", await page.until(`${SHEET}.querySelector('input') === document.activeElement && document.activeElement.value === ''`));
  await page.key("Escape");
  check("Escape closes only the question", (await page.until("!document.querySelector('[data-keychain-prompt-sheet]')")) && (await page.ev(`Boolean(${WINDOW})`)));
  // In the text, ⌘K asks for an edit of the lines there. Everywhere else it is the palette.
  await page.until("document.activeElement?.closest('.cm-content')");
  await page.key("k", MOD);
  check("⌘K in the text asks for an edit there", (await page.until("document.querySelector('[data-inline-edit-widget]')")) && (await page.ev("document.querySelectorAll('[role=dialog][aria-modal=true]').length === 1")));
  await page.key("Escape");
  await page.until("!document.querySelector('[data-inline-edit-widget]')");
  await page.ev(`${WINDOW}.focus()`);
  await page.key("k", MOD);
  check("the command palette lies over it too", await page.until(onTop("[role=dialog][aria-modal=true]:not([aria-label=File])")));
  await page.key("Escape");
  await page.until("document.querySelectorAll('[role=dialog][aria-modal=true]').length === 1");

  // Keys of the app
  await page.ev(`${WINDOW}.focus()`);
  await page.key("f", MOD);
  check("⌘F searches the file", await page.until(`${WINDOW}.querySelector('.cm-panel input')?.matches(':focus') ?? false`), await page.ev("document.activeElement?.outerHTML.slice(0, 160)"));
  await page.key("Escape");
  await page.ev(`${WINDOW}.focus()`);
  const view = "JSON.stringify([location.search, document.querySelectorAll('.xterm, [data-git-commit-btn]').length])";
  const before = await page.ev(view);
  for (const [key, mods] of [["j", MOD], ["d", MOD], ["b", MOD], ["S", `${MOD}s`], ["[", MOD]]) await page.key(key, mods);
  const kept = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { readOnly: true });
  const { status } = kept.prepare("SELECT status FROM threads WHERE id=?").get(threads[0].id);
  kept.close();
  check("other shortcuts do nothing behind it", (await page.ev(view)) === before && status !== "completed", [before, await page.ev(view), status]);

  // A comment that isn't finished
  await page.click(".cm-line:nth-child(5)");
  await page.key("m", `${MOD}a`);
  await page.until("document.querySelector('[data-diff-comment-input]')");
  await page.type("Rename this");
  await page.click("[role=dialog] [data-file-close]");
  await gone();
  await open("one.ts");
  check("a comment that was begun is still there", await page.until("document.querySelector('[data-diff-comment-input]')?.value === 'Rename this'"));
  await page.click("[data-file-side-panel]");
  await gone();
  check("it goes along to the side panel", await page.until("document.querySelector('[data-file-view$=\"one.ts\"] [data-diff-comment-input]')?.value === 'Rename this'"));
  await page.key("Escape");
  await page.until("!document.querySelector('[data-diff-comment-input]')");

  await page.click(".cm-line:nth-child(9)");
  await page.key("m", `${MOD}a`);
  await page.until("document.querySelector('[data-diff-comment-input]')");
  await page.type("Rename that");
  await page.click("[data-diff-comment-submit]");
  await page.click("[aria-label='Edit comment']");
  await page.until("document.querySelector('[data-diff-comment-input]')");
  await page.type(" too");
  await open("two.ts");
  await page.click("[role=dialog] [data-file-close]");
  await gone();
  await open("one.ts");
  check("so are changes to a comment", await page.until("document.querySelector('[data-diff-comment-input]')?.value === 'Rename that too'"), await page.ev("document.querySelector('[data-diff-comment-input]')?.value"));
  await page.click("[data-diff-comment-input]");
  await page.key("Escape");
  await page.click("[aria-label='Delete comment']");
  await page.click("[role=dialog] [data-file-close]");
  await gone();

  // Closed before it was saved
  await open("two.ts");
  await page.click(".cm-line");
  writeFileSync(TWO, "export const two = 'by the agent';\n");
  await page.type("mine ");
  await page.key("Escape");
  check("a file that changed on both sides says so after closing", (await gone()) && (await says("two.ts isn’t saved yet")) && (await page.until("document.querySelector('[data-file-view$=\"two.ts\"] [data-file-conflict]')")));
  await page.click("[data-file-keep=mine]");
  check("and has what was typed", await page.until(`${TEXT}.includes('mine ')`));
  await page.until("!document.querySelector('[data-file-state=saving], [data-file-state=unsaved], [data-file-conflict]')");

  await open("one.ts");
  await page.ev(`window.__fetch = window.fetch, window.fetch = (url, init) => init?.method === "PUT" ? Promise.reject(new TypeError("Failed to fetch")) : window.__fetch(url, init)`);
  await page.click(".cm-line");
  await page.type("offline ");
  await page.key("Escape");
  check("without a connection it says so too", (await gone()) && (await says("one.ts isn’t saved yet")));
  await page.ev("window.fetch = window.__fetch, window.dispatchEvent(new Event('online'))");
  check("and is saved once the connection is back", await saved(ONE, "offline "));

  await open("gone.ts");
  rmSync(GONE);
  await page.until("document.querySelector('[data-file-conflict]')", 8000);
  await page.click("[role=dialog] [data-file-close]");
  await gone();
  await page.settled();
  check("a deleted file nobody typed in just closes", await page.ev("!document.body.innerText.includes('gone.ts isn’t saved') && !document.querySelector('[data-file-view$=\"gone.ts\"]')"));

  writeFileSync(GONE, "export const back = true;\n");
  await open("gone.ts");
  await page.click(".cm-line");
  await page.type("mine ");
  await saved(GONE, "mine ");
  await page.until("document.querySelector('[data-file-state=saved]')");
  rmSync(GONE);
  await page.until("document.querySelector('[data-file-conflict]')", 8000);
  await page.key("Escape");
  check("one that someone typed in waits, with the last copy of the text", (await gone()) && (await says("gone.ts isn’t saved yet")) && (await page.until(`${TEXT}?.includes('mine ')`)));
  await page.click("[data-file-keep=none]");
  check("until they leave it deleted", await page.until("!document.querySelector('[data-file-view$=\"gone.ts\"]')"));

  // A preview has no search of its own.
  await open("notes.md");
  await page.key("f", MOD);
  check("⌘F in a page shows its text with a search", await page.until(`${WINDOW}?.querySelector('.cm-panel input')?.matches(':focus') && ${WINDOW}.querySelector('.cm-content').textContent.includes('needle')`));
  await page.key("k", MOD);
  await page.until("document.querySelector('[data-palette-row]')");
  await page.type("find in this thread");
  await page.until("document.querySelector('[data-palette-row]')?.textContent.toLowerCase().includes('find in this thread')");
  await page.key("Enter");
  check("the palette searches the thread, in place of the large file", (await gone()) && (await page.until("document.querySelector('[data-thread-find] input, input[aria-label*=\"thread\" i]')?.matches(':focus')")), await page.ev("document.activeElement?.outerHTML.slice(0, 200)"));
  await page.key("Escape");
  await open("notes.md");
  await page.key("k", MOD);
  await page.until("document.querySelector('[data-palette-row]')");
  await page.type(threads[1].title);
  await page.until(`document.querySelector('[data-palette-row]')?.textContent.includes(${JSON.stringify(threads[1].title)})`);
  await page.key("Enter");
  check("a thread chosen meanwhile is the one to see", (await gone()) && (await page.until(`location.search.includes('${threads[1].id}')`)));
  check("no page errors", page.errors.length === 0, page.errors.slice(0, 3));

  // From a split pane
  await page.goto(`/?project=${project.id}&thread=${threads[1].id}&split=${threads[0].id}`);
  const pane = "document.querySelector('iframe[src*=\"pane\"]')?.contentDocument";
  await page.until(`${pane}?.querySelector('${link("notes.md")}')`, 10_000);
  await page.ev(`${pane}.querySelector('${link("notes.md")}').click()`);
  await page.until(`${WINDOW}?.querySelector('[data-file-view$="notes.md"]')`);
  // The text was chosen before, the page has the link.
  if (await page.ev(`Boolean(${WINDOW}.querySelector('[data-file-preview=off]'))`)) await page.click("[role=dialog] [data-file-preview]");
  await page.until(`${WINDOW}?.querySelector('${link("two.ts")}')`);
  await page.click(`[role=dialog] ${link("two.ts")}`);
  await page.until(`${WINDOW}?.querySelector('[data-file-view$="two.ts"] .cm-content')`);
  await page.click("[role=dialog] [data-file-menu]");
  const add = "[...document.querySelectorAll('[role=menuitem]')].find((item) => item.textContent.includes('Add to message'))";
  await page.until(add);
  await page.ev(`${add}.click()`);
  check("a file linked in it still belongs to the thread of the pane", (await page.until(`${pane}.querySelector('[data-composer-shell] textarea').value.includes('src/two.ts')`)) && (await page.ev("!document.querySelector('[data-composer-shell] textarea').value.includes('two.ts')")));
}
