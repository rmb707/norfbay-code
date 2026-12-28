import { useEffect, useState, type ReactNode } from "react";
import { Check, Columns2, Minus, Plus, RotateCcwSquare } from "lucide-react";
import { useMenu } from "../hooks/useMenu";
import { Tooltip } from "../components/Tooltip";

/** How a page is shown (`browser_look.rs`). */
export interface PageLook {
  width: number;
  height: number;
  /** A touch screen, and a phone's name for the site. */
  mobile: boolean;
  scheme: "system" | "light" | "dark";
  network: "normal" | "slow" | "offline";
  zoom: number;
}

const LAPTOP = { width: 1280, height: 800, mobile: false };
export const USUAL_LOOK: PageLook = { ...LAPTOP, scheme: "system", network: "normal", zoom: 1 };
export const PHONE = { width: 390, height: 844, mobile: true };
const SIZES = [
  { label: "Phone", ...PHONE },
  { label: "Tablet", width: 820, height: 1180, mobile: true },
  { label: "Laptop", ...LAPTOP },
];
const ZOOMS = [0.5, 0.67, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4];
const SCHEMES = { system: "System", light: "Light", dark: "Dark" } as const;
const NETWORKS = { normal: "Normal", slow: "Slow", offline: "Offline" } as const;

const isSize = (look: PageLook, size: { width: number; height: number }) => (look.width === size.width && look.height === size.height) || (look.width === size.height && look.height === size.width);

/** "Phone, 390 × 844, dark": what is not as usual, in few words. */
export function lookLabel(look: PageLook, fit = false): string {
  const name = fit ? "Fits the panel" : SIZES.find((size) => isSize(look, size))?.label;
  return [name, `${look.width} × ${look.height}`, look.zoom !== 1 && `${Math.round(look.zoom * 100)}%`, look.scheme !== "system" && look.scheme, look.network !== "normal" && look.network].filter(Boolean).join(", ");
}

export const looksLike = (look: PageLook, other: Partial<PageLook>) => Object.entries(other).every(([name, value]) => look[name as keyof PageLook] === value);

export function zoomedBy(zoom: number, step: number): number {
  const at = ZOOMS.findIndex((one) => one >= zoom - 0.01);
  return ZOOMS[Math.max(0, Math.min(ZOOMS.length - 1, at + step))];
}

const ROW = "flex w-full items-center gap-2 rounded-xl px-2.5 py-1.5 text-left hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] touch:min-h-11";

function Choice<Value extends string>({ name, options, value, onChange }: { name: string; options: Record<Value, string>; value: Value; onChange: (value: Value) => void }) {
  return (
    <div className="flex items-center gap-2 px-2.5 py-1">
      <span className="w-[72px] shrink-0 text-[var(--fg-muted)]">{name}</span>
      <div role="group" aria-label={name} className="nb-segmented-glass flex min-w-0 flex-1 gap-0.5 rounded-[9px] p-0.5">
        {(Object.entries(options) as Array<[Value, string]>).map(([id, label]) => (
          <button
            key={id}
            type="button"
            aria-pressed={value === id}
            onClick={() => onChange(id)}
            className={`h-6 flex-1 rounded-[7px] px-1 text-[11px] font-medium transition-colors touch:h-10 ${value === id ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"}`}
          >
            {label}
          </button>
        ))}
      </div>
    </div>
  );
}

function OwnSize({ look, onChange }: { look: PageLook; onChange: (change: Partial<PageLook>) => void }) {
  const [typed, setTyped] = useState({ width: "", height: "" });
  useEffect(() => setTyped({ width: String(look.width), height: String(look.height) }), [look.width, look.height]);
  const apply = () => {
    const [width, height] = [Number(typed.width), Number(typed.height)];
    if (width && height && (width !== look.width || height !== look.height)) onChange({ width, height });
    else setTyped({ width: String(look.width), height: String(look.height) });
  };
  const field = (side: "width" | "height") => (
    <input
      value={typed[side]}
      inputMode="numeric"
      aria-label={side === "width" ? "Width" : "Height"}
      onChange={(e) => setTyped({ ...typed, [side]: e.target.value.replace(/\D/g, "").slice(0, 4) })}
      onBlur={apply}
      onKeyDown={(e) => e.key === "Enter" && apply()}
      className="h-7 w-14 rounded-lg border border-[var(--border)] bg-[var(--bg)] text-center tabular-nums focus:border-[var(--border-strong)] focus:outline-none touch:h-11"
    />
  );
  return (
    <div className="flex items-center gap-1.5 px-2.5 py-1">
      <span className="w-[72px] shrink-0 text-[var(--fg-muted)]">Own size</span>
      {field("width")}
      <span aria-hidden="true" className="text-[var(--fg-subtle)]">×</span>
      {field("height")}
      <Tooltip label="Turn" side="bottom">
        <button type="button" onClick={() => onChange({ width: look.height, height: look.width, mobile: look.mobile })} className="nb-tool-btn ml-auto">
          <RotateCcwSquare className="h-3.5 w-3.5" />
        </button>
      </Tooltip>
    </div>
  );
}

