import type { PlanWindow } from "./usage";

type Limit = Pick<PlanWindow, "id" | "label" | "model" | "left_percent"> & { resets_at?: string | null; resets_at_utc?: string | null };

/** The limit that says most about what is left: a week rather than a few hours, and not that of a single model. Before it goes one that is used up, the last to come back or one that doesn't say when. */
export function mainWindow(windows: PlanWindow[]): PlanWindow | undefined {
  const long = windows.filter((w) => /^(Weekly|Monthly|Plan|Cycle)$/.test(w.label));
  const [spent] = long.filter((w) => w.left_percent <= 0).sort((a, b) => (b.resets_at ?? "9999").localeCompare(a.resets_at ?? "9999"));
  return windows.find((w) => w.id === "gemini-weekly") ?? spent ?? long[0] ?? windows[0];
}

/** One subscription of a hub, as the usage page or as the status has it. */
export interface Shared {
  on: boolean;
  disabled_reason?: string | null;
  windows: Limit[];
}

export interface Total {
  /** What all of them have left together, in percent of all of them. */
  left: number;
  /** The most that a single one has left. */
  best: number;
  /** How many of them say what they have left, and how many don't. */
  known: number;
  silent: number;
  /** The first of them that starts over, when it has used anything. */
  next_reset: string | null;
}

/** Someone who switched one off doesn't count on it. One that the hub itself paused because it is used up is only empty. */
export const counts = (one: Pick<Shared, "on" | "disabled_reason">) => one.on || one.disabled_reason === "quota_exhausted";

/**
 * What the subscriptions of a hub have left together. Nobody says how large one is, so each counts the same. One that
 * says nothing is left out instead of counted as empty. `model` adds the limits of that model. Null for a single one.
 */
export function totalOf(subscriptions: Shared[] | null | undefined, model = "", now = Date.now()): Total | null {
  const own = (subscriptions ?? []).filter(counts);
  if (own.length < 2) return null;
  const mains = own.flatMap((one): Array<{ left_percent: number; resets_at: string | null }> => {
    const windows = one.windows
      .map((w) => ({ ...w, resets_at: w.resets_at ?? w.resets_at_utc ?? null, runs_out_at: null, pace: null }))
      // What was left before a reset says nothing about what is left after it.
      .filter((w) => !w.resets_at || Date.parse(w.resets_at) > now);
    const whole = mainWindow(windows.filter((w) => !w.model));
    const ofModel = windows.filter((w) => w.model && model.toLowerCase().includes(w.model.toLowerCase()));
    if (whole) return [ofModel.reduce((low, w) => (w.left_percent < low.left_percent ? w : low), whole)];
    return !one.on && one.windows.length === 0 ? [{ left_percent: 0, resets_at: null }] : [];
  });
  if (mains.length === 0) return null;
  const left = mains.map((w) => Math.max(0, Math.min(100, w.left_percent)));
  return {
    left: left.reduce((sum, n) => sum + n, 0) / left.length,
    best: Math.max(...left),
    known: left.length,
    silent: own.length - left.length,
    next_reset: mains.flatMap((w) => (w.left_percent < 100 && w.resets_at) || []).sort((a, b) => Date.parse(a) - Date.parse(b))[0] ?? null,
  };
}

/** "5 subscriptions", or "3 of 5 subscriptions" when the others don't say. */
export const countedText = ({ known, silent }: Total) => `${silent ? `${known} of ${known + silent}` : known} subscriptions`;
