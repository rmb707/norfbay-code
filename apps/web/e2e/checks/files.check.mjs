// Files and changes from start to end: find a file, change it, a conflict with the agent, comments that go out with
// a message, then the reply's changes, staging one line, committing, taking the commit back.
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import JSZip from "jszip";
import { button, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };

const FILE = "src/basket.ts";
const LINES = Array.from({ length: 60 }, (_, i) => `export const line${i + 1} = ${i + 1};`);

export default async function (kit) {
  const { sandbox, chrome, check } = kit;
  const { project, threads, dir } = sandbox.projects[0];
  const git = (...args) => execFileSync("git", ["-C", dir, ...args], { encoding: "utf8" });
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.com");
  mkdirSync(join(dir, "docs"));
  writeFileSync(join(dir, FILE), LINES.join("\n") + "\n");
  writeFileSync(join(dir, "docs/windows.txt"), "one\r\ntwo\r\n");
  chmodSync(join(dir, "docs/windows.txt"), 0o755);
  writeFileSync(join(dir, "docs/latin.txt"), "caf\xe9\n", "latin1");
  writeFileSync(join(dir, "docs/prices.csv"), 'name,price\n"Tea, green",3.20\n');
  writeFileSync(join(dir, "docs/page.html"), "<h1>Shop</h1><script>try { parent.document.title = 'taken'; } catch { document.body.append('kept out'); }</script>");
  writeFileSync(join(sandbox.root, "secret.txt"), "not yours\n");
  writeFileSync(join(dir, "docs/offer.docx"), await wordFile());
  writeFileSync(join(dir, "docs/broken.docx"), Buffer.from([0x50, 0x4b, 3, 4, 0, 0, 1, 2]));
  symlinkSync(join(sandbox.root, "secret.txt"), join(dir, "docs/link.txt"));
  git("add", ".");
  git("commit", "-qm", "Add a basket");
  git("checkout", "-qb", "feature");

  const page = await chrome.page(sandbox.base, "desktop");
  const it = { ...kit, page, dir, git, read: (path) => readFileSync(join(dir, path), "utf8"), url: `/?project=${project.id}&thread=${threads[1].id}` };
  await editing(it);
  await inAHurry(it);
  await keeping(it);
  await lookingAt(it);
  await commenting(it);
  await reviewing(it);
  check("no page errors in files", page.errors.length === 0, page.errors.join("; "));
}

