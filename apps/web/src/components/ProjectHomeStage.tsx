import { memo, type ReactNode } from "react";
import { Compass, FileDiff, GitBranch, Plug, Radar } from "lucide-react";
import { NorfBayMonogram } from "./NBCodeLogo";
import { Tooltip } from "./Tooltip";

type Props = {
  projectTitle: string;
  /** Missing for a thread without a project. */
  workspaceRoot?: string;
  threadTitle?: string | null;
  isMasterView: boolean;
  masterEnabled: boolean;
  branch?: string | null;
  dirtyCount: number;
  composerSlot?: ReactNode;
  onEnableMaster: () => void;
  onSweep: () => void;
  onOpenDiff: () => void;
  onOpenConnectors: () => void;
};

function pathLabel(path: string) {
  const clean = path.replace(/^\/Users\/[^/]+/, "~").replace(/^\/home\/[^/]+/, "~");
  if (clean.length <= 52) return clean;
  const parts = clean.split("/").filter(Boolean);
  if (parts.length <= 2) return clean;
  const prefix = clean.startsWith("~") ? "~" : `/${parts[0]}`;
  const tail: string[] = [];
  let len = prefix.length + 3; // "/…/"
  for (let i = parts.length - 1; i >= 1; i--) {
    const seg = parts[i];
    if (tail.length > 0 && len + seg.length + 1 > 50) break;
    tail.unshift(seg);
    len += seg.length + 1;
  }
  return `${prefix}/…/${tail.join("/")}`;
}

const pillActionClass =
  "inline-flex items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface)]/70 px-3 py-1.5 text-[12px] font-medium text-[var(--fg-muted)] transition hover:border-[var(--border-strong)] hover:bg-[var(--surface-elevated)] hover:text-[var(--fg)] active:scale-[0.98] touch:min-h-11 touch:text-[13.5px]";

export const ProjectHomeStage = memo(function ProjectHomeStage({
  projectTitle,
  workspaceRoot,
  threadTitle,
  isMasterView,
  masterEnabled,
  branch,
  dirtyCount,
  composerSlot,
  onEnableMaster,
  onSweep,
  onOpenDiff,
  onOpenConnectors,
}: Props) {
  return (
    <main
      data-thread-title={threadTitle || undefined}
      data-master-view={isMasterView ? "true" : "false"}
      data-empty-stage-centered={composerSlot ? "true" : "false"}
      className={`flex w-full flex-col items-center justify-center px-4 text-center ${
        composerSlot ? "min-h-full flex-1 py-8" : "min-h-[54vh] py-10"
      }`}
    >
      <div className="relative flex w-full max-w-[820px] flex-col items-center">
        <div
          aria-hidden="true"
          className="pointer-events-none absolute -top-12 h-32 w-60 rounded-full opacity-22 blur-3xl"
          style={{ background: "radial-gradient(circle, var(--accent-glow) 0%, transparent 72%)" }}
        />
        <div
          style={{
            boxShadow: "0 12px 32px -14px rgba(0,0,0,0.5), inset 0 1px 0 var(--glass-highlight)",
          }}
          className="relative flex h-11 w-11 items-center justify-center rounded-[14px] border border-[var(--glass-rim)] bg-[var(--surface-elevated)] text-[var(--accent)]"
        >
          <NorfBayMonogram className="h-5 w-7" />
        </div>

        <h1 className="mt-5 max-w-full break-words text-balance text-[24px] font-semibold leading-tight tracking-[-0.03em] text-[var(--fg)] sm:text-[28px]">
          {isMasterView ? `${projectTitle} master` : workspaceRoot ? `What should we build in ${projectTitle}?` : "What do you want to know?"}
        </h1>

        <p className={`mt-1.5 inline-flex max-w-full items-center gap-2 text-[var(--fg-subtle)] ${workspaceRoot ? "font-mono text-[11.5px]" : "text-[12.5px]"}`}>
          {workspaceRoot ? <span className="truncate">{pathLabel(workspaceRoot)}</span> : "No project needed. This can become one later."}
          {branch && (
            <>
              <span aria-hidden className="opacity-40">·</span>
              <span className="inline-flex shrink-0 items-center gap-1 text-[var(--fg-muted)]">
                <GitBranch className="h-3 w-3" />
                {branch}
              </span>
            </>
          )}
          {dirtyCount > 0 && (
            <>
              <span aria-hidden className="opacity-40">·</span>
              <span className="shrink-0 text-[var(--warning)]">{dirtyCount} changed</span>
            </>
          )}
        </p>

        {/* Harmonious centered composer right beneath the hero (zero dead chasm!) */}
        {composerSlot && <div className="mt-6 w-full text-left">{composerSlot}</div>}

        {/* Quiet, high-signal action pills — tucked neatly beneath composer or hero */}
        <div className={`${composerSlot ? "mt-3.5" : "mt-7"} flex flex-wrap items-center justify-center gap-2`}>
          {workspaceRoot && <button type="button" onClick={onOpenDiff} className={pillActionClass}>
            <FileDiff className="h-3.5 w-3.5 text-[var(--fg-subtle)]" />
            <span className="tabular-nums">{dirtyCount > 0 ? `Review ${dirtyCount} changed file${dirtyCount === 1 ? "" : "s"}` : "Changes"}</span>
          </button>}

          {isMasterView && !masterEnabled ? (
            <button type="button" onClick={onEnableMaster} className={pillActionClass}>
              <Compass className="h-3.5 w-3.5 text-[var(--accent)]" />
              <span>Turn on the master agent</span>
            </button>
          ) : workspaceRoot && (
            <Tooltip label="Check project" hint="Looks at git, open work and the code, and lists what needs you" side="top">
              <button type="button" aria-label="Check project" onClick={onSweep} className={pillActionClass}>
                <Radar className="h-3.5 w-3.5 text-[var(--fg-subtle)]" />
                <span>Check project</span>
              </button>
            </Tooltip>
          )}

          <button type="button" onClick={onOpenConnectors} className={pillActionClass}>
            <Plug className="h-3.5 w-3.5 text-[var(--fg-subtle)]" />
            <span>Connectors</span>
          </button>
        </div>
      </div>
    </main>
  );
});
