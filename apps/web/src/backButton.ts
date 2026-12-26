// On phones and tablets the system's Back closes what lies on top, as it does in every other app there.
// While something is open, one extra history entry stands in front of the thread for Back to use up.

const onTouch = window.matchMedia("(hover: none)").matches;
const layers: (() => void)[] = [];
let timer: number | undefined;
/** The address to keep while the extra entry is taken away again. */
let leaving: string | null = null;
/** What was opened while the extra entry is taken away. It gets its own entry after that. */
let opened: { state: unknown; url: string } | null = null;

const onExtraEntry = () => Boolean(window.history.state?.nbLayer);

/** Adds an entry for another thread or project. On the extra entry it takes its place. */
export function openAddress(state: unknown, url: string) {
  if (leaving !== null) {
    opened = { state, url };
    return;
  }
  window.history[onExtraEntry() ? "replaceState" : "pushState"](state, "", url);
  settleHistory();
}

/** Changes the address of what is open. */
export function keepAddress(state: unknown, url: string) {
  if (leaving === null) {
    window.history.replaceState(state, "", url);
    return;
  }
  leaving = url;
  opened = null;
}

/** Adds or removes the extra entry, a moment later: one tap often closes a layer and opens the next one. */
function settleHistory() {
  if (!onTouch) return;
  window.clearTimeout(timer);
  timer = window.setTimeout(() => {
    if (leaving !== null) return;
    if (layers.length > 0 && !onExtraEntry()) {
      window.history.pushState({ ...window.history.state, nbLayer: true }, "");
    } else if (layers.length === 0 && onExtraEntry()) {
      leaving = window.location.href;
      window.history.back();
    }
  }, 50);
}

if (onTouch) {
  // Goes first, before the listener that opens the thread in the address.
  window.addEventListener(
    "popstate",
    (e) => {
      if (leaving !== null) {
        window.history.replaceState(window.history.state, "", leaving);
        if (opened) window.history.pushState(opened.state, "", opened.url);
        leaving = opened = null;
        e.stopImmediatePropagation();
      } else if (layers.length > 0 && !onExtraEntry()) {
        e.stopImmediatePropagation();
        layers.at(-1)!();
      }
      settleHistory();
    },
    true,
  );
  // A phone reloads a page that slept for long. What was open is gone then, and its entry goes too.
  settleHistory();
}

/** Lets Back close a layer that has just opened. Call the result once it is gone. */
export function closeOnBack(close: () => void): () => void {
  if (!onTouch) return () => {};
  layers.push(close);
  settleHistory();
  return () => {
    layers.splice(layers.indexOf(close), 1);
    settleHistory();
  };
}
