import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronUp, X } from "lucide-react";

/** Finds a text on the page, as any browser does. The page marks it (`browser_page.js`). */
export function PageFindBar({ found, send, onClose }: { found: { at: number; count: number } | null; send: (message: Record<string, unknown>) => void; onClose: () => void }) {
  const [text, setText] = useState("");
  const inputRef = useRef<HTMLInputElement>(null);
  const find = (step: number, wanted = text) => send({ type: "find", text: wanted.trim(), step });
  useEffect(() => {
    inputRef.current?.focus();
    return () => send({ type: "find", text: "", step: 0 });
  }, []);
  const none = text.trim() !== "" && found?.count === 0;
  return (
    <div
      role="search"
      aria-label="Find on the page"
      onKeyDown={(e) => {
        if (e.key === "Escape") onClose();
        else if (e.key === "Enter") find(e.shiftKey ? -1 : 1);
        else return;
        e.preventDefault();
        e.stopPropagation();
      }}
      className="nb-pop nb-glass-popover absolute right-3 top-3 z-20 flex w-[min(300px,calc(100%-24px))] items-center gap-0.5 rounded-xl p-1 pl-2.5 text-[12px] text-[var(--fg)]"
    >
      <input
        ref={inputRef}
        value={text}
        aria-label="Text to find on the page"
        placeholder="Find on page"
        spellCheck={false}
        onChange={(e) => {
          setText(e.target.value);
          find(1, e.target.value);
        }}
        className="h-7 min-w-0 flex-1 bg-transparent placeholder:text-[var(--fg-subtle)] focus:outline-none touch:h-11"
      />
      <span role="status" className={`shrink-0 px-1 text-[11px] tabular-nums ${none ? "text-[var(--danger)]" : "text-[var(--fg-subtle)]"}`}>
        {text.trim() && found ? (found.count ? `${found.at} of ${found.count}` : "Not found") : ""}
      </span>
      <button type="button" aria-label="Previous" title="Previous" disabled={!found?.count} onClick={() => find(-1)} className="nb-tool-btn">
        <ChevronUp className="h-3.5 w-3.5" />
      </button>
      <button type="button" aria-label="Next" title="Next" disabled={!found?.count} onClick={() => find(1)} className="nb-tool-btn">
        <ChevronDown className="h-3.5 w-3.5" />
      </button>
      <button type="button" aria-label="Close" title="Close" onClick={onClose} className="nb-tool-btn">
        <X className="h-3.5 w-3.5" />
      </button>
    </div>
  );
}
