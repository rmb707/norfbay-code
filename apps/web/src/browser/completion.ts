import type { Place } from "../types";

/** Unlike what is shown, without a word on whether it is encrypted: nobody types that. */
const plain = (url: string) => url.replace(/^https?:\/\/(www\.)?/, "").replace(/\/$/, "");

/** The rest of an address someone began to type, as any browser fills it in, and where it leads. */
export function completion(typed: string, places: Place[]): { rest: string; url: string } | null {
  const begins = typed.toLowerCase();
  if (!begins || /\s/.test(begins)) return null;
  for (const { url, visits } of places) {
    const short = plain(url);
    const site = short.split("/")[0];
    // First the site, and only then one of its pages.
    if (site.startsWith(begins) && site !== begins) return { rest: site.slice(begins.length), url: new URL(url).origin };
    if (visits > 0 && short.length > begins.length && short.toLowerCase().startsWith(begins)) return { rest: short.slice(begins.length), url };
  }
  return null;
}
