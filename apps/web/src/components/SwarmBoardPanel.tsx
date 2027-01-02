import { ProjectDirections } from "./ProjectDirections";
import { ProjectManagerCard } from "./ProjectManagerCard";
import { NorfBayMonogram } from "./NBCodeLogo";
import type { ProjectChat } from "./ProjectTabs";
import { MissionControl } from "./MissionControl";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { BookOpen, Bot, CheckCircle2, LayoutDashboard, ListChecks, Lock, Megaphone, Plus, RefreshCw, StickyNote, X } from "lucide-react";
import { api, errorText } from "../api";
import type { SwarmReview, SwarmSnapshot } from "../types";
import { Tooltip } from "./Tooltip";

type StudioView = "overview" | "bots" | "direction";

const STATUSES = [
  ["open", "Open"],
  ["claimed", "In progress"],
  ["blocked", "Blocked"],
  ["done", "Done"],
] as const;

/** A line of text to add. It stays in the box until it is saved. */
function AddLine({ label, placeholder, onAdd }: { label: string; placeholder: string; onAdd: (text: string) => Promise<boolean> }) {
  const [text, setText] = useState("");
  const [saving, setSaving] = useState(false);
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (!text.trim() || saving) return;
        setSaving(true);
        void onAdd(text.trim()).then((saved) => {
          if (saved) setText("");
          setSaving(false);
        });
      }}
      className="mt-2 flex items-center gap-1"
    >
      <input
        value={text}
        onChange={(e) => setText(e.target.value)}
        aria-label={label}
        placeholder={placeholder}
        className="h-7 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 text-[11.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none"
      />
      <Tooltip label={label}>
        <button type="submit" disabled={!text.trim() || saving} className="nb-tool-btn">
          {saving ? <RefreshCw className="h-3.5 w-3.5 motion-safe:animate-spin" /> : <Plus className="h-3.5 w-3.5" />}
        </button>
      </Tooltip>
    </form>
  );
}

function Section({ icon, title, count, empty, wide, add, children }: { icon: ReactNode; title: string; count: number; empty: string; wide?: boolean; add?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title} className={`rounded-xl border border-[var(--border)] bg-[var(--surface)] p-2.5 ${wide ? "@xl:col-span-2" : ""}`}>
      <h4 className="mb-1.5 flex items-center gap-1.5 font-semibold text-[var(--fg)]">
        {icon}
        {title}
        {count > 0 && <span className="font-normal tabular-nums text-[var(--fg-subtle)]">{count}</span>}
      </h4>
      <div className="max-h-32 space-y-1 overflow-y-auto text-[11.5px]">
        {count === 0 ? <p className="text-[var(--fg-subtle)]">{empty}</p> : children}
      </div>
      {add}
    </section>
  );
}

/** What another agent said after checking an entry. */
function Verdict({ verdict, reviewer, review }: SwarmReview) {
  if (!verdict) return null;
  const right = verdict === "confirmed";
  return (
    <div className={`text-[11px] [overflow-wrap:anywhere] ${right ? "text-[var(--success)]" : "text-[var(--danger)]"}`}>
      {right ? "Confirmed" : "Wrong"} by {reviewer}: {review}
    </div>
  );
}

