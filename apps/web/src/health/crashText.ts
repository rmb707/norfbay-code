/** An entry of `GET /api/crashes` (`crashes.rs` in the daemon), and how it reads. */
export interface Crash {
  fingerprint: string;
  part: "engine" | "window" | "page" | "display";
  kind: string;
  text: string;
  version: string;
  first_version: string;
  first_at: string;
  last_at: string;
  count: number;
  times: Array<{ at: string; window: { came_back: boolean | null; after_ms: number | null } | null }>;
  fixed_in: string | null;
  is_back: boolean;
  report: string;
}

export const PARTS: Record<Crash["part"], string> = { engine: "NB Code", window: "Window", page: "Page", display: "Display" };

const when = (at: string) => new Date(at).toLocaleString([], { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });

export function happened({ count, first_at, last_at, first_version, version }: Crash): string {
  if (count === 1) return `Once, ${when(last_at)}, in ${version}`;
  const first = first_version === version ? when(first_at) : `${when(first_at)} in ${first_version}`;
  return `${count.toLocaleString()} times, first ${first}, last ${when(last_at)} in ${version}`;
}

/** Whether the window came back the last time. */
export function wentOn({ times }: Crash): string {
  const last = times.at(-1)?.window;
  if (!last) return "";
  if (last.came_back === null) return "The window has not come back yet";
  if (!last.came_back) return "The window didn’t come back before NB Code was quit";
  if (last.after_ms === null) return "The window came back";
  return `The window came back after ${(last.after_ms / 1000).toLocaleString([], { maximumFractionDigits: 1 })} s`;
}

export function standing({ fixed_in, is_back }: Crash): { text: string; isBack: boolean } {
  if (!fixed_in) return { text: "", isBack: false };
  return is_back ? { text: `Back after a fix in ${fixed_in}`, isBack: true } : { text: `Fixed in ${fixed_in}`, isBack: false };
}
