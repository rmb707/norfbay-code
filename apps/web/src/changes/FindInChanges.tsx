import { useEffect, useRef, useState, type RefObject } from "react";
import { ChevronDown, ChevronUp, Loader2, Search, X } from "lucide-react";
import { errorText } from "../api";
import { closeOnBack } from "../backButton";
import { Tooltip } from "../components/Tooltip";
import type { ChangedFile } from "../types";
import { count, findInChanges, type Compared } from "./changes";
import { clearPaint, goToMatch, matchesIn, paintMatches, type Match } from "./findText";
import type { Patches } from "./patches";

/** Looks for a text in all changes, also in files that are closed. */
export function FindInChanges({ of, files, patches, scroller, onOpen, onClose }: {
  of: Compared;
  /** In the order of the page. */
  files: ChangedFile[];
  patches: Patches;
  scroller: RefObject<HTMLElement | null>;
  /** The file has to be open for the match to be seen. */
  onOpen: (path: string) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<{ text: string; inFile: { file: ChangedFile; hits: number }[]; partial: boolean } | null>(null);
  const [problem, setProblem] = useState("");
  /** Which match is chosen, counted through all files. */
  const [at, setAt] = useState(0);
  const [current, setCurrent] = useState<{ path: string; match: Match } | null>(null);
  const input = useRef<HTMLInputElement>(null);
  /** The match the page last went to. After staging or a refresh it stays where the person is. */
  const wentTo = useRef("");

  useEffect(() => {
    input.current?.focus();
    const closed = closeOnBack(onClose);
    return () => {
      closed();
      clearPaint();
    };
  }, []);

  useEffect(() => {
    if (!query.trim()) return setFound(null);
    const stop = new AbortController();
    const timer = window.setTimeout(() => {
      findInChanges(of, query, stop.signal).then(
        ({ files: hits, partial }) => {
          setFound({ text: query, inFile: files.filter((file) => hits[file.path]).map((file) => ({ file, hits: hits[file.path] })), partial });
          setProblem("");
        },
        (err) => !stop.signal.aborted && setProblem(errorText(err)),
      );
    }, 180);
    return () => {
      stop.abort();
      window.clearTimeout(timer);
    };
  }, [query, of, files]);
  useEffect(() => setAt(0), [query]);

  const total = found?.inFile.reduce((sum, { hits }) => sum + hits, 0) ?? 0;
  useEffect(() => {
    setCurrent(null);
    if (!found || total === 0 || !scroller.current) return;
    let nth = at % total;
    const place = found.inFile.find(({ hits }) => nth < hits || void (nth -= hits))!;
    const stop = new AbortController();
    const { path } = place.file;
    const goal = `${at}:${found.text}`;
    const isNew = wentTo.current !== goal;
    if (isNew) onOpen(path);
    void patches.load(place.file).then(async (patch) => {
      if (stop.signal.aborted || !patch) return;
      const match = matchesIn(place.file, patch, found.text)[nth];
      if (!match) return;
      setCurrent({ path, match });
      if (!isNew) return;
      wentTo.current = goal;
      await goToMatch(scroller.current!, path, match, stop.signal);
    });
    return () => stop.abort();
  }, [found, at, total, patches]);

  // Lines are drawn and dropped while the page scrolls, so the tint follows them.
  useEffect(() => {
    const root = scroller.current;
    if (!root || !found) return clearPaint();
    let frame = 0;
    const draw = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => paintMatches(root, found.text, current));
    };
    draw();
    const watch = new MutationObserver(draw);
    watch.observe(root, { childList: true, subtree: true });
    return () => {
      watch.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [found, current]);

  const step = (by: number) => total > 0 && setAt((at + by + total) % total);
  const searching = query.trim() !== "" && found?.text !== query && !problem;
  const note =
    problem ? problem
    : !query.trim() || !found ? ""
    : total === 0 ? (found.partial ? "Not in the part that was searched" : "Not in these changes")
    : `${(at % total) + 1} of ${total.toLocaleString()}${found.partial ? "+" : ""} in ${count(found.inFile.length, "file")}`;

  return (
    <div role="search" data-diff-find="true" className="flex shrink-0 items-center gap-0.5 border-b border-[var(--border)] px-3 py-1.5">
      <label className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 focus-within:border-[var(--accent)] touch:h-11">
        {searching ? <Loader2 className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)] motion-safe:animate-spin" /> : <Search className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />}
        <input
          ref={input}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") step(e.shiftKey ? -1 : 1);
            else if (e.key === "Escape") onClose();
            else return;
            e.preventDefault();
            e.stopPropagation();
          }}
          aria-label="Find in all changes"
          placeholder="Find in all changes"
          spellCheck={false}
          autoCapitalize="off"
          className="min-w-0 flex-1 bg-transparent placeholder:text-[var(--fg-subtle)] focus:outline-none"
        />
        <span role="status" className={`shrink-0 truncate tabular-nums text-[11px] ${problem ? "text-[var(--danger)]" : "text-[var(--fg-muted)]"}`}>{note}</span>
      </label>
      <Tooltip label="Previous" shortcut="⇧↩" side="bottom">
        <button type="button" disabled={total === 0} onClick={() => step(-1)} className="nb-tool-btn"><ChevronUp className="h-3.5 w-3.5" /></button>
      </Tooltip>
      <Tooltip label="Next" shortcut="↩" side="bottom">
        <button type="button" disabled={total === 0} onClick={() => step(1)} className="nb-tool-btn"><ChevronDown className="h-3.5 w-3.5" /></button>
      </Tooltip>
      <Tooltip label="Close" side="bottom">
        <button type="button" onClick={onClose} className="nb-tool-btn"><X className="h-3.5 w-3.5" /></button>
      </Tooltip>
    </div>
  );
}
