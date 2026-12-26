// Goes into a demo behind `browser_page.js` and before anything the agent wrote, so that notes can be made on it.
// NB Code asks the same questions as it asks a page in the browser. The demo itself could answer them as well, so
// `demoAnswers.ts` takes every answer for a stranger's.
(() => {
  const { at, place, visible, hover, pick, pickBox, places } = globalThis.nb;
  const app = parent;
  delete globalThis.nb;
  const tell = (nbDemo) => app.postMessage({ nbDemo }, "*");

  /** What the wheel moves at this place. */
  const roller = (x, y) => {
    for (let el = at(x, y); el; el = el.parentElement) {
      const how = getComputedStyle(el).overflowY;
      if (el.scrollHeight > el.clientHeight + 1 && (el === document.scrollingElement ? how !== "hidden" : /auto|scroll/.test(how))) return el;
    }
    return null;
  };

  const BUTTONS = "a[href],button,summary,[role=button],[role=tab],[onclick]";
  const says = (el) => [...el.childNodes].some((node) => node.nodeType === Node.TEXT_NODE && node.data.trim());
  /** What the arrow keys go through: everything in view that can be clicked, shows a picture or says something. */
  const things = () =>
    [...document.body.querySelectorAll("*")]
      .filter((el) => (el.matches(`${BUTTONS},input,select,textarea,img,svg,[tabindex]`) || says(el)) && !el.parentElement.closest(BUTTONS) && visible(el))
      .map(place)
      .filter(({ x, y, w, h }) => w > 0 && h > 0 && x + w / 2 >= 0 && y + h / 2 >= 0 && x + w / 2 < innerWidth && y + h / 2 < innerHeight)
      .slice(0, 200);

  const answers = {
    hover: ({ x, y }) => ({ ...hover(x, y), rolls: Boolean(roller(x, y)) }),
    pick: ({ id, spot }) => ({ type: "picked", id, about: spot.box ? pickBox(id, spot.box) : pick(id, spot.at.x, spot.at.y) }),
    places: ({ notes }) => places(notes),
    things: () => ({ type: "things", things: things() }),
    wheel: ({ x, y, dx, dy }) => void roller(x, y)?.scrollBy({ left: dx, top: dy, behavior: "instant" }),
  };
  let asked = false;
  let soon = 0;
  addEventListener("message", (e) => {
    const question = e.source === app && e.data?.nbDemo;
    if (!question) return;
    // The demo's own scripts don't hear it, so they can't answer in its place.
    e.stopImmediatePropagation();
    asked = true;
    const answer = answers[question.type](question);
    if (answer) tell(answer);
  }, true);

  // Things may be somewhere else now.
  const moved = () => {
    if (asked) soon ||= setTimeout(() => ((soon = 0), tell({ type: "moved" })), 100);
  };
  new MutationObserver(moved).observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
  for (const type of ["resize", "load", "click", "input", "transitionend", "animationend"]) addEventListener(type, moved, true);
  addEventListener("scroll", () => asked && tell({ type: "scrolled" }), true);
  addEventListener("DOMContentLoaded", () => tell({ type: "moved" }));
})();
