import { ownModel } from "./modelLabels";
import type { DiscoveredModel, ModelSpeed } from "./types";

export interface NativeEffortOption {
  id: string;
  label: string;
  description: string;
}

export const EFFORT_RANK: Record<string, number> = {
  none: -1,
  minimal: 0,
  turbo: 0.5,
  low: 1,
  medium: 2,
  high: 3,
  xhigh: 4,
  max: 5,
  ultra: 6,
  persistent: 7,
};

/** One name per level, whichever provider offers it. */
export const EFFORT_DEFAULTS: Record<string, { label: string; hint: string }> = {
  none: { label: "None", hint: "Answers without thinking first" },
  turbo: { label: "Turbo", hint: "Answers right away" },
  minimal: { label: "Minimal", hint: "Barely stops to think" },
  low: { label: "Low", hint: "Quick answers and small edits" },
  medium: { label: "Medium", hint: "A balance of speed and care" },
  high: { label: "High", hint: "Thinks through complex work" },
  xhigh: { label: "Extra high", hint: "Takes longer on hard problems" },
  max: { label: "Max", hint: "Thinks as long as it needs" },
  ultra: { label: "Ultra", hint: "The most thinking, with helpers" },
  persistent: { label: "Persistent", hint: "Keeps working until it's done" },
};

export function effortOption(id: string, label?: string | null, description?: string | null): NativeEffortOption {
  const known = EFFORT_DEFAULTS[id.toLowerCase()];
  return {
    id: id.toLowerCase(),
    label: known?.label ?? (label || id),
    description: known?.hint ?? (description || "Reasoning level"),
  };
}

export function getNativeEffortOptions(
  providerId: string,
  disc?: DiscoveredModel,
  isAllowed: (id: string) => boolean = () => true,
): NativeEffortOption[] {
  const withPersistent = (items: NativeEffortOption[]) =>
    items.some((e) => e.id === "persistent") ? items : [...items, effortOption("persistent")];

  // Every model has "persistent", which is no level of its own.
  const levels = disc?.effort_options?.filter((o) => o.id !== "persistent") ?? [];
  let raw: NativeEffortOption[];
  if (levels.length > 0) {
    raw = withPersistent(levels.map((o) => effortOption(o.id, o.label, o.description)));
  } else if (disc && providerId !== "muse" && providerId !== "persistent-orchestrator" && !disc.reasoning_efforts?.some((r) => r !== "persistent")) {
    raw = withPersistent([{ id: "", label: "Default", description: disc.undescribed ? "The agent hasn’t said which levels this model has" : "This model has no levels to choose from" }]);
  } else if (disc && Array.isArray(disc.reasoning_efforts) && disc.reasoning_efforts.length > 0) {
    raw = withPersistent(disc.reasoning_efforts.map((id) => effortOption(id)));
  } else {
    const usual = ["low", "medium", "high", "xhigh"];
    const ids =
      providerId === "muse"
        ? ["minimal", ...usual, "max", "ultra"]
        : providerId.startsWith("codex")
          ? [...usual, "max", "ultra"]
          : providerId === "frontier-orchestrator"
            ? ["turbo", ...usual, "max", "ultra"]
            : providerId.startsWith("claude")
              ? [...usual, "max"]
              : usual;
    raw = withPersistent(ids.map((id) => effortOption(id)));
  }
  return raw.filter((e) => isAllowed(e.id));
}

/** The speed that stays on when another model takes over: the same one, unless it starts to cost extra. */
export function speedForModel(speed: string, from: ModelSpeed[] = [], to: ModelSpeed[] = []): string {
  const same = to.find((one) => one.id === speed);
  return same && (!same.costs_extra || from.some((one) => one.id === speed && one.costs_extra)) ? speed : "";
}

export function resolveEffortForModel(
  currentEffort: string,
  options: NativeEffortOption[],
): { effort: string; remappedFrom: string | null; remappedLabel: string | null } {
  if (options.length === 0) {
    return { effort: "", remappedFrom: null, remappedLabel: null };
  }
  const cur = (currentEffort || "").toLowerCase();
  // A model without levels leaves the choice alone, so it still counts for the next model.
  if (options.some((o) => o.id === cur || o.id === "")) {
    return { effort: cur, remappedFrom: null, remappedLabel: null };
  }
  // Nearest-neighbor match on canonical reasoning depth scale (excluding `persistent` unless chosen).
  const nonPersistent = options.filter((o) => o.id !== "persistent");
  const pool = nonPersistent.length > 0 ? nonPersistent : options;
  const targetRank = EFFORT_RANK[cur];
  let best = pool.find((o) => o.id === "high") ?? pool[pool.length - 1];
  if (typeof targetRank === "number" && cur !== "persistent") {
    best = pool.reduce((acc, cand) => {
      const dr = Math.abs((EFFORT_RANK[cand.id] ?? 3) - targetRank);
      const ar = Math.abs((EFFORT_RANK[acc.id] ?? 3) - targetRank);
      if (dr < ar) return cand;
      if (dr === ar && (EFFORT_RANK[cand.id] ?? 0) < (EFFORT_RANK[acc.id] ?? 0)) return cand;
      return acc;
    }, pool[0]);
  }
  return {
    effort: best.id,
    remappedFrom: cur || null,
    remappedLabel: best.label,
  };
}

export function localModelRoleHint(modelId: string): string | null {
  const own = ownModel(modelId);
  if (own) return own.title;
  switch (modelId) {
    case "local-auto":
      return "Picks the best local model for you";
    case "local-coder":
      return "Small edits, diffs and unit tests";
    case "local-fast":
      return "Quick answers, tags and extraction";
    case "local-vision":
      return "Reads screenshots and images";
    case "local-audio":
      return "Transcribes audio on this machine";
    case "gemini-4-neon":
    case "gemini-helium":
      return "Google's own agent, with NB tools";
    case "muse-wonder-1.0":
      return "Meta's own agent, 1M context";
    default:
      return null;
  }
}
