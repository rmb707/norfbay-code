import { useEffect, useRef } from "react";
import { Bot, Hand } from "lucide-react";
import { formatProviderName } from "../modelLabels";

/** Who has the page (`browser_desk.rs`). While an agent does, clicks of the person don't reach it. */
export type PageControl = { who: "nobody" } | { who: "agent"; chat: string; provider: string } | { who: "person"; yours?: boolean };

/** Says who has the page while it matters, with the way to change it. */
export function ControlPill({ control, nudge, onTakeOver, onGiveBack }: { control: PageControl; /** Goes up when the person clicked a page they don't have. */ nudge: number; onTakeOver: () => void; onGiveBack: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (nudge && !matchMedia("(prefers-reduced-motion: reduce)").matches) ref.current?.animate([{ scale: 1 }, { scale: 1.05 }, { scale: 1 }], { duration: 200, easing: "ease-out" });
  }, [nudge]);
  if (control.who === "nobody") return null;
  const mine = control.who === "person";
  const elsewhere = mine && control.yours === false;
  return (
    <div
      ref={ref}
      role="status"
      data-page-control={control.who}
      className="nb-pop nb-glass-popover absolute inset-x-0 bottom-3 z-10 mx-auto flex w-fit max-w-[calc(100%-16px)] items-center gap-2 rounded-full py-1 pl-3 pr-1 text-[12px] text-[var(--fg)]"
    >
      {mine ? <Hand className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" /> : <Bot className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />}
      <span className="min-w-0 truncate">{elsewhere ? "Another view has control" : mine ? "You have this page. Agents wait" : `${formatProviderName(control.provider) || "An agent"} is using this page`}</span>
      <button
        type="button"
        onClick={mine && !elsewhere ? onGiveBack : onTakeOver}
        className="h-7 shrink-0 rounded-full bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110 touch:h-11"
      >
        {mine && !elsewhere ? "Give back" : "Take over"}
      </button>
    </div>
  );
}
