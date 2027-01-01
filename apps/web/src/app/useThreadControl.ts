import { api, errorText } from "../api";
import { shortMessage, toDraft } from "../composer/message";
import type { ModelRoute } from "../modelChoices";
import { addToDraft } from "../composer/useDraft";
import { exceedsWindow } from "../contextWindows";
import { formatModelLabel, sanitizeModelId } from "../modelLabels";
import type { Thread } from "../types";
import type { useNotify } from "./useNotify";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useShownThread } from "./useShownThread";
import type { useRoute } from "./useRoute";
import type { useRefresh } from "./useRefresh";
import type { useNavigation } from "./useNavigation";

/** Who leads a thread, its model from there, and what runs on after a reply. */
export function useThreadControl({
  notify, editThread, modelsByProvider, editThreadState, change, activeThread, providerId, model, effort, refreshAll, openById,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useWorkspaceData>, "editThread" | "modelsByProvider" | "editThreadState"> &
  Pick<ReturnType<typeof useFetching>, "change"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useRoute>, "providerId" | "model" | "effort"> &
  Pick<ReturnType<typeof useRefresh>, "refreshAll"> &
  Pick<ReturnType<typeof useNavigation>, "openById">) {
  /** Puts a thread under another one, which hears of it from then on, or on its own again. */
  const handleLead = async (thread: Thread, leader: Thread | null) => {
    const before = thread.led_by ?? null;
    const put = async (id: string | null) => {
      editThread(thread.id, { led_by: id });
      try {
        await api.leadThread(thread.id, id);
        return true;
      } catch (e) {
        editThread(thread.id, { led_by: before });
        notify(`Could not move it: ${errorText(e)}`, { tone: "danger" });
        return false;
      }
    };
    if (!(await put(leader?.id ?? null))) return;
    const words = leader ? `“${thread.title}” is now under “${leader.kind === "master" ? "Master" : leader.title}”` : `“${thread.title}” stands on its own`;
    notify(words, { actionLabel: "Undo", onAction: () => void put(before) });
  };

  /** Moves a thread to another model from the chat of the one that leads it. */
  const handleRouteOfLed = async (thread: Thread, route: ModelRoute) => {
    const next = modelsByProvider[route.provider_id]?.find((m) => sanitizeModelId(m.id) === sanitizeModelId(route.model));
    const tooLarge = exceedsWindow(thread.context_window_override, next);
    try {
      await change(
        () => editThread(thread.id, { ...route, ...(tooLarge && { context_window_override: null }) }),
        () => api.updateThread(thread.id, { ...route, ...(tooLarge && { context_window_override: 0 }) }),
      );
      notify(`“${thread.title}” goes on with ${formatModelLabel(route.model)}`);
    } catch (e) {
      notify(`Could not change the model: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Ends what the agent left running after its reply. */
  const handleStopBackground = async (tid: string) => {
    try {
      await api.stopThread(tid);
      editThreadState(tid, (st) => ({ ...st, background: [] }));
      notify("Stopped what was still running");
    } catch (e) {
      notify(`Could not stop it: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Opens a thread for a task of the board, led by the open Master. */
  const handleDispatchThread = async (task: string, taskId?: string) => {
    if (!activeThread) return;
    let thread: Thread | undefined;
    const open = { actionLabel: "Open", onAction: () => thread && openById(thread.id) };
    try {
      ({ thread } = await api.createThread(activeThread.project_id, { title: shortMessage(task, 52), task_id: taskId, provider_id: providerId, model, effort, led_by: activeThread.id }));
      await api.sendThreadMessage(thread.id, { content: task });
      notify(`“${thread.title}” works on it`, open);
    } catch (e) {
      if (!thread) return notify(`Could not start a thread: ${errorText(e)}`, { tone: "danger" });
      addToDraft(thread.id, toDraft(task));
      notify(`The task is in the message box of “${thread.title}”, but could not be sent: ${errorText(e)}`, { tone: "danger", ...open });
    }
    void refreshAll();
  };

  return { handleLead, handleRouteOfLed, handleStopBackground, handleDispatchThread };
}
