// A conversation is always that of one thread: a link to a project opens its latest thread, and what the others do stays out of it.
export const options = { projects: 2, threads: 4, messages: 6 };

export default async function ({ sandbox, chrome, check }) {
  const [{ project, threads }, other] = sandbox.projects;
  const [one, two, three] = threads;
  const page = await chrome.page(sandbox.base);
  const params = "Object.fromEntries(new URLSearchParams(location.search))";
  const chat = "(document.querySelector('[data-timeline-scroll]')?.innerText ?? '')";
  const rows = () => page.ev("[...document.querySelectorAll('[data-timeline-item-id]')].map((e) => e.dataset.timelineItemId)");
  const strangers = async (thread) => {
    const { timeline } = await sandbox.api("GET", `/api/threads/${thread.id}/state?limit=200`);
    return (await rows()).filter((id) => !timeline.some((item) => item.id === id));
  };
  const say = (thread, text) => sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: text, provider_id: "mock", model: "mock-1" });
  const settled = async (thread) => {
    for (let i = 0; i < 200; i++) {
      if (!(await sandbox.api("GET", "/api/status")).active_thread_ids.includes(thread.id)) return;
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  };

  // The daemon still gives the messages of all threads together, so the page has to choose.
  const mixed = new Set((await sandbox.api("GET", `/api/projects/${project.id}/state`)).timeline.map((item) => item.thread_id));
  check("the project has messages in several threads", mixed.size > 1, mixed.size);
  await say(two, "Only in the second thread");
  await settled(two);
  await page.goto("/");
  const before = await page.ev("history.length");
  await page.goto(`/?project=${project.id}`);
  check("a link to a project opens its latest thread", await page.until(`${params}.thread === "${two.id}" && ${params}.project === "${project.id}"`), await page.ev("location.search"));
  check("in place of the link, so that Back doesn't return to it", (await page.ev("history.length")) === before + 1, [before, await page.ev("history.length")]);
  check("with its messages", await page.until(`${chat}.includes("Only in the second thread")`));
  check("and none of the others'", (await rows()).length > 1 && (await strangers(two)).length === 0, await strangers(two));

  // Words typed on the start page before there was a thread. The page saves its own when it goes, so they are put in after that.
  const typed = "Typed on the start page";
  const box = "document.querySelector('[data-composer-shell] textarea')";
  const { identifier } = await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `localStorage.setItem("nb-code-drafts:v1", JSON.stringify({ "proj:${project.id}": { text: "${typed}" } }))` });
  await page.goto(`/?project=${project.id}`);
  check("words that wait on the start page keep it open", await page.until(`${box}?.value === "${typed}" && !${params}.thread`), await page.ev("location.search"));
  check("without a message of any thread", (await rows()).length === 0, await rows());
  await page.click(`[data-thread-id="${one.id}"] [data-nav-row]`);
  await page.until(`${params}.thread === "${one.id}"`);
  await page.ev("history.back()");
  check("and Back returns to them from a thread", await page.until(`${box}?.value === "${typed}" && !${params}.thread`), await page.ev("location.search"));
  await page.send("Page.removeScriptToEvaluateOnNewDocument", { identifier });
  await page.click(`[data-thread-id="${one.id}"] [data-nav-row]`);
  await page.until(`${params}.thread === "${one.id}"`);
  await page.key("k", "c");
  await page.until("document.querySelector('[role=dialog] input')");
  await page.type("New thread");
  await page.key("Enter");
  check("a new thread takes them along", await page.until(`${params}.thread && ${box}?.value === "${typed}"`), [await page.ev("location.search"), await page.ev(`${box}?.value`)]);
  const fresh = await page.ev(`${params}.thread`);
  await page.ev("history.back()");
  await page.until(`${params}.thread === "${one.id}"`);
  await page.ev("history.back()");
  check("the start page is then empty, and Back still returns to it", await page.until(`${box}?.value === "" && !${params}.thread`), [await page.ev("location.search"), await page.ev(`${box}?.value`)]);
  await sandbox.api("PATCH", `/api/threads/${fresh}`, { status: "archived" });
  await page.goto(`/?project=${project.id}`);
  check("and then the project opens at its latest thread again, not at one that was put away", await page.until(`${params}.thread === "${two.id}"`), await page.ev("location.search"));

  // Everything that a running turn sends, for a thread that is not open and for none at all.
  const leak = "Words from elsewhere";
  const events = [
    { type: "meta", provider_id: "mock", model: "mock-1", started: true },
    { type: "reasoning_delta", text: `${leak}, as a thought.` },
    { type: "note", text: `${leak}, as a short thought.`, thought: true },
    { type: "text_delta", text: `${leak}, as a reply. ` },
    { type: "note", text: `${leak}, as a note.` },
    { type: "tool_call", id: "x1", name: "Bash", arguments: JSON.stringify({ command: leak }) },
    { type: "tool_result", call_id: "x1", output: leak, is_error: false },
    { type: "plan_update", entries: [{ content: leak, status: "in_progress" }] },
    { type: "steer_queued", message: { id: "steer-x", project_id: project.id, thread_id: one.id, role: "user", content: leak, metadata_json: "{}", created_at: new Date().toISOString() } },
    { type: "user_input_required", request_id: "ask-x", question: `${leak}?`, options: [] },
    { type: "text_delta", text: `${leak} again.` },
  ];
  for (const event of events) for (const id of [one.id, ""]) await page.emit(id, event, project.id);
  await new Promise((resolve) => setTimeout(resolve, 700));
  const quiet = `!${chat}.includes("${leak}") && !document.querySelector("[data-work-rail-live]") && !document.querySelector("[data-composer-shell]").innerText.includes("${leak}")`;
  check("what another thread does never shows in the open one", await page.ev(quiet), await page.ev(chat));
  await page.emit(two.id, { type: "text_delta", text: "Words of its own." });
  check("what the open one does shows at once", await page.until(`document.querySelector("[data-work-rail-live]")?.innerText.includes("Words of its own.")`));
  check("still without the other's", !(await page.ev(`${chat}.includes("${leak}")`)));
  // What the page heard of a thread before it was open gives way to what NB Code has of its turn.
  await say(one, `[[slow]] [[say First at work. ${"and on ".repeat(60)}]]`);
  // Not by position: the rows move when the row above loses its line about the turn.
  await page.ev(`document.querySelector('[data-thread-id="${one.id}"] [data-nav-row]').click()`);
  check("the other thread shows its own turn", await page.until(`document.querySelector("[data-work-rail-live]")?.innerText.includes("First at work.")`), await page.ev(chat));
  check("and only what is in it", !(await page.ev(`document.querySelector("[data-work-rail-live]").innerText.includes("${leak}")`)));
  check("and not the first one's", !(await page.ev(`${chat}.includes("Words of its own.")`)) && (await strangers(one)).every((id) => id === "steer-x"), await strangers(one));

  await sandbox.api("POST", `/api/threads/${one.id}/stop`, {});
  await settled(one);

  // Real turns side by side.
  await page.goto(`/?project=${project.id}&thread=${one.id}`);
  await Promise.all([say(two, "[[slow]] Second at work"), say(three, "[[slow]] Third at work")]);
  await settled(two);
  await settled(three);
  check("two turns of other threads leave the open one as it was", !/(Second|Third) at work/.test(await page.ev(chat)) && (await strangers(one)).length === 0);

  // Without a thread to open there is a start page, though the messages of archived threads are still in the project.
  for (const thread of other.threads) await sandbox.api("PATCH", `/api/threads/${thread.id}`, { status: "archived" });
  await page.goto(`/?project=${other.project.id}`);
  check("a project without threads shows its start page", await page.until("document.querySelector('[data-composer-width=centered-hero]')"), await page.ev(chat));
  await page.emit(other.threads[0].id, { type: "text_delta", text: leak }, other.project.id);
  await new Promise((resolve) => setTimeout(resolve, 600));
  check("and no message of any thread", (await rows()).length === 0 && (await page.ev(quiet)), await rows());
  check("no page errors", page.errors.length === 0, page.errors.slice(0, 3));
}
