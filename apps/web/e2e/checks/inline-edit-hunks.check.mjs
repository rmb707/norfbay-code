// Changing lines of a file with a model (⌘K), and going through the changes part by part.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { button, connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };

const FILE = "src/greeter.ts";
const BASE_LINES = Array.from({ length: 48 }, (_, i) => `export const item${i + 1} = ${i + 1};`);
const MOD = process.platform === "darwin" ? "m" : "c";

export default async function (kit) {
  const { sandbox, chrome, check } = kit;
  const { project, threads, dir } = sandbox.projects[0];
  const git = (...args) => execFileSync("git", ["-C", dir, ...args], { encoding: "utf8" });
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.com");
  mkdirSync(join(dir, "src"), { recursive: true });
  writeFileSync(join(dir, FILE), BASE_LINES.join("\n") + "\n");
  writeFileSync(join(dir, "docs-crlf.txt"), "alpha\r\nbeta\r\ngamma\r\n");
  git("add", ".");
  git("commit", "-qm", "Add greeter");

  const page = await chrome.page(sandbox.base, "desktop");
  const url = `/?project=${project.id}&thread=${threads[1].id}`;
  // Git takes a file away for a moment when it changes it.
  const read = (rel) => (existsSync(join(dir, rel)) ? readFileSync(join(dir, rel), "utf8") : "");

  await testInlineEdit({ sandbox, page, check, project, thread: threads[1], dir, read, url });
  await testHunkReview({ sandbox, page, check, project, thread: threads[1], dir, read, url });
  await testMovedLines({ page, check, dir, read, url });
  await testUndoneParts({ sandbox, page, check, dir, read, url, git });
  await testWithFindings({ sandbox, page, check, dir, read, url, git });
  await testPhoneLayout({ sandbox, chrome, check, url });
  await testAgents({ sandbox, check, read, url, git });

  check("no page errors in inline-edit-hunks", page.errors.length === 0, page.errors.join("; "));
}

const text = (selector) => `(document.querySelector(${JSON.stringify(selector)})?.textContent ?? "")`;
const EDITOR = "document.activeElement?.classList.contains('cm-content')";
/** That many parts are on the list of undone ones, and the panel is ready for the next step. */
const listed = (page, n) => page.until(
  `(document.querySelector("[data-undone-parts]")?.dataset.undoneParts ?? "0") === "${n}" && !document.querySelector("[data-undone-parts] :disabled, [data-diff-stage-hunk]:disabled")`,
  15_000,
);
const COMPOSER = "document.querySelector('.nb-composer-input')?.value";
const SAVED = "document.querySelector('[data-file-state]')?.dataset.fileState === 'saved'";

async function quickOpen(page, name) {
  await page.key("p", MOD);
  await page.until("document.querySelector('[data-quick-open] input') === document.activeElement");
  await page.type(name);
  await page.until(`${text("[data-quick-open] [role=option][aria-selected=true]")}.includes(${JSON.stringify(name)})`);
  await page.key("Enter");
  const isOpen = `document.querySelector('[data-file-view$="${name}"]') && !document.querySelector("[data-file-view][data-nb-loading]")`;
  await page.until(`document.querySelector("[data-file-side-panel]") && ${isOpen}`);
  await page.click("[data-file-side-panel]");
  await page.until(`!document.querySelector("[data-file-side-panel]") && ${isOpen}`);
}

