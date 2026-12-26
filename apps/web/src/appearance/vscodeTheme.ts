import { contrast, hex, mix, readHex, type OwnTheme, type Rgb } from "./colours";

/** The scopes that stand for a kind of code, the closest one first. */
const SCOPES: Record<string, string[]> = {
  "--syn-kw": ["keyword.control", "keyword", "storage.type", "storage"],
  "--syn-str": ["string.quoted", "string"],
  "--syn-num": ["constant.numeric", "constant.language", "constant"],
  "--syn-com": ["comment.line", "comment"],
  "--syn-type": ["entity.name.type", "entity.name.class", "support.type", "support.class"],
  "--syn-fn": ["entity.name.function", "support.function"],
  "--syn-attr": ["entity.other.attribute-name", "variable.other.property", "entity.name.tag"],
};

/** VS Code allows comments and a comma after the last entry. */
function plainJson(source: string): string {
  return source
    .replace(/^\uFEFF/, "")
    .replace(/("(?:\\.|[^"\\])*")|\/\/[^\n]*|\/\*[\s\S]*?\*\//g, (_, text?: string) => text ?? "")
    .replace(/("(?:\\.|[^"\\])*")|,(?=\s*[}\]])/g, (_, text?: string) => text ?? "");
}

function codeColours(rules: unknown, under: Rgb): Record<string, string> {
  if (!Array.isArray(rules)) return {};
  const known = new Map<string, string>();
  for (const rule of rules as Array<{ scope?: unknown; settings?: { foreground?: unknown } }>) {
    const colour = readHex(rule?.settings?.foreground, under);
    if (!colour) continue;
    const scopes = typeof rule.scope === "string" ? rule.scope.split(",") : Array.isArray(rule.scope) ? rule.scope : [];
    // As in VS Code, a later rule for the same scope wins.
    for (const scope of scopes) if (typeof scope === "string") known.set(scope.trim(), hex(colour));
  }
  return Object.fromEntries(Object.entries(SCOPES).flatMap(([name, scopes]) => {
    // `string` also colours `string.quoted`, so the parents count when a scope has no rule of its own.
    const found = scopes.map((scope) => known.get(scope)).find(Boolean);
    return found ? [[name, found]] : [];
  }));
}

/** Makes a theme of a VS Code colour theme file. The error says what to do. */
export function importVsCodeTheme(source: string, fileName: string): Omit<OwnTheme, "id"> {
  let file: Record<string, unknown>;
  try {
    file = JSON.parse(plainJson(source)) as Record<string, unknown>;
  } catch {
    throw new Error(`${fileName} is not a VS Code color theme. Those are JSON files, usually named “…-color-theme.json”.`);
  }
  const colours = (typeof file?.colors === "object" && file.colors ? file.colors : {}) as Record<string, unknown>;
  const background = readHex(colours["editor.background"]);
  if (!background) {
    throw new Error(
      typeof file?.include === "string"
        ? `${fileName} builds on another file, ${file.include}. In VS Code, run “Developer: Generate Color Theme From Current Settings” and import what it writes.`
        : `${fileName} has no “editor.background” color, so there is nothing to start from. Choose a VS Code color theme file.`,
    );
  }
  const first = (under: Rgb, ...keys: string[]) => keys.map((key) => readHex(colours[key], under)).find(Boolean) ?? null;
  const text = first(background, "editor.foreground", "foreground") ?? (contrast(background, [255, 255, 255]) > contrast(background, [0, 0, 0]) ? [240, 240, 240] : [20, 20, 20]);
  // Some themes have a border or button that can't be told from the background.
  const accent = ["textLink.foreground", "button.background", "focusBorder", "activityBarBadge.background", "progressBar.background"]
    .map((key) => readHex(colours[key], background))
    .find((colour) => colour && contrast(colour, background) >= 1.8);
  const named = [file.displayName, file.name].find((name) => typeof name === "string" && name.trim()) as string | undefined;
  return {
    name: (named ?? fileName.replace(/(-color-theme)?\.jsonc?$/i, "").replace(/[-_]+/g, " ")).trim().slice(0, 40) || "VS Code theme",
    background: hex(background),
    text: hex(text as Rgb),
    accent: hex(accent ?? (text as Rgb)),
    sidebar: hex(first(background, "sideBar.background", "activityBar.background") ?? mix(background, text as Rgb, 0.035)),
    code: codeColours(file.tokenColors, background),
  };
}
