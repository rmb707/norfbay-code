import { useLayoutEffect, useRef, type RefObject } from "react";
import type { Mention } from "./drafts";
import { mentionPattern } from "./message";

/**
 * Tints the mentions in the message box, so that a name that stands for a thread or a model looks like more than words.
 * A copy of the text lies behind the box, letter under letter, with only the tint to be seen.
 */
export function MentionLayer({ text, mentions, box, className }: { text: string; mentions: Mention[]; box: RefObject<HTMLTextAreaElement | null>; className: string }) {
  const layer = useRef<HTMLDivElement>(null);
  const pattern = mentionPattern(mentions);
  const parts = pattern ? text.split(pattern) : [];

  useLayoutEffect(() => {
    const el = box.current;
    if (!el || parts.length < 2) return;
    const follow = () => {
      if (!layer.current) return;
      layer.current.style.fontSize = getComputedStyle(el).fontSize; // Larger on touch screens.
      layer.current.style.width = `${el.clientWidth}px`; // Without the scroll bar, where there is one.
      layer.current.style.transform = `translateY(${-el.scrollTop}px)`;
    };
    follow();
    el.addEventListener("scroll", follow);
    return () => el.removeEventListener("scroll", follow);
  });

  if (parts.length < 2) return null;
  return (
    <div aria-hidden className="pointer-events-none absolute inset-0 overflow-hidden">
      <div ref={layer} data-mention-layer="true" className={`${className} whitespace-pre-wrap text-transparent [overflow-wrap:break-word]`}>
        {parts.map((part, i) =>
          i % 2 ? (
            <span key={i} className="rounded-[5px] bg-[var(--accent-soft)] shadow-[0_0_0_2px_var(--accent-soft)]">
              @{part}
            </span>
          ) : (
            part
          ),
        )}
      </div>
    </div>
  );
}
