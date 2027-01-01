// What is sent while the agent works stands below what it is writing, and keeps its place afterwards.
export const options = { projects: 1, threads: 3, messages: 4 };

// Seven seconds of writing, so that a busy computer has the time to send something meanwhile.
const PLAN = `[[say Here is the plan. ${"Read one more file. ".repeat(11)}]]`;

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const box = "document.querySelector('.nb-composer-input')";
  const live = "document.querySelector('[data-work-rail-live]')";
  const queued = "document.querySelector('[data-queued-item]')";
  const mine = (text) => `[...document.querySelectorAll("article[aria-label=You]")].filter((e) => e.innerText.includes(${JSON.stringify(text)}))`;
  const below = (upper, lower) => `!!(${upper} && ${lower}) && ${upper}.getBoundingClientRect().bottom <= ${lower}.getBoundingClientRect().top`;
  const inView = (item) => `${item}.getBoundingClientRect().bottom <= document.querySelector("[data-composer-shell]").getBoundingClientRect().top`;
  const saved = async (thread) => (await sandbox.api("GET", `/api/threads/${thread.id}/state`)).timeline.filter((m) => m.role !== "reasoning").slice(4);
  const open = async (thread, size) => {
    const page = await chrome.page(sandbox.base, size);
    await page.goto(`/?project=${project.id}&thread=${thread.id}`);
    return page;
  };
  const idle = (page) => page.until("!document.querySelector('[data-stop-turn-btn]')", 20_000);

  for (const [thread, size] of [[threads[0], undefined], [threads[1], "phone"]]) {
    const at = size ?? "desktop";
    const page = await open(thread, size);
    await page.click(".nb-composer-input");
    await page.type("[[slow]] Keep it short");
    await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: `[[slow]] Plan the header ${PLAN}` });
    await page.until(`${live}?.innerText.includes("Here is")`, 10_000);
    // Every frame from here on, in which the message is missing, there twice or above the live reply.
    await page.ev(`(() => { window.__bad = []; window.__sent = 0; const look = () => { const it = ${mine("Keep it short")}; const live = ${live}; if (it.length) window.__sent = 1; if (window.__sent && it.length !== 1) window.__bad.push(it.length + " shown"); if (it[0]?.querySelector("[data-unread]") && live && live.getBoundingClientRect().top > it[0].getBoundingClientRect().top) window.__bad.push("above"); requestAnimationFrame(look); }; look(); })()`);
    await page.click("[data-send-button]");
    check(`${at}: a message sent meanwhile stands below the live reply`, await page.until(`${below(live, `${mine("Keep it short")}[0]`)} && !!${mine("Keep it short")}[0].querySelector("[data-unread]")`, 1500));
    check(`${at}: and is in view above the message box`, await page.until(inView(`${mine("Keep it short")}[0]`), 1000));
    check(`${at}: once it is read, the reply goes on below it`, await page.until(`!document.querySelector("[data-unread]") && ${below(`${mine("Keep it short")}[0]`, live)}`, 15_000));
    await idle(page);
    const rows = (await saved(thread)).map((m) => `${m.role}: ${m.content.replace(/\s+/g, " ").slice(0, 17)}`);
    check(`${at}: the conversation is saved in that order`, rows.join() === "user: [[slow]] Plan the,assistant: Here is the plan.,user: [[slow]] Keep it ,assistant: Here is the plan.", rows);
    check(`${at}: it never jumped, doubled or vanished`, (await page.ev("window.__bad.length")) === 0, await page.ev("window.__bad.slice(0, 5)"));
    const parts = "[...document.querySelectorAll('article[aria-label^=Reply]')].slice(-2)";
    if (size === "phone") {
      const trigger = 'button[aria-label="Reply actions"]';
      check("phone: only the last part has reply actions", await page.until(`${parts}.map(e => e.querySelectorAll('${trigger}').length).join() === '0,1'`));
      await page.ev(`${parts}.at(-1).querySelector('${trigger}').click()`);
      check("phone: the last part has one timestamp", await page.until("document.querySelectorAll('[data-message-actions] time').length === 1"));
    } else {
      check(`${at}: only the end of the reply is signed`, await page.until(`${parts}.map(e => e.querySelectorAll('time').length).join() === '0,1'`));
    }
    await page.close();
  }

  const page = await open(threads[2]);
  await sandbox.api("POST", `/api/threads/${threads[2].id}/send`, { content: `[[slow]] Plan the footer ${PLAN}` });
  await page.until(`${live}?.innerText.includes("Here is")`, 10_000);
  const queue = (content) => sandbox.api("POST", `/api/projects/${project.id}/thoughts`, { thread_id: threads[2].id, content });
  for (const text of ["Then the sidebar", "Then the icons"]) await queue(text);
  check("queued messages stand there too, in order", await page.until(`document.querySelectorAll("[data-queued-item]").length === 2 && ${below(live, queued)} && ${queued}.innerText.includes("sidebar")`, 3000));
  await page.ev(`${queued}.querySelector("[data-queued-edit]").click()`);
  check("editing one puts it back in the message box", await page.until(`${box}.value === "Then the sidebar" && document.querySelectorAll("[data-queued-item]").length === 1`));
  // The message box places its cursor a moment after the text, which can undo a selection.
  const clear = async () => { while (await page.ev(`${box}.value`)) { await page.ev(`(${box}.focus(), ${box}.select())`); await page.key("Backspace"); } };
  await clear();
  await page.key("ArrowUp", "a");
  check("⌥↑ takes the last one back", await page.until(`${box}.value === "Then the icons" && !${queued}`), await page.ev(`${box}.value`));
  await clear();
  await queue("[[slow]] Then the colors of [@Login](nb-thread://t1)\n\nAttached file: `plan.md` (`/tmp/plan.md`)");
  await page.until(queued);
  check("a queued message looks like a sent one", await page.ev(`["Login", "plan.md"].every((part) => ${queued}.innerText.includes(part)) && !/nb-thread|\\/tmp|\`/.test(${queued}.innerText)`), await page.ev(`${queued}.innerText`));
  check("it goes out when the reply ends", await page.until(`!${queued} && ${mine("Then the colors")}.length === 1 && ${below(`${mine("Then the colors")}[0]`, live)}`, 15_000));
  await idle(page);

  // Pasted with the pointer already on Stop: Send comes there and counts at once. The Stop after it doesn't yet.
  await sandbox.api("POST", `/api/threads/${threads[2].id}/send`, { content: `[[slow]] Plan the menu ${PLAN}` });
  await page.until("document.querySelector('[data-stop-turn-btn]')");
  await new Promise((resolve) => setTimeout(resolve, 400));
  await page.ev(`(async () => {
    const press = async (what) => { let button; while (!(button = document.querySelector(what))) await new Promise((next) => setTimeout(next, 4)); button.click(); };
    ${box}.focus();
    document.execCommand("insertText", false, "[[slow]] And the links");
    await press("[data-send-button]");
    await press("[data-stop-turn-btn]");
  })()`);
  check("what is pasted can be sent at once", await page.until(`${mine("And the links")}.length === 1`, 2000));
  check("a double click on Send doesn't stop the agent", await page.until(`!document.querySelector("[data-unread]") && ${below(`${mine("And the links")}[0]`, live)}`, 15_000));
  await idle(page);

  // Words that are in the box as a reply ends, or come right after it, are meant for Send and not for the Stop that was there.
  for (const [when, words] of [["as the reply ends", "[[quiet]] And a search"], ["right after it", "[[quiet]] And a footer"]]) {
    await sandbox.api("POST", `/api/threads/${threads[2].id}/send`, { content: `[[slow]] Plan more [[say One moment. ${"Nearly there. ".repeat(4)}]]` });
    await page.until("document.querySelector('[data-stop-turn-btn]')");
    await page.ev(`(async () => {
      const until = async (is) => { while (!is()) await new Promise((next) => setTimeout(next, 4)); };
      const button = () => document.querySelector("[data-send-button]");
      const write = () => { ${box}.focus(); document.execCommand("insertText", false, ${JSON.stringify(words)}); };
      if (${when === "as the reply ends"}) {
        write();
        await until(() => button()?.dataset.steerButton);
        await until(() => !button().dataset.steerButton);
      } else {
        await until(button);
        write();
      }
      await until(() => !button().disabled);
      button().click();
    })()`);
    check(`what is written goes out ${when}`, await page.until(`${mine(words.slice(10))}.length === 1 && ${box}.value === ""`, 3000), await page.ev(`${box}.value`));
    await clear();
    await idle(page);
  }

  // What an agent of another thread sends doesn't look like the person's own words.
  const other = sandbox.projects[0].threads.at(-1);
  await sandbox.api("POST", `/api/threads/${new URL(await page.ev("location.href")).searchParams.get("thread")}/send`, { content: `[From [@Map Master](nb-thread://${other.id})]: The tests **moved**.\n\nSee qa/` });
  const sent = "document.querySelector('[data-sent-by]')?.closest('article')";
  check("a message of another thread says who sent it", await page.until(`${sent}?.innerText.replace(/\\s+/g, " ").startsWith("From Map Master The tests") && !${sent}.innerText.includes("[From") && ${sent}.querySelector("strong")?.innerText === "moved"`), await page.ev(`${sent}?.innerText`));
  await idle(page);
  if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/sent-by.jpg`);
  await page.ev(`${sent}.querySelector("[data-agent-link]").click()`);
  check("and leads to that thread", await page.until(`location.href.includes(${JSON.stringify(other.id)})`));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
