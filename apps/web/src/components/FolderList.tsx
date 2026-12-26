import { CornerLeftUp, Folder } from "lucide-react";
import type { FsListPayload } from "../types";

/** The folders inside one, to click through instead of typing a path. */
export function FolderList({ listing, error, onPick }: { listing: FsListPayload | null; error: string; onPick: (path: string) => void }) {
  return (
    <div className="h-44 overflow-y-auto rounded-xl border border-[var(--border)] p-1" data-folder-list="true">
      {error && <p role="alert" className="px-2 py-3 text-center text-[11.5px] text-[var(--danger)]">{error}</p>}
      {listing?.parent && (
        <button type="button" onClick={() => onPick(listing.parent!)} className="flex w-full items-center gap-2 rounded-lg px-2 py-1 text-left text-[12px] text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
          <CornerLeftUp className="h-3.5 w-3.5 shrink-0" />
          Folder above
        </button>
      )}
      {listing?.dirs.map((dir) => (
        <button key={dir.path} type="button" onClick={() => onPick(dir.path)} className="flex w-full items-center gap-2 rounded-lg px-2 py-1 text-left text-[12px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
          <Folder className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]/75" />
          <span className="truncate">{dir.name}</span>
        </button>
      ))}
      {listing && listing.more > 0 && <p className="px-2 py-1 text-[11px] text-[var(--fg-subtle)]">{listing.more} more. Type the path to open one of them.</p>}
      {listing && listing.dirs.length === 0 && <p className="px-2 py-1 text-[11.5px] text-[var(--fg-subtle)]">No folders inside this one.</p>}
    </div>
  );
}
