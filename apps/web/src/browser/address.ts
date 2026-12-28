/** What a new page opens on. Shown as an empty address. */
export const BLANK_PAGE = "about:blank";

const SEARCH = "https://www.google.com/search?q=";
/** Where a search for this text goes. */
export const searchUrl = (text: string) => SEARCH + encodeURIComponent(text.trim());

/** "example.com" means https, a local address means http, and what is no address is searched for. A password never is. */
export function toUrl(typed: string): string {
  const text = typed.trim();
  if (!text || /^([a-z][a-z0-9+.-]*:\/\/|about:|data:)/i.test(text)) return text;
  if (/\s/.test(text)) return searchUrl(text);
  const place = text.replace(/^[^/?#@:]+:[^/?#]*@/, ""); // without the name and password that can be before it
  const local = /^(localhost|127\.|10\.|192\.168\.|100\.|\[::1\])/i.test(place) || /^[^/.]+:\d+/.test(place);
  const named = /^[^/?#@]+\.[^\d\s/?#.:][^\s/?#.:]+\.?(:\d+)?([/?#]|$)/.test(place) || /^\d+(\.\d+){3}(:\d+)?([/?#]|$)/.test(place) || /^[^/?#]+\/$/.test(place);
  const hasPassword = /^[^/?#@:]+:.*@/.test(text);
  if (!local && !named && !hasPassword) return searchUrl(text);
  return `${local ? "http" : "https"}://${text}`;
}

/** As anyone may see it, without the name and password that can be in it. */
export function withoutPassword(url: string): string {
  if (!URL.canParse(url)) return url;
  const bare = new URL(url);
  if (!bare.username && !bare.password) return url;
  bare.username = bare.password = "";
  return bare.href;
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
