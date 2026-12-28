import { useEffect, useRef } from "react";
import { api } from "../api";
import { watchEscapeLayers } from "../escapeLayers";
import { MAC } from "../shortcuts";
import { useKeyboard } from "../keyboard/listen";
import type { Thread } from "../types";
import { isPaneShortcut, isCovered, worksWhenCovered, forwardToHost, historyEntry, PANE, isNativeTauriDesktop } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useViewAddress } from "./useViewAddress";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useAttention } from "./useAttention";
import type { useThreadActions } from "./useThreadActions";
import type { useZoomControls } from "./useZoomControls";

/** The keyboard shortcuts of the app. */
export function useAppKeys({
  copyText, iconPickerProject, setIconPickerProject, activeSecretPrompt, closeSecretPrompt, activeSignIn, setActiveSignIn,
  showCmdK, setShowCmdK, addProject, setAddProject, showCrew, setShowCrew, showWhatsNew, updates, setUpdates, setShowWhatsNew,
  showSettings, setShowSettings, showOrganizer, setShowOrganizer, showTelemetry, setShowTelemetry, setShowQuickOpen,
  setGlobalSearch, setShowShortcuts, setShowAutomations, openSettingsTab, selectedProjectIdRef, selectedThreadIdRef, tree,
  profiles, setPanelOpen, panelOpen, panelTab, wsSubTab, agentsShown, toggleSidePanelTab, toggleSidebar, lastEntryRef,
  activeThread, filePlaceRef, activeState, findOpen, setFindOpen, turnRunning, between, jumpToNextAttentionThread,
  handleExportThread, handleForkThread, adjustBrowserZoom, handleSelectProfile, openThread, splitWithLastThread, handleNewThread,
  openDiffInspector, organizing, startRename, handleSettleThread, handleStopThread,
}: Pick<ReturnType<typeof useNotify>, "copyText"> &
  Pick<
    ReturnType<typeof useDialogs>,
    "iconPickerProject" | "setIconPickerProject" | "activeSecretPrompt" | "closeSecretPrompt" | "activeSignIn"
    | "setActiveSignIn" | "showCmdK" | "setShowCmdK" | "addProject" | "setAddProject" | "showCrew" | "setShowCrew"
    | "showWhatsNew" | "updates" | "setUpdates" | "setShowWhatsNew" | "showSettings" | "setShowSettings"
    | "showOrganizer" | "setShowOrganizer" | "showTelemetry" | "setShowTelemetry" | "setShowQuickOpen"
    | "setGlobalSearch" | "setShowShortcuts" | "setShowAutomations" | "openSettingsTab"
  > &
  Pick<ReturnType<typeof useSelection>, "selectedProjectIdRef" | "selectedThreadIdRef"> &
  Pick<ReturnType<typeof useWorkspaceData>, "tree" | "profiles"> &
  Pick<ReturnType<typeof useLayout>, "setPanelOpen" | "panelOpen" | "panelTab" | "wsSubTab"> &
  Pick<ReturnType<typeof useSidePanel>, "agentsShown" | "toggleSidePanelTab" | "toggleSidebar"> &
  Pick<ReturnType<typeof useViewAddress>, "lastEntryRef"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread" | "filePlaceRef" | "activeState"> &
  Pick<ReturnType<typeof useTimeline>, "findOpen" | "setFindOpen" | "turnRunning" | "between"> &
  Pick<ReturnType<typeof useAttention>, "jumpToNextAttentionThread"> &
  Pick<ReturnType<typeof useThreadActions>, "handleExportThread" | "handleForkThread"> &
  Pick<ReturnType<typeof useZoomControls>, "adjustBrowserZoom"> &
  {
  handleSelectProfile: (profileId: string | null) => Promise<void>;
  openThread: (t: Thread) => void;
  splitWithLastThread: () => void;
  handleNewThread: (pid: string, targetHost?: string) => Promise<void>;
  openDiffInspector: () => void;
  organizing: Pick<{ organize: (ids: string[], wanted: import("../types").ThreadChange, quiet?: boolean) => Promise<void>; orderPinned: (ids: string[]) => Promise<void>; arrange: (changes: Partial<import("../api").SidebarSettings>) => Promise<void>; openSnooze: (ids: string[], anchor?: import("../components/RowMenu").MenuAnchor) => void; openMove: (ids: string[], anchor?: import("../components/RowMenu").MenuAnchor) => void; menus: import("react").ReactElement<unknown, string | import("react").JSXElementConstructor<any>> | null; }, "organize" | "openSnooze">;
  startRename: () => void;
  handleSettleThread: (tid: string, settled: boolean) => Promise<void>;
  handleStopThread: (tid: string) => Promise<boolean>;
}) {
  const escapeLayersRef = useRef<ReturnType<typeof watchEscapeLayers> | null>(null);
  useEffect(() => {
    const layers = watchEscapeLayers();
    escapeLayersRef.current = layers;
    return layers.stop;
  }, []);

  const onKeyRef = useRef<(e: KeyboardEvent) => void>(() => {});
  onKeyRef.current = (e: KeyboardEvent) => {
      const targetEl = e.target instanceof Element ? e.target : null;
      const inTerminal = Boolean(targetEl?.closest(".xterm"));
      const inTextField = Boolean(
        targetEl?.closest("input, textarea, select, [contenteditable='true']"),
      );
      if (PANE && !isPaneShortcut(e)) {
        // The rest of the app lives in the window around this pane.
        if (forwardToHost(e)) e.preventDefault();
        return;
      }
      if (isCovered() && !worksWhenCovered(e)) {
        // The browser would open its downloads or bookmarks instead, or go back.
        if ((e.metaKey || e.ctrlKey) && /^[bdj[\]]$/i.test(e.key)) e.preventDefault();
        return;
      }

      if (e.key === "Escape" && !e.defaultPrevented) {
        if (findOpen) setFindOpen(false);
        else if (iconPickerProject) setIconPickerProject(null);
        else if (activeSecretPrompt) closeSecretPrompt(activeSecretPrompt.id);
        else if (activeSignIn) setActiveSignIn(null);
        else if (showCmdK) setShowCmdK(false);
        else if (addProject) setAddProject(null);
        else if (showCrew) setShowCrew(false);
        else if (showWhatsNew) {
          if (updates) {
            void api.ackWhatsNew(updates.app.current_version).then((r) => setUpdates(r.summary)).catch(() => {});
          }
          setShowWhatsNew(false);
        } else if (showSettings) setShowSettings(false);
        else if (showOrganizer) setShowOrganizer(false);
        else if (showTelemetry) setShowTelemetry(false);
        // An instruction being written to an agent would go with the panel.
        else if (agentsShown && !inTerminal && !targetEl?.closest("[data-agents-panel] textarea:not(:placeholder-shown)")) setPanelOpen(false);
        else if (!inTerminal && activeThread && (turnRunning || between) && !e.repeat) {
          // Single-Escape stop ONLY when composer is empty (accident-proof, matching T3 Code!)
          const ta = document.querySelector("[data-composer-shell] textarea") as HTMLTextAreaElement | null;
          const composerEmpty = !ta || ta.value.trim().length === 0;
          if (composerEmpty && (!inTextField || targetEl === ta)) {
            const tid = activeThread.id;
            // Let menus and popovers react first. If one of them closed, this Escape was theirs.
            window.setTimeout(() => {
              if (!escapeLayersRef.current?.claimed(e)) void handleStopThread(tid);
            }, 0);
          }
        }
      } else if ((e.metaKey || e.ctrlKey) && e.key === ",") {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setShowSettings((v) => !v);
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setShowCmdK((v) => !v);
      } else if (
        (e.metaKey || e.ctrlKey) &&
        !e.altKey &&
        ((!e.shiftKey && e.key.toLowerCase() === "n") || (e.shiftKey && e.key.toLowerCase() === "o"))
      ) {
        const pid = selectedProjectIdRef.current ?? tree[0]?.project.id;
        if (pid) {
          e.preventDefault();
          window.dispatchEvent(new CustomEvent("nb-close-popovers"));
          void handleNewThread(pid);
        }
      } else if ((MAC ? e.metaKey : e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "p" && !inTerminal && filePlaceRef.current) {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setShowQuickOpen((v) => !v);
      } else if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "d" && !inTerminal) {
        e.preventDefault();
        if (panelOpen && panelTab === "workspace" && wsSubTab === "diff") {
          setPanelOpen(false);
        } else {
          openDiffInspector();
        }
      } else if (e.key === "F2" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        const isEditable =
          targetEl instanceof HTMLElement &&
          (targetEl.tagName === "INPUT" ||
            targetEl.tagName === "TEXTAREA" ||
            targetEl.isContentEditable);
        if (!isEditable && activeThread && activeThread.kind !== "master") {
          e.preventDefault();
          startRename();
        }
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "c") {
        const hasSelection = Boolean(window.getSelection()?.toString().trim());
        if (!hasSelection && activeThread && activeState) {
          e.preventDefault();
          const refText = `[${activeState.project.title} / ${activeThread.title}](nb-thread://${activeThread.id})`;
          void copyText(refText, "Copied thread link");
        }
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "s") {
        if (activeThread && activeThread.kind !== "master") {
          e.preventDefault();
          void handleSettleThread(activeThread.id, activeThread.status !== "completed");
        }
      } else if ((e.metaKey || e.ctrlKey) && !e.altKey && (e.code === "BracketLeft" || e.code === "BracketRight")) {
        if (e.shiftKey) {
          // ⌘⇧[ / ⌘⇧]: Previous / Next active thread in sidebar
          e.preventDefault();
          const allActive = tree.flatMap((n) =>
            n.threads.filter((tn) => tn.thread.status === "active").map((tn) => tn.thread),
          );
          if (allActive.length > 1) {
            const idx = allActive.findIndex((t) => t.id === selectedThreadIdRef.current);
            const delta = e.code === "BracketLeft" ? -1 : 1;
            openThread(allActive[(idx < 0 ? 0 : idx + delta + allActive.length) % allActive.length]);
          }
        } else {
          e.preventDefault();
          if (e.code === "BracketLeft" && historyEntry() > 0) window.history.back();
          if (e.code === "BracketRight" && historyEntry() < lastEntryRef.current) window.history.forward();
        }
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "j") {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        jumpToNextAttentionThread();
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "e") {
        e.preventDefault();
        void handleExportThread(activeThread);
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setGlobalSearch((v) => (v === null ? "" : null));
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f") {
        e.preventDefault();
        setFindOpen(true);
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "j") {
        e.preventDefault();
        toggleSidePanelTab("terminal");
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "b") {
        e.preventDefault();
        toggleSidePanelTab("browser");
      } else if ((e.metaKey || e.ctrlKey) && e.altKey && /^Digit\d$/.test(e.code)) {
        // On a Mac, Option turns the digit itself into another character.
        e.preventDefault();
        const digit = Number(e.code.slice(5));
        if (digit === 0) {
          void handleSelectProfile(null);
        } else {
          const idx = digit - 1;
          if (profiles[idx]) void handleSelectProfile(profiles[idx].id);
        }
      } else if ((e.metaKey || e.ctrlKey) && !e.altKey && e.code === "Backslash") {
        e.preventDefault();
        if (e.shiftKey) toggleSidebar();
        else splitWithLastThread();
      } else if (
        ((e.metaKey || e.ctrlKey) && !e.altKey && e.key === "/") ||
        (e.key === "?" && !e.metaKey && !e.ctrlKey && !e.altKey && !inTextField && !inTerminal)
      ) {
        e.preventDefault();
        window.dispatchEvent(new CustomEvent("nb-close-popovers"));
        setShowShortcuts((v) => !v);
      } else if (!isNativeTauriDesktop() && (e.metaKey || e.ctrlKey)) {
        if (e.key === "+" || e.key === "=" || e.code === "Equal" || e.code === "NumpadAdd") {
          e.preventDefault();
          adjustBrowserZoom(0.1);
        } else if (e.key === "-" || e.code === "Minus" || e.code === "NumpadSubtract") {
          e.preventDefault();
          adjustBrowserZoom(-0.1);
        } else if (e.key === "0" || e.code === "Digit0" || e.code === "Numpad0") {
          e.preventDefault();
          adjustBrowserZoom(null);
        }
      }
    };
  useEffect(() => {
    const handler = (e: KeyboardEvent) => onKeyRef.current(e);
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, []);

  useKeyboard(
    {
      archive: activeThread && activeThread.kind !== "master" ? () => void (isCovered() || organizing.organize([activeThread.id], { action: "archive" })) : undefined,
      snooze: activeThread && activeThread.kind !== "master" ? () => void (isCovered() || organizing.openSnooze([activeThread.id])) : undefined,
      fork: activeThread ? () => void (isCovered() || handleForkThread(activeThread)) : undefined,
      ...(!PANE && {
        automations: () => setShowAutomations((v) => !v),
        usage: () => openSettingsTab("usage"),
        health: () => openSettingsTab("health"),
        connectors: () => openSettingsTab("connectors"),
      }),
    },
    PANE,
  );
}
