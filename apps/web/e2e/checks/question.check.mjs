import { sleep } from "../browser.mjs";

// An agent's question is asked and answered inside the message box, and is gone once it is answered.
export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const at = (thread) => `/?project=${project.id}&thread=${thread.id}`;
  const box = "document.querySelector('[data-composer-shell] textarea')";
  const card = "document.querySelector('[data-composer-shell] [data-question]')";
  const page = await chrome.page(sandbox.base);
  const press = async (text) => { await page.type(text); await page.key("Enter"); };

  /** Starts a turn on a thread and asks the person something in the middle of it, as an agent does. */
  const ask = async (thread, question, options = []) => {
    if (!(await sandbox.api("GET", `/api/threads/${thread.id}/state`)).active_run) await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: "[[slow]] [[long]] Set up the service" });
    await page.until("document.querySelector('[data-work-rail-live]')");
    const answer = sandbox.api("POST", `/api/threads/${thread.id}/ask`, { question, options, timeout_secs: 90 });
    await page.until(card);
    return answer.then((reply) => reply.answer);
  };
  const said = (text) => page.ev(`[...document.querySelectorAll('[data-timeline-scroll] article[aria-label=You]')].filter((e) => e.innerText.includes(${JSON.stringify(text)})).length`);

  await page.goto(at(threads[0]));
  let answer = ask(threads[0], "Which database should we use?", ["Postgres", "SQLite"]);
  check("a question opens inside the message box", await page.until(`${card}?.innerText.includes("Which database")`));
  check("there is one place to type, and it has the keyboard", (await page.ev("document.querySelectorAll('[data-composer-width] textarea').length")) === 1 && (await page.until(`document.activeElement === ${box}`)));
  const colors = () => page.ev("['[data-send-menu-btn]', '[data-send-button]'].map((it) => getComputedStyle(document.querySelector(it)).backgroundColor)");
  await page.settled();
  const quiet = await colors();
  check("the menu beside Send is as quiet as Send while there is no answer", quiet[0] === quiet[1], quiet);
  check("the conversation says it waits, and not that it thinks", await page.ev("document.querySelector('[data-work-rail-waiting]')?.innerText === 'Waiting for you' && !document.querySelector('[data-work-rail-live] .nb-shimmer-text')"));
  await press("Neither, use DuckDB");
  check("Enter closes the question at once", await page.until(`!${card}`, 300));
  check("and the work goes on", await page.until("!document.querySelector('[data-work-rail-waiting]')"));
  check("the agent gets what was typed", (await answer) === "Neither, use DuckDB", await answer);
  check("the box is empty again", (await page.ev(`${box}.value`)) === "");
  check("the answer is in the conversation, once, with its question", await page.until("document.querySelector('[data-answered-question]')?.innerText.includes('Which database')") && (await said("Neither, use DuckDB")) === 1, await said("Neither, use DuckDB"));
  await sleep(700);
  check("and the question stays away", !(await page.ev(`!!${card}`)));

  answer = ask(threads[0], "Deploy to which region?", ["Frankfurt", "Oregon"]);
  await page.until(card);
  await page.click("[data-question-option='1']");
  check("choosing an answer sends it", (await answer) === "Oregon" && (await page.until(`!${card}`, 300)), await answer);

  answer = ask(threads[0], "1. Which port should it use?\n2. Should I add a phone layout? (Yes / No)\n3. What should it be called?");
  check("several questions come one at a time", await page.until(`${card}?.ariaLabel === "Question 1 of 3"`));
  await press("8080");
  check("Enter goes on to the next one with an empty box", await page.until(`${card}?.ariaLabel === "Question 2 of 3" && ${box}.value === ""`));
  // Option turns 1 into ¡ on a Mac.
  await page.ev("document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: '¡', code: 'Digit1', altKey: true, bubbles: true, cancelable: true }))");
  check("⌥1 chooses the first answer", await page.until(`${card}?.ariaLabel === "Question 3 of 3"`));
  await page.click("[data-question-step='0']");
  check("an earlier answer can be changed", await page.until(`${box}.value === "8080"`));
  await page.type("1");
  await page.click("[data-question-step='2']");
  await press("Harbor");
  const all = await answer;
  check("all answers are sent together, with their questions", ["80801", "Yes", "Harbor", "phone layout"].every((text) => all.includes(text)) && (await page.until(`!${card}`, 300)), all);

  // Questions that wait while another thread asks something, and then go away.
  const open = async (thread) => { await page.click(`[data-thread-id='${thread.id}']`); await page.until(`location.search.includes("${thread.id}")`); };
  answer = ask(threads[0], "1. Which port should it use?\n2. What should it be called?");
  await page.until(card);
  await press("The first free one");
  await page.until(`${card}?.ariaLabel === "Question 2 of 2"`);
  await page.type("Har");
  await open(threads[2]);
  const other = ask(threads[2], "Which color?");
  await page.until(card);
  await press("Teal");
  await other;
  await open(threads[0]);
  check("questions stay where they were while another thread is answered", await page.until(`${card}?.ariaLabel === "Question 2 of 2" && ${box}.value === "Har"`), await page.ev(`[${card}?.ariaLabel, ${box}.value]`));
  for (const thread of [threads[0], threads[2]]) await sandbox.api("POST", `/api/threads/${thread.id}/stop`);
  await answer;
  check("when the agent stops, everything typed for them is in the box", await page.until(`!${card} && ${box}.value === "The first free one\\n\\nHar"`), await page.ev(`${box}.value`));
  await page.ev(`${box}.select()`);
  await page.key("Backspace");

  // A sentence that is being typed when the question comes.
  await page.type("please also chan");
  answer = ask(threads[0], "Keep the old name?", ["Yes", "No"]);
  await page.until(card);
  await page.type("ge the footer");
  check("a question doesn't touch what is being typed", (await page.ev(`${box}.value`)) === "please also change the footer", await page.ev(`${box}.value`));
  await page.click("[data-question-option='0']");
  check("choosing an answer leaves it there", (await answer) === "Yes" && (await page.ev(`${box}.value`)) === "please also change the footer");
  answer = ask(threads[0], "Which port?");
  await page.until(card);
  await page.key("Enter");
  const early = "document.querySelector('[data-early-text]')";
  check("Enter doesn't send it as the answer to a question that came later", await page.until(early) && (await page.ev(`${box}.value`)) === "please also change the footer");
  await page.ev(`[...${early}.querySelectorAll("button")].find((b) => b.textContent === "Queue it for later").click()`);
  check("it can wait for later instead", await page.until(`!${early} && ${card} && ${box}.value === "" && document.querySelector("[data-queued-item]")?.innerText.includes("change the footer")`), await page.ev("document.querySelector('[data-queued-item]')?.innerText"));
  await page.type("8080");
  await page.key("Enter");
  check("what is typed then is the answer", (await answer) === "8080" && (await page.until(`!${card}`, 300)));
  await page.type("The second");
  answer = ask(threads[0], "Which one?");
  await page.until(card);
  await page.key("Enter");
  await page.until(early);
  await page.key("Enter");
  check("or Enter once more sends it", (await answer) === "The second");

  // An answer that doesn't arrive is kept and sent again, see `answers.check.mjs`.
  answer = ask(threads[0], "Which color?");
  await page.until(card);
  await page.send("Network.setBlockedURLs", { urls: ["*/input*"] });
  await press("Teal");
  check("an answer that can't be sent yet says so", await page.until("document.querySelector('[data-answer-waiting]')"));
  await page.send("Network.setBlockedURLs", { urls: [] });
  check("and arrives by itself once it can", (await answer) === "Teal" && (await page.until(`!${card} && !document.querySelector('[data-answer-waiting]')`, 30_000)));

  answer = ask(threads[0], "Anything else?");
  await page.until(card);
  await page.key("Escape");
  check("Escape closes the question", await page.until(`!${card}`));
  await sandbox.api("POST", `/api/threads/${threads[0].id}/stop`);
  await answer;
  await page.close();

  // A question at the end of a reply.
  const second = await chrome.page(sandbox.base);
  await sandbox.api("POST", `/api/threads/${threads[1].id}/send`, { content: "[[say The tests pass. Should I push the fix?]]" });
  await second.goto(at(threads[1]));
  check("a reply that ends with a question asks it in the box", await second.until(`${card}?.innerText.includes("Should I push the fix?")`, 8000));
  await second.ev("window.__banner = 0; new MutationObserver(() => { if (document.querySelector('[data-composer-input-banner]')) window.__banner++; }).observe(document.body, { childList: true, subtree: true })");
  await second.type("Yes, push it");
  await second.key("Enter");
  check("the answer is the next message and nothing keeps asking", await second.until(`!${card}`, 300) && (await second.until("[...document.querySelectorAll('article[aria-label=You]')].some((e) => e.innerText.includes('Yes, push it'))")) && (await second.ev("window.__banner")) === 0, await second.ev("window.__banner"));
  check("nothing is logged as an error", second.errors.length === 0, second.errors.slice(0, 3));
  await second.close();

  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(at(threads[2]));
  await phone.emit(threads[2].id, { type: "meta", provider_id: "mock", model: "mock-1", started: true });
  await phone.emit(threads[2].id, { type: "user_input_required", request_id: "r9", question: "Which layout do you want for the settings page?", options: ["One long page with sections that open", "Tabs"] });
  await phone.until(card);
  await phone.settled();
  const outside = await phone.ev(`(() => { const shell = document.querySelector("[data-composer-shell]").getBoundingClientRect(); return [...document.querySelectorAll("[data-composer-shell] button")].filter((b) => { const r = b.getBoundingClientRect(); return r.width && (r.left < shell.left || r.right > shell.right || r.bottom > innerHeight); }).map((b) => b.ariaLabel ?? b.innerText); })()`);
  check("phone: the question fits in the box", outside.length === 0, outside);
}
