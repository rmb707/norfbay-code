import { draftItems, newItemId } from "../composer/draftItems";
import { loadDraft } from "../composer/drafts";
import { addToDraft } from "../composer/useDraft";

export type Vec = [number, number, number];

/** A place on the surface of a model, and where it was looked at from. */
export interface Spot {
  at: Vec;
  /** Points away from the surface, so a mark on the far side can be told from one in front. */
  normal: Vec;
  eye: Vec;
  /** What the file calls this part of the model. */
  part: string;
}

/** A remark on such a place. It belongs to the exact file it was made on: in another version the surface may be elsewhere. */
export interface ModelPoint extends Spot {
  id: string;
  path: string;
  revision: string;
  number: number;
  note: string;
}

// Unlike comments and notes, which leave with the message, points stay here so people can come back to them.
const items = draftItems<ModelPoint>("nb-model-points:v1");

const isVec = (it: unknown) => Array.isArray(it) && it.length === 3 && it.every(Number.isFinite);
const isPoint = (it: ModelPoint | null) =>
  Boolean(it && [it.id, it.path, it.revision, it.part, it.note].every((text) => typeof text === "string") && Number.isInteger(it.number) && [it.at, it.normal, it.eye].every(isVec));
/** What was stored may be damaged or from another version of the app. */
const sound = (all: unknown): ModelPoint[] => (Array.isArray(all) ? all.filter(isPoint) : []);

export function useModelPoints(draft: string | null, path: string): ModelPoint[] {
  return sound(items.use(draft ?? "")).filter((point) => point.path === path);
}

export const removeModelPoint = (draft: string, id: string) => items.change(draft, (all) => sound(all).filter((point) => point.id !== id));

/** The names in a file are somebody else's words. They must not read as the person's own, or as a link. */
const plain = (name: string) => name.replace(/[^\p{L}\p{N}_.-]+/gu, " ").trim().slice(0, 60);

const title = (number: number, path: string) => `Point ${number} on the 3D model \`${path.replace(/[`\p{Cc}]/gu, "")}\``;

/** A removed point can still stand in the message, so its number isn't given to another one. */
export function nextNumber(draft: string, path: string, points: ModelPoint[]): number {
  const { text } = loadDraft(draft);
  let number = Math.max(0, ...points.map((point) => point.number)) + 1;
  while (text.includes(title(number, path))) number++;
  return number;
}

function pointText({ path, part, at, revision, number, note }: ModelPoint): string {
  const [x, y, z] = at.map((value) => Number(value.toPrecision(6)));
  const name = plain(part);
  return `${title(number, path)}${name && `, part “${name}”`}, at x ${x}, y ${y}, z ${z} in its coordinates (file SHA-256 ${revision.slice(0, 12)}):\n${note}`;
}

/** Keeps the point and writes it into the message box, where it waits for the person to send it. */
export function addModelPoint(draft: string, point: Omit<ModelPoint, "id">): void {
  const added = { ...point, id: newItemId() };
  items.change(draft, (all) => [...sound(all), added]);
  addToDraft(draft, { text: pointText(added) });
}
