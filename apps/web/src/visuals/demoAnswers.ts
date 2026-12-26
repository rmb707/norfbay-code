import type { PointNote } from "../browser/PointLayer";
import type { Area, Pointed } from "../browser/pageNotes";

/** What `demoPage.js` says. */
export type DemoAnswer =
  | (Extract<PointNote, { type: "hover" }> & { rolls: boolean })
  | Exclude<PointNote, { type: "hover" }>
  /** What the arrow keys go through. */
  | { type: "things"; things: Area[] }
  | { type: "moved" }
  | { type: "scrolled" };

type Told = Record<string, unknown>;

const FURTHEST = 100_000;
const isRecord = (value: unknown): value is Told => typeof value === "object" && value !== null && !Array.isArray(value);
const list = (value: unknown, most: number): unknown[] => (Array.isArray(value) ? value.slice(0, most) : []);
const words = (value: unknown, most: number) => (typeof value === "string" ? value.slice(0, most * 2).replace(/\s+/g, " ").trim().slice(0, most) : "");
const size = (value: unknown, least = -FURTHEST) => (typeof value === "number" && Number.isFinite(value) ? Math.min(FURTHEST, Math.max(least, value)) : null);

function area(value: unknown): Area | null {
  if (!isRecord(value)) return null;
  const [x, y, w, h] = [size(value.x), size(value.y), size(value.w, 0), size(value.h, 0)];
  return x === null || y === null || w === null || h === null ? null : { x, y, w, h };
}

function pointed(value: unknown): Omit<Pointed, "url" | "title"> | null {
  if (!isRecord(value)) return null;
  const place = area(value.place);
  if (!place) return null;
  const styles = isRecord(value.styles) ? Object.entries(value.styles).slice(0, 40) : [];
  const [x, y] = isRecord(value.shift) ? [size(value.shift.x), size(value.shift.y)] : [null, null];
  return {
    selector: words(value.selector, 400),
    name: words(value.name, 100),
    role: words(value.role, 40),
    label: words(value.label, 80),
    text: words(value.text, 240),
    html: words(value.html, 410),
    styles: Object.fromEntries(styles.filter(([name]) => /^[a-z-]{1,40}$/.test(name)).map(([name, style]) => [name, words(style, 120)])),
    place,
    ...(Array.isArray(value.parts) ? { parts: list(value.parts, 8).map((part) => words(part, 300)) } : {}),
    ...(x !== null && y !== null ? { shift: { x, y } } : {}),
  };
}

/**
 * Reads what the frame of a demo says. Its own scripts can say anything there, so nothing is taken over that wasn't
 * looked at, and nothing is longer than the page side of NB Code would make it. `where` is what the app knows itself.
 */
export function readAnswer(data: unknown, where: Pick<Pointed, "url" | "title">): DemoAnswer | null {
  const said = isRecord(data) ? data.nbDemo : null;
  if (!isRecord(said)) return null;
  switch (said.type) {
    case "hover":
      return { type: "hover", place: area(said.place), name: words(said.name, 100), rolls: said.rolls === true };
    case "picked": {
      const about = pointed(said.about);
      return { type: "picked", id: words(said.id, 60), about: about && { ...about, ...where } };
    }
    case "places":
      return { type: "places", places: isRecord(said.places) ? Object.fromEntries(Object.entries(said.places).slice(0, 200).map(([id, place]) => [id, area(place)])) : {} };
    case "things":
      return { type: "things", things: list(said.things, 200).map(area).filter((it) => it !== null) };
    case "moved":
    case "scrolled":
      return { type: said.type };
    default:
      return null;
  }
}
