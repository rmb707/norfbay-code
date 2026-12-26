import { draftItems } from "../composer/draftItems";

/** A part of a page, in its own pixels. */
export interface Area {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** What was pointed at: one thing, or whatever a box holds. */
export type Spot = { at: { x: number; y: number } } | { box: Area };

/** What the page says about something (`browser_page.js`). */
export interface Pointed {
  selector: string;
  /** "button#buy", as a developer would call it. */
  name: string;
  role: string;
  label: string;
  text: string;
  html: string;
  styles: Record<string, string>;
  place: Area;
  /** What is in a box, and where the box is from the corner of the element that holds it all. */
  parts?: string[];
  shift?: { x: number; y: number };
  url: string;
  title: string;
}

/** Where in the project something was written. */
export interface Origin {
  components: string[];
  file: string | null;
  line: number | null;
  in_project: boolean;
}

/** A remark on something on a page, which goes out with the next message. */
export interface PageNote extends Pointed {
  id: string;
  /** What the person wrote. */
  note: string;
  view: { width: number; height: number };
  /** These two take a moment longer, so a note can be there without them. */
  picture?: { path: string; preview_url: string };
  origin?: Origin;
}

const items = draftItems<PageNote>("nb-page-notes:v1");

export const usePageNotes = items.use;
export const pageNotesOf = items.of;
export const setPageNotes = items.set;
export const removePageNote = items.remove;
export const updatePageNote = items.update;
export const addPageNote = (draft: string, note: PageNote) => items.change(draft, (all) => [...all, note]);

const withoutPlace = (url: string) => url.split("#")[0];
export const samePage = (a: string, b: string) => withoutPlace(a) === withoutPlace(b);

/** Where the thing is that a note is about, for a person. */
export const notePlace = ({ url, title }: Pick<PageNote, "url" | "title">) => title || url.replace(/^https?:\/\//, "").replace(/\/$/, "");

/** What people call it: “Buy now” if it says something, "div.card" if not. */
export const noteTitle = ({ label, name, parts }: Pick<PageNote, "label" | "name" | "parts">) => (parts ? "Part of the page" : label ? `“${label}”` : name);
