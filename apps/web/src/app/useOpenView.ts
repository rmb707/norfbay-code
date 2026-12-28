import { useEffect, useReducer } from "react";
import { uncover } from "../components/FullWindow";
import type { useSelection } from "./useSelection";
import type { useRoute } from "./useRoute";
import type { useModels } from "./useModels";
import type { useNoteSearch } from "./useNoteSearch";
import type { useRefresh } from "./useRefresh";

/** Loads what was just selected. */
export function useOpenView({
  selectedThreadId, selectedProjectId, selectedLaneId, providerId, ensureModels, setCardDraft, openSelected, refreshLane,
}: Pick<ReturnType<typeof useSelection>, "selectedThreadId" | "selectedProjectId" | "selectedLaneId"> &
  Pick<ReturnType<typeof useRoute>, "providerId"> &
  Pick<ReturnType<typeof useModels>, "ensureModels"> &
  Pick<ReturnType<typeof useNoteSearch>, "setCardDraft"> &
  Pick<ReturnType<typeof useRefresh>, "openSelected" | "refreshLane">) {
  // A thread knows its project, which may only be learned from the answer.
  const openedProjectId = selectedThreadId ? null : selectedProjectId;
  const [loadAttempt, loadAgain] = useReducer((n: number) => n + 1, 0);
  useEffect(() => {
    const ctrl = new AbortController();
    void openSelected(ctrl.signal);
    return () => ctrl.abort();
  }, [openedProjectId, selectedThreadId, loadAttempt]);

  useEffect(() => ensureModels(providerId), [providerId]);

  useEffect(() => setCardDraft(null), [selectedProjectId]);
  // Another thread was chosen, so it is the one to see.
  useEffect(() => void uncover(), [selectedThreadId]);

  useEffect(() => {
    if (selectedLaneId && selectedProjectId) void refreshLane(selectedProjectId, selectedLaneId);
  }, [selectedLaneId, selectedProjectId]);

  return { loadAgain };
}
