// A click in the list of threads opens the thread it was meant for, also when a reply or the click itself moves the rows.
export const options = { projects: 5, threads: 4, messages: 2 };

const NAV = "document.querySelector('[aria-label=\"Projects and threads\"]')";
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export default async function ({ sandbox, chrome, check }) {
  const { projects } = sandbox;
  const [home] = projects;
  const start = home.threads[0].id;
  const other = (id) => projects.flatMap(({ threads }) => threads).find((thread) => thread.id === id);
  const at = (x, y) => `document.elementFromPoint(${x}, ${y})?.closest("[data-thread-id]")?.dataset.threadId ?? null`;
  const said = async (id) => (await sandbox.api("GET", `/api/threads/${id}/state`)).timeline.filter((item) => item.role === "assistant" && item.content?.includes("Done.")).length;
  const reply = async (id) => {
    const before = await said(id);
    await sandbox.api("POST", `/api/threads/${id}/send`, { content: "[[say Done.]]" });
    for (let i = 0; i < 200 && (await said(id)) === before; i++) await wait(50);
  };
  const open = async (size) => {
    const page = await chrome.page(sandbox.base, size);
    // A tablet on its side has the list beside the thread.
    if (size) await page.send("Emulation.setDeviceMetricsOverride", { width: 1180, height: 820, deviceScaleFactor: 1, mobile: true });
    await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    await page.goto(`/?project=${home.project.id}&thread=${start}`);
    const mouse = (type, x, y, clickCount) => page.send("Input.dispatchMouseEvent", { type, x, y, ...(clickCount && { button: "left", clickCount }) });
    return {
      page,
      shown: () => page.ev("new URLSearchParams(location.search).get('thread')"),
      move: (x, y) => mouse("mouseMoved", x, y),
      press: async (x, y, count = 1) => { await mouse("mousePressed", x, y, count); await mouse("mouseReleased", x, y, count); },
      /** Where a row is once the list stands still: on a busy computer it unfolds for a while. */
      steady: async (id) => {
        const place = () => page.ev(`(() => { const row = ${NAV}.querySelector('[data-thread-id="${id}"] [data-nav-row]'); row.scrollIntoView({ block: "nearest" }); const box = row.getBoundingClientRect(); return [box.x + box.width / 2, box.y + box.height / 2]; })()`);
        for (let i = 0, was = null; i < 60; i++) {
          const is = await place();
          if (String(is) === String(was) && (await page.ev(at(...is))) === id) return is;
          was = is;
          await wait(400);
        }
        throw new Error("the list never stood still");
      },
      listed: () => page.ev(`[...${NAV}.querySelectorAll("[data-thread-id]")].map((row) => row.dataset.threadId)`),
    };
  };

  // The mouse rests on a row while the person reads it.
  const { page, shown, move, press, steady, listed } = await open();
  await page.ev(`(${NAV}.querySelectorAll('[data-project-id] [data-nav-toggle][aria-expanded=false]').forEach((fold) => fold.click()), 1)`);
  await page.until(`${NAV}.querySelectorAll("[data-thread-id]").length >= 16`);
  await page.settled();
  const [last, aimed] = [projects.at(-1).threads[0].id, home.threads[2].id];
  let [x, y] = await steady(aimed);
  await move(x, y);
  await wait(3500);
  await reply(last);
  await wait(1500);
  check("a reply moves nothing under a mouse that rests on the list", (await page.ev(at(x, y))) === aimed, other(await page.ev(at(x, y)))?.title);
  await press(x, y);
  await wait(300);
  check("a click there opens that thread", (await shown()) === aimed, other(await shown())?.title);

  // Opening one of the threads that wait reads it, which takes it out of that view.
  await move(900, 400);
  const waiting = [projects[1], projects[2], projects[3]].map(({ threads }) => threads[1].id);
  for (const id of waiting) await reply(id);
  await page.click("[data-triage-filter=needs_me]");
  check("threads with news wait for the person", await page.until(`${JSON.stringify(waiting)}.every((id) => ${NAV}.querySelector('[data-thread-id="' + id + '"]'))`), await listed());
  await move(900, 400);
  await page.settled();
  const first = (await listed()).find((id) => waiting.includes(id));
  [x, y] = await steady(first);
  await move(x, y);
  await press(x, y);
  await wait(200);
  await press(x, y, 2);
  await wait(400);
  check("a double click opens the thread and not the next one", (await shown()) === first, [other(first).title, other(await shown())?.title]);
  await wait(1200);
  await press(x, y);
  await wait(300);
  check("nor does another click later on", (await shown()) === first, other(await shown())?.title);
  await move(900, 400);
  await wait(300);
  check("the open thread stays listed until another one is opened", (await listed()).includes(first), await listed());
  const next = (await listed()).find((id) => id !== first && waiting.includes(id));
  [x, y] = await steady(next);
  await move(x, y);
  await press(x, y);
  await wait(300);
  await move(900, 400);
  check("then it leaves the view", (await shown()) === next && (await page.until(`!${NAV}.querySelector('[data-thread-id="${first}"]')`)), await listed());

  // On a tablet nothing rests on the list, so its rows do move. A finger that was already on its way meant what it saw.
  const tablet = await open("tablet");
  await tablet.page.until(`${NAV}?.querySelectorAll("[data-thread-id]").length > 3`);
  await tablet.page.settled();
  // The project of the open thread is the last one by now, and goes to the top with a reply.
  const lowest = home.threads[3].id;
  const target = (await tablet.listed()).find((id) => !home.threads.some((thread) => thread.id === id));
  // Further down the list would scroll along, and nothing would move on screen.
  await tablet.page.ev(`${NAV}.scrollTop = 0`);
  [x, y] = await tablet.steady(target);
  // Taps in the moment when the rows have moved, before a person could see it.
  await tablet.page.ev(`(() => {
    const over = () => ${at(x, y)};
    const watch = () => {
      const row = document.elementFromPoint(${x}, ${y})?.closest("[data-nav-row]");
      if (!row || over() === ${JSON.stringify(target)}) return requestAnimationFrame(watch);
      const how = { bubbles: true, cancelable: true, clientX: ${x}, clientY: ${y}, detail: 1 };
      row.dispatchEvent(new PointerEvent("pointerdown", { ...how, pointerType: "touch" }));
      row.dispatchEvent(new PointerEvent("pointerup", { ...how, pointerType: "touch" }));
      row.dispatchEvent(new MouseEvent("click", how));
      self.__tapped = over() ?? "a project";
    };
    requestAnimationFrame(watch);
  })()`);
  await reply(lowest);
  check("a reply moves the rows on a tablet", await tablet.page.until("Boolean(self.__tapped)"), [other(target)?.title, await tablet.page.ev(`document.elementFromPoint(${x}, ${y})?.outerHTML.slice(0, 200) ?? ""`)]);
  await wait(300);
  check("a tap in that moment opens the thread that was there", (await tablet.shown()) === target, [other(target)?.title, other(await tablet.shown())?.title]);
  check("no page errors", page.errors.length + tablet.page.errors.length === 0, [...page.errors, ...tablet.page.errors].join("; "));
}
