import type { DiagnosticsSnapshot, LspDiagnostic } from "./codeApi";

export type Shown = "all" | "error" | "warning";

export function filterDiagnostics(items: LspDiagnostic[], shown: Shown): LspDiagnostic[] {
  return shown === "all" ? items : items.filter((item) => item.severity === shown);
}

/** What to say when the list is empty. Only a server that has finished makes that good news. */
export function emptyWords(found: DiagnosticsSnapshot): string {
  if (found.servers.length === 0) return "No files here that can be checked.";
  if (found.servers.some((server) => server.state === "working")) return "Still looking…";
  if (!found.servers.some((server) => server.state === "ready")) return "Nothing was checked.";
  return "No problems found.";
}
