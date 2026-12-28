import { useState } from "react";
import { api, errorText } from "../api";
import type { BtwSideItem } from "../components/BtwSideCard";
import { loadWholeThread } from "../threadTimeline";
import { toDraft } from "../composer/message";
import { editInBox } from "../composer/useDraft";
import type { RewindMode, TurnCheckpoint, Thread, TimelineItem } from "../types";
import { saveMarkdown, threadAsMarkdown } from "../utils/notifications";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";

/** Export, fork, side questions and going back in a thread. */
export function useThreadActions({
  notify, selectionEpochRef, editThreadState, insertIntoComposer, activeThread, refreshThreadWorktreeStatus, reloadThread,
  refreshAll, openThread,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectionEpochRef"> &
  Pick<ReturnType<typeof useWorkspaceData>, "editThreadState"> &
  Pick<ReturnType<typeof useSidePanel>, "insertIntoComposer"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  {
  refreshThreadWorktreeStatus: (tid: string) => Promise<void>;
  reloadThread: (tid: string) => Promise<void>;
  refreshAll: () => Promise<void>;
  openThread: (t: Thread) => void;
}) {
  // Parallel /btw side-question subagent cards (non-blocking, works even mid-turn)
  const [btwByThread, setBtwByThread] = useState<Record<string, BtwSideItem[]>>({});

  const handleExportThread = async (targetThread?: Thread | null) => {
    const t = targetThread ?? activeThread;
    if (t) await handleExportThreads([t.id]);
    else notify("Select a thread to export");
  };

  /** One file, also for several threads: a browser asks before it saves more than one. */
  const handleExportThreads = async (ids: string[]) => {
    try {
      const parts: string[] = [];
      let title = `${ids.length} threads`;
      for (const id of ids) {
        const st = await loadWholeThread(id);
        const own = st.thread.kind === "master" ? "Master" : st.thread.title;
        parts.push(
          threadAsMarkdown({
            projectTitle: st.project.title,
            threadTitle: own,
            branch: st.radar.git.is_git_repo ? st.radar.git.branch : undefined,
            model: st.thread.model,
            timeline: st.timeline,
          }),
        );
        if (ids.length === 1) title = `${st.project.title}-${own}`;
      }
      saveMarkdown(title, parts.join("\n\n"));
      notify(ids.length === 1 ? "Exported as Markdown" : `${ids.length} threads exported as one Markdown file`, { tone: "success" });
    } catch (e) {
      notify(`Export failed: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleForkThread = async (targetThread?: Thread | null, upToItemId?: string) => {
    const t = targetThread ?? activeThread;
    if (!t) {
      notify("Select a thread to fork");
      return;
    }
    const epoch = selectionEpochRef.current;
    try {
      const res = await api.forkThread(t.id, { up_to_item_id: upToItemId });
      if (selectionEpochRef.current === epoch) openThread(res.thread);
      void refreshAll();
      notify(
        upToItemId
          ? `Forked up to that message: “${res.thread.title}”`
          : `Forked: “${res.thread.title}”`,
        { tone: "accent" },
      );
    } catch (e) {
      notify(`Could not fork the thread: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleBtw = async (question: string) => {
    const t = activeThread;
    if (!t) {
      notify("Select a thread to ask a /btw side question", { tone: "warning" });
      return;
    }
    const cleanQ = question.trim();
    if (!cleanQ) return;
    try {
      const res = await api.btwThread(t.id, { question: cleanQ });
      setBtwByThread((prev) => {
        const list = prev[t.id] ?? [];
        if (list.some((x) => x.id === res.btw_id)) return prev;
        return {
          ...prev,
          [t.id]: [
            ...list,
            {
              id: res.btw_id,
              question: res.question,
              status: "running",
              answer: "",
              model: res.model,
              startedAt: Date.now(),
            },
          ],
        };
      });
    } catch (err) {
      insertIntoComposer(`/btw ${cleanQ}`, t.id);
      notify(`Could not ask the side question: ${errorText(err)}`, { tone: "danger" });
    }
  };

  const handleCreateCheckpoint = async () => {
    const t = activeThread;
    if (!t) return;
    const res = await api.createCheckpoint(t.id, "Saved by you");
    editThreadState(t.id, (st) => ({ ...st, checkpoints: [res.checkpoint, ...(st.checkpoints ?? [])] }));
  };

  const rewindCheckpoint = async (cp: TurnCheckpoint, mode: RewindMode) => {
    const t = activeThread;
    if (!t) return;
    const res = await api.rewindCheckpoint(t.id, cp.id, mode);
    await reloadThread(t.id);
    if (t.worktree_path) void refreshThreadWorktreeStatus(t.id);
    if (res.restored_prompt) insertIntoComposer(res.restored_prompt, t.id);
    notify(mode === "chat_only" ? "The chat is back at that point" : "Your files are back as they were", {
      tone: "success",
      ...undoForFiles(t.id, res.safety_checkpoint_id),
    });
  };

  /** Offers to put the files back as they were before a rewind. */
  const undoForFiles = (tid: string, checkpointId?: string | null) =>
    checkpointId
      ? {
          actionLabel: "Undo for files",
          onAction: () =>
            void api.rewindCheckpoint(tid, checkpointId, "code_only").then(
              async () => {
                await reloadThread(tid);
                notify("Your files are as they were before the rewind", { tone: "success" });
              },
              (err) => notify(`That could not be undone: ${errorText(err)}`, { tone: "danger" }),
            ),
          durationMs: 20_000,
        }
      : {};

  /** Goes back to a sent message, with its words in the message box again. */
  const editFromHere = async (t: Thread, message: TimelineItem, files: boolean) => {
    const { safety_checkpoint_id } = await api.rewindToMessage(t.id, message.id, files);
    await reloadThread(t.id);
    if (t.worktree_path) void refreshThreadWorktreeStatus(t.id);
    const aside = await editInBox(t.id, toDraft(message.content));
    const done = [files && "Your files are back as they were.", aside].filter(Boolean).join(" ");
    if (done) notify(done, undoForFiles(t.id, safety_checkpoint_id));
  };

  return {
    setBtwByThread, btwByThread, handleExportThread, handleExportThreads, handleForkThread, handleBtw, handleCreateCheckpoint,
    rewindCheckpoint, editFromHere,
  };
}
