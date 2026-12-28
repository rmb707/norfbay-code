import { useEffect, useState } from "react";
import type { useSelection } from "./useSelection";

/** The project note and the searches of notes and code in the side panel. */
export function useNoteSearch({ selectedProjectId }: Pick<ReturnType<typeof useSelection>, "selectedProjectId">) {
  const [repowiseReindexing, setRepowiseReindexing] = useState(false);

  const [recallLoading, setRecallLoading] = useState(false);
  const [recallError, setRecallError] = useState<string | null>(null);
  const [rwLoading, setRwLoading] = useState(false);
  const [rwError, setRwError] = useState<string | null>(null);

  // Workspace Context Inspector tools
  /** The project note as edited here. Null while it is untouched. */
  const [cardDraft, setCardDraft] = useState<string | null>(null);
  const [savingCard, setSavingCard] = useState(false);
  const [recallQ, setRecallQ] = useState("");
  const [recallOut, setRecallOut] = useState<{
    backend: string;
    reranked: boolean;
    hits: Array<{ source: string; path_or_id: string; snippet: string; score: number }>;
  } | null>(null);
  const [rwQ, setRwQ] = useState("");
  const [rwOut, setRwOut] = useState<string | null>(null);

  // Clear cross-project search state when switching projects
  useEffect(() => {
    setRecallQ("");
    setRecallOut(null);
    setRecallError(null);
    setRwQ("");
    setRwOut(null);
    setRwError(null);
  }, [selectedProjectId]);

  return {
    repowiseReindexing, setRepowiseReindexing, recallLoading, setRecallLoading, setRecallError, recallError, rwLoading,
    setRwLoading, setRwError, rwError, setCardDraft, cardDraft, setSavingCard, savingCard, recallQ, setRecallQ, setRecallOut,
    recallOut, rwQ, setRwQ, setRwOut, rwOut,
  };
}
