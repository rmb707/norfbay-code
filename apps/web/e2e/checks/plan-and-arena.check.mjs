// First-class Plan Mode (Shift+Tab, runtime read-only enforcement, editable Plan Card, Revise, Approve & Build)
// and Best-of-N Comparison Arena (live matrix, verification checks, conflict-safe refusal, winner merge & loser cleanup).
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 3, messages: 2 };

export default async function (kit) {
  await planMode(kit);
  await compareArena(kit);
}

async function planMode({ sandbox, chrome, check }) {
  const { api, base, projects } = sandbox;
  const { project, threads, dir } = projects[0];
  const [thread] = threads;
  const modeNow = async () => (await api("GET", `/api/threads/${thread.id}/state`)).thread.mode;
  const stateNow = async () => api("GET", `/api/threads/${thread.id}/state`);

  // Even under FullBypass autonomy, Plan Mode must refuse write_file and mutating shell commands at runtime.
  await api("PATCH", `/api/projects/${project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy: "full_bypass" });

  const page = await chrome.page(base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  await page.settled();

  // The conversation scrolls to its end when the card grows. A click at a place that was measured before that misses.
  const press = async (selector) => {
    await page.until(`document.querySelector('${selector}')?.disabled === false`, 15_000);
    await page.ev(`document.querySelector('${selector}').click()`);
  };
  const lastReply = async () => (await stateNow()).timeline.findLast((m) => m.role === "assistant")?.content ?? "";
  const idle = () => page.until("!document.querySelector('[data-stop-turn-btn]')", 15_000);

  // 1. Shift+Tab toggles Build <-> Plan when composer is focused.
  await page.click(".nb-composer-input");
  await page.key("Tab", "s");
  check("Shift+Tab switches composer from Build to Plan", await poll(async () => (await modeNow()) === "plan"), await modeNow());
  check("composer control reflects Plan mode", await page.until("document.querySelector('[data-mode-control]')?.dataset.modeControl === 'plan'"));
  await page.key("Tab", "s");
  check("Shift+Tab switches back from Plan to Build", await poll(async () => (await modeNow()) === "build"), await modeNow());
  await page.key("Tab", "s");
  await poll(async () => (await modeNow()) === "plan");

  // 2. Negative runtime enforcement: mutating tool calls are blocked in Plan Mode even under FullBypass.
  await page.click(".nb-composer-input");
  await page.type('[[tool write_file {"path":"blocked-in-plan.txt","content":"nope"}]]');
  await page.key("Enter");
  await poll(async () => (await lastReply()).includes("`write_file`"), 15_000);
  const writeReply = await lastReply();
  check(
    "Plan Mode blocks write_file at runtime even under FullBypass",
    writeReply.includes("Plan mode is read-only") && !existsSync(join(dir, "blocked-in-plan.txt")),
    { writeReply, created: existsSync(join(dir, "blocked-in-plan.txt")) },
  );

  await page.click(".nb-composer-input");
  await page.type('[[tool run_shell {"command":"touch blocked-shell.txt"}]]');
  await page.key("Enter");
  await poll(async () => (await lastReply()).includes("blocked-shell.txt"), 15_000);
  const shellReply = await lastReply();
  check(
    "Plan Mode blocks mutating run_shell at runtime even under FullBypass",
    shellReply.includes("Plan mode is read-only") && !existsSync(join(dir, "blocked-shell.txt")),
    { shellReply, created: existsSync(join(dir, "blocked-shell.txt")) },
  );

  // 3. Structured Plan Card extracted from Plan Mode reply.
  const planReply = [
    "# Refactor navigation header",
    "",
    "Simplify header layout and cover it with tests.",
    "",
    "1. Update layout markup in `src/header.ts`",
    "2. Trim unused spacing in `src/header.css`",
    "",
    "## Checks",
    "- `bun test`",
    "",
    // A reply that ends with a question can still be a plan.
    "## Open Questions",
    "- Is the footer part of it?",
  ].join("\n");
  await api("POST", `/api/threads/${thread.id}/send`, { content: `[[say ${planReply}]] Plan the header refactor` });
  await idle();
  check("Plan Card renders in the thread timeline", await page.until("!!document.querySelector('[data-plan-card=\"true\"]')", 10_000));
  // The card is there a moment before the reply is over, and until then nothing in it can be pressed.
  await page.until("document.querySelector('[data-plan-approve]')?.disabled === false");
  const stepCount = await page.ev("document.querySelectorAll('[data-plan-step]').length");
  check("Plan Card lists extracted steps", stepCount === 2, { stepCount });

  const codeIn = (part) => page.ev(`[...document.querySelectorAll('${part} code')].map((c) => c.textContent).join()`);
  check("files in a step are code, and so is a check", (await codeIn("[data-plan-steps]")) === "src/header.ts,src/header.css" && (await page.ev("document.querySelector('[data-plan-card]').innerText.includes('bun test') && !document.querySelector('[data-plan-card]').innerText.includes('`')")), await codeIn("[data-plan-steps]"));
  await page.ev("document.querySelector('[data-plan-step-text]').focus()");
  check("who types in a step sees its backticks", await page.until("(() => { const f = document.querySelector('[data-plan-step-text]'); return f.value.includes('`src/header.ts`') && getComputedStyle(f).color !== 'rgba(0, 0, 0, 0)' && !f.parentElement.querySelector('code'); })()"));
  await page.ev("document.activeElement.blur()");
  await page.ev("document.querySelector('[aria-label=\"Plan title\"]').focus()");
  await page.type("Not this ");
  await page.key("Escape");
  check("Escape keeps the old title", await page.until("document.querySelector('[aria-label=\"Plan title\"]').value === 'Refactor navigation header'") && (await stateNow()).active_plan.title === "Refactor navigation header", (await stateNow()).active_plan.title);

  // 4. Edit a step, uncheck a step, and request a revision with inline feedback.
  const firstStepId = await page.ev("document.querySelectorAll('[data-plan-step]')[0]?.dataset.planStep");
  const secondStepId = await page.ev("document.querySelectorAll('[data-plan-step]')[1]?.dataset.planStep");
  await page.ev(`(() => {
    const input = document.querySelector('[data-plan-step-text="${firstStepId}"]');
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(input, 'Update accessible header markup in src/header.ts');
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new Event('blur', { bubbles: true }));
  })()`);
  await press(`[data-plan-step-check="${secondStepId}"]`);
  await press("[data-plan-revise-toggle]");
  await page.until("!!document.querySelector('[data-plan-revise-input]')");
  await page.ev("document.querySelector('[data-plan-revise-input]').focus()");
  await page.type("[[say # Revised header plan\n\n1. Update accessible header markup\n\n## Checks\n- `bun test`]] Keep it to one step");
  await press("[data-plan-revise-submit]");
  await idle();
  check(
    "Revise Plan runs in Plan mode and updates the Plan Card",
    await page.until("document.querySelector('[data-plan-card] [aria-label=\"Plan title\"]')?.value === 'Revised header plan'", 10_000) &&
      (await modeNow()) === "plan",
    await page.ev("document.querySelector('[data-plan-card] [role=alert]')?.innerText"),
  );
  await page.until("document.querySelector('[data-plan-approve]')?.disabled === false");

  // 5. Approve & Build switches thread to Build mode and executes the approved plan.
  const draftId = (await stateNow()).active_plan.id;
  const byAgent = await fetch(`${base}/api/threads/${thread.id}/plans/${draftId}/approve`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": "agent" }, body: "{}" });
  check("an agent can't approve its own plan", byAgent.status === 403 && (await modeNow()) === "plan", byAgent.status);
  await press("[data-plan-approve]");
  await idle();
  check("Approve & Build switches thread to Build mode", await poll(async () => (await modeNow()) === "build"), await modeNow());
  const finalState = await stateNow();
  check(
    "Plan transitions out of draft after Approve & Build",
    finalState.active_plan?.state === "executing" || finalState.active_plan?.state === "completed",
    finalState.active_plan,
  );
  check("a reply that did it completes the plan", await poll(async () => (await stateNow()).active_plan?.state === "completed"), (await stateNow()).active_plan);

  // 6. From the message box, with a note. In Build mode the same tool works, and the file it writes moves the plan on.
  await page.click(".nb-composer-input");
  await page.key("Tab", "s");
  await poll(async () => (await modeNow()) === "plan");
  await api("POST", `/api/threads/${thread.id}/send`, { content: "[[say # Add a notice\n\n1. Write `notice.txt`\n2. Write `later.txt`]] Plan the notice" });
  check("a new plan takes the place of the one that is done", await page.until("document.querySelector('[data-plan-card]')?.dataset.planState === 'draft' && !!document.querySelector('[data-start-building]')", 15_000));
  // Another thread opens without the field being left first, as with a shortcut. What was typed belongs to this plan.
  const firstText = async () => (await stateNow()).active_plan.steps[0].text;
  await page.until("document.querySelector('[data-plan-step-text]')?.disabled === false");
  await page.ev("document.querySelector('[data-plan-step-text]').focus()");
  await page.type("Soon: ");
  await page.until("document.querySelector('[data-plan-step-text]').value.includes('Soon')");
  await page.ev(`document.querySelector('[data-thread-id="${threads[1].id}"] [data-nav-row]').click()`);
  check("what was typed in a step is kept when another thread opens", await poll(async () => (await firstText()).includes("Soon")), await firstText());
  check("and the other thread has no plan", !(await api("GET", `/api/threads/${threads[1].id}/state`)).active_plan);
  await page.ev(`document.querySelector('[data-thread-id="${thread.id}"] [data-nav-row]').click()`);
  await page.until("!!document.querySelector('[data-start-building]')");
  await page.click(".nb-composer-input");
  await page.type('[[tool write_file {"path":"notice.txt","content":"hello"}]]');
  await press("[data-start-building]");
  check("the note goes along and the file is written", await poll(() => existsSync(join(dir, "notice.txt")), 15_000));
  await idle();
  const steps = async () => (await stateNow()).active_plan.steps.map((step) => step.status).join();
  check("the agent gets the steps as they were written", (await stateNow()).timeline.findLast((m) => m.role === "user").content.includes("Write `notice.txt`"));
  check("the step with that file is done, the other one is not", await poll(async () => (await steps()) === "completed,pending"), await steps());
  check("and the card says so", await page.until("document.querySelector('[data-plan-card]')?.innerText.includes('Unfinished')"));
  const planId = (await stateNow()).active_plan.id;
  const late = await fetch(`${base}/api/threads/${thread.id}/plans/${planId}`, { method: "PATCH", headers: { "content-type": "application/json", "x-nb-key": sandbox.key }, body: JSON.stringify({ steps: [] }) });
  check("steps can't be edited once the work has begun", late.status === 409, late.status);

  // On a phone, with more text than fits in a line.
  await api("PATCH", `/api/threads/${threads[2].id}`, { mode: "plan" });
  const files = ["apps/web/src/components/navigation/ResponsiveNavigationHeader.tsx", "apps/web/src/components/navigation/navigationHeaderKeyboard.ts", "apps/web/src/__tests__/responsiveNavigationHeader.test.ts"];
  await api("POST", `/api/threads/${threads[2].id}/send`, { content: `[[say # Make the navigation header work on every screen size\n\n1. Rebuild the header in \`${files[0]}\`, move its shortcuts to \`${files[1]}\` and cover both in \`${files[2]}\`, so that nothing overlaps\n2. Trim unused spacing\n\n## Checks\n- \`bun test src/__tests__/responsiveNavigationHeader.test.ts --timeout 20000\`]] Plan it` });
  const phone = await chrome.page(base, "phone");
  await phone.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  await phone.goto(`/?project=${project.id}&thread=${threads[2].id}`);
  await phone.until("document.querySelector('[data-plan-approve]')?.disabled === false", 15_000);
  const cutOff = () => phone.ev(`(() => { const card = document.querySelector("[data-plan-card]"); const edge = card.getBoundingClientRect();
    return [...card.querySelectorAll("*")].filter((it) => { const box = it.getBoundingClientRect(); return box.right > edge.right + 1 || box.left < edge.left - 1 || (it === document.activeElement && (it.scrollWidth > it.clientWidth + 1 || it.scrollHeight > it.clientHeight + 1)) || (getComputedStyle(it).textOverflow === "ellipsis" && it.scrollWidth > it.clientWidth); }).map((it) => (it.ariaLabel ?? it.textContent).slice(0, 60)); })()`);
  check("on a phone a long step, its files and its check are there in full", (await cutOff()).length === 0 && (await phone.ev("document.documentElement.scrollWidth <= 390")), await cutOff());
  await phone.ev("document.querySelector('[data-plan-step-text]').focus()");
  check("also while someone types in it", await phone.until("document.activeElement.matches('[data-plan-step-text]') && !document.activeElement.parentElement.querySelector('code')") && (await cutOff()).length === 0, await cutOff());
  check("no page errors on the phone", phone.errors.length === 0, phone.errors.join("; "));
  await phone.close();
  check("no page errors in Plan Mode flow", page.errors.length === 0, page.errors.join("; "));
  await page.close();
}

async function compareArena({ sandbox, chrome, check }) {
  const { api, base, projects } = sandbox;
  const { project, threads, dir } = projects[1];
  const [sourceThread] = threads;

  // Prepare git identity and a shared base file in the project repo so we can test both conflict refusal and clean merge.
  execFileSync("git", ["-C", dir, "config", "user.name", "Test"]);
  execFileSync("git", ["-C", dir, "config", "user.email", "test@example.com"]);
  writeFileSync(join(dir, "shared.txt"), "base line\n");
  execFileSync("git", ["-C", dir, "add", "shared.txt"]);
  execFileSync("git", ["-C", dir, "commit", "-qm", "add shared base"]);

  // Changes that were there before are not the work of a model.
  writeFileSync(join(dir, "not-yet-committed.txt"), "mine\n");

  // Launch a 2-model Best-of-N comparison arena with a verification command.
  const compared = await api("POST", `/api/threads/${sourceThread.id}/compare`, {
    content: "[[say Implemented the candidate solution.]] Build feature",
    verify_cmd: "test -f winner.txt",
    targets: [
      { provider_id: "mock", model: "mock-1" },
      { provider_id: "mock", model: "mock-1" },
    ],
  });
  const arenaId = compared.arena_id;
  const candIds = (compared.threads ?? []).map((t) => t.thread_id).filter(Boolean);
  check("compare endpoint creates a persisted arena with 2 candidates", Boolean(arenaId) && candIds.length === 2, compared);

  // Wait until both candidate turns finish and have worktrees.
  await poll(async () => {
    const matrix = await api("GET", `/api/arenas/${arenaId}`);
    return (
      matrix.candidates?.length === 2 &&
      matrix.candidates.every((c) => c.worktree_exists && c.live_status !== "working")
    );
  }, 20_000);

  const [cand1Id, cand2Id] = candIds;
  const matrixBefore = await api("GET", `/api/arenas/${arenaId}`);
  const cand1 = matrixBefore.candidates.find((c) => c.thread_id === cand1Id);
  const cand2 = matrixBefore.candidates.find((c) => c.thread_id === cand2Id);

  check("a change from before the start counts for nobody", matrixBefore.candidates.every((c) => c.files_changed.length === 0), matrixBefore.candidates.map((c) => c.files_changed));

  // Candidate 1 makes a clean non-conflicting change (`winner.txt`).
  writeFileSync(join(cand1.worktree_path, "winner.txt"), "best solution\n");

  // Candidate 2 edits `shared.txt` and `loser.txt`, while main repo also commits a conflicting edit to `shared.txt`.
  writeFileSync(join(cand2.worktree_path, "shared.txt"), "candidate two conflicting change\n");
  writeFileSync(join(cand2.worktree_path, "loser.txt"), "candidate two extra file\n");
  writeFileSync(join(dir, "shared.txt"), "main repo conflicting change\n");
  execFileSync("git", ["-C", dir, "add", "shared.txt"]);
  execFileSync("git", ["-C", dir, "commit", "-qm", "conflicting main commit"]);

  // Open candidate 1's thread and launch the Arena Matrix UI.
  const page = await chrome.page(base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${cand1Id}`);
  await page.settled();
  check("Open Arena banner appears on candidate thread", await page.until("!!document.querySelector('[data-open-arena=\"true\"]')", 10_000));
  await page.click("[data-open-arena='true']");
  check("CompareArena matrix opens with both candidates", await page.until("document.querySelectorAll('[data-arena-candidate]').length === 2", 10_000));

  // Run verification checks from the Arena UI.
  await page.click("[data-arena-run-check='true']");
  check(
    "verification checks show pass for candidate 1 and fail for candidate 2",
    await poll(async () => {
      const m = await api("GET", `/api/arenas/${arenaId}`);
      const c1 = m.candidates.find((c) => c.thread_id === cand1Id);
      const c2 = m.candidates.find((c) => c.thread_id === cand2Id);
      return c1?.check?.status === "passed" && c2?.check?.status === "failed";
    }, 15_000),
  );

  await page.until(`!document.querySelector('[data-arena-pick="${cand2Id}"]').disabled`);
  // Negative check: picking the conflicting candidate refuses cleanly WITHOUT deleting the losing worktree!
  await page.click(`[data-arena-pick="${cand2Id}"]`);
  check(
    "picking conflicting candidate shows conflict banner and leaves losers untouched",
    await page.until("!!document.querySelector('[data-arena-conflict=\"true\"]')", 10_000) &&
      existsSync(cand1.worktree_path) &&
      existsSync(cand2.worktree_path),
    { cand1Exists: existsSync(cand1.worktree_path), cand2Exists: existsSync(cand2.worktree_path) },
  );

  // Positive check: picking clean candidate 1 merges winner.txt into main repo and cleans up candidate 2's worktree!
  execFileSync("rm", [join(dir, "not-yet-committed.txt")]);
  await page.click(`[data-arena-pick="${cand1Id}"]`);
  check(
    "picking clean winner merges into source repo and cleans up losing worktree",
    await page.until("!!document.querySelector('[data-arena-picked=\"true\"]')", 15_000) &&
      existsSync(join(dir, "winner.txt")) &&
      readFileSync(join(dir, "winner.txt"), "utf8") === "best solution\n" &&
      !existsSync(cand2.worktree_path),
    {
      winnerMerged: existsSync(join(dir, "winner.txt")),
      loserRemoved: !existsSync(cand2.worktree_path),
    },
  );
  const cand2After = await api("GET", `/api/threads/${cand2Id}/state`);
  check("losing thread is archived after winner pick", cand2After.thread.status === "archived", cand2After.thread.status);
  await page.until("!!document.querySelector('[data-toast-action-btn]')");
  await page.ev("document.querySelector('[data-toast-action-btn]').click()");
  check("Undo brings it back with its files", await poll(() => existsSync(join(cand2.worktree_path, "loser.txt")), 15_000));
  check("and out of the archive", await poll(async () => (await api("GET", `/api/threads/${cand2Id}/state`)).thread.status === "active"));
  check("no page errors in Arena flow", page.errors.length === 0, page.errors.join("; "));
  await page.close();
}
