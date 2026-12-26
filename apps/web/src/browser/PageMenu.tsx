import type { LucideIcon } from "lucide-react";
import { Check, MoreHorizontal } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import { useMenu } from "../hooks/useMenu";

export interface PageMenuItem {
  icon: LucideIcon;
  label: string;
  /** A shortcut or a number. */
  hint?: string;
  /** For something that is on or off. */
  on?: boolean;
  danger?: boolean;
  run: () => void;
}

/** Everything else one can do with a page. */
export function PageMenu({ items, alert }: { items: PageMenuItem[]; /** The page has errors. */ alert: boolean }) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  return (
    <div ref={wrapRef} className="relative">
      <Tooltip label="More" hint={alert ? "This page has errors" : undefined} side="bottom" disabled={open}>
        <button ref={triggerRef} type="button" aria-label="More for this page" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((v) => !v)} className="nb-tool-btn">
          <span className="relative">
            <MoreHorizontal className="h-3.5 w-3.5" />
            {alert && <span className="absolute -right-1 -top-0.5 h-1.5 w-1.5 rounded-full bg-[var(--danger)]" />}
          </span>
        </button>
      </Tooltip>
      {open && (
        <div ref={menuRef} role="menu" aria-label="More for this page" className="nb-pop nb-glass-popover absolute right-0 top-full z-50 mt-2 w-[244px] rounded-2xl p-1.5 text-[12px] text-[var(--fg)]">
          {items.map(({ icon: Icon, label, hint, on, danger, run }) => (
            <button
              key={label}
              type="button"
              role={on === undefined ? "menuitem" : "menuitemcheckbox"}
              aria-checked={on}
              onClick={() => {
                setOpen(false);
                run();
              }}
              className="flex w-full items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] touch:min-h-11"
            >
              <Icon className={`h-3.5 w-3.5 shrink-0 ${danger ? "text-[var(--danger)]" : "text-[var(--fg-muted)]"}`} />
              <span className="min-w-0 flex-1 truncate font-medium">{label}</span>
              {hint && <span className={`shrink-0 text-[11px] tabular-nums ${danger ? "text-[var(--danger)]" : "text-[var(--fg-subtle)] pointer-coarse:hidden"}`}>{hint}</span>}
              {on && <Check className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
