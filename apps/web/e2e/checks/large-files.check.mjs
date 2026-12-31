// A file, picture, diagram or page of a reply opens large enough to read, over the app, and comes closer from there.
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { crc32, deflateSync } from "node:zlib";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 3, messages: 2 };

/** A picture with a dot at a quarter of its width and height. */
function png(width, height) {
  const rows = Buffer.alloc((width * 3 + 1) * height, 0xe6);
  for (let y = 0; y < height; y++) {
    rows[y * (width * 3 + 1)] = 0;
    for (let x = 0; x < width; x++) {
      const at = y * (width * 3 + 1) + 1 + x * 3;
      if (Math.hypot(x - width / 4, y - height / 4) < 40) [rows[at], rows[at + 1], rows[at + 2]] = [220, 40, 60];
      else if (x % 200 < 4 || y % 200 < 4) [rows[at], rows[at + 1], rows[at + 2]] = [90, 110, 190];
    }
  }
  const part = (name, data) => {
    const body = Buffer.concat([Buffer.from(name), data]);
    const [length, sum] = [Buffer.alloc(4), Buffer.alloc(4)];
    length.writeUInt32BE(data.length);
    sum.writeUInt32BE(crc32(body));
    return Buffer.concat([length, body, sum]);
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(width, 0);
  head.writeUInt32BE(height, 4);
  head.set([8, 2, 0, 0, 0], 8);
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), part("IHDR", head), part("IDAT", deflateSync(rows)), part("IEND", Buffer.alloc(0))]);
}

const block = (lang, text) => `\`\`\`${lang}\n${text}\n\`\`\``;
const DOT = '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><circle cx="20" cy="20" r="18" fill="tomato"/></svg>';
const REPLY = [
  "I fixed [the basket](src/basket.ts:40) and wrote [the notes](docs/notes.md). Run `pnpm test avatar --watch` to check.",
  "![The map](docs/map.png)",
  `![A dot](data:image/svg+xml;base64,${Buffer.from(DOT).toString("base64")})`,
  block("mermaid", "flowchart LR\n  A[Message] --> B{Agent busy?}\n  B -- yes --> C[Wait in the queue]\n  B -- no --> D[Start a reply]"),
  block("html-preview", '<title>Two layouts</title><div style="height:90px">Before and after</div>'),
].join("\n\n");

