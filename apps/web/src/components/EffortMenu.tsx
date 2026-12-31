import { Check, ChevronDown, Zap } from "lucide-react";
import { useState } from "react";
import { keepOnScreen, useMenu } from "../hooks/useMenu";
import type { NativeEffortOption } from "../modelEfforts";
import type { ModelSpeed } from "../types";
import { Tooltip } from "./Tooltip";

const BARS = 5;

/** How much a level thinks, compared with the model's other levels. */
function EffortBars({ level, levels }: { level: number; levels: number }) {
  const bars = Math.max(2, Math.min(BARS, levels));
  const lit = Math.max(1, Math.ceil((level / Math.max(1, levels)) * bars));
  const color = lit >= bars - 1 ? "var(--accent)" : lit > 1 ? "var(--fg-muted)" : "var(--success)";
  return (
    <span aria-hidden="true" className="flex h-3 items-end gap-[2px]">
      {Array.from({ length: bars }, (_, i) => (
        <span
          key={i}
          className="nb-effort-bar"
          style={{
            height: `${4 + (i * 7.5) / (bars - 1)}px`,
            backgroundColor: i < lit ? color : "color-mix(in srgb, var(--fg) 18%, transparent)",
          }}
        />
      ))}
    </span>
  );
}

/** The model's own speeds. What one does, and whether it costs extra, is said before it is chosen. */
export function SpeedPart({ speeds, value, onChange }: { speeds: ModelSpeed[]; value: string; onChange: (speed: string) => void }) {
  const [near, setNear] = useState<string | null>(null);
  const about = speeds.find((one) => one.id === near) ?? speeds.find((one) => one.id === value) ?? speeds[0];
  const active = speeds.some(one => one.id === value) ? value : "";
  const choices = [{ id: "", name: "Usual", description: "Standard speed", costs_extra: false }, ...speeds];

  return (
    <section aria-label="Speed" data-speed-part="true">
      <div role="radiogroup" aria-label="Speed" className="nb-segmented-glass flex rounded-xl p-0.5">
        {choices.map(({ id, name, costs_extra, description }) => (
          <button
            key={id}
            type="button"
            role="radio"
            aria-checked={id === active}
            title={[name, description, costs_extra && "May cost extra"].filter(Boolean).join(" · ")}
            aria-label={costs_extra ? `${name}, may cost extra` : name}
            data-speed-option={id || "usual"}
            onPointerEnter={() => setNear(id)}
            onPointerLeave={() => setNear(null)}
            onFocus={() => setNear(id)}
            onBlur={() => setNear(null)}
            onClick={() => onChange(id)}
            className={`flex h-7 min-w-0 flex-1 items-center justify-center gap-1 rounded-[10px] px-1.5 text-[11.5px] font-medium transition touch:h-10 ${
              id === active
                ? "nb-segmented-pill-active text-[var(--fg)]"
                : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
            }`}
          >
            {id && <Zap aria-hidden="true" className={`size-3 shrink-0 ${id === active ? "fill-current text-[var(--warning)]" : ""}`} />}
            <span className="truncate">{name}</span>
          </button>
        ))}
      </div>
      {speeds.some(one => one.costs_extra) && (
        <div data-speed-cost className="px-1.5 pt-1 text-xs font-medium text-[var(--warning)]">
          May cost extra · {speeds.filter(one => one.costs_extra).map(one => one.name).join(", ")}
        </div>
      )}
      <p aria-live="polite" className={`px-1.5 pt-1.5 text-[11px] leading-snug ${about.costs_extra ? "text-[var(--warning)]" : "text-[var(--fg-muted)]"}`}>
        <span className="font-medium">{about.name}</span>{about.description && `: ${about.description}`}
      </p>
    </section>
  );
}

/** How hard the model thinks before it answers, and how fast it runs when it has a choice. */
export function EffortMenu({
  options,
  value,
  onChange,
  speeds = [],
  speed = "",
  onSpeed,
}: {
  options: NativeEffortOption[];
  value: string;
  onChange: (effort: string) => void;
  speeds?: ModelSpeed[];
  speed?: string;
  onSpeed: (speed: string) => void;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const at = Math.max(0, options.findIndex((o) => o.id === value));
  const current = options[at];
  const faster = speeds.find((one) => one.id === speed);
  const name = faster ? `${current.label}, ${faster.name}` : current.label;

  return (
    <div ref={wrapRef} className="nb-c-hide-10 nb-c-for-numbers relative inline-flex shrink-0">
      <Tooltip label={`${speeds.length ? "Effort and speed" : "Effort"}: ${name}`} hint={faster?.costs_extra ? faster.description : `${current.description}. Shift-click for the next level.`} side="top" disabled={open}>
        <button
          ref={triggerRef}
          type="button"
          aria-label={`Effort: ${name}`}
          aria-haspopup="dialog"
          aria-expanded={open}
          data-effort-control="true"
          data-effort-value={current.id}
          onClick={(e) => (e.shiftKey ? onChange(options[(at + 1) % options.length].id) : setOpen(!open))}
          className={`nb-composer-pick touch:justify-center ${open ? "nb-composer-pick-open" : ""}`}
        >
          <EffortBars level={at + 1} levels={options.length} />
          <span className="nb-c-hide-3">{current.label}</span>
          {faster && (
            <span data-speed-on={faster.id} className="inline-flex items-center gap-0.5 text-[var(--warning)]">
              <Zap aria-hidden="true" className="size-3 shrink-0 fill-current" />
              <span className="nb-c-hide-1">{faster.name}</span>
            </span>
          )}
          <ChevronDown className={`nb-c-hide-1 size-2.5 shrink-0 opacity-60 transition-transform ${open ? "rotate-180" : ""}`} />
        </button>
      </Tooltip>
      {open && (
        <div
          ref={(el) => {
            menuRef.current = el;
            keepOnScreen(el);
          }}
          role="dialog"
          aria-label={speeds.length > 0 ? "Effort and speed" : "Effort"}
          data-effort-popover="true"
          className="nb-pop nb-glass-popover absolute bottom-full left-0 z-50 mb-2 max-h-[min(480px,60vh)] w-[264px] max-w-[calc(100vw/var(--nb-zoom,1)-16px)] overflow-y-auto rounded-2xl p-1.5 text-xs"
        >
          {speeds.length > 0 && (
            <div className="mb-1.5 border-b border-[var(--border)] px-1 pt-0.5 pb-2">
              <SpeedPart speeds={speeds} value={faster?.id ?? ""} onChange={onSpeed} />
            </div>
          )}
          <div role="listbox" aria-label="Effort">
          {options.map((option, i) => (
            <button
              key={option.id}
              type="button"
              role="option"
              aria-selected={i === at}
              data-effort-option={option.id}
              onClick={() => {
                onChange(option.id);
                setOpen(false);
                triggerRef.current?.focus();
              }}
              className="nb-menu-row"
            >
              <span className="flex w-6 shrink-0 justify-center">
                <EffortBars level={i + 1} levels={options.length} />
              </span>
              <span className="min-w-0 flex-1">
                <span className="block font-medium text-[var(--fg)]">{option.label}</span>
                <span className="block text-[11px] text-[var(--fg-muted)]">{option.description}</span>
              </span>
              {i === at && <Check className="size-3.5 shrink-0 text-[var(--accent)]" />}
            </button>
          ))}
          </div>
        </div>
      )}
    </div>
  );
}