/** The size of a page and everything else about how it is shown. */
export function SizeMenu({ look, fit, usuallyFit, onChange, onFit, onBeside, trigger, triggerClass, align = "right" }: {
  look: PageLook;
  /** The page follows the size of the panel. */
  fit?: boolean;
  /** It does so unless someone chose a size: a person's own page. */
  usuallyFit?: boolean;
  onChange: (change: Partial<PageLook>) => void;
  onFit?: (change?: Partial<PageLook>) => void;
  /** Shows the page a second time next to this one, or stops that. */
  onBeside?: { shown: boolean; toggle: () => void };
  trigger: ReactNode;
  triggerClass: string;
  align?: "left" | "right";
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const { width, height, mobile, ...inPanel } = USUAL_LOOK;
  const usual = usuallyFit ? Boolean(fit) && looksLike(look, inPanel) : !fit && looksLike(look, USUAL_LOOK);
  const zoomBy = (step: number) => onChange({ zoom: zoomedBy(look.zoom, step) });
  const size = (label: string, hint: string, chosen: boolean, choose: () => void) => (
    <button key={label} type="button" aria-pressed={chosen} onClick={choose} className={ROW}>
      <span className="flex-1 font-medium">{label}</span>
      <span className="text-[11px] tabular-nums text-[var(--fg-subtle)]">{hint}</span>
      <Check className={`h-3.5 w-3.5 text-[var(--accent)] ${chosen ? "" : "invisible"}`} />
    </button>
  );
  return (
    <div ref={wrapRef} className="relative">
      <Tooltip label="Page size" hint={lookLabel(look, fit)} side="bottom" disabled={open}>
        <button ref={triggerRef} type="button" data-on={!usual || undefined} aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen((v) => !v)} className={triggerClass}>
          {trigger}
        </button>
      </Tooltip>
      {open && (
        <div ref={menuRef} role="dialog" aria-label="Page size" className={`nb-pop nb-glass-popover absolute top-full z-50 mt-2 w-[284px] rounded-2xl p-1.5 text-[12px] text-[var(--fg)] ${align === "right" ? "right-0" : "left-0"}`}>
          {SIZES.map(({ label, ...to }) => size(label, `${to.width} × ${to.height}`, !fit && isSize(look, to), () => onChange(to)))}
          {onFit && size("Fit this panel", "Follows its size", Boolean(fit), () => onFit())}
          <OwnSize look={look} onChange={onChange} />
          <div className="mx-2.5 my-1 h-px bg-[var(--border)]" />
          <div className="flex items-center gap-1 px-2.5 py-1">
            <span className="w-[76px] shrink-0 text-[var(--fg-muted)]">Zoom</span>
            <button type="button" aria-label="Zoom out" title="Zoom out" disabled={look.zoom <= ZOOMS[0]} onClick={() => zoomBy(-1)} className="nb-tool-btn">
              <Minus className="h-3.5 w-3.5" />
            </button>
            <button type="button" title="Back to 100%" onClick={() => onChange({ zoom: 1 })} className="nb-tool-btn min-w-12 justify-center tabular-nums">
              {Math.round(look.zoom * 100)}%
            </button>
            <button type="button" aria-label="Zoom in" title="Zoom in" disabled={look.zoom >= ZOOMS[ZOOMS.length - 1]} onClick={() => zoomBy(1)} className="nb-tool-btn">
              <Plus className="h-3.5 w-3.5" />
            </button>
          </div>
          <Choice name="Colors" options={SCHEMES} value={look.scheme} onChange={(scheme) => onChange({ scheme })} />
          <Choice name="Connection" options={NETWORKS} value={look.network} onChange={(network) => onChange({ network })} />
          {(onBeside || !usual) && <div className="mx-2.5 my-1 h-px bg-[var(--border)]" />}
          {onBeside && (
            <button
              type="button"
              aria-pressed={onBeside.shown}
              onClick={() => {
                setOpen(false);
                onBeside.toggle();
              }}
              className={ROW}
            >
              <Columns2 className="h-3.5 w-3.5 text-[var(--fg-muted)]" />
              <span className="flex-1">{onBeside.shown ? "Show one size only" : "Show a second size beside it"}</span>
            </button>
          )}
          {!usual && (
            <button type="button" onClick={() => (usuallyFit && onFit ? onFit(inPanel) : onChange(USUAL_LOOK))} className={`${ROW} text-[var(--fg-muted)]`}>
              Back to usual
            </button>
          )}
        </div>
      )}
    </div>
  );
}
