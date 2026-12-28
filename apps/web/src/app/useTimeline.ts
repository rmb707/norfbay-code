import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { errorText } from "../api";
import { turnOnScreen } from "../liveTurn";
import { hasOlderMessages, loadOlderPage, prependPage } from "../threadTimeline";
import { useUnsent } from "../outbox";
import { useShownPart } from "../hooks/useShownPart";
import { useTimelineScroll } from "../hooks/useTimelineScroll";
import { foldsThoughts } from "../workLog";
import { feedItems, leads, setLed, useFeedLevel, useLed } from "../led";
import { NONE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useTurns } from "./useTurns";
import type { useShownThread } from "./useShownThread";

/** The conversation on screen: how much of it, what is running and where one reads. */
export function useTimeline({
  notify, selectedThreadId, threadStateRef, showThreadState, tree, threadState, turnsRef, liveTurnCountRef, activeStageKey,
  activeThread, activeState,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "threadStateRef" | "showThreadState" | "tree" | "threadState"> &
  Pick<ReturnType<typeof useTurns>, "turnsRef" | "liveTurnCountRef"> &
  Pick<ReturnType<typeof useShownThread>, "activeStageKey" | "activeThread" | "activeState">) {
  const [loadingOlderMessages, setLoadingOlderMessages] = useState(false);

  /** Load the messages before the oldest one on screen. False when there are none. */
  const loadOlder = async (limit: number): Promise<boolean> => {
    const st = threadStateRef.current;
    if (!st || !hasOlderMessages(st)) return false;
    const older = await loadOlderPage(st, limit);
    const current = threadStateRef.current;
    if (!current || current.thread.id !== st.thread.id) return false;
    const next = prependPage(current, older);
    showThreadState(next);
    return next.timeline.length > st.timeline.length;
  };

  const loadingOlderRef = useRef(false);
  const handleLoadEarlier = async () => {
    const st = threadStateRef.current;
    if (!st || loadingOlderRef.current) return;
    if (st.timeline.length > visibleTimelineCount) {
      scroll.hold();
      setVisibleTimelineCount(visibleTimelineCount + 40);
      return;
    }
    if (!hasOlderMessages(st)) return;
    loadingOlderRef.current = true;
    setLoadingOlderMessages(true);
    try {
      if (await loadOlder(100)) {
        scroll.hold();
        setVisibleTimelineCount((c) => c + 40);
      }
    } catch (err) {
      notify(`Could not load earlier messages: ${errorText(err)}`, { tone: "danger" });
    } finally {
      loadingOlderRef.current = false;
      setLoadingOlderMessages(false);
    }
  };
  const [viewportItemId, setViewportItemId] = useState<string | null>(null);

  const scroll = useTimelineScroll(activeStageKey, () => void handleLoadEarlier());
  const isMasterView = activeThread?.kind === "master";
  const localStreaming = activeThread ? (turnsRef.current[activeThread.id] ?? null) : null;
  // Hydrate server-side live runs too so clicking ANY running thread (even across reloads or other clients)
  // IMMEDIATELY renders the full Live Work Activity Rail!
  useLayoutEffect(() => setLed(tree), [tree]);
  const led = useLed(selectedThreadId);
  const [feedLevel, showFeed] = useFeedLevel(selectedThreadId);
  /** A master's chat has what it says to the person. Its steps and what its threads write to it show on request. */
  const feed = activeThread && leads(activeThread) ? feedLevel : "full";
  const isQuiet = feed !== "full";
  const backendActiveRun = threadState?.active_run ?? null;
  const activeStreaming = useMemo(
    () => turnOnScreen(activeThread?.id ?? null, localStreaming, backendActiveRun),
    [localStreaming, backendActiveRun, activeThread?.id],
  );
  const turnRunning = Boolean(activeStreaming && !activeStreaming.over);
  /** What it does until its next reply. Stop ends that too. */
  const between = turnRunning ? null : (threadState?.goes_on ?? null);
  /** The conversation without the messages the agent hasn't read yet. Those stand below what it is writing. */
  const readTimeline = useMemo(() => {
    const entries = activeState?.timeline ?? NONE;
    const unread = activeStreaming?.unread ?? NONE;
    const read = unread.length > 0 ? entries.filter((item) => !unread.includes(item.id)) : entries;
    return feedItems(read, feed);
  }, [activeState?.timeline, activeStreaming?.unread, feed]);
  const [visibleTimelineCount, setVisibleTimelineCount] = useShownPart(activeStageKey, readTimeline, scroll.isFollowing);
  const [findOpen, setFindOpen] = useState(false);
  const [findItemId, setFindItemId] = useState<string | null>(null);
  const [findWords, setFindWords] = useState<RegExp>();

  useEffect(() => setFindOpen(false), [selectedThreadId]);

  const jumpToTimelineItem = (itemId: string) => {
    const items = threadStateRef.current?.timeline ?? activeState?.timeline ?? [];
    const at = items.findIndex((it) => it.id === itemId);
    if (at < 0) return;
    if (isQuiet && !readTimeline.some((item) => item.id === itemId)) showFeed("full");
    setVisibleTimelineCount((c) => Math.max(c, items.length - at + 6));
    scroll.showRow(items[at].role === "reasoning" && foldsThoughts(items[at + 1]) ? items[at + 1].id : itemId);
  };
  const isAnyStreaming = liveTurnCountRef.current > 0 || Boolean(backendActiveRun);
  const unsent = useUnsent();
  const unsentHere = useMemo(() => unsent.filter((message) => message.threadId === selectedThreadId), [unsent, selectedThreadId]);
  const queuedThoughts = useMemo(() => {
    const all = activeState?.queued_thoughts ?? [];
    if (!activeThread || activeThread.kind === "master") return all;
    return all.filter((q) => q.thread_id === activeThread.id);
  }, [activeState?.queued_thoughts, activeThread?.id, activeThread?.kind]);

  const timeline = activeState?.timeline ?? [];

  return {
    loadingOlderMessages, loadOlder, handleLoadEarlier, setViewportItemId, viewportItemId, scroll, isMasterView, led, showFeed,
    feed, isQuiet, activeStreaming, turnRunning, between, readTimeline, setVisibleTimelineCount, visibleTimelineCount, findOpen,
    setFindOpen, setFindItemId, findItemId, setFindWords, findWords, jumpToTimelineItem, isAnyStreaming, unsentHere,
    queuedThoughts, timeline,
  };
}
