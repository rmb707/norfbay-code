// The events for a window on another device come packed, and nothing about them changes when the connection fails.
// `ROUNDS=20` compares a longer stream of events.
import { sleep } from "../browser.mjs";
import { farAway, OWNER, WATCH } from "../far.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 4, messages: 4, env: OWNER };

const SCROLL = "document.querySelector('[data-timeline-scroll]')";
export default async function ({ sandbox, chrome, check }) {
  const far = await farAway(sandbox, sandbox.port + 11);
  try {
    const { project, threads: [thread, ...others] } = sandbox.projects[0];
    const open = async (base, script = "") => {
      const page = await chrome.page(base, "phone");
      await page.send("Page.addScriptToEvaluateOnNewDocument", { source: script + WATCH });
      await page.goto(`/?project=${project.id}&thread=${thread.id}`);
      await page.until("__lines.at(-1)?.text + __lines.at(-1)?.packed > 0");
      return page;
    };
    const last = (page) => page.ev("(({ url, text, packed, bytes }) => ({ asked: url.includes('pieces'), text, packed, bytes }))(__lines.at(-1))");
    const say = (content, to = thread) => sandbox.api("POST", `/api/threads/${to.id}/send`, { content });
    const shows = (page, text) => page.until(`${SCROLL}.innerText.includes(${JSON.stringify(text)})`, 15_000);
    const isBack = (page, count) => page.until(`__lines.length > ${count} && __lines.at(-1).text + __lines.at(-1).packed > 0`, 15_000);
    const getsText = (page) => page.until("!__lines.at(-1).url.includes('pieces') && __lines.at(-1).text > 0", 15_000);

    const page = await open(far.base);
    const here = await open(sandbox.base);
    const older = await open(far.base, "delete window.DecompressionStream;");
    await say("Written elsewhere with ümlauts 模型 🙂");
    for (const [name, window] of [["another device", page], ["this computer", here], ["an older browser", older]]) {
      check(`${name} shows what happens`, await shows(window, "Written elsewhere with ümlauts 模型 🙂"));
    }
    const [packed, plain, unasked] = [await last(page), await last(here), await last(older)];
    check("another device gets it packed", packed.packed > 0 && packed.text === 0, packed);
    // The first few events have little to save, and how many of them came by now differs.
    await say("[[long]] Tell me more");
    let bytes = [];
    check("in fewer bytes", await poll(async () => (bytes = [(await last(page)).bytes, (await last(here)).bytes])[0] * 2 < bytes[1], 20_000), bytes);
    check("this computer gets text", plain.text > 0 && plain.packed === 0, plain);
    check("a browser that can't unpack doesn't ask and gets text", !unasked.asked && unasked.text > 0 && unasked.packed === 0, unasked);
    await older.close();

    // Many events while the connection breaks again and again. The page on this computer gets every one, as text. Both show the
    // same thread and hear all of it. Of the others each hears only what is newest, a few times a second, so that can differ.
    const letters = () => Array.from({ length: 200 + Math.random() * 200 }, () => ["模型", "ü", "🙂", "\\n", '"', "{}", "word", "0.5"][Math.floor(Math.random() * 8)]).join(" ");
    const quiet = async () => poll(async () => { const runs = await Promise.all([thread, ...others].map(({ id }) => sandbox.api("GET", `/api/threads/${id}/state`))); return runs.every(({ active_run }) => !active_run); }, 20_000);
    const begun = [await page.ev("__read.length"), await page.ev("__lines.length")];
    for (let round = 0; round < Number(process.env.ROUNDS ?? 3); round++) {
      await Promise.all([say(round % 2 ? `[[say ${letters()}]]` : "[[long]] Tell me more"), ...others.map((other) => say("[[long]] Tell me more", other))]);
      await sleep(Math.random() * 700);
      const count = await page.ev("__lines.length");
      far.cut();
      await sleep(Math.random() * 300);
      far.mend();
      await isBack(page, count);
      await quiet();
    }
    const isShown = (event) => event.includes(`"thread_id":"${thread.id}"`);
    let all, parts, wrong, at;
    // Each connection brings a run of what happened, without a gap, and nothing comes twice.
    const compare = async () => {
      parts = (await page.ev(`__lines.slice(${begun[1] - 1}).filter((line) => line.from !== undefined).map((line, n, lines) => __read.slice(n ? line.from : ${begun[0]}, lines[n + 1]?.from))`)).map((part) => part.filter(isShown));
      all = (await here.ev("__read")).filter(isShown);
      at = 0;
      wrong = parts.findIndex((part) => {
        if (!part.length) return false;
        for (at = all.indexOf(part[0], at); at >= 0 && !part.every((event, n) => event === all[at + n]); ) at = all.indexOf(part[0], at + 1);
        if (at < 0) return true;
        at += part.length;
        return false;
      });
      return wrong < 0 && at === all.length;
    };
    // A slow computer still writes here, and the windows are read one after the other. What was lost or came twice stays wrong.
    await poll(compare, 60_000);
    const compared = { connections: parts.length, events: parts.flat().length, characters: parts.flat().join("").length, of: all.length };
    check("each event is the same as on this computer, in order and once", wrong < 0 && parts.flat().length > 50, { wrong, ...compared });
    check("the last connection got everything up to the last event", at === all.length, { at, of: all.length });
    check("and all of that came packed", await page.ev("__lines.every(({ text }) => text === 0)"));

    // The connection breaks in the middle of a stream.
    let lines = await page.ev("__lines.length");
    far.cut();
    await say("Written while it was cut off");
    far.mend();
    check("a broken connection comes back packed", (await isBack(page, lines)) && (await last(page)).packed > 0, await last(page));
    check("with what was missed", await shows(page, "Written while it was cut off"));
    await say("Written after that");
    check("and what comes next", await shows(page, "Written after that"));

    // The daemon crashes and starts again.
    lines = await page.ev("__lines.length");
    await sandbox.restart("SIGKILL");
    check("a daemon that starts again starts a new stream", (await isBack(page, lines)) && (await last(page)).packed > 0, await last(page));
    await say("Written after the crash");
    check("which shows what happens", await shows(page, "Written after the crash"));

    lines = await page.ev("__lines.length");
    await page.ev("window.__damage = true");
    await say("Written over a damaged line");
    check("after a damaged piece the page connects again and asks for text", (await isBack(page, lines)) && !(await last(page)).asked && (await last(page)).packed === 0, await last(page));
    check("and shows what the piece was about", await shows(page, "Written over a damaged line"));
    far.cut();
    far.mend();
    check("it asks for text after the next break too", (await isBack(page, lines + 1)) && (await getsText(page)), await last(page));

    const errors = [...page.errors, ...here.errors].filter((error) => !/WebSocket|Failed to (fetch|load)/.test(error));
    check("nothing goes unhandled", errors.length === 0, errors.slice(0, 3));
  } finally {
    far.close();
  }
}
