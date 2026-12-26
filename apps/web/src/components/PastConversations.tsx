import { Loader2 } from "lucide-react";
import { useEffect, useState } from "react";
import { errorText } from "../api";
import { agentsApi, openAgents, type PastConversation, useCodingAgents } from "../codingAgents";
import { ago } from "../pulls/pulls";
import type { Thread } from "../types";
import { AgentLogo } from "./AgentLogo";
import { Modal } from "./Modal";

const nothing = () => {};

/** What someone asked an agent in this project outside NB Code. Opening one goes on with it as a thread. */
export function PastConversations({ projectId, projectTitle, onOpenThread, onClose }: {
  projectId: string;
  projectTitle: string;
  onOpenThread: (thread: Thread) => void;
  onClose: () => void;
}) {
  const { list, error: listError } = useCodingAgents(nothing);
  const agents = (list?.agents ?? []).filter((agent) => agent.added?.said.signed_in);
  const [picked, setPicked] = useState("");
  const agent = agents.find((one) => one.id === picked) ?? agents[0];
  const [found, setFound] = useState<{ id: string; conversations: PastConversation[] | null } | null>(null);
  const [error, setError] = useState("");
  const [opening, setOpening] = useState("");

  const id = agent?.id;
  useEffect(() => {
    if (!id) return;
    let alive = true;
    setFound(null);
    setError("");
    agentsApi.conversations(id, projectId).then(
      ({ conversations }) => alive && setFound({ id, conversations }),
      (e) => alive && setError(errorText(e)),
    );
    return () => {
      alive = false;
    };
  }, [id, projectId]);

  const open = async (conversation: PastConversation) => {
    setOpening(conversation.id);
    setError("");
    try {
      onOpenThread((await agentsApi.openConversation(id!, projectId, conversation)).thread);
    } catch (e) {
      setError(errorText(e));
      setOpening("");
    }
  };

  const note = (text: string) => <p role="status" className="py-10 text-center text-[var(--fg-muted)]">{text}</p>;
  return (
    <Modal title="Earlier agent conversations" onClose={onClose} wide>
      <div data-past-conversations="true" className="space-y-3 text-xs">
        <p className="text-[var(--fg-muted)]">What was asked in {projectTitle} from a terminal or an editor. Open one to go on with it here.</p>
        {agents.length > 1 && (
          <div role="group" aria-label="Agent" className="flex flex-wrap gap-1.5">
            {agents.map((one) => (
              <button
                key={one.id}
                type="button"
                aria-pressed={one.id === id}
                onClick={() => setPicked(one.id)}
                className={`inline-flex h-8 items-center gap-1.5 rounded-lg px-2.5 font-medium touch:min-h-11 ${one.id === id ? "bg-[var(--accent-soft)] text-[var(--accent)]" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]"}`}
              >
                <AgentLogo id={one.id} name={one.name} has={one.logo} /> {one.name}
              </button>
            ))}
          </div>
        )}
        {(error || listError) && <p role="alert" className="whitespace-pre-wrap text-[var(--danger)] [overflow-wrap:anywhere]">{error || listError}</p>}
        {list && !agent ? (
          <div className="py-10 text-center text-[var(--fg-muted)]">
            <p>No agent that keeps its conversations is signed in here.</p>
            <button
              type="button"
              onClick={() => {
                onClose();
                openAgents();
              }}
              className="mt-2 font-medium text-[var(--accent)] hover:underline touch:min-h-11"
            >
              Coding agents
            </button>
          </div>
        ) : !found ? (
          !error && !listError && note(agent ? `Asking ${agent.name}…` : "Looking for agents…")
        ) : !found.conversations ? (
          note(`${agent.name} doesn't tell NB Code which conversations it has.`)
        ) : found.conversations.length === 0 ? (
          note(`${agent.name} has no conversations in this project.`)
        ) : (
          <ul className="-mx-1 max-h-[min(420px,50vh)] space-y-0.5 overflow-y-auto">
            {found.conversations.map((one) => (
              <li key={one.id}>
                <button type="button" data-past-conversation={one.id} disabled={!!opening} onClick={() => void open(one)} className="nb-menu-row disabled:opacity-60">
                  <span className="min-w-0 flex-1 truncate font-medium text-[var(--fg)]">{one.title}</span>
                  <span className="shrink-0 text-[11px] text-[var(--fg-subtle)]">
                    {one.thread_id ? "Already a thread" : one.updated_at ? ago(one.updated_at) : ""}
                  </span>
                  {opening === one.id && <Loader2 aria-label="Opening" className="size-3.5 shrink-0 animate-spin text-[var(--fg-muted)]" />}
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </Modal>
  );
}
