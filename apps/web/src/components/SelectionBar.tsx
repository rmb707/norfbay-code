import { MessageSquarePlus, TextQuote } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { quote, selectedInReply } from "../composer/quotes";

const SETTLES_AFTER_MS = 140;
const GAP = 8;
const TOUCH = window.matchMedia("(pointer: coarse)").matches;

const BUTTON =
  "inline-flex h-7 items-center gap-1.5 rounded-lg px-2.5 font-medium text-[var(--fg)] transition-colors hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] touch:h-11 touch:px-3.5";

/** Two things to do with words selected in a reply. It stands next to them and leaves with the selection. */
export function SelectionBar({ canAsk }: { canAsk: boolean }) {
  const [selected, setSelected] = useState<ReturnType<typeof selectedInReply>>(null);
  const bar = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let timer = 0;
    let pressed = false;
    const look = () => {
      window.clearTimeout(timer);
      // While the pointer is down the selection is still being made.
      if (!pressed) timer = window.setTimeout(() => setSelected(selectedInReply()), SETTLES_AFTER_MS);
    };
    const onChange = () => {
      if (window.getSelection()?.isCollapsed) setSelected(null);
      look();
    };
    const onDown = (e: PointerEvent) => {
      if (bar.current?.contains(e.target as Node)) return;
      pressed = e.pointerType === "mouse";
      setSelected(null);
    };
    const onUp = () => {
      if (!pressed) return;
      pressed = false;
      look();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !bar.current) return;
      e.preventDefault();
      e.stopPropagation();
      window.getSelection()?.removeAllRanges();
    };
    document.addEventListener("selectionchange", onChange);
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("pointerup", onUp, true);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("selectionchange", onChange);
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("pointerup", onUp, true);
      window.removeEventListener("keydown", onKey, true);
    };
  }, []);

  useLayoutEffect(() => {
    if (!selected) return;
    const place = () => {
      const el = bar.current;
      const parent = el?.parentElement;
      if (!el || !parent) return;
      const scale = parent.getBoundingClientRect().width / parent.offsetWidth || 1; // the app's own zoom
      const lines = [...selected.range.getClientRects()].filter((rect) => rect.width > 1);
      const first = lines[0] ?? selected.range.getBoundingClientRect();
      const last = lines.at(-1) ?? first;
      const [width, height] = [el.offsetWidth * scale, el.offsetHeight * scale];
      // A phone puts its own menu above the selection and handles right below it.
      const above = first.top - height - GAP;
      const below = last.bottom + (TOUCH ? 28 : GAP);
      const top = TOUCH || above < 60 ? Math.min(below, window.innerHeight - height - GAP) : above;
      const middle = TOUCH || above < 60 ? last : first;
      const start = Math.max(GAP, selected.row.getBoundingClientRect().left); // never over the sidebar
      const left = Math.min(Math.max(start, middle.left + middle.width / 2 - width / 2), window.innerWidth - width - GAP);
      el.style.translate = `${left / scale}px ${top / scale}px`;
      el.style.visibility = last.bottom < 50 || first.top > window.innerHeight ? "hidden" : "visible";
    };
    place();
    window.addEventListener("scroll", place, true);
    window.addEventListener("resize", place);
    return () => {
      window.removeEventListener("scroll", place, true);
      window.removeEventListener("resize", place);
    };
  }, [selected]);

  if (!selected) return null;
  const use = (ask: boolean) => {
    quote({ messageId: selected.messageId, text: selected.text, ask });
    window.getSelection()?.removeAllRanges();
    setSelected(null);
  };
  return (
    <div
      ref={bar}
      role="toolbar"
      aria-label="Selected text"
      data-selection-bar="true"
      // Pressing a button would clear the selection it is about to use.
      onMouseDown={(e) => e.preventDefault()}
      className="nb-pop nb-glass-popover fixed top-0 left-0 z-50 flex items-center gap-0.5 rounded-xl p-1 text-[12px]"
    >
      <button type="button" data-quote="true" onClick={() => use(false)} className={BUTTON}>
        <TextQuote className="size-3.5 text-[var(--fg-muted)]" />
        Quote
      </button>
      {canAsk && (
        <button type="button" data-ask-about="true" title="Answered on the side. This thread stays as it is." onClick={() => use(true)} className={BUTTON}>
          <MessageSquarePlus className="size-3.5 text-[var(--fg-muted)]" />
          Ask about this
        </button>
      )}
    </div>
  );
}
