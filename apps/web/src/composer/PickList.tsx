import { Loader2, X, type LucideIcon } from "lucide-react";
import { useEffect, useId, useState, type ReactNode } from "react";

export interface Pick {
  key: string;
  label: string;
  detail?: string;
  icon: LucideIcon;
  /** Rows of the same section stand together under its name. */
  section?: string;
  /** Shows a button that takes the row away. */
  onRemove?: () => void;
}

/** Which row is chosen, and the keys that move through a list while the keyboard stays in the message box. */
export function usePicks<P extends Pick>(picks: P[], onPick: (pick: P) => void, onClose: () => void) {
  const [chosen, setChosen] = useState<string | null>(null);
  const at = Math.max(0, picks.findIndex((pick) => pick.key === chosen));

  /** Whether the list used this key. */
  const onKey = (e: React.KeyboardEvent): boolean => {
    const plain = !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey;
    const move = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
    if (e.key === "Escape") onClose();
    else if (picks.length === 0 || !plain) return false;
    else if (move) setChosen(picks[(at + move + picks.length) % picks.length].key);
    else if (e.key === "Enter" || e.key === "Tab") onPick(picks[at]);
    else return false;
    e.preventDefault();
    e.stopPropagation();
    return true;
  };
  return { at, choose: setChosen, onKey };
}

/** A list above the message box. The keyboard stays in the box, which hands its keys to `usePicks`. */
export function PickList<P extends Pick>({
  label,
  picks,
  at,
  busy,
  empty,
  footer,
  onChoose,
  onPick,
}: {
  label: string;
  picks: P[];
  at: number;
  busy?: boolean;
  empty: string;
  footer?: ReactNode;
  onChoose: (key: string) => void;
  onPick: (pick: P) => void;
}) {
  const id = useId();
  useEffect(() => {
    document.getElementById(`${id}-${at}`)?.scrollIntoView({ block: "nearest" });
  }, [at, id, picks]);

  return (
    <div data-pick-list={label} className="nb-pop nb-glass-popover absolute inset-x-0 bottom-[calc(100%+8px)] z-40 overflow-hidden rounded-[18px] text-xs">
      <div role="listbox" aria-label={label} className="max-h-[min(320px,45dvh)] overflow-y-auto overscroll-contain p-1.5">
        {picks.length === 0 && (
          <p className="flex items-center gap-2 px-2.5 py-2 text-[var(--fg-subtle)]">
            {busy && <Loader2 className="size-3 motion-safe:animate-spin" />}
            {busy ? "Looking…" : empty}
          </p>
        )}
        {picks.map((pick, i) => {
          const Icon = pick.icon;
          return (
            <div key={pick.key} role="presentation">
              {pick.section && pick.section !== picks[i - 1]?.section && (
                <p role="presentation" className={`px-2.5 pb-1 text-[11px] text-[var(--fg-subtle)] ${i > 0 ? "pt-2.5" : "pt-1"}`}>
                  {pick.section}
                </p>
              )}
              <div
                className={`flex items-center rounded-xl transition-colors ${i === at ? "bg-[var(--accent-soft)]" : ""}`}
                onPointerMove={() => i !== at && onChoose(pick.key)}
              >
                <button
                  id={`${id}-${i}`}
                  type="button"
                  role="option"
                  tabIndex={-1}
                  aria-selected={i === at}
                  data-pick={pick.key}
                  // On mousedown, so the message box never loses the keyboard.
                  onMouseDown={(e) => {
                    e.preventDefault();
                    if (e.button === 0) onPick(pick);
                  }}
                  className="flex h-8 min-w-0 flex-1 items-center gap-2.5 px-2.5 text-left touch:h-11"
                >
                  <Icon aria-hidden className={`size-3.5 shrink-0 ${i === at ? "text-[var(--accent)]" : "text-[var(--fg-subtle)]"}`} />
                  <span dir="auto" className="min-w-0 truncate font-medium text-[var(--fg)]">{pick.label}</span>
                  {pick.detail && (
                    <span className="ml-auto min-w-0 max-w-[50%] shrink-[20] truncate pl-3 text-right text-[11px] text-[var(--fg-subtle)]">{pick.detail}</span>
                  )}
                </button>
                {pick.onRemove && (
                  <button
                    type="button"
                    tabIndex={-1}
                    aria-label={`Delete ${pick.label}`}
                    title="Delete"
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={pick.onRemove}
                    className="mr-1 flex size-6 shrink-0 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--danger)] touch:size-11"
                  >
                    <X className="size-3.5" />
                  </button>
                )}
              </div>
            </div>
          );
        })}
      </div>
      {footer}
    </div>
  );
}
