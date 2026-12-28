import { useRef, useState } from "react";
import { LINK, initialSelection } from "./shell";

/** Which project, thread and helper are open. */
export function useSelection() {
  const [firstSelection] = useState(initialSelection);
  /** Set once the first view has its data (or failed to load it). */
  const [viewLoaded, setViewLoaded] = useState(false);
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(firstSelection.projectId);
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(firstSelection.threadId);
  const selectedProjectIdRef = useRef<string | null>(selectedProjectId);
  const selectedThreadIdRef = useRef<string | null>(selectedThreadId);
  /** Counts what was opened. Who waits for an answer sees from it that the person went elsewhere meanwhile. */
  const selectionEpochRef = useRef(0);
  const hasInitializedSelectionRef = useRef(false);
  selectedProjectIdRef.current = selectedProjectId;
  selectedThreadIdRef.current = selectedThreadId;

  const [selectedLaneId, setSelectedLaneId] = useState<string | null>(LINK.laneId);
  const selectedLaneIdRef = useRef<string | null>(selectedLaneId);
  selectedLaneIdRef.current = selectedLaneId;

  return {
    firstSelection, viewLoaded, setViewLoaded, selectedProjectId, setSelectedProjectId, selectedThreadId, setSelectedThreadId,
    selectedProjectIdRef, selectedThreadIdRef, selectionEpochRef, hasInitializedSelectionRef, selectedLaneId, setSelectedLaneId,
    selectedLaneIdRef,
  };
}
