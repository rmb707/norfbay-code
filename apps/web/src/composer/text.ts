/** Reading and editing the text in the message box, kept apart from the view so it can be tested. */

export interface ActiveToken {
  start: number;
  end: number;
  query: string;
}

function tokenBefore(text: string, caret: number, pattern: RegExp): ActiveToken | null {
  if (caret <= 0 || caret > text.length) return null;
  const match = pattern.exec(text.slice(0, caret));
  if (!match) return null;
  const query = match[1] ?? "";
  return { start: caret - query.length - 1, end: caret, query };
}

/** What is being typed after `@` or `#` at the caret. A line range such as `@file.ts:12` is already finished. */
export function activeMention(text: string, caret: number, triggers: string): (ActiveToken & { trigger: string }) | null {
  const token = tokenBefore(text, caret, new RegExp(`(?:^|[\\s([{"'])[${triggers}]([^\\s@#]*)$`));
  return token && !/:\d/.test(token.query) ? { ...token, trigger: text[token.start] } : null;
}

/** The `/command` being typed at the caret. */
export function activeSlash(text: string, caret: number): ActiveToken | null {
  return tokenBefore(text, caret, /(?:^|\s)\/([a-zA-Z0-9_-]*)$/);
}

const SECRETS: Array<[RegExp, string]> = [
  [/\bsk-(?:proj-|live-|ant-)?[A-Za-z0-9_-]{20,}\b/g, "[API key removed]"],
  [/\bgh[pousr]_[A-Za-z0-9]{24,}\b/g, "[GitHub token removed]"],
  [/\bgithub_pat_[A-Za-z0-9_]{30,}\b/g, "[GitHub token removed]"],
  [/\bAKIA[0-9A-Z]{16}\b/g, "[AWS key removed]"],
  [/\bAIza[0-9A-Za-z_-]{35}\b/g, "[Google key removed]"],
  [/\bxox[baprs]-[A-Za-z0-9-]{16,}\b/g, "[Slack token removed]"],
  [
    /-----BEGIN (?:[A-Z]+ )*PRIVATE KEY-----(?:[\s\S]*?-----END (?:[A-Z]+ )*PRIVATE KEY-----|[\s\S]*$)/g,
    "[Private key removed]",
  ],
];

export function redactSecrets(text: string): string {
  return SECRETS.reduce((out, [pattern, label]) => out.replace(pattern, label), text);
}

export function hasSecret(text: string): boolean {
  return SECRETS.some(([pattern]) => text.search(pattern) !== -1);
}
