// With little room, on a phone and beside a side panel, every setting of the message box stays in reach and every number says what it is.
// Enough messages for a context of two digits, which needs the most room.
export const options = { projects: 1, threads: 2, messages: 20 };

const SPEEDS = [{ id: "fast", name: "Fast", description: "1.5x speed" }, { id: "ultrafast", name: "Ultrafast", description: "3x speed", costs_extra: true }];

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const at = `/?project=${project.id}&thread=${threads[0].id}`;

  for (const [name, size, width, height, address] of [["phone", "phone", 390, 844, at], ["beside a panel", "desktop", 1280, 800, `${at}&panel=diff`]]) {
    const page = await chrome.page(sandbox.base, size);
    if (size === "desktop") await page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    // The sandbox has no subscription, so the page is told of one.
    await page.serve(sandbox.base, async (request) => {
      const { pathname, search } = new URL(request.url);
      if (pathname === "/api/providers/mock/models") {
        const body = await (await fetch(sandbox.base + pathname, { headers: request.headers })).json();
        return Response.json({ ...body, models: body.models.map((it) => ({ ...it, speeds: SPEEDS })) });
      }
      // The page also takes a status without the limits, and this one is about them.
      const answer = await fetch(sandbox.base + pathname + (pathname === "/api/status" ? "" : search), { method: request.method, headers: request.headers, body: request.method === "GET" ? undefined : await request.text() });
      if (pathname !== "/api/status") return new Response(answer.status === 204 ? null : await answer.arrayBuffer(), { status: answer.status, headers: { "content-type": answer.headers.get("content-type") ?? "text/plain" } });
      const status = await answer.json();
      const week = { id: "seven_day", label: "Weekly", left_percent: 68, resets_at_utc: null };
      status.cluster.pools = [{ pool: "mock", status: "ok", left_percent: 68, windows: [week], weekly_window: week }];
      status.provider_balances = [];
      status.providers.find((it) => it.id === "mock").provider_tier = "frontier";
      return Response.json(status);
    });
    await page.goto(address);
    await page.until("document.querySelector('[data-usage-horizon]')?.innerText.includes('68%')", 10_000);
    await page.settled();

    const bar = "document.querySelector('[data-composer-toolbar]')";
    const clipped = await page.ev(`(() => { const box = document.querySelector('[data-composer-shell]').getBoundingClientRect(); return [...${bar}.querySelectorAll('button')].filter((b) => b.offsetWidth).filter((b) => { const r = b.getBoundingClientRect(); return r.left < box.left || r.right > box.right || b.scrollWidth > b.clientWidth + 1; }).map((b) => b.ariaLabel ?? b.innerText); })()`);
    check(`${name}: nothing in the message box is cut off`, clipped.length === 0, clipped);
    check(`${name}: the page doesn't scroll sideways`, await page.ev("document.documentElement.scrollWidth <= innerWidth"));

    // Two percentages next to each other each have their name.
    const numbers = await page.ev(`["[data-context-bar]", "[data-usage-horizon]"].map((it) => document.querySelector(it)).map((b) => ({ shown: b.offsetWidth > 0, text: b.innerText.replace(/\\s+/g, " ").trim(), label: b.ariaLabel }))`);
    check(`${name}: how full the context is and what is left of the plan are told apart`, numbers.every((it) => it.shown) && /^Ctx \d\d%$/.test(numbers[0].text) && /^Quota 68%/.test(numbers[1].text) && /^Context \d+% full/.test(numbers[0].label) && /68% left/.test(numbers[1].label), numbers);

    for (const [id, control] of [["mode", "data-mode-control"], ["effort", "data-effort-control"]]) {
      await page.click("[data-composer-more]");
      const row = `[data-more-item="${id}"]`;
      check(`${name}: the + menu has the ${id} and what it is set to`, await page.until(`(() => { const r = document.querySelector('${row}'); return r && r.children.length > 2 && r.innerText.trim().split("\\n").length > 1; })()`), await page.ev("[...document.querySelectorAll('[data-more-item]')].map((e) => e.innerText)"));
      await page.click(row);
      await page.until("document.querySelector('[data-more-choice]')");
      const inside = await page.ev("[...document.querySelectorAll('[data-more-choice]')].every((e) => { const r = e.getBoundingClientRect(); return r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight; })");
      const pick = id === "mode" ? "Plan" : "Persistent";
      await page.click(`[data-more-choice="${pick}"]`);
      check(`${name}: and changes it`, inside && (await page.until(`document.querySelector('[${control}]')?.ariaLabel.includes("${pick}")`)), await page.ev(`document.querySelector('[${control}]')?.ariaLabel`));
    }

    // A speed that costs extra can be chosen here as well, and is never on without a sign.
    const sign = "[...document.querySelectorAll('[data-speed-sign], [data-speed-on]')].filter((e) => e.getClientRects().length)";
    check(`${name}: the usual speed has no sign`, (await page.ev(`${sign}.length`)) === 0);
    await page.click("[data-composer-more]");
    await page.click('[data-more-item="speed"]');
    check(`${name}: the + menu has the speeds and says which one costs extra`, await page.until("[...document.querySelectorAll('[data-more-choice]')].map((e) => e.innerText.trim().replace(/\\s+/g, ' ')).join() === 'Usual,Fast,Ultrafast Costs extra'"), await page.ev("[...document.querySelectorAll('[data-more-choice]')].map((e) => e.innerText)"));
    await page.click('[data-more-choice="Ultrafast"]');
    check(`${name}: a faster speed that is on has one sign in sight`, await page.until(`${sign}.length === 1`), await page.ev(`${sign}.map((e) => e.outerHTML)`));
    check(`${name}: and it is inside the message box`, await page.ev(`(() => { const box = document.querySelector('[data-composer-shell]').getBoundingClientRect(), r = ${sign}[0].getBoundingClientRect(); return r.width >= 12 && r.left >= box.left && r.right <= box.right; })()`));
    check(`${name}: the button says so in words`, /Speed: Ultrafast, costs extra$/.test(await page.ev("document.querySelector('[data-composer-more]').ariaLabel")));
    // In the usual mode a phone hides the effort for the numbers, and the + button takes over its sign.
    await page.click("[data-composer-more]");
    await page.click('[data-more-item="mode"]');
    await page.click('[data-more-choice="Build"]');
    await page.until("document.querySelector('[data-mode-control]')?.ariaLabel.includes('Build')");
    await page.settled();
    check(`${name}: also in the usual mode`, await page.until(`${sign}.length === 1 && ${sign}[0].matches("${size === "phone" ? "[data-composer-more] [data-speed-sign]" : "[data-speed-on]"}")`), await page.ev(`${sign}.map((e) => e.outerHTML)`));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/composer-${size}.jpg`);
    check(`${name}: no page errors`, page.errors.length === 0, page.errors.slice(0, 3));
    await page.close();
    await sandbox.api("PATCH", `/api/threads/${threads[0].id}`, { speed: "" });
  }

  // Safari on a phone leaves this much, and on a start page the message box stands in the middle of it.
  const small = await chrome.page(sandbox.base, "phone");
  await small.send("Emulation.setDeviceMetricsOverride", { width: 390, height: 664, deviceScaleFactor: 1, mobile: true });
  await small.send("Page.addScriptToEvaluateOnNewDocument", { source: `localStorage.setItem("nb-code-drafts:v1", JSON.stringify({ "proj:${project.id}": { text: "Typed" } }))` });
  await small.goto(`/?project=${project.id}`);
  await small.until("document.querySelector('[data-composer-shell] textarea')?.value === 'Typed'");
  await small.settled();
  await small.click("[data-composer-more]");
  await small.until("document.querySelector('[data-more-item]')");
  const reach = `[...document.querySelectorAll('[data-more-item]')].filter((item) => { item.scrollIntoView({ block: "nearest" }); const r = item.getBoundingClientRect(); return ![r.top + 2, r.bottom - 2].every((y) => item.contains(document.elementFromPoint(r.left + r.width / 2, y))); }).map((item) => item.innerText)`;
  check("start page on a phone: everything in the + menu can be reached", (await small.ev(reach)).length === 0, await small.ev(`[${reach}, JSON.stringify(document.querySelector('[role=menu]').getBoundingClientRect())]`));
  await small.close();

  for (const width of [360, 390]) {
    const page = await chrome.page(sandbox.base, "phone");
    await page.send("Emulation.setDeviceMetricsOverride", { width, height: 844, deviceScaleFactor: 1, mobile: true });
    const seen = (view) => `(() => { const r = document.querySelector('[role=tab][data-panel-view="${view}"]')?.getBoundingClientRect(), box = document.querySelector('[role=tablist][aria-label="Side panel"]')?.getBoundingClientRect(); return !!r && r.left >= box.left - 1 && r.right <= box.right + 1; })()`;
    await page.goto(`${at}&panel=agents`);
    await page.settled();
    check(`${width} px: the panel's last tab is in view when it is the open one`, await page.until(seen("agents")));
    await page.ev("document.querySelector('[role=tab][data-panel-view=changes]').click()");
    check(`${width} px: and the first one when that is opened`, await page.until(seen("changes")));
    await page.ev("document.querySelector('[role=tab][data-panel-view=agents]').click()");
    check(`${width} px: and the last one again`, await page.until(seen("agents")));
    await page.send("Emulation.setDeviceMetricsOverride", { width: 720, height: 844, deviceScaleFactor: 1, mobile: true });
    await page.settled();
    await page.send("Emulation.setDeviceMetricsOverride", { width, height: 844, deviceScaleFactor: 1, mobile: true });
    check(`${width} px: also after the panel got narrower`, await page.until(seen("agents")));
    check(`${width} px: the page itself stays in place`, await page.ev("scrollX === 0 && document.documentElement.scrollWidth <= innerWidth"));
    await page.close();
  }
}
