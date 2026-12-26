import { useDeferredValue, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { ChevronDown, ChevronUp, Loader2, Search, X } from "lucide-react";
import { errorText } from "../api";
import { closeOnBack } from "../backButton";
import { rowElement } from "../hooks/useTimelineScroll";
import { keysHere } from "../shortcuts";
import { readTurnMeta } from "../turnFailure";
import type { TimelineItem } from "../types";

const BUTTON =
  "inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-35 touch:h-11 touch:w-11";

/** Matches the words as they read: across line breaks and through Markdown marks such as ** and `. */
function searchPattern(query: string): RegExp | null {
  const words = query.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return null;
  return new RegExp(words.map((word) => word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("[\\s*_`~]+"), "gi");
}

/** The words of a message, and what its agent said on the way to it. */
function searchable(item: TimelineItem): string {
  if (!item.metadata_json.includes('"notes":[{')) return item.content;
  const notes = readTurnMeta(item.metadata_json).notes ?? [];
  return [...notes.map((note) => note.text), item.content].join("\n\n");
}

/** Every place in a message where the pattern reads, even across formatting. */
export function rangesIn(row: Element, pattern: RegExp): Range[] {
  const nodes: { node: Text; at: number }[] = [];
  let text = "";
  for (const body of row.querySelectorAll("[data-message-text]")) {
    const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT, (node) =>
      node.parentElement?.closest(".select-none") ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT,
    );
    while (walker.nextNode()) {
      nodes.push({ node: walker.currentNode as Text, at: text.length });
      text += walker.currentNode.nodeValue;
    }
  }
  const ranges: Range[] = [];
  let first = 0;
  for (const match of text.matchAll(pattern)) {
    const end = match.index + match[0].length;
    while (nodes[first + 1] && nodes[first + 1].at <= match.index) first++;
    let last = first;
    while (nodes[last + 1] && nodes[last + 1].at < end) last++;
    const range = document.createRange();
    range.setStart(nodes[first].node, match.index - nodes[first].at);
    range.setEnd(nodes[last].node, end - nodes[last].at);
    ranges.push(range);
  }
  return ranges;
}

export function paint(name: string, ranges: Range[]) {
  // Older browsers still jump to each match, without the tint.
  if ("highlights" in CSS) CSS.highlights.set(name, new Highlight(...ranges));
}

export function ThreadFindBar({
  items,
  scroller,
  hasOlder,
  loadOlder,
  onFind,
  onShow,
  onClose,
}: {
  items: TimelineItem[];
  scroller: RefObject<HTMLElement | null>;
  hasOlder: boolean;
  loadOlder: (limit: number) => Promise<boolean>;
  /** A match was chosen in this message: bring it onto the page, opened. Null when there is none. */
  onFind: (itemId: string | null, words?: RegExp) => void;
  /** Scroll to the exact words. */
  onShow: (match: Range) => void;
  onClose: () => void;
}) {
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [current, setCurrent] = useState<string | null>(null);
  const [problem, setProblem] = useState("");
  /** Which of the current message's matches is chosen. -1 is its last one. */
  const [nth, setNth] = useState(0);
  const pattern = useDeferredValue(useMemo(() => searchPattern(query), [query]));
  const matches = useMemo(
    () =>
      pattern
        ? items.filter((item) => item.role !== "epoch_divider" && searchable(item).search(pattern) >= 0).map((item) => item.id)
        : [],
    [items, pattern],
  );
  const at = current === null ? -1 : matches.indexOf(current);
  const searching = Boolean(pattern) && hasOlder && !problem;

  useEffect(() => {
    inputRef.current?.focus();
    return () => {
      if ("highlights" in CSS) CSS.highlights.clear();
      onFind(null);
    };
  }, []);

  useEffect(() => closeOnBack(onClose), []);

  // Start from the messages on screen, like a browser does.
  useEffect(() => {
    if (!pattern || matches.length === 0) {
      setCurrent(null);
      return;
    }
    if (at >= 0) return;
    const root = scroller.current;
    const top = root?.getBoundingClientRect().top ?? 0;
    const next = matches.find((id) => {
      const row = root && rowElement(root, id);
      return row && row.getBoundingClientRect().bottom > top;
    });
    setCurrent(next ?? matches[matches.length - 1]);
    setNth(0);
  }, [pattern, matches]);

  useEffect(() => onFind(current, pattern ?? undefined), [current, pattern]);

  // The rest of a long thread is fetched while the first matches are already there.
  useEffect(() => {
    if (!searching) return;
    let stop = false;
    const timer = window.setTimeout(async () => {
      try {
        while (!stop && (await loadOlder(500)));
      } catch (err) {
        if (!stop) setProblem(errorText(err));
      }
    }, 300);
    return () => {
      stop = true;
      window.clearTimeout(timer);
    };
  }, [searching]);

  const shown = useRef("");
  const total = useRef(0);
  // Rows arrive, open and change while the bar is open, so the tint follows the page itself.
  useEffect(() => {
    const root = scroller.current;
    if (!root) return;
    const draw = () => {
      const all: Range[] = [];
      let chosen: Range | undefined;
      for (const id of pattern ? matches : []) {
        const row = rowElement(root, id);
        const ranges = row && pattern ? rangesIn(row, pattern) : [];
        if (id === current) {
          total.current = ranges.length;
          chosen = ranges.at(Math.min(nth, ranges.length - 1));
        }
        all.push(...ranges);
      }
      paint("nb-find", all);
      paint("nb-find-current", chosen ? [chosen] : []);
      const target = `${current}/${nth}/${pattern?.source}`;
      if (chosen && shown.current !== target) {
        shown.current = target;
        onShow(chosen);
      }
    };
    let frame = window.requestAnimationFrame(draw);
    const observer = new MutationObserver(() => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(draw);
    });
    observer.observe(root, { childList: true, subtree: true, characterData: true });
    return () => {
      observer.disconnect();
      window.cancelAnimationFrame(frame);
    };
  }, [pattern, matches, current, nth]);

  const step = (by: 1 | -1) => {
    if (matches.length === 0) return;
    const place = nth < 0 ? total.current - 1 : nth;
    if (place + by >= 0 && place + by < total.current) {
      setNth(place + by);
      return;
    }
    setNth(by > 0 ? 0 : -1);
    if (matches.length === 1) return;
    setCurrent(matches[(at + by + matches.length) % matches.length]);
  };

  const status = !pattern
    ? ""
    : matches.length === 0
      ? searching
        ? "Searching…"
        : "No matches"
      : `${at + 1} of ${matches.length} ${matches.length === 1 ? "message" : "messages"}`;

  return (
    <div
      role="search"
      data-thread-find-bar="true"
      onKeyDown={(e) => {
        if (e.key !== "Escape") return;
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }}
      className="nb-pop nb-glass-popover absolute right-4 top-3 z-30 w-[350px] max-w-[calc(100%-2rem)] rounded-xl px-2.5 py-1.5"
    >
      <div className="flex items-center gap-1">
        <Search aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
        <input
          ref={inputRef}
          type="search"
          data-thread-find-input="true"
          aria-label="Find in thread"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setProblem("");
          }}
          onKeyDown={(e) => {
            if (e.key !== "Enter") return;
            e.preventDefault();
            step(e.shiftKey ? -1 : 1);
          }}
          placeholder="Find in thread"
          className="min-w-0 flex-1 bg-transparent px-1 text-[12.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:outline-none"
        />
        {searching && <Loader2 aria-hidden="true" className="h-3 w-3 shrink-0 text-[var(--fg-subtle)] motion-safe:animate-spin" />}
        <span role="status" title={searching ? "Still looking through older messages" : undefined} className="shrink-0 px-1 text-[11px] tabular-nums text-[var(--fg-subtle)]">
          {status}
        </span>
        <button type="button" aria-label="Previous match" title={`Previous match (${keysHere("⇧↵")})`} disabled={matches.length === 0} onClick={() => step(-1)} className={BUTTON}>
          <ChevronUp className="h-3.5 w-3.5" />
        </button>
        <button type="button" aria-label="Next match" title={`Next match (${keysHere("↵")})`} disabled={matches.length === 0} onClick={() => step(1)} className={BUTTON}>
          <ChevronDown className="h-3.5 w-3.5" />
        </button>
        <button type="button" aria-label="Close find bar" title="Close (Esc)" onClick={onClose} className={BUTTON}>
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
      {problem && <p className="px-1 pt-1 text-[11px] text-[var(--danger)]">Older messages could not be searched: {problem}</p>}
    </div>
  );
}
