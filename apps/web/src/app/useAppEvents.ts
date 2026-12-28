import { useEffect } from "react";
import { parseDeepLink, type OpenThreadRequest } from "../deepLinks";
import { openLarge, type FileTarget, type LargeFile } from "../files/openFiles";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useSidePanel } from "./useSidePanel";

/** What other parts of the page and the desktop app ask the app to open. */
export function useAppEvents({
  notify, setToast, setPullListOf, setJiraOf, setPastOf, setSelectedLaneId, openPanel, followLink, closePane, openById,
}: Pick<ReturnType<typeof useNotify>, "notify" | "setToast"> &
  Pick<ReturnType<typeof useDialogs>, "setPullListOf" | "setJiraOf" | "setPastOf"> &
  Pick<ReturnType<typeof useSelection>, "setSelectedLaneId"> &
  Pick<ReturnType<typeof useSidePanel>, "openPanel"> &
  {
  followLink: (target: FileTarget) => void;
  closePane: (tid: string) => void;
  openById: (id: string) => void;
}) {
  useEffect(() => {
    const onOpenFile = (e: Event) => {
      const { path, lineStart, lineEnd } = (e as CustomEvent<{ path: string; lineStart?: number; lineEnd?: number }>).detail;
      if (path) followLink({ path, from: lineStart, to: lineEnd });
    };
    const onLargeFile = (e: Event) => openLarge((e as CustomEvent<LargeFile>).detail);
    const onFileWaits = (e: Event) => {
      const name = (e as CustomEvent<string>).detail.split(/[/\\]/).pop();
      notify(`${name} isn’t saved yet. It waits under Files in the side panel.`, { tone: "danger" });
    };
    const onSelectThreadEvent = (e: Event) => {
      const id = (e as CustomEvent<{ threadId?: string }>).detail?.threadId?.trim();
      if (id) openById(id);
    };
    // From a split pane: show its thread here, with a side panel if it asked for one.
    const onOpenThreadRequest = (e: Event) => {
      const { threadId, panel } = (e as CustomEvent<OpenThreadRequest>).detail;
      openById(threadId);
      if (panel) openPanel(panel);
    };
    const onPaneClose = (e: Event) =>
      closePane((e as CustomEvent<{ threadId: string }>).detail.threadId);
    const openPath = (path: string) => {
      const { threadId, laneId } = parseDeepLink(new URL(path, window.location.origin).search);
      if (!threadId) return;
      openById(threadId);
      if (!laneId) return;
      setSelectedLaneId(laneId);
      openPanel("agents");
    };
    const onNotificationTap = (e: MessageEvent<{ openPath?: string }>) => e.data.openPath && openPath(e.data.openPath);
    const onOpenPath = (e: Event) => openPath((e as CustomEvent<string>).detail);
    const onOpenJira = (e: Event) => {
      setPullListOf(null);
      setJiraOf((e as CustomEvent<{ projectId: string }>).detail.projectId);
    };
    const onOpenPast = (e: Event) => setPastOf((e as CustomEvent<string>).detail);
    window.addEventListener("nb-open-file", onOpenFile);
    window.addEventListener("nb-large-file", onLargeFile);
    window.addEventListener("nb-file-waits", onFileWaits);
    window.addEventListener("nb-select-thread", onSelectThreadEvent);
    window.addEventListener("nb-open-thread", onOpenThreadRequest);
    window.addEventListener("nb-pane-close", onPaneClose);
    // From the desktop app's notifications and menu bar item.
    window.addEventListener("nb-open-path", onOpenPath);
    window.addEventListener("nb-open-past-conversations", onOpenPast);
    window.addEventListener("nb-open-jira", onOpenJira);
    // A notification was opened while this page was there.
    navigator.serviceWorker?.addEventListener("message", onNotificationTap);
    return () => {
      window.removeEventListener("nb-open-file", onOpenFile);
      window.removeEventListener("nb-large-file", onLargeFile);
      window.removeEventListener("nb-file-waits", onFileWaits);
      window.removeEventListener("nb-select-thread", onSelectThreadEvent);
      window.removeEventListener("nb-open-thread", onOpenThreadRequest);
      window.removeEventListener("nb-pane-close", onPaneClose);
      window.removeEventListener("nb-open-path", onOpenPath);
      window.removeEventListener("nb-open-past-conversations", onOpenPast);
      window.removeEventListener("nb-open-jira", onOpenJira);
      navigator.serviceWorker?.removeEventListener("message", onNotificationTap);
    };
  }, []);
  useEffect(() => {
    // It was about what came before, and would lie over the first field. One that offers something, like Undo, stays.
    const clear = () => setToast((now) => (now?.onAction ? now : null));
    window.addEventListener("nb-dialog-opened", clear);
    return () => window.removeEventListener("nb-dialog-opened", clear);
  }, []);
}