async function testInlineEdit({ sandbox, page, check, project, thread, dir, read, url }) {
  await page.goto(url);
  await quickOpen(page, "greeter.ts");
  await page.until(EDITOR);

  // Select lines 1-2 and press Cmd+K / Ctrl+K inside the editor.
  await page.click(".cm-line");
  await page.key("Home");
  await page.key("ArrowDown", "s");
  await page.key("End", "s");
  await page.until("document.querySelector('[data-inline-edit-trigger]')");
  check("selection shows Edit with AI trigger button", await page.ev("Boolean(document.querySelector('[data-inline-edit-trigger]'))"));

  await page.key("k", MOD);
  check(
    "Cmd+K inside editor opens inline edit widget instead of command palette",
    (await page.until("document.querySelector('[data-inline-edit-widget]') && document.activeElement?.matches('[data-inline-edit-prompt]')")) &&
      !(await page.ev("Boolean(document.querySelector('[data-command-palette]'))")),
  );

  // Stream a replacement via the scripted mock model.
  await page.type('[[say export const item1 = "one";\nexport const item2 = "two";]]');
  await page.key("Enter");
  check(
    "inline diff streams removed and added lines in place",
    await page.until(
      `document.querySelector('[data-inline-edit-diff]') && document.querySelector('[data-inline-diff-kind="del"]') && document.querySelector('[data-inline-diff-kind="add"]')?.textContent.includes('"one"') && document.querySelector('[data-inline-edit-accept]')`,
      10_000,
    ),
  );

  // Follow-up refinement loop.
  await page.click("[data-inline-edit-followup-input]");
  await page.type(`[[say export const item1 = "refined"; // ${"a long line ".repeat(20)}\nexport const item2 = "two";]]`);
  await page.key("Enter");
  check(
    "follow-up updates inline diff preview",
    await page.until(`${text("[data-inline-edit-diff]")}.includes('"refined"')`, 10_000),
  );

  await page.until("document.querySelector('[data-inline-edit-accept]')");
  await page.settled();
  const inside = await page.ev(`(() => {
    const editor = document.querySelector("[data-code-editor]").getBoundingClientRect();
    return [...document.querySelectorAll("[data-inline-edit-widget] button")].filter((b) => b.getBoundingClientRect().right > editor.right).map((b) => b.textContent);
  })()`);
  check("every button stays in sight beside a long line", inside.length === 0, inside);

  // Reject with Escape leaves file completely unchanged.
  const beforeReject = read(FILE);
  await page.key("Escape");
  check(
    "Escape rejects inline edit without modifying file",
    (await page.until("!document.querySelector('[data-inline-edit-widget]')")) && read(FILE) === beforeReject,
  );

  // A second Cmd+K further down takes the keyboard again, or the instruction would be typed into the file.
  await page.click(".cm-line");
  await page.key("k", MOD);
  await page.until("document.activeElement?.matches('[data-inline-edit-prompt]')");
  await page.click(".cm-line:nth-last-of-type(3)");
  await page.key("k", MOD);
  check("a second Cmd+K takes the keyboard too", await page.until("document.activeElement?.matches('[data-inline-edit-prompt]')"));
  await page.key("Escape");
  await page.until("!document.querySelector('[data-inline-edit-widget]')");

  // Reopen via Cmd+K, stream, and Accept with Cmd+Enter / Ctrl+Enter.
  await page.click(".cm-line");
  await page.key("Home");
  await page.key("End", "s");
  await page.key("k", MOD);
  await page.until("document.activeElement?.matches('[data-inline-edit-prompt]')");
  await page.type('[[say export const item1 = "accepted";]]');
  await page.key("Enter");
  await page.until(`document.querySelector('[data-inline-edit-accept]') && ${text("[data-inline-edit-diff]")}.includes('"accepted"')`, 10_000);
  await page.key("Enter", MOD);
  check(
    "Cmd+Enter accepts inline edit and saves to disk",
    (await page.until("!document.querySelector('[data-inline-edit-widget]')")) &&
      (await poll(() => read(FILE).startsWith('export const item1 = "accepted";\nexport const item2 = 2;'))),
    read(FILE).slice(0, 80),
  );
  await page.until(SAVED);

  // Single Cmd+Z undoes the accepted AI edit cleanly.
  await page.key("z", MOD);
  check(
    "Undo reverts accepted inline edit in one step",
    await poll(() => read(FILE).startsWith("export const item1 = 1;\nexport const item2 = 2;")),
    read(FILE).slice(0, 80),
  );
  await page.until(SAVED);

  // CRLF line endings stay intact after an inline edit.
  await quickOpen(page, "docs-crlf.txt");
  await page.until(`${EDITOR} && ${text(".cm-content")}.includes("alpha")`);
  await page.key("Home");
  await page.key("End", "s");
  await page.key("k", MOD);
  await page.until("document.activeElement?.matches('[data-inline-edit-prompt]')");
  await page.type("[[say ALPHA]]");
  await page.key("Enter");
  await page.until("document.querySelector('[data-inline-edit-accept]')", 10_000);
  await page.click("[data-inline-edit-accept]");
  check(
    "inline edit preserves CRLF line endings",
    await poll(() => read("docs-crlf.txt") === "ALPHA\r\nbeta\r\ngamma\r\n"),
    JSON.stringify(read("docs-crlf.txt")),
  );
  // Restore CRLF file so it doesn't clutter the hunk review test.
  writeFileSync(join(dir, "docs-crlf.txt"), "alpha\r\nbeta\r\ngamma\r\n");

  // Negative API checks: stale base_sha returns 409 Conflict, path traversal returns 403.
  const staleRes = await fetch(`${sandbox.base}/api/files/inline-edit`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-nb-key": sandbox.key },
    body: JSON.stringify({
      project_id: project.id,
      thread_id: thread.id,
      path: FILE,
      start_line: 1,
      end_line: 1,
      prompt: "[[say nope]]",
      base_sha: "000000000000000000000000",
    }),
  });
  const staleBody = await staleRes.json();
  check("stale base_sha is rejected with HTTP 409", staleRes.status === 409 && staleBody.changed === true, { status: staleRes.status, staleBody });

  const escapeRes = await fetch(`${sandbox.base}/api/files/inline-edit`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-nb-key": sandbox.key },
    body: JSON.stringify({
      project_id: project.id,
      thread_id: thread.id,
      path: "../outside.txt",
      start_line: 1,
      end_line: 1,
      prompt: "[[say nope]]",
      base_sha: "000000000000000000000000",
    }),
  });
  check("path traversal in inline-edit is rejected with HTTP 403", escapeRes.status === 403, escapeRes.status);
}

