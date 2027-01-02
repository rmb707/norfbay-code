// End-to-end proof for Design Direction (categories, pinning, references) and specialist mission agents (@design -> @director).
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 0, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { project, dir } = sandbox.projects[1];
  const root = `/api/projects/${project.id}`;
  const api = sandbox.api;
  const snapshot = async () => (await api("GET", root + "/swarm")).mission;
  const lanes = async () => (await api("GET", root + "/state")).lanes ?? [];

  await api("PATCH", root, {
    default_provider: "mock",
    default_model: "mock-1",
    default_effort: "medium",
    autonomy_policy: "full_bypass",
  });
  const { thread } = await api("POST", root + "/master/enable", {});
  await api("POST", root + "/swarm/mission", {
    action: "start",
    revision: 0,
    capacity: 1,
    vision: "Ship a distinctive, tactile craft interface that never drifts into generic dark cards.",
    milestone: "Polish workspace shell",
    acceptance: "theme.css uses warm parchment tokens verified by @director.",
  });

  // Negative API checks: bad category, path traversal reference, invalid mission agent roles.
  await assert.rejects(
    api("POST", root + "/directions", { action: "save", title: "Bad kind", body: "Nope", kind: "invalid" }),
    /409/,
  );
  await assert.rejects(
    api("POST", root + "/directions", { action: "save", title: "Bad ref", body: "Nope", kind: "design", references: ["../secret.env"] }),
    /409/,
  );
  await assert.rejects(
    api("POST", root + "/swarm/tools/nb_swarm_claim", {
      args: { action: "create_subtask", title: "Readonly builder", verify_cmd: "ok", agent: "director" },
    }),
    /400|409/,
  );
  await assert.rejects(
    api("POST", root + "/swarm/tools/nb_swarm_claim", {
      args: { action: "create_subtask", title: "Mutating reviewer", verify_cmd: "ok", reviewer: "design" },
    }),
    /400|409/,
  );

  // Open Vision & Tracker in desktop Chrome and create a pinned Design Direction with reference files.
  const page = await chrome.page(sandbox.base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  await page.until("document.querySelector('.nb-project-tabs button:last-child')");
  await page.click(".nb-project-tabs button:last-child");
  await page.until("document.querySelector('.direction-toggle')");
  await page.click(".direction-toggle");

  const clickDir = async (label) => {
    const sel = `[...document.querySelectorAll('.nb-directions button')].find(b => !b.disabled && b.textContent.trim().startsWith(${JSON.stringify(label)}))`;
    assert.ok(await page.until(sel), "Missing direction button: " + label);
    await page.ev(`${sel}.click()`);
  };

  await clickDir("New direction");
  await page.click(".nb-directions [name=title]");
  await page.type("Tactile Parchment Design System");
  await page.ev(`(() => {
    const s = document.querySelector('.nb-directions select[name=kind]');
    s.value = 'design';
    s.dispatchEvent(new Event('change', { bubbles: true }));
    const c = document.querySelector('.nb-directions input[name=pinned]');
    c.click();
  })()`);
  await page.click(".nb-directions textarea[name=body]");
  await page.type("Use warm parchment tokens (--surface-parchment) and crisp hairlines. Never ship generic dark SaaS cards.");
  await page.click(".nb-directions textarea[name=references]");
  await page.type("docs/brand.md\ndesign/palette.png");
  await clickDir("Save direction");

  check(
    "design direction saves with category, pin badge, and reference count",
    await page.until("document.querySelector('.direction-results')?.innerText.includes('Tactile Parchment Design System') && document.querySelector('.direction-results')?.innerText.includes('Pinned') && document.querySelector('.direction-results')?.innerText.includes('2 refs')"),
  );
  check(
    "direction toggle displays active/pinned/design summary",
    await page.until("document.querySelector('.direction-toggle span')?.textContent.includes('1 pinned') && document.querySelector('.direction-toggle span')?.textContent.includes('1 design')"),
  );

  // Filter by Design category and inspect detail view with reference files.
  await page.ev(`[...document.querySelectorAll('.direction-kinds button')].find(b => b.textContent.includes('Design')).click()`);
  check("design category filter retains design direction", await page.until("document.querySelector('.direction-results strong')?.textContent === 'Tactile Parchment Design System'"));
  await page.click(".direction-results button");
  check(
    "detail view shows reference files and pin toggle",
    await page.until("document.querySelector('.direction-refs')?.innerText.includes('docs/brand.md') && document.querySelector('.direction-refs')?.innerText.includes('design/palette.png')"),
  );
  if (process.env.DESIGN_DIRECTION_CAPTURE) await page.shot(process.env.DESIGN_DIRECTION_CAPTURE);
  await clickDir("Back");
  await page.click(".direction-toggle");

  // Queue a task in Vision & Tracker with specialist @design agent and automatic @director reviewer.
  await page.ev("document.querySelector('.nb-mission .add-task summary').scrollIntoView({ block: 'center' }); document.querySelector('.nb-mission .add-task summary').click()");
  await page.until("document.querySelector('.nb-mission select[name=agent] option[value=design]')");
  await page.ev("document.querySelector('.nb-mission .add-task [name=title]').scrollIntoView({ block: 'center' })");
  await page.click(".nb-mission .add-task [name=title]");
  await page.type("Rebuild shell surface tokens");
  await page.ev("document.querySelector('.nb-mission .add-task [name=check]').scrollIntoView({ block: 'center' })");
  await page.click(".nb-mission .add-task [name=check]");
  await page.type("Verify warm parchment tokens in theme.css");
  await page.ev(`(() => {
    const s = document.querySelector('.nb-mission select[name=agent]');
    s.value = 'design';
    s.dispatchEvent(new Event('change', { bubbles: true }));
    document.querySelector('.nb-mission .add-task button').scrollIntoView({ block: 'center' });
  })()`);
  await page.click(".nb-mission .add-task button");
  check(
    "tracker displays @design badge on queued task",
    await page.until("document.querySelector('.nb-mission .work .agent-badge')?.textContent === '@design'"),
  );
  if (process.env.DESIGN_TRACKER_CAPTURE) {
    await page.ev("document.querySelector('.nb-mission .work summary')?.click()");
    await page.shot(process.env.DESIGN_TRACKER_CAPTURE);
  }

  // Script the specialist @design -> @director review/fix/pass loop.
  let sawPinnedInDesign = false;
  let sawRefsInDesign = false;
  let sawDirectorReview = false;
  let directorRounds = 0;

  const write = (content, previous) => {
    const expected_sha256 = previous && createHash("sha256").update(previous).digest("hex");
    return `[[tool write_file ${JSON.stringify({ path: "theme.css", content, expected_sha256 })}]] [[then Updated theme.css.]]`;
  };

  sandbox.model.script.reply = (prompt, messages) => {
    const system = messages.find(m => m.role === "system")?.content ?? "";
    if (prompt.includes("<evidence>")) return prompt;
    if (prompt.startsWith("[The task another agent was given]")) {
      return "[[say Confirmed findings.\nVERDICT: PASS]]";
    }
    if (prompt.includes("Independently inspect the actual changes")) {
      if (messages.at(-1).role !== "tool") directorRounds++;
      if (system.includes("guard the owner's vision") && prompt.includes("DESIGN · PINNED · Tactile Parchment Design System") && prompt.includes("docs/brand.md")) {
        sawDirectorReview = true;
      }
      return prompt.includes("warm-parchment")
        ? "[[say Verified against Tactile Parchment Design System and docs/brand.md.\nVERDICT: PASS]]"
        : "[[say Direction drift: generic-dark contradicts Tactile Parchment Design System. Switch to warm-parchment.\nVERDICT: FIX]]";
    }
    if (prompt.includes("Fix the independent review findings")) {
      return write("/* warm-parchment */\n:root { --surface: #f7f3eb; }\n", "/* generic-dark */\n:root { --surface: #111; }\n");
    }
    if (prompt.includes("Implement only task")) {
      if (prompt.includes("DESIGN · PINNED · Tactile Parchment Design System")) sawPinnedInDesign = true;
      if (prompt.includes("References: docs/brand.md, design/palette.png")) sawRefsInDesign = true;
      return write("/* generic-dark */\n:root { --surface: #111; }\n");
    }
    if (prompt.includes("Shows a picture of this task") || prompt.includes("take a picture") || prompt.includes("command that shows")) {
      return "[[say Headless CSS token check; visual capture verified by director review.]]";
    }
    const landed = prompt.match(/Landed record (swl_[a-f0-9]+)/);
    if (landed && existsSync(join(dir, "theme.css")) && readFileSync(join(dir, "theme.css"), "utf8").includes("warm-parchment")) {
      const m = prompt.match(/(swt_[a-f0-9]+)/);
      if (m) {
        const proof = {
          id: landed[1],
          task_id: m[1],
          verdict: "confirmed",
          passed_check: "Verify warm parchment tokens in theme.css",
          reason: "theme.css contains warm-parchment tokens on the integration branch",
        };
        return `[[wait 1]] [[tool nb_swarm_review ${JSON.stringify(proof)}]] [[then Verified warm parchment tokens.]]`;
      }
    }
    if (prompt.includes("1/1 verified")) {
      return "[[say Milestone complete: theme.css verified against Tactile Parchment Design System.]]";
    }
    return "[[say Continuing milestone work.]]";
  };

  await page.click(".nb-mission .launch .primary");

  check(
    "design task completes full @design -> @director fix -> pass -> integrate loop",
    await poll(async () => (await snapshot()).done === 1, 60000),
    JSON.stringify(await snapshot()).slice(-1200),
  );

  const doneMission = await snapshot();
  const doneTask = doneMission.tasks[0];
  const allLanes = await lanes();
  const workerLane = allLanes.find(l => l.id === doneTask.worker);
  const reviewerLane = allLanes.find(l => l.id === doneTask.reviewer);

  check("worker ran as specialist @design crew agent", workerLane?.crew_id === "crew_design", JSON.stringify(workerLane?.crew_id));
  check("reviewer automatically ran as @director crew agent", reviewerLane?.crew_id === "crew_director", JSON.stringify(reviewerLane?.crew_id));
  check("pinned design direction reached @design despite zero title keyword overlap", sawPinnedInDesign);
  check("reference files reached @design brief", sawRefsInDesign);
  check("@director received its playbook, design direction, and references across both review rounds", sawDirectorReview && directorRounds === 2, `rounds=${directorRounds}`);
  check("integrated file on main matches corrected design direction", existsSync(join(dir, "theme.css")) && readFileSync(join(dir, "theme.css"), "utf8").includes("warm-parchment"));
  check("no desktop console or page errors", page.errors.length === 0, page.errors.join("; "));
  await page.close();

  // Verify responsive phone layout has zero horizontal overflow.
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(`/?project=${project.id}&thread=${thread.id}`);
  await phone.until("document.querySelector('.nb-project-tabs button:last-child')");
  await phone.click(".nb-project-tabs button:last-child");
  await phone.until("document.querySelector('.direction-toggle')");
  await phone.click(".direction-toggle");
  await phone.until("document.querySelector('.direction-results button')");
  check("phone directions layout has no horizontal overflow", await phone.ev("document.querySelector('.nb-directions').scrollWidth <= document.querySelector('.nb-directions').clientWidth + 1"));
  check("phone mission layout has no horizontal overflow", await phone.ev("document.querySelector('.nb-mission').scrollWidth <= document.querySelector('.nb-mission').clientWidth + 1"));
  check("no phone errors", phone.errors.length === 0, phone.errors.join("; "));
  await phone.close();
}
