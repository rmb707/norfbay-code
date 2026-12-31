// The conversation: Markdown, scrolling, finding, failed turns, and nothing leaving the machine on its own.
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { parseInline, parseMarkdown } from "../../src/markdown.ts";
import { readTurnMeta, splitTurnFailure } from "../../src/turnFailure.ts";

export const options = { projects: 1, threads: 5 };

/** A message's structure on one line: ul(li(p(one)) li(p(two))). */
function outline(source, live = false) {
  const doc = parseMarkdown(source, live);
  const words = (text, open) =>
    parseInline(text, doc, open).map(function show(node) {
      if (node.kind === "text") return node.text;
      if (node.kind === "code") return `code(${node.text})`;
      if (node.kind === "image") return `img(${node.src})`;
      if (node.kind === "note") return `note(${node.id})`;
      if (node.kind === "break") return "br()";
      return `${node.kind}${node.href ? `<${node.href}>` : ""}(${node.children.map(show).join("")})`;
    }).join("");
  const all = (blocks, open) => blocks.map((block, i) => shape(block, open && i === blocks.length - 1)).join(" ");
  const shape = (block, open) => {
    switch (block.kind) {
      case "heading": return `h${block.level}(${words(block.text, open)})`;
      case "code": return `pre${block.lang ? `<${block.lang}>` : ""}(${block.text})`;
      case "rule": return "hr()";
      case "list": return `${block.start === null ? "ul" : `ol<${block.start}>`}(${block.items.map((item, i) => `li${item.task === null ? "" : item.task ? "[x]" : "[ ]"}(${all(item.blocks, open && i === block.items.length - 1)})`).join(" ")})`;
      case "quote": return `quote(${all(block.blocks, open)})`;
      case "table": return `table(${[block.header, ...block.rows].map((row) => row.map((cell) => words(cell, open)).join("|")).join(" / ")})`;
      case "details": return `details<${words(block.summary, open)}>(${all(block.blocks, open)})`;
      default: return `p(${words(block.text, open)})`;
    }
  };
  return all(doc.blocks.map((entry) => entry.block), live);
}

const MARKDOWN = [
  ["1. one\n   - a\n   - b\n2. two", "ol<1>(li(p(one) ul(li(p(a)) li(p(b)))) li(p(two)))"],
  ["1. one\n  - a\n2. two", "ol<1>(li(p(one) ul(li(p(a)))) li(p(two)))"],
  ["3. three\n4. four", "ol<3>(li(p(three)) li(p(four)))"],
  ["- [x] done\n- [ ] open", "ul(li[x](p(done)) li[ ](p(open)))"],
  ["| a | b |\n|---|---|\n| x \\| y | `p | q` |", "table(a|b / x | y|code(p | q))"],
  ["~~~js\na ~~ b\n~~~", "pre<js>(a ~~ b)"],
  ["````md\n```js\nx\n```\n````", "pre<md>(```js\nx\n```)"],
  ["***both*** and **a *b* c**", "p(em(strong(both)) and strong(a em(b) c))"],
  ["snake_case_name, 2*3*4 and __init__", "p(snake_case_name, 2*3*4 and __init__)"],
  ["\\*not italic\\*", "p(*not italic*)"],
  ["**「重要」**です", "p(strong(「重要」)です)"],
  ["[wiki](https://en.wikipedia.org/wiki/A_(b)) and https://example.com/a_b.", "p(link<https://en.wikipedia.org/wiki/A_(b)>(wiki) and link<https://example.com/a_b>(https://example.com/a_b).)"],
  ["costs $5 and $a_1 + b_1$", "p(costs $5 and $a_1 + b_1$)"],
  ["see[^1]\n\n[^1]: The note", "p(seenote(1))"],
  ["<script>alert(1)</script>", "p(<script>alert(1)</script>)"],
  ["<details><summary>More</summary>\n\nhidden\n\n</details>", "details<More>(p(hidden))"],
  ["text\n---", "p(text) hr()"],
];

