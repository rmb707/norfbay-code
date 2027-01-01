import { backAt, percent } from "./format";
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
  /** What can be used of it right now: nothing while every one of them waits for a limit, such as its 5 hours. */
  now: number;
  used_up: boolean;
  /** How many of them can go on. */
  able: number;
  /** When the first of them can go on, while none can. */
  back: string | null;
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

const isOthers = (w: PlanWindow) => w.id.startsWith("3p-");

/** The limits of an account that hold for a model, or for most of them when none is named. None when it doesn't say. */
function holdingFor(windows: PlanWindow[], model: string): PlanWindow[] {
  if (IS_OTHERS.test(model) && windows.some((w) => isOthers(w) || w.id.startsWith("gemini-"))) return windows.filter(isOthers);
  return windows.filter((w) => !isOthers(w) && (!w.model || model.toLowerCase().includes(w.model.toLowerCase())));
}

/** The one of these limits that says how much is left. */
function limitOf(holding: PlanWindow[]): PlanWindow | undefined {
  const others = holding.filter(isOthers);
  if (others.length > 0) return others.find((w) => w.id === "3p-weekly") ?? others[0];
  const whole = mainWindow(holding.filter((w) => !w.model));
  return whole && holding.filter((w) => w.model).reduce((low, w) => (w.left_percent < low.left_percent ? w : low), whole);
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
  const mains = own.flatMap((one): Array<{ left_percent: number; resets_at: string | null; waits: boolean; back: string | null }> => {
    const isOpen = (at?: string | null) => !at || Date.parse(at) > now;
    const windows = one.windows
      .map((w) => ({ ...w, resets_at: w.resets_at ?? w.resets_at_utc ?? null, runs_out_at: null, pace: null }))
      // What was left before a reset says nothing about what is left after it.
      .filter((w) => isOpen(w.resets_at));
    const whole = (isOpen(one.resets_at) && one.resets_at) || null;
    const holding = holdingFor(windows, model);
    const limit = limitOf(holding);
    if (limit) {
      // Less than half a percent shows as nothing. Work goes on once the last of them is back, or the hub ends its pause.
      const spent = holding.filter((w) => w.left_percent <= 0.5);
      const back = backAt(spent.map((w) => w.resets_at)) ?? null;
      return [{ ...limit, waits: !one.on || spent.length > 0, back: one.on ? (back ?? whole) : (whole ?? back) }];
    }
    return !one.on && one.windows.length === 0 && isOpen(one.resets_at) ? [{ left_percent: 0, resets_at: whole, waits: true, back: whole }] : [];
  });
  if (mains.length === 0) return null;
  const left = mains.map((w) => Math.max(0, Math.min(100, w.left_percent)));
  const together = left.reduce((sum, n) => sum + n, 0) / left.length;
  const able = mains.filter((w) => !w.waits).length;
  const used_up = able === 0;
  const first = (times: Array<string | null>) => times.filter((at) => at !== null).sort((a, b) => Date.parse(a) - Date.parse(b))[0] ?? null;
  return {
    left: together,
    now: used_up ? 0 : together,
    used_up,
    able,
    back: used_up ? first(mains.map((w) => w.back)) : null,
    best: Math.max(...left),
    known: left.length,
    silent: own.length - left.length,
    next_reset: first(mains.map((w) => (w.left_percent < 100 ? w.resets_at : null))),
  };
}

/** "5 subscriptions", or "3 of 5 subscriptions" when the others don't say. */
export const countedText = ({ known, silent }: Total) => `${silent ? `${known} of ${known + silent}` : known} subscriptions`;

/** What is left behind the short limits while those are used up in every one of them. */
export const behindText = ({ used_up, left }: Total) => (used_up && left > 0.5 ? `Apart from the short limits, ${percent(left)} is left in total.` : "");
