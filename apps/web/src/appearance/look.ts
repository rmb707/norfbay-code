import { useSyncExternalStore } from "react";
import type { ThemeId } from "../types";
import { accentVariables, isLight, readHex, themeVariables, type OwnTheme, type Rgb } from "./colours";

/** How NB Code looks on this device, beside the theme and the zoom. */
export interface Look {
  /** Null for the theme's own. */
  accent: string | null;
  /** The size of messages and the message box, 1 for the standard one. */
  text: number;
  compact: boolean;
  codeFont: string;
  own: OwnTheme[];
}

const SAVED = "nb-code-look";
/** What `theme.js` puts on the page before anything is drawn. */
const DRAWN = "nb-code-look-drawn";
const STANDARD: Look = { accent: null, text: 1, compact: false, codeFont: "", own: [] };
const root = document.documentElement;
const dark = window.matchMedia("(prefers-color-scheme: dark)");

function saved(): Look {
  try {
    return { ...STANDARD, ...(JSON.parse(localStorage.getItem(SAVED) ?? "{}") as Partial<Look>) };
  } catch {
    return STANDARD;
  }
}

let look = saved();
let theme: ThemeId | null = null;
const listeners = new Set<() => void>();

export const ownTheme = (id: ThemeId) => look.own.find((own) => `own:${own.id}` === id);
export const useLook = () => useSyncExternalStore((tell) => {
  listeners.add(tell);
  return () => void listeners.delete(tell);
}, () => look);

export function changeLook(patch: Partial<Look>) {
  look = { ...look, ...patch };
  try {
    localStorage.setItem(SAVED, JSON.stringify(look));
  } catch {
    // Full or blocked storage: it lasts until the page is closed.
  }
  draw();
  listeners.forEach((tell) => tell());
}

/** Shows a theme now, and again when the system goes light or dark. */
export function showTheme(next: ThemeId): () => void {
  theme = next;
  draw();
  dark.addEventListener("change", draw);
  return () => dark.removeEventListener("change", draw);
}

// Split views are documents of their own, and the app may be open twice.
window.addEventListener("storage", (e) => {
  if (e.key !== SAVED) return;
  look = saved();
  draw();
  listeners.forEach((tell) => tell());
});

/** The variables on the page now. `theme.js` placed those of the last time. */
let placed: string[] = [];
try {
  const { colours, rest } = JSON.parse(localStorage.getItem(DRAWN) ?? "{}") as Record<string, Record<string, string> | undefined>;
  placed = Object.keys({ ...colours, ...rest });
} catch {
  // Then it placed nothing.
}

function draw() {
  if (!theme) return;
  const own = ownTheme(theme);
  const base = own ? (isLight(own) ? "light" : "obsidian") : theme === "system" ? (dark.matches ? "obsidian" : "light") : theme.startsWith("own:") ? "obsidian" : theme;
  for (const name of placed) root.style.removeProperty(name);
  root.dataset.theme = base;
  const styles = getComputedStyle(root);
  const standard = (name: string) => readHex(styles.getPropertyValue(name).trim());

  const accent = readHex(look.accent);
  const surfaces = ["--bg", "--sidebar", "--surface", "--surface-elevated", "--message-surface"].map(standard).filter((colour): colour is Rgb => !!colour);
  const colours = own ? themeVariables(own, standard) : accent ? accentVariables(accent, surfaces, base === "light") : {};
  const font = look.codeFont.replace(/["\\;{}]/g, "").trim();
  const rest: Record<string, string> = {
    ...(look.text !== 1 && { "--nb-reading": String(look.text) }),
    ...(look.compact && { "--spacing": "0.225rem" }),
    ...(font && { "--nb-code-font": `"${font}"`, "--font-mono": `"${font}", ui-monospace, Menlo, monospace` }),
  };
  const all = { ...colours, ...rest };
  placed = Object.keys(all);
  for (const [name, value] of Object.entries(all)) root.style.setProperty(name, value);
  // A phone colours its own bars to match.
  document.querySelector('meta[name="theme-color"]')!.setAttribute("content", getComputedStyle(root).getPropertyValue("--bg").trim());
  try {
    localStorage.setItem(DRAWN, JSON.stringify({ theme, base, colours, rest }));
  } catch {
    // The next start draws the standard colours first.
  }
}
