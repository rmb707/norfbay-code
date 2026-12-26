// Writing in the message box: earlier messages, messages put aside, quotes, @, long pastes, lists, going back, and suggestions.
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { indent, newLine } from "../../src/composer/typing.ts";
import { joinDrafts, shortMessage, toDraft, toMessage } from "../../src/composer/message.ts";
import { DIALOG, button, poll } from "../helpers.mjs";

const BOX = "document.querySelector('.nb-composer-input')";
const COMMAND = process.platform === "darwin" ? "m" : "c";

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const [first, second, third] = threads;
  const page = await chrome.page(sandbox.base);
  const open = async (id, on = page) => {
    await on.goto(`/?project=${project.id}&thread=${id}`);
    await on.until(BOX);
    await on.settled();
    await on.click(".nb-composer-input");
  };
  const text = () => page.ev(`${BOX}.value`);
  const holds = (value) => page.until(`${BOX}.value === ${JSON.stringify(value)}`);
  const empty = async () => {
    await page.key("a", COMMAND);
    await page.key("Backspace");
  };
  const paste = (value) => page.ev(`(()=>{const d=new DataTransfer();d.setData('text/plain',${JSON.stringify(value)});${BOX}.focus();${BOX}.dispatchEvent(new ClipboardEvent('paste',{clipboardData:d,bubbles:true,cancelable:true}))})()`);
  const list = (name) => `document.querySelector('[data-pick-list=${JSON.stringify(name)}]')`;
  const rows = (name) => page.ev(`[...(${list(name)}?.querySelectorAll('[role=option]') ?? [])].map(e => e.firstElementChild.nextElementSibling.textContent)`);
  const idle = "!document.querySelector('[data-stop-turn-btn]')";
  const lastPrompt = () => JSON.stringify(sandbox.model.requests.at(-1)?.messages.at(-1));

  // What a message is made of, without a browser.
  const draft = {
    text: "Compare @Fix login with this", snippets: [], mentions: [{ label: "Fix login", href: "nb-thread://t1" }],
    quotes: [{ id: "q", threadId: "t", messageId: "m", text: "one\n\ntwo", note: "why?" }],
    attachments: [{ id: "a", filename: "a b.png", mime_type: "image/png", path: "/tmp/a b.png", preview_url: "", is_image: true }, { id: "b", filename: "src", mime_type: "inode/directory", path: "/tmp/src", preview_url: "", is_image: false }],
    comments: [], notes: [],
  };
  const comment = { id: "c", path: "src/app.ts", from: 3, to: 3, side: "new", quote: "const gap = 1;", text: "Make this 8" };
  const back = toDraft(toMessage(draft));
  check("a sent message can be edited again", back.text === draft.text && back.quotes[0].text === "one\n\ntwo" && back.quotes[0].note === "why?" && back.mentions[0].href === "nb-thread://t1" && back.attachments.map((a) => a.path).join() === "/tmp/a b.png,/tmp/src", back);
  check("a command stays in front of a quote", toMessage({ ...draft, text: "/btw why" }).startsWith("/btw why\n\n>"));
  check("a title has no links in it", shortMessage(toMessage({ ...draft, quotes: [] })) === "Compare @Fix login with this");
  check("comments on the code follow the words", toMessage({ ...draft, quotes: [], attachments: [], comments: [comment] }).endsWith("[@Fix login](nb-thread://t1) with this\n\nComment on the code:\n\n1. `src/app.ts:3`\n```\nconst gap = 1;\n```\nMake this 8"));
  const styled = { selector: "main > div#one", html: '<div id="one">\n  One</div>', text: "One", styles: { color: "rgb(0, 0, 0)", "font-size": "16px" }, url: "http://localhost:5173/", view: { width: 1280, height: 800 } };
  const notes = [
    { ...styled, note: "Bigger\n\nand bolder", picture: { path: "/tmp/one.jpg" }, origin: { components: ["Card", "Page"], file: "src/Card.tsx", line: 7, in_project: true } },
    { ...styled, note: "Same width", parts: ["button", "button"], text: "" },
    { ...styled, note: "From a library", html: "<pre>````\nStyles: none\n```</pre>", origin: { components: ["Chart"], file: "lib/chart.js", line: null, in_project: false } },
  ];
  const remarks = toDraft(toMessage({ ...draft, comments: [comment, { ...comment, side: "old", from: 1, to: 4, text: "Why?\n\nIt worked" }], notes }));
  const kept = remarks.notes.map(({ note, selector, html, styles, picture, origin, parts }) => ({ note, selector, html, styles, picture: picture?.path, origin, parts }));
  check("remarks on code and pages come back as they were", remarks.text === draft.text && remarks.attachments.length === 2 && remarks.comments[0].text === "Make this 8" && remarks.comments[1].text === "Why?\n\nIt worked" && remarks.comments[1].side === "old" && remarks.comments[1].to === 4 && JSON.stringify(kept) === JSON.stringify(notes.map(({ note, selector, html, styles, picture, origin, parts }) => ({ note, selector, html, styles, picture: picture?.path, origin, parts }))), [remarks, kept]);
  check("and text that only looks like it stays text", toDraft("Comment on the code:\n\nnone").text === "Comment on the code:\n\nnone");
  check("nothing is lost when two drafts meet", joinDrafts(draft, { ...draft, text: "And this" }).text === "Compare @Fix login with this\n\nAnd this");
  const after = (value, edit) => edit && value.slice(0, edit.start) + edit.text + value.slice(edit.end);
  const line = (value) => after(value, newLine(value, value.length, value.length));
  const lists = [["- a", "- a\n- "], ["9. a", "9. a\n10. "], ["- [x] a", "- [x] a\n- [ ] "], ["- a\n- ", "- a\n"], ["> a", "> a\n> "], ["```js", "```js\n\n```"], ["```\n  a", "```\n  a\n  "], ["a", null]];
  check("lists, quotes and code go on in a new line", lists.every(([from, to]) => line(from) === to), lists.map(([from]) => line(from)));
  check("Tab moves a list item in and out, and nothing else", after("- a", indent("- a", 3, 3, false)) === "  - a" && after("  - a", indent("  - a", 5, 5, true)) === "- a" && indent("a", 1, 1, false) === null);

  // Earlier messages
  await open(first.id);
  await page.key("ArrowUp");
  const newest = await text();
  await page.key("ArrowUp");
  check("↑ brings back what was sent, newest first", newest === "Please update the login header, step 12." && (await text()) === "Please update the login header, step 11.", [newest, await text()]);
  for (let i = 0; i < 12; i++) await page.key("ArrowUp");
  check("up to the first one", await holds("Please update the login header, step 1."), await text());
  await page.key("ArrowDown");
  check("↓ goes forward", await holds("Please update the login header, step 2."), await text());
  await page.type("!");
  await page.key("ArrowDown");
  check("after an edit it is a draft like any other", (await text()) === "Please update the login header, step 2.!", await text());
  await empty();
  await page.key("ArrowUp");
  await page.key("Escape");
  check("Escape empties the box again", await holds(""));

  // Lists and brackets, typed
  await page.type("- one");
  await page.key("Enter", "s");
  await page.type("two");
  await page.key("Tab");
  check("a list goes on while typing", (await text()) === "- one\n  - two", await text());
  await page.key("z", COMMAND);
  check("undo takes one step back", (await text()) === "- one\n- two", await text());
  await empty();
  await page.type("gap");
  await page.ev(`${BOX}.setSelectionRange(0,3)`);
  await page.key("(", "s");
  await page.type("max");
  check("a bracket goes around what is selected", (await text()) === "(max)", await text());
  await empty();
  await page.send("Input.imeSetComposition", { text: "かな", selectionStart: 2, selectionEnd: 2 });
  await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Enter", windowsVirtualKeyCode: 229 });
  await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "ArrowUp", windowsVirtualKeyCode: 229 });
  check("choosing a word in Japanese sends and changes nothing", (await text()) === "かな", await text());
  await page.send("Input.insertText", { text: "仮名" });
  await empty();

  // Put aside, with a comment that was made in another window
  const chips = "document.querySelectorAll('[data-pasted-snippet-chip], [data-review-comments-chip]').length";
  await page.type("half a thought");
  await paste("a line\n".repeat(20));
  await page.ev(`(() => { const key = "nb-review-comments:v1"; localStorage.setItem(key, JSON.stringify({ [${JSON.stringify(first.id)}]: [${JSON.stringify(comment)}] })); window.dispatchEvent(new StorageEvent("storage", { key })); })()`);
  const whole = await page.until(`${chips} === 2`);
  await page.key("s", COMMAND);
  check("⌘S puts the message aside", whole && await page.until(`${BOX}.value === '' && ${chips} === 0`));
  await page.type("another one");
  await page.key("s", COMMAND);
  await holds("");
  await sandbox.restart("SIGTERM");
  const phone = await chrome.page(sandbox.base, "laptop");
  await open(second.id, phone);
  await phone.key("s", COMMAND);
  check("both are there on another device, after a restart", await phone.until(`${list("Messages put aside")}?.querySelectorAll('[role=option]').length === 2`));
  await phone.key("ArrowDown");
  await phone.key("Enter");
  check("the chosen one comes back whole", await phone.until(`${BOX}.value === 'half a thought' && ${chips} === 2`));
  await phone.close();
  await open(second.id);
  await empty();
  await page.ev("document.querySelector('[data-pasted-snippet-chip] [aria-label^=Remove]')?.click()");
  await page.ev("localStorage.removeItem('nb-review-comments:v1'), window.dispatchEvent(new StorageEvent('storage', { key: 'nb-review-comments:v1' }))");
  await page.click(".nb-composer-input");
  await page.key("s", COMMAND);
  check("a single one comes back at once", await holds("another one"), await text());
  await empty();

  // Quotes
  await open(first.id);
  const select = (words) => page.ev(`(()=>{
    const row=[...document.querySelectorAll('[data-reply]')].at(-1); row.scrollIntoView({block:'center'});
    const w=document.createTreeWalker(row.querySelector('[data-message-text]'),NodeFilter.SHOW_TEXT);
    while(w.nextNode()){const i=w.currentNode.nodeValue.indexOf(${JSON.stringify(words)});if(i>=0){const r=document.createRange();r.setStart(w.currentNode,i);r.setEnd(w.currentNode,i+${words.length});getSelection().removeAllRanges();getSelection().addRange(r);return true}}})()`);
  await select("Spacing is 8 px");
  check("selected words offer a quote", await page.until("document.querySelector('[data-selection-bar]')"));
  await page.click("[data-quote]");
  check("the quote stands above the text", await page.until("document.querySelector('[data-quote-chip]')?.innerText.includes('Spacing is 8 px')"));
  check("and the bar is gone", !(await page.ev("!!document.querySelector('[data-selection-bar]')")));
  await page.click("[data-quote-chip] input");
  await page.type("why 8?");
  await page.key("Enter");
  check("Enter in the note goes on in the box", await page.until(`document.activeElement === ${BOX}`));
  await page.ev("document.querySelector('[data-timeline-item-id]').scrollIntoView();0");
  await page.click("[data-quote-chip] button");
  check("the quote leads back to its words", await page.until("[...(CSS.highlights.get('nb-find-current') ?? [])].some((r) => r.toString() === 'Spacing is 8 px')"));
  await page.click(".nb-composer-input");
  await page.type("Use 12 instead");
  await page.key("Enter");
  check("the agent gets quote, note and text", await poll(() => /> Spacing is 8 px\\n— \[from an earlier message\]\(nb-message:.*why 8\?\\n\\nUse 12 instead/.test(lastPrompt())), lastPrompt());
  check("and the page shows them as they were written", await page.until("document.querySelector('[data-sent-quote]')?.parentElement.innerText.includes('why 8?')"));
  await page.until(idle);
  await select("header");
  await page.until("document.querySelector('[data-selection-bar]')");
  await page.click("[data-ask-about]");
  check("a side question starts with /btw", await page.until(`${BOX}.value === '/btw ' && document.querySelector('[data-quote-chip]')`));
  await page.click("[data-quote-chip] [aria-label^=Remove]");
  await empty();

  // @
  await page.type("Look at @app");
  check("@ finds a file", await page.until(`${list("Agents, files, threads, models and prompts")}?.innerText.includes('app.ts')`));
  await page.key("Enter");
  check("and writes its path", await holds("Look at @src/app.ts "), await text());
  await page.type("and @Thread-3");
  check("a thread too", await page.until(`${list("Agents, files, threads, models and prompts")}?.querySelector('[data-pick="thread:${third.id}"]')`), await rows("Agents, files, threads, models and prompts"));
  await page.key("Tab");
  check("under its title", (await text()) === "Look at @src/app.ts and @Thread 3 about the header " && (await page.ev("!!document.querySelector('[data-mention-layer]')")), await text());
  await page.key("Enter");
  check("the agent gets a reference it can follow", await poll(() => lastPrompt().includes(`](nb-thread://${third.id})`) && lastPrompt().includes("read_thread")), lastPrompt());
  await page.until(idle);
  await page.type("Proofread the diff for typos");
  await page.click("[data-composer-more]");
  await page.click("[data-more-item=save-prompt]");
  await page.until("document.body.innerText.includes('Saved as')");
  await empty();
  await page.type("@proofread");
  await page.until(`${list("Agents, files, threads, models and prompts")}?.innerText.includes('Saved prompts')`);
  await page.key("Enter");
  check("a saved prompt is written out", await holds("Proofread the diff for typos"), await text());
  await empty();
  await page.ev(`(${BOX}.focus(), document.execCommand("insertText", false, "@proofread"), new Promise((done) => setTimeout(done, 0)).then(() => ${BOX}.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))))`);
  check("Enter may come before the list does", await holds("Proofread the diff for typos"), await text());
  await empty();

  // Pasting
  const long = "a long line of text\n".repeat(2000);
  await paste(long);
  check("a very long paste becomes a file", await page.until("document.querySelector('[data-composer-attachment]:not([aria-busy])')?.innerText.includes('.txt')"));
  await page.click("[data-composer-attachment] [aria-label^=Remove]");
  await page.ev(`${BOX}.dispatchEvent(new KeyboardEvent('keydown',{key:'V',ctrlKey:true,shiftKey:true,bubbles:true}))`);
  check("⇧⌘V leaves it to the browser as text", (await page.ev(`(()=>{const d=new DataTransfer();d.setData('text/plain',${JSON.stringify("word ".repeat(9000))});return ${BOX}.dispatchEvent(new ClipboardEvent('paste',{clipboardData:d,bubbles:true,cancelable:true}))})()`)) === true);
  await paste(`[Project 1 / Thread 2](nb-thread://${second.id})`);
  check("a copied reference shows as a name", await holds("@Project 1 / Thread 2"), await text());
  await empty();
  await page.ev(`(async()=>{const c=document.createElement('canvas');c.width=5200;c.height=2600;c.getContext('2d').fillRect(0,0,5200,2600);const b=await new Promise(r=>c.toBlob(r,'image/png'));const d=new DataTransfer();d.items.add(new File([b],'big.png',{type:'image/png'}));${BOX}.dispatchEvent(new ClipboardEvent('paste',{clipboardData:d,bubbles:true,cancelable:true}))})()`);
  await page.until("document.querySelector('[data-composer-attachment]:not([aria-busy])')", 15_000);
  check("a big picture is made smaller", (await page.ev("(async()=>{const i=new Image();i.src=document.querySelector('[data-composer-attachment] img').src;await i.decode();return i.naturalWidth})()")) === 2576);
  await page.click("[data-composer-attachment] [aria-label^=Remove]");

  // The queue
  await page.type("[[slow]] [[long]] Work for a while");
  await page.key("Enter");
  await page.until("document.querySelector('[data-stop-turn-btn]')");
  for (const message of ["first in line", "second in line"]) {
    await page.type(message);
    await page.key("Enter", COMMAND);
    await holds("");
  }
  await page.until("document.querySelectorAll('[data-queued-item]').length === 2");
  await page.key("ArrowUp", "a");
  check("⌥↑ takes the newest message out of the queue", (await holds("second in line")) && (await page.until("document.querySelectorAll('[data-queued-item]').length === 1")));
  await page.type(" again");
  await page.key("Enter");
  check("sending puts it back there", (await page.until("document.querySelectorAll('[data-queued-item]').length === 2")) && (await page.ev("[...document.querySelectorAll('[data-queued-item]')].at(-1).innerText.includes('second in line again')")));
  await page.type("something else");
  await page.click("[data-queued-edit]");
  check("what was in the box is put aside for it", (await holds("first in line")) && (await page.until("document.body.innerText.includes('is put aside')")));
  await empty();
  await page.key("s", COMMAND);
  check("and comes back", await holds("something else"), await text());
  await empty();
  await page.click("[data-queued-remove]");
  // The turn may be over already on a busy computer.
  // Stop is back since the box is empty, and ignores a click in its first moment.
  await new Promise((resolve) => setTimeout(resolve, 400));
  await page.ev("document.querySelector('[data-stop-turn-btn]')?.click()");
  await page.until(idle);

  // Going back to a message
  await open(third.id);
  const file = join(dir, "README.md");
  const before = readFileSync(file, "utf8");
  await page.type("Change the readme");
  await page.key("Enter");
  await page.until("document.body.innerText.includes('Change the readme')");
  await page.until(idle);
  await poll(async () => (await sandbox.api("GET", `/api/threads/${third.id}/state`)).checkpoints.length > 0);
  writeFileSync(file, "# Changed\n");
  // Its button comes once the message is saved.
  const edits = "[...document.querySelectorAll('article[aria-label=You]')].find((a) => a.innerText.includes('Change the readme'))?.querySelector('[data-row-edit-btn]')";
  await page.until(`${idle} && ${edits}`);
  await page.ev(`${edits}.click()`);
  check("going back says what it deletes", await page.until(`${DIALOG}?.innerText.includes('deleted for good')`));
  check("keeping the files is the first choice", await page.until(`${DIALOG}.querySelector('[data-edit-files=keep]')?.checked`));
  await page.ev(`${DIALOG}.querySelector('[data-edit-files=back]').click()`);
  check("the files to put back are named", await page.until(`${DIALOG}.innerText.includes('README.md')`));
  await page.ev(`${DIALOG}.querySelector('[data-edit-from-here-confirm]').click()`);
  check("the message is in the box again", (await holds("Change the readme")) && readFileSync(file, "utf8") === before, await text());
  check("and no longer in the thread", await page.until("![...document.querySelectorAll('article')].some((a) => a.innerText.includes('Change the readme'))"));
  await page.ev(`${button("Undo for files")}.click()`);
  // Git takes a file away and writes it anew, so for a moment there is none.
  const read = () => { try { return readFileSync(file, "utf8"); } catch { return null; } };
  check("the files can be had back", await poll(() => read() === "# Changed\n"));
  await page.key("Enter");
  // Below this message, not the button of an earlier reply.
  await page.until(`${idle} && (() => { const rows = [...document.querySelectorAll('article')]; const at = rows.findLastIndex((a) => a.innerText.includes('Change the readme')); const again = at < 0 ? null : rows.slice(at + 1).map((a) => a.querySelector('[data-assistant-other-model]')).find(Boolean); again?.click(); return Boolean(again); })()`);
  await page.until(`[...(${DIALOG}?.querySelectorAll('[aria-label=Model] option') ?? [])].some((o) => o.value === 'quick-1')`);
  await page.ev(`(()=>{const s=${DIALOG}.querySelector('[aria-label=Model]');Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype,'value').set.call(s,'quick-1');s.dispatchEvent(new Event('change',{bubbles:true}))})()`);
  await page.ev(`${DIALOG}.querySelector('[data-try-again-confirm]').click()`);
  check("another model answers the same message", await poll(() => sandbox.model.requests.at(-1)?.model === "quick-1" && lastPrompt().includes("Change the readme")), lastPrompt());
  await page.until(idle);

  // The next message
  const requests = sandbox.model.requests.length;
  await open(third.id);
  check("no next message is asked for until that is turned on", sandbox.model.requests.length === requests && !(await page.ev("!!document.querySelector('[data-suggestion]')")));
  const { harness } = await sandbox.api("GET", "/api/settings");
  await sandbox.api("PUT", "/api/settings/harness", { ...harness, suggest_replies: true });
  await page.type("[[say The tests are not run yet.]]");
  await page.key("Enter");
  check("then it stands in the empty box", await page.until("document.querySelector('[data-suggestion]')?.innerText.includes('Run the tests')", 15_000));
  await open(third.id);
  await page.until("document.querySelector('[data-suggestion]')");
  check("asked for once", sandbox.model.requests.length === requests + 2, sandbox.model.requests.length - requests);
  await page.key("Tab");
  check("Tab takes it", await holds("Run the tests"), await text());
  await empty();

  check("nothing broke", page.errors.length === 0, page.errors);
}
