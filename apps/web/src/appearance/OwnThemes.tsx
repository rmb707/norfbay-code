import { useRef, useState } from "react";
import { errorText } from "../api";
import { ConfirmButton } from "../components/SettingsRows";
import type { ThemeId } from "../types";
import { QUIET, SECONDARY } from "../usage/UsageSection";
import { contrast, hex, isLight, READABLE, readHex, type OwnTheme } from "./colours";
import { changeLook, ownTheme, useLook } from "./look";
import { importVsCodeTheme } from "./vscodeTheme";

const PARTS = [["background", "Background"], ["sidebar", "Sidebar"], ["text", "Text"], ["accent", "Accent"]] as const;

/** Under the themes: one of your own, made here or brought from VS Code. */
export function OwnThemes({ theme, onSelectTheme }: { theme: ThemeId; onSelectTheme: (theme: ThemeId) => void }) {
  const look = useLook();
  const own = ownTheme(theme);
  const picker = useRef<HTMLInputElement>(null);
  const [error, setError] = useState("");

  const add = (made: Omit<OwnTheme, "id">) => {
    const id = crypto.randomUUID().slice(0, 8);
    changeLook({ own: [...look.own, { ...made, id }] });
    onSelectTheme(`own:${id}`);
    setError("");
  };
  const make = () => {
    const styles = getComputedStyle(document.documentElement);
    const now = (name: string) => hex(readHex(styles.getPropertyValue(name).trim()) ?? [128, 128, 128]);
    add({ name: `My theme${look.own.length ? ` ${look.own.length + 1}` : ""}`, background: now("--bg"), sidebar: now("--sidebar"), text: now("--fg"), accent: now("--accent") });
  };
  const bring = async (file: File | undefined) => {
    if (!file) return;
    try {
      add(importVsCodeTheme(await file.text(), file.name));
    } catch (e) {
      setError(errorText(e));
    }
  };
  const change = (patch: Partial<OwnTheme>) => own && changeLook({ own: look.own.map((one) => (one === own ? { ...own, ...patch } : one)) });

  return (
    <div data-setting="Your own colors" className="mt-3 space-y-3">
      <div className="flex flex-wrap gap-2">
        <button type="button" onClick={make} className={SECONDARY}>{own ? "Copy this theme" : "Make your own"}</button>
        <button type="button" onClick={() => picker.current?.click()} className={SECONDARY}>Import a VS Code theme</button>
        <input ref={picker} type="file" accept=".json,.jsonc,application/json" aria-label="VS Code theme file" className="hidden"
          onChange={(e) => {
            void bring(e.target.files?.[0]);
            // So that the same file can be chosen again.
            e.target.value = "";
          }}
        />
      </div>
      {error && <p role="alert" className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] break-words text-[var(--danger)]">{error}</p>}
      {own && (
        <div className="rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/70 px-3.5 py-3">
          <div className="flex flex-wrap items-center gap-2">
            <input
              key={own.id}
              aria-label="Name of the theme"
              defaultValue={own.name}
              maxLength={40}
              onChange={(e) => e.target.value.trim() && change({ name: e.target.value.trim() })}
              className="h-8 min-w-0 flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]"
            />
            <ConfirmButton
              label={`Delete ${own.name}`}
              question="Delete this theme?"
              confirm="Delete"
              className={QUIET}
              onConfirm={() => {
                onSelectTheme("system");
                changeLook({ own: look.own.filter((one) => one !== own) });
              }}
            >
              Delete
            </ConfirmButton>
          </div>
          <div className="mt-3 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-4">
            {PARTS.map(([part, label]) => <Colour key={`${own.id}-${part}`} label={label} value={own[part]} onChange={(value) => change({ [part]: value })} />)}
          </div>
          <Contrast own={own} />
        </div>
      )}
    </div>
  );
}

function Colour({ label, value, onChange }: { label: string; value: string; onChange: (value: string) => void }) {
  const [typed, setTyped] = useState<string | null>(null);
  return (
    <div className="min-w-0 text-[11px] text-[var(--fg-muted)]">
      {label}
      <div className="mt-1 flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] pl-1.5 focus-within:border-[var(--accent)]">
        <input type="color" aria-label={label} value={value} onChange={(e) => onChange(e.target.value)} className="size-5 shrink-0 cursor-pointer rounded border-0 bg-transparent p-0" />
        <input
          aria-label={`${label} as a code`}
          spellCheck={false}
          value={typed ?? value}
          aria-invalid={typed !== null && !readHex(typed)}
          onChange={(e) => {
            setTyped(e.target.value);
            const colour = readHex(e.target.value);
            if (colour) onChange(hex(colour));
          }}
          onBlur={() => setTyped(null)}
          className="h-7 w-full min-w-0 bg-transparent font-mono text-[11px] text-[var(--fg)] outline-none aria-invalid:text-[var(--danger)]"
        />
      </div>
    </div>
  );
}

/** Colours too close to the background are shown lighter or darker than chosen, and this says so. */
function Contrast({ own }: { own: OwnTheme }) {
  const background = readHex(own.background)!;
  const faint = ([["text", own.text], ["accent", own.accent]] as const).flatMap(([name, colour]) => {
    const ratio = contrast(readHex(colour)!, background);
    return ratio < READABLE ? [`${name} (contrast ${ratio.toFixed(1)}, needs ${READABLE})`] : [];
  });
  return (
    <p role="status" className={`mt-3 text-[11px] leading-relaxed ${faint.length ? "text-[var(--warning)]" : "text-[var(--fg-subtle)]"}`}>
      {faint.length ? `Too close to the background: ${faint.join(" and ")}. NB Code shows ${faint.length > 1 ? "them" : "it"} ${isLight(own) ? "darker" : "lighter"}.` : "Everything can be read well. The other colors follow from these."}
    </p>
  );
}
