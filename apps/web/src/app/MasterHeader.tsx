import { Target } from "lucide-react";
import { MasterBoardStrip } from "../components/MasterBoardStrip";
import { PathBreadcrumb } from "../components/PathBreadcrumb";
import { Tooltip } from "../components/Tooltip";
import { PANE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useLayout } from "./useLayout";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";
import type { useRouteSettings } from "./useRouteSettings";
import type { useSend } from "./useSend";
import type { useThreadControl } from "./useThreadControl";
import type { useProjectWork } from "./useProjectWork";

/** The breadcrumb and board above the Master's chat. */
export function MasterHeader({
  notify, setShowOrganizer, tree, boardExpanded, setBoardExpanded, activeState, isMasterView, queuedThoughts, policy,
  handlePolicyChange, handleDispatchSubagent, handleDeleteThought, handleSendQueuedNow, handleDispatchThread, sweeping,
  handleSweep, handleRollover, handleChangeBoard,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setShowOrganizer"> &
  Pick<ReturnType<typeof useWorkspaceData>, "tree"> &
  Pick<ReturnType<typeof useLayout>, "boardExpanded" | "setBoardExpanded"> &
  Pick<ReturnType<typeof useShownThread>, "activeState"> &
  Pick<ReturnType<typeof useTimeline>, "isMasterView" | "queuedThoughts"> &
  Pick<ReturnType<typeof useRoute>, "policy"> &
  Pick<ReturnType<typeof useRouteSettings>, "handlePolicyChange"> &
  Pick<ReturnType<typeof useSend>, "handleDispatchSubagent" | "handleDeleteThought" | "handleSendQueuedNow"> &
  Pick<ReturnType<typeof useThreadControl>, "handleDispatchThread"> &
  Pick<ReturnType<typeof useProjectWork>, "sweeping" | "handleSweep" | "handleRollover" | "handleChangeBoard">) {
  return (
    <>
      {!PANE && activeState && isMasterView && (
        <PathBreadcrumb
          path={activeState.project.workspace_root}
          checkouts={tree.find((n) => n.project.id === activeState.project.id)?.checkouts}
          onOpenOrganizer={() => setShowOrganizer(true)}
          onNotify={notify}
          rightSlot={
            isMasterView ? (
              <Tooltip
                label="Focus and board"
                hint="What the master agent works on, and what it has learned"
                tone="accent"
                side="bottom"
              >
                <button
                  type="button"
                  aria-expanded={boardExpanded}
                  onClick={() => setBoardExpanded((v) => !v)}
                  className={`inline-flex max-w-[300px] items-center max-sm:hidden gap-1.5 rounded-full px-2.5 py-0.5 text-[11px] font-medium transition active:scale-[0.98] ${
                      boardExpanded
                        ? "bg-[var(--accent-soft)] text-[var(--accent)] ring-1 ring-[var(--accent)]/35"
                        : "bg-[var(--accent-soft)]/55 text-[var(--fg-muted)] hover:bg-[var(--accent-soft)] hover:text-[var(--accent)]"
                    }`}
                >
                  <Target className="h-3 w-3 shrink-0 text-[var(--accent)]" />
                  <span className="truncate">
                    {activeState.board?.focus?.trim() || "Focus"}
                  </span>
                  {queuedThoughts.length > 0 && (
                    <span className="shrink-0 rounded-full bg-[var(--warning)]/20 px-1.5 tabular-nums text-[10px] text-[var(--warning)]">
                      {queuedThoughts.length}
                    </span>
                  )}
                </button>
              </Tooltip>
            ) : undefined
          }
        />
      )}

      {/* MASTER ORGANIZATION BOARD & LEARN LOOP STRIP */}
      {!PANE && activeState && isMasterView && boardExpanded && (
        <MasterBoardStrip
          key={activeState.project.id}
          projectId={activeState.project.id}
          board={activeState.board}
          queuedThoughts={queuedThoughts}
          epochNumber={activeState.active_epoch.epoch_number}
          policy={policy}
          sweeping={sweeping}
          onPolicyChange={(p) => void handlePolicyChange(p)}
          onSweep={() => void handleSweep()}
          onRollover={() => void handleRollover()}
          onDeleteThought={(id) => void handleDeleteThought(id)}
          onSendQueuedNow={() => void handleSendQueuedNow()}
          onDispatchTask={(task) => void handleDispatchSubagent(task)}
          onDispatchThread={(task) => void handleDispatchThread(task)}
          onChangeBoard={handleChangeBoard}
        />
      )}
    </>
  );
}
