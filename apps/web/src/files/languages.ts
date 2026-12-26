import { StreamLanguage, type StreamParser } from "@codemirror/language";
import type { Extension } from "@codemirror/state";

// Each language is a file of its own, fetched when the first file of that kind is opened.

const old = async (mode: Promise<StreamParser<unknown>>) => StreamLanguage.define(await mode);
const js = (options: { jsx?: boolean; typescript?: boolean }) => import("@codemirror/lang-javascript").then((m) => m.javascript(options));
const clike = () => import("@codemirror/legacy-modes/mode/clike");
const shell = () => old(import("@codemirror/legacy-modes/mode/shell").then((m) => m.shell));
const ruby = () => old(import("@codemirror/legacy-modes/mode/ruby").then((m) => m.ruby));
const toml = () => old(import("@codemirror/legacy-modes/mode/toml").then((m) => m.toml));
const settings = () => old(import("@codemirror/legacy-modes/mode/properties").then((m) => m.properties));
const docker = () => old(import("@codemirror/legacy-modes/mode/dockerfile").then((m) => m.dockerFile));

const BY_EXTENSION: [string, () => Promise<Extension>][] = [
  ["js mjs cjs jsx", () => js({ jsx: true })],
  ["ts mts cts", () => js({ typescript: true })],
  ["tsx", () => js({ jsx: true, typescript: true })],
  ["json jsonc json5 webmanifest ipynb map", () => import("@codemirror/lang-json").then((m) => m.json())],
  ["css", () => import("@codemirror/lang-css").then((m) => m.css())],
  ["scss sass", () => old(import("@codemirror/legacy-modes/mode/css").then((m) => m.sCSS))],
  ["less", () => old(import("@codemirror/legacy-modes/mode/css").then((m) => m.less))],
  ["html htm vue svelte astro", () => import("@codemirror/lang-html").then((m) => m.html())],
  ["md markdown mdx", () => import("@codemirror/lang-markdown").then((m) => m.markdown({ base: m.markdownLanguage }))],
  ["py pyi", () => import("@codemirror/lang-python").then((m) => m.python())],
  ["rs", () => import("@codemirror/lang-rust").then((m) => m.rust())],
  ["go", () => import("@codemirror/lang-go").then((m) => m.go())],
  ["java", () => import("@codemirror/lang-java").then((m) => m.java())],
  ["c h cc cpp cxx hpp hh ino", () => import("@codemirror/lang-cpp").then((m) => m.cpp())],
  ["php", () => import("@codemirror/lang-php").then((m) => m.php())],
  ["sql", () => import("@codemirror/lang-sql").then((m) => m.sql())],
  ["xml svg plist xsd xsl csproj", () => import("@codemirror/lang-xml").then((m) => m.xml())],
  ["yaml yml", () => import("@codemirror/lang-yaml").then((m) => m.yaml())],
  ["sh bash zsh fish command", shell],
  ["toml", toml],
  ["rb rake gemspec", ruby],
  ["ini conf cfg properties env editorconfig", settings],
  ["swift", () => old(import("@codemirror/legacy-modes/mode/swift").then((m) => m.swift))],
  ["kt kts", () => old(clike().then((m) => m.kotlin))],
  ["cs", () => old(clike().then((m) => m.csharp))],
  ["dart", () => old(clike().then((m) => m.dart))],
  ["scala", () => old(clike().then((m) => m.scala))],
  ["m mm", () => old(clike().then((m) => m.objectiveC))],
  ["lua", () => old(import("@codemirror/legacy-modes/mode/lua").then((m) => m.lua))],
  ["pl pm", () => old(import("@codemirror/legacy-modes/mode/perl").then((m) => m.perl))],
  ["r", () => old(import("@codemirror/legacy-modes/mode/r").then((m) => m.r))],
  ["hs", () => old(import("@codemirror/legacy-modes/mode/haskell").then((m) => m.haskell))],
  ["groovy gradle", () => old(import("@codemirror/legacy-modes/mode/groovy").then((m) => m.groovy))],
  ["ps1 psm1", () => old(import("@codemirror/legacy-modes/mode/powershell").then((m) => m.powerShell))],
  ["proto", () => old(import("@codemirror/legacy-modes/mode/protobuf").then((m) => m.protobuf))],
  ["diff patch", () => old(import("@codemirror/legacy-modes/mode/diff").then((m) => m.diff))],
];
const LOADERS = new Map(BY_EXTENSION.flatMap(([names, load]) => names.split(" ").map((name) => [name, load] as const)));
const BY_NAME: [RegExp, () => Promise<Extension>][] = [
  [/^(?:dockerfile|containerfile)/i, docker],
  [/^(?:gemfile|rakefile|podfile|brewfile|fastfile)$/i, ruby],
  [/^\.env|^\.npmrc$|^\.gitconfig$/i, settings],
  [/^\.(?:bash|zsh|profile)|^pkgbuild$/i, shell],
  [/^(?:cargo|poetry|uv)\.lock$/i, toml],
];

/** The colours and indentation of a file's language, or nothing for one that isn't known. */
export async function languageFor(name: string): Promise<Extension> {
  const load = BY_NAME.find(([pattern]) => pattern.test(name))?.[1] ?? LOADERS.get(name.split(".").pop()?.toLowerCase() ?? "");
  try {
    return (await load?.()) ?? [];
  } catch {
    return []; // Offline before this language was fetched: the text is still there, in one colour.
  }
}
