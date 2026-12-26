// Pages that are put to sleep to make room for others, or after NB Code restarts, wake back up on the same session_id
// with their address, viewport and sign-in intact. Pages closed explicitly never come back.
import { existsSync } from "node:fs";
import { createServer } from "node:http";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = {
  projects: 1,
  threads: 1,
  messages: 0,
  env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "2", NB_BROWSER_IDLE_SECS: "1" },
};

export default async function ({ sandbox, check }) {
  const { threads } = sandbox.projects[0];
  let hits = 0;
  const web = createServer((asked, answer) => {
    hits += 1;
    if (asked.url === "/enter") {
      answer.setHeader("set-cookie", "member=yes; Path=/; Max-Age=900").setHeader("content-type", "text/html");
      return answer.end(`<!doctype html><title>Inside</title><h1>Signed in</h1><button id="go">Action</button>`);
    }
    const member = asked.headers.cookie?.includes("member=yes");
    answer.setHeader("content-type", "text/html");
    answer.end(`<!doctype html><title>Page ${asked.url}</title><h1>${member ? "Welcome member" : "Guest"} ${asked.url} (${hits})</h1><button id="btn">Click</button>`);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${sandbox.port + 10}`;
  const mcp = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id });
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  try {
    // 1. Open with include_image: true — returns inline picture + saved path/markdown right away.
    const first = await mcp.call("computer_open", { url: `${base}/enter`, width: 420, height: 700, include_image: true });
    check("computer_open with include_image saves a picture and returns markdown", Boolean(first.data?.path && existsSync(first.data.path) && first.data?.markdown?.includes("![")), first.data);
    const firstId = first.data.session_id;

    // Navigate first page to /home (sets cookie from /enter) and verify computer_act with include_image.
    const moved = await mcp.call("computer_open", { session_id: firstId, url: `${base}/home`, include_image: true });
    check("computer_act/open with include_image returns a fresh picture", Boolean(moved.data?.path && existsSync(moved.data.path) && moved.data?.page_text?.includes("Welcome member")), moved.data);

    // 2. Open two more pages after idle window so the first is put to sleep to make room (cap is 2).
    const second = await mcp.call("computer_open", { url: `${base}/two` });
    check("a second page opens cleanly", Boolean(second.data?.session_id), second.text);
    await sleep(1500);
    const third = await mcp.call("computer_open", { url: `${base}/three` });
    check("a third page opens by putting the idle first page to sleep", Boolean(third.data?.session_id), third.text);

    // Verify first is no longer in the live list, then observe it to wake it back up!
    const live = await sandbox.api("GET", "/api/browser/sessions");
    check("the sleeping page is not counted as live", !live.sessions.some((s) => s.session_id === firstId) && live.sessions.length === 2, live.sessions.map((s) => s.session_id));

    await sleep(1500); // let second/third become evictable when first wakes
    const woke = await mcp.call("computer_observe", { session_id: firstId });
    check(
      "observing a sleeping page wakes it on the same session_id with its address, viewport, sign-in and notice",
      woke.data?.session_id === firstId &&
        woke.data?.url?.endsWith("/home") &&
        woke.data?.viewport_w === 420 &&
        woke.data?.page_text?.includes("Welcome member") &&
        /put to sleep/i.test(woke.data?.notice || ""),
      woke.data,
    );

    // 3. A DOM action (click_index) on a sleeping page wakes it without blindly clicking stale indices.
    await sleep(1500);
    const fourth = await mcp.call("computer_open", { url: `${base}/four` });
    check("opening a fourth page puts the second/older page to sleep", Boolean(fourth.data?.session_id), fourth.text);
    // Find whichever of third/first was slept
    const afterFour = await sandbox.api("GET", "/api/browser/sessions");
    const sleptId = [firstId, second.data.session_id, third.data.session_id].find((id) => !afterFour.sessions.some((s) => s.session_id === id));
    await sleep(1500);
    const clickSlept = await mcp.call("computer_act", { session_id: sleptId, action: "click_index", index: 1 });
    check("clicking a sleeping page wakes it but refuses to click stale elements", clickSlept.failed && /Observe the page/i.test(clickSlept.text), clickSlept.text);
    const obsAfterWake = await mcp.call("computer_observe", { session_id: sleptId });
    check("the woken page is immediately live on the next observe", !obsAfterWake.failed && obsAfterWake.data?.session_id === sleptId, obsAfterWake.data);

    // 4. Negative case: explicitly closing a page forgets it permanently so it never comes back.
    const closed = await mcp.call("computer_close", { session_id: firstId });
    check("explicitly closing a page succeeds", !closed.failed, closed.text);
    const dead = await mcp.call("computer_observe", { session_id: firstId });
    check("an explicitly closed page does not come back", dead.failed && /no open browser session/i.test(dead.text), dead.text);

    // 5. Restarting NB Code: an unclosed page wakes right back up at its last address!
    const keptId = obsAfterWake.data.session_id;
    const keptUrl = obsAfterWake.data.url;
    await sandbox.restart("SIGTERM");
    const afterRestart = await mcp.call("computer_observe", { session_id: keptId });
    check(
      "a page comes back after NB Code restarts",
      !afterRestart.failed && afterRestart.data?.session_id === keptId && afterRestart.data?.url === keptUrl && /restarted/i.test(afterRestart.data?.notice || ""),
      afterRestart.data || afterRestart.text,
    );
  } finally {
    mcp.close();
    web.closeAllConnections();
    web.close();
  }
}
