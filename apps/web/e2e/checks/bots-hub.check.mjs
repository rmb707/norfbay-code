// End-to-end proof for the top-level Bots Command Center (Terry / Grok-Bot / Meta-Muse):
// sidebar entry, global coworker roster, SOUL/HEARTBEAT/MEMORY files on disk, Context Window Shield rollover,
// Active Focus failover + named routines + dynamic self-reminders, bot-to-bot handoffs, and native nb_bot_* MCP tools.
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 2, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const root = `/api/projects/${project.id}`;
  const { api } = sandbox;
  const { thread: master } = await api("POST", `${root}/master/enable`, {});

  // Seed Project Manager + Terry via API so we can test the top-level Bots Command Center across multiple coworkers.
  const mgrRes = await api("POST", `${root}/manager`, {
    action: "configure",
    name: "Project Manager",
    role: "manager",
    avatar: "bot",
    provider_id: "mock",
    model: "mock-1",
    cadence_minutes: 60,
    auto_adopt: true,
    enabled: true,
  });
  const terryRes = await api("POST", `${root}/manager`, {
    action: "create_bot",
    name: "Terry",
    role: "terry",
    avatar: "terry",
    mandate: "Push this project forward continuously without context limits or stalled builds.",
    provider_id: "mock",
    model: "mock-1",
    cadence_minutes: 60,
    auto_adopt: false,
    enabled: true,
  });
  const mgrBotId = mgrRes.bot_id;
  const terryBotId = terryRes.bot_id;
  const terryBot = terryRes.bots.find(b => b.id === terryBotId);

  const page = await chrome.page(sandbox.base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${master.id}`);

  // 1. Open top-level Bots Command Center directly from the left sidebar (never touching Vision & Tracker).
  await page.until("document.querySelector('[data-open-bots]')");
  await page.click("[data-open-bots]");
  check(
    "top-level Bots Command Center opens directly from sidebar with both coworkers and Terry emblem",
    await page.until("!!document.querySelector('[data-bots-hub]') && document.querySelectorAll('.nb-bot-card').length === 2 && !!document.querySelector('.nb-bots-hub .bot-avatar-terry')"),
  );

  // Select Terry in the coworker roster.
  await page.ev(`document.querySelector(".nb-bot-card[data-hub-bot-id='${terryBotId}']").click()`);
  await page.until("document.querySelector('.nb-bots-hero h2')?.textContent.includes('Terry')");

  // 2. Context Window Shield: click "Fresh context" and confirm Context Shield entry logs in Live Activity Feed.
  await page.click("[data-fresh-context]");
  check(
    "Context Window Shield refreshes Terry cleanly and logs in Live Activity Feed",
    await page.until("document.querySelector('.nb-bots-activity')?.textContent.includes('Context Shield refreshed window')"),
  );

  // 3. Brain Files: open Brain Files tab, switch to MEMORY.md, edit and save to disk.
  await page.click("[data-hub-tab='brain']");
  await page.until("!!document.querySelector('[data-brain-file=\"memory\"]')");
  await page.click("[data-brain-file='memory']");
  await page.until("document.querySelector('textarea[name=brain_content]')?.value.includes('MEMORY.md')");
  await page.ev(`(() => {
    const ta = document.querySelector('textarea[name=brain_content]');
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    setter.call(ta, ta.value + '\\n- Cluster BLD RTX 3080 Ti verified green.\\n');
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await page.click("[data-save-brain]");
  check(
    "Brain Files editor saves MEMORY.md to disk",
    await page.until("document.querySelector('.nb-bots-notice')?.textContent.includes('Saved MEMORY.md')"),
  );

  // 4. Autonomy, Routines & Failover tab: save failover + shield, add named routine + self-reminder.
  await page.click("[data-hub-tab='autonomy']");
  await page.until("!!document.querySelector('[data-save-autonomy]')");
  await page.ev(`(() => {
    const set = (sel, val) => {
      const el = document.querySelector(sel);
      const proto = el.tagName === 'SELECT' ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, val);
      el.dispatchEvent(new Event(el.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
    };
    set('select[name=rollover_pct]', '50');
    set('input[name=routine_name]', 'Hourly Build & Disk Sweep');
    set('input[name=routine_prompt]', 'Audit cluster disk headroom and unblock errored lanes.');
    set('input[name=reminder_note]', 'Re-check PR #850 build status');
  })()`);
  await page.click("[data-save-autonomy]");
  await page.until("document.querySelector('.nb-bots-hero')?.textContent.includes('Shield 50%')");
  await page.click("[data-add-routine]");
  await page.until("document.body.textContent.includes('Hourly Build & Disk Sweep')");
  await page.click("[data-add-reminder]");
  check(
    "Autonomy tab saves Context Shield 50%, named routine, and self-reminder",
    await page.until("document.body.textContent.includes('Re-check PR #850 build status')"),
  );

  // 5. Bot-to-Bot Handoff from Terry to Project Manager via Activity tab UI.
  await page.click("[data-hub-tab='activity']");
  await page.until("!!document.querySelector('input[name=handoff_message]')");
  await page.ev(`(() => {
    const inp = document.querySelector('input[name=handoff_message]');
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(inp, 'BLD disk is green; assign next open task.');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await page.ev("document.querySelector('.nb-bots-handoff-bar button[type=submit]').click()");
  const handoffDelivered = await poll(() => {
    return sandbox.model.requests.some(r => {
      const txt = JSON.stringify(r.messages ?? []);
      return txt.includes("Bot-to-Bot Handoff from **Terry**") && txt.includes("BLD disk is green");
    });
  }, 15000);
  check("Bot-to-bot handoff wakes peer bot and logs in Activity Feed", handoffDelivered && (await page.until("document.querySelector('.nb-bots-activity')?.textContent.includes('Handed off to Project Manager')")));

  // 6. Native MCP tools (`nb_bot_memory`, `nb_bot_remind`, `nb_bot_handoff`) from Terry's thread + negative check from non-bot thread.
  const terryMcp = connect(daemon(), ["mcp-stdio"], {
    NB_CODE_URL: sandbox.base,
    NB_CODE_HOME: sandbox.home,
    NB_CODE_THREAD_ID: terryBot.thread_id,
    HOME: sandbox.home,
  });
  try {
    await terryMcp.request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "check", version: "1" } });
    const memAppend = await terryMcp.call("nb_bot_memory", { action: "append", note: "Verified zero stale worktrees on RMB-4" });
    const remCall = await terryMcp.call("nb_bot_remind", { in_minutes: 30, note: "Check Reachforthesky M2B pad renders" });
    const memRead = await terryMcp.call("nb_bot_memory", { action: "read" });
    check(
      "Terry native MCP tools (nb_bot_memory, nb_bot_remind) persist durable memory and self-reminders",
      !memAppend.failed &&
        !remCall.failed &&
        !memRead.failed &&
        String(memRead.data?.brain?.memory ?? "").includes("Verified zero stale worktrees on RMB-4") &&
        Array.isArray(memRead.data?.reminders) &&
        memRead.data.reminders.some(r => String(r.note).includes("M2B pad renders")),
      JSON.stringify({ memAppend, remCall }),
    );
  } finally {
    terryMcp.close();
  }

  // Negative check: a regular non-bot thread cannot mutate bot brain files via nb_bot_memory.
  const workerMcp = connect(daemon(), ["mcp-stdio"], {
    NB_CODE_URL: sandbox.base,
    NB_CODE_HOME: sandbox.home,
    NB_CODE_THREAD_ID: threads[0].id,
    HOME: sandbox.home,
  });
  try {
    await workerMcp.request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "check", version: "1" } });
    const refused = await workerMcp.call("nb_bot_memory", { action: "append", note: "Should be refused" });
    check("non-bot thread is refused nb_bot_memory (403)", refused.failed);
  } finally {
    workerMcp.close();
  }

  // Verify Manager Bot also received the handoff entry in its own brain activity log.
  const mgrBrain = await api("GET", `/api/bots/${mgrBotId}/brain`);
  check("Manager bot Activity Feed records incoming handoff from Terry", mgrBrain.activity.some(a => a.kind === "handoff" && a.title.includes("Terry")));

  if (process.env.BOTS_HUB_CAPTURE) {
    await page.shot(process.env.BOTS_HUB_CAPTURE);
  }

  check("no desktop errors", page.errors.length === 0, page.errors.join("; "));
  await page.close();

  // Phone responsive check (open mobile nav drawer via [data-show-sidebar-btn] then click Bots).
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(`/?project=${project.id}&thread=${master.id}`);
  await phone.until("document.querySelector('[data-show-sidebar-btn]')");
  await phone.click("[data-show-sidebar-btn]");
  await phone.until("document.querySelector('[data-open-bots]')");
  await phone.click("[data-open-bots]");
  await phone.until("!!document.querySelector('[data-bots-hub]')");
  check("phone Bots Command Center has no horizontal overflow", await phone.ev("document.querySelector('.nb-bots-hub').scrollWidth <= document.querySelector('.nb-bots-hub').clientWidth + 1"));
  check("no phone errors", phone.errors.length === 0, phone.errors.join("; "));
  await phone.close();
}
