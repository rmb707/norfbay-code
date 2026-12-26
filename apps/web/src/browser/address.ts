/** What a new page opens on. Shown as an empty address. */
export const BLANK_PAGE = "about:blank";

/** "example.com" means https, a local address means http. */
export function toUrl(typed: string): string {
  const text = typed.trim();
  if (!text || /^([a-z][a-z0-9+.-]*:\/\/|about:|data:)/i.test(text)) return text;
  const local = /^(localhost|127\.|10\.|192\.168\.|100\.|\[::1\])/i.test(text) || /^[^/.]+:\d+/.test(text);
  return `${local ? "http" : "https"}://${text}`;
}

export const shown = (url?: string) => (url && url !== BLANK_PAGE ? url : "");
export const sameSite = (a: string, b: string) => URL.canParse(a) && URL.canParse(b) && new URL(a).origin === new URL(b).origin;

/** What the address box shows until you click it: "example.com/docs" for "https://www.example.com/docs/". */
export const shortAddress = (url: string) => url.replace(/^https:\/\/(www\.)?/, "").replace(/\/$/, "");

/** A server on the computer that NB Code runs on, such as the one a project starts to try it out. NB Code itself isn't one. */
export function isDevServer(url: string): boolean {
  if (!URL.canParse(url)) return false;
  const { host, hostname } = new URL(url);
  return /^(localhost|127\.0\.0\.1|\[::1\]|.+\.localhost)$/.test(hostname) && host !== globalThis.location?.host;
}
