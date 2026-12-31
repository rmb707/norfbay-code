// An answer can be a chart, a diagram, a drawing or a page. They are drawn in the reply, in the colors of the app.
import { createServer } from "node:net";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 6, messages: 2 };

const block = (lang, spec) => `\`\`\`${lang}\n${typeof spec === "string" ? spec : JSON.stringify(spec)}\n\`\`\``;
const days = Array.from({ length: 30 }, (_, i) => `Nov ${i + 1}`);
const wave = (from, by) => days.map((_, i) => Math.round(from + by * Math.sin(i / 3) + i));

const CHARTS = [
  "The daemon takes most of the build. It got four times faster.",
  block("chart", { type: "stats", items: [{ label: "Full build", value: 48, unit: "s", was: 212, good: "down" }, { label: "Tests passed", value: 610, was: 540, trend: [480, 500, 540, 540, 590, 610] }, { label: "Coverage", value: 81.4, unit: "%", was: 84, }, { label: "Open bugs", value: 12 }] }),
  block("chart", { type: "bar", title: "Build time by crate", unit: "s", labels: ["nb-core", "nb-providers", "nb-daemon with everything it needs", "nb-context"], values: [41, 96, 212, 0.4], highlight: "nb-daemon with everything it needs", note: "Measured on this Mac, three runs each" }),
  block("chart", { type: "bar", title: "Before and after", unit: "ms", labels: ["Open a chat", "Search", "Change"], series: [{ name: "Before", values: [420, 1310, -40] }, { name: "After", values: [80, 95, 25] }] }),
].join("\n\n");
const TIMES = [
  block("chart", { type: "line", title: "Requests a day", labels: days, series: [{ name: "Claude", values: wave(120, 40) }, { name: "Codex", values: wave(60, 25).map((v, i) => (i > 11 && i < 15 ? null : v)) }, { name: "Local", values: wave(20, 12) }], goal: { name: "Plan limit", value: 170 } }),
  block("chart", { type: "column", title: "Tokens a week", stacked: true, labels: ["W44", "W45", "W46", "W47", "W48"], series: [{ name: "Read", values: [120000, 210000, 180000, 260000, 90000] }, { name: "Written", values: [20000, 40000, 25000, 61000, 12000] }] }),
  block("chart", { type: "area", title: "Memory", unit: "MB", labels: days, values: wave(300, 80) }),
].join("\n\n");
const PARTS = [
  block("chart", { type: "share", title: "Where the disk went", unit: "GB", items: [["Build output", 144], ["Models", 98], ["Chats", 31], ["Videos", 22], ["Cache", 12], ["Logs", 6], ["Other", 3], ["Fonts", 1]].map(([label, value]) => ({ label, value })) }),
  block("chart", { type: "meter", title: "How far the move is", items: [{ label: "Files", value: 34, of: 50 }, { label: "Tests", value: 610, of: 610 }, { label: "Docs", value: 2, of: 40 }] }),
  block("mermaid", "flowchart LR\n  A[Message] --> B{Agent busy?}\n  B -- yes --> C[Wait in the queue]\n  B -- no --> D[Start a reply]\n  C --> D\n  D --> E[(Database)]"),
  block("mermaid", "sequenceDiagram\n  participant U as You\n  participant N as NB Code\n  U->>N: Send\n  N-->>U: Reply"),
].join("\n\n");
const PAGES = [
  block("svg", '<svg viewBox="0 0 300 90" xmlns="http://www.w3.org/2000/svg"><title>The new header</title><rect x="1" y="1" width="298" height="60" rx="10" fill="var(--surface-elevated)" stroke="var(--border-strong)"/><circle cx="30" cy="31" r="12" fill="var(--accent)"/><text x="54" y="36" fill="var(--fg)" font-size="14">Header</text></svg>'),
  block("html-preview", '<title>Two layouts</title><style>.row{display:flex;gap:12px}.box{flex:1;height:110px;border-radius:12px;background:var(--surface-elevated);border:1px solid var(--border);padding:12px}</style><div class="row"><div class="box">Before</div><div class="box" style="border-color:var(--accent)">After</div></div>'),
  block("html-preview", '<div style="height:100vh">Fills its frame</div>'),
  block("html-preview", '<p style="margin:0">Plain page</p>'),
  block("chart", "{ type: bar"),
  block("chart", { type: "radar", values: [1] }),
  block("mermaid", "flowchart LR\n  A --> --> B"),
].join("\n\n");

