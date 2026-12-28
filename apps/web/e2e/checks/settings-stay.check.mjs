// In Settings, something that finishes doesn't scroll the page away from someone who has moved on. Who waits for it sees it.
export const options = { projects: 1, threads: 1, messages: 0 };

const modal = "document.querySelector('[data-settings-modal]')";
const main = `${modal}.querySelector('main')`;

/** The settings, with a way to hold an answer back and to scroll like a person. */
async function settings(chrome, sandbox, size) {
  const page = await chrome.page(sandbox.base, size);
  await page.goto("/");
  await page.key(",", "m");
  await page.until(modal);
  await page.settled();
  await page.ev(`(() => {
    const get = window.fetch;
    let held = [];
    window.__hold = (method, end) => { window.__held = 0; window.__what = [method, end]; };
    window.__free = () => { window.__what = null; held.forEach((go) => go()); held = []; };
    window.fetch = async (url, init) => {
      const [method, end] = window.__what ?? [];
      if (method === (init?.method ?? "GET") && String(url).endsWith(end)) { window.__held++; await new Promise((go) => held.push(go)); }
      return get(url, init);
    };
  })()`);
  return Object.assign(page, {
    section: async (id) => { await page.click(`[data-settings-tab="${id}"]`); await page.until(`document.querySelector('[data-settings-tab="${id}"][aria-current]')`); await page.settled(); },
    hold: (method, end) => page.ev(`__hold(${JSON.stringify(method)}, ${JSON.stringify(end)})`),
    held: () => page.until("__held"),
    free: () => page.ev("__free()"),
    /** Scrolls and remembers the first text that is on the screen then. */
    async leave(deltaY) {
      const [x, y] = await page.ev(`(() => { const b = ${main}.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
      const from = await page.ev(`${main}.scrollTop`);
      await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 0, deltaY });
      await page.until(`${main}.scrollTop !== ${from}`);
      await page.settled();
      await page.ev(`(() => {
        const header = ${main}.querySelector("header"), top = header.getBoundingClientRect().bottom;
        window.__seen = [...${main}.querySelectorAll("*")].find((e) => !header.contains(e) && !e.childElementCount && e.innerText?.trim() && e.getBoundingClientRect().top >= top);
        window.__y = __seen.getBoundingClientRect().y;
      })()`);
      return (await page.ev(`${main}.scrollTop`)) - from;
    },
    /** How far that has moved since. A row that comes in above it can take part of a pixel. */
    async jumped() {
      await page.settled();
      return page.ev("__seen.isConnected ? Math.trunc(__seen.getBoundingClientRect().y - __y) || 0 : 'gone'");
    },
    async add(name, url) {
      await page.ev(`[...${modal}.querySelectorAll("button:enabled")].find((b) => /^Add (provider|server)$/.test(b.innerText.trim())).click()`);
      await page.until("document.querySelector('[data-provider-editor]')?.contains(document.activeElement)");
      for (const [label, text] of [["Name", name], ["Base URL", url]]) {
        await page.ev(`(() => { const i = [...document.querySelectorAll("[data-provider-editor] label")].find((l) => l.firstChild.textContent === ${JSON.stringify(label)}).querySelector("input"); i.focus(); i.select(); })()`);
        await page.type(text);
      }
      await page.click("[data-provider-editor] [type=submit]");
    },
  });
}

export default async function ({ sandbox, chrome, check }) {
  const model = `http://127.0.0.1:${sandbox.port + 1}`;
  const row = (id) => `document.querySelector('[data-provider="${id}"]')`;
  const inView = (it) => `(() => { const e = ${it}, b = e?.getBoundingClientRect(), m = ${main}.getBoundingClientRect(), top = ${main}.querySelector("header").getBoundingClientRect().bottom; return !!b?.height && b.top >= top && b.bottom <= m.bottom; })()`;

  // The last row of a page has the least room, and a reason takes more lines than "Connected".
  const lastRow = async (size, on, height) => {
    const [width, mobile] = size === "phone" ? [390, true] : [1100, false];
    await on.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile });
    await on.section("local");
    // Chrome keeps the rows in place when one of them grows. Not every browser does.
    await on.ev(`${main}.style.overflowAnchor = "none"`);
    await on.hold("POST", "/test");
    await on.add(`Zulu ${size}`, "http://127.0.0.1:9/v1");
    await on.held();
    await on.settled();
    // On a busy computer the next picture can come before the answer is in it.
    await on.ev("(() => { const frame = window.__frame = requestAnimationFrame; let early = 9; window.requestAnimationFrame = (go) => early-- > 0 ? (queueMicrotask(() => go(performance.now())), 0) : frame(go); })()");
    await on.free();
    const it = row(`custom-zulu-${size}`);
    await on.until(`${it}.querySelector("[role=status]").innerText`);
    await on.ev("(window.requestAnimationFrame = window.__frame, 0)");
    await on.settled();
    check(`${size}: who stays sees how the test went`, await on.ev(inView(it)), await on.ev(`[${it}.querySelector("[role=status]").innerText, ${main}.scrollTop, ${main}.scrollHeight - ${main}.clientHeight, Math.round(${it}.getBoundingClientRect().bottom), Math.round(${main}.getBoundingClientRect().bottom)]`));
  };

  const page = await settings(chrome, sandbox, "desktop");
  await page.section("providers");
  await page.hold("POST", "/test");
  await page.add("Acme", `${model}/v1`);
  await page.held();
  check("a new provider comes into view", await page.until(inView(row("custom-acme"))));
  let by = await page.leave(5000);
  await page.free();
  await page.until(`${row("custom-acme")}.querySelector("[role=status]").innerText`);
  await page.until(`${modal}.querySelector('[aria-label="Test Acme"]:enabled')`);
  let jump = await page.jumped();
  check("the page stays where it is when a connection test ends", by > 100 && jump === 0, { by, jump });

  await page.leave(-5000);
  await page.hold("GET", "/api/settings");
  await page.add("Bolt", `${model}/v1`);
  await page.held();
  await page.until("!document.querySelector('[data-provider-editor]')");
  by = await page.leave(5000);
  await page.free();
  await page.until(row("custom-bolt"));
  jump = await page.jumped();
  check("and when a provider is saved", by > 100 && jump === 0, { by, jump });
  await page.until(`${modal}.querySelector('[aria-label="Test Bolt"]:enabled')`, 10_000);

  // A setting that is only there once the computer has answered.
  const late = "Use NB Code from your other devices";
  const find = async () => {
    // It is marked for a moment, and nothing happens when the same one is picked again until then.
    await page.until("!document.querySelector('.nb-setting-found')");
    await page.section("appearance");
    await page.hold("GET", "/web-access");
    await page.ev("(() => { const i = document.querySelector('[aria-label=\"Search settings\"]'); i.focus(); i.select(); })()");
    await page.type(late);
    await page.ev(`[...document.querySelectorAll('[aria-label="Search results"] button')].find((b) => b.innerText.includes(${JSON.stringify(late)})).click()`);
    await page.held();
  };
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 480, deviceScaleFactor: 1, mobile: false });
  const setting = `document.querySelector('[data-setting="${late}"]')`;
  await find();
  await page.free();
  check("a search leads to a setting that comes late", await page.until(inView(setting)) && await page.until(`${setting}.contains(document.activeElement)`));
  await find();
  by = await page.leave(150);
  await page.free();
  const marked = await page.until(`${setting}?.classList.contains("nb-setting-found")`);
  jump = await page.jumped();
  check("but not once someone scrolls on", marked && by > 100 && jump === 0, { by, jump });

  await lastRow("desktop", page, 400);

  const small = await settings(chrome, sandbox, "phone");
  await sandbox.api("PUT", "/api/tailscale/web-access", { enabled: true });
  const pair = async (name) => {
    await small.section("appearance");
    await small.section("tailscale");
    await small.until("document.querySelector('[data-pairing-name]')");
    await small.click("[data-pairing-name]");
    await small.type(name);
    await small.hold("POST", "/pair-tokens");
    await small.click("[data-create-pairing]");
    await small.held();
  };
  const link = "document.querySelector('[data-new-pairing]')";
  await pair("Laptop");
  await small.free();
  check("a new pairing link comes into view", await small.until(inView(link)), await small.ev(`(() => { const b = ${link}.getBoundingClientRect(); return [Math.round(b.top), Math.round(b.bottom), innerHeight, ${main}.scrollTop]; })()`));
  await pair("Tablet");
  // Where everything still fits, the page is at its top.
  by = await small.leave((await small.ev(`${main}.scrollTop`)) ? -5000 : 5000);
  await small.free();
  await small.until(link);
  await small.until("document.querySelectorAll('[data-pairing-row]').length === 2");
  jump = await small.jumped();
  check("and leaves the page alone once someone scrolls on", by && jump === 0, { by, jump });

  await lastRow("phone", small, 560);
  check("nothing is logged as an error", !page.errors.length && !small.errors.length, [...page.errors, ...small.errors].slice(0, 3));
}
