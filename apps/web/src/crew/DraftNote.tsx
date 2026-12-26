import { showCrewForm, useDrafts } from "./crew";

/** Says in a thread that its agent suggests another one, which the person can look at from here. */
export function DraftNote({ id, text }: { id?: string; text: string }) {
  const draft = useDrafts().find(({ member }) => member.id === id);
  return (
    <div data-crew-draft-note={id} className="flex items-center gap-3 py-2 text-[11px] text-[var(--fg-subtle)]">
      <div className="h-px min-w-4 flex-1 bg-[var(--border)]" />
      <span>{text}</span>
      {draft && (
        <button type="button" onClick={() => showCrewForm({ draft })} className="shrink-0 rounded-md px-1.5 py-0.5 font-medium text-[var(--accent)] transition hover:bg-[var(--surface-hover)] touch:min-h-11">
          Look at it
        </button>
      )}
      <div className="h-px min-w-4 flex-1 bg-[var(--border)]" />
    </div>
  );
}
