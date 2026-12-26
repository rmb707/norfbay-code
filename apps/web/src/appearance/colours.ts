export type Rgb = [number, number, number];

/** Colours someone chose. Everything else is worked out from these. */
export interface OwnTheme {
  id: string;
  name: string;
  background: string;
  text: string;
  accent: string;
  sidebar: string;
  /** The colours of code from an imported theme, by variable. */
  code?: Record<string, string>;
}

/** WCAG AA for normal text. */
export const READABLE = 4.5;
const WHITE: Rgb = [255, 255, 255];
const BLACK: Rgb = [0, 0, 0];

/** `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`, laid over `under` where it lets that through. */
export function readHex(text: unknown, under: Rgb = BLACK): Rgb | null {
  if (typeof text !== "string" || !/^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(text.trim())) return null;
  const digits = text.trim().slice(1);
  const full = digits.length <= 4 ? digits.replace(/./g, "$&$&") : digits;
  const [r, g, b, a = 255] = full.match(/../g)!.map((pair) => Number.parseInt(pair, 16));
  return mix(under, [r, g, b], a / 255);
}

export const hex = (colour: Rgb) => `#${colour.map((part) => Math.round(part).toString(16).padStart(2, "0")).join("")}`;
export const mix = (from: Rgb, to: Rgb, share: number) => from.map((part, i) => part + (to[i] - part) * share) as Rgb;
const see = (colour: Rgb, share: number) => `rgba(${colour.map(Math.round).join(", ")}, ${share})`;

function luminance(colour: Rgb): number {
  const [r, g, b] = colour.map((part) => (part / 255 <= 0.04045 ? part / 255 / 12.92 : ((part / 255 + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrast(a: Rgb, b: Rgb): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}

const worst = (colour: Rgb, surfaces: Rgb[]) => Math.min(...surfaces.map((surface) => contrast(colour, surface)));
const inkOn = (...surfaces: Rgb[]) => (worst(WHITE, surfaces) >= worst(BLACK, surfaces) ? WHITE : BLACK);

/** The colour itself where it can be read, or the nearest lighter or darker one that can. */
export function readable(colour: Rgb, surfaces: Rgb[]): Rgb {
  const ink = inkOn(...surfaces);
  for (let share = 0; share < 1; share += 0.04) {
    const candidate = mix(colour, ink, share);
    if (worst(candidate, surfaces) >= READABLE) return candidate;
  }
  return ink;
}

export const isLight = (theme: Pick<OwnTheme, "background">) => inkOn(readHex(theme.background) ?? BLACK) === BLACK;

export function accentVariables(accent: Rgb, surfaces: Rgb[], light: boolean): Record<string, string> {
  // Also as text on its own soft tint, which selected rows have.
  const shown = readable(accent, [...surfaces, ...surfaces.map((surface) => mix(surface, accent, 0.15))]);
  return {
    "--accent": hex(shown),
    "--accent-fg": hex(inkOn(shown)),
    "--accent-soft": see(shown, light ? 0.11 : 0.15),
    "--accent-glow": see(shown, light ? 0.22 : 0.3),
  };
}

/** Every variable of a theme. `standard` gives those of the built-in theme it stands on. */
export function themeVariables(theme: OwnTheme, standard: (name: string) => Rgb | null): Record<string, string> {
  const light = isLight(theme);
  const bg = readHex(theme.background) ?? (light ? WHITE : BLACK);
  const chosen = readHex(theme.text) ?? inkOn(bg);
  const sidebar = readHex(theme.sidebar) ?? mix(bg, chosen, 0.035);
  const surface = mix(bg, chosen, light ? 0.03 : 0.05);
  const elevated = light ? mix(bg, WHITE, 0.6) : mix(bg, chosen, 0.085);
  const message = mix(bg, chosen, light ? 0.06 : 0.08);
  const code = light ? mix(bg, chosen, 0.03) : mix(bg, BLACK, 0.18);
  // The last one is a pressed row, the furthest any background goes towards the text.
  const surfaces = [bg, sidebar, surface, elevated, message, mix(light ? sidebar : elevated, chosen, 0.095)];
  const fg = readable(chosen, surfaces);
  const quiet = (share: number) => hex(readable(mix(fg, bg, share), surfaces));

  const status = Object.fromEntries(["--success", "--warning", "--danger", "--status-input"].flatMap((name) => {
    const colour = standard(name);
    return colour ? [[name, hex(readable(colour, surfaces))]] : [];
  }));
  const syntax = Object.fromEntries(["--syn-kw", "--syn-str", "--syn-num", "--syn-com", "--syn-type", "--syn-fn", "--syn-attr"].flatMap((name) => {
    const colour = readHex(theme.code?.[name]) ?? standard(name);
    return colour ? [[name, hex(readable(colour, [code, surface]))]] : [];
  }));
  return {
    "--bg": hex(bg),
    "--sidebar": hex(sidebar),
    "--surface": hex(surface),
    "--surface-modal": hex(light ? bg : surface),
    "--surface-elevated": hex(elevated),
    "--surface-hover": see(fg, 0.055),
    "--surface-active": see(fg, 0.095),
    "--message-surface": hex(message),
    "--code-bg": hex(code),
    "--border": see(fg, light ? 0.1 : 0.08),
    "--border-strong": see(fg, light ? 0.18 : 0.155),
    "--fg": hex(fg),
    "--fg-muted": quiet(0.22),
    "--fg-subtle": quiet(0.36),
    ...accentVariables(readHex(theme.accent) ?? fg, surfaces, light),
    ...status,
    "--danger-fg": hex(inkOn(readHex(status["--danger"]) ?? BLACK)),
    "--status-input-fg": hex(inkOn(readHex(status["--status-input"]) ?? BLACK)),
    ...syntax,
    "--glass-surface": see(light ? bg : surface, light ? 0.96 : 0.86),
    "--glass-toolbar": see(bg, light ? 0.92 : 0.84),
    "--glass-popover": see(light ? elevated : mix(surface, elevated, 0.4), light ? 0.98 : 0.96),
    "--glass-rim": see(fg, light ? 0.12 : 0.15),
    ...(light && {
      "--glass-card": hex(elevated),
      "--glass-card-hover": hex(elevated),
      "--glass-segmented-active": hex(elevated),
      "--inspector-well": hex(surface),
    }),
  };
}
