// Small syntax colouring for code in the conversation and the diff view.

export interface Token {
  text: string;
  color?: string;
}

const MAX_CHARS = 25_000;

const KEYWORDS = new Set(
  (
    "pub fn struct enum impl trait type use mod let mut const static async await return match if else for while loop in as ref move " +
    "where unsafe extern crate self Self super true false None Some Ok Err import export from default function class interface extends " +
    "implements new try catch finally throw switch case break continue var null undefined def lambda with yield pass raise except elif " +
    "and or not is SELECT FROM WHERE INSERT INTO UPDATE DELETE CREATE TABLE INDEX JOIN ON AND OR NOT NULL SET VALUES ORDER GROUP BY LIMIT " +
    "func package go defer chan range map then fi do done esac local end nil val public private protected void int bool string"
  ).split(" "),
);

const C_COMMENT = String.raw`\/\/.*|\/\*[\s\S]*?(?:\*\/|$)`;
const HASH_COMMENT = String.raw`(?<!\S)#.*`;
const QUOTED = String.raw`"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'`;
const TEMPLATE = "`(?:\\\\[\\s\\S]|[^`\\\\])*`";
const REST = String.raw`(?<attr>@[A-Za-z_]\w*|#!?\[[^\]\n]*\])|(?<num>\b(?:0x[\da-fA-F_]+|\d[\d_]*(?:\.\d+)?)\b)|(?<word>[A-Za-z_$][\w$]*)`;

const grammar = (comment: string, string: string, rest = REST) => new RegExp(`(?<com>${comment})|(?<str>${string})|${rest}`, "g");

const C = grammar(C_COMMENT, `${QUOTED}|${TEMPLATE}`);
// In Rust a single quote also marks a lifetime: only 'x' is a character.
const RUST = grammar(C_COMMENT, String.raw`"(?:\\[\s\S]|[^"\\])*"|'(?:\\[^'\n]+|[^'\\\n])'`);
const HASH = grammar(HASH_COMMENT, `"""[\\s\\S]*?(?:"""|$)|'''[\\s\\S]*?(?:'''|$)|${QUOTED}`);
const DASH = grammar(String.raw`--.*|\/\*[\s\S]*?(?:\*\/|$)`, QUOTED);
const MARKUP = grammar(String.raw`<!--[\s\S]*?(?:-->|$)`, `(?<==)(?:${QUOTED})`, String.raw`(?<tag><\/?[\w:.-]+|\/?>)|(?<attr>[\w:@.-]+(?==["'{]))`);
const CSS = grammar(String.raw`\/\*[\s\S]*?(?:\*\/|$)`, QUOTED, String.raw`(?<attr>@[\w-]+|--[\w-]+|[\w-]+(?=\s*:\s))|(?<num>#[\da-fA-F]{3,8}\b|\b\d+(?:\.\d+)?(?:%|[a-z]{1,4}\b)?)`);

const GRAMMARS: [RegExp, string][] = [
  [C, "js jsx mjs cjs ts tsx mts cts javascript typescript java c h cpp c++ hpp cc cs csharp go golang swift kt kotlin php scala dart json jsonc json5 graphql proto zig groovy objc"],
  [RUST, "rs rust"],
  [HASH, "py python sh bash zsh shell fish console terminal yaml yml toml rb ruby dockerfile makefile make conf ini env perl pl r ex elixir nix tf hcl powershell ps1 cmake"],
  [DASH, "sql lua hs haskell elm"],
  [MARKUP, "html htm xml vue svelte svg"],
  [CSS, "css scss less"],
];
const BY_LANGUAGE = new Map(GRAMMARS.flatMap(([pattern, names]) => names.split(" ").map((name) => [name, pattern] as const)));

/** Splits code into coloured pieces. Plain text, unknown languages and very long code stay as they are. */
export function highlight(code: string, lang: string, longest = MAX_CHARS): Token[] {
  const pattern = BY_LANGUAGE.get(lang.toLowerCase());
  if (!pattern || code.length > longest) return [{ text: code }];
  const out: Token[] = [];
  let last = 0;
  for (const match of code.matchAll(pattern)) {
    const { com, str, attr, num, tag, word } = match.groups!;
    const end = match.index + match[0].length;
    let color: string | undefined;
    if (com) color = "var(--syn-com)";
    else if (str) color = /^\s*:/.test(code.slice(end, end + 4)) ? "var(--syn-type)" : "var(--syn-str)";
    else if (attr) color = "var(--syn-attr)";
    else if (num) color = "var(--syn-num)";
    else if (tag) color = "var(--syn-kw)";
    else if (KEYWORDS.has(word) || (pattern === DASH && KEYWORDS.has(word.toUpperCase()))) color = "var(--syn-kw)";
    else if (code[end] === "(" || code.startsWith("!(", end)) color = "var(--syn-fn)";
    else if (/^[A-Z]/.test(word)) color = "var(--syn-type)";
    if (!color) continue;
    if (match.index > last) out.push({ text: code.slice(last, match.index) });
    out.push({ text: match[0], color });
    last = end;
  }
  if (last < code.length) out.push({ text: code.slice(last) });
  return out;
}

/** The same pieces, line by line. */
export function tokenLines(tokens: Token[]): Token[][] {
  const lines: Token[][] = [[]];
  for (const { text, color } of tokens) {
    text.split("\n").forEach((part, i) => {
      if (i > 0) lines.push([]);
      if (part) lines.at(-1)!.push({ text: part, color });
    });
  }
  return lines;
}
