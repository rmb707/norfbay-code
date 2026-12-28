import { useEffect, useLayoutEffect, useRef } from "react";
import { SHOWN_AT_FIRST } from "../hooks/useShownPart";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";

/** Which threads were seen last, and how much of one shows when it opens. */
export function useReadingPlace({
  selectedThreadId, threadStateRef, activeStageKey, scroll, setVisibleTimelineCount,
}: Pick<ReturnType<typeof useSelection>, "selectedThreadId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "threadStateRef"> &
  Pick<ReturnType<typeof useShownThread>, "activeStageKey"> &
  Pick<ReturnType<typeof useTimeline>, "scroll" | "setVisibleTimelineCount">) {
  /** Threads by when they were last opened, newest first. */
  const visitedRef = useRef<string[]>([]);

  useEffect(() => {
    if (!selectedThreadId) return;
    visitedRef.current = [selectedThreadId, ...visitedRef.current.filter((x) => x !== selectedThreadId)].slice(0, 50);
  }, [selectedThreadId]);

  useLayoutEffect(() => {
    const items = threadStateRef.current?.timeline ?? [];
    const place = activeStageKey ? scroll.placeIn(activeStageKey) : undefined;
    const at = place ? items.findIndex((it) => it.id === place) : -1;
    setVisibleTimelineCount(at < 0 ? SHOWN_AT_FIRST : Math.max(SHOWN_AT_FIRST, items.length - at + 6));
  }, [activeStageKey]);

  return { visitedRef };
}
