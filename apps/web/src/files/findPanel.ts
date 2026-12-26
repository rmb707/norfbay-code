import {
  RegExpCursor, SearchQuery, closeSearchPanel, findNext, findPrevious, getSearchQuery, replaceAll, replaceNext, setSearchQuery,
} from "@codemirror/search";
import type { EditorState } from "@codemirror/state";
import { runScopeHandlers, type EditorView, type Panel, type ViewUpdate } from "@codemirror/view";

/** More matches than this aren't counted, so typing stays quick in a large file. */
const MOST_COUNTED = 1000;

const ICONS = {
  up: "m18 15-6-6-6 6",
  down: "m6 9 6 6 6-6",
  close: "M18 6 6 18M6 6l12 12",
};

function make<K extends keyof HTMLElementTagNameMap>(tag: K, attributes: Record<string, string>, ...children: (Node | string)[]) {
  const el = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  el.append(...children);
  return el;
}

function icon(path: string) {
  const space = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(space, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", "h-3.5 w-3.5 fill-none stroke-current stroke-2");
  svg.setAttribute("aria-hidden", "true");
  const line = document.createElementNS(space, "path");
  line.setAttribute("d", path);
  svg.append(line);
  return svg;
}

const FIELD =
  "h-7 w-full min-w-0 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 text-[12px] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none touch:h-10";

/** Where the selected match stands among all of them. */
function countMatches(state: EditorState, query: SearchQuery): string {
  if (!query.search) return "";
  if (!query.valid) return "Not a valid pattern";
  const { from, to } = state.selection.main;
  const cursor = query.regexp ? new RegExpCursor(state.doc, query.search, { ignoreCase: !query.caseSensitive }) : query.getCursor(state);
  let all = 0;
  let at = 0;
  for (let next = cursor.next(); !next.done && all < MOST_COUNTED; next = cursor.next()) {
    all++;
    if (next.value.from === from && next.value.to === to) at = all;
  }
  const total = all === MOST_COUNTED ? `${MOST_COUNTED.toLocaleString()}+` : all.toLocaleString();
  return all === 0 ? "No matches" : at ? `${at.toLocaleString()} of ${total}` : `${total} ${all === 1 ? "match" : "matches"}`;
}

/** Find and replace in a file. */
export function findPanel(view: EditorView): Panel {
  let query = getSearchQuery(view.state);
  const field = (label: string, value: string) =>
    make("input", { class: FIELD, "aria-label": label, placeholder: label, spellcheck: "false", autocapitalize: "off", autocomplete: "off", value });
  const find = field("Find", query.search);
  find.setAttribute("main-field", "true");
  const replacement = field("Replace with", query.replace);
  const count = make("span", { role: "status", class: "min-w-[76px] shrink-0 text-right text-[11px] tabular-nums text-[var(--fg-muted)]" });

  const button = (label: string, run: () => void, content: Node | string, pressed?: boolean) => {
    const el = make("button", { type: "button", class: "nb-tool-btn", "aria-label": label, title: label }, content);
    if (pressed !== undefined) el.setAttribute("aria-pressed", String(pressed));
    // The field keeps the focus, so Enter goes on to the next match.
    el.addEventListener("mousedown", (e) => e.preventDefault());
    el.addEventListener("click", run);
    return el;
  };
  const isOn = (el: HTMLElement) => el.getAttribute("aria-pressed") === "true";
  const search = () => {
    const next = new SearchQuery({
      search: find.value,
      replace: replacement.value,
      caseSensitive: isOn(matchCase),
      regexp: isOn(pattern),
      wholeWord: isOn(words),
    });
    if (next.eq(query)) return;
    view.dispatch({ effects: setSearchQuery.of(next) });
  };
  const toggle = (el: () => HTMLElement) => () => {
    el().setAttribute("aria-pressed", String(!isOn(el())));
    search();
  };
  const matchCase: HTMLElement = button("Match case", toggle(() => matchCase), "Aa", query.caseSensitive);
  const words: HTMLElement = button("Whole words", toggle(() => words), "ab", query.wholeWord);
  const pattern: HTMLElement = button("Regular expression", toggle(() => pattern), ".*", query.regexp);

  const rows = [
    make("div", { class: "flex items-center gap-1" }, find, count, matchCase, words, pattern,
      button("Previous match", () => findPrevious(view), icon(ICONS.up)),
      button("Next match", () => findNext(view), icon(ICONS.down)),
      button("Close", () => closeSearchPanel(view), icon(ICONS.close))),
  ];
  if (!view.state.readOnly) {
    rows.push(
      make("div", { class: "flex items-center gap-1" }, replacement,
        button("Replace this match", () => replaceNext(view), "Replace"),
        button("Replace every match", () => replaceAll(view), "Replace all")),
    );
  }
  const dom = make("div", { class: "space-y-1 bg-[var(--surface)] px-2 py-1.5 font-sans", role: "search", "aria-label": "Find in this file" }, ...rows);
  dom.addEventListener("input", search);
  dom.addEventListener("keydown", (e) => {
    if (e.isComposing) return;
    if (runScopeHandlers(view, e, "search-panel")) e.preventDefault();
    else if (e.key === "Enter") {
      e.preventDefault();
      if (e.target === replacement) replaceNext(view);
      else (e.shiftKey ? findPrevious : findNext)(view);
    }
  });

  const recount = () => (count.textContent = countMatches(view.state, query));
  recount();
  return {
    dom,
    top: true,
    mount: () => find.select(),
    update: (update: ViewUpdate) => {
      const next = getSearchQuery(update.state);
      if (!next.eq(query)) {
        query = next;
        if (find.value !== query.search) find.value = query.search;
      } else if (!update.docChanged && !update.selectionSet) return;
      recount();
    },
  };
}
