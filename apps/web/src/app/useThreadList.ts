import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { orLose } from "../components/LoseAnyway";
import { useOrganizeThreads } from "../hooks/useOrganizeThreads";
import { useDropOnThread } from "../hooks/useDropOnThread";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useShownThread } from "./useShownThread";
import type { useRefresh } from "./useRefresh";
import type { useNavigation } from "./useNavigation";

/** Organizing, renaming, restoring and deleting threads. */
export function useThreadList({
  notify, selectedThreadId, selectedThreadIdRef, selectedProjectIdRef, setSelectedThreadId, treeRef, tree, setTree,
  editThreadState, arrangement, setArrangement, change, select, activeThread, refreshAll, openById, closePane, threadTitle,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<
    ReturnType<typeof useSelection>,
    "selectedThreadId" | "selectedThreadIdRef" | "selectedProjectIdRef" | "setSelectedThreadId"
  > &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "treeRef" | "tree" | "setTree" | "editThreadState" | "arrangement" | "setArrangement"
  > &
  Pick<ReturnType<typeof useFetching>, "change" | "select"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useRefresh>, "refreshAll"> &
  Pick<ReturnType<typeof useNavigation>, "openById" | "closePane" | "threadTitle">) {
  useDropOnThread({ chosen: selectedThreadId, loaded: activeThread?.id ?? null, onOpen: openById });

  const organizing = useOrganizeThreads({
    tree: treeRef,
    nodes: tree,
    setTree,
    onEdit: (id, fields) => editThreadState(id, (st) => ({ ...st, thread: { ...st.thread, ...fields } })),
    change,
    notify,
    refreshAll,
    arrangement,
    setArrangement,
    onHide: (ids) => {
      ids.forEach(closePane);
      const open = selectedThreadIdRef.current;
      if (!open || !ids.includes(open)) return null;
      select(selectedProjectIdRef.current, null);
      return open;
    },
    onOpen: openById,
  });

  const [editingHeaderTitle, setEditingHeaderTitle] = useState(false);
  const [headerTitleDraft, setHeaderTitleDraft] = useState("");
  const headerRenameRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setEditingHeaderTitle(false);
  }, [selectedThreadId]);

  useEffect(() => {
    if (!editingHeaderTitle) return;
    const el = headerRenameRef.current;
    if (el) {
      el.focus();
      el.select();
    }
  }, [editingHeaderTitle]);

  const startRename = () => {
    if (!activeThread) return;
    setHeaderTitleDraft(activeThread.title);
    setEditingHeaderTitle(true);
  };

  const handleRenameThread = async (tid: string, nextTitle: string) => {
    const title = nextTitle.trim();
    if (title && title !== threadTitle(tid)) await organizing.organize([tid], { action: "rename", title });
  };

  const handleSettleThread = (tid: string, settled: boolean) => organizing.organize([tid], { action: settled ? "settle" : "reopen" });

  const handleRestoreThread = async (tid: string) => {
    await api.updateThread(tid, { status: "active" });
    await refreshAll();
    notify("Thread restored", { actionLabel: "Open", onAction: () => openById(tid) });
  };

  const handleDeleteThread = async (tid: string) => {
    await orLose((anyway) => api.deleteThread(tid, anyway));
    if (selectedThreadIdRef.current === tid) setSelectedThreadId(null);
    closePane(tid);
    await refreshAll();
    notify("Thread deleted");
  };

  return {
    organizing, editingHeaderTitle, setEditingHeaderTitle, headerTitleDraft, setHeaderTitleDraft, headerRenameRef, startRename,
    handleRenameThread, handleSettleThread, handleRestoreThread, handleDeleteThread,
  };
}
