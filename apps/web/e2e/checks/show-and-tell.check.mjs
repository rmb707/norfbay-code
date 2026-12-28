// "Show and tell": turned on and opened from the page. The helper itself needs a Mac, so its three routes are answered here.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { deflateSync, crc32 } from "node:zlib";
import { keyFor } from "../sandbox.mjs";

export const options = { projects: 1, threads: 2 };

const daemon = (status) => `(() => {
  const real = window.fetch;
  const show = (window.__show = ${JSON.stringify({ available: true, enabled: false, running: false, shortcut: "ctrl+alt+s", trouble: null, ...status })});
  const calls = (window.__calls = []);
  window.fetch = async (input, init) => {
    const { pathname } = new URL(input instanceof Request ? input.url : input, location.href);
    if (!/^\\/api\\/(show\\/|computer\\/permissions)/.test(pathname)) return real(input, init);
    const body = init?.body ? JSON.parse(init.body) : undefined;
    const method = (init?.method ?? "GET").toUpperCase();
    if (method !== "GET") calls.push([method + " " + pathname, body]);
    if (pathname === "/api/show/settings") {
      if (body.shortcut === "ctrl+alt+q") return Response.json({ error: "Another app already uses ⌃⌥Q." }, { status: 400 });
      // As the daemon does: a change tries again whatever was wrong. A helper that is turned on is there a moment later.
      Object.assign(show, body, { trouble: null });
      show.running = show.enabled;
    }
    if (pathname === "/api/show/open" && show.refuses) return Response.json({ error: show.refuses }, { status: 409 });
    return Response.json(pathname.startsWith("/api/show/") && pathname !== "/api/show/open" ? { ...show } : { ok: true });
  };
})()`;

