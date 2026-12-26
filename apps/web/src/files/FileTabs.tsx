import { X } from "lucide-react";
import { moveBetweenTabs } from "../tabKeys";
import { useSaveStates } from "./documents";

/** The open files, once there is more than one. */
export function FileTabs({ files, active, keyOf, onSelect, onClose }: {
  files: string[];
  active: string | null;
  keyOf: (path: string) => string;
  onSelect: (path: string) => void;
  onClose: (path: string) => void;
}) {
  const states = useSaveStates();
  const nameOf = (path: string) => path.split(/[/\\]/).pop() || path;
  /** Files with the same name also show their folder. */
  const labelOf = (path: string) => {
    const name = nameOf(path);
    const twin = files.some((other) => other !== path && nameOf(other) === name);
    return twin ? `${path.split(/[/\\]/).at(-2)}/${name}` : name;
  };
  return (
    <div role="tablist" aria-label="Open files" onKeyDown={moveBetweenTabs} className="nb-no-scrollbar flex shrink-0 gap-0.5 overflow-x-auto border-b border-[var(--border)] px-1.5 py-1 text-[11.5px]">
      {files.map((path) => {
        const state = states.get(keyOf(path));
        const waiting = state === "failed" || state === "conflict";
        return (
          <div
            key={path}
            ref={(el) => {
              if (path === active) el?.scrollIntoView({ block: "nearest", inline: "nearest" });
            }}
            className={`group/tab flex h-7 max-w-52 shrink-0 items-center rounded-lg touch:h-11 ${
              path === active ? "bg-[var(--surface-active)] text-[var(--fg)]" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]"
            }`}
          >
            <button
              type="button"
              role="tab"
              data-file-tab={path}
              title={path}
              aria-selected={path === active}
              tabIndex={path === active || (!active && path === files[0]) ? 0 : -1}
              onClick={() => onSelect(path)}
              onAuxClick={(e) => e.button === 1 && onClose(path)}
              onKeyDown={(e) => {
                if (e.key !== "Delete" && e.key !== "Backspace") return;
                e.preventDefault();
                onClose(path);
              }}
              className="flex h-full min-w-0 items-center gap-1.5 pl-2.5 pr-1"
            >
              {waiting && <span role="img" aria-label="Needs a decision" className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--warning)]" />}
              <span className="truncate">{labelOf(path)}</span>
            </button>
            <button
              type="button"
              tabIndex={-1}
              aria-label={`Close ${nameOf(path)}`}
              title="Close"
              onClick={() => onClose(path)}
              className={`nb-inline-target mr-1 flex h-5 w-5 shrink-0 items-center justify-center rounded-md hover:bg-[var(--surface-hover)] group-hover/tab:opacity-100 touch:h-9 touch:w-9 touch:opacity-60 ${
                path === active ? "opacity-60" : "opacity-0"
              }`}
            >
              <X className="h-3 w-3" />
            </button>
          </div>
        );
      })}
    </div>
  );
}
