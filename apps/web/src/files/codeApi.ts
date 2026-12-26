import { jsonFetch } from "../api";

export type SymbolKind =
  | "function"
  | "method"
  | "struct"
  | "class"
  | "trait"
  | "interface"
  | "enum"
  | "type_alias"
  | "component"
  | "module"
  | "const"
  | "export";

export interface CodeSymbol {
  name: string;
  kind: SymbolKind;
  file: string;
  line: number;
  signature: string;
  exported: boolean;
  language: string;
}

export interface CodemapNode {
  /** The path of a file or folder. The project's own folder is `.`. */
  id: string;
  is_folder: boolean;
  label: string;
  module: string;
  language: string;
  symbol_count: number;
  key_symbols: string[];
  file_count: number;
  incoming_count: number;
  outgoing_count: number;
  error_count: number;
  warning_count: number;
}

export interface CodemapEdge {
  from: string;
  to: string;
  kind: string;
  weight: number;
}

export interface CodemapGraph {
  root: string;
  focus: string | null;
  depth: number;
  total_files: number;
  total_symbols: number;
  cycle_count: number;
  /** Files that each need all the others of their group, the largest group first. Not all are listed. */
  cycles: string[][];
  nodes: CodemapNode[];
  edges: CodemapEdge[];
  truncated: boolean;
}

export type DiagnosticSeverity = "error" | "warning" | "info" | "hint";

export interface LspDiagnostic {
  file: string;
  line: number;
  column: number;
  end_line: number | null;
  end_column: number | null;
  severity: DiagnosticSeverity;
  message: string;
  code: string | null;
  source: string | null;
}

export interface LspServerStatus {
  language: string;
  server: string;
  /** Only `ready` means that an empty list is good news. */
  state: "ready" | "working" | "unavailable" | "blocked" | "failed";
  detail: string | null;
}

export interface FileDiagnosticCounts {
  errors: number;
  warnings: number;
}

export interface DiagnosticsSnapshot {
  root: string;
  error_count: number;
  warning_count: number;
  diagnostics: LspDiagnostic[];
  /** 0 for what was known before. */
  checked_files: number;
  servers: LspServerStatus[];
  file_counts: Record<string, FileDiagnosticCounts>;
  /** When a server waits for a yes: the settings for agents that the yes is about as well, and what stands for them. */
  left_out: string[];
  settings: string | null;
}

export const codeApi = {
  symbols: (id: string, name: string, threadId?: string) =>
    jsonFetch<{ found: CodeSymbol[]; not_read: string }>(`/api/projects/${id}/symbols?${new URLSearchParams({ q: name, limit: "20", ...(threadId && { thread_id: threadId }) })}`),
  codemap: (id: string, { focus, threadId }: { focus: string; threadId?: string }) =>
    jsonFetch<CodemapGraph>(`/api/projects/${id}/codemap?${new URLSearchParams({ focus, ...(threadId && { thread_id: threadId }) })}`),
  /** With `known` only what was found before, so that no language server starts for it. */
  diagnostics: (id: string, { path, known, threadId }: { path?: string; known?: boolean; threadId?: string }) =>
    jsonFetch<DiagnosticsSnapshot>(
      `/api/projects/${id}/diagnostics?${new URLSearchParams({ ...(path && { path }), ...(known && { known: "true" }), ...(threadId && { thread_id: threadId }) })}`,
    ),
};
