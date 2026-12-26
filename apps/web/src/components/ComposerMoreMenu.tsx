import { Check, ChevronLeft, ChevronRight, Plus, Zap, type LucideIcon } from "lucide-react";
import { useEffect, useLayoutEffect, useState } from "react";
import { keepOnScreen, useMenu } from "../hooks/useMenu";
import type { ModelSpeed } from "../types";

export interface MoreItem {
  id: string;
  label: string;
  icon: LucideIcon;
  /** The current setting, or the shortcut that does the same. */
  value?: string;
  on?: boolean;
  /** Stays open, so a setting can be stepped through. */
  stays?: boolean;
  run?: () => void;
  /** Opens a second page to choose from instead. */
  choices?: { label: string; hint?: string; picked: boolean; run: () => void }[];
}

/** The model's speeds as a setting of the menu, which says what costs extra before it is chosen. */
export function speedItem(speeds: ModelSpeed[], speed: string, onSpeed: (speed: string) => void): MoreItem {
  const now = speeds.find((one) => one.id === speed);
  return {
    id: "speed",
    label: "Speed",
    icon: Zap,
    value: now?.name ?? "Usual",
    choices: [
      { label: "Usual", picked: !now, run: () => onSpeed("") },
      ...speeds.map((one) => ({ label: one.name, hint: one.costs_extra ? "Costs extra" : undefined, picked: one === now, run: () => onSpeed(one.id) })),
    ],
  };
}

/**
 * Everything that can be added to a message or set for it, and isn't needed at a glance. `faster` is the speed that is
 * on, when it isn't the usual one: the button has its sign while the effort, which has it otherwise, is hidden.
 */
export function ComposerMoreMenu({ items, faster, onOpen }: { items: MoreItem[]; faster?: ModelSpeed; onOpen: () => void }) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const [pageId, setPageId] = useState<string | null>(null);
  const page = items.find((item) => item.id === pageId && item.choices);
  const name = `Add files and options${faster ? `. Speed: ${faster.name}${faster.costs_extra ? ", costs extra" : ""}` : ""}`;

  useEffect(() => {
    if (open) onOpen();
    else setPageId(null);
  }, [open]);
  useLayoutEffect(() => {
    if (page) menuRef.current?.querySelector<HTMLButtonElement>("[aria-checked='true']")?.focus();
  }, [page?.id]);

  return (
    <div ref={wrapRef} className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        data-composer-more="true"
        aria-label={name}
        title={open ? undefined : name}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className={`nb-composer-icon relative ${open ? "nb-composer-pick-open" : ""}`}
      >
        <Plus className={`size-[18px] transition-transform duration-200 ${open ? "rotate-45" : ""}`} />
        {faster && <Zap aria-hidden="true" data-speed-sign={faster.id} className="nb-c-stand-in absolute top-0 right-0 size-3.5 fill-current text-[var(--warning)] touch:top-1 touch:right-1" />}
      </button>
      {open && (
        <div
          ref={(el) => {
            menuRef.current = el;
            keepOnScreen(el);
          }}
          role="menu"
          aria-label={page?.label ?? "Files and options"}
          className="nb-pop nb-glass-popover absolute bottom-full left-0 z-50 mb-2 max-h-[min(480px,60vh)] w-[272px] max-w-[calc(100vw/var(--nb-zoom,1)-16px)] overflow-y-auto rounded-2xl p-1.5 text-xs"
        >
          {page ? (
            <>
              <button type="button" role="menuitem" data-more-back="true" onClick={() => setPageId(null)} className="nb-menu-row text-[var(--fg-muted)]">
                <ChevronLeft className="size-4 shrink-0" />
                <span className="font-medium">{page.label}</span>
              </button>
              {page.choices?.map(({ label, hint, picked, run }) => (
                <button
                  key={label}
                  type="button"
                  role="menuitemradio"
                  aria-checked={picked}
                  data-more-choice={label}
                  onClick={() => {
                    run();
                    setOpen(false);
                    triggerRef.current?.focus();
                  }}
                  className="nb-menu-row"
                >
                  <span className="size-4 shrink-0">{picked && <Check className="size-4 text-[var(--accent)]" />}</span>
                  <span className="min-w-0 flex-1 truncate font-medium tabular-nums text-[var(--fg)]">{label}</span>
                  {hint && <span className="shrink-0 text-[11px] text-[var(--fg-subtle)]">{hint}</span>}
                </button>
              ))}
            </>
          ) : (
            items.map(({ id, label, icon: Icon, value, on, stays, run, choices }) => (
              <button
                key={id}
                type="button"
                role={on === undefined ? "menuitem" : "menuitemcheckbox"}
                aria-checked={on}
                data-more-item={id}
                onClick={() => {
                  if (choices) return setPageId(id);
                  if (!stays) setOpen(false);
                  run?.();
                }}
                className="nb-menu-row"
              >
                <Icon className="size-4 shrink-0 opacity-80" />
                <span className="min-w-0 flex-1 truncate font-medium text-[var(--fg)]">{label}</span>
                {value && <span className="shrink-0 text-[11px] text-[var(--fg-muted)]">{value}</span>}
                {on && <Check className="size-3.5 shrink-0 text-[var(--accent)]" />}
                {choices && <ChevronRight className="-mr-1 size-3.5 shrink-0 text-[var(--fg-subtle)]" />}
              </button>
            ))
          )}
        </div>
      )}
    </div>
  );
}
