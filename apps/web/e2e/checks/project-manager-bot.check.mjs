// End-to-end proof for the dedicated Project Manager Bot: adoption, auto-adoption, live Project Manager Pulse,
// project-wide nb_thread_tree(scope: "project"), pause/resume, and owner-only configuration boundaries.
import assert from "node:assert/strict";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 2, threads: 2, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const [{ project, threads }, foreign] = sandbox.projects;
  const root = `/api/projects/${project.id}`;
  const { api } = sandbox;
  const { thread: master } = await api("POST", `${root}/master/enable`, {});

  // Add a pinned Design Direction + active Vision milestone so the Manager Bot receives full project context.
  await api("POST", `${root}/directions`, {
    action: "save",
    title: "Visual Craft Anchor",
    body: "Keep warm parchment surfaces and never ship generic dark cards.",
    kind: "design",
    pinned: true,
    references: ["docs/brand.md"],
  });
  await api("POST", `${root}/swarm/mission`, {
    action: "start",
    revision: 0,
    capacity: 2,
    vision: "Coordinate all project threads around one cohesive vision.",
    milestone: "Ship coordinated release",
    acceptance: "All threads aligned and verified.",
  });

  // Open Vision & Tracker in Chrome and enable the Project Manager Bot via the real UI.
  const page = await chrome.page(sandbox.base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${master.id}`);
  await page.until("document.querySelector('.nb-project-tabs button:last-child')");
  await page.click(".nb-project-tabs button:last-child");
  await page.until("document.querySelector('.nb-manager .direction-toggle')");
  await page.click(".nb-manager .direction-toggle");
  await page.until("document.querySelector('.nb-manager select[name=provider_id] option[value=mock]')");
  await page.ev(`(() => {
    const p = document.querySelector('.nb-manager select[name=provider_id]');
    p.value = 'mock';
    p.dispatchEvent(new Event('change', { bubbles: true }));
  })()`);
  await page.until("document.querySelector('.nb-manager select[name=model]')?.value === 'mock-1'");
  await page.click(".nb-manager button.save");

  check(
    "enabling project manager adopts existing standalone threads without touching master or foreign projects",
    await page.until("document.querySelector('.nb-manager .direction-toggle span')?.textContent.includes('Active') && document.querySelector('.nb-manager .direction-toggle span')?.textContent.includes('2 managed')"),
  );

  const initial = await api("GET", `${root}/manager`);
  const mgrThreadId = initial.manager?.thread_id;
  check("manager thread created in lead mode with 2 managed and 0 unmanaged threads", !!mgrThreadId && initial.managed_count === 2 && initial.unled_count === 0);

  // Verify foreign project threads were not touched.
  const foreignState = await api("GET", `/api/threads/${foreign.threads[0].id}/state`);
  check("foreign project thread remains untouched", foreignState.thread.led_by == null);

  // Create a 3rd standalone thread in this project; auto-adopt should immediately attach it to the Manager Bot.
  const { thread: third } = await api("POST", `${root}/threads`, { title: "Shader polish pass" });
  check("new standalone thread is auto-adopted by the active Project Manager Bot", third.led_by === mgrThreadId, JSON.stringify(third.led_by));

  // Click "Check in now" and verify the Manager Bot receives the live Project Manager Pulse + Design Direction.
  await page.ev("document.querySelector('.nb-manager button.save').scrollIntoView({ block: 'center' })");
  await page.ev(`[...document.querySelectorAll('.nb-manager button')].find(b => b.textContent.includes('Check in now')).click()`);

  const heardPulse = await poll(() => {
    return sandbox.model.requests.some(r => {
      const text = JSON.stringify(r.messages ?? []);
      return (
        text.includes("## Project Manager Pulse") &&
        text.includes("Shader polish pass") &&
        text.includes(threads[0].id) &&
        text.includes("Visual Craft Anchor") &&
        text.includes("Ship coordinated release")
      );
    });
  }, 15000);
  check("manager check-in receives live Project Manager Pulse with all project threads, direction, and milestone", heardPulse);

  if (process.env.PROJECT_MANAGER_CAPTURE) {
    await page.ev("document.querySelector('.nb-board-view')?.scrollTo({ top: 0 })");
    await page.shot(process.env.PROJECT_MANAGER_CAPTURE);
  }
  if (process.env.PROJECT_MANAGER_LIGHT_CAPTURE) {
    await page.ev("document.querySelector('.nb-board-view')?.scrollTo({ top: 0 }); document.documentElement.setAttribute('data-theme', 'light')");
    await page.shot(process.env.PROJECT_MANAGER_LIGHT_CAPTURE);
    await page.ev("document.documentElement.setAttribute('data-theme', 'obsidian')");
  }

  // Test nb_thread_tree with scope: "project" from Master (which sees Manager + managed threads in other_threads).
  const mcp = connect(daemon(), ["mcp-stdio"], {
    NB_CODE_URL: sandbox.base,
    NB_CODE_HOME: sandbox.home,
    NB_CODE_THREAD_ID: master.id,
    HOME: sandbox.home,
  });
  try {
    await mcp.request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "check", version: "1" } });
    const projTree = await mcp.call("nb_thread_tree", { scope: "project" });
    check(
      "nb_thread_tree scope=project returns other project threads and project_pulse",
      !projTree.failed &&
        Array.isArray(projTree.data?.other_threads) &&
        projTree.data.other_threads.some(t => t.thread_id === third.id) &&
        projTree.data?.project_pulse?.manager_thread_id === mgrThreadId &&
        projTree.data?.project_pulse?.pinned_directions === 1,
      JSON.stringify(projTree.data?.project_pulse),
    );
  } finally {
    mcp.close();
  }

  // Negative check: an agent from another project cannot inspect this project's threads via scope=project.
  const foreignMcp = connect(daemon(), ["mcp-stdio"], {
    NB_CODE_URL: sandbox.base,
    NB_CODE_HOME: sandbox.home,
    NB_CODE_THREAD_ID: foreign.threads[0].id,
    HOME: sandbox.home,
  });
  try {
    await foreignMcp.request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "check", version: "1" } });
    const denied = await foreignMcp.call("nb_thread_tree", { thread_id: master.id, scope: "project" });
    check("foreign project agent is refused nb_thread_tree scope=project", denied.failed);
  } finally {
    foreignMcp.close();
  }

  // Negative checks: pausing blocks check-in (409) and stops auto-adoption of newly created threads.
  await api("POST", `${root}/manager`, { action: "pause" });
  await assert.rejects(api("POST", `${root}/manager`, { action: "check_in" }), /409/);
  const { thread: fourth } = await api("POST", `${root}/threads`, { title: "Standalone while paused" });
  check("paused manager does not auto-adopt new standalone threads", fourth.led_by == null);

  // Resuming + adopt_all picks up the 4th thread cleanly.
  const resumed = await api("POST", `${root}/manager`, { action: "resume" });
  check("resuming manager re-adopts unmanaged threads", resumed.managed_count === 4 && resumed.unled_count === 0, JSON.stringify(resumed.managed_count));

  // Multi-bot expansion: add Terry (Batman Beyond steward) and Visual Director to the same project.
  const withTerry = await api("POST", `${root}/manager`, {
    action: "create_bot",
    name: "Terry",
    role: "terry",
    avatar: "terry",
    mandate: "Watch cluster hosts, disk space, and quick local fixes.",
    provider_id: "mock",
    model: "mock-1",
    cadence_minutes: 60,
    auto_adopt: false,
    enabled: true,
  });
  const terryId = withTerry.bot_id;
  const terryBot = withTerry.bots?.find(b => b.id === terryId);
  check("adding Terry creates a second independent bot without being adopted by Manager", !!terryBot && withTerry.bot_count === 2 && withTerry.managed_count === 4 && withTerry.unled_count === 0);

  const withDirector = await api("POST", `${root}/manager`, {
    action: "create_bot",
    name: "Visual Director",
    role: "director",
    avatar: "director",
    mandate: "Enforce visual fidelity and before/after renders.",
    provider_id: "mock",
    model: "mock-1",
    cadence_minutes: 0,
    auto_adopt: false,
    enabled: true,
  });
  const directorId = withDirector.bot_id;
  const directorBot = withDirector.bots?.find(b => b.id === directorId);
  check("project supports unlimited named bots (3 active bots in roster)", withDirector.bot_count === 3 && withDirector.active_bot_count === 3);

  // Terry-style standing memory fact + thread reassignment + negative peer-nesting check.
  await api("POST", `${root}/manager`, { action: "remember", bot_id: terryId, key: "gpu_host", value: "BLD RTX 3080 Ti" });
  const assigned = await api("POST", `${root}/manager`, { action: "assign_thread", bot_id: terryId, thread_id: fourth.id });
  check("can reassign a project thread to Terry cleanly", assigned.threads.some(t => t.id === fourth.id && t.bot_id === terryId));
  await assert.rejects(api("POST", `${root}/manager`, { action: "assign_thread", bot_id: terryId, thread_id: directorBot.thread_id }), /400/);

  // Check in Terry and confirm Terry receives its own role, mandate, standing fact, and peer bots in Pulse.
  await api("POST", `${root}/manager`, { action: "check_in", bot_id: terryId, note: "Audit host disk headroom" });
  const terryHeard = await poll(() => {
    return sandbox.model.requests.some(r => {
      const text = JSON.stringify(r.messages ?? []);
      return (
        text.includes("You are **Terry**") &&
        text.includes("gpu_host: BLD RTX 3080 Ti") &&
        text.includes("Peer project bots:") &&
        text.includes("Visual Director")
      );
    });
  }, 15000);
  check("Terry check-in injects role, standing memory fact, and peer bots into Pulse", terryHeard);

  // UI renders all 3 bots in the roster including Terry's crimson emblem.
  check(
    "Command Deck bot roster renders all 3 bots and Terry emblem",
    await page.until("document.querySelectorAll('.nb-manager .bot-row').length === 3 && !!document.querySelector('.nb-manager .bot-avatar-terry')"),
  );

  // Removing Visual Director preserves remaining bots and threads (4 worker threads + 1 master = 5).
  const afterDelete = await api("POST", `${root}/manager`, { action: "delete_bot", bot_id: directorId });
  check("removing a bot keeps remaining bots and threads intact", afterDelete.bot_count === 2 && afterDelete.total_threads === 5 && afterDelete.managed_count === 4, JSON.stringify({ bots: afterDelete.bot_count, total: afterDelete.total_threads, managed: afterDelete.managed_count }));

  check("no desktop errors", page.errors.length === 0, page.errors.join("; "));
  await page.close();

  // Phone responsive check.
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(`/?project=${project.id}&thread=${master.id}`);
  await phone.until("document.querySelector('.nb-project-tabs button:last-child')");
  await phone.click(".nb-project-tabs button:last-child");
  await phone.until("document.querySelector('.nb-manager .direction-toggle')");
  await phone.click(".nb-manager .direction-toggle");
  await phone.until("document.querySelector('.nb-manager button.save')");
  check("phone manager card has no horizontal overflow", await phone.ev("document.querySelector('.nb-manager').scrollWidth <= document.querySelector('.nb-manager').clientWidth + 1"));
  if (process.env.PROJECT_MANAGER_PHONE_CAPTURE) {
    await phone.shot(process.env.PROJECT_MANAGER_PHONE_CAPTURE);
  }
  check("no phone errors", phone.errors.length === 0, phone.errors.join("; "));
  await phone.close();
}
