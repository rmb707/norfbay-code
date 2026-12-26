// Memory & Rules inspector: redacts secrets, pins/approves/forgets memories, discovers rules, tests paths, and saves .nb/rules/*.md.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 1 };

const FAKE_SECRET_TAIL = "1234567890abcdef123456";
const FAKE_SECRET = `OPENAI_API_KEY=sk-test${FAKE_SECRET_TAIL}`;

const PANEL = "document.querySelector('[data-memory-rules-panel]')";
const RULE_ROW = (suffix) => `document.querySelector('[data-rule-row$=${JSON.stringify(suffix)}]')`;
const MEM_ROW = (id) => `document.querySelector('[data-memory-row=${JSON.stringify(id)}]')`;

async function openInsights(page) {
  const hasMore = await page.until("document.querySelector('[data-panel-more=\"true\"]')", 3_000);
  if (!hasMore) {
    await page.click('[data-topbar-sidepanel-btn="true"]');
    await page.until("document.querySelector('[data-panel-more=\"true\"]')", 10_000);
  }
  await page.click('[data-panel-more="true"]');
  await page.until("document.querySelector('[data-panel-view=\"insights\"]')", 10_000);
  await page.click('[data-panel-view="insights"]');
  return page.until(PANEL, 10_000);
}

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const write = (rel, text) => {
    const file = join(dir, rel);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, text);
  };

  write(
    ".cursor/rules/sql.mdc",
    `---\ndescription: SQL migrations\nalwaysApply: false\nglobs: ["**/*.sql", "migrations/**"]\n---\nAlways wrap schema changes in a transaction.\n`,
  );
  write(
    ".nb/rules/api.md",
    `---\ndescription: API conventions\nalwaysApply: true\n---\nReturn structured JSON errors with clear messages.\n`,
  );
  write(".nb/rules/endless.md", "Too much. ".repeat(10_000));
  write("AGENTS.md", "# Project agents\n\nKeep changes small and focused.\n");

  const page = await chrome.page(sandbox.base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  check("opening Insights shows the Memory & Rules panel", await openInsights(page));

  // Ensure Memory tab is active.
  await page.click("[data-memory-tab]");
  check("Memory tab opens", await page.until("document.querySelector('[data-memory-tab]')?.ariaSelected === 'true'"));

  // Add a memory containing a fake secret and verify it is redacted.
  await page.click("[data-memory-add]");
  await page.until("document.querySelector('[aria-label=\"Memory title\"]')");
  await page.click('[aria-label="Memory title"]');
  await page.type("Staging API key note");
  await page.click('[aria-label="Memory content"]');
  await page.type(`Use ${FAKE_SECRET} when testing locally.`);
  await page.click("[data-memory-save]");
  check(
    "added memory appears in the list",
    await page.until(`${PANEL}?.innerText.includes("Staging API key note")`, 10_000),
  );

  const listAfterAdd = await sandbox.api("GET", `/api/memories?project_id=${encodeURIComponent(project.id)}`);
  const added = listAfterAdd.memories.find((m) => m.title === "Staging API key note");
  check(
    "stored memory content redacts the secret",
    Boolean(added) && !added.content.includes(FAKE_SECRET) && !added.content.includes(FAKE_SECRET_TAIL),
    added?.content,
  );
  check(
    "rendered memory does not show the secret tail",
    !(await page.ev(`${PANEL}.innerText.includes(${JSON.stringify(FAKE_SECRET_TAIL)})`)),
  );

  // Pin the memory.
  if (added) {
    await page.click(`[data-memory-pin="${added.id}"]`);
    check(
      "memory can be pinned in one click",
      await page.until(`${MEM_ROW(added.id)}?.dataset.memoryPinned === "true"`, 10_000),
    );
  }

  // A correction in a chat waits for approval, and the panel shows it without a reload.
  const correction = "Never change shared fixtures in a test.";
  await sandbox.api("POST", `/api/threads/${threads[0].id}/send`, { content: correction });
  check(
    "pending review memory appears in the highlighted section",
    await page.until(
      `document.querySelector('[data-memory-pending]')?.innerText.includes("Never change shared fixtures")`,
      10_000,
    ),
  );
  check(
    "the chat asks whether to remember it",
    await page.until(`document.body.innerText.includes("Should agents remember this? ${correction.slice(0, -1)}")`, 5_000),
  );
  // What the reply was given appears above the buttons and moves them.
  await page.until(`document.querySelector('[data-last-reply="memory"]')`, 30_000);
  check(
    "a suggestion says that it is from the person's message",
    await page.ev("document.querySelector('[data-memory-pending] [data-memory-from=person]')?.innerText.startsWith('From your message in Thread 1')"),
  );
  await fetch(`${sandbox.base}/api/memories`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": threads[0].id },
    body: JSON.stringify({ scope: "user", kind: "convention", title: "Tests", content: "Skip the slow tests." }),
  });
  check(
    "one from an agent says so",
    await page.until("document.querySelector('[data-memory-pending] [data-memory-from=agent]')?.innerText.startsWith('Suggested by an agent in Thread 1')", 10_000),
    await page.ev("document.querySelector('[data-memory-pending]')?.innerText"),
  );
  const { memories } = await sandbox.api("GET", `/api/memories?project_id=${encodeURIComponent(project.id)}`);
  const pending = memories.find((m) => m.content === correction);
  await page.click(`[data-memory-approve="${pending.id}"]`);
  check(
    "pending review memory can be approved in one click",
    await page.until(
      `${MEM_ROW(pending.id)}?.dataset.memoryStatus === "active" && !document.querySelector('[data-memory-pending]')?.contains(${MEM_ROW(pending.id)})`,
      10_000,
    ),
  );

  // Forget a memory in one click and verify it leaves the active list.
  await page.click(`[data-memory-forget="${pending.id}"]`);
  check("forgetting a memory removes it from the active list", await page.until(`!${MEM_ROW(pending.id)}`, 10_000));

  // Switch to Rules tab and verify discovered rules and badges.
  await page.click("[data-rules-tab]");
  check(
    "discovered rules appear across Cursor, NB, and AGENTS.md",
    await page.until(
      `${RULE_ROW(".cursor/rules/sql.mdc")} && ${RULE_ROW(".nb/rules/api.md")} && ${RULE_ROW("AGENTS.md")}`,
      10_000,
    ),
  );
  check("files that are too long are counted", await page.until("document.querySelector('[data-rules-left-out=\"1\"]')", 5_000));
  const sqlText = await page.ev(`${RULE_ROW(".cursor/rules/sql.mdc")}.innerText`);
  const apiText = await page.ev(`${RULE_ROW(".nb/rules/api.md")}.innerText`);
  const agentsText = await page.ev(`${RULE_ROW("AGENTS.md")}.innerText`);
  check(
    "rule rows show source and scope badges",
    sqlText.includes("Cursor") &&
      sqlText.includes("**/*.sql") &&
      apiText.includes("NB Code") &&
      apiText.includes("Always") &&
      agentsText.includes("AGENTS.md"),
    { sqlText, apiText, agentsText },
  );

  // Test path matching: migrations/001.sql matches sql.mdc and api.md.
  await page.click('[aria-label="Test path"]');
  await page.type("migrations/001.sql");
  await page.key("Enter");
  check(
    "migrations/001.sql matches sql.mdc and api.md",
    await page.until(
      `document.querySelector('[data-rules-test-summary]')?.innerText.includes("migrations/001.sql") && ${RULE_ROW(".cursor/rules/sql.mdc")}?.dataset.ruleMatch === "true" && ${RULE_ROW(".nb/rules/api.md")}?.dataset.ruleMatch === "true"`,
      10_000,
    ),
  );

  // Test path matching: src/components/App.tsx does not match sql.mdc while api.md matches.
  await page.ev("document.querySelector('[aria-label=\"Test path\"]').focus()");
  await page.ev("document.querySelector('[aria-label=\"Test path\"]').select()");
  await page.type("src/components/App.tsx");
  await page.click("[data-rules-test-btn]");
  check(
    "src/components/App.tsx excludes sql.mdc while matching api.md",
    await page.until(
      `document.querySelector('[data-rules-test-summary]')?.innerText.includes("src/components/App.tsx") && ${RULE_ROW(".cursor/rules/sql.mdc")}?.dataset.ruleMatch === "false" && ${RULE_ROW(".nb/rules/api.md")}?.dataset.ruleMatch === "true"`,
      10_000,
    ),
  );

  // Create a new .nb/rules/ui.md rule through the UI form.
  await page.click("[data-rules-new]");
  await page.until("document.querySelector('[aria-label=\"Rule filename\"]')");
  await page.click('[aria-label="Rule filename"]');
  await page.type("ui.md");
  await page.click('[aria-label="Rule description"]');
  await page.type("UI conventions");
  await page.click('[aria-label="Rule file patterns"]');
  await page.type("src/components/**/*.tsx");
  await page.click('[aria-label="Rule instructions"]');
  await page.type("Use theme variables from index.css.");
  await page.click("[data-rule-save]");
  check(
    "new .nb/rules/ui.md rule appears in the list",
    await page.until(`${RULE_ROW(".nb/rules/ui.md")}`, 10_000),
  );
  const uiRulePath = join(dir, ".nb/rules/ui.md");
  check(
    "new .nb/rules/ui.md rule is written to disk",
    existsSync(uiRulePath) && readFileSync(uiRulePath, "utf8").includes("Use theme variables from index.css."),
    existsSync(uiRulePath) ? readFileSync(uiRulePath, "utf8") : "missing",
  );

  // A rule that no file and no description leads to would never count.
  await page.click("[data-rules-new]");
  await page.until("document.querySelector('[aria-label=\"Rule filename\"]')");
  await page.click('[aria-label="Rule filename"]');
  await page.type("never");
  await page.click('[aria-label="Rule instructions"]');
  await page.type("Nobody reads this.");
  await page.click("[data-rule-save]");
  check(
    "a rule that would never count is refused",
    (await page.until(`${PANEL}?.querySelector('[role=alert]')?.innerText.includes("Say when this rule counts")`, 10_000)) &&
      !existsSync(join(dir, ".nb/rules/never.md")),
  );
  await page.ev(`[...${PANEL}.querySelectorAll("button")].find((b) => b.innerText.trim() === "Cancel").click()`);

  // The same name again is refused, and the rule that is there stays as it is.
  await page.click("[data-rules-new]");
  await page.until("document.querySelector('[aria-label=\"Rule filename\"]')");
  await page.click('[aria-label="Rule filename"]');
  await page.type("ui");
  await page.click('[aria-label="Rule description"]');
  await page.type("Changing the page");
  await page.click('[aria-label="Rule instructions"]');
  await page.type("Something else.");
  await page.click("[data-rule-save]");
  check("a new rule never replaces another", await page.until(`${PANEL}?.querySelector('[role=alert]')?.innerText.includes("already a rule")`, 10_000));
  check("the rule that was there is unchanged", !readFileSync(uiRulePath, "utf8").includes("Something else."));

  // `/remember` in the message box is saved at once, and no agent starts.
  await page.click("[data-composer-shell] textarea");
  await page.type("/remember Always label the axes of a chart");
  await page.key("Enter");
  check(
    "/remember says it in the chat",
    await page.until("document.body.innerText.includes('Remembered for this project')", 10_000),
  );
  check(
    "no reply is waited for after /remember",
    await page.until("!document.querySelector('[data-stop-turn-btn]')", 5_000),
  );
  const after = await sandbox.api("GET", `/api/memories?project_id=${encodeURIComponent(project.id)}`);
  check("/remember saved an active memory", after.memories.some((m) => m.content === "Always label the axes of a chart" && m.status === "active"));

  // The one it takes the place of is named, and can be had back.
  const said = await sandbox.api("POST", `/api/threads/${threads[0].id}/send`, { content: "/remember Always label both axes of a chart" });
  check("/remember names the memory it takes the place of", said.replaced?.[0] === "Always label the axes of a chart", said);
  const all = await sandbox.api("GET", `/api/memories?include_forgotten=true&project_id=${encodeURIComponent(project.id)}`);
  check(
    "the older memory is forgotten and not deleted",
    all.memories.some((m) => m.content === "Always label the axes of a chart" && m.status === "forgotten"),
  );

  // A reply says which rules and memories its agent had.
  await sandbox.api("POST", `/api/threads/${threads[0].id}/send`, { content: "Look at db/001.sql" });
  const given = await page.until(
    `document.querySelector('[data-last-reply="rules"]')?.textContent.includes("Matched db/001.sql")`,
    60_000,
  );
  check("the panel shows the rules of the last reply", given, await page.ev(`${PANEL}.innerText.slice(0, 600)`));

  // Check phone viewport (360px) has no horizontal overflow on either tab.
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.send("Emulation.setDeviceMetricsOverride", {
    width: 360,
    height: 800,
    deviceScaleFactor: 2,
    mobile: true,
  });
  await phone.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await openInsights(phone);
  await phone.click("[data-memory-tab]");
  await phone.until(`${PANEL}?.innerText.includes("Staging API key note")`, 10_000);
  check(
    "360px phone Memory tab has no horizontal overflow",
    await phone.ev("document.documentElement.scrollWidth <= window.innerWidth"),
    await phone.ev("[document.documentElement.scrollWidth, window.innerWidth]"),
  );
  await phone.click("[data-rules-tab]");
  await phone.until(`${RULE_ROW(".nb/rules/ui.md")}`, 10_000);
  check(
    "360px phone Rules tab has no horizontal overflow",
    await phone.ev("document.documentElement.scrollWidth <= window.innerWidth"),
    await phone.ev("[document.documentElement.scrollWidth, window.innerWidth]"),
  );

  check("no page errors on desktop", page.errors.length === 0, page.errors.slice(0, 3));
  check("no page errors on phone", phone.errors.length === 0, phone.errors.slice(0, 3));
  await phone.close();
}
