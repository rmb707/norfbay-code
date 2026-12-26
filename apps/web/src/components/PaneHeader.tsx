import { ArrowUpRight, X } from "lucide-react";
import { formatModelLabel } from "../modelLabels";
import { ModelIcon } from "./ModelIcon";

/** Slim header for a window that shows one thread. */
export function PaneHeader({
  title,
  project,
  model,
  running,
  onOpenFull,
  onClose,
}: {
  title: string;
  project: string;
  model: string;
  running: boolean;
  onOpenFull: () => void;
  onClose?: () => void;
}) {
  return (
    <header
      data-pane-header="true"
      className="flex min-h-9 shrink-0 items-center gap-2 border-b border-[var(--border)]/70 pr-1.5 pl-3.5"
    >
      {running && (
        <span
          role="img"
          aria-label="Running"
          className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-[var(--accent)]"
        />
      )}
      <span className="min-w-0 truncate text-[12px] font-medium text-[var(--fg)]" title={`${project} / ${title}`}>
        {title}
      </span>
      <span className="ml-auto flex shrink-0 items-center gap-1 tabular-nums text-[10px] text-[var(--fg-subtle)]">
        <ModelIcon model={model} working={running} className="size-3" />
        {formatModelLabel(model)}
      </span>
      <button
        type="button"
        data-pane-open-full="true"
        onClick={onOpenFull}
        aria-label="Open in the main view"
        title="Open in the main view"
        className="nb-tool-btn"
      >
        <ArrowUpRight className="h-3.5 w-3.5" />
      </button>
      {onClose && (
        <button
          type="button"
          data-pane-close="true"
          onClick={onClose}
          aria-label={`Close ${title}`}
          title="Close this pane"
          className="nb-tool-btn"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      )}
    </header>
  );
}
