import { useState } from "react";
import { Check } from "lucide-react";
import { Segmented, SettingsGroup, SettingsRow } from "../components/SettingsRows";
import type { ThemeId } from "../types";
import { changeLook, ownTheme, useLook } from "./look";

const ACCENTS: ReadonlyArray<readonly [name: string, colour: string]> = [
  ["Blue", "#649fff"], ["Teal", "#2dc7bb"], ["Green", "#4cc38a"], ["Amber", "#f0a92e"], ["Orange", "#f5814f"], ["Pink", "#f277b4"], ["Violet", "#a58bfb"],
];
const SIZES = [[0.92, "Small"], [1, "Standard"], [1.12, "Large"], [1.25, "Larger"]] as const;
const FONTS = [
  "SF Mono", "Menlo", "Monaco", "JetBrains Mono", "Fira Code", "Cascadia Code", "Consolas", "IBM Plex Mono", "Geist Mono", "Source Code Pro",
  "Hack", "Iosevka", "Berkeley Mono", "Commit Mono", "Ubuntu Mono", "DejaVu Sans Mono", "Liberation Mono", "Courier New",
];
const OTHER = "other";

/** A font that isn't there is as wide as the one that takes its place. */
function isInstalled(font: string): boolean {
  const pen = document.createElement("canvas").getContext("2d");
  if (!pen) return false;
  const width = (family: string) => {
    pen.font = `72px ${family}`;
    return pen.measureText("mmmmllliii01{}").width;
  };
  return width(`"${font}", serif`) !== width("serif");
}

export function AppearanceSettings({ theme }: { theme: ThemeId }) {
  const look = useLook();
  const [fonts] = useState(() => FONTS.filter(isInstalled));
  const [naming, setNaming] = useState(false);
  const isOther = naming || (look.codeFont !== "" && !fonts.includes(look.codeFont));
  // Bigger than what it shows, so that a finger hits it.
  const hit = "grid size-7 place-items-center rounded-full touch:size-11";
  const dot = "grid size-5 place-items-center rounded-full border border-black/15";
  const picked = "ring-2 ring-[var(--fg)] ring-offset-2 ring-offset-[var(--surface-elevated)]";
  const isOwnAccent = look.accent !== null && !ACCENTS.some(([, colour]) => colour === look.accent);

  return (
    <SettingsGroup title="Text and color">
      {/* A theme of your own has its accent among its other colours. */}
      {!ownTheme(theme) && (
        <div data-setting="Accent" className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1.5 px-3.5 py-2">
          <div>
            <div className="text-[12.5px] text-[var(--fg)]">Accent</div>
            <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">Buttons, links and what is selected</div>
          </div>
          <div role="radiogroup" aria-label="Accent" className="flex flex-wrap items-center gap-0.5">
            <button type="button" role="radio" aria-checked={look.accent === null} onClick={() => changeLook({ accent: null })} className={`mr-1 rounded-lg px-2 py-1 text-[11px] font-medium ${look.accent === null ? "bg-[var(--surface-active)] text-[var(--fg)]" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"}`}>
              From the theme
            </button>
            {ACCENTS.map(([name, colour]) => (
              <button key={name} type="button" role="radio" aria-checked={look.accent === colour} aria-label={name} title={name} onClick={() => changeLook({ accent: colour })} className={hit}>
                <span style={{ background: colour }} className={`${dot} ${look.accent === colour ? picked : ""}`}>
                  {look.accent === colour && <Check size={11} aria-hidden className="text-black" />}
                </span>
              </button>
            ))}
            <label title="Another color" className={`${hit} relative cursor-pointer focus-within:ring-2 focus-within:ring-[var(--accent)]`}>
              <span style={{ background: isOwnAccent ? look.accent! : "conic-gradient(from 90deg, #f5814f, #f0a92e, #4cc38a, #649fff, #a58bfb, #f277b4, #f5814f)" }} className={`${dot} ${isOwnAccent ? picked : ""}`} />
              <input type="color" aria-label="Another accent color" value={look.accent ?? "#649fff"} onChange={(e) => changeLook({ accent: e.target.value })} className="absolute inset-0 size-full cursor-pointer opacity-0" />
            </label>
          </div>
        </div>
      )}
      <SettingsRow label="Text size" hint="Messages and the message box">
        <Segmented label="Text size" value={look.text} options={SIZES} onChange={(text) => changeLook({ text })} />
      </SettingsRow>
      <SettingsRow label="Density" hint="How much room there is around things">
        <Segmented label="Density" value={look.compact ? "compact" : "standard"} options={[["standard", "Standard"], ["compact", "Compact"]]} onChange={(density) => changeLook({ compact: density === "compact" })} />
      </SettingsRow>
      <SettingsRow label="Code font" hint={isOther ? <FontSample font={look.codeFont} /> : "Code, changes and the terminal"}>
        <div className="flex flex-wrap items-center justify-end gap-2">
          <select
            aria-label="Code font"
            value={isOther ? OTHER : look.codeFont}
            onChange={(e) => {
              setNaming(e.target.value === OTHER);
              if (e.target.value !== OTHER) changeLook({ codeFont: e.target.value });
            }}
            className="h-8 max-w-44 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]"
          >
            <option value="">Standard</option>
            {fonts.map((font) => <option key={font} value={font}>{font}</option>)}
            <option value={OTHER}>Another one…</option>
          </select>
          {isOther && (
            <input
              aria-label="Name of the font"
              placeholder="Name of the font"
              autoFocus={naming}
              defaultValue={look.codeFont}
              onBlur={(e) => changeLook({ codeFont: e.target.value.trim() })}
              onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
              className="h-8 w-36 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]"
            />
          )}
        </div>
      </SettingsRow>
    </SettingsGroup>
  );
}

function FontSample({ font }: { font: string }) {
  if (!font) return "As it is written in your list of fonts";
  if (!isInstalled(font)) return `“${font}” isn’t installed on this device, so the standard font is shown`;
  return <code>const sample = [0, 1] =&gt; true;</code>;
}