const WINDOW = "document.querySelector('[role=dialog][aria-label=File]')";
const SIZE = "Number.parseFloat(getComputedStyle(document.querySelector('.cm-content')).fontSize)";

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  mkdirSync(join(dir, "docs"));
  const FILE = join(dir, "src/basket.ts");
  writeFileSync(FILE, Array.from({ length: 90 }, (_, i) => `export const line${i + 1} = ${i + 1};`).join("\n") + "\n");
  writeFileSync(join(dir, "docs/notes.md"), `# Why the key changed\n\nThe old key was only the user. See [the basket](${FILE}).\n\n${"A line of the notes that goes on for a while, so that it breaks somewhere. ".repeat(30)}\n`);
  writeFileSync(join(dir, "docs/map.png"), png(2400, 1600));
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  db.exec("PRAGMA busy_timeout=5000");
  db.prepare("UPDATE timeline_items SET content=? WHERE thread_id=? AND role='assistant'").run(REPLY, threads[0].id);
  db.close();

  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}.jpg`)));
  const page = await chrome.page(sandbox.base, "desktop");
  const url = `/?project=${project.id}&thread=${threads[0].id}`;
  const MOD = process.platform === "darwin" ? "m" : "c";
  const read = () => readFileSync(FILE, "utf8");
  const mouse = (type, x, y, more = {}) => page.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1, ...more });
  const middle = (selector) => page.ev(`(() => { const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return [box.x + box.width / 2, box.y + box.height / 2]; })()`);
  const pinch = async (x, y, by) => {
    await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 0, deltaY: by, modifiers: 2 });
    await page.settled();
  };
  const link = (name) => `[data-file-link$="${name}"]`;
  const opened = (name) => page.until(`document.querySelector('[role=dialog][aria-label=File] [data-file-view$="${name}"]') && !document.querySelector("[data-file-view][data-nb-loading]")`);

  // A file with code
  await page.goto(`${url}&panel=diff`);
  await page.until("document.querySelector('[data-diff-full-window]')");
  await page.click(link("basket.ts"));
  check("a file link opens a large window", (await opened("basket.ts")) && (await page.until(`${WINDOW}.getBoundingClientRect().width > innerWidth * 0.9 && ${WINDOW}.getBoundingClientRect().height > innerHeight * 0.9`)));
  check("at its line", await page.until("(() => { const line = document.querySelector('.nb-target-line'); return line?.textContent.includes('line40 ') && line.getBoundingClientRect().top > 100 && line.getBoundingClientRect().bottom < innerHeight - 100; })()"));
  check("and the changes stay in the side panel", await page.ev("Boolean(document.querySelector('[data-diff-full-window]'))"));
  await shot(page, "large-code");
  const [usual, app] = [await page.ev(SIZE), await page.ev("document.documentElement.style.zoom")];
  await page.key("=", MOD);
  await page.key("=", MOD);
  check("⌘+ makes its text larger, not the app", (await page.until(`${SIZE} > ${usual * 1.15}`)) && (await page.ev("document.documentElement.style.zoom")) === app, [usual, await page.ev(SIZE)]);
  const near = await page.ev(SIZE);
  await pinch(...(await middle(".cm-scroller")), -20);
  check("so do two fingers", await page.until(`${SIZE} > ${near}`), [near, await page.ev(SIZE)]);
  check("its lines are where they are drawn", await page.ev("(() => { const [line, number] = ['.cm-line', '.cm-lineNumbers .cm-gutterElement:nth-child(3)'].map((it) => document.querySelector(it)); return Math.abs(document.querySelector('.cm-line').getBoundingClientRect().height - number.getBoundingClientRect().height) < 1.5; })()"));
  await page.key("0", MOD);
  check("⌘0 brings back the usual size", await page.until(`${SIZE} === ${usual}`), await page.ev(SIZE));

  // The lines move once more after their size is back.
  await page.settled();
  await page.click(".nb-target-line");
  await page.until("document.querySelector('.nb-target-line')?.classList.contains('cm-activeLine')");
  await page.key("Home");
  await page.type("mine ");
  check("what is typed there saves itself", await poll(() => read().includes("mine export const line40")), read().split("\n").filter((line) => line.includes("mine")));
  await page.key("Escape");
  check("Escape closes it and goes back to the link", (await page.until(`!${WINDOW}`)) && (await page.until("document.activeElement?.dataset.fileLink?.endsWith('basket.ts')")));

  // To the side panel and back
  await page.click(link("basket.ts"));
  await opened("basket.ts");
  await page.click("[data-file-side-panel]");
  check("it moves to the side panel", (await page.until(`!${WINDOW} && document.querySelector('[data-file-view$="basket.ts"] .cm-content')?.textContent.includes('mine ')`)));
  const inPanel = "(() => { const [box, line] = [document.querySelector('.cm-scroller'), [...document.querySelectorAll('.cm-line')].find((it) => it.textContent.startsWith('mine '))].map((it) => it?.getBoundingClientRect()); return Boolean(line && line.top >= box.top && line.bottom <= box.bottom); })()";
  check("at the place where one was reading", await page.until(inPanel), await page.ev("document.querySelector('.cm-scroller')?.scrollTop"));
  await page.click(link("basket.ts"));
  await opened("basket.ts");
  check("a file has one editor, wherever it is shown", await page.until("document.querySelectorAll('.cm-editor').length === 1"));
  await page.until("document.querySelector('.nb-target-line')");
  await page.click(".nb-target-line");
  await page.key("End");
  await page.type(" // twice");
  const [left, top] = [4, 400];
  await mouse("mousePressed", left, top);
  await mouse("mouseReleased", left, top);
  check("a click beside the window closes it", await page.until(`!${WINDOW}`));
  check("and the side panel has what was typed in it", (await page.until("document.querySelector('[data-file-view$=\"basket.ts\"] .cm-content')?.textContent.includes('// twice')")) && (await poll(() => read().includes("// twice"))));

  // A file to read
  await page.click(link("notes.md"));
  await opened("notes.md");
  const words = "document.querySelector('[role=dialog] [role=region] p, [role=dialog] [role=region] div[dir=auto]').getBoundingClientRect().height";
  await page.settled();
  const before = await page.ev(words);
  await shot(page, "large-notes");
  await page.click("[data-zoom-in]");
  check("notes are read as a page, and get larger too", await page.until(`${words} > ${before}`), [before, await page.ev(words)]);
  await page.click("[data-zoom-reset]");
  await page.click(`[role=dialog] ${link("basket.ts")}`);
  check("a link in them goes to the next file", await opened("basket.ts"));
  // Two changes at once can't be saved without a decision.
  await page.ev(`window.__fetch = window.fetch, window.fetch = (url, init) => init?.method === "PUT" ? new Promise((go) => { window.__save = go; }).then(() => window.__fetch(url, init)) : window.__fetch(url, init)`);
  await page.click(".cm-activeLine");
  await page.type("late ");
  await page.until("window.__save");
  writeFileSync(FILE, "// by the agent\n");
  await page.ev("window.fetch = window.__fetch, window.__save()");
  await page.until("document.querySelector('[data-file-conflict]')");
  await page.key("Escape");
  check("a file that waits for a decision says where it waits", (await page.until(`!${WINDOW} && document.body.innerText.includes('It waits under Files')`)) && (await page.until("document.querySelector('[data-file-conflict]')")));
  await page.click("[data-file-keep=other]");

  // Pictures
  const seen = "document.querySelector('[role=dialog] [data-picture] img')";
  await page.click(link("map.png"));
  await opened("map.png");
  await page.until(`${seen}?.getBoundingClientRect().width > 600`);
  await page.settled();
  check("a picture fits the window", await page.ev(`(() => { const [picture, view] = [${seen}.getBoundingClientRect(), document.querySelector('[data-picture]').getBoundingClientRect()]; return picture.height > view.height - 40 && picture.height <= view.height && picture.width <= view.width; })()`));
  await shot(page, "large-picture");
  /** Where the dot is, at a quarter of the picture. */
  const dot = () => page.ev(`(() => { const box = ${seen}.getBoundingClientRect(); return [box.x + box.width / 4, box.y + box.height / 4, box.width]; })()`);
  const same = ([x, y], [nextX, nextY]) => Math.hypot(x - nextX, y - nextY) < 3;
  const first = await dot();
  await mouse("mousePressed", first[0], first[1]);
  await mouse("mouseReleased", first[0], first[1]);
  await page.until("document.querySelector('[data-picture=zoomed]')");
  const second = await dot();
  check("a click brings the clicked point closer", second[2] === 2400 && same(first, second), [first, second]);
  await pinch(second[0], second[1], -25);
  const third = await dot();
  check("two fingers go on from there", third[2] > 2900 && same(second, third), [second, third]);
  await mouse("mousePressed", 700, 500);
  await mouse("mouseMoved", 600, 440, { buttons: 1 });
  await mouse("mouseReleased", 600, 440);
  const fourth = await dot();
  check("dragging moves it", same([third[0] - 100, third[1] - 60], fourth) && fourth[2] === third[2], [third, fourth]);
  await page.key("0");
  check("0 fits it again", await page.until("document.querySelector('[data-picture=fits]')"));
  await page.key("Escape");
  await page.until(`!${WINDOW}`);

  for (const [what, selector, large] of [
    ["a picture without a file", '[data-inline-image]:not([data-file-link])', "[role=dialog] [data-picture] img"],
    ["a diagram", '[aria-label="Diagram"] [data-open-large]', "[role=dialog][aria-label=Diagram] [data-picture] img"],
    ["a page", "[data-inline-visual-card] [data-open-large]", "[role=dialog][aria-label='Two layouts'] iframe"],
  ]) {
    await page.ev(`document.querySelector(${JSON.stringify(selector)}).scrollIntoView({ block: "center" })`);
    await page.settled();
    await page.click(selector);
    check(`${what} opens large as well`, await page.until(`document.querySelector(${JSON.stringify(large)})?.getBoundingClientRect().width > 75`));
    await page.settled();
    await shot(page, `large-${what.split(" ").at(-1)}`);
    await page.key("Escape");
    check("and closes", await page.until("!document.querySelector('[role=dialog]')"));
  }

  // In the reply
  const [x, y] = await page.ev("(() => { const code = [...document.querySelectorAll('code')].find((it) => it.textContent.startsWith('pnpm')); code.scrollIntoView({ block: 'center' }); const box = code.getBoundingClientRect(); return [box.x + 20, box.y + box.height / 2]; })()");
  for (const clickCount of [1, 2]) {
    await mouse("mousePressed", x, y, { clickCount });
    await mouse("mouseReleased", x, y, { clickCount });
  }
  check("a double click selects a whole snippet", await page.until("getSelection().toString() === 'pnpm test avatar --watch'"), await page.ev("getSelection().toString()"));
  const [atX, atY] = await middle(link("notes.md"));
  await mouse("mousePressed", atX, atY, { button: "right" });
  await mouse("mouseReleased", atX, atY, { button: "right" });
  check("a right click on a file has its own menu", await page.until("document.querySelector('[data-file-link-menu$=\"notes.md\"]')?.innerText.includes('Open in the side panel')"));
  await page.settled();
  await shot(page, "large-menu");
  if (process.platform === "darwin") {
    await page.click("[data-file-copy]");
    await page.until("document.body.innerText.includes('Copied notes.md')");
    // Not the clipboard of whoever runs this.
    const copied = execFileSync("/usr/bin/osascript", ["-l", "JavaScript", "-e", "ObjC.import('AppKit'); $.NSPasteboard.pasteboardWithName('nb-code-trial').stringForType('public.file-url').js"], { encoding: "utf8" });
    check("copying a file copies the file, not its path", copied.trim().startsWith("file:///") && realpathSync(decodeURI(new URL(copied.trim()).pathname)) === realpathSync(join(dir, "docs/notes.md")), copied);
  } else await page.key("Escape");
  check("no page errors", page.errors.length === 0, page.errors.slice(0, 3));

  // A split pane is small, so the app around it shows the file.
  await page.goto(`/?project=${project.id}&thread=${threads[1].id}&split=${threads[0].id}`);
  const pane = "document.querySelector('iframe[src*=\"pane\"]')?.contentDocument";
  if (await page.until(`${pane}?.querySelector('${link("notes.md")}')`, 10_000)) {
    await page.ev(`${pane}.querySelector('${link("notes.md")}').click()`);
    check("from a split pane it covers the app", (await opened("notes.md")) && (await page.ev(`${WINDOW}.getBoundingClientRect().width > innerWidth * 0.9`)));
  } else check("the split pane shows its thread", false);

  // On a phone
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(url);
  await phone.until(`document.querySelector('${link("map.png")}')`);
  await phone.click(link("map.png"));
  check("on a phone it has the whole screen", await phone.until(`${seen}?.getBoundingClientRect().width > 300 && ${WINDOW}.getBoundingClientRect().width === innerWidth && ${WINDOW}.getBoundingClientRect().height >= innerHeight - 1`), await phone.ev(`JSON.stringify([${WINDOW}?.getBoundingClientRect(), innerWidth, innerHeight])`));
  await phone.settled();
  const small = await phone.ev(`${seen}.getBoundingClientRect().width`);
  const fingers = (type, apart) => phone.send("Input.dispatchTouchEvent", { type, touchPoints: apart ? [{ x: 195 - apart, y: 400, id: 0 }, { x: 195 + apart, y: 400, id: 1 }] : [] });
  await fingers("touchStart", 40);
  for (const apart of [60, 80, 100, 120]) await fingers("touchMove", apart);
  await fingers("touchEnd");
  check("two fingers bring a picture closer there too", await phone.until(`${seen}.getBoundingClientRect().width > ${small * 2.5}`), [small, await phone.ev(`${seen}.getBoundingClientRect().width`)]);
  await shot(phone, "large-phone");
  check("no page errors on the phone", phone.errors.length === 0, phone.errors.slice(0, 3));
}
