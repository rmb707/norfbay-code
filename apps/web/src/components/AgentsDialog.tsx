import { useEffect, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, Loader2, RefreshCw, Search, SquareTerminal } from "lucide-react";
import { errorText } from "../api";
import { agentsApi, isBusy, openAgents, useCodingAgents, type CodingAgent } from "../codingAgents";
import { AgentDetail } from "./AgentDetail";
import { AgentForm } from "./AgentForm";
import { AgentLogo } from "./AgentLogo";
import { Modal } from "./Modal";

/** The page for an agent that is on no list. No agent can have this as its id. */
const OWN = "/own";

/** Everything about coding agents: finding one, installing it, signing in and removing it. Opened with `openAgents`. */
export function AgentsDialog({ shown, onChanged, onUse }: {
  shown: string;
  /** The agents that can be chosen, or their models, changed. */
  onChanged: () => void;
  onUse: (provider: string, model: string) => void;
}) {
  const { list, error, load } = useCodingAgents(onChanged);
  const [query, setQuery] = useState("");
  const [fromList, setFromList] = useState(shown === "");
  const agent = list?.agents.find((a) => a.id === shown || a.built_in?.provider_id === shown);
  const go = (id: string) => {
    setFromList(true);
    openAgents(id);
  };
  // One that was removed has no page any more.
  const gone = !!list && !!shown && shown !== OWN && !agent;
  useEffect(() => {
    if (gone) openAgents("");
  }, [gone]);

  return (
    <Modal title="Coding agents" wide onClose={() => openAgents(null)}>
      <div data-agents={shown || "list"} className="flex h-[min(540px,calc(100dvh-9rem))] flex-col text-[12.5px] text-[var(--fg)]">
        {!list ? (
          <Waiting error={error} onRetry={load} />
        ) : shown === OWN || agent ? (
          <>
            <button
              type="button"
              data-escape={fromList || undefined}
              onClick={() => go("")}
              className="-ml-1.5 mb-2 inline-flex w-fit items-center gap-1 rounded-lg px-1.5 py-1 text-[12px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
            >
              <ChevronLeft className="size-3.5" /> All agents
            </button>
            <div className="-mx-1 min-h-0 flex-1 overflow-y-auto px-1 pb-1">
              {agent ? (
                <AgentDetail key={agent.id} agent={agent} reload={load} onChanged={onChanged} onUse={onUse} />
              ) : (
                <OwnAgent
                  onAdded={async (id) => {
                    await load();
                    onChanged();
                    go(id);
                  }}
                />
              )}
            </div>
          </>
        ) : (
          <AgentList agents={list.agents} outOfReach={!!list.out_of_reach} query={query} onQuery={setQuery} onPick={go} reload={load} />
        )}
      </div>
    </Modal>
  );
}

function Waiting({ error, onRetry }: { error: string; onRetry: () => void }) {
  if (!error) return <p role="status" className="m-auto flex items-center gap-2 text-[var(--fg-muted)]"><Loader2 className="size-4 animate-spin" /> Looking for agents…</p>;
  return (
    <div className="m-auto max-w-sm text-center">
      <p role="alert">The list of agents did not load. {error}</p>
      <button type="button" onClick={onRetry} className="mt-3 rounded-lg border border-[var(--border-strong)] px-3 py-1.5 font-medium hover:bg-[var(--surface-hover)]">Try again</button>
    </div>
  );
}

/** Where an agent stands, in a word or two. */
function stateOf(agent: CodingAgent): { text: string; tone?: "warning" | "danger" } | null {
  const { job, added } = agent;
  if (job?.error) return { text: "Did not work", tone: "danger" };
  if (job) return { text: { installing: "Installing…", checking: "Checking…", signing_in: "Signing in…", signing_out: "Signing out…" }[job.doing] };
  if (added?.said.signed_in === false) return { text: "Signed out", tone: "warning" };
  if (added?.said.problem) return { text: "Needs attention", tone: "warning" };
  if (agent.install?.update) return { text: "Update available" };
  return null;
}

