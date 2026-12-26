import { join } from "node:path";
import { connect } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

// A chat the person stopped stays stopped, also after a restart. What an agent sends there waits where they see it.
export const options = { projects: 1, threads: 2, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { threads: [thread, other], project } = sandbox.projects[0];
  const state = () => sandbox.api("GET", `/api/threads/${thread.id}/state`);
  const page = await chrome.page(sandbox.base);
  const open = () => page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const chat = "document.querySelector('[data-timeline-scroll]').innerText";
  const stop = "document.querySelector('[data-stop-turn-btn]')";
  const waiting = "document.querySelector('[data-queued-tray]')";
  const say = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.key("Enter"); };
  const shot = async (name) => process.env.E2E_SHOTS && page.shot(join(process.env.E2E_SHOTS, `${name}.jpg`));
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: other.id });

  await open();
  await say("[[slow]] [[long]] Build the checkout");
  await page.until(stop);
  await page.click("[data-stop-turn-btn]");
  check("stop ends the reply", await page.until(`!${stop}`));

  const sent = await agent.call("nb_thread_send", { thread_id: thread.id, content: "The tests moved to qa." });
  check("an agent that writes there hears that it waits", !sent.failed && sent.data.note === "stopped by the person, message kept" && !sent.data.started, sent.text);
  await agent.call("nb_thread_send", { thread_id: thread.id, content: "The header is blue now.", when_busy: "steer" });
  const shows = `${waiting}?.innerText.includes("The tests moved to qa.") && ${waiting}.innerText.includes("The header is blue now.") && ${waiting}.innerText.includes("You stopped this chat.")`;
  check("the chat shows both messages, and why they wait", await page.until(shows), await page.ev(`${waiting}?.innerText`));
  await new Promise((resolve) => setTimeout(resolve, 500));
  const { active_run, timeline } = await state();
  check("no reply began", !active_run && timeline.filter((item) => item.role === "user").length === 1, JSON.stringify(timeline.map((item) => item.content)));
  await shot("stopped");

  await sandbox.restart("SIGTERM");
  await open();
  check("after a restart they wait as before", await page.until(shows, 20_000), await page.ev(`${waiting}?.innerText`));
  const again = await agent.call("nb_thread_wait", { thread_id: thread.id, timeout_secs: 1 });
  check("and the chat is still stopped", again.data?.status === "stopped" && !(await state()).active_run, again.text);

  await say("[[say All of it is in.]] Now go on");
  check("the person's message sets it going again", await page.until(`${chat}.includes("All of it is in.")`, 20_000));
  const heard = (await state()).timeline.findLast((item) => item.role === "user").content;
  const at = ["The tests moved to qa.", "The header is blue now.", "[From the person]: "].map((text) => heard.indexOf(text));
  check("the agent hears what was kept first, in order", at.every((place, i) => place > (at[i - 1] ?? -1)), heard);
  check("nothing waits any more", await page.until(`!${waiting}`));
  await shot("goes-on");

  const over = await agent.call("nb_thread_wait", { thread_id: thread.id, timeout_secs: 20 });
  check("its reply ends", over.data?.status !== "stopped" && !(await state()).active_run, over.text);
  const more = await agent.call("nb_thread_send", { thread_id: thread.id, content: "[[say Noted.]] One more thing" });
  check("from then on agents reach it as before", more.data?.started === true && (await page.until(`${chat}.includes("Noted.")`, 20_000)), more.text);

  // Stop counts as soon as it is there, also while the message is still on its way and would arrive after it.
  for (const [when, takes] of [["at once", 0], ["while the message is on its way", 1500]]) {
    await agent.call("nb_thread_wait", { thread_id: thread.id, timeout_secs: 20 });
    await page.until(`!${stop}`);
    await page.ev(`(() => {
      const real = (window.realFetch ??= window.fetch);
      window.fetch = async (what, how) => {
        if (/\\/send(\\?|$)/.test(String(what?.url ?? what))) await new Promise((next) => setTimeout(next, ${takes}));
        return real(what, how);
      };
      const look = setInterval(() => { const button = ${stop}; if (button) { clearInterval(look); button.click(); } }, 4);
    })()`);
    const before = (await state()).timeline.length;
    await say(`[[slow]] [[long]] Build the menu ${when}`);
    let now;
    for (let i = 0; i < 100 && (now = await state()).timeline.length === before; i++) await new Promise((resolve) => setTimeout(resolve, 100));
    await new Promise((resolve) => setTimeout(resolve, 1000));
    now = await state();
    const { data } = await agent.call("nb_thread_wait", { thread_id: thread.id, timeout_secs: 1 });
    check(`a click on Stop ${when} ends the reply`, now.timeline.length > before && !now.active_run && data?.status === "stopped", { status: data?.status, runs: !!now.active_run });
    check(`and the page shows it, ${when}`, await page.until(`!${stop}`));
  }
  agent.close();
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