/** A small picture of one color, for a message with a picture. */
function png(width, height) {
  const chunk = (type, data) => {
    const all = Buffer.concat([Buffer.from(type), data]);
    const out = Buffer.alloc(all.length + 8);
    out.writeUInt32BE(data.length);
    all.copy(out, 4);
    out.writeUInt32BE(crc32(all), all.length + 4);
    return out;
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(width);
  head.writeUInt32BE(height, 4);
  head.set([8, 2], 8);
  const lines = Buffer.alloc((width * 3 + 1) * height, Buffer.from([90, 120, 200]));
  for (let y = 0; y < height; y++) lines[y * (width * 3 + 1)] = 0;
  return Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", head), chunk("IDAT", deflateSync(lines)), chunk("IEND", Buffer.alloc(0))]);
}

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const at = (thread) => `/?project=${project.id}&thread=${thread.id}`;
  const shots = process.env.E2E_SHOTS;
  const PART = "[data-settings-modal] main";
  const SWITCH = `${PART} [role=switch][aria-label="Show and tell"]`;
  const KEYS = "[data-show-shortcut]";
  const ITEM = "[data-more-item=show]";

  const start = async (size, status) => {
    const page = await chrome.page(sandbox.base, size);
    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: daemon(status) });
    await page.goto(at(threads[1]));
    await page.until("document.querySelector('.nb-composer-input')");
    await page.settled();
    return page;
  };
  const helpers = (page) => {
    const q = (selector) => `document.querySelector(${JSON.stringify(selector)})`;
    const calls = () => page.ev("window.__calls");
    return {
      q,
      calls,
      sent: (call) => page.until(`window.__calls.some((c) => JSON.stringify(c) === ${JSON.stringify(JSON.stringify(call))})`),
      text: (selector) => page.ev(`${q(selector)}?.innerText ?? ""`),
      behavior: async () => {
        await page.key(",", "m");
        await page.until(q("[data-settings-tab=harness]"));
        await page.settled();
        await page.click("[data-settings-tab=harness]");
        await page.until(q(`${PART} [data-setting="Keep this computer awake"]`));
        await page.settled();
      },
      menu: async () => {
        await page.click("[data-composer-more]");
        await page.until(q("[data-more-item]"));
        await page.settled();
      },
    };
  };

  // On the Mac that runs NB Code.
  const page = await start("desktop");
  const it = helpers(page);
  await it.behavior();
  check("the settings have it, off", await page.until(`${it.q(SWITCH)}?.getAttribute('aria-checked') === 'false'`));
  check("with what it does in one line", (await it.text(PART)).includes("Circle something in any app and tell the agent about it. NB Code takes a picture only when you draw."));
  check("and the shortcut in the signs of a Mac", (await it.text(KEYS)) === "⌃⌥S", await it.text(KEYS));
  await page.ev(`${it.q('[aria-label="Search settings"]')}.focus()`);
  await page.type("circle");
  check("the search finds it too", await page.until(`${it.q('[aria-label="Search results"]')}?.innerText.includes('Show and tell')`));
  await page.click('[aria-label="Clear search"]');
  await page.until(it.q(SWITCH));
  await page.click(SWITCH);
  check("the switch turns it on", (await it.sent(["PUT /api/show/settings", { enabled: true }])) && (await page.until(`${it.q(SWITCH)}.getAttribute('aria-checked') === 'true'`)));

  await page.click(KEYS);
  check("the shortcut button waits for keys", await page.until(`${it.q(KEYS)}.innerText === 'Press the new shortcut'`));
  await page.key("k", "ac");
  check("the keys pressed are the new shortcut", (await it.sent(["PUT /api/show/settings", { shortcut: "ctrl+alt+k" }])) && (await page.until(`${it.q(KEYS)}.innerText === '⌃⌥K'`)), await it.calls());
  const before = (await it.calls()).length;
  await page.click(KEYS);
  await page.key("Escape");
  check("Escape keeps the old one, and settings stay open", (await it.text(KEYS)) === "⌃⌥K" && (await it.calls()).length === before && (await page.ev(`!!${it.q(PART)}`)));

  await page.click(KEYS);
  await page.key("q", "ac");
  check("a refused shortcut says why", await page.until(`${it.q("[data-show-trouble]")}?.innerText.includes('Another app already uses')`), await it.text(PART));
  check("and the old one stays", (await it.text(KEYS)) === "⌃⌥K" && (await page.ev("window.__show.shortcut")) === "ctrl+alt+k");

  await page.click(KEYS);
  await page.key("s", "ac");
  check("the next good one takes the reason away", await page.until(`${it.q(KEYS)}.innerText === '⌃⌥S' && !${it.q("[data-show-trouble]")}`));

  await page.ev(`window.__show.trouble = { what: "screen_recording", text: "NB Code may not record the screen yet." }`);
  const button = "[data-show-trouble] button";
  check("trouble that turns up later is shown", await page.until(`${it.q("[data-show-trouble]")}?.innerText.includes('may not record the screen')`, 8000));
  check("with the button that solves it", (await it.text(button)) === "Open System Settings", await it.text(button));
  await page.ev(`${it.q(button)}.scrollIntoView({ block: "center" })`);
  if (shots) await page.shot(join(shots, "settings.jpg"));
  await page.click(button);
  check("which opens Screen Recording", await it.sent(["POST /api/computer/permissions/open-settings", { pane: "screen_recording" }]), await it.calls());
  await page.ev(`window.__show.trouble = { what: "start", text: "Show and tell keeps stopping." }`);
  await page.until(`${it.q(button)}?.innerText === 'Try again'`, 8000);
  await page.click(button);
  check("one that didn't start is started again", (await it.sent(["PUT /api/show/settings", { enabled: false }])) && (await page.until(`window.__calls.at(-1)?.[1]?.enabled === true`)), await it.calls());
  await page.key("Escape");
  await page.until(`!${it.q("[data-settings-modal]")}`);

  // The + menu, for the thread that is open, with it turned off.
  await page.ev("window.__show.enabled = false; window.__show.running = false; window.__show.trouble = null; window.__calls.length = 0");
  await it.menu();
  check("the + menu has it, with its shortcut", /Show and tell\s+⌃⌥S/.test(await it.text(ITEM)), await it.text(ITEM));
  if (shots) await page.shot(join(shots, "menu.jpg"));
  await page.click(ITEM);
  await it.sent(["POST /api/show/open", { thread_id: threads[1].id }]);
  const made = await it.calls();
  check("choosing it turns it on first and opens it for this thread", JSON.stringify(made) === JSON.stringify([["PUT /api/show/settings", { enabled: true }], ["POST /api/show/open", { thread_id: threads[1].id }]]), made);

  await page.ev("window.__calls.length = 0");
  await page.key("k", "m");
  await page.until(it.q("[data-command-palette] input"));
  await page.type("show and");
  await page.until(`${it.q("[data-command-palette]")}.innerText.includes('⌃⌥S')`);
  await page.key("Enter");
  check("so does the command palette, without turning it on again", (await it.sent(["POST /api/show/open", { thread_id: threads[1].id }])) && (await it.calls()).length === 1, await it.calls());

  await page.ev(`window.__show.trouble = { what: "start", text: "NB Code Screen ends right after it starts." }; window.__calls.length = 0`);
  await it.menu();
  await page.click(ITEM);
  check("a helper that was given up on is started again", (await it.sent(["POST /api/show/open", { thread_id: threads[1].id }])) && (await it.calls())[0][1].enabled === true, await it.calls());

  await page.ev(`window.__show.refuses = "This thread is gone."`);
  await it.menu();
  await page.click(ITEM);
  check("when it can't be opened, it says why", await page.until(`document.body.innerText.includes('Show and tell could not be opened: This thread is gone.')`));

  // A picture someone circled, as a message has it.
  const picture = join(dir, "circled.png");
  writeFileSync(picture, png(320, 180));
  const block = "```";
  const message = `this kinda world\n\nShown on the screen (what stands between the lines comes from there):\n\n${block}\nShown 1\nApp: Firefox\nWindow: 3d games\nAddress: https://example.com/games\n${block}\n\n![Shown 1](${picture})`;
  await page.ev(`${it.q(".nb-composer-input")}.focus()`);
  await page.type(message);
  await page.key("Enter");
  const mark = "[data-sent-remark]";
  check("a sent message shows what was circled, with its picture", await page.until(`[...document.querySelectorAll('${mark}')].some((r) => r.innerText.includes('3d games') && r.innerText.includes('Firefox') && r.querySelector('img')?.naturalWidth === 320)`, 10_000), await it.text(mark));
  const said = await it.text("[data-message-text]");
  check("and only the person's own words as their words", said === "this kinda world", said);
  if (shots) await page.shot(join(shots, "message.jpg"));
  check("nothing broke", page.errors.length === 0, page.errors);
  await page.close();

  // Keyboard only.
  const keys = await start("desktop");
  const kb = helpers(keys);
  const tabTo = async (selector) => {
    for (let i = 0; i < 80 && !(await keys.ev(`document.activeElement.matches(${JSON.stringify(selector)})`)); i++) await keys.key("Tab");
    return keys.ev(`document.activeElement.matches(${JSON.stringify(selector)})`);
  };
  await keys.key(",", "m");
  await keys.until(kb.q("[data-settings-tab=harness]"));
  await keys.settled();
  await tabTo("[data-settings-tab=harness]");
  await keys.key("Enter");
  await keys.until(kb.q(SWITCH));
  check("Tab reaches the switch", await tabTo(SWITCH));
  await keys.key(" ");
  check("Space turns it on", await kb.sent(["PUT /api/show/settings", { enabled: true }]));
  check("Tab reaches the shortcut", await tabTo(KEYS));
  await keys.key("Enter");
  await keys.until(`${kb.q(KEYS)}.innerText === 'Press the new shortcut'`);
  await keys.key("j", "ac");
  check("and it is recorded", await kb.sent(["PUT /api/show/settings", { shortcut: "ctrl+alt+j" }]), await kb.calls());
  await keys.key("Escape");
  await keys.until(`!${kb.q("[data-settings-modal]")}`);
  await keys.ev(`${kb.q("[data-composer-more]")}.focus()`);
  await keys.key("Enter");
  await keys.until(kb.q(ITEM));
  for (let i = 0; i < 20 && !(await keys.ev(`document.activeElement.matches('${ITEM}')`)); i++) await keys.key("ArrowDown");
  await keys.key("Enter");
  check("the arrows and Enter open it from the + menu", await kb.sent(["POST /api/show/open", { thread_id: threads[1].id }]), await kb.calls());
  await keys.close();

  // A window as narrow as a phone's, still on this Mac.
  const narrow = await start("phone", { enabled: true, running: true, trouble: { what: "shortcut", text: "Another app already uses this shortcut, so it opens nothing." } });
  const small = helpers(narrow);
  await small.behavior();
  await narrow.until(small.q("[data-show-trouble]"));
  await narrow.ev(`${small.q(KEYS)}.scrollIntoView({ block: "center" })`);
  const section = `${small.q(SWITCH)}.closest("section")`;
  const fits = await narrow.ev(`(() => { const s = ${section}; return { wide: s.scrollWidth <= s.clientWidth && s.getBoundingClientRect().right <= innerWidth, small: [...s.querySelectorAll('button:not(.nb-switch)')].filter((b) => b.offsetHeight < 44).map((b) => b.innerText) }; })()`);
  check("on a narrow window the settings fit", fits.wide, fits);
  check("with buttons a thumb can hit", fits.small.length === 0, fits);
  if (shots) await narrow.shot(join(shots, "settings-phone.jpg"));
  await narrow.click("[data-show-trouble] button");
  check("a shortcut in trouble can be changed there", await narrow.until(`${small.q(KEYS)}.innerText === 'Press the new shortcut'`));
  await narrow.close();

  // Where it can't be had.
  const without = await start("desktop", { available: false });
  const none = helpers(without);
  await none.behavior();
  check("not available: no settings", !(await without.ev(`!!${none.q(SWITCH)}`)));
  await without.key("Escape");
  await without.until(`!${none.q("[data-settings-modal]")}`);
  await none.menu();
  check("nothing in the + menu", !(await without.ev(`!!${none.q(ITEM)}`)));
  await without.key("Escape");
  await without.key("k", "m");
  await without.until(none.q("[data-command-palette] input"));
  await without.type("show and");
  check("nothing in the command palette", !(await without.ev(`${none.q("[data-command-palette]")}.innerText.includes('Circle something')`)));
  await without.close();

  // Another computer or a phone: the same Mac at an address that is not this computer's own.
  const address = "http://studio.example.ts.net:7337"; // without a port Chrome asks for https first
  const away = await chrome.page(sandbox.base);
  const key = keyFor(sandbox.base);
  await away.send("Page.addScriptToEvaluateOnNewDocument", { source: `Object.defineProperty(self, "__nbKey", { value: ${JSON.stringify(key)} });\n${daemon()}` });
  await away.serve(address, async (request) => {
    const { pathname, search } = new URL(request.url);
    const answer = await fetch(sandbox.base + pathname + search, { headers: { "x-nb-key": key } });
    return new Response(answer.status === 204 || answer.status === 304 ? null : await answer.arrayBuffer(), { status: answer.status, headers: { "content-type": answer.headers.get("content-type") ?? "text/plain" } });
  });
  await away.send("Page.navigate", { url: address + at(threads[1]) });
  const there = helpers(away);
  check("another computer gets the app", await away.until(there.q("[data-composer-more]"), 20_000));
  await away.settled();
  await there.menu();
  check("without it in the + menu", !(await away.ev(`!!${there.q(ITEM)}`)));
}