function AgentList({ agents, outOfReach, query, onQuery, onPick, reload }: {
  agents: CodingAgent[];
  outOfReach: boolean;
  query: string;
  onQuery: (query: string) => void;
  onPick: (id: string) => void;
  reload: () => Promise<void>;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [asking, setAsking] = useState(false);
  const [problem, setProblem] = useState("");
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const matching = agents.filter((a) => {
    const text = `${a.name} ${a.id} ${a.description}`.toLowerCase();
    return words.every((word) => text.includes(word));
  });
  const yours = matching.filter((a) => a.added || a.built_in?.installed);
  const found = matching.filter((a) => a.found);
  const rest = matching.filter((a) => !yours.includes(a) && !found.includes(a));

  /** Arrow keys go through the list from the search box, like in the other lists of the app. */
  const onKeyDown = (e: React.KeyboardEvent) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (!step) return;
    const rows = [...(box.current?.querySelectorAll<HTMLElement>("[data-agent]") ?? [])];
    const at = rows.indexOf(document.activeElement as HTMLElement) + step;
    e.preventDefault();
    if (at < 0) box.current?.querySelector("input")?.focus();
    else rows[Math.min(at, rows.length - 1)]?.focus();
  };

  const refresh = async () => {
    setAsking(true);
    setProblem("");
    try {
      await agentsApi.refresh();
      await reload();
    } catch (e) {
      setProblem(errorText(e));
    } finally {
      setAsking(false);
    }
  };

  const group = (title: string, entries: CodingAgent[]) =>
    entries.length > 0 && (
      <section>
        <h3 className="px-2 pt-2.5 pb-1 text-[11px] font-medium text-[var(--fg-subtle)]">{title}</h3>
        <ul>
          {entries.map((a) => {
            const state = stateOf(a);
            return (
              <li key={a.id}>
                <button
                  type="button"
                  data-agent={a.id}
                  onClick={() => onPick(a.id)}
                  className="group flex w-full items-center gap-3 rounded-xl px-2 py-2 text-left hover:bg-[var(--surface-hover)]"
                >
                  <AgentLogo id={a.id} name={a.name} has={a.logo} className="size-5" />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate font-medium">{a.name}</span>
                    <span className={`block truncate text-[11px] text-[var(--fg-muted)] ${a.description ? "" : "font-mono text-[10.5px]"}`}>{a.description || a.added?.command}</span>
                  </span>
                  {isBusy(a) && <Loader2 aria-hidden className="size-3.5 shrink-0 animate-spin text-[var(--fg-subtle)]" />}
                  {state && (
                    <span className={`shrink-0 text-[11px] ${state.tone === "danger" ? "text-[var(--danger)]" : state.tone ? "text-[var(--warning)]" : "text-[var(--fg-muted)]"}`}>
                      {state.text}
                    </span>
                  )}
                  <ChevronRight aria-hidden className="size-3.5 shrink-0 text-[var(--fg-subtle)] opacity-60 group-hover:opacity-100" />
                </button>
              </li>
            );
          })}
        </ul>
      </section>
    );

  return (
    <div ref={box} onKeyDown={onKeyDown} className="flex min-h-0 flex-1 flex-col">
      <label className="flex h-9 shrink-0 items-center gap-2 rounded-xl border border-[var(--border-strong)] bg-[var(--bg)] px-3 focus-within:border-[var(--accent)] touch:h-11">
        <Search aria-hidden className="size-3.5 shrink-0 text-[var(--fg-subtle)]" />
        <input
          type="search"
          autoFocus={window.matchMedia("(hover: hover)").matches}
          aria-label="Search agents"
          placeholder={`Search ${agents.length} agents`}
          value={query}
          onChange={(e) => onQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && words.length && matching[0]) onPick((yours[0] ?? found[0] ?? rest[0]).id);
          }}
          className="min-w-0 flex-1 bg-transparent text-[13px] placeholder:text-[var(--fg-subtle)] focus:outline-none"
        />
      </label>
      <div className="-mx-2 mt-1 min-h-0 flex-1 overflow-y-auto">
        {group("Your agents", yours)}
        {group("On this computer", found)}
        {group(yours.length || found.length ? "More agents" : "All agents", rest)}
        {!matching.length && <p role="status" className="px-2 py-6 text-center text-[var(--fg-muted)]">No agent matches “{query.trim()}”. You can add it below if you have it.</p>}
      </div>
      <div className="-mx-2 flex flex-wrap items-center gap-x-3 border-t border-[var(--border)] pt-2">
        <button type="button" data-agent={OWN} onClick={() => onPick(OWN)} className="flex items-center gap-2 rounded-lg px-2 py-1.5 font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)] touch:min-h-11">
          <SquareTerminal aria-hidden className="size-3.5" /> Add one that isn’t listed
        </button>
        {(outOfReach || problem) && (
          <span className="ml-auto flex items-center gap-1 px-2 text-[11px] text-[var(--fg-muted)]">
            <span role="status" title={problem || undefined}>The newest list can’t be reached.</span>
            <button type="button" disabled={asking} onClick={() => void refresh()} className="flex items-center gap-1 rounded-md px-1.5 py-1 font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)] disabled:opacity-60 touch:min-h-11">
              <RefreshCw aria-hidden className={`size-3 ${asking ? "animate-spin" : ""}`} /> Try again
            </button>
          </span>
        )}
      </div>
    </div>
  );
}

function OwnAgent({ onAdded }: { onAdded: (id: string) => Promise<void> }) {
  return (
    <div className="space-y-4">
      <div>
        <h3 className="text-[15px] font-semibold tracking-[-0.01em]">Add your own agent</h3>
        <p className="mt-1 leading-relaxed text-[var(--fg-muted)]">
          Any agent works that other editors can start through the Agent Client Protocol. Its instructions say which command to
          use there, often one that ends in <code className="font-mono text-[11.5px]">acp</code>.
        </p>
      </div>
      <AgentForm save="Add" onSave={async (agent) => onAdded((await agentsApi.add(agent)).id)} />
    </div>
  );
}