async function testHunkReview({ sandbox, page, check, project, thread, dir, read, url }) {
  // Make 3 well-separated hunks in src/greeter.ts.
  const mutated = BASE_LINES.map((line, idx) => {
    if (idx === 1) return "export const item2 = 200;";
    if (idx === 20) return "export const item21 = 2100;";
    if (idx === 42) return "export const item43 = 4300;";
    return line;
  });
  writeFileSync(join(dir, FILE), mutated.join("\n") + "\n");

  await page.goto(url + "&panel=diff");
  await page.until("document.querySelector('[data-hunk-review-bar]') && document.querySelectorAll('[data-hunk-keep]').length >= 3", 10_000);
  check(
    "review progress pill shows total hunks",
    await page.ev(`${text("[data-hunk-review-progress]")}.includes("Reviewed 0 /")`),
    await page.ev(text("[data-hunk-review-progress]")),
  );

  // Keyboard review navigation: focus inspector, j -> focus first hunk, y -> keep & advance, k -> back.
  await page.ev("document.querySelector('[data-diff-inspector]').focus()");
  await page.key("j");
  check("j activates first hunk", await page.until("Boolean(document.querySelector('[data-hunk-active=\"true\"]'))"));
  const firstKey = await page.ev("document.querySelector('[data-hunk-active=\"true\"]')?.dataset.hunkKey ?? ''");

  await page.key("y");
  check(
    "y keeps active hunk and updates progress",
    await page.until(`${text("[data-hunk-review-progress]")}.includes("Reviewed 1 /") && document.querySelectorAll('[data-hunk-kept="true"]').length === 1`),
    await page.ev(text("[data-hunk-review-progress]")),
  );
  const secondKey = await page.ev("document.querySelector('[data-hunk-active=\"true\"]')?.dataset.hunkKey ?? ''");
  check("y advances active hunk to next unreviewed hunk", Boolean(secondKey) && secondKey !== firstKey, { firstKey, secondKey });

  await page.key("k");
  check(
    "k navigates back to previous hunk",
    await page.until(`document.querySelector('[data-hunk-active="true"]')?.dataset.hunkKey === ${JSON.stringify(firstKey)}`),
  );

  // Move to hunk 2 (item21) and Keep via button click.
  await page.key("j");
  await page.ev(`document.querySelector('[data-hunk-key=${JSON.stringify(secondKey)}] [data-hunk-keep]').click()`);
  check(
    "Keep button marks hunk reviewed",
    await page.until(`${text("[data-hunk-review-progress]")}.includes("Reviewed 2 /")`),
    await page.ev(text("[data-hunk-review-progress]")),
  );

  // Undo only the 3rd hunk (item43) via keyboard shortcut `n`, verifying hunks 1 and 2 stay untouched.
  await page.until(`(document.querySelector('[data-hunk-active="true"]')?.dataset.hunkKey ?? ${JSON.stringify(secondKey)}) !== ${JSON.stringify(secondKey)}`);
  // Held down, the key would go through everything.
  const beforeHeld = read(FILE);
  await page.ev(`document.querySelector("[data-diff-inspector]").dispatchEvent(new KeyboardEvent("keydown", { key: "n", repeat: true, bubbles: true, cancelable: true }))`);
  check("a key that is held down undoes nothing", !(await page.until("document.querySelector('[data-diff-outcome]')", 600)) && read(FILE) === beforeHeld);
  await page.key("n");
  check(
    "n undoes only the active hunk while preserving earlier hunks",
    await poll(() => {
      const content = read(FILE);
      return content.includes("item2 = 200") && content.includes("item21 = 2100") && content.includes("item43 = 43;");
    }),
    await page.ev(text("[data-diff-outcome]")),
  );
  check("the undone part is on a list", await listed(page, 1));
  await page.click("[data-undone-restore-last]");
  check(
    "Restore brings the undone hunk back",
    (await poll(() => read(FILE).includes("item43 = 4300;"))) && (await listed(page, 0)),
  );

  // What revert-hunk refuses.
  const traversalRes = await fetch(`${sandbox.base}/api/projects/${project.id}/git/revert-hunk`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-nb-key": sandbox.key },
    body: JSON.stringify({
      thread_id: thread.id,
      path: FILE,
      patch: "diff --git a/../escape.txt b/../escape.txt\n--- a/../escape.txt\n+++ b/../escape.txt\n@@ -1 +1 @@\n-old\n+new\n",
    }),
  });
  check("revert-hunk rejects path traversal with 403", traversalRes.status === 403, traversalRes.status);

  const malformedRes = await fetch(`${sandbox.base}/api/projects/${project.id}/git/revert-hunk`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-nb-key": sandbox.key },
    body: JSON.stringify({
      thread_id: thread.id,
      path: FILE,
      patch: "not a valid unified diff at all",
    }),
  });
  check("revert-hunk rejects malformed patch with 400", malformedRes.status === 400, malformedRes.status);

  const staleHunkRes = await fetch(`${sandbox.base}/api/projects/${project.id}/git/revert-hunk`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-nb-key": sandbox.key },
    body: JSON.stringify({
      thread_id: thread.id,
      path: FILE,
      patch: `diff --git a/${FILE} b/${FILE}\n--- a/${FILE}\n+++ b/${FILE}\n@@ -1,2 +1,2 @@\n export const nonexistent = 999;\n-old\n+new\n`,
    }),
  });
  const staleHunkBody = await staleHunkRes.json();
  check(
    "revert-hunk rejects stale hunk with 409",
    staleHunkRes.status === 409 && staleHunkBody.stale === true,
    { status: staleHunkRes.status, staleHunkBody },
  );
}