/** A Word file with a heading, a table, a picture of one pixel, a link and another one that would run a script. */
function wordFile() {
  const run = (words, look = "") => `<w:r>${look && `<w:rPr>${look}</w:rPr>`}<w:t xml:space="preserve">${words}</w:t></w:r>`;
  const paragraph = (inside, style = "") => `<w:p>${style && `<w:pPr><w:pStyle w:val="${style}"/></w:pPr>`}${inside}</w:p>`;
  const link = (id, words) => `<w:hyperlink r:id="${id}">${run(words)}</w:hyperlink>`;
  const cell = (words) => `<w:tc>${paragraph(run(words))}</w:tc>`;
  const picture = `<w:r><w:drawing><wp:inline><wp:docPr id="1" name="Dot" descr="A dot"/><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="r3"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>`;
  const office = "http://schemas.openxmlformats.org";
  const kinds = `${office}/officeDocument/2006/relationships`;
  const zip = new JSZip();
  zip.file("[Content_Types].xml", `<Types xmlns="${office}/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>`);
  zip.file("_rels/.rels", `<Relationships xmlns="${office}/package/2006/relationships"><Relationship Id="r1" Type="${kinds}/officeDocument" Target="word/document.xml"/></Relationships>`);
  zip.file("word/_rels/document.xml.rels", `<Relationships xmlns="${office}/package/2006/relationships"><Relationship Id="r1" Type="${kinds}/hyperlink" Target="https://shop.example/tea" TargetMode="External"/><Relationship Id="r2" Type="${kinds}/hyperlink" Target="javascript:document.title='taken'" TargetMode="External"/><Relationship Id="r3" Type="${kinds}/image" Target="media/dot.png"/></Relationships>`);
  zip.file("word/media/dot.png", Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64"));
  zip.file("word/document.xml", `<w:document xmlns:w="${office}/wordprocessingml/2006/main" xmlns:r="${kinds}" xmlns:wp="${office}/drawingml/2006/wordprocessingDrawing" xmlns:a="${office}/drawingml/2006/main" xmlns:pic="${office}/drawingml/2006/picture"><w:body>${paragraph(run("Our offer"), "Heading1")}${paragraph(run("Answer ") + run("by Friday", "<w:b/>") + run(". See ") + link("r1", "the tea") + run(" or ") + link("r2", "this") + run("."))}<w:tbl><w:tr>${cell("Tea, green")}${cell("3.20")}</w:tr></w:tbl>${paragraph(picture)}</w:body></w:document>`);
  return zip.generateAsync({ type: "nodebuffer" });
}

const text = (selector) => `(document.querySelector(${JSON.stringify(selector)})?.textContent ?? "")`;
const EDITOR = "document.activeElement?.classList.contains('cm-content')";
const SAVED = "document.querySelector('[data-file-state]')?.dataset.fileState === 'saved'";

/** Opens a file by name, as with ⌘P. */
async function quickOpen(page, name) {
  const step = async (what, expression) => {
    if (!(await page.until(expression))) throw new Error(`${name}: ${what}. The keys are at ${await page.ev("document.activeElement?.outerHTML.slice(0, 200)")}`);
  };
  await page.key("p", process.platform === "darwin" ? "m" : "c");
  await step("the search for a file never opened", "document.querySelector('[data-quick-open] input') && document.querySelector('[data-quick-open] input') === document.activeElement");
  await page.type(name);
  await step("the file was never found", `${text("[data-quick-open] [role=option][aria-selected=true]")}.includes(${JSON.stringify(name)})`);
  await page.key("Enter");
  const isOpen = `document.querySelector('[data-file-view$="${name}"]') && !document.querySelector("[data-file-view][data-nb-loading]")`;
  await step("it never opened large", `document.querySelector("[data-file-side-panel]") && ${isOpen}`);
  // It opens large, which has a check of its own. From here on it is about files beside the thread.
  await page.click("[data-file-side-panel]");
  await step("it never got into the side panel", `!document.querySelector("[data-file-side-panel]") && ${isOpen}`);
}

/** A name and Enter in one go, while the files for the name are still on their way. */
async function inAHurry({ page, check }) {
  await page.key("p", process.platform === "darwin" ? "m" : "c");
  await page.until("document.querySelector('[data-quick-open] [role=option]')");
  await page.ev(`window.__fetch = window.fetch, window.__found = [], window.fetch = (url, init) => String(url).includes("/api/fs/search") ? new Promise((go) => window.__found.push(go)).then(() => window.__fetch(url, init)) : window.__fetch(url, init)`);
  await page.type("prices.csv");
  await page.until("window.__found.length");
  await page.key("Enter");
  check("Enter before the files are found opens none of the old list", await page.ev("Boolean(document.querySelector('[data-quick-open]')) && !document.querySelector('[data-file-side-panel]')"));
  await page.ev("window.fetch = window.__fetch, window.__found.forEach((go) => go())");
  check("the one that was typed opens once it is found", await page.until(`document.querySelector('[data-file-side-panel]') && document.querySelector('[data-file-view$="prices.csv"]') && !document.querySelector("[data-quick-open]")`));
  await page.key("Escape");
  await page.until("!document.querySelector('[data-file-side-panel]')");
}

/** Holds saving back, so that something else can happen first. */
const holdSaves = (page) => page.ev(`window.__fetch = window.fetch, window.__save = null, window.fetch = (url, init) => init?.method === "PUT" ? new Promise((go) => { window.__save = go; }).then(() => window.__fetch(url, init)) : window.__fetch(url, init)`);
const letSavesGo = (page) => page.ev("window.fetch = window.__fetch, window.__save()");

async function editing({ page, check, dir, read, url }) {
  await page.goto(url);
  await quickOpen(page, "basket.ts");
  check("a file opens by its name, ready to type", await page.until(EDITOR));
  await page.type("// typed\n");
  check("what is typed saves itself", await poll(() => read(FILE).startsWith("// typed\nexport const line1")));
  await page.until(SAVED);

  writeFileSync(join(dir, FILE), "// by the agent\n" + LINES.join("\n") + "\n");
  check("a change by the agent shows up", await page.until(`${text(".cm-content")}.includes("by the agent")`, 10_000));

  await holdSaves(page);
  await page.type("mine ");
  await page.until("window.__save");
  writeFileSync(join(dir, FILE), "// by the agent again\n");
  await letSavesGo(page);
  check("two changes at once are both kept", (await page.until("document.querySelector('[data-file-conflict]')")) && read(FILE) === "// by the agent again\n");
  await page.goto(url + "&panel=files");
  check("also after a reload", (await page.until("document.querySelector('[data-file-conflict]')")) && (await page.until(`${text(".cm-content")}.includes("mine")`)));
  await page.click(".cm-line");
  await page.type("later ");
  await page.ev(`${button("Compare")}.click()`);
  await page.until(`${button("Back to my text")} && ${text("[data-file-view]")}.includes("by the agent again")`);
  await page.settled();
  await page.ev(`${button("Back to my text")}.click()`);
  await page.until(`!${text("[data-file-view]")}.includes("by the agent again")`);
  await page.click(".cm-line");
  await page.type("and more ");
  check("what is typed meanwhile is still there after comparing", await page.ev(`["later ", "and more "].every((part) => ${text(".cm-content")}.includes(part))`));
  await page.click("[data-file-keep=mine]");
  check("one of them can be chosen", await poll(() => ["mine", "later ", "and more ", "line60"].every((part) => read(FILE).includes(part))), read(FILE).slice(0, 80));
  await page.until(SAVED);

  await quickOpen(page, "windows.txt");
  await page.until(`${EDITOR} && ${text(".cm-content")}.includes("two")`);
  await page.type("zero\n");
  check("line endings stay as they were", await poll(() => read("docs/windows.txt") === "zero\r\none\r\ntwo\r\n"));
  check("two open files are tabs", await page.until("document.querySelectorAll('[data-file-tab]').length === 2"));

  await page.key("Escape");
  await page.key("Tab");
  check("Escape and Tab lead out of the text", !(await page.ev(EDITOR)));
}

/** What is typed gets into the file, whatever happens to the file or its tab meanwhile. */
async function keeping({ page, check, dir, read, url }) {
  const NOTE = "docs/windows.txt";
  const conflict = "document.querySelector('[data-file-conflict]')";
  await holdSaves(page);
  await page.click(".cm-line");
  await page.key("Home");
  await page.type("first\n");
  await page.until("window.__save");
  await page.type("second\n");
  await page.click('[aria-label="Close windows.txt"]');
  await letSavesGo(page);
  check("a tab that closes during a save saves the rest too", await poll(() => read(NOTE).startsWith("first\r\nsecond\r\n")), read(NOTE));

  await quickOpen(page, "windows.txt");
  await page.until(`${EDITOR} && ${text(".cm-content")}.includes("second")`);
  await page.type("third\n");
  await page.goto(url + "&panel=files");
  check("a reload right after typing loses nothing", (await page.until(`${text(".cm-content")}.includes("third") && ${SAVED}`)) && read(NOTE).includes("third"));
  writeFileSync(join(dir, NOTE), "by the agent\r\n");
  await page.goto(url + "&panel=files");
  check("and is no conflict with what the agent does later", (await page.until(`${text(".cm-content")}.includes("by the agent")`)) && !(await page.ev(`Boolean(${conflict})`)));

  rmSync(join(dir, NOTE));
  await page.until(conflict, 10_000);
  writeFileSync(join(dir, NOTE), "by the agent\r\n", { mode: 0o755 });
  check("a deleted file that comes back is simply open again", await page.until(`!${conflict}`, 10_000));
  rmSync(join(dir, NOTE));
  await page.until(conflict, 10_000);
  await page.click("[data-file-keep=mine]");
  await poll(() => existsSync(join(dir, NOTE)));
  await page.until(SAVED);
  check("put back, it is what it was", read(NOTE) === "by the agent\r\n" && (statSync(join(dir, NOTE)).mode & 0o777) === 0o755);

  // Neither the daemon nor the browser takes the text.
  await page.ev(`window.__fetch = window.fetch, window.fetch = (url, init) => init?.method === "PUT" ? Promise.reject(new TypeError("Failed to fetch")) : window.__fetch(url, init);
    window.__setItem = Storage.prototype.setItem;
    Storage.prototype.setItem = function (key, value) { if (key.startsWith("nb-unsaved-files")) throw new Error("full"); window.__setItem.call(this, key, value); }`);
  await page.click(".cm-line");
  await page.type("large ");
  check("a text that can't be kept says so", await page.until(`${text("[data-file-failed]")}.includes("leave this window open")`), await page.ev(text("[data-file-failed]")));
  await page.click('[aria-label="Close windows.txt"]');
  await quickOpen(page, "windows.txt");
  check("and is still there when its tab is closed", await page.until(`${text(".cm-content")}.includes("large ")`));
  await page.ev(`window.fetch = window.__fetch, Storage.prototype.setItem = window.__setItem, ${button("Try again")}.click()`);
  check("until it can be saved", await poll(() => read(NOTE).includes("large ")));
}

async function lookingAt({ page, check }) {
  await quickOpen(page, "prices.csv");
  check("a CSV file is a table", await page.until("[...document.querySelectorAll('[data-file-view] [role=table] *')].some((cell) => cell.textContent === 'Tea, green')"));
  await quickOpen(page, "page.html");
  await page.click("[data-file-preview]");
  check("a page can't reach the app", (await page.until("document.querySelector('[data-file-view] iframe')?.getAttribute('sandbox') === 'allow-scripts'")) && (await page.ev("document.title !== 'taken'")));
  await quickOpen(page, "offer.docx");
  const word = "document.querySelector('[data-word-document]')";
  check("a Word file can be read", await page.until(`${word}?.querySelector("h1")?.textContent === "Our offer"`, 15_000));
  const parts = await page.ev(`[${word}.querySelectorAll("td").length, ${word}.querySelector("strong")?.textContent, ${word}.querySelector("img")?.naturalWidth, [...${word}.querySelectorAll("a")].map((a) => a.href).join()]`);
  check("with its table, its picture and only links that are safe", parts.join("|") === "2|by Friday|1|https://shop.example/tea", parts);
  await page.ev(`${word}.parentElement.focus()`);
  await page.key("=", process.platform === "darwin" ? "m" : "c");
  check("it comes closer like any text", await page.until(`Number(${word}.style.zoom) > 1`), await page.ev(`${word}.style.zoom`));
  if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/word.jpg`);
  await quickOpen(page, "broken.docx");
  check("a broken one says so", await page.until(`${text("[data-file-view]")}.includes("This document can’t be shown here.")`, 15_000), await page.ev(text("[data-file-view]")));
  await quickOpen(page, "link.txt");
  check("a link out of the project can't be changed", await page.until("document.querySelector('[data-file-view$=\"link.txt\"] .cm-content')?.contentEditable !== 'true'"));
}

async function commenting({ page, check, sandbox, url }) {
  await quickOpen(page, "basket.ts");
  await page.until(`${EDITOR} && ${text(".cm-content")}.includes("mine")`);
  // The first line, then two more with Shift.
  await page.key("Home");
  await page.key("ArrowDown", "s");
  await page.key("ArrowDown", "s");
  await page.key("End", "s");
  await page.key("m", process.platform === "darwin" ? "am" : "ac");
  await page.until("document.activeElement?.matches('[data-diff-comment-input]')");
  await page.type("Say what this is for.");
  await page.click("[data-diff-comment-submit]");
  check("a comment waits on the message box", await page.until(`${text("[data-review-comments-chip]")} === "1 comment"`));
  await page.goto(url + "&panel=files");
  check("and survives a reload", (await page.until("document.querySelector('[data-diff-inline-comment]')")) && (await page.until(`${text("[data-review-comments-chip]")} === "1 comment"`)));
  check("line numbers stay beside their lines below it", await page.until(`(() => {
    const top = (element) => element.getBoundingClientRect().top;
    const numbers = [...document.querySelectorAll(".cm-lineNumbers .cm-gutterElement")];
    return [...document.querySelectorAll(".cm-line")].slice(0, 10).every((line, i) => Math.abs(top(line) - top(numbers.find((number) => number.textContent === String(i + 1)))) < 2);
  })()`));
  await page.click("[data-review-comments-chip]");
  await page.click('[data-review-comments] [aria-label="Edit comment"]');
  await page.until("document.activeElement?.closest('[data-review-comments]')");
  await page.type(" Please");
  await page.key("Enter", "c");
  await page.until(`${text("[data-review-comments]")}.includes("Please")`);

  await page.click("textarea.nb-composer-input");
  await page.type('[[tool write_file {"path":"src/stock.ts","content":"export const stock = [];\\n"}]]');
  await page.key("Enter");
  check("it goes out with the message, with file, lines and text", await poll(() => sandbox.model.requests.some((request) => {
    const sent = JSON.stringify(request);
    return sent.includes("`src/basket.ts:1-3`") && sent.includes("mine") && sent.includes("Say what this is for. Please");
  }), 15_000));
  check("then the message box is empty", await page.until("!document.querySelector('[data-review-comments-chip]')"));
}

async function reviewing({ page, check, dir, read, git, url }) {
  check("the agent added a file", await poll(() => existsSync(join(dir, "src/stock.ts")), 15_000));
  const source = async (from) => {
    await page.click("[data-diff-source-trigger]");
    const there = await page.until(`document.querySelector('[data-diff-source="${from}"]')`);
    if (there) await page.click(`[data-diff-source="${from}"]`);
    return there && page.until("!document.querySelector('[data-diff-inspector][data-nb-loading]')");
  };
  const files = "[...document.querySelectorAll('[data-diff-file]')].map((row) => row.dataset.diffFile).join()";
  await page.goto(url + "&panel=diff");
  await page.until("document.querySelector('[data-diff-file]')");
  check("what isn't committed is listed", (await page.ev(files)) === "docs/windows.txt,src/basket.ts,src/stock.ts", await page.ev(files));
  check("the reply shows only what it changed", (await source("reply")) && (await page.until(`${files} === "src/stock.ts"`)), await page.ev(files));
  await source("uncommitted");

  writeFileSync(join(dir, FILE), LINES.map((line, i) => (i === 9 ? "export const ten = 'needle';" : i === 49 ? "export const fifty = 'needle';" : line)).join("\n") + "\n");
  git("checkout", "--", "docs/windows.txt");
  writeFileSync(join(dir, "docs/latin.txt"), "th\xe9\n", "latin1");
  await page.ev("localStorage.setItem('nb-diff-side-by-side', 'off')");
  await page.goto(url + "&panel=diff");
  const line = (words) => `[...document.querySelectorAll("[data-diff-line]")].find((row) => row.textContent.includes(${JSON.stringify(words)}))`;
  const commentOn = (words) => page.ev(`${line(words)}.querySelector("[data-diff-line-comment-btn]").click()`);
  const writing = "document.querySelector('[data-diff-inspector] [data-diff-comment-input]')";
  await page.until(`${line("ten =")} && ${line("th")}`);
  check("parts of a file with other letters than UTF-8 stay out of reach", await page.ev(`!${line("th")}.closest("[data-diff-file]").querySelector("[data-diff-stage-hunk]") && ${line("ten =")}.closest("[data-diff-file]").querySelector("[data-diff-stage-hunk]") !== null`));

  await page.click("[data-diff-full-window]");
  await page.until(`document.querySelector('[data-diff-full-window][aria-pressed="true"]') && ${line("line9 =")}`);
  await commentOn("line9 =");
  await page.until(writing);
  await page.click("[data-diff-menu]");
  await page.until("document.querySelector('[role=menu]')");
  await page.ev("[...document.querySelectorAll('[role=menuitemradio]')].find((item) => item.textContent.includes('side by side')).click()");
  check("old and new go side by side while a line is chosen", await page.until(`${line("line9 =")}?.parentElement.classList.contains("grid") && !${writing}`));
  // A line chosen while the columns still have to go would be let go again.
  check("back in the side panel there is one column at once", await page.ev(`(async () => {
    document.querySelector("[data-diff-full-window]").click();
    await Promise.resolve();
    return Boolean(${line("ten =")}) && !${line("ten =")}.parentElement.classList.contains("grid");
  })()`));
  await page.until(`document.querySelector('[data-diff-full-window][aria-pressed="false"]') && ${line("ten =")}`);

  await commentOn("ten =");
  await page.until(writing);
  await page.type("Why ten?");
  const before = read(FILE);
  writeFileSync(join(dir, FILE), "// one\n// two\n" + before);
  await page.ev("window.dispatchEvent(new Event('focus'))");
  check("a chosen line stays the same line when the file changes", (await page.until(`${writing}?.getAttribute("aria-label") === "Comment on line 12" && ${writing}.value === "Why ten?"`)), await page.ev(`${writing}?.getAttribute("aria-label")`));
  writeFileSync(join(dir, FILE), before);
  await page.ev("window.dispatchEvent(new Event('focus'))");
  await page.until(`${writing}?.getAttribute("aria-label") === "Comment on line 10"`);
  await page.click("[data-diff-stage-lines]");
  check("one line can be staged", await poll(() => git("diff", "--cached").includes("ten =") && !git("diff", "--cached").includes("fifty =")));

  await page.until(`${text("[data-git-commit-btn]")}.includes("1 staged file") && !document.querySelector("[data-git-unstage-all]").disabled`);
  await page.ev("document.querySelector('[data-diff-inspector]').focus()");
  await page.key("f", "c");
  await page.until("document.activeElement?.closest('[data-diff-find]')");
  await page.type("NEEDLE");
  check("text is found in all changes", await page.until(`${text("[data-diff-find] [role=status]")} === "1 of 2 in 1 file"`), await page.ev(text("[data-diff-find] [role=status]")));
  await page.key("Escape");

  await page.click('[aria-label="Commit message"]');
  await page.type("Name the tenth");
  await page.key("Enter");
  check("only that line is committed", await poll(() => git("log", "-1", "-p", "--format=%s").startsWith("Name the tenth") && !git("show").includes("fifty =")));
  await page.until(`${button("Undo")} && !${button("Undo")}.disabled`);
  await page.ev(`${button("Undo")}.click()`);
  check("the commit can be taken back", await poll(() => git("log", "-1", "--format=%s").trim() === "Add a basket" && git("diff", "--cached").includes("ten =")));
  check("with its message", await page.until("document.querySelector('[data-git-commit-input]').value === 'Name the tenth'"));

  await page.until("document.querySelector('[data-git-unstage-all]')");
  writeFileSync(join(dir, ".git/MERGE_HEAD"), git("rev-parse", "HEAD"));
  await page.ev("window.dispatchEvent(new Event('focus'))");
  check("a merge can't be ended by unstaging it", await page.until("!document.querySelector('[data-git-unstage-all]') && document.querySelector('[data-git-commit-btn]')"));
}
