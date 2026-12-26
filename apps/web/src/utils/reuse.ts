/**
 * `next`, but built from the parts of `prev` that did not change. A refresh that brings the same
 * data back returns `prev` itself, so React has nothing to redraw.
 */
export function reuse<T>(prev: T | null | undefined, next: T): T {
  if (Object.is(prev, next)) return next;
  if (!prev || !next || typeof prev !== "object" || typeof next !== "object") return next;
  if (Array.isArray(next)) {
    if (!Array.isArray(prev)) return next;
    const byId = keyed(prev);
    let same = prev.length === next.length;
    const out = next.map((item, i) => {
      const id = idOf(item);
      const kept = reuse(byId && id !== undefined ? byId.get(id) : prev[i], item);
      if (kept !== prev[i]) same = false;
      return kept;
    });
    return (same ? prev : out) as T;
  }
  if (Array.isArray(prev)) return next;
  const before = prev as Record<string, unknown>;
  const after = next as Record<string, unknown>;
  const keys = Object.keys(after);
  let same = keys.length === Object.keys(before).length;
  const out: Record<string, unknown> = {};
  for (const key of keys) {
    out[key] = reuse(before[key], after[key]);
    if (!(key in before) || !Object.is(out[key], before[key])) same = false;
  }
  return (same ? prev : out) as T;
}

/** Rows move when something new arrives, so match them by id rather than by position. */
function idOf(item: unknown): string | undefined {
  if (!item || typeof item !== "object") return undefined;
  const row = item as { id?: unknown; thread?: { id?: unknown }; project?: { id?: unknown } };
  const id = row.id ?? row.thread?.id ?? row.project?.id;
  return typeof id === "string" ? id : undefined;
}

function keyed(rows: unknown[]): Map<string, unknown> | null {
  if (idOf(rows[0]) === undefined) return null;
  return new Map(rows.map((row) => [idOf(row) ?? "", row]));
}
