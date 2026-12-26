import { ArrowUpCircle, X } from "lucide-react";

/**
 * A quiet note about a new version of NB Code, or about the one that was just installed.
 * It sits at the foot of the sidebar, or in the corner of the window when the sidebar is put away.
 */
export function UpdateNote({
  kind,
  version,
  floating,
  onShow,
  onDismiss,
}: {
  kind: "available" | "installed";
  version: string;
  floating: boolean;
  onShow: () => void;
  onDismiss: () => void;
}) {
  return (
    <div
      data-update-notice-popup={kind}
      role="status"
      className={`nb-reveal flex items-center gap-1 rounded-xl border border-[var(--border-strong)] py-1.5 pl-2.5 pr-1.5 text-xs text-[var(--fg)] ${
        floating ? "nb-glass-popover fixed right-4 top-14 z-40 max-w-xs" : "mx-2 mb-2 shrink-0 bg-[var(--surface-elevated)]"
      }`}
    >
      <button
        type="button"
        onClick={onShow}
        className="-my-1 flex min-w-0 flex-1 items-center gap-2 rounded-md py-1 text-left font-medium hover:text-[var(--accent)] touch:h-11"
      >
        <ArrowUpCircle className="h-4 w-4 shrink-0 text-[var(--accent)]" />
        <span className="min-w-0 truncate tabular-nums">{kind === "available" ? `${version} is available` : `What’s new in ${version}`}</span>
      </button>
      <button type="button" aria-label="Dismiss" title="Dismiss" onClick={onDismiss} className="nb-tool-btn">
        <X className="h-3.5 w-3.5" />
      </button>
    </div>
  );
}
