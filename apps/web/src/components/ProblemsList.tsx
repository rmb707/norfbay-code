import { AlertCircle, AlertTriangle, Info, RefreshCw } from "lucide-react";
import { useState } from "react";
import { api, errorText } from "../api";
import { emptyWords, filterDiagnostics, type Shown } from "../files/problems";
import type { Problems } from "../files/useProblems";
import type { DiagnosticSeverity, LspServerStatus } from "../files/codeApi";
import { Tooltip } from "./Tooltip";

const LANGUAGES: Record<string, string> = { rust: "Rust", typescript: "TypeScript", python: "Python", go: "Go" };

function Severity({ severity }: { severity: DiagnosticSeverity }) {
  if (severity === "error") return <AlertCircle aria-label="Error" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--danger)]" />;
  if (severity === "warning") return <AlertTriangle aria-label="Warning" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />;
  return <Info aria-label="Note" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />;
}

/** Why a language was not checked, and what to do about it. */
function NotChecked({ server, leftOut, onAllow }: { server: LspServerStatus; leftOut: string[]; onAllow: () => void }) {
  return (
    <div data-problems-server={server.state} className="break-words rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-[var(--fg-muted)]">
      <span className="font-medium text-[var(--fg)]">{LANGUAGES[server.language] ?? server.language}</span>
      {server.state === "ready" ? " was not checked everywhere" : server.state === "working" ? " is still being read by " : " was not checked by "}
      {server.state !== "ready" && server.server}
      {server.detail && server.state !== "working" ? `. ${server.detail}.` : "."}
      {server.state === "blocked" && (
        <>
          <p className="mt-1">
            Allow this if you know the project.{leftOut.length > 0 && ` Agents then also follow ${leftOut.join(", ")}, which can start programs.`}
          </p>
          <button
            type="button"
            data-problems-allow="true"
            onClick={onAllow}
            className="mt-2 h-7 rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)] touch:h-11"
          >
            Allow in this project
          </button>
        </>
      )}
    </div>
  );
}

/** The errors and warnings of one file, or without `ofFile` those of the files changed last. */
export function ProblemsList({ projectId, threadId, problems, ofFile, onOpenFile }: {
  projectId: string;
  threadId?: string;
  problems: Problems;
  ofFile?: boolean;
  onOpenFile: (path: string, line: number) => void;
}) {
  const [shown, setShown] = useState<Shown>("all");
  const [refused, setRefused] = useState<string | null>(null);
  const { found, loading, reload } = problems;
  const error = refused ?? problems.error;
  const all = found?.diagnostics ?? [];
  const items = filterDiagnostics(all, shown);
  const allow = async () => {
    try {
      await api.gitAllowPrograms(projectId, threadId, undefined, found?.settings);
      setRefused(null);
      reload();
    } catch (e) {
      setRefused(errorText(e));
    }
  };

  return (
    <div data-problems-list="true" className="flex flex-col gap-2 text-[12px] text-[var(--fg)]">
      {!ofFile && (
        <div className="flex items-center gap-1">
          <div role="group" aria-label="Which problems" className="nb-segmented-glass inline-flex gap-0.5 rounded-[9px] p-0.5">
            {([["all", "All", all.length], ["error", "Errors", found?.error_count ?? 0], ["warning", "Warnings", found?.warning_count ?? 0]] as const).map(([key, label, count]) => (
              <button
                key={key}
                type="button"
                data-problems-filter={key}
                aria-pressed={shown === key}
                onClick={() => setShown(key)}
                className={`rounded-[7px] px-2 py-1 font-medium transition-colors touch:min-h-11 ${
                  shown === key ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                }`}
              >
                {label} <span className="tabular-nums text-[var(--fg-subtle)]">{count}</span>
              </button>
            ))}
          </div>
          <span className="flex-1" />
          <Tooltip label="Check again" side="bottom">
            <button type="button" aria-label="Check again" disabled={loading} onClick={reload} className="nb-tool-btn">
              <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
            </button>
          </Tooltip>
        </div>
      )}
      {error && <p role="alert" className="rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2 text-[var(--danger)]">{error}</p>}
      {items.length > 0 ? (
        <ul className="overflow-hidden rounded-lg border border-[var(--border)]">
          {items.map((item, at) => (
            <li key={at} className="border-b border-[var(--border)]/60 last:border-b-0">
              <button
                type="button"
                data-problem-row={item.severity}
                onClick={() => onOpenFile(item.file, item.line)}
                className="flex w-full items-start gap-2 px-2.5 py-2 text-left hover:bg-[var(--surface-hover)] touch:min-h-11"
              >
                <Severity severity={item.severity} />
                <span className="min-w-0 flex-1">
                  <span className="block whitespace-pre-line break-words">{item.message}</span>
                  <span className="mt-0.5 block truncate font-mono text-[10.5px] text-[var(--fg-subtle)]">
                    {ofFile ? `Line ${item.line}` : `${item.file}:${item.line}`}
                    {item.code && ` · ${item.code}`}
                  </span>
                </span>
              </button>
            </li>
          ))}
        </ul>
      ) : (
        !error && (
          <p data-problems-empty="true" className="py-4 text-center text-[var(--fg-muted)]">
            {!found ? "Checking…" : all.length > 0 ? `No ${shown === "error" ? "errors" : "warnings"}.` : emptyWords(found)}
          </p>
        )
      )}
      {found?.servers.filter((server) => server.state !== "ready" || server.detail).map((server) => <NotChecked key={server.language} server={server} leftOut={found.left_out} onAllow={() => void allow()} />)}
      {!ofFile && found && found.checked_files > 0 && (
        <p className="text-[11px] text-[var(--fg-subtle)]">
          {found.checked_files === 1 ? "Looked at 1 file" : `Looked at ${found.checked_files} files`}: those changed last and those you opened.
        </p>
      )}
    </div>
  );
}