/** Another program moves the lines right before Accept, and others that read the same are at the old place now. */
async function testMovedLines({ page, check, dir, read, url }) {
  const block = "const width = 1;\nconst height = 2;\n";
  writeFileSync(join(dir, "src/moved.ts"), `// first\n${block}// last\n`);
  await page.goto(url);
  await quickOpen(page, "moved.ts");
  await page.until(EDITOR);
  await page.click(".cm-line:nth-of-type(2)");
  await page.key("Home");
  await page.key("ArrowDown", "s");
  await page.key("End", "s");
  await page.key("k", MOD);
  await page.until("document.activeElement?.matches('[data-inline-edit-prompt]')");
  await page.type("[[say const size = 3;]]");
  await page.key("Enter");
  await page.until("document.querySelector('[data-inline-edit-accept]')", 10_000);
  writeFileSync(join(dir, "src/moved.ts"), `// new\n${block}// first\n${block}// last\n`);
  await page.key("Enter", MOD);
  await page.until("!document.querySelector('[data-inline-edit-widget]')");
  await page.until(SAVED);
  const wanted = `// new\n${block}// first\nconst size = 3;\n// last\n`;
  check("Accept finds lines that moved in the last moment", await poll(() => read("src/moved.ts") === wanted), read("src/moved.ts"));
}