const PARTIAL = "# Report\n\nThe **daily report** cuts `npm run x`, see [app.ts](src/app.ts:12), is ~~old~~.\n\n- item **bold** and *it*\n- two\n\n```ts\nconst a = 1;\n```\n\nEnd ![pic](a.png).";

function seed(home, project, thread, rows) {
  const db = new DatabaseSync(join(home, "nb-code.sqlite"), { timeout: 15_000 });
  db.exec("PRAGMA busy_timeout=5000; BEGIN");
  const epoch = db.prepare("SELECT id FROM epochs WHERE project_id=? ORDER BY epoch_number DESC").get(project.id).id;
  const add = db.prepare("INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, metadata_json, tokens_in, tokens_out, provider_id, model, latency_ms, created_at) VALUES (?,?,?,?,?,?,?,0,0,'mock','mock-1',100,?)");
  const start = Date.parse("2026-03-05T09:00:00Z");
  rows.forEach(([role, content, meta = {}], i) => add.run(`row-${thread.id}-${i}`, project.id, epoch, thread.id, role, content, JSON.stringify(meta), new Date(start + i * 1000).toISOString()));
  db.exec("COMMIT");
  db.close();
}

const SCROLLER = "document.querySelector('[data-timeline-scroll]')";

export default async function ({ sandbox, chrome, check }) {
  const wrong = MARKDOWN.map(([source, expected]) => ({ source, expected, got: outline(source) })).filter(({ expected, got }) => got !== expected);
  check("Markdown reads as written", wrong.length === 0, wrong.length ? wrong : "");
  const flashes = [];
  for (let i = 1; i <= PARTIAL.length; i++) {
    const seen = outline(PARTIAL.slice(0, i), true);
    if (/\*\*|~~|`|\]\(|!\[|li\(\)|h\d\(\)/.test(seen)) flashes.push(seen.slice(-60));
  }
  check("half-written Markdown never shows its marks", flashes.length === 0, flashes.slice(0, 3));
  const saved = splitTurnFailure("Half\n\n⚠ The turn failed: HTTP 429: slow down", readTurnMeta('{"interrupted":true}'));
  check("a failure saved by an earlier version is understood", saved.text === "Half" && saved.failure.cause === "rate_limit" && saved.failure.detail === "HTTP 429: slow down", saved);

  const { project, threads } = sandbox.projects[0];
  const outside = "https://example.com/tracker.png";
  seed(sandbox.home, project, threads[4], [
    ["user", "show me"],
    ["assistant", `# Title\n\n![chart](${outside})\n\n<img src="${outside}">\n\n1. one\n   - nested\n\nThis cuts the wait.**The daily** report is done.Now the tests\n\n\`\`\`sh\n${"echo step\n".repeat(130)}\`\`\``,
      // As earlier versions saved a long step: cut off in the middle of a word.
      { tools: [{ id: "old", name: "write_file", arguments: JSON.stringify({ path: "src/old.txt", content: "an old line\n".repeat(90) }).slice(0, 400), output: "Wrote it", is_error: false }] }],
    ["user", "go on"],
    ["assistant", "Half of it\n\n⚠ The model was too busy to answer.", { interrupted: true, failure: { cause: "overloaded", reason: "The model was too busy to answer.", detail: "overloaded_error" } }],
  ]);
  const long = "Some words about the header and its spacing that wrap over a line or two. ";
  seed(sandbox.home, project, threads[3], Array.from({ length: 700 }, (_, i) => [i % 2 ? "assistant" : "user", `Message ${i}. ${i === 3 ? "A lone **narwhal** here. " : ""}${long.repeat(1 + ((i * 7) % 6))}`]));

  const page = await chrome.page(sandbox.base);
  const open = async (thread) => {
    await page.ev(`window.dispatchEvent(new CustomEvent("nb-select-thread",{detail:{threadId:${JSON.stringify(thread.id)}}}))`);
    await page.until(`${SCROLLER}?.querySelector('[data-timeline-item-id*="${thread.id}"]')`);
    await page.settled();
  };
  const fromEnd = () => page.ev(`(()=>{const e=${SCROLLER};return Math.round(e.scrollHeight-e.scrollTop-e.clientHeight)})()`);
  /** The message at the top edge and its distance from it. */
  const place = () => page.ev(`(()=>{const e=${SCROLLER},t=e.getBoundingClientRect().top;for(const r of e.querySelectorAll('[data-timeline-item-id]')){const b=r.getBoundingClientRect();if(b.bottom>t+30)return r.dataset.timelineItemId+" "+Math.round(b.top-t)}})()`);
  const wheel = async (deltaY) => {
    await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 800, y: 300, deltaX: 0, deltaY });
    await page.ev("new Promise((done)=>{let last=-1,same=0;const end=performance.now()+3000;const e=document.querySelector('[data-timeline-scroll]');const look=()=>{same=e.scrollTop===last?same+1:0;last=e.scrollTop;same>8||performance.now()>end?done():requestAnimationFrame(look)};look()})");
  };
  const say = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.key("Enter"); };
  const idle = () => page.until("!document.querySelector('[data-stop-turn-btn]')", 20_000);

  // Lets the check speak as the daemon does.
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `
    const Real = window.WebSocket;
    window.WebSocket = class extends Real { constructor(...args) { super(...args); window.__socket = this; } };` });
  const resync = (extra = "") => page.ev(`(()=>{${extra};__socket.dispatchEvent(new MessageEvent("message",{data:'{"event":{"type":"resync"}}'}))})()`);
  await page.goto(`/?project=${project.id}&thread=${threads[4].id}`);
  await page.until("document.querySelector('[data-turn-failure]')");
  check("nothing is fetched from another site", !page.requests.some((request) => request.url.startsWith(outside)));
  check("a nested list is nested", await page.ev(`!!${SCROLLER}.querySelector("ol li ul li")`));
  check("messages that ran together are separated, also before bold", await page.ev(`["This cuts the wait.", "The daily report is done.", "Now the tests"].every((text) => [...${SCROLLER}.querySelectorAll("[data-message-text] [dir=auto]")].some((block) => block.innerText === text))`));
  check("a failed turn says why", await page.ev("(()=>{const e=document.querySelector('[data-turn-failure]');return e.dataset.turnFailure==='overloaded'&&e.innerText.includes('too busy to answer')&&!e.parentElement.querySelector('[data-message-text]').innerText.includes('⚠')})()"));
  const cutNote = "Only part of what it was given was saved.";
  await page.click("[data-work-rail-completed] button");
  await page.click("[data-tool-step=write_file] button");
  check("a step an earlier version cut off still opens, and says so", await page.until(`(text=>text?.includes("src/old.txt")&&text.includes("an old line")&&text.includes("Wrote it")&&text.includes("${cutNote}"))(document.querySelector("[data-tool-step=write_file]")?.innerText)`), await page.ev("document.querySelector('[data-tool-step=write_file]')?.innerText.slice(0, 300)"));
  await page.ev("window.addEventListener('nb-terminal-run',(event)=>{event.stopImmediatePropagation();window.__ran=event.detail.command},true)");
  await page.click("[data-code-run-terminal]");
  const ranUnseen = await page.ev("window.__ran");
  await page.click("[data-code-run-terminal]");
  check("a long script is shown in full before it can run", !ranUnseen && (await page.ev("window.__ran?.split('\\n').length")) === 130);
  await page.ev(`${SCROLLER}.scrollTop=1e9`);
  await page.settled();
  await page.click("[data-turn-retry]");
  check("Try again sends the message again", await page.until(`[...${SCROLLER}.querySelectorAll('article[aria-label="You"]')].at(-1).innerText.includes("go on") && ${SCROLLER}.innerText.includes("Here is the plan")`, 15_000));
  await idle();
  check("only the newest failure offers a way out", await page.ev("!document.querySelector('[data-turn-retry]')"));

  await open(threads[0]);
  await say("[[error 401]] hello");
  check("a turn that fails live ends as failed", await page.until("document.querySelector('[data-turn-failure=sign_in] [data-turn-retry]')", 15_000));
  check("and no longer says it is thinking", await page.until("!/Thinking|Working/.test(document.querySelector('header')?.innerText + " + SCROLLER + ".innerText)"));

  await say("[[error 402]] hello");
  await page.until("document.querySelector('[data-turn-failure=usage_limit] [data-turn-fix=model]')", 15_000);
  await idle();
  await page.click("[data-turn-fix=model]");
  check("one that another model would answer opens the choice of models", await page.until("document.querySelector('[data-model-picker-trigger]').ariaExpanded === 'true'"));
  await page.key("Escape");

  // A long step opens with both ends of what it wrote. The chat was loaded with less than that.
  const wrote = { content: `the first line\n${"a line between them\n".repeat(900)}the last line`, path: "long.txt" };
  await sandbox.api("POST", `/api/threads/${threads[1].id}/send`, { content: `[[draft 6]] [[think]] [[tool write_file ${JSON.stringify(wrote)}]]` });
  await open(threads[1]);
  check("while it writes a long step, it says that and not that it thinks", await page.until("document.querySelector('[data-work-rail-live]')?.innerText.includes('Writing a file…')&&document.querySelector('[data-header-live-working]').innerText==='Writing…'", 5_000), await page.ev("document.querySelector('[data-work-rail-live]')?.innerText"));
  await page.until(`${SCROLLER}.innerText.includes("The tool returned")`, 15_000);
  await idle();
  await page.goto(`/?project=${project.id}&thread=${threads[1].id}`);
  await page.until("document.querySelector('[data-work-rail-completed] button')");
  const wroteStep = "[...document.querySelectorAll('[data-tool-step=write_file]')].at(-1)";
  await page.ev("[...document.querySelectorAll('[data-work-rail-completed] button')].at(-1).click()");
  await page.until(wroteStep);
  await page.ev(`${wroteStep}.querySelector("button").click()`);
  check("a long step shows both ends and what is left out", await page.until(`(text=>text.length>2000&&["long.txt","the first line","the last line","characters left out …]","${cutNote}"].every((part)=>text.includes(part)))(${wroteStep}.innerText)`), await page.ev(`${wroteStep}.innerText.slice(0, 300)`));

  await open(threads[2]);
  await say("/btw what changed?");
  check("a side question is answered without a local model", await page.until("document.querySelector('[data-btw-status=done]')?.innerText.includes('Here is the plan')", 15_000), [await page.ev("document.querySelector('[data-btw-card]')?.innerText")]);
  await page.settled();
  check("its card doesn't cover the last message", await page.ev("[...document.querySelectorAll('[data-timeline-item-id]')].at(-1).getBoundingClientRect().bottom <= document.querySelector('[data-btw-stack]').getBoundingClientRect().top"));
  await page.click("[data-btw-dismiss]");
  await say('[[tool read_file {"path":"README.md"}]]');
  check("a finished turn sums up its steps", await page.until("(([asked,reply])=>asked?.innerText.includes('[[tool')&&reply.querySelector('[aria-expanded]')?.innerText.includes('Read 1 file'))([...document.querySelectorAll('[data-timeline-item-id]')].slice(-2))", 15_000));
  await idle();
  const { timeline } = await sandbox.api("GET", `/api/threads/${threads[2].id}/state`);
  check("how long a step took is saved", Number.isInteger(readTurnMeta(timeline.at(-1).metadata_json).tools[0].duration_ms));

  // A turn that another window runs and stops, while this one is slow to load the saved copy.
  const lastRow = "[...document.querySelectorAll('[data-timeline-item-id],[data-work-rail-live]')].at(-1).innerText";
  await page.ev(`(()=>{
    const real = window.fetch; let wait = 100;
    window.fetch = async (url, init) => { const res = await real(url, init); if (/\\/state/.test(url)) await new Promise((r) => setTimeout(r, wait += 300)); return res; };
    window.__blinks = 0; let seen = false, over = false;
    const look = () => {
      const now = ${lastRow}.includes("item 2"), running = !!document.querySelector("[data-stop-turn-btn]");
      if ((seen && !now) || (over && running)) window.__blinks++;
      seen = now; over = now && !running; window.__look = requestAnimationFrame(look);
    };
    look();
    window.__restore = () => { cancelAnimationFrame(window.__look); window.fetch = real; };
  })()`);
  const elsewhere = fetch(`${sandbox.base}/api/threads/${threads[2].id}/send`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key }, body: JSON.stringify({ content: "[[slow]] [[long]] go" }) }).then((res) => res.text(), () => "");
  await page.until("document.querySelector('[data-work-rail-live]')?.innerText.includes('item 4')", 15_000);
  // This answer is asked for before the end and arrives after it, ahead of the one with the reply.
  await resync();
  await sandbox.api("POST", `/api/threads/${threads[2].id}/stop`);
  await elsewhere;
  check("a stopped reply stays, and stays stopped, while its saved copy loads", await page.until(`!document.querySelector('[data-work-rail-live]') && ${lastRow}.includes("You stopped this reply")`, 10_000) && (await page.ev("window.__blinks")) === 0, await page.ev("window.__blinks"));
  await page.ev("window.__restore()");

  // The page reloads the thread while a turn runs, and that answer arrives after the turn has ended.
  await say("[[slow]] [[long]] go");
  await page.until("document.querySelector('[data-work-rail-live]')?.innerText.includes('Part 0')", 15_000);
  await resync(`
    const real = window.fetch;
    window.fetch = async (url, init) => {
      const res = await real(url, init);
      if (!/\\/state/.test(url)) return res;
      window.fetch = real;
      window.__asked = 1;
      await new Promise((give) => { window.__give = give; });
      return res;
    }`);
  await page.until("window.__asked");
  await page.click("[data-stop-turn-btn]");
  const over = `!document.querySelector('[data-stop-turn-btn]') && ${lastRow}.includes("You stopped this reply")`;
  await page.until(over, 10_000);
  await page.ev("(async()=>{__give();await new Promise((r)=>setTimeout(r,300))})()");
  check("an answer from before the end doesn't bring the turn back", await page.ev(over), [await page.ev(lastRow)]);

  await say("[[slow]] [[long]] go");
  await page.until("document.querySelector('[data-work-rail-live]')?.innerText.includes('Part 0')", 15_000);
  await page.ev("(()=>{const hear=window.__hear=__socket.onmessage;__socket.onmessage=(message)=>{if(!/turn_complete|stopped|\"done\"/.test(message.data))hear(message)}})()");
  await sandbox.api("POST", `/api/threads/${threads[2].id}/stop`);
  await resync();
  check("a turn whose end was missed doesn't run forever", await page.until(over, 5_000), [await page.ev(lastRow)]);
  await page.ev("void (__socket.onmessage = __hear)");

  await open(threads[1]);
  await say("[[slow]] [[long]] go");
  await page.until("document.querySelector('[data-work-rail-live]')?.innerText.includes('Part 0')", 10_000);
  await page.settled();
  check("a streaming reply is followed", (await fromEnd()) <= 1, await fromEnd());
  await wheel(-90);
  const reading = await place();
  const grown = await page.ev(`${SCROLLER}.scrollHeight`);
  await page.until(`${SCROLLER}.scrollHeight > ${grown + 60}`, 10_000);
  check("scrolling up a little stops that and stays put", (await place()) === reading, [reading, await place()]);
  await page.click("[data-stop-turn-btn]");
  await idle();
  check("the page doesn't move when the reply ends", (await place()) === reading, [reading, await place()]);
  await page.ev(`${SCROLLER}.scrollTop=1e9`);
  await page.settled();
  check("the message box doesn't cover the last message", await page.ev(`[...document.querySelectorAll('[data-timeline-item-id]')].at(-1).getBoundingClientRect().bottom <= document.querySelector('[data-composer-width]').getBoundingClientRect().top`));
  await say("short");
  await page.until("document.querySelector('[data-stop-turn-btn]')");
  await idle();
  await page.settled();
  check("a finished reply is fully on screen", (await fromEnd()) <= 1, await fromEnd());

  await open(threads[3]);
  check("a thread opens at its newest message", (await fromEnd()) <= 1, await fromEnd());
  for (let i = 0; i < 3; i++) await wheel(-700);
  const left = await place();
  await open(threads[2]);
  await open(threads[3]);
  check("going back to a thread finds the same place", (await place()) === left, [left, await place()]);

  const redraw = `window.dispatchEvent(new CustomEvent("nb-composer-insert",{detail:{text:"x"}}))`;
  await page.ev(`(async()=>{const e=${SCROLLER};e.scrollTop=1e9;${redraw};await new Promise((r)=>setTimeout(r))})()`);
  await page.settled();
  check("a redraw doesn't undo a scroll", (await fromEnd()) <= 1, await fromEnd());

  await page.key("f", "m");
  await page.until("document.querySelector('[data-thread-find-input]')");
  await page.type("lone narwhal");
  const status = "document.querySelector('[data-thread-find-bar] [role=status]').innerText";
  check("find reaches the oldest messages, through formatting", await page.until(`${status} === "1 of 1 message" && [...(CSS.highlights.get("nb-find-current") ?? [])][0]?.toString() === "lone narwhal"`, 15_000), [await page.ev(status)]);
  await page.settled();
  check("and shows the words on screen", await page.ev(`(()=>{const b=[...CSS.highlights.get("nb-find-current")][0].getBoundingClientRect(),v=${SCROLLER}.getBoundingClientRect();return b.top>v.top&&b.bottom<document.querySelector('[data-composer-width]').getBoundingClientRect().top})()`));
  await page.key("Escape");
  check("Escape closes find and its marks", await page.until("!document.querySelector('[data-thread-find-bar]') && CSS.highlights.size === 0"));

  // The page asks for thread answers without tool output and loads that when a step is opened.
  const { identifier } = await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `
    const real = window.fetch; let tries = 0;
    window.fetch = async (url, init) => {
      if (/\\/api\\/messages\\/.+\\/tools/.test(url)) return tries++ ? Response.json({ tools: window.__tools }) : Response.json({ error: "the disk is busy" }, { status: 500 });
      const res = await real(url, init);
      if (!/\\/state\\?.*tools=brief/.test(url)) return res;
      const state = await res.json();
      for (const item of state.timeline) {
        const meta = JSON.parse(item.metadata_json);
        if (!meta.tools?.length) continue;
        window.__tools = [{ ...meta.tools[0], output: "the whole result" }];
        item.metadata_json = JSON.stringify({ ...meta, tools: meta.tools.map(({ output, ...tool }) => ({ ...tool, has_output: true })) });
      }
      return Response.json(state);
    };` });
  await page.goto(`/?project=${project.id}&thread=${threads[2].id}`);
  await page.until("document.querySelector('[data-work-rail-completed] button')");
  await page.ev("[...document.querySelectorAll('[data-work-rail-completed] button')].at(-1).click()");
  await page.until("document.querySelector('[data-tool-step] button')");
  await page.ev("[...document.querySelectorAll('[data-tool-step] button')].at(-1).click()");
  const step = "[...document.querySelectorAll('[data-tool-step]')].at(-1)";
  check("a result that can't be loaded says why", await page.until(`${step}.innerText.includes("the disk is busy")`), await page.ev(`${step}.innerText`));
  await page.ev(`[...${step}.querySelectorAll("button")].find((button) => button.innerText === "Try again").click()`);
  check("and loads on another try", await page.until(`${step}.innerText.includes("the whole result")`), await page.ev(`${step}.innerText`));
  await page.send("Page.removeScriptToEvaluateOnNewDocument", { identifier });

  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
