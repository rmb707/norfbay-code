// Part of `browser_window.rs`. Runs in every page of a Chrome window, beside the page's own scripts and before them.
(() => {
  const STARTS = ["pointerdown", "keydown", "paste", "drop"];
  const FOLLOWS = ["keypress", "keyup", "beforeinput", "compositionstart", "pointerup", "mousedown", "mouseup", "click", "dblclick", "contextmenu", "touchstart", "touchend"];
  /** The page can change by itself while someone types in it. */
  const LOOKED = 1000;
  /** What Chrome counts of these also has those that no listener got, and no script can change it. */
  const counted = () => Object.fromEntries(["pointerdown", "keydown", "click"].map((type) => [type, performance.eventCounts.get(type)]));

  const isElement = (at) => at.nodeType === Node.ELEMENT_NODE;
  /** Also one that did before a script of an agent came, which can make it look like any other, and one that asks for a password. */
  const hides = (el, words) => getComputedStyle(el).webkitTextSecurity !== "none" || !!globalThis.nbHid?.has(el) || IS_PASSWORD(el, words);
  const hidesTyping = (root, words = new Map()) =>
    [...root.querySelectorAll("*")].some((el) => hides(el, words) || [el.shadowRoot, el.contentDocument].some((inside) => inside && hidesTyping(inside, words)));
  const wholePage = () => {
    try { return top.document; } catch { return document; } // a page of another site around this frame
  };

  const own = (globalThis.nbWindow ??= {
    /** The owners of the sites where a script of an agent may be. */
    sites: [],
    /** How often NB Code clicks or types here for an agent right now. */
    acts: 0,
    /** Chrome ignores clicks and keys for a moment, because someone types where a script would hear it. */
    isIgnored: false,
    /** NB Code loads the page again. */
    stops: false,
    /** It did. Nothing is typed until they choose the field, or it would go into the one that the page starts with. */
    waits: false,
    /** It would lose what is filled in, so they say when. Until then nothing is typed where it doesn't show. */
    asks: false,
    /** They said no to what an agent's script wanted to send, and it can still be here or in a page beside this one. */
    isClosed: false,
    /** NB Code found something here that hides what is typed, and may load the page again in a moment. */
    looks: false,
    looked: 0,
    /** What a script listens to comes before this, because it was here first or wrote the whole page anew. */
    anew: !!document.documentElement,
    /** It keeps clicks and keys from this. */
    silences: false,
    /** How many of those that Chrome counts came here too. */
    heard: null,

    guards(sites, isClosed) {
      own.sites = sites;
      own.isClosed = isClosed;
      own.asks = false;
      if (!sites.length && !isClosed) return;
      own.waits = false; // an agent went on here
      if (own.heard) return;
      own.heard = counted();
      // A page can stop any timer, but not this, which also comes before anything that keeps the page busy.
      const looks = () => (scheduler.postTask(looks, { delay: 100, priority: "user-blocking" }), own.looksItself());
      looks();
    },

    acted() {
      own.acts = Math.max(0, own.acts - 1);
      own.missed();
    },

    /** Shows a line in the corner of the window, with a button if they have a choice, or takes it away. */
    says(text, choice) {
      // Someone can be pressing its button right now, and a new one would never hear of the click.
      const isThere = own.line?.matches(":popover-open") && (!choice || own.line.contains(own.button));
      if (text && text === own.text && isThere) return;
      own.text = text;
      own.line?.remove();
      own.button = null;
      if (!text || self !== top) return;
      const line = (own.line = document.createElement("div"));
      line.textContent = text;
      line.popover = "manual";
      line.style.cssText = "all: initial; position: fixed; inset: 16px 16px auto auto; max-width: 320px; padding: 12px 14px; border-radius: 10px; background: #1c1c1e; color: #fff; font: 13px/1.45 system-ui, sans-serif; box-shadow: 0 6px 24px #0005";
      if (choice) {
        own.button = document.createElement("button");
        own.button.textContent = choice;
        own.button.style.cssText = "all: initial; display: block; margin: 10px 0 0 auto; padding: 6px 12px; border-radius: 8px; background: #fff; color: #1c1c1e; font: 500 13px/1.45 system-ui, sans-serif; cursor: pointer";
        own.ignores(own.isIgnored);
        line.append(own.button);
      }
      const show = () => (document.documentElement.append(line), line.showPopover());
      if (document.readyState === "loading") addEventListener("DOMContentLoaded", show, { once: true });
      else show();
      setTimeout(() => line.remove(), 20_000);
    },

    /** The button shows whether it can be pressed. */
    ignores(isIgnored) {
      own.isIgnored = isIgnored;
      if (own.button) own.button.style.opacity = isIgnored ? "0.4" : "1";
    },

    types() {
      own.ignores(true);
      nbComes("types");
    },

    loads(why) {
      own.stops = true;
      // NB Code can have ended meanwhile. Nothing is lost: they agreed, or nothing was filled in.
      setTimeout(() => {
        if (!own.stops) return;
        if (self === top) location.replace(location.href.split("#")[0]); // `reload` would send a form again.
        else location.reload();
      }, 30_000);
      nbComes(why);
      own.says("One moment. NB Code loads this page again, so that no agent's script can read what you type.");
    },

    /** NB Code found nothing to do here, or could not do it. */
    goesOn(problem) {
      own.stops = own.looks = false;
      if (!problem) own.asks = false;
      own.says(problem);
    },

    asksFirst(shows = own.stops || own.isClosed) {
      own.asks = true;
      own.stops = own.looks = false;
      if (shows && self !== top) nbComes("asks"); // The line shows in the page around this frame.
      else if (shows && own.isClosed) own.says("An agent's script still runs here after your no, so this page sends nothing until it is loaded again. That also removes what is filled in.", "Load again");
      else if (shows) own.says("An agent ran a script in this page, which could read a password that you type. Loading the page again removes it, and what is filled in too.", "Load again");
    },

    isGuarded() {
      const { hostname, port } = self.origin === "null" ? location : new URL(self.origin); // a frame can have no address
      const host = hostname.replace(/\.$/, "");
      // Only a site on this computer is kept with its port.
      return own.isClosed || own.sites.some((site) => [host, `${host}:${port}`].some((one) => one === site || one.endsWith("." + site)));
    },

    /** What came to the page since the last look, but not here. */
    missed() {
      const before = own.heard;
      own.heard = counted();
      return Object.fromEntries(Object.entries(own.heard).map(([type, count]) => [type, count > before[type]]));
    },

    /** Someone clicked or typed without this hearing of it, so it goes by where they are. */
    looksItself() {
      const { pointerdown, keydown, click } = own.missed();
      if (own.acts || own.stops || !own.isGuarded()) return;
      if (pointerdown || keydown) own.silences = own.anew = true;
      if (!own.silences) return;
      const at = FOCUSED ?? document.body;
      if (click && own.button && at === own.button) return own.loads("agrees");
      if (pointerdown || keydown || hides(at)) own.comesTo(at);
      if (own.asks && (hides(at) || (keydown && (at === document.body || !IS_OPEN(at))))) {
        own.asksFirst(true);
        own.types();
      } else if (!own.stops) return;
      at.blur(); // or this would go on by itself
    },

    /** Someone is at `at` now, and can type there next. */
    comesTo(at) {
      const comes = isElement(at) && hides(at);
      if (!comes && Date.now() - own.looked <= LOOKED) return;
      own.looked = Date.now();
      const asked = own.asks, isFilledIn = asked || IS_FILLED_IN(wholePage());
      if (comes && isFilledIn) own.asks = true;
      if (!isFilledIn && (comes || hidesTyping(wholePage()))) own.loads(own.anew ? "anew" : "hides");
      // NB Code also finds a field in a component that is closed to scripts, and knows whether one can be there at all.
      else if (!asked) nbComes("");
    },

    hears(event) {
      if (!event.isTrusted) return;
      if (event.type in (own.heard ?? {})) own.heard[event.type]++;
      if (own.acts) return;
      try {
        if (!own.stopsAt(event)) return;
      } catch {
        // A script can give a form a field that is called like something this needs.
        if (!own.isGuarded()) return;
        own.loads("hides");
      }
      event.preventDefault();
      event.stopImmediatePropagation();
    },

    stopsAt(event) {
      const [at] = event.composedPath();
      if (own.button && at === own.button) {
        if (event.type === "click") own.loads("agrees");
        return false;
      }
      const isKey = event.type.startsWith("key");
      // What the browser does itself, unless it pastes.
      if (isKey && (event.metaKey || (event.ctrlKey && !event.altKey)) && !/^v$/i.test(event.key)) return false;
      const types = isKey ? event.key.length === 1 : ["paste", "drop", "beforeinput"].includes(event.type);
      if (own.waits && (event.type === "pointerdown" || event.key === "Tab")) {
        own.waits = false;
        own.says("");
      }
      const starts = STARTS.includes(event.type);
      if (!own.stops && starts && (types || event.type === "pointerdown") && own.isGuarded()) own.comesTo(at);
      // A click, Enter or Tab can bring the field that they type into next.
      if (!types && starts) own.looked = 0;
      const isUnseen = (own.asks || own.looks) && isElement(at) && (hides(at) || !IS_OPEN(at));
      if (isUnseen && own.asks && starts && (types || hides(at))) own.asksFirst(true);
      if (isUnseen && types && own.anew) own.types();
      return own.stops || (types && (own.waits || isUnseen));
    },
  });
  const listens = () => [...STARTS, ...FOLLOWS].forEach((type) => addEventListener(type, own.hears, { capture: true, passive: false }));
  listens();
  // `document.open` takes them away.
  new MutationObserver((changes) => {
    own.anew ||= (own.isClosed || own.sites.length > 0) && changes.some(({ removedNodes }) => removedNodes.length);
    listens();
  }).observe(document, { childList: true });
})();
