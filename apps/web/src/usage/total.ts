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
  /** When the whole of it is back, if the hub says. */
  resets_at?: string | null;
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

/** Claude and GPT models have limits of their own on Antigravity, and Gemini's don't hold for them. */
const IS_OTHERS = /claude|opus|sonnet|haiku|gpt/i;

/** What an account has left for a model, or for most of them when none is named. */
function limitFor(windows: PlanWindow[], model: string): PlanWindow | undefined {
  const others = windows.filter((w) => w.id.startsWith("3p-"));
  if (others.length > 0 && IS_OTHERS.test(model)) return others.find((w) => w.id === "3p-weekly") ?? others[0];
  const whole = mainWindow(windows.filter((w) => !w.model && !w.id.startsWith("3p-")));
  const ofModel = windows.filter((w) => w.model && !w.id.startsWith("3p-") && model.toLowerCase().includes(w.model.toLowerCase()));
  return whole && ofModel.reduce((low, w) => (w.left_percent < low.left_percent ? w : low), whole);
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
    const isOpen = (at?: string | null) => !at || Date.parse(at) > now;
    const windows = one.windows
      .map((w) => ({ ...w, resets_at: w.resets_at ?? w.resets_at_utc ?? null, runs_out_at: null, pace: null }))
      // What was left before a reset says nothing about what is left after it.
      .filter((w) => isOpen(w.resets_at));
    const limit = limitFor(windows, model);
    if (limit) return [limit];
    return !one.on && one.windows.length === 0 && isOpen(one.resets_at) ? [{ left_percent: 0, resets_at: one.resets_at ?? null }] : [];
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