/** Ways to name a server in a preview without a script that makes the link. No policy covers them. */
const LINKS = {
  "in capitals": (at) => `<HTML><HEAD><LiNk REL=PreConnect HREF="${at}"></HEAD><BODY>Page</BODY></HTML>`,
  "in a drawing": (at) => `<svg viewBox="0 0 9 9"><template><foreignObject><link rel="preconnect" href="${at}"/></foreignObject></template></svg>`,
  "in a template": (at) => `<p>Page</p><template><div><template><link rel="preconnect" href="${at}"></template></div></template><script>const inner = document.querySelector("template").content.querySelector("template"); document.body.append(inner.content.cloneNode(true))</script>`,
  "in a shadow": (at) => `<div><template shadowrootmode="open"><link rel="preconnect" href="${at}">Page</template></div>`,
  "in a frame": (at) => `<iframe srcdoc="<link rel=preconnect href=${at}>"></iframe>`,
  "in a noscript": (at) => `<noscript><p title='</noscript><link rel="preconnect" href="${at}">'></p></noscript>`,
};

/** Counts who connects. */
async function listen() {
  const counted = { connections: 0 };
  const server = createServer((socket) => {
    counted.connections++;
    socket.on("error", () => {}).destroy();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return Object.assign(counted, { at: `http://127.0.0.1:${server.address().port}/`, close: () => server.close() });
}

export default async function ({ sandbox, chrome, check }) {
  const { threads } = sandbox.projects[0];
  const servers = await Promise.all(Object.keys(LINKS).map(listen));
  const links = Object.values(LINKS).map((page, i) => block("html-preview", page(servers[i].at))).join("\n\n");
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  db.exec("PRAGMA busy_timeout=5000");
  [CHARTS, TIMES, PARTS, PAGES, links].forEach((reply, i) => db.prepare("UPDATE timeline_items SET content=? WHERE thread_id=? AND role='assistant'").run(reply, threads[i].id));
  db.close();
  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}.jpg`)));

  const page = await chrome.page(sandbox.base);
  const tall = (on, width, height) => on.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  await tall(page, 1280, 1500);
  const open = (i, on = page) => on.goto(`/?thread=${threads[i].id}`);
  const all = (selector) => `[...document.querySelectorAll('${selector}')]`;
  const sound = `${all("[data-visual]")}.every((it) => !/NaN|Infinity|undefined/.test(it.outerHTML))`;

  await open(0);
  check("key figures and bars are drawn", await page.until(`${all("[data-chart]")}.map((it) => it.dataset.chart).join() === 'stats,bar,bar'`), await page.ev(`${all("[data-visual]")}.map((it) => it.innerText.slice(0, 80))`));
  check("with sound numbers", await page.ev(sound));
  const widths = await page.ev(`${all("[data-chart=bar]")}[0] && [...${all("[data-chart=bar]")}[0].querySelectorAll('[data-bar]')].map((it) => it.getBoundingClientRect().width)`);
  check("a bar is as long as its number", Math.abs(widths[2] / widths[0] - 212 / 41) < 0.05 && widths[3] >= 2, widths);
  check("less than before is good where less is better", await page.ev(`(() => { const [time, tests, coverage] = ${all("[data-chart=stats] svg[class*=size-3]")}; return time.getAttribute('class').includes('success') && tests.getAttribute('class').includes('success') && coverage.getAttribute('class').includes('danger'); })()`));
  check("a name says what untitled figures are", await page.ev("document.querySelector('[data-visual] figcaption').innerText.startsWith('Key figures')"));
  check("nothing in an old reply moves", await page.ev("!document.querySelector('[data-arrives]')"));
  check("a chart fits its reply", await page.ev(`${all("[data-visual]")}.every((it) => it.scrollWidth <= it.clientWidth + 1)`));
  await shot(page, "charts");
  await page.click("[data-visual=chart]:nth-of-type(1) [data-visual-table]");
  check("every chart is also a table", await page.until(`${all("[data-visual] figcaption [aria-pressed=true]")}.length === 1 && ${all("[data-visual] table")}.some((it) => !it.closest('.sr-only') && it.innerText.includes('Tests passed'))`));

  await open(1);
  check("lines, columns and areas are drawn", await page.until(`${all("[data-chart]")}.map((it) => it.dataset.chart).join() === 'line,column,area'`));
  check("with sound numbers too", await page.ev(sound));
  check("a line stops where a number is missing", (await page.ev(`${all("[data-chart=line] svg path")}.length`)) === 4);
  await page.ev("document.querySelector('[data-chart=line] [role=group][tabindex]').focus()");
  await page.key("Home");
  await page.key("ArrowRight");
  check("arrow keys read out its values", await page.until("/Nov 2[^]*Claude[^]*Codex/.test(document.querySelector('[data-chart=line] [role=status]')?.innerText)"), await page.ev("document.querySelector('[data-chart=line] [role=status]')?.innerText"));
  await shot(page, "times");

  await open(2);
  check("parts, progress and diagrams are drawn", await page.until(`${all("[data-chart]")}.map((it) => it.dataset.chart).join() === 'share,meter' && ${all("[data-visual=mermaid] img")}.filter((it) => it.naturalWidth > 50).length === 2`, 20_000), await page.ev(`${all("[data-visual]")}.map((it) => it.innerText.slice(0, 200))`));
  check("the smallest parts are one", await page.ev("document.querySelector('[data-chart=share]').innerText.includes('3 others')"));
  const colors = () => page.ev(`${all("[data-visual=mermaid] img")}[0].src`);
  const dark = await colors();
  await shot(page, "parts");
  await page.ev("document.documentElement.dataset.theme = 'light'");
  check("a diagram follows the theme", await page.until(`${all("[data-visual=mermaid] img")}[0]?.src.length > 50 && ${all("[data-visual=mermaid] img")}[0].src !== ${JSON.stringify(dark)}`, 10_000));
  await shot(page, "parts-light");

  await open(3);
  const heights = `${all("[data-inline-visual-card] iframe")}.map((it) => it.clientHeight)`;
  check("a preview is as high as what it shows", await page.until(`(([drawing, layouts, full, plain]) => drawing > 100 && drawing < 400 && layouts > 130 && layouts < 200 && full === 300 && plain === 80)(${heights})`), await page.ev(heights));
  check("and has the name it gives itself", (await page.ev(`${all("[data-inline-visual-card] iframe")}.map((it) => it.title).join()`)) === "The new header,Two layouts,Preview,Preview");
  check("one that uses the app's colors has no white paper behind it", (await page.ev(`${all("[data-inline-visual-card] iframe")}.map((it) => it.classList.contains('bg-white')).join()`)) === "false,false,true,true");
  check("what can't be drawn shows its code and the reason", await page.until(`${all("[data-visual=broken]")}.length === 3 && ${all("[data-visual=broken]")}.every((it) => it.querySelector('pre') && it.innerText.includes("can't be drawn"))`, 10_000), await page.ev(`${all("[data-visual=broken]")}.map((it) => it.innerText.slice(0, 160))`));
  await shot(page, "pages");

  await open(4);
  const cards = all("[data-inline-visual-card]");
  await page.until(`${cards}.length === ${servers.length}`);
  // Waits all of it when nothing connects, longer on a slow computer.
  await poll(() => servers.some((it) => it.connections), 3000);
  Object.keys(LINKS).forEach((where, i) => check(`a preview can't connect with a link ${where}`, servers[i].connections === 0, servers[i].connections));
  // The same links do connect once they are allowed to, so the servers would have noticed.
  await page.ev(`${cards}.forEach((it) => [...it.querySelectorAll("button")].find((b) => b.innerText === "Allow internet access").click())`);
  await poll(() => servers.every((it) => it.connections), 15_000);
  Object.keys(LINKS).forEach((where, i) => check(`and does when allowed, ${where}`, servers[i].connections > 0));
  servers.forEach((it) => it.close());

  await open(5);
  const chart = block("chart", { type: "column", title: "Five days", labels: ["Mon", "Tue", "Wed", "Thu", "Fri"], values: [3, 5, 2, 8, 6] });
  await page.type(`[[slow]] [[say Here it is.\n\n${chart}\n\nFriday was calmer than Thursday, and the week as a whole was busier than the one before it.]] How was the week?`);
  await page.key("Enter");
  check("while a chart is written, its place says so", await page.until("document.querySelector('[data-visual=coming]')", 20_000));
  check("then it draws itself", await page.until("document.querySelector('[data-chart=column][data-arrives]')", 20_000));
  check("and stays when the reply is done", (await page.until("!document.querySelector('[data-stop-turn-btn]')", 30_000)) && (await page.until("document.querySelector('[data-chart=column]')")));

  const phone = await chrome.page(sandbox.base, "phone", { theme: "light" });
  await tall(phone, 390, 1500);
  for (const [i, name] of [[0, "charts"], [1, "times"], [2, "parts"], [3, "pages"]]) {
    await open(i, phone);
    await phone.until("document.querySelector('[data-visual], [data-inline-visual-card]')");
    if (i === 2) await phone.until(`${all("[data-visual=mermaid] img")}.length === 2`, 20_000);
    check(`on a phone ${name} fit too`, await phone.ev(`document.documentElement.scrollWidth <= 390 && ${all("[data-visual]")}.every((it) => it.scrollWidth <= it.clientWidth + 1)`));
    await shot(phone, `phone-${name}`);
  }
  check("no errors in the page", page.errors.length + phone.errors.length === 0, [...page.errors, ...phone.errors]);
}
