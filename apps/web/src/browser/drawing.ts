import type { Area } from "./pageNotes";

export interface Point {
  x: number;
  y: number;
}

/** One stroke of the pen, in the page's own pixels. */
export type Line = Point[];

/** What is drawn on a page, and in the pictures of it. */
export const RED = "#ff3b6b";
/** How wide a stroke is on the screen. */
export const PEN = 3;

/** The box around a drawing, with room for the width of its lines. */
export function around(lines: Line[]): Area {
  const points = lines.flat();
  const [xs, ys] = [points.map(({ x }) => x), points.map(({ y }) => y)];
  const [left, top] = [Math.max(0, Math.min(...xs) - PEN), Math.max(0, Math.min(...ys) - PEN)];
  return { x: left, y: top, w: Math.max(...xs) + PEN - left, h: Math.max(...ys) + PEN - top };
}

/** Which side of the line from `a` to `b` a point is on. */
const side = (a: Point, b: Point, p: Point) => Math.sign((b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x));

function distance(p: Point, a: Point, b: Point): number {
  const [dx, dy] = [b.x - a.x, b.y - a.y];
  const along = Math.min(1, Math.max(0, ((p.x - a.x) * dx + (p.y - a.y) * dy) / (dx * dx + dy * dy || 1)));
  return Math.hypot(p.x - a.x - along * dx, p.y - a.y - along * dy);
}

/** Whether the way from `from` to `to` comes as near to a line as `reach`. */
export function touches(line: Line, from: Point, to: Point, reach: number): boolean {
  return line.some((b, i) => {
    const a = line[Math.max(0, i - 1)];
    const cross = side(a, b, from) * side(a, b, to) < 0 && side(from, to, a) * side(from, to, b) < 0;
    return cross || Math.min(distance(from, a, b), distance(to, a, b), distance(a, from, to), distance(b, from, to)) <= reach;
  });
}
