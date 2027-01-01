// The phone gets the whole project list. The conversation must stay readable while a request is pending.
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 30, messages: 4 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const thread = threads[0], command = "rm -r build/tiles\nnpm run build:tiles -- --offline";
  const title = "Dark mode for the timer screen";
  await sandbox.api("PATCH", `/api/threads/${thread.id}`, { title });
  await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: `[[tool run_shell ${JSON.stringify({ command })}]]` });
  const pending = async () => (await sandbox.api("GET", "/api/approvals")).approvals.find(a => a.thread_id === thread.id);
  check("the shell call needs a real decision", await poll(pending));
  const request = await pending();
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"));
  db.exec("PRAGMA busy_timeout=5000");
  db.prepare("UPDATE threads SET updated_at = ? WHERE id = ?").run(new Date(Date.now() - 2 * 3600_000).toISOString(), thread.id);
  db.close();
  await sandbox.restart("SIGTERM");

  const phone = await chrome.page(sandbox.base, "phone");
  await phone.send("Emulation.setSafeAreaInsetsOverride", { insets: { top: 59, bottom: 34 } });
  const at = `/?project=${project.id}&thread=${thread.id}`;
  await phone.goto(at);
  const decision = "document.querySelector('[data-inline-approval-card]')";
  const scroller = "document.querySelector('[data-timeline-scroll]')";
  await phone.until(decision);
  await phone.settled();
  check("thread and project both fit in the header", await phone.ev(`(() => {
    const t = document.querySelector('[data-header-thread-title]');
    return t?.innerText === ${JSON.stringify(title)} && t.scrollWidth <= t.clientWidth && t.scrollHeight <= t.clientHeight + 1
      && document.querySelector("header").innerText.includes(${JSON.stringify(project.title)});
  })()`));
  check("the exact command is visible before approval", await phone.ev(`${decision}.querySelector('code')?.textContent === ${JSON.stringify(command)}`));
  check("line breaks and the whole reason survive", await phone.ev(`(() => {
    const card = ${decision}, code = card.querySelector("code");
    return code && getComputedStyle(code).whiteSpace === "pre-wrap" && code.scrollWidth <= code.clientWidth &&
      card.innerText.includes(${JSON.stringify(request.reason.split("because ").at(-1))});
  })()`));
  const position = `(() => {
    const rect = s => document.querySelector(s).getBoundingClientRect();
    const box = rect('[data-composer-shell]'), card = rect('[data-inline-approval-card]');
    return card.top >= rect('[data-timeline-scroll]').bottom && card.bottom <= box.top &&
      box.bottom <= innerHeight - 34 && card.height >= 44 && card.width <= innerWidth && card.top;
  })()`;
  const before = await phone.ev(position);
  await phone.ev(`${scroller}.scrollTop = 0`);
  await phone.settled();
  const after = await phone.ev(position);
  check("the decision stays reachable without covering a message", before > 0 && before === after, { before, after });
  await phone.click("[data-jump-bottom]");
  await phone.settled();
  check("Latest brings the reply back above the decision", await phone.ev(`${scroller}.scrollHeight - ${scroller}.scrollTop - ${scroller}.clientHeight <= 1`));
  await phone.click("[data-show-sidebar-btn]");
  await phone.settled();
  check("the phone shows projects edge to edge", await phone.ev("document.querySelector('[data-drawer=nav]').offsetWidth === innerWidth"));
  check("the project names the state that needs the owner", await phone.ev("document.querySelector('[data-project-attention-badge]')?.innerText.includes('Needs approval')"));
  check("the approval state precedes the age on the right", await phone.ev(`(() => {
    const row = document.querySelector('[data-thread-id="${thread.id}"]');
    const main = row.querySelector("[data-nav-row]"), time = row.querySelector("time");
    return main.innerText.includes("Needs approval") && time.innerText === "2h" &&
      time.offsetWidth > 0 && main.getBoundingClientRect().right <= time.getBoundingClientRect().left;
  })()`));
  await phone.click("[data-find-project]");
  await phone.type("Thread 24");
  const other = threads.find(t => t.title.startsWith("Thread 24 "));
  const row = `[data-thread-id="${other.id}"] [data-nav-row]`;
  check("a thread among thirty can be found", await phone.until(`document.querySelector('${row}')?.offsetHeight >= 44`));
  check("a search result also shows when it changed", await phone.ev(`document.querySelector('[data-thread-id="${other.id}"] time')?.offsetWidth > 0`));
  await phone.click(row);
  check("selecting it opens the thread and leaves its neighbor's approval alone", await phone.until(`location.search.includes('${other.id}') && !${decision}`));
  await phone.goto(at);
  await phone.click(".nb-composer-input");
  // The demo banner and software keyboard leave 400 points on the larger iPhone.
  await phone.send("Emulation.setSafeAreaInsetsOverride", { insets: {} });
  await phone.send("Emulation.setDeviceMetricsOverride", { width: 440, height: 400, mobile: true, deviceScaleFactor: 2 });
  await phone.settled();
  check("the controls fit above the keyboard while the approval is readable", await phone.ev(`(() => {
    const panel = document.querySelector("[data-inline-approvals]");
    return panel.clientHeight > 0 && panel.scrollWidth <= panel.clientWidth &&
      document.querySelector("[data-composer-shell]").getBoundingClientRect().bottom <= innerHeight;
  })()`));
  await phone.click("[data-deny-approval]");
  await phone.send("Emulation.setSafeAreaInsetsOverride", { insets: { top: 59, bottom: 34 } });
  await phone.send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, mobile: true, deviceScaleFactor: 2 });
  const saved = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"));
  try {
    const state = saved.prepare("SELECT status FROM approvals WHERE id=?");
    check("the first tap on Deny with the keyboard up reaches the computer", await poll(() => state.get(request.id)?.status === "denied"));
  } finally {
    saved.close();
  }
  check("the card goes away", await phone.until(`!${decision}`));
  await sandbox.api("PATCH", `/api/threads/${thread.id}`, { mode: "lead" });
  await phone.goto(at);
  await phone.ev("document.documentElement.style.setProperty('--nb-reading', '1.25')");
  for (const width of [390, 320]) {
    await phone.send("Emulation.setDeviceMetricsOverride", { width, height: 844, mobile: true, deviceScaleFactor: 2 });
    await phone.until("document.querySelector('[data-feed]') && document.querySelector('[data-composer-diff-strip]')");
    await phone.settled();
    check(`${width}: the feed controls and Review have room or wrap`, await phone.ev(`(() => {
      const feed = document.querySelector('[data-feed]').getBoundingClientRect();
      const review = document.querySelector('[data-composer-diff-strip]').getBoundingClientRect();
      return (feed.bottom <= review.top || feed.right + 12 <= review.left) && review.right <= innerWidth;
    })()`));
  }
  await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: "[[slow]] [[long]] Check the map." });
  check("a working thread can be stopped", await phone.until("document.querySelector('[data-stop-turn-btn]')"));
  await phone.click("[data-stop-turn-btn]");
  const notice = "document.querySelector('[data-hud-toast]')";
  check("Stopped sits above the title and feed controls", await phone.until(`(() => {
    const message = ${notice};
    return message?.innerText.includes("Stopped") && ["header", "[data-phone-context]"].every(
      s => message.getBoundingClientRect().bottom <= document.querySelector(s).getBoundingClientRect().top);
  })()`));
  await phone.click("[data-hud-toast] [aria-label=Dismiss]");
  check("dismissing the notice gives the room back", await phone.until(`!${notice} && document.querySelector("header").getBoundingClientRect().top === 59`));
  const desktop = await chrome.page(sandbox.base);
  await desktop.send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 1, mobile: false });
  await desktop.goto(at);
  check("a desktop window of the same width keeps the desktop controls", await desktop.ev("!document.querySelector('[data-phone-header]') && !!document.querySelector('[data-topbar-sidepanel-btn]')"));
  check("no browser errors", !phone.errors.length && !desktop.errors.length, [...phone.errors, ...desktop.errors]);
}
