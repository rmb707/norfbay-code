// What only shows on a phone or a tablet: room for names, thumb-sized buttons, the system's Back and large text.
import { DIALOG } from "../helpers.mjs";

export const options = { projects: 2, threads: 3, messages: 6 };

const TITLE = "document.querySelector('[data-header-thread-title]')?.innerText.trim()";
const DRAWER = "document.querySelector('[data-drawer=nav]')";
const SMALL = (scope) => `[...${scope}.querySelectorAll("button:not(.nb-inline-target)")].filter((b) => b.checkVisibility()).map((b) => [b.ariaLabel || b.innerText, Math.round(b.offsetWidth), Math.round(b.offsetHeight)]).filter(([, w, h]) => w < 44 || h < 44)`;
/** Buttons in `scope` that another control lies on top of, or that reach past the window. */
const LOST = (scope) => `[...document.querySelectorAll(${JSON.stringify(scope)})].filter((b) => b.checkVisibility()).filter((b) => {
  const r = b.getBoundingClientRect(), hit = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
  return r.width < 40 || r.right > innerWidth + 1 || !(b.contains(hit) || hit?.contains(b));
}).map((b) => b.ariaLabel || b.innerText)`;

export default async function ({ sandbox, chrome, check }) {
  const { base, projects: [{ project, threads: [one, two] }] } = sandbox;
  const at = (thread) => `/?project=${project.id}&thread=${thread.id}`;
  const size = (page, width, height) => page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 2, mobile: true });

  // On the home screen.
  const phone = await chrome.page(base, "phone");
  await phone.goto(at(one));
  const manifest = await phone.send("Page.getAppManifest");
  check("the app can be put on the home screen", manifest.url.endsWith("/manifest.webmanifest") && manifest.errors.length === 0, manifest.errors);
  const icons = await phone.ev(`(async () => {
    const files = [...JSON.parse(${JSON.stringify(manifest.data ?? "{}")}).icons.map((i) => [i.src, i.sizes]), [document.querySelector("link[rel=apple-touch-icon]").getAttribute("href"), "180x180"]];
    return Promise.all(files.map(async ([src, sizes]) => { const i = new Image(); i.src = src; await i.decode(); return i.naturalWidth + "x" + i.naturalHeight === sizes; }));
  })()`);
  check("with icons of the promised sizes", icons.length > 2 && icons.every(Boolean), icons);
  const tab = await phone.ev(`Promise.all([...document.querySelectorAll("link[rel=icon]")].map(async (link) => {
    const i = new Image(); i.src = link.href; await i.decode().catch(() => {});
    return [link.getAttribute("href"), (await fetch(link.href)).headers.get("content-type"), i.naturalWidth > 0];
  }))`);
  check("and the NB logo in the browser's tab", tab.length === 2 && tab.every(([, type, drawn]) => type.startsWith("image/") && drawn), tab);

  // Back.
  const openNav = async () => { await phone.click("[data-show-sidebar-btn]"); await phone.until(`${DRAWER} && history.state?.nbLayer`); await phone.settled(); };
  await openNav();
  await phone.ev("history.back()");
  check("Back closes the sidebar", await phone.until(`!${DRAWER}`));
  check("and stays in the thread", (await phone.ev(TITLE)) === one.title);
  await openNav();
  await phone.click(`[data-thread-id="${two.id}"] [data-nav-row]`);
  check("a thread chosen in the sidebar opens", await phone.until(`${TITLE} === ${JSON.stringify(two.title)} && !${DRAWER}`));
  await phone.until("!history.state?.nbLayer");
  await phone.ev("history.back()");
  check("and Back returns from it in one step", await phone.until(`${TITLE} === ${JSON.stringify(one.title)} && location.search.includes(${JSON.stringify(one.id)})`));
  await openNav();
  await phone.key("Escape");
  await phone.until(`!${DRAWER} && !history.state?.nbLayer`);
  check("what was closed by hand leaves nothing for Back", await phone.ev(`!history.state?.nbLayer && ${TITLE} === ${JSON.stringify(one.title)}`));

  for (const [what, menu, open] of [["the project organizer", "[data-sidebar-view-btn]", "[data-open-organizer]"], ["the find bar", "[data-title-menu]", "[data-header-find]"]]) {
    if (what === "the project organizer") await openNav();
    await phone.click(menu);
    await phone.click(open);
    const opened = await phone.until("document.querySelector('dialog[open], [data-thread-find-bar]') && history.state?.nbLayer");
    await phone.ev("history.back()");
    check(`Back closes ${what}`, opened && (await phone.until("!document.querySelector('dialog[open], [data-thread-find-bar]')")));
    await phone.key("Escape");
    await phone.until("!history.state?.nbLayer");
  }

  // A phone held sideways has little height.
  await size(phone, 844, 390);
  await openNav();
  await phone.click("[data-new-project-trigger]");
  await phone.until(DIALOG);
  await phone.settled();
  const past = await phone.ev(`(() => { const box = ${DIALOG}, foot = box.querySelector("form > div:last-child").getBoundingClientRect().top; box.querySelector("input[type=checkbox]").scrollIntoView({ block: "nearest" }); return box.querySelector("input[type=checkbox]").getBoundingClientRect().bottom - foot; })()`);
  check("every option of a new project can be scrolled to", past < 1, past);
  await phone.ev("history.back()");
  await phone.until(`!${DIALOG}`);
  await phone.key("Escape");
  const ask = { type: "user_input_required", request_id: "r1", question: "Which header should stay on top? ".repeat(9), options: ["Only the checkout header", "Both headers, the shop header above the checkout header", "Neither, let the page scroll"] };
  await phone.emit(one.id, ask, project.id);
  check("a question is read out", await phone.until(`[...document.querySelectorAll("[role=status], [aria-live]")].some((e) => e.innerText.includes("needs your input"))`));
  await phone.settled();
  check("the message box says what it is for", (await phone.ev("document.querySelector('[data-composer-shell] textarea').getAttribute('aria-label')")) === "Your answer");
  const reach = await phone.ev(`["[data-question-close]", "[data-question-option='0']", "[data-question-option='2']", ".nb-composer-input"].filter((sel) => { const e = document.querySelector(sel); e.scrollIntoView({ block: "nearest" }); const r = e.getBoundingClientRect(); return !e.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)) && !document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.contains(e); })`);
  check("all of a long question is in reach", reach.length === 0, reach);
  await phone.goto(at(one));

  // Thumb-sized, on the narrowest phone.
  await size(phone, 360, 640);
  await openNav();
  check("every button of the sidebar is 44 pixels", (await phone.ev(SMALL(DRAWER))).length === 0, await phone.ev(SMALL(DRAWER)));
  await phone.ev("history.back()");
  await phone.until(`!${DRAWER}`);

  await size(phone, 390, 844);
  await phone.goto(`${at(one)}&panel=agents`);
  const tabs = "document.querySelector(\"[role=tablist][aria-label='Side panel']\")";
  await phone.until(tabs);
  await phone.settled();
  check("every tab of the side panel is on the screen", await phone.ev(`${tabs}.scrollWidth <= ${tabs}.clientWidth`), await phone.ev(`[${tabs}.scrollWidth, ${tabs}.clientWidth]`));
  await phone.goto(at(one));

  // The model can be read while the message box has room for a part of its name.
  for (const width of [360, 390]) {
    await size(phone, width, 844);
    await phone.settled();
    const name = await phone.ev("document.querySelector('[data-model-picker-trigger] [data-fit-name]')?.clientWidth ?? 0");
    check(`the message box names the model at ${width} pixels`, name >= 56, name);
  }

  // Keeping clear of the status bar and the home indicator.
  await phone.send("Emulation.setSafeAreaInsetsOverride", { insets: { top: 59, bottom: 34 } });
  await phone.key(",", "m");
  await phone.until(DIALOG);
  await phone.settled();
  check("settings begin under the status bar", (await phone.ev(`document.querySelector("[aria-label='Close settings']").getBoundingClientRect().top`)) >= 59);
  await phone.key("Escape");
  await phone.key("k", "m");
  await phone.until(DIALOG);
  await phone.settled();
  check("and so do dialogs", await phone.ev(`(() => { const r = ${DIALOG}.getBoundingClientRect(); return r.top >= 59 && r.bottom <= innerHeight - 34; })()`), await phone.ev(`${DIALOG}.getBoundingClientRect().toJSON()`));
  await phone.key("Escape");
  await phone.send("Emulation.setSafeAreaInsetsOverride", { insets: {} });

  // Text at 200 percent leaves half as many pixels.
  await size(phone, 195, 422);
  await phone.settled();
  check("with text at 200 percent the header and the message box still work", (await phone.ev(LOST("header button, [data-composer-shell] button"))).length === 0, await phone.ev(LOST("header button, [data-composer-shell] button")));
  await phone.ev("history.replaceState(history.state, '', location.href + '&panel=diff')");
  await phone.goto(await phone.ev("location.pathname + location.search"));
  await phone.settled();
  const strip = "document.querySelector(\"[role=tablist][aria-label='Side panel']\")";
  check("and the side panel's tabs scroll instead of running into its buttons", await phone.ev(`getComputedStyle(${strip}).overflowX === "auto" || ${strip}.scrollWidth <= ${strip}.clientWidth`));
  check("and its buttons are in reach", (await phone.ev(LOST("[data-panel-more], [data-panel-view=terminal], [aria-label='Close side panel']"))).length === 0);
  await phone.close();

  // A tablet: held sideways the sidebar stands beside the thread, held upright it opens over it.
  const tablet = await chrome.page(base, "tablet");
  const CUT = (sidebar) => `(() => { const names = [...${sidebar}.querySelectorAll("[data-triage-filter] .truncate, [data-nav-row] .truncate")]; return names.length > 3 ? names.filter((e) => e.scrollWidth > e.clientWidth + 1).map((e) => e.innerText) : ["no names"]; })()`;
  await size(tablet, 1180, 820);
  await tablet.goto(at(one));
  await tablet.settled();
  const beside = await tablet.ev(CUT("document.querySelector('aside')"));
  check("on a tablet held sideways the sidebar has room for its names", beside.length === 0, beside);
  await size(tablet, 820, 1180);
  await tablet.until("document.querySelector('[data-show-sidebar-btn]')");
  await tablet.click("[data-show-sidebar-btn]");
  await tablet.until(DRAWER);
  await tablet.settled();
  const over = await tablet.ev(CUT(DRAWER));
  check("and held upright too", over.length === 0, over);
  await tablet.close();
}
