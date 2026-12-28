// What NB Code asks a page about itself. Runs beside the page's own scripts, which can't see or change it.
// Whatever comes back as an object with a `type` goes to the live view as it is.
(() => {
  if (globalThis.nb) return;

  const clean = (text, most) => (text ?? "").replace(/\s+/g, " ").trim().slice(0, most);
  const quoted = (text) => JSON.stringify(text);

  /** The element at a place, also inside web components and frames of the same site. */
  const at = (x, y) => {
    let root = document, el = null;
    for (;;) {
      const next = root.elementFromPoint(x, y);
      if (!next || next === el) return el;
      el = next;
      if (el.shadowRoot) root = el.shadowRoot;
      else if (el.tagName === "IFRAME" && el.contentDocument) {
        const box = el.getBoundingClientRect();
        x -= box.left + el.clientLeft;
        y -= box.top + el.clientTop;
        root = el.contentDocument;
      } else return el;
    }
  };

  /** Where an element is in the view, frames around it included. */
  const place = (el) => {
    const box = el.getBoundingClientRect();
    let { left: x, top: y } = box;
    for (let frame = el.ownerDocument.defaultView?.frameElement; frame; frame = frame.ownerDocument.defaultView.frameElement) {
      const outer = frame.getBoundingClientRect();
      x += outer.left + frame.clientLeft;
      y += outer.top + frame.clientTop;
    }
    const round = (n) => Math.round(n * 10) / 10;
    return { x: round(x), y: round(y), w: round(box.width), h: round(box.height) };
  };

  // Names that a build made up change with the next build, so they find nothing later.
  const lasting = (name) => !/^(css|sc|jsx|svelte|emotion|styled|_)[-_]?|[0-9a-f]{6,}|\d{4,}|__|:r|^\d/i.test(name) && name.length < 40;
  const step = (el) => {
    const tag = el.tagName.toLowerCase();
    if (el.id && lasting(el.id)) return `#${CSS.escape(el.id)}`;
    for (const name of ["data-testid", "data-test", "data-cy", "name"]) {
      const value = el.getAttribute(name);
      if (value && value.length < 60) return `${tag}[${name}=${quoted(value)}]`;
    }
    const classes = [...el.classList].filter((name) => lasting(name) && /^[\w-]+$/.test(name)).slice(0, 2);
    return tag + classes.map((name) => `.${CSS.escape(name)}`).join("");
  };
  /** The shortest selector that finds only this element. */
  const selector = (el) => {
    const root = el.getRootNode();
    const only = (path) => root.querySelectorAll(path).length === 1;
    let path = "";
    for (let node = el; node instanceof node.ownerDocument.defaultView.Element; node = node.parentElement) {
      let own = step(node);
      if (only(path ? `${own} > ${path}` : own)) return path ? `${own} > ${path}` : own;
      const twins = node.parentElement ? [...node.parentElement.children].filter((other) => other.matches(own)) : [];
      if (twins.length > 1) own += `:nth-child(${[...node.parentElement.children].indexOf(node) + 1})`;
      path = path ? `${own} > ${path}` : own;
      if (only(path)) return path;
      if (!node.parentElement) break;
    }
    return path;
  };

  const ROLES = { A: "link", BUTTON: "button", SUMMARY: "button", SELECT: "combobox", TEXTAREA: "textbox", IMG: "img", H1: "heading", H2: "heading", H3: "heading", H4: "heading", H5: "heading", H6: "heading" };
  const FIELDS = { button: "button", submit: "button", reset: "button", image: "button", checkbox: "checkbox", radio: "radio", range: "slider", number: "spinbutton", search: "searchbox" };
  const role = (el) => el.getAttribute("role") || (el.tagName === "INPUT" ? (FIELDS[el.type] ?? "textbox") : el.tagName === "A" && !el.hasAttribute("href") ? "" : (ROLES[el.tagName] ?? ""));
  /** What a screen reader would call it. */
  const label = (el) => {
    const by = el.getAttribute("aria-labelledby")?.split(/\s+/).map((id) => el.getRootNode().getElementById?.(id)?.textContent).join(" ");
    const own = by || el.getAttribute("aria-label") || (el.labels?.length ? [...el.labels].map((l) => l.textContent).join(" ") : "");
    if (clean(own, 1)) return clean(own, 80);
    if (/^(INPUT|SELECT|TEXTAREA)$/.test(el.tagName)) return clean(["submit", "button", "reset"].includes(el.type) ? el.value : el.getAttribute("title"), 80);
    return clean(el.innerText || el.getAttribute("alt") || el.querySelector?.("img[alt]")?.alt || el.getAttribute("title"), 80);
  };

  const shortName = (el) => {
    const classes = [...el.classList].filter((name) => /^[\w-]+$/.test(name)).slice(0, 2);
    return el.tagName.toLowerCase() + (el.id ? `#${el.id}` : classes.map((name) => `.${name}`).join(""));
  };

  // The styles people talk about when they ask for a change, without the ones that say nothing.
  const STYLES = ["display", "position", "color", "background-color", "background-image", "font-size", "font-weight", "font-family", "line-height", "letter-spacing", "text-align", "padding", "margin", "gap", "width", "height", "border", "border-radius", "box-shadow", "opacity", "justify-content", "align-items", "grid-template-columns", "flex-direction", "overflow", "z-index"];
  const PLAIN = /^(none|normal|auto|visible|static|start|row|0px|0|1|rgba\(0, 0, 0, 0\)|0px none .*|normal normal)$/;
  const styles = (el) => {
    const now = getComputedStyle(el);
    return Object.fromEntries(STYLES.map((name) => [name, now.getPropertyValue(name)]).filter(([name, value]) => value && !PLAIN.test(value) && !(name === "opacity" && value === "1")).map(([name, value]) => [name, value.slice(0, 120)]));
  };

  const opening = (el) => {
    const secret = el.type === "password" || /password|one-time-code|^cc-/.test(el.autocomplete ?? "");
    const attributes = [...el.attributes].filter(({ name }) => !(secret && name === "value")).map(({ name, value }) => (value ? `${name}=${quoted(value.slice(0, 100))}` : name));
    return `<${[el.tagName.toLowerCase(), ...attributes].join(" ").slice(0, 400)}>`;
  };

  const describe = (el) => ({
    selector: selector(el),
    name: shortName(el),
    role: role(el),
    label: label(el),
    text: clean(el.innerText, 240),
    html: opening(el),
    styles: styles(el),
    place: place(el),
  });

  const visible = (el) => el.checkVisibility?.({ opacityProperty: true, visibilityProperty: true }) ?? true;

  /** What is inside a box someone drew: the element that holds it, and the largest ones that lie in it. */
  const inside = (box) => {
    const fits = ({ x, y, w, h }) => w > 0 && h > 0 && x >= box.x - 4 && y >= box.y - 4 && x + w <= box.x + box.w + 4 && y + h <= box.y + box.h + 4;
    const found = [];
    const walk = (el) => {
      if (found.length >= 8) return;
      if (visible(el) && fits(place(el))) found.push(el);
      else for (const child of el.children) walk(child);
    };
    if (document.body) walk(document.body);
    let holder = found[0] ?? at(box.x + box.w / 2, box.y + box.h / 2);
    while (holder?.parentElement && !(found.every((el) => holder.contains(el)) && (found.length < 2 || !found.includes(holder)))) holder = holder.parentElement;
    return { holder, found };
  };

  // Links on a page that was opened with a name and a password in its address have both as well.
  const web = (address) => {
    const url = URL.canParse(address ?? "") ? new URL(address) : null;
    if (!/^https?:$/.test(url?.protocol)) return null;
    if (url.origin === location.origin) url.username = url.password = "";
    return url.href;
  };
  const linkAt = (el) => web(el?.closest?.("a[href], area[href]")?.href);
  const onText = (el, x, y) => {
    if (el.ownerDocument.defaultView.getComputedStyle(el).userSelect === "none") return false;
    const outer = place(el), inner = el.getBoundingClientRect();
    x -= outer.x - inner.x;
    y -= outer.y - inner.y;
    const text = el.ownerDocument.caretRangeFromPoint?.(x, y);
    if (text?.startContainer.nodeType !== Node.TEXT_NODE) return false;
    text.selectNodeContents(text.startContainer);
    return [...text.getClientRects()].some((line) => x >= line.left && x <= line.right && y >= line.top && y <= line.bottom);
  };
  // Some pages answer a right-click themselves. They have said so once their own listeners are done.
  let menuShown = false;
  addEventListener("contextmenu", (event) => setTimeout(() => (menuShown = event.defaultPrevented)), true);

  const picked = new Map();
  let findText = "", ranges = [], current = -1;

  const showFound = () => {
    CSS.highlights?.set("nb-found", new Highlight(...ranges));
    CSS.highlights?.set("nb-found-now", new Highlight(...(ranges[current] ? [ranges[current]] : [])));
  };
  const textOf = () => {
    let text = "";
    const parts = [];
    const nodes = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let block = null;
    for (let node; (node = nodes.nextNode()); ) {
      const parent = node.parentElement;
      if (!parent || /^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE)$/.test(parent.tagName) || !node.data.trim() || !visible(parent)) continue;
      const own = parent.closest("p,li,td,th,h1,h2,h3,h4,h5,h6,div,section,article,button,a,label,pre") ?? parent;
      if (block && own !== block && !own.contains(block) && !block.contains(own)) text += "\n";
      block = own;
      parts.push({ node, from: text.length });
      text += node.data;
    }
    return { text: text.toLowerCase(), parts };
  };

  const found = (type, at, count) => ({ type, at, count });

  globalThis.nb = {
    at, describe, place, selector, role, label, visible, picked,

    /** The link at a place, to open it in another tab. `null` when there is none. */
    link: (x, y) => ({ type: "link", x, y, url: linkAt(at(x, y)) }),

    /** What a right-click at a place is about, or `null` when the page shows a menu of its own. */
    async menu(x, y) {
      await new Promise((goOn) => setTimeout(goOn, 40)); // The click can still be on its way.
      const own = menuShown;
      menuShown = false;
      if (own) return null;
      const el = at(x, y);
      const image = el?.closest?.("img, picture")?.querySelector?.("img") ?? el?.closest?.("img");
      const field = el?.closest?.("input, textarea, [contenteditable=''], [contenteditable='true']");
      const types = field && !/^(button|submit|reset|checkbox|radio|range|color|file|image)$/.test(field.type ?? "");
      const inField = types && typeof field.selectionStart === "number" && field.type !== "password";
      const selected = inField ? field.value.slice(field.selectionStart, field.selectionEnd) : String(el?.ownerDocument.getSelection() ?? "");
      return { type: "menu", x, y, link: linkAt(el), image: web(image?.currentSrc || image?.src), selected: selected.trim().slice(0, 2000), types: Boolean(types) };
    },

    /** What the pointer looks like at a place, where a click leads, and whether bold and italic mean something there. */
    pointer(x, y) {
      const el = at(x, y);
      const leads = el?.closest?.("a[href], area[href]")?.href;
      const link = typeof leads === "string" ? leads.replace(/^(\w+:\/\/)[^/?#]*@/, "$1").slice(0, 500) : ""; // without a password in it
      // One can name pictures. NB Code shows only the kind that comes after them.
      let cursor = el ? el.ownerDocument.defaultView.getComputedStyle(el).cursor.split(",").pop().trim() : "default";
      if (cursor === "auto") cursor = onText(el, x, y) ? "text" : "default";
      let typed = document.activeElement;
      while (typed?.contentDocument?.activeElement) typed = typed.contentDocument.activeElement;
      return { type: "pointer", cursor, link, formats: Boolean(typed?.isContentEditable) };
    },

    hover(x, y) {
      const el = at(x, y);
      return el ? { type: "hover", place: place(el), name: shortName(el) } : { type: "hover", place: null, name: "" };
    },

    /** Remembers what a note is about, so its number can stay with it. Returns what the note says about it. */
    holder: (box) => inside(box).holder,
    pick(id, x, y) {
      const el = at(x, y);
      if (!el) return null;
      picked.set(id, el);
      return { ...describe(el), url: location.href, title: document.title };
    },
    pickBox(id, box) {
      const { holder, found: parts } = inside(box);
      if (!holder) return null;
      // The box is kept from the corner of what holds it, so it moves along with it.
      const from = place(holder);
      picked.set(id, holder);
      return {
        ...describe(holder),
        place: box,
        text: clean(parts.map((el) => el.innerText).join(" "), 240),
        parts: parts.filter((el) => el !== holder).map((el) => `${selector(el)}${label(el) ? ` ${quoted(label(el))}` : ""}`),
        shift: { x: box.x - from.x, y: box.y - from.y },
        url: location.href,
        title: document.title,
      };
    },
    /** Where the things that notes are about are now. After a reload they are found by their selector. */
    places(notes) {
      const places = {};
      for (const { id, selector: path, box } of notes) {
        let el = picked.get(id);
        if (!el?.isConnected) {
          try { el = document.querySelector(path); } catch { el = null; }
          if (el) picked.set(id, el);
        }
        const now = el && visible(el) ? place(el) : null;
        places[id] = now && box ? { x: now.x + box.x, y: now.y + box.y, w: box.w, h: box.h } : now;
      }
      return { type: "places", places };
    },

    find(wanted, move) {
      if (!wanted) {
        [findText, ranges, current] = ["", [], -1];
        CSS.highlights?.delete("nb-found");
        CSS.highlights?.delete("nb-found-now");
        return found("found", 0, 0);
      }
      if (!document.adoptedStyleSheets.some((sheet) => sheet.nbFound)) {
        const sheet = new CSSStyleSheet();
        sheet.replaceSync("::highlight(nb-found){background:#ffe066;color:#111}::highlight(nb-found-now){background:#ff8a1f;color:#111}");
        sheet.nbFound = true;
        document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
      }
      const again = wanted === findText && ranges.every((range) => range.startContainer.isConnected);
      if (!again) {
        const { text, parts } = textOf();
        const place = (offset) => {
          let low = 0, high = parts.length - 1;
          while (low < high) { const mid = (low + high + 1) >> 1; if (parts[mid].from <= offset) low = mid; else high = mid - 1; }
          return [parts[low].node, Math.min(offset - parts[low].from, parts[low].node.length)];
        };
        ranges = [];
        const word = wanted.toLowerCase();
        for (let from = text.indexOf(word); from >= 0 && ranges.length < 1000; from = text.indexOf(word, from + word.length)) {
          const range = document.createRange();
          range.setStart(...place(from));
          const [node, end] = place(from + word.length - 1);
          range.setEnd(node, Math.min(end + 1, node.length));
          ranges.push(range);
        }
        // Start with what is on screen, as a search in any browser does.
        current = ranges.findIndex((range) => range.getBoundingClientRect().bottom > 0);
        if (current < 0) current = 0;
        findText = wanted;
      } else current = (current + move + ranges.length) % (ranges.length || 1);
      showFound();
      ranges[current]?.startContainer.parentElement.scrollIntoView({ block: "center", behavior: "instant" });
      return found("found", ranges.length ? current + 1 : 0, ranges.length);
    },
  };
})();
