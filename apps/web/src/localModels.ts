import type { ModelMemory } from "./types";

export function gigabytes(bytes: number) {
  const size = bytes / 1e9;
  return `${size < 10 ? Math.round(size * 10) / 10 : Math.round(size)} GB`;
}

/** Whether this computer has the memory for a model, in a few words. */
export function memoryNote({ fit, size, all }: ModelMemory) {
  const needs = size === null ? "" : `${gigabytes(size)}, `;
  switch (fit) {
    case "loaded": return `${needs}in memory now`;
    case "fits": return `${needs}fits in memory`;
    case "tight": return `${needs}may not fit in the memory that is free`;
    case "too_large": return `${needs}too large for this computer's ${all === null ? "memory" : `${gigabytes(all)} of memory`}`;
    case "unknown": return size === null ? "Memory it needs: unknown" : `${needs}unknown if it fits in memory`;
  }
}

/** The one to start with: the first that isn't known to be too large. */
export function firstModel(models: string[], memory: Record<string, ModelMemory>) {
  return models.find((id) => memory[id]?.fit !== "too_large") ?? models[0];
}
