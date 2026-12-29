// Tells NB Code what someone does on a page while they record it (`browser_record.rs`), after `browser_page.js`.
(() => {
  if (globalThis.nbRecords) return;
  globalThis.nbRecords = true;
  const tell = (seen) => nbStep(JSON.stringify({ ...seen, when: Date.now() }));

  const DOES_SOMETHING = "a[href],button,input,select,textarea,summary,[contenteditable=''],[contenteditable='true'],[role=button],[role=link],[role=tab],[role=menuitem],[role=menuitemcheckbox],[role=menuitemradio],[role=option],[role=checkbox],[role=radio],[role=switch],[role=treeitem]";
  /** The elements a test's `getByRole` looks at. */
  const OF_ROLE = {
    button: "button,input[type=button],input[type=submit],input[type=reset],input[type=image]", link: "a[href]", heading: "h1,h2,h3,h4,h5,h6", img: "img",
    checkbox: "input[type=checkbox]", radio: "input[type=radio]", combobox: "select,input[list]", listbox: "select", slider: "input[type=range]", spinbutton: "input[type=number]", searchbox: "input[type=search]",
    textbox: "textarea,input:not([type]),input[type=text],input[type=email],input[type=tel],input[type=url]",
  };
  /** The role a test knows it by, which is not always what a screen reader says. */
  const role = (el) => {
    if (el.hasAttribute("role")) return nb.role(el);
    if (el.tagName === "SELECT" && (el.multiple || el.size > 1)) return "listbox";
    return el.tagName === "SUMMARY" ? "" : el.list ? "combobox" : nb.role(el);
  };
  /** Whether a test's `getByRole` sees it. Something see-through counts, such as a button that shows on hover. */
  const there = (el) => el.checkVisibility({ visibilityProperty: true }) && !el.closest("[aria-hidden=true]");
  const typed = (el) => el.matches("textarea,[contenteditable=''],[contenteditable='true'],input:not([type=checkbox],[type=radio],[type=button],[type=submit],[type=reset],[type=image],[type=file],[type=range],[type=color])");
  // "Show password" makes a password field one like any other.
  const shown = new WeakSet();
  new MutationObserver((changes) => changes.forEach(({ target, oldValue }) => /^password$/i.test(oldValue) && shown.add(target)))
    .observe(document, { subtree: true, attributeFilter: ["type"], attributeOldValue: true });
  const secret = (el) => el.type === "password" || shown.has(el) || /password|one-time-code|^cc-/.test(el.autocomplete ?? "");
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();

  /** The text as it is written, not as styles show it, because that is what a test compares. */
  const written = (el) => {
    let text = "";
    for (const node of el.childNodes) {
      if (node.nodeType === Node.TEXT_NODE) text += node.data;
      else if (node.nodeType === Node.ELEMENT_NODE && there(node)) {
        const own = node.getAttribute("aria-label") ?? node.getAttribute("alt") ?? written(node);
        text += getComputedStyle(node).display.startsWith("inline") ? own : ` ${own} `;
      }
    }
    return text;
  };
  /** Signs that styles put into it. They are part of its name for a test, but nobody would know them by it. */
  const decorated = (el) => [el, ...el.querySelectorAll("*")].some((part) => ["::before", "::after"].some((side) => /"[^"]/.test(getComputedStyle(part, side).content)));
  const label = (el) => {
    const by = el.getAttribute("aria-labelledby")?.split(/\s+/).map((id) => el.getRootNode().getElementById?.(id)?.textContent).join(" ");
    return words(by) || words(el.getAttribute("aria-label")) || words([...(el.labels ?? [])].map(written).join(" "));
  };
  const name = (el) => {
    const own = label(el);
    if (own) return own;
    if (el.matches("input,select,textarea")) return words(/^(submit|button|reset)$/.test(el.type) ? el.value : el.title || el.placeholder);
    return words(el.getAttribute("alt")) || words(written(el)) || words(el.title);
  };

  const place = (all, el, find) => {
    const at = all.indexOf(el);
    return at < 0 ? null : all.length === 1 ? find : { ...find, nth: at };
  };
  /** Whether a click can't land on it, as with a tick box that styles hide behind a drawn one. */
  const covered = (el) => {
    const { x, y, width, height } = el.getBoundingClientRect();
    const hit = el.getRootNode().elementFromPoint(x + width / 2, y + height / 2);
    return width <= 1 || height <= 1 || !there(el) || (hit && hit !== el);
  };
  /** How a test finds this element again: as a person would tell it first, as the page is built last. */
  const find = (el) => {
    const root = el.getRootNode();
    const all = (path) => [...root.querySelectorAll(path)];
    if (el.matches("input[type=checkbox],input[type=radio]") && el.labels?.length && covered(el)) {
      const [caption] = el.labels, text = words(caption.textContent);
      const same = all("label").filter((other) => words(other.textContent).toLowerCase().includes(text.toLowerCase()));
      return text ? place(same, caption, { by: "caption", value: text }) : { by: "css", value: nb.selector(caption) };
    }
    const id = el.getAttribute("data-testid");
    if (id) return place(all(`[data-testid=${JSON.stringify(id)}]`), el, { by: "test_id", value: id });
    const kind = role(el), called = name(el), labelled = label(el);
    if (kind && called && called.length < 100) {
      const part = !labelled && decorated(el);
      const same = all(`${OF_ROLE[kind] ? `${OF_ROLE[kind]},` : ""}[role=${CSS.escape(kind)}]`)
        .filter((other) => role(other) === kind && there(other) && (part ? name(other).toLowerCase().includes(called.toLowerCase()) : name(other) === called));
      const found = place(same, el, { by: "role", role: kind, value: called, part });
      if (found && (found.nth ?? 0) < 5) return found;
    }
    if (labelled) {
      const found = place(all("input,select,textarea,[aria-label],[aria-labelledby]").filter((other) => label(other) === labelled), el, { by: "label", value: labelled });
      if (found) return found;
    }
    const text = el.childElementCount === 0 ? words(el.textContent) : "";
    if (text && text.length < 60 && !typed(el)) {
      const found = place(all(el.tagName).filter((other) => other.childElementCount === 0 && words(other.textContent) === text), el, { by: "text", value: text });
      if (found && found.nth === undefined) return found;
    }
    return { by: "css", value: nb.selector(el) };
  };
  const frames = () => {
    const path = [];
    try {
      for (let view = window; view.frameElement; view = view.parent) path.unshift(nb.selector(view.frameElement));
    } catch { /* A frame of another site can't be looked at from inside. */ }
    return path;
  };
  /** Its beginning, without half of a letter at the end. */
  const cut = (text, most) => text.slice(0, most).replace(/[\ud800-\udbff]$/, "");
  const about = (el) => {
    const found = find(el);
    // A part of the page that is only there to hold others goes by the first thing it says.
    const called = found.by === "css" && !role(el) && !typed(el) ? cut(words(el.innerText?.trim().split("\n")[0]), 40) : cut(name(el), 60) || words(el.placeholder);
    return { ...found, called, frames: frames() };
  };

  const from = (event) => event.composedPath()[0];
  const acts = (event) => {
    let el = from(event);
    if (!(el instanceof Element)) return null;
    for (; el; el = el.parentElement ?? el.getRootNode().host) if (el.matches(DOES_SOMETHING)) return el;
    return from(event);
  };
  const on = (type, listener) => addEventListener(type, (event) => event.isTrusted && listener(event), { capture: true, passive: true });

  let entered = 0;
  const clicked = (kind) => (event) => {
    const el = acts(event);
    // Enter in a field also clicks the form's button, and a click on a label also clicks what it belongs to.
    if (!el || (event.detail === 0 && performance.now() - entered < 100)) return;
    const control = el.closest("label")?.control ?? el;
    if (control.matches("select,option,input[type=checkbox],input[type=radio],input[type=file],input[type=range],input[type=color],input[type=date],input[type=time]")) return;
    tell({ kind: event.detail === 2 ? "double_click" : kind, on: about(control) });
  };
  on("click", clicked("click"));
  on("contextmenu", clicked("right_click"));

  on("input", (event) => {
    const el = from(event).closest?.("[contenteditable=''],[contenteditable='true']") ?? from(event);
    if (el.matches?.("input,textarea,[contenteditable=''],[contenteditable='true']") && (typed(el) || /^(range|color)$/.test(el.type))) tell({ kind: "fill", on: about(el), value: secret(el) ? "" : (el.value ?? el.innerText), secret: secret(el) });
  });
  // The live view and agents set lists and dates by script, because Chrome shows those in a window of its own.
  addEventListener("change", (event) => {
    const el = from(event);
    if (el.tagName === "SELECT") tell({ kind: "choose", on: about(el), values: [...el.selectedOptions].map((option) => words(option.label)) });
    else if (/^(checkbox|radio)$/.test(el.type) && event.isTrusted) tell({ kind: el.checked ? "check" : "uncheck", on: about(el) });
    else if (/^(date|time|datetime-local|month|week|range|color)$/.test(el.type) && !event.isTrusted) tell({ kind: "fill", on: about(el), value: el.value, secret: false });
    else if (el.type === "file" && el.files.length) tell({ kind: "attach", on: about(el), values: [...el.files].map((file) => file.name) });
  }, { capture: true, passive: true });

  on("keydown", (event) => {
    const el = from(event);
    if (event.isComposing || !(el instanceof Element)) return;
    const { key } = event;
    const held = [event.ctrlKey && "Control", event.metaKey && "Meta", event.altKey && "Alt", event.shiftKey && key.length > 1 && "Shift"].filter(Boolean);
    const command = (event.ctrlKey || event.metaKey) && key.length === 1 && !/^[acvxz]$/i.test(key);
    const field = typed(el);
    if (key === "Enter" && field) {
      if (el.matches("textarea,[contenteditable]") && !held.length && !el.closest("[role=combobox],[role=textbox]")) return; // a new line, which the text has
      entered = performance.now();
    } else if (!command && key !== "Escape" && !(/^Arrow(Up|Down)$/.test(key) && (!field || el.getAttribute("role") === "combobox") && el.tagName !== "SELECT" && !/^(range|radio)$/.test(el.type))) return;
    tell({ kind: "press", key: [...held, key].join("+"), on: el === document.body ? undefined : about(el) });
  });

  // Where the pointer is, for the video. Frames of the same site know where they are in the page.
  const spot = (event) => {
    let { clientX: x, clientY: y } = event;
    try {
      for (let view = window; view.frameElement; view = view.parent) {
        const box = view.frameElement.getBoundingClientRect();
        x += box.left;
        y += box.top;
      }
    } catch { return null; }
    return { x: Math.round(x), y: Math.round(y) };
  };
  let told = 0;
  on("pointermove", (event) => {
    if (event.pointerType !== "mouse" || performance.now() - told < 40) return;
    told = performance.now();
    const at = spot(event);
    if (at) tell({ kind: "pointer", ...at });
  });
  on("pointerdown", (event) => {
    const at = spot(event);
    if (at) tell({ kind: "pressed", ...at, mouse: event.pointerType === "mouse" });
  });
})();
