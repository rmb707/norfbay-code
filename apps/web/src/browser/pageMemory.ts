import type { BrowserObservation } from "../types";

/** What a page looked like when it was last on screen. Whoever comes back sees that until the page itself is there. */
interface Seen {
  page?: BrowserObservation;
  picture?: Blob;
  size?: { width: number; height: number };
}

const seen = new Map<string, Seen>();

export const seenOf = (id: string): Seen => seen.get(id) ?? {};
export const see = (id: string, now: Seen) => void seen.set(id, { ...seen.get(id), ...now });
export function keepOnly(ids: string[]) {
  for (const id of seen.keys()) if (!ids.includes(id)) seen.delete(id);
}
