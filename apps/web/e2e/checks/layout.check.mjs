import { sleep } from "../browser.mjs";

// The columns share every window width without squeezing the thread, and their dividers follow the pointer.
const LINES = "[...document.querySelectorAll('[role=separator][aria-valuenow]')]";
const SEEN = `(() => {
  const box = (e) => e?.getBoundingClientRect();
  const scale = box(document.body).width / document.body.offsetWidth;
  const bar = box(document.querySelector("[data-composer-shell]"));
  const tabs = document.querySelector("[role=tablist][aria-label='Side panel']");
  const buttons = [...document.querySelectorAll("[data-composer-shell] [data-composer-toolbar] button")].filter((b) => b.offsetWidth);
  const middles = buttons.map((b) => box(b).y + box(b).height / 2);
  return {
    lines: ${LINES}.map((e) => Math.round(box(e).x / scale)),
    drawers: document.querySelectorAll("[data-drawer]").length,
    page: Math.round(innerWidth / scale),
    overflow: document.documentElement.scrollWidth > innerWidth,
    thread: Math.round(box(document.querySelector("[data-timeline-scroll]")).width / scale),
    rows: Math.round((Math.max(...middles) - Math.min(...middles)) / scale),
    approvals: buttons.some((b) => b.hasAttribute("data-composer-autonomy-btn")),
    cut: buttons.filter((b) => box(b).right > bar.right || box(b).left < bar.left || b.scrollWidth > b.clientWidth + 1).map((b) => b.ariaLabel ?? b.innerText),
    hiddenTabs: tabs ? tabs.scrollWidth - tabs.clientWidth : 0,
    onTop: buttons.filter((b, i) => i && box(b).left < box(buttons[i - 1]).right - 1).map((b) => b.ariaLabel ?? b.innerText),
  };
})()`;

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const page = await chrome.page(sandbox.base);
  const resize = async (width, height = 760) => {
    await page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await page.until(`innerWidth === ${width}`);
    await page.settled();
  };
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=diff`);
  await page.emit(threads[0].id, { type: "meta", provider_id: "mock", model: "mock-1", started: true });
  await page.until("document.querySelector('[data-composer-toolbar]')");

  // Lines between columns at each width: the sidebar makes room first, then the side panel.
  const widths = [[1736, 2], [1440, 2], [1300, 2], [1160, 2], [1040, 2], [975, 2], [960, 1], [880, 1], [765, 1], [700, 0]];
  const wrong = [];
  for (const zoom of [1, 1.5]) {
    await page.ev(`localStorage.setItem("nb-code-zoom", "${zoom}")`);
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=diff`);
    for (const [width, lines] of widths) {
      await resize(Math.round(width * zoom));
      let seen, right;
      // A busy computer lays the page out a little later.
      for (const end = Date.now() + 5000; !right && Date.now() < end; await sleep(40)) {
        seen = await page.ev(SEEN);
        const squeezed = seen.lines.length && seen.thread < 400 - seen.lines.length;
        right = seen.lines.length === lines && !seen.overflow && !squeezed && seen.rows <= 3 && !seen.cut.length && !seen.hiddenTabs && !seen.onTop.length && (seen.approvals || width < 1160);
      }
      if (!right) wrong.push({ zoom, width, ...seen });
    }
  }
  check("every window width shows the columns it has room for, a readable thread and the message bar on one row, with the approvals beside a panel too", wrong.length === 0, wrong);

  await page.ev(`localStorage.setItem("nb-code-zoom", "1")`);
  await resize(1300);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=diff`);
  const middle = (index) => `(() => { const b = ${LINES}[${index}].getBoundingClientRect(); return b.x + b.width / 2; })()`;
  const at = (index) => page.ev(middle(index));
  const comesTo = (index, x) => page.until(`Math.abs(${middle(index)} - ${x}) <= 1`, 3000);
  const mouse = (type, x) => page.send("Input.dispatchMouseEvent", { type, x, y: 400, button: "left", buttons: 1, clickCount: 1 });
  for (const [index, name, beyond] of [[0, "sidebar", -150], [1, "side panel", -400]]) {
    const start = await at(index);
    let follows = true;
    await mouse("mousePressed", start);
    for (const step of [-20, -40, -60]) {
      await mouse("mouseMoved", start + step);
      follows = (await comesTo(index, start + step)) && follows;
    }
    await mouse("mouseMoved", start + beyond);
    const stops = await page.until(`${middle(index)} < ${start - 61}`) && (await page.settled(), await at(index)) > start + beyond;
    await mouse("mouseMoved", start - 30);
    follows = (await comesTo(index, start - 30)) && follows;
    await mouse("mouseReleased", start - 30);
    check(`the ${name}'s edge stays under the pointer, also after going past its limit`, follows && stops, { follows, stops });
  }

  const [side, panel] = [await at(0), await at(1)];
  await page.goto(`/?project=${project.id}&thread=${threads[1].id}&panel=diff`);
  check("the widths are kept after a reload", (await comesTo(0, side)) && (await comesTo(1, panel)));
  await resize(1000);
  await resize(1300);
  check("and come back when the window grows again", (await comesTo(0, side)) && (await comesTo(1, panel)));

  await page.ev(`${LINES}[1].focus()`);
  await page.key("ArrowRight");
  check("arrow keys move the focused line", await page.until(`Math.abs(${LINES}[1].getBoundingClientRect().x - ${panel}) > 10`));
  await mouse("mousePressed", await at(1));
  await mouse("mouseMoved", 1290);
  check("dragging the side panel shut closes it", await page.until(`${LINES}.length === 1`));
  await mouse("mouseReleased", 1290);

  await page.ev(`localStorage.setItem("nb-code-layout-v1", '{"sidebarWidth":300,"rightPanelWidth":330}'); localStorage.setItem("nb-code-workbench-width-v1", "420")`);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=diff`);
  check("widths that an earlier version saved are kept", (await comesTo(0, 300)) && (await comesTo(1, 1300 - 420)), [await at(0), await at(1)]);
}
