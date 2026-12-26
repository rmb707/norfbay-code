// Slow, lost and late answers: nothing typed is lost, nothing old overwrites something newer.
const SCROLL = "document.querySelector('[data-timeline-scroll]')";
const RUNNING = "document.querySelector('[data-stop-turn-btn]')";
const TITLE = "document.querySelector('[data-header-thread-title]')?.innerText.trim()";
const BOX = "document.querySelector('.nb-composer-input')";

// `__net(pattern, ms)` delays matching requests; null makes them fail as if the network were gone, "no" has them refused.
const NET = `(() => {
  const real = window.fetch, rules = [];
  window.__net = (pattern, ms) => rules.unshift([new RegExp(pattern), ms]);
  window.__netClear = () => (rules.length = 0);
  window.fetch = async (url, init) => {
    const rule = rules.find(([p]) => p.test((init?.method ?? "GET") + " " + url));
    if (rule?.[1] === null) throw new TypeError("Failed to fetch");
    if (rule?.[1] === "no") return new Response('{"error":"The disk is full"}', { status: 500 });
    const res = await real(url, init);
    if (rule) await new Promise((r) => setTimeout(r, rule[1]));
    return res;
  };
  const Socket = window.WebSocket;
  window.__sockets = [];
  window.WebSocket = class extends Socket { constructor(...a) { super(...a); if (String(a[0]).includes("/api/events/ws")) window.__sockets.push(this); } };
})()`;

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const [one, two] = threads;
  const page = await chrome.page(sandbox.base);
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: NET });
  const net = (pattern, ms) => page.ev(`__net(${JSON.stringify(pattern)}, ${JSON.stringify(ms)})`);
  const open = (thread) => page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const say = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.key("Enter"); };
  const pick = (thread) => page.ev(`window.dispatchEvent(new CustomEvent("nb-select-thread", { detail: { threadId: ${JSON.stringify(thread.id)} } }))`);

  // A message that is refused. One without a connection waits instead: see the check "weak".
  await open(one);
  await net("POST .*/send", "no");
  await say("Keep these words");
  check("a message that was not sent goes back to the box", await page.until(`${BOX}.value.includes("Keep these words")`));
  check("and is not left in the conversation", await page.until(`!${SCROLL}.innerText.includes("Keep these words")`));
  check("and nothing seems to be running", await page.until(`!${RUNNING}`));
  check("it says why", await page.until(`document.querySelector('[data-hud-toast]')?.innerText.includes("The disk is full")`));
  await page.ev("__netClear()");
  await page.key("Enter");
  check("sending it again works", await page.until(`${SCROLL}.innerText.includes("Here is the plan")`, 10_000));
  await page.until(`!${RUNNING}`, 10_000);

  // The first message of a thread: the box moves down for it and back up when it is refused.
  await open(threads.at(-1));
  await net("POST .*/send", "no");
  await say("First words");
  await page.until("document.querySelector('[data-hud-toast]')");
  check("a first message that was refused goes back to the box too", await page.until(`${BOX}?.value === "First words"`, 2000), await page.ev(`${BOX}?.value`));
  await page.ev("__netClear()");
  await open(one);

  // A change that fails is taken back.
  await net("POST .*/threads/organize", null);
  const before = await page.ev(TITLE);
  await page.click("[data-header-thread-title]");
  await page.click("[data-header-rename]");
  await page.ev("document.querySelector('[data-header-rename-input]').select()");
  await page.type("Another name");
  await page.key("Enter");
  check("a title that could not be saved is taken back", await page.until(`${TITLE} === ${JSON.stringify(before)}`), await page.ev(TITLE));
  await page.ev("__netClear()");

  // A new thread on a slow network.
  await net("GET .*/state", 1200);
  await net("GET .*/workspace/tree", 1200);
  await page.key("n", "m");
  check("a new thread opens without waiting for a refresh", await page.until(`${TITLE} === "New thread"`, 900), await page.ev(TITLE));
  check("and starts empty", !(await page.ev(`${SCROLL}.innerText.includes("Here is the plan")`)));
  await page.ev("__netClear()");
  // An empty thread would be opened again instead.
  await page.type("Not empty");
  await net("POST .*/threads$", null);
  await page.key("n", "m");
  check("a thread that can't be started says so", await page.until("document.querySelector('[data-hud-toast]')?.innerText.includes('Could not start a thread')"));

  // Only the selected thread is ever shown.
  await open(one);
  await net("GET .*/state", 700);
  await pick(two);
  const shownAtOnce = await page.until(`${TITLE} !== ${JSON.stringify(before)}`, 500);
  check("the last thread is gone as soon as another is picked", shownAtOnce);
  check("and the picked one follows", await page.until(`${TITLE} === ${JSON.stringify(two.title)}`), await page.ev(TITLE));

  // A thread that can't be loaded.
  await open(one);
  await net("GET .*/state", null);
  await page.ev(`window.dispatchEvent(new CustomEvent("nb-select-thread", { detail: { threadId: "${two.id}" } }))`);
  check("a thread that can't be loaded offers another try", await page.until("document.querySelector('[data-stage-empty] button')?.innerText === 'Try again'"));
  await page.ev("__netClear()");
  await page.click("[data-stage-empty] button");
  check("which opens it", await page.until(`${TITLE} === ${JSON.stringify(two.title)}`));

  // A refresh between the end of a reply and its saved copy has neither.
  await open(two);
  await page.emit(two.id, { type: "meta", started: true, provider_id: "mock", model: "mock-1" }, project.id);
  await page.emit(two.id, { type: "text_delta", text: "Not saved yet" }, project.id);
  await page.until(`${SCROLL}.textContent.includes("Not saved yet")`);
  await page.emit(two.id, { type: "done" }, project.id);
  check("a reply ends", await page.until(`!${RUNNING}`));
  await page.ev(`(() => { const real = window.fetch; window.__answers = 0; window.fetch = async (url, init) => { const res = await real(url, init); if (/\\/state/.test(url)) setTimeout(() => window.__answers++, 200); return res; }; })()`);
  await page.emit(two.id, { type: "queue_updated" }, project.id);
  await page.until("__answers > 0");
  check("and stays on screen until it is saved", await page.ev(`${SCROLL}.textContent.includes("Not saved yet")`));
  await net("POST .*/send", "no");
  await say("Refused meanwhile");
  await page.until(`${BOX}.value === "Refused meanwhile"`);
  check("also when the next message is refused", await page.ev(`${SCROLL}.textContent.includes("Not saved yet") && !${RUNNING}`));
  await page.ev("__netClear()");
  await page.ev(`${BOX}.select()`);
  await page.key("Backspace");
  // The daemon reports the end only after more work. By then the next message may be under way.
  await page.emit(two.id, { type: "meta", started: true, provider_id: "mock", model: "mock-1" }, project.id);
  await page.until(RUNNING);
  const answered = await page.ev("__answers");
  await page.emit(two.id, { type: "turn_complete", ok: true }, project.id);
  check("the late end of one reply does not end the next", await page.until(`__answers > ${answered}`) && await page.ev(`Boolean(${RUNNING})`));
  await page.emit(two.id, { type: "stopped" }, project.id);
  check("but stopping always does", await page.until(`!${RUNNING}`));

  // A lost connection.
  await open(one);
  const sockets = await page.ev("__sockets.length");
  await page.ev("__sockets.at(-1).close()");
  check("a closed event connection is opened again", await page.until(`__sockets.length > ${sockets} && __sockets.at(-1).readyState === 1`));
  await page.ev("(() => { const now = Date.now.bind(Date); Date.now = () => now() + 60_000; document.dispatchEvent(new Event('visibilitychange')); })()");
  check("one that went silent during sleep too", await page.until(`__sockets.length > ${sockets + 1} && __sockets.at(-1).readyState === 1`));
  await sandbox.api("POST", `/api/threads/${one.id}/send`, { content: "Sent from another window" });
  check("and events arrive again", await page.until(`${SCROLL}.innerText.includes("Sent from another window")`, 10_000));
  await sandbox.api("PATCH", `/api/threads/${one.id}`, { title: "Renamed in another window" });
  check("a rename from another window shows here", await page.until(`${TITLE} === "Renamed in another window"`), await page.ev(TITLE));

  check("no request failure goes unhandled", page.errors.length === 0, page.errors.slice(0, 3));
}
