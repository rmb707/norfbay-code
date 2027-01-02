import { useEffect, useRef, useState, type FormEvent } from "react";
import { ArrowLeft, ArrowUpRight, BookOpen, ChevronRight, FileText, History, Pin, Plus, Search } from "lucide-react";
import { api, errorText } from "../api";
import type { DirectionKind, DirectionSummary, DirectionView, ProjectDirection } from "../types";
import "./ProjectDirections.css";

const views = { current: "Current", messages: "Original messages", history: "History" } as const;
const kinds: { id: DirectionKind; label: string }[] = [
  { id: "design", label: "Design" },
  { id: "vision", label: "Vision" },
  { id: "rules", label: "Rules" },
  { id: "architecture", label: "Architecture" },
  { id: "lore", label: "Lore" },
  { id: "general", label: "General" },
];
const kindLabel = (kind?: DirectionKind) => kinds.find(k => k.id === kind)?.label ?? "General";
const date = (stamp: string) => new Date(stamp).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });

/** Saving a message uses its ID. The displayed search excerpt is never the saved text. */
export function ProjectDirections({
  projectId,
  onReadout,
  onCount,
  layout = "rail",
  onOpenStudio,
}: {
  projectId: string;
  onReadout: (value: string) => void;
  onCount?: (count: number) => void;
  layout?: "rail" | "studio";
  onOpenStudio?: () => void;
}) {
  const studio = layout === "studio";
  const rootRef = useRef<HTMLDivElement>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const returnTo = useRef("");
  const [feature, setFeature] = useState<ProjectDirection>();
  const [stale, setStale] = useState(false);
  const [view, setView] = useState<DirectionView>("current");
  const [kindFilter, setKindFilter] = useState<DirectionKind | "">("");
  const [summary, setSummary] = useState<DirectionSummary | null>(null);
  const [items, setItems] = useState<ProjectDirection[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [selected, setSelected] = useState<ProjectDirection | null>(null);
  const [query, setQuery] = useState("");
  const [editing, setEditing] = useState(false);
  const [replacing, setReplacing] = useState<ProjectDirection | null>(null);
  const [retiring, setRetiring] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(studio);
  const isOpen = studio || open;
  const [refresh, setRefresh] = useState(0);
  const ticket = useRef(0);
  const focus = useRef<HTMLHeadingElement>(null);
  const title = useRef<HTMLInputElement>(null);
  const previous = useRef<string | null>(null);
  const results = useRef<HTMLDivElement>(null);
  const source = view === "messages";

  useEffect(() => {
    let serial = 0;
    const read = async () => {
      const id = ++serial;
      try {
        const data = await api.projectDirections(projectId, "current", "");
        if (id !== serial) return;
        setSummary(data.summary ?? null);
        setStale(!data.summary);
        setFeature(data.items.find(direction => direction.pinned) ?? data.items[0]);
      } catch {
        if (id === serial) setStale(true);
      }
    };
    const update = (event: Event) => {
      const id = (event as CustomEvent<{ project_id?: string }>).detail?.project_id;
      if (!id || id === projectId) void read();
    };
    void read();
    window.addEventListener("nb-swarm-updated", update);
    return () => {
      ++serial;
      window.removeEventListener("nb-swarm-updated", update);
    };
  }, [projectId, refresh]);

  useEffect(() => {
    onReadout(
      stale
        ? "Unavailable"
        : !summary
          ? "Loading…"
          : `${summary.total} active · ${summary.pinned} pinned`,
    );
    if (summary && !stale) onCount?.(summary.total);
  }, [summary, stale, onReadout, onCount]);

  useEffect(() => {
    if (!isOpen || editing || selected) return;
    const request = ++ticket.current;
    setBusy(true);
    setError("");
    setItems([]);
    setCursor(null);
    const timer = window.setTimeout(() => {
      api.projectDirections(projectId, view, query, undefined, source ? "" : kindFilter).then(result => {
        if (request !== ticket.current) return;
        setItems(result.items);
        setCursor(result.next_before);
      }).catch(err => { if (request === ticket.current) setError(errorText(err)); })
        .finally(() => { if (request === ticket.current) setBusy(false); });
    }, query ? 180 : 0);
    return () => { ++ticket.current; window.clearTimeout(timer); };
  }, [projectId, query, view, kindFilter, source, isOpen, selected, editing, refresh]);

  useEffect(() => {
    if (!isOpen) return;
    const root = rootRef.current;
    const fallback = toggle.current ?? root?.querySelector<HTMLButtonElement>(".direction-actions button");
    if (returnTo.current) {
      const button = root?.querySelector<HTMLButtonElement>(returnTo.current);
      returnTo.current = "";
      (button ?? fallback)?.focus();
    } else if (retiring) {
      root?.querySelector<HTMLButtonElement>(".cancel-retire")?.focus();
    } else if (editing) {
      title.current?.focus();
    } else if (selected) {
      focus.current?.focus();
    } else if (!busy && previous.current) {
      const frame = requestAnimationFrame(() => {
        const button = Array.from(results.current?.querySelectorAll("button") ?? []).find(b => b.dataset.id === previous.current);
        (button ?? fallback)?.focus();
        previous.current = null;
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [isOpen, editing, selected, retiring, busy, items]);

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
    if (tab === "messages") setKindFilter("");
    setView(tab);
    setRefresh(n => n + 1);
  };
  const reset = () => {
    returnTo.current = '.direction-actions [aria-pressed="true"]';
    setReplacing(null);
    show("current");
  };
  const back = () => {
    if (busy) return;
    setError("");
    if (retiring) {
      returnTo.current = ".retire";
      setRetiring(false);
    } else if (editing) {
      returnTo.current = !selected
        ? ".add"
        : source
          ? ".direction-actions .save"
          : ".revise";
      setEditing(false);
      if (!source) setReplacing(null);
    } else {
      setSelected(null);
    }
  };
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    const kind = String(data.get("kind") ?? "general") as DirectionKind;
    const pinned = data.get("pinned") === "on";
    const references = String(data.get("references") ?? "")
      .split(/\r?\n/)
      .map(line => line.trim())
      .filter(Boolean);
    void run(async () => {
      await api.changeDirection(projectId, {
        action: "save",
        title: String(data.get("title") ?? ""),
        replaces: replacing?.id,
        kind,
        pinned,
        references,
        ...(source && selected ? { source_message: selected.id } : { body: String(data.get("body") ?? "") }),
      });
      reset();
    });
  };
  const summaryText = summary && summary.total > 0
    ? [
        `${summary.total} active`,
        summary.pinned ? `${summary.pinned} pinned` : "",
        summary.by_kind.design ? `${summary.by_kind.design} design` : "",
      ].filter(Boolean).join(" · ")
    : "Original messages, design & rules";
  return <div
    ref={rootRef}
    className={`nb-directions${studio ? " is-studio" : ""}`}
    data-layout={layout}
    onKeyDown={e => {
      if (!isOpen || e.key !== "Escape" || e.defaultPrevented || e.nativeEvent.isComposing) return;
      if (editing || selected) {
        e.stopPropagation();
        e.preventDefault();
        back();
      } else if (replacing) {
        e.stopPropagation();
        e.preventDefault();
        reset();
      } else if (!studio) {
        e.stopPropagation();
        e.preventDefault();
        setOpen(false);
        toggle.current?.focus();
      }
    }}
  >
    {studio ? (
      <header className="studio-panel-head">
        <div className="studio-panel-title">
          <BookOpen size={18} aria-hidden />
          <div>
            <h2>Project Direction</h2>
            <p>{stale ? "Refresh failed" : !summary ? "Loading…" : summaryText}</p>
          </div>
        </div>
      </header>
    ) : (
      <button ref={toggle} className="direction-toggle" aria-expanded={open} type="button" onClick={() => setOpen(!open)}>
        <BookOpen size={18} aria-hidden /><strong>Project direction</strong>
        <span>{stale ? "Refresh failed" : !summary ? "Loading…" : summaryText}</span><ChevronRight size={15} aria-hidden />
        {!open && feature && !stale && (
          <em className={`excerpt kind-${feature.kind ?? "general"}`}>
            <b>
              {feature.pinned ? "Pinned · " : ""}
              {kindLabel(feature.kind)}
            </b>
            {feature.title}
          </em>
        )}
      </button>
    )}
    {!studio && onOpenStudio && !open && (
      <div className="rail-studio-link">
        <button type="button" onClick={onOpenStudio}>
          Open Direction Studio <ArrowUpRight size={13} aria-hidden />
        </button>
      </div>
    )}
    {(isOpen || editing || selected) && <section hidden={!isOpen} aria-label="Project direction" aria-busy={busy}>
      {error && <p role="alert">{error} {!editing && !selected && <button type="button" onClick={() => setRefresh(n => n + 1)}>Reload</button>}</p>}
      {editing || selected ? <>
        <button type="button" disabled={busy} onClick={back}><ArrowLeft size={14} /> Back</button>
        {editing ? <form onSubmit={submit}>
          <h3>{replacing ? "Replace direction" : "Keep for this project"}</h3>
          <label>Title<input required ref={title} name="title" defaultValue={replacing?.title ?? ""} readOnly={busy} /></label>
          <div className="direction-fields">
            <label>Category
              <select name="kind" disabled={busy} defaultValue={replacing?.kind ?? (kindFilter || "general")}>
                {kinds.map(k => <option key={k.id} value={k.id}>{k.label}</option>)}
              </select>
            </label>
            <label className="direction-pin-check">
              <input type="checkbox" name="pinned" disabled={busy} defaultChecked={replacing?.pinned ?? false} />
              <span>Always brief agents (pinned)</span>
            </label>
          </div>
          {source && selected ? (
            <blockquote className="words" dir="auto">{selected.body}</blockquote>
          ) : (
            <label>Your wording<textarea required rows={7} name="body" defaultValue={replacing?.body} readOnly={busy} /></label>
          )}
          <label>Reference files (optional, one project-relative path per line)
            <textarea rows={2} name="references" placeholder="docs/design-system.md&#10;design/moodboard.png" defaultValue={(replacing?.references ?? []).join("\n")} readOnly={busy} />
          </label>
          <p>Saved wording stays with the project if the source chat is deleted. Its agents can read it. {replacing && "The previous version moves to History."}</p>
          <button className="save" disabled={busy}>{replacing ? "Save replacement" : "Save direction"}</button>
        </form> : selected && <>
          <h3 tabIndex={-1} ref={focus}>{selected.title}</h3>
          <div className="direction-meta">
            {!source && <span className={`direction-pill kind-${selected.kind ?? "general"}`}>{kindLabel(selected.kind)}</span>}
            {!source && selected.pinned && <span className="direction-pill pinned"><Pin size={11} /> Always briefed</span>}
            <span>{view === "history" ? "Previous version" : source ? "Original message" : "Current direction"} · {date(selected.created_at)}
              {selected.source_time && <> · Original sent {date(selected.source_time)}</>}</span>
          </div>
          <blockquote className={`words kind-${selected.kind ?? "general"}`} dir="auto">{selected.body}</blockquote>
          {!!selected.references?.length && <div className="direction-refs">
            <strong>Reference files</strong>
            <ul>{selected.references.map(ref => <li key={ref}><FileText size={13} /><code>{ref}</code></li>)}</ul>
          </div>}
          <div className="direction-actions">
            {source && <button type="button" className="save" disabled={busy} onClick={() => setEditing(true)}>
              {replacing ? "Use as replacement" : "Keep for project"}</button>}
            {view === "current" && (retiring ? <>
              <p>This moves the decision to History. It will no longer guide new work.</p>
              <button type="button" disabled={busy} onClick={() => void run(async () => {
                await api.changeDirection(projectId, { action: "retire", id: selected.id });
                reset();
              })}>Move to history</button>
              <button type="button" className="cancel-retire" disabled={busy} onClick={back}>Cancel</button>
            </> : <>
              <button type="button" disabled={busy} onClick={() => void run(async request => {
                const nextPinned = !selected.pinned;
                await api.changeDirection(projectId, { action: "pin", id: selected.id, pinned: nextPinned });
                if (request !== ticket.current) return;
                setSelected({ ...selected, pinned: nextPinned });
                setRefresh(n => n + 1);
              })}><Pin size={13} />{selected.pinned ? "Unpin" : "Always brief"}</button>
              <button type="button" className="revise" onClick={() => { setReplacing(selected); setEditing(true); }}>Revise</button>
              <button type="button" onClick={() => { setReplacing(selected); show("messages"); }}>Replace from chat</button>
              <button type="button" className="retire" onClick={() => setRetiring(true)}>Retire</button>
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
        {!source && <div className="direction-kinds" role="group" aria-label="Filter by category">
          <button type="button" aria-pressed={kindFilter === ""} onClick={() => { ++ticket.current; setKindFilter(""); }}>All</button>
          {kinds.map(k => {
            const count = view === "current" ? summary?.by_kind[k.id] : undefined;
            return <button type="button" key={k.id} className={`kind-${k.id}`} aria-pressed={kindFilter === k.id}
              onClick={() => { ++ticket.current; setKindFilter(kindFilter === k.id ? "" : k.id); }}>
              {k.label}{count ? <small>{count}</small> : null}
            </button>;
          })}
        </div>}
        <p>{source ? "Search your words across this project’s chats. Open a message to keep the full text."
          : view === "current" ? "Your saved wording takes priority over agent summaries. Pinned directions and design references are sent to every worker and reviewer."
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
            {!source && (entry.pinned || (entry.kind && entry.kind !== "general") || !!entry.references?.length) &&
              <div className="direction-row-tags">
                {entry.kind && entry.kind !== "general" && <em className={`direction-pill kind-${entry.kind}`}>{kindLabel(entry.kind)}</em>}
                {entry.pinned && <em className="direction-pill pinned"><Pin size={10} /> Pinned</em>}
                {!!entry.references?.length && <em className="direction-pill"><FileText size={10} /> {entry.references.length} {entry.references.length === 1 ? "ref" : "refs"}</em>}
              </div>}
            <span>{entry.body}</span>
          </button>)}
        </div>
        {busy ? <p role="status">Loading…</p> : !error && items.length === 0 &&
          <p>{query || kindFilter ? "No matching directions on this page." : view === "current" ? "Keep an original message or write your first direction." : "Nothing here yet."}</p>}
        {cursor && <button type="button" disabled={busy} onClick={() => void run(async request => {
          const more = await api.projectDirections(projectId, view, query, cursor, source ? "" : kindFilter);
          if (request !== ticket.current) return;
          setItems(current => [...current, ...more.items]);
          setCursor(more.next_before);
        })}>Show older</button>}
      </>}
    </section>}
  </div>;
}
