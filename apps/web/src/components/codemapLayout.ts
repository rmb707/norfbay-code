import type { CodemapEdge, CodemapNode } from "../files/codeApi";

export interface Box {
  x: number;
  y: number;
}

export interface Layout {
  width: number;
  height: number;
  boxes: Map<string, Box>;
}

export const BOX = { width: 172, height: 48 };
const GAP = { x: 56, y: 14 };
const EDGE = 16;
/** More than this under each other go into a second column. */
const MOST_IN_COLUMN = 12;

export function filterNodes(nodes: CodemapNode[], query: string): CodemapNode[] {
  const wanted = query.trim().toLowerCase();
  if (!wanted) return nodes;
  return nodes.filter((node) => [node.id, ...node.key_symbols].some((text) => text.toLowerCase().includes(wanted)));
}

/** Puts what is used to the right of what uses it. Where files use each other in a circle, one of them has to go first. */
export function layoutMap(nodes: CodemapNode[], edges: CodemapEdge[]): Layout {
  const uses = new Map<string, Set<string>>(nodes.map((node) => [node.id, new Set()]));
  const users = new Map<string, number>(nodes.map((node) => [node.id, 0]));
  for (const { from, to } of edges) {
    const known = uses.get(from);
    if (from === to || !known || !uses.has(to) || known.has(to)) continue;
    known.add(to);
    users.set(to, users.get(to)! + 1);
  }

  const left = new Set(nodes.map((node) => node.id));
  const columns: string[][] = [];
  while (left.size > 0) {
    let next = [...left].filter((id) => users.get(id) === 0);
    if (next.length === 0) {
      // A circle: the one that uses the most and is used the least begins.
      const weight = (id: string) => users.get(id)! - uses.get(id)!.size;
      next = [[...left].reduce((best, id) => (weight(id) < weight(best) ? id : best))];
    }
    for (const id of next) left.delete(id);
    for (const id of next) for (const used of uses.get(id)!) users.set(used, users.get(used)! - 1);
    next.sort((a, b) => a.localeCompare(b));
    for (let at = 0; at < next.length; at += MOST_IN_COLUMN) columns.push(next.slice(at, at + MOST_IN_COLUMN));
  }

  const rows = Math.max(0, ...columns.map((column) => column.length));
  const boxes = new Map<string, Box>();
  columns.forEach((column, x) => column.forEach((id, y) => boxes.set(id, { x: EDGE + x * (BOX.width + GAP.x), y: EDGE + y * (BOX.height + GAP.y) })));
  const length = (count: number, size: number, gap: number) => (count === 0 ? 0 : 2 * EDGE + count * size + (count - 1) * gap);
  return { width: length(columns.length, BOX.width, GAP.x), height: length(rows, BOX.height, GAP.y), boxes };
}
