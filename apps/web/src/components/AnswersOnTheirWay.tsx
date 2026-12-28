import { useEffect, useState } from "react";
import { X } from "lucide-react";
import { dismissRefusal, resumeAnswers, useRefusal, useUnsaved, useWaitingSince } from "../answers";

/** A good connection is faster than this, and shows nothing. */
const SHOWN_AFTER_MS = 1_500;

/** Says when a yes, a no or an answer hasn't reached NB Code yet, so that nobody takes it for done. */
export function AnswersOnTheirWay() {
  const since = useWaitingSince();
  const refusal = useRefusal();
  const isUnsaved = useUnsaved();
  const [isSlow, setSlow] = useState(false);

  useEffect(resumeAnswers, []);
  useEffect(() => {
    setSlow(false);
    if (!since) return;
    const timer = window.setTimeout(() => setSlow(true), Math.max(0, since + SHOWN_AFTER_MS - Date.now()));
    return () => window.clearTimeout(timer);
  }, [since]);

  const isWaiting = isSlow && since > 0;
  if (!isWaiting && !refusal) return null;
  return (
    <div
      role="status"
      data-answer-waiting={isWaiting ? "" : undefined}
      data-answer-refused={refusal ? "" : undefined}
      className="fixed left-1/2 top-[calc(env(safe-area-inset-top)+0.75rem)] z-[200] flex w-max max-w-[calc(100vw-1.5rem)] -translate-x-1/2 items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)] px-3 py-2 text-sm text-[var(--fg)] shadow-lg"
    >
      <span>{refusal ? `Your answer was not taken. ${refusal}` : `Your answer hasn’t arrived yet. NB Code keeps sending it${isUnsaved ? " while this page is open" : ""}.`}</span>
      {!isWaiting && (
        <button type="button" aria-label="Dismiss" onClick={dismissRefusal} className="grid size-11 shrink-0 place-items-center rounded-lg">
          <X className="size-4" />
        </button>
      )}
    </div>
  );
}