/** What the agents of a project tell each other, so two of them don't do the same work. */
export function SwarmBoardPanel({ projectId, chat, openChat }: { projectId: string; chat?: ProjectChat; openChat?: () => void }) {
  const [board, setBoard] = useState<SwarmSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [direction, setDirection] = useState("Loading…");
  const [fleet, setFleet] = useState("Loading…");
  const [studioView, setStudioView] = useState<StudioView>("overview");
  const [focusedBotId, setFocusedBotId] = useState("");
  const [botCount, setBotCount] = useState(0);
  const [directionCount, setDirectionCount] = useState(0);

  useEffect(() => {
    setStudioView("overview");
    setFocusedBotId("");
    setBotCount(0);
    setDirectionCount(0);
    setDirection("Loading…");
    setFleet("Loading…");
  }, [projectId]);

  // A worker return and a local action can both refresh the tracker.
  const request = useRef(0);
  const load = useCallback(async () => {
    const current = ++request.current;
    setLoading(true);
    try {
      const snapshot = await api.swarmSnapshot(projectId);
      if (request.current !== current) return;
      setBoard(snapshot);
      setError(null);
    } catch (err) {
      if (request.current !== current) return;
      setError(`The board could not be loaded: ${errorText(err)}`);
    } finally {
      if (request.current === current) setLoading(false);
    }
  }, [projectId]);

  useEffect(() => {
    void load();
    const onUpdated = (e: Event) => {
      const changed = (e as CustomEvent<{ project_id?: string }>).detail?.project_id;
      if (!changed || changed === projectId) void load();
    };
    window.addEventListener("nb-swarm-updated", onUpdated);
    return () => window.removeEventListener("nb-swarm-updated", onUpdated);
  }, [projectId, load]);

  const save = async (failed: string, action: () => Promise<unknown>) => {
    try {
      await action();
    } catch (err) {
      setError(`${failed}: ${errorText(err)}`);
      return false;
    }
    void load();
    return true;
  };

  const addNote = (text: string) => {
    const [, topic, content] = /^([^\s:]{1,24}):\s*(.+)$/.exec(text) ?? [null, "general", text];
    return save("The note was not saved", () => api.swarmTool(projectId, "nb_swarm_note", { topic, author: "owner", content }));
  };

  if (!board && !error) return <div role="status" className="py-6 text-center text-xs text-[var(--fg-subtle)]">Loading the board…</div>;

  if (chat && openChat && board) {
    const m = board.mission;
    const openBotsStudio = (botId?: string) => {
      if (botId !== undefined) setFocusedBotId(botId);
      setStudioView("bots");
    };
    return (
      <div className="nb-deck" data-studio-view={studioView}>
        <header className="studio-head">
          <div className="studio-brand">
            <i aria-hidden>
              <NorfBayMonogram className="h-5 w-7" />
            </i>
            <div>
              <small>NorfBay Studio</small>
              <h1>{chat.title}</h1>
            </div>
          </div>
          <div className="studio-metrics" role="group" aria-label="Project overview">
            <div>
              <button
                type="button"
                className="studio-metric"
                aria-pressed={studioView === "overview"}
                onClick={() => setStudioView("overview")}
              >
                <span className="studio-metric-label">{m ? `Milestone ${m.revision}` : "Milestone"}</span>
                <span className="studio-metric-value">
                  {error
                    ? "Refresh failed"
                    : !m
                      ? "Set vision"
                      : m.accepted
                        ? "Accepted"
                        : `${m.done}/${m.tasks.length} verified`}
                </span>
              </button>
            </div>
            <div>
              <button
                type="button"
                className="studio-metric"
                aria-pressed={studioView === "direction"}
                onClick={() => setStudioView("direction")}
              >
                <span className="studio-metric-label">Direction</span>
                <span className="studio-metric-value">{direction}</span>
              </button>
            </div>
            <div>
              <button
                type="button"
                className="studio-metric"
                aria-pressed={studioView === "bots"}
                onClick={() => setStudioView("bots")}
              >
                <span className="studio-metric-label">Bots</span>
                <span className="studio-metric-value">{fleet}</span>
              </button>
            </div>
          </div>
        </header>

        <nav className="studio-nav" aria-label="Studio workspace">
          <button
            type="button"
            data-view="overview"
            aria-current={studioView === "overview" ? "page" : undefined}
            onClick={() => setStudioView("overview")}
          >
            <LayoutDashboard size={14} aria-hidden />
            <span>Overview</span>
          </button>
          <button
            type="button"
            data-view="bots"
            aria-current={studioView === "bots" ? "page" : undefined}
            onClick={() => setStudioView("bots")}
          >
            <Bot size={14} aria-hidden />
            <span>Bots Studio</span>
            {botCount > 0 && <small>{botCount}</small>}
          </button>
          <button
            type="button"
            data-view="direction"
            aria-current={studioView === "direction" ? "page" : undefined}
            onClick={() => setStudioView("direction")}
          >
            <BookOpen size={14} aria-hidden />
            <span>Direction</span>
            {directionCount > 0 && <small>{directionCount}</small>}
          </button>
        </nav>

        {studioView === "overview" && (
          <div className="studio-grid">
            <aside className="studio-rail" aria-label="Project direction and management">
              <ProjectDirections
                projectId={projectId}
                onReadout={setDirection}
                onCount={setDirectionCount}
                onOpenStudio={() => setStudioView("direction")}
              />
              <ProjectManagerCard
                projectId={projectId}
                inspect={chat.inspect}
                onReadout={setFleet}
                onCount={setBotCount}
                selectedBotId={focusedBotId}
                onSelectBotId={setFocusedBotId}
                onOpenStudio={openBotsStudio}
              />
            </aside>
            <MissionControl projectId={projectId} mission={m} reload={load} chat={chat} openChat={openChat} loadError={error} />
          </div>
        )}

        {studioView === "bots" && (
          <div className="studio-workspace studio-bots-workspace" aria-label="Project Bots Studio">
            <ProjectManagerCard
              projectId={projectId}
              inspect={chat.inspect}
              onReadout={setFleet}
              onCount={setBotCount}
              layout="studio"
              selectedBotId={focusedBotId}
              onSelectBotId={setFocusedBotId}
            />
          </div>
        )}

        {studioView === "direction" && (
          <div className="studio-workspace studio-direction-workspace" aria-label="Project Direction Studio">
            <ProjectDirections
              projectId={projectId}
              onReadout={setDirection}
              onCount={setDirectionCount}
              layout="studio"
            />
          </div>
        )}
      </div>
    );
  }

  const row = "rounded-lg bg-[var(--bg)] px-2 py-1";
  return (
    <div className="space-y-2.5 text-xs">
      <div className="flex items-center gap-2">
        <p className="min-w-0 flex-1 text-[11.5px] text-[var(--fg-muted)]">Your agents read and write this board so they don't do the same work twice.</p>
        <Tooltip label="Reload the board" side="bottom">
          <button type="button" onClick={() => void load()} className="nb-tool-btn">
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "motion-safe:animate-spin" : ""}`} />
          </button>
        </Tooltip>
      </div>
      {error && (
        <div role="alert" className="flex items-center gap-2 rounded-lg bg-[var(--danger)]/10 px-2.5 py-1.5 text-[11.5px] text-[var(--danger)]">
          <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{error}</span>
          <button type="button" aria-label="Hide this message" title="Hide this message" onClick={() => setError(null)} className="nb-tool-btn">
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {board && (
        <div className="@container">
          <div className="grid grid-cols-1 gap-2 @xl:grid-cols-2 @4xl:grid-cols-3">
            {!board.mission && (
            <Section
              icon={<ListChecks className="h-3.5 w-3.5 text-[var(--accent)]" />}
              title="Tasks"
              count={board.counts.subtasks}
              empty="No tasks. Add one and a free agent can take it."
              add={
                <AddLine
                  label="Add task"
                  placeholder="What should an agent do?"
                  onAdd={(title) => save("The task was not saved", () => api.swarmTool(projectId, "nb_swarm_claim", { action: "create_subtask", title }))}
                />
              }
            >
              {board.subtasks.map((s) => (
                <div key={s.id} className={`flex items-center gap-1.5 ${row}`}>
                  <span title={s.title} className={`min-w-0 flex-1 truncate ${s.status === "done" ? "text-[var(--fg-subtle)] line-through" : "text-[var(--fg)]"}`}>
                    {s.title}
                  </span>
                  {s.status === "claimed" && s.assignee && <span className="max-w-[35%] shrink-0 truncate text-[11px] text-[var(--fg-subtle)]">{s.assignee === "owner" ? "You" : s.assignee}</span>}
                  <select
                    value={s.status}
                    aria-label={`Status of ${s.title}`}
                    onChange={(e) => void save("The status was not saved", () => api.swarmSetTask(projectId, s.id, e.target.value))}
                    className="shrink-0 rounded-md bg-transparent text-[11px] text-[var(--fg-muted)] focus:outline-none"
                  >
                    {STATUSES.map(([value, label]) => (
                      <option key={value} value={value}>
                        {label}
                      </option>
                    ))}
                  </select>
                </div>
              ))}
            </Section>)}

            <Section icon={<Lock className="h-3.5 w-3.5 text-[var(--warning)]" />} title="Files in use" count={board.counts.assign} empty="No agent has reserved a file or folder.">
              {board.assign.map((a) => (
                <div key={a.id} className={`flex items-center gap-1.5 ${row}`}>
                  <span title={a.scope} className="min-w-0 flex-1 truncate font-mono text-[11px] text-[var(--fg)]">
                    {a.scope}
                  </span>
                  <span title={`${a.owner}, until ${new Date(a.expires_at).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}`} className="max-w-[40%] shrink-0 truncate text-[11px] text-[var(--fg-subtle)]">
                    {a.owner}
                  </span>
                  <Tooltip label="Free it for other agents">
                    <button
                      type="button"
                      aria-label={`Free ${a.scope} for other agents`}
                      onClick={() => void save("It is still reserved", () => api.swarmFree(projectId, a.id))}
                      className="nb-tool-btn"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </Tooltip>
                </div>
              ))}
            </Section>

            <Section icon={<CheckCircle2 className="h-3.5 w-3.5 text-[var(--success)]" />} title="Finished work" count={board.counts.landed} empty="Commits your agents finished and checked show here.">
              {board.landed.map((l) => (
                <div key={l.id} className={row}>
                  <div className="[overflow-wrap:anywhere] text-[var(--fg)]">{l.summary}</div>
                  <div className="flex gap-1.5 text-[11px] text-[var(--fg-subtle)]">
                    {l.commit_sha && <span className="font-mono">{l.commit_sha.slice(0, 8)}</span>}
                    {l.author !== l.summary && <span className="truncate">{l.author}</span>}
                  </div>
                  <Verdict {...l} />
                </div>
              ))}
            </Section>

            <Section
              icon={<StickyNote className="h-3.5 w-3.5 text-[var(--accent)]" />}
              title="Notes"
              count={board.counts.notes}
              empty="Findings worth sharing show here."
              add={<AddLine label="Add note" placeholder="Something every agent should know" onAdd={addNote} />}
            >
              {board.notes.map((n) => (
                <div key={n.id} className={`[overflow-wrap:anywhere] text-[var(--fg-muted)] ${row}`}>
                  {n.topic !== "general" && <span className="mr-1 text-[var(--accent)]">{n.topic}</span>}
                  {n.content}
                  <Verdict {...n} />
                </div>
              ))}
            </Section>

            <Section
              icon={<Megaphone className="h-3.5 w-3.5 text-[var(--warning)]" />}
              title="Messages to all agents"
              count={board.counts.announce}
              empty="Nothing sent yet."
              wide
              add={
                <AddLine
                  label="Send message"
                  placeholder="Tell every agent of this project"
                  onAdd={(message) => save("The message was not sent", () => api.swarmTool(projectId, "nb_swarm_announce", { author: "owner", kind: "directive", message }))}
                />
              }
            >
              {board.announce.map((a) => (
                <div key={a.id} className={`[overflow-wrap:anywhere] text-[var(--fg)] ${row}`}>
                  <span className="mr-1.5 text-[11px] text-[var(--fg-subtle)]">{a.author === "owner" ? "You" : a.author}</span>
                  {a.message}
                </div>
              ))}
            </Section>
          </div>
        </div>
      )}
    </div>
  );
}
