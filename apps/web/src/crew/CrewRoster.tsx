import { useState } from "react";
import { Pencil, Plus } from "lucide-react";
import { errorText } from "../api";
import { Modal } from "../components/Modal";
import { Tooltip } from "../components/Tooltip";
import { commandOf, crewApi, isAtWork, isOffered, loadCrew, showCrewForm, useAway, useCrew, useDrafts, type CrewMember } from "./crew";

/** Everyone who can be called: what each does, what goes on, and how to call them. Then who waits to be saved, and who was taken out. */
export function CrewRoster({ projectId, onAsk, onClose }: { projectId: string | null; onAsk: (member: CrewMember) => void; onClose: () => void }) {
  const crew = useCrew().filter((member) => isOffered(member, projectId));
  const [drafts, away] = [useDrafts(), useAway()];
  const [problem, setProblem] = useState("");
  return (
    <Modal title="Agents" wide onClose={onClose}>
      <div data-crew-roster={crew.length} className="space-y-3 text-[12px] text-[var(--fg)]">
        <p className="leading-relaxed text-[var(--fg-muted)]">
          Begin a message with a name, such as <Typed>/bugs</Typed> or <Typed>@bugs</Typed>, in any thread. Several names start several agents, and <Typed>/spawn</Typed> gives a task to whoever builds.
        </p>
        <ul className="-mx-2">
          {crew.map((member) => {
            const open = member.tasks.filter(isAtWork).length;
            const notes = [open > 0 && `${open} at work`, member.lessons.length > 0 && `${member.lessons.length} ${member.lessons.length === 1 ? "lesson" : "lessons"} learned`].filter(Boolean).join(" · ");
            return (
              <li key={member.id} className="flex items-center rounded-lg pr-1 transition-colors hover:bg-[var(--surface-hover)]">
                <button type="button" data-crew-pick={member.name} onClick={() => (onClose(), onAsk(member))} className="flex min-w-0 flex-1 items-baseline gap-3 px-2 py-2 text-left touch:min-h-11">
                  <span className="w-24 shrink-0 truncate text-[12.5px] font-medium">{member.name}</span>
                  <span className="min-w-0 flex-1 leading-snug text-[var(--fg-muted)]">
                    {member.does}
                    {notes && <span className="block text-[11px] text-[var(--fg-subtle)]">{notes}</span>}
                  </span>
                  <span className="hidden shrink-0 font-mono text-[11px] text-[var(--fg-subtle)] sm:block">{commandOf(member)}</span>
                </button>
                <Tooltip label={`Edit ${member.name}`} side="left">
                  <button type="button" data-crew-edit={member.name} onClick={() => showCrewForm({ member })} className="nb-tool-btn shrink-0">
                    <Pencil className="h-3.5 w-3.5" />
                  </button>
                </Tooltip>
              </li>
            );
          })}
          <li>
            <button
              type="button"
              data-crew-new="true"
              onClick={() => showCrewForm({})}
              className="flex w-full items-center gap-1.5 rounded-lg px-2 py-2 text-left font-medium text-[var(--accent)] transition-colors hover:bg-[var(--surface-hover)] touch:min-h-11"
            >
              <Plus className="h-3.5 w-3.5" /> Make your own
            </button>
          </li>
        </ul>
        {drafts.length > 0 && (
          <section className="space-y-1.5">
            <h3 className="text-[11px] font-medium text-[var(--fg-muted)]">Not saved yet</h3>
            <ul data-crew-drafts={drafts.length} className="space-y-1">
              {drafts.map((draft) => (
                <li key={draft.member.id}>
                  <button type="button" data-crew-draft-open={draft.member.name} onClick={() => showCrewForm({ draft })} className="flex w-full items-center gap-3 rounded-[14px] border border-dashed border-[var(--border-strong)] px-3 py-2 text-left transition hover:bg-[var(--surface-hover)]">
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-medium">{draft.member.name}</span>
                      <span className="block truncate text-[11px] text-[var(--fg-muted)]">{draft.member.does}</span>
                    </span>
                    <span className="shrink-0 text-[11px] text-[var(--fg-subtle)]">{draft.changes ? "a change" : "a draft"}</span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}
        {away.length > 0 && (
          <p data-crew-away={away.length} className="text-[11.5px] text-[var(--fg-subtle)]">
            Taken out:{" "}
            {away.map((member) => (
              <button
                key={member.id}
                type="button"
                data-crew-back={member.name}
                onClick={() => void crewApi.bringBack(member.id).then(loadCrew).catch((err) => setProblem(errorText(err)))}
                className="mr-1 rounded-md px-1.5 py-0.5 text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
              >
                bring back {member.name}
              </button>
            ))}
          </p>
        )}
        {problem && (
          <p role="alert" className="text-[var(--danger)] [overflow-wrap:anywhere]">
            {problem}
          </p>
        )}
      </div>
    </Modal>
  );
}

const Typed = ({ children }: { children: string }) => <span className="font-mono text-[11.5px] text-[var(--fg)]">{children}</span>;
