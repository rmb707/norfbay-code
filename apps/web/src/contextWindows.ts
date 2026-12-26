import type { DiscoveredModel, ProviderInstanceConfig } from "./types";

/** Local models run on your own machines, where a smaller window answers sooner. */
const LOCAL_SIZES = [32_768, 65_536, 131_072, 262_144];

export const runsLocally = (p: ProviderInstanceConfig | undefined) => p?.id === "fleet-local" || p?.provider_tier === "local";

/** From here on a size is called 1M. */
const MILLION_FROM = 950_000;

export function windowLabel(tokens: number): string {
  if (tokens >= MILLION_FROM) return `${Math.round(tokens / 100_000) / 10}M`;
  return `${Math.round(tokens / (tokens % 1024 === 0 ? 1024 : 1000))}K`;
}

/** The sizes a model can run at, largest first. Empty when there is nothing to choose. */
export function windowSizes(model: DiscoveredModel | undefined, provider: ProviderInstanceConfig | undefined): number[] {
  const usual = model?.context_window ?? 0;
  const offered = model?.context_window_options ?? (runsLocally(provider) ? LOCAL_SIZES.filter((size) => size <= usual) : []);
  // Two sizes with the same label would read as a mistake, so the model's own one wins.
  const byLabel = new Map([...offered, usual].filter((size) => size > 0).map((size) => [windowLabel(size), size]));
  return byLabel.size > 1 ? [...byLabel.values()].sort((a, b) => b - a) : [];
}

/**
 * What is saved for a picked size. The model's usual one needs no choice, except a million: Claude Code only
 * works with that when it is asked for by name.
 */
export function windowChoice(size: number, usual: number | null): number | null {
  return size === usual && size < MILLION_FROM ? null : size;
}

/** A size chosen for one model that is more than another one can take. */
export function exceedsWindow(chosen: number | null | undefined, model: DiscoveredModel | undefined): boolean {
  const most = Math.max(model?.context_window ?? 0, ...(model?.context_window_options ?? []));
  return most > 0 && (chosen ?? 0) > most;
}