/** Undone parts wait on a list, whatever happens to the file, the panel or NB Code, until they are back. */
async function testUndoneParts({ sandbox, page, check, dir, read, url, git }) {
  git("add", ".");
  git("commit", "-qm", "Before undoing");
  const lines = read(FILE).split("\n");
  lines[4] = "export const item5 = 500;";
  lines.splice(22, 1);
  lines.splice(39, 0, "// two", "// more");
  const changed = lines.join("\n");
  const base = read(FILE);
  writeFileSync(join(dir, FILE), changed);
  const focusPanel = () => page.ev("document.querySelector('[data-diff-inspector]').focus()");

  await page.goto(url + "&panel=diff");
  await page.until("document.querySelectorAll('[data-hunk-keep]').length === 3", 10_000);
  await focusPanel();
  await page.key("j");
  for (const n of [1, 2, 3]) {
    await page.until("document.querySelector('[data-hunk-active]')");
    await page.key("n");
    await listed(page, n);
  }
  check("n, n, n undoes three parts and lists them all", (await listed(page, 3)) && read(FILE) === base, read(FILE).slice(0, 200));
  await page.key("n");
  check("one n too many doesn't start a message", (await page.ev(COMPOSER)) === "", await page.ev(COMPOSER));

  // The panel closes, NB Code ends, and an agent works on the same file.
  await page.goto(url);
  await sandbox.restart("SIGKILL");
  writeFileSync(join(dir, FILE), `// from an agent\n${base}`);
  await page.goto(url + "&panel=diff");
  check("they are still there after a restart", await listed(page, 3));
  await page.until("document.querySelector('[data-diff-inspector]') && !document.querySelector('[data-diff-inspector][aria-busy=true]')");
  await focusPanel();
  await page.key("u");
  check("u restores the last one", (await listed(page, 2)) && read(FILE).includes("// two\n// more\n"));
  await page.click("[data-undone-parts] [aria-expanded]");
  await page.click("[data-undone-part]:last-child [data-undone-restore]");
  await listed(page, 1);
  await page.click("[data-undone-part] [data-undone-restore]");
  check("all three come back, and the agent's line stays", (await listed(page, 0)) && read(FILE) === `// from an agent\n${changed}`, read(FILE).slice(0, 200));

  // A part whose place is gone stays on the list, and its text can be copied.
  await page.until("document.querySelectorAll('[data-hunk-keep]').length >= 3", 10_000);
  await page.click('[data-diff-hunk="2"] [data-diff-discard-hunk]');
  await page.click('[data-diff-discard-hunk="confirm"]');
  await listed(page, 1);
  writeFileSync(join(dir, FILE), "export const all = 0;\n");
  await focusPanel();
  await page.key("u");
  check(
    "a part without a place says so and stays",
    (await page.until(`${text("[data-diff-outcome=error]")}.includes("its place is gone")`)) &&
      (await page.until(`document.querySelector('[data-undone-parts="1"]') && ${text("[data-undone-part]")}.includes("Copy text")`)) &&
      read(FILE) === "export const all = 0;\n",
    await page.ev(text("[data-diff-outcome]")),
  );
  writeFileSync(join(dir, FILE), base);
  await page.key("u");
  check("and comes back once its place is there again", (await listed(page, 0)) && read(FILE).includes("// two"));
  writeFileSync(join(dir, FILE), base);
}

/** What a model found shows under the lines, while the same parts are kept and undone. */
async function testWithFindings({ sandbox, page, check, dir, read, url, git }) {
  git("add", ".");
  git("commit", "-qm", "Everything so far", "--allow-empty");
  const finding = { file: FILE, start_line: 2, end_line: 2, severity: "high", category: "bug", confidence: 0.95, title: "Wrong number", explanation: "It was right before.", suggested_patch: null };
  const lines = read(FILE).split("\n");
  lines[1] = `export const item2 = 7; // [[say ${JSON.stringify({ findings: [finding] })}]]`;
  lines[30] = "export const item31 = 3100;";
  writeFileSync(join(dir, FILE), lines.join("\n"));

  await page.goto(url + "&panel=diff");
  await page.until("document.querySelectorAll('[data-hunk-keep]').length === 2", 10_000);
  await page.click('[data-ai-review-run="true"]');
  const card = `[data-diff-file="${FILE}"] [data-diff-hunk="0"] [data-ai-finding]`;
  check("a finding shows under its line, inside its part", await page.until(`document.querySelector(${JSON.stringify(card)})?.textContent.includes("Wrong number")`, 15_000));
  check("and the parts can still be kept and undone", await page.ev("document.querySelectorAll('[data-hunk-keep]').length === 2 && document.querySelectorAll('[data-diff-discard-hunk]').length === 2"));

  await page.ev("document.querySelector('[data-diff-inspector]').focus()");
  await page.key("k");
  await page.until("document.querySelector('[data-hunk-active]')");
  await page.key("]");
  await page.until("document.activeElement?.hasAttribute('data-ai-finding')");
  const before = read(FILE);
  await page.key("n");
  await page.key("y");
  check(
    "keys for a part do nothing while a finding is read",
    read(FILE) === before && (await page.ev(`${text("[data-hunk-review-progress]")}.includes("Reviewed 0 / 2") && ${COMPOSER} === ""`)),
    await page.ev(COMPOSER),
  );

  await page.click('[data-diff-hunk="0"] [data-hunk-keep]');
  check("the part with the finding is kept", await page.until(`${text("[data-hunk-review-progress]")}.includes("Reviewed 1 / 2")`));
  await page.click('[data-diff-hunk="1"] [data-diff-discard-hunk]');
  await page.until("document.querySelector('[data-diff-discard-hunk=\"confirm\"]')");
  await page.click('[data-diff-discard-hunk="confirm"]');
  check("the other one is undone alone", (await listed(page, 1)) && await poll(() => read(FILE).includes("item31 = 31;") && read(FILE).includes("item2 = 7;")));
  check("and the finding is still there", await page.until(`document.querySelector(${JSON.stringify(card)}) && document.querySelectorAll('[data-hunk-keep]').length === 1`));
}

