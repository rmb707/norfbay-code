// Packed events that don't get through, for whatever reason: the page asks for text by itself, soon and for good.
import { PassThrough, Transform } from "node:stream";
import { farAway, OWNER, WATCH } from "../far.mjs";

export const options = { projects: 1, threads: 2, messages: 4, env: OWNER };

const SCROLL = "document.querySelector('[data-timeline-scroll]')";
/** Browsers whose unpacking is broken. */
const BROKEN = {
  "gives nothing back": "{ transform() {} }",
  "stops after a while": "{ transform(piece, out) { this.n = (this.n ?? 0) + 1; if (this.n < 3) { this.real ??= new Real('deflate-raw'); this.w ??= this.real.writable.getWriter(); this.r ??= this.real.readable.getReader(); this.w.write(piece); return this.r.read().then(({ value }) => out.enqueue(value)); } } }",
  "ends at once": "{ transform(_, out) { out.terminate(); } }",
  "gives back something else": "{ transform(_, out) { out.enqueue(new TextEncoder().encode('{\"event\":{\"type\":\"wrong\"}}\\n')); } }",
};
const brokenBrowser = (transformer) => `{ const Real = window.DecompressionStream; window.DecompressionStream = class { constructor() { return new TransformStream(${transformer}); } }; }`;
/** What a proxy can do to packed events. */
const PROXIES = {
  "holds everything back": () => new Transform({ transform(_, __, done) { done(); } }),
  "changes a bit now and then": () => {
    let count = 0;
    return new Transform({ transform(bytes, _, done) { if (++count % 3 === 0) (bytes = Buffer.from(bytes))[bytes.length - 6] ^= 1; done(null, bytes); } });
  },
};
const PIECES = /events\/ws.*pieces/;

export default async function ({ sandbox, chrome, check }) {
  const far = await farAway(sandbox, sandbox.port + 11);
  try {
    const { project, threads: [thread] } = sandbox.projects[0];
    const open = async (script = "") => {
      const page = await chrome.page(far.base, "phone");
      await page.send("Page.addScriptToEvaluateOnNewDocument", { source: script + WATCH });
      await page.goto(`/?project=${project.id}&thread=${thread.id}`);
      return page;
    };
    const say = (content) => sandbox.api("POST", `/api/threads/${thread.id}/send`, { content });
    const shows = (page, text) => page.until(`${SCROLL}.innerText.includes(${JSON.stringify(text)})`, 15_000);
    const asText = "!__lines.at(-1).url.includes('pieces') && __lines.at(-1).text > 0";
    const errors = [];
    const done = async (page) => {
      errors.push(...page.errors.filter((error) => !/WebSocket|Failed to (fetch|load)/.test(error)));
      await page.close();
    };

    // A proxy that sends what it gets in lumps is slow, and nothing else.
    far.meddle(PIECES, () => {
      const kept = [];
      return new Transform({
        transform(bytes, _, sent) {
          if (!kept.length) setTimeout(() => this.push(Buffer.concat(kept.splice(0))), 1000);
          kept.push(bytes);
          sent();
        },
      });
    });
    const slow = await open();
    await say("Written through a slow proxy");
    const lines = "__lines.map(({ text, packed }) => ({ text, packed }))";
    check("a proxy that sends in lumps changes nothing", (await shows(slow, "Written through a slow proxy")) && (await slow.ev("__lines.length === 1 && __lines[0].packed > 1 && __lines[0].text === 0")), await slow.ev(lines));
    await done(slow);

    const goesOn = async (name, page) => {
      const isText = await page.until(asText, 15_000);
      const [opened, came] = await page.ev("[__lines[0].opened, __lines.at(-1).at]");
      // It looks every five seconds, and four seconds are a sign.
      check(`${name}: the page asks for text`, isText && came - opened < 12_000, `${((came - opened) / 1000).toFixed(1)} s after it connected`);
      await say(`Written for ${name}`);
      check(`${name}: it shows what happens`, await shows(page, `Written for ${name}`));
      const count = await page.ev("__lines.length");
      await page.ev("__lines.at(-1).socket.close()");
      check(`${name}: it never asks for packed events again`, (await page.until(`__lines.length > ${count} && ${asText}`, 15_000)) && (await page.ev("__lines.filter(({ url }) => url.includes('pieces')).length === 1")), await page.ev(lines));
      check(`${name}: nothing wrong was read`, await page.ev("!__read.some((text) => text.includes('wrong'))"));
      await done(page);
    };
    for (const [name, make] of Object.entries(PROXIES)) {
      far.meddle(PIECES, make);
      const page = await open();
      await say("[[long]] Tell me more");
      await goesOn(`a proxy that ${name}`, page);
    }
    far.meddle(PIECES, () => new PassThrough());
    for (const [name, transformer] of Object.entries(BROKEN)) {
      const page = await open(brokenBrowser(transformer));
      await say("[[long]] Tell me more");
      await goesOn(`a browser that ${name}`, page);
    }
    check("nothing goes unhandled", errors.length === 0, errors.slice(0, 3));
  } finally {
    far.close();
  }
}
