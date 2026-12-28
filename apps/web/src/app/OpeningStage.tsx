import { Loader2 } from "lucide-react";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useRoute } from "./useRoute";
import type { useOpenView } from "./useOpenView";

/** What stands there until a thread or project has loaded. */
export function OpeningStage({ loadError, openingName, loadAgain }: Pick<ReturnType<typeof useWorkspaceData>, "loadError"> &
  Pick<ReturnType<typeof useRoute>, "openingName"> &
  Pick<ReturnType<typeof useOpenView>, "loadAgain">) {
  return (
    <div
      data-stage-empty="true"
      className="flex flex-1 flex-col items-center justify-center gap-3 px-6 text-center text-[13px] text-[var(--fg-muted)]"
    >
      {loadError ? (
        <>
          <span className="max-w-[44ch]">
            Could not open {openingName || "this"}. {loadError}
          </span>
          <button
            type="button"
            onClick={loadAgain}
            className="rounded-lg bg-[var(--accent)] px-3.5 py-2 text-xs font-semibold text-[var(--accent-fg)] transition hover:brightness-110"
          >
            Try again
          </button>
        </>
      ) : (
        <>
          <Loader2 className="h-4 w-4 animate-spin text-[var(--accent)]" />
          <span>{openingName ? `Opening ${openingName}…` : "Loading…"}</span>
        </>
      )}
    </div>
  );
}
