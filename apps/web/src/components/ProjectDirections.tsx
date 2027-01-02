import { useEffect, useRef, useState, type FormEvent } from "react";
import { ArrowLeft, BookOpen, ChevronRight, History, Plus, Search } from "lucide-react";
import { api, errorText } from "../api";
import type { DirectionView, ProjectDirection } from "../types";
import "./ProjectDirections.css";

const views = { current: "Current", messages: "Original messages", history: "History" } as const;
const date = (stamp: string) => new Date(stamp).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });

/** Saving a message uses its ID. The displayed search excerpt is never the saved text. */
export function ProjectDirections({ projectId }: { projectId: string }) {
  const [view, setView] = useState<DirectionView>("current");
  const [items, setItems] = useState<ProjectDirection[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [selected, setSelected] = useState<ProjectDirection | null>(null);
  const [query, setQuery] = useState("");
  const [editing, setEditing] = useState(false);
  const [replacing, setReplacing] = useState<ProjectDirection | null>(null);
  const [retiring, setRetiring] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const ticket = useRef(0);
  const focus = useRef<HTMLHeadingElement>(null);
  const title = useRef<HTMLInputElement>(null);
  const previous = useRef<string | null>(null);
  const results = useRef<HTMLDivElement>(null);
  const source = view === "messages";
  useEffect(() => {
    if (!open || editing || selected) return;
    const request = ++ticket.current;
    setBusy(true);
    setError("");
    setItems([]);
    setCursor(null);
    const timer = window.setTimeout(() => {
      api.projectDirections(projectId, view, query).then(result => {
        if (request !== ticket.current) return;
        setItems(result.items);
        setCursor(result.next_before);
      }).catch(err => { if (request === ticket.current) setError(errorText(err)); })
        .finally(() => { if (request === ticket.current) setBusy(false); });
    }, query ? 180 : 0);
    return () => { ++ticket.current; window.clearTimeout(timer); };
  }, [projectId, query, view, open, selected, editing, refresh]);

  useEffect(() => {
    if (!open) return;
    if (editing) title.current?.focus();
    else if (selected) focus.current?.focus();
    else if (!busy && previous.current && items.length) {
      const button = Array.from(results.current?.querySelectorAll("button") ?? []).find(b => b.dataset.id === previous.current);
      button?.focus();
      previous.current = null;
    }
  }, [editing, selected, busy, open, items]);
  const run = async (work: (request: number) => Promise<void>) => {
    if (busy) return;
    setError("");
    setBusy(true);
    const request = ++ticket.current;
    try { await work(request); }
    catch (e) { if (request === ticket.current) setError(errorText(e)); }
    finally { if (request === ticket.current) setBusy(false); }
  };
  const show = (tab: DirectionView) => {
    ++ticket.current;
    previous.current = null;
    setBusy(false);
    setSelected(null);
    setEditing(false);
    setRetiring(false);
    setQuery("");
    setView(tab);
    setRefresh(n => n + 1);
  };
  const reset = () => { setReplacing(null); show("current"); };
  const back = () => {
    if (busy) return;
    setError("");
    if (retiring) setRetiring(false);
    else if (editing) { setEditing(false); if (!source) setReplacing(null); }
    else setSelected(null);
  };
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    void run(async () => {
      await api.changeDirection(projectId, {
        action: "save", title: String(data.get("title") ?? ""), replaces: replacing?.id,
        ...(source && selected ? { source_message: selected.id } : { body: String(data.get("body") ?? "") }),
      });
      reset();
    });
  };
  return <div className="nb-directions" onKeyDown={e => {
    if (e.key === "Escape" && (editing || selected)) { e.stopPropagation(); back(); }
  }}>
    <button className="direction-toggle" aria-expanded={open} type="button" onClick={() => setOpen(!open)}>
      <BookOpen size={16} /><strong>Project direction</strong>
      <span>Original messages &amp; decisions</span><ChevronRight size={15} />
    </button>
    {(open || editing || selected) && <section hidden={!open} aria-label="Project direction" aria-busy={busy}>
      {error && <p role="alert">{error} {!editing && !selected && <button type="button" onClick={() => setRefresh(n => n + 1)}>Reload</button>}</p>}
      {editing || selected ? <>
        <button type="button" disabled={busy} onClick={back}><ArrowLeft size={14} /> Back</button>
        {editing ? <form onSubmit={submit}>
          <h3>{replacing ? "Replace direction" : "Keep for this project"}</h3>
          <label>Title<input required ref={title} name="title" defaultValue={replacing?.title ?? ""} readOnly={busy} /></label>
          {source && selected ? <div className="words">{selected.body}</div> :
            <label>Your wording<textarea required rows={7} name="body" defaultValue={replacing?.body} readOnly={busy} /></label>}
          <p>Saved wording stays with the project if the source chat is deleted. Its agents can read it. {replacing && "The previous version moves to History."}</p>
          <button className="save" disabled={busy}>{replacing ? "Save replacement" : "Save direction"}</button>
        </form> : selected && <>
          <h3 tabIndex={-1} ref={focus}>{selected.title}</h3>
          <p>{view === "history" ? "Previous version" : source ? "Original message" : "Current direction"} · {date(selected.created_at)}
            {selected.source_time && <> · Original sent {date(selected.source_time)}</>}</p>
          <div className="words">{selected.body}</div>
          <div className="direction-actions">
            {source && <button type="button" className="save" disabled={busy} onClick={() => setEditing(true)}>
              {replacing ? "Use as replacement" : "Keep for project"}</button>}
            {view === "current" && (retiring ? <>
              <p>This moves the decision to History. It will no longer guide new work.</p>
              <button type="button" disabled={busy} onClick={() => void run(async () => {
                await api.changeDirection(projectId, { action: "retire", id: selected.id });
                reset();
              })}>Move to history</button>
              <button type="button" disabled={busy} onClick={back}>Cancel</button>
            </> : <>
              <button type="button" onClick={() => { setReplacing(selected); setEditing(true); }}>Revise</button>
              <button type="button" onClick={() => { setReplacing(selected); show("messages"); }}>Replace from chat</button>
              <button type="button" onClick={() => setRetiring(true)}>Retire</button>
            </>)}
          </div>
        </>}
      </> : <>
        {replacing ? <div className="direction-actions"><strong>Replacing “{replacing.title}”</strong><button type="button" onClick={reset}>Cancel</button></div> :
          <div className="direction-actions" role="group" aria-label="Direction sources">
            {(Object.keys(views) as DirectionView[]).map(tab => <button type="button" key={tab} aria-pressed={view === tab}
              onClick={() => show(tab)}>{tab === "history" && <History size={14} />}{views[tab]}</button>)}
            <button type="button" className="add" onClick={() => { ++ticket.current; setBusy(false); setError(""); setEditing(true); }}><Plus size={15} /> New direction</button>
          </div>}
        <p>{source ? "Search your words across this project’s chats. Open a message to keep the full text."
          : view === "current" ? "Your saved wording takes priority over agent summaries. Only you can change it."
          : "Previous versions are kept for reference and excluded from new briefs."}</p>
        <label className="direction-search"><Search size={15} /><input type="search" aria-label="Search project direction"
          placeholder={source ? "Search all project chats" : "Find a decision"} value={query} onChange={e => { ++ticket.current; setQuery(e.target.value); }} /></label>
        <div ref={results} className="direction-results">
          {items.map(entry => <button type="button" key={entry.id} data-id={entry.id} disabled={busy} onClick={() => {
            void run(async request => {
              const detail = await api.projectDirection(projectId, view, entry.id);
              if (request !== ticket.current) return;
              previous.current = entry.id;
              setSelected({ ...entry, ...detail });
            });
          }}>
            <strong>{entry.title}</strong><time dateTime={entry.created_at}>{date(entry.created_at)}</time>
            <span>{entry.body}</span>
          </button>)}
        </div>
        {busy ? <p role="status">Loading…</p> : !error && items.length === 0 &&
          <p>{query ? "No matching directions on this page." : view === "current" ? "Keep an original message or write your first direction." : "Nothing here yet."}</p>}
        {cursor && <button type="button" disabled={busy} onClick={() => void run(async request => {
          const more = await api.projectDirections(projectId, view, query, cursor);
          if (request !== ticket.current) return;
          setItems(current => [...current, ...more.items]);
          setCursor(more.next_before);
        })}>Show older</button>}
      </>}
    </section>}
  </div>;
}
