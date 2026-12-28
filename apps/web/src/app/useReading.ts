import { useEffect, useRef, useState } from "react";
import { errorText } from "../api";
import { uncover } from "../components/FullWindow";
import { useQuotes } from "../composer/useQuotes";
import { speakMessageText } from "../components/VoiceReadbackButton";
import type { GlobalSearchHit } from "../types";
import { readSetting, EMBEDDED } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";

/** Text put into the message box from elsewhere, jumps to a message, and replies read aloud. */
export function useReading({
  notify, setGlobalSearch, selectedThreadIdRef, threadState, threadStateRef, fetchThread, panelBeside, insertIntoComposer,
  activeThread, scroll, loadOlder, jumpToTimelineItem, turnRunning, openProject, openById,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setGlobalSearch"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef"> &
  Pick<ReturnType<typeof useWorkspaceData>, "threadState" | "threadStateRef"> &
  Pick<ReturnType<typeof useFetching>, "fetchThread"> &
  Pick<ReturnType<typeof useLayout>, "panelBeside"> &
  Pick<ReturnType<typeof useSidePanel>, "insertIntoComposer"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useTimeline>, "scroll" | "loadOlder" | "jumpToTimelineItem" | "turnRunning"> &
  {
  openProject: (pid: string) => void;
  openById: (id: string) => void;
}) {
  const [autoReadVoice] = useState(() => readSetting("nb-code-voice-autoread") === "1");
  const autoReadVoiceRef = useRef(autoReadVoice);
  autoReadVoiceRef.current = autoReadVoice;
  const lastSpokenAssistantIdRef = useRef<string | null>(null);
  const [searchJump, setSearchJump] = useState<{ threadId: string; itemId: string } | null>(null);

  // Listen for DiffInspector inline review comments or external draft inserts
  useEffect(() => {
    const onInsert = (e: Event) => {
      const text = (e as CustomEvent<{ text?: string }>).detail?.text;
      if (text?.trim()) insertIntoComposer(text.trim());
    };
    window.addEventListener("nb-composer-insert", onInsert);
    return () => window.removeEventListener("nb-composer-insert", onInsert);
  }, [panelBeside]);

  useQuotes({
    threadId: activeThread?.id ?? null,
    openMessage: (threadId, itemId) => {
      if (threadId !== selectedThreadIdRef.current) openById(threadId);
      setSearchJump({ threadId, itemId });
    },
    show: scroll.show,
  });

  // Scroll to a search hit, loading older messages until it is there.
  useEffect(() => {
    if (!searchJump || threadState?.thread.id !== searchJump.threadId) return;
    const { threadId, itemId } = searchJump;
    let cancelled = false;
    const isLoaded = () =>
      threadStateRef.current?.thread.id === threadId &&
      threadStateRef.current.timeline.some((x) => x.id === itemId);
    const jump = async () => {
      while (!isLoaded() && !cancelled && (await loadOlder(200)));
      if (!isLoaded() && !cancelled) {
        // The page on screen may come from the cache; look at the newest messages once.
        await fetchThread(threadId, undefined, 200);
      }
      if (cancelled) return;
      setSearchJump(null);
      if (!isLoaded()) {
        notify("That message is no longer in this thread", { tone: "warning" });
        return;
      }
      jumpToTimelineItem(itemId);
    };
    jump().catch((err) => {
      if (cancelled) return;
      setSearchJump(null);
      notify(`Could not load that message: ${errorText(err)}`, { tone: "danger" });
    });
    return () => {
      cancelled = true;
    };
  }, [searchJump, threadState?.thread.id]);

  // Optional Hands-Free Voice Auto-Read on completed assistant turns for the active thread
  useEffect(() => {
    if (EMBEDDED || !autoReadVoice || !threadState || turnRunning) return;
    const latest = [...threadState.timeline].reverse().find((x) => x.role === "assistant" && x.content.trim());
    if (!latest) return;
    if (lastSpokenAssistantIdRef.current === null) {
      lastSpokenAssistantIdRef.current = latest.id;
      return;
    }
    if (latest.id !== lastSpokenAssistantIdRef.current) {
      lastSpokenAssistantIdRef.current = latest.id;
      void speakMessageText(latest.id, latest.content).catch(() => {});
    }
  }, [autoReadVoice, threadState?.timeline, turnRunning]);

  const handleSelectGlobalSearchHit = (hit: GlobalSearchHit) => {
    setGlobalSearch(null);
    uncover();
    if (hit.thread_id) {
      openById(hit.thread_id);
      setSearchJump({ threadId: hit.thread_id, itemId: hit.item_id });
    } else {
      openProject(hit.project_id);
    }
  };

  return { handleSelectGlobalSearchHit };
}