/** What an agent may do with a part in NB Code's own window depends on the chat it works in. */
async function testAgents({ sandbox, check, read, url, git }) {
  const [{ project, threads, dir }] = sandbox.projects;
  await sandbox.api("PATCH", `/api/projects/${project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy: "full_bypass" });
  git("add", ".");
  git("commit", "-qm", "Before the agents", "--allow-empty");
  const lines = read(FILE).split("\n");
  const before = lines[1];
  lines[1] = "export const item2 = 20;";
  lines[30] = "export const item31 = 310;";
  writeFileSync(join(dir, FILE), lines.join("\n"));
  const changed = read(FILE);
  const staged = () => git("diff", "--cached", "-U0").split("\n").filter((line) => /^\+[^+]/.test(line)).join();

  // Without the pass that NB Code gives an agent that may use its window, it can only look.
  const patch = git("diff", "-U0", FILE).split(/^(?=@@)/m).slice(0, 2).join("");
  const refused = await Promise.all(["stage-hunk", "revert-hunk"].map(async (what) => {
    const res = await fetch(`${sandbox.base}/api/projects/${project.id}/git/${what}`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-nb-key": sandbox.key, nb_agent_browser: new URL(sandbox.base).port },
      body: JSON.stringify({ path: FILE, patch }),
    });
    return res.status === 403 && (await res.json()).error.includes("can look at NB Code but not change it");
  }));
  check("an agent that may only look stages and undoes nothing", refused.every(Boolean) && staged() === "" && read(FILE) === changed, refused);

  const env = { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id };
  const mcp = connect(daemon(), ["mcp-stdio"], env);
  try {
    const { data } = await mcp.call("computer_open", { url: sandbox.base });
    const session_id = data.session_id;
    const act = (action, more) => mcp.call("computer_act", { session_id, action, ...more });
    const click = async (label) => {
      let found;
      const isThere = await poll(async () => (found = (await mcp.call("computer_observe", { session_id })).data.elements.find((element) => element.text === label)), 20_000);
      if (!isThere) throw new Error(`the agent finds no "${label}"`);
      await act("click_index", { index: found.index });
    };
    const says = (words) => poll(async () => (await mcp.call("computer_observe", { session_id })).text.includes(words), 10_000);

    await act("navigate", { url: `${sandbox.base}${url}&panel=diff` });
    await click("Stage part");
    check("an agent that may use the window stages one part", await poll(() => staged() === "+export const item2 = 20;"), staged());
    await click("Unstage part");
    await poll(() => staged() === "");
    await click("Undo part");
    await click("Undo this part?");
    check("and undoes one part", await poll(() => read(FILE) === changed.replace("export const item2 = 20;", before)), read(FILE).slice(0, 80));

    await act("press_key", { key: process.platform === "darwin" ? "Meta+p" : "Control+p" });
    await act("type_text", { text: "greeter.ts" });
    await says("src/");
    await act("press_key", { key: "Enter" });
    await says("item5");
    await act("press_key", { key: process.platform === "darwin" ? "Meta+k" : "Control+k" });
    check("Cmd+K opens for it", await says("Edit with AI"));
    await act("type_text", { text: "[[say export const item1 = 0;]]" });
    await act("press_key", { key: "Enter" });
    check("but starts no model, and says why", await says("only a person can do this, in their own window"));
    await mcp.call("computer_close", { session_id });
  } finally {
    mcp.close();
  }
}

async function testPhoneLayout({ chrome, sandbox, check, url }) {
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(url + "&panel=diff");
  await phone.until("document.querySelector('[data-hunk-review-bar]')", 10_000);
  const fits = await phone.ev("document.documentElement.scrollWidth <= window.innerWidth + 2");
  check("hunk review bar fits phone width without overflow", fits);
  check("no page errors on phone", phone.errors.length === 0, phone.errors.join("; "));
}
