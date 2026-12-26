import { memo, useMemo, useState } from "react";
import { formatModelLabel } from "../modelLabels";
import { readTurnMeta } from "../turnFailure";
import type { TimelineItem } from "../types";

function previewSnippet(item: TimelineItem): string {
  const clean = item.content
    .slice(0, 600)
    .replace(/```[\s\S]*?```/g, "[code]")
    .replace(/[#*_`>]/g, "")
    .replace(/\s+/g, " ")
    .trim();
  return clean.length > 76 ? `${clean.slice(0, 74)}…` : clean || item.role;
}

const authorOf = (item: TimelineItem) =>
  item.role === "user" ? "You" : item.role === "receipt" ? (readTurnMeta(item.metadata_json).agent?.name ?? "Agent") : item.model ? formatModelLabel(item.model) : "Reply";

export const TimelineMinimap = memo(function TimelineMinimap({
  items,
  activeItemId,
  viewportItemId,
  streaming,
  onJumpTo,
}: {
  items: TimelineItem[];
  activeItemId?: string | null;
  viewportItemId?: string | null;
  streaming?: boolean;
  onJumpTo: (itemId: string) => void;
}) {
  const [hoveredId, setHoveredId] = useState<string | null>(null);

  const ticks = useMemo(
    () =>
      items
        .filter((it) => it.role === "user" || it.role === "assistant" || it.role === "receipt")
        .slice(-36),
    [items],
  );

  if (ticks.length < 2 && !streaming) return null;

  const hovered = ticks.find((t) => t.id === hoveredId) ?? null;
  // One stop for the Tab key; the arrow keys go from message to message.
  const tabStop = ticks.some((t) => t.id === viewportItemId) ? viewportItemId : ticks.at(-1)?.id;

  return (
    <nav
      aria-label="Jump to a message"
      data-timeline-minimap="true"
      className="nb-minimap-nav pointer-events-none absolute right-2 top-1/2 z-20 hidden -translate-y-1/2 select-none items-center"
    >
      {hovered && (
        <div className="nb-glass-popover mr-2.5 max-w-[230px] rounded-xl px-2.5 py-1.5 text-[11px] leading-snug text-[var(--fg)] shadow-lg">
          <div className="tabular-nums text-[11px] text-[var(--fg-subtle)]">
            {authorOf(hovered)}
          </div>
          <div className="mt-0.5 line-clamp-2 text-[var(--fg-muted)]">{previewSnippet(hovered)}</div>
        </div>
      )}

      <div
        onKeyDown={(e) => {
          const move = { ArrowUp: "previousElementSibling", ArrowDown: "nextElementSibling" }[e.key] as "previousElementSibling" | undefined;
          const next = move && (e.target as Element)[move];
          if (!(next instanceof HTMLButtonElement)) return;
          e.preventDefault();
          next.focus();
        }}
        className="pointer-events-auto flex flex-col items-end gap-[5px] rounded-full py-2 pl-2 pr-1 opacity-60 transition-opacity duration-200 focus-within:opacity-100 hover:opacity-100"
      >
        {ticks.map((it) => {
          const isUser = it.role === "user";
          const isReceipt = it.role === "receipt";
          const isActive = it.id === activeItemId || it.id === hoveredId;
          const isInView = !isActive && it.id === viewportItemId;
          return (
            <button
              key={it.id}
              type="button"
              tabIndex={it.id === tabStop ? 0 : -1}
              aria-label={`${authorOf(it)}: ${previewSnippet(it)}`}
              onFocus={() => setHoveredId(it.id)}
              onBlur={() => setHoveredId((cur) => (cur === it.id ? null : cur))}
              onMouseEnter={() => setHoveredId(it.id)}
              onMouseLeave={() => setHoveredId((cur) => (cur === it.id ? null : cur))}
              onClick={() => onJumpTo(it.id)}
              className="group flex h-2.5 items-center justify-end py-0.5"
            >
              <span
                className={`block h-[2px] rounded-full transition-all duration-150 ${
                  isActive
                    ? "w-4 bg-[var(--accent)]"
                    : isInView
                      ? "w-3.5 bg-[var(--accent)]/70"
                      : isUser
                        ? "w-3 bg-[var(--fg)]/75 group-hover:w-4 group-hover:bg-[var(--fg)]"
                        : isReceipt
                          ? "w-2 bg-[var(--success)]/70 group-hover:w-3.5"
                          : "w-2 bg-[var(--fg)]/35 group-hover:w-3.5 group-hover:bg-[var(--fg-muted)]"
                }`}
              />
            </button>
          );
        })}
        {streaming && (
          <span
            aria-hidden="true"
            className="mt-0.5 block h-[2.5px] w-4 motion-safe:animate-pulse rounded-full bg-[var(--accent)] shadow-[0_0_6px_var(--accent)]"
          />
        )}
      </div>
    </nav>
  );
});
