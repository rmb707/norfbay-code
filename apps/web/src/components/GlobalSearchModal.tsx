import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AlertCircle, Bot, Folder, Loader2, MessageSquare, Search, User, Wrench, X, type LucideIcon } from "lucide-react";
import { api, errorText } from "../api";
import { useModalDialog } from "../hooks/useModalDialog";
import { projectName } from "../modelLabels";
import { KEYS } from "../shortcuts";
import type { GlobalSearchHit } from "../types";
import { Tooltip } from "./Tooltip";

const DEBOUNCE_MS = 140;
const LIMIT = 50;

const ROLES: Record<string, { label: string; tone: string; Icon: LucideIcon }> = {
  user: { label: "You", tone: "var(--accent)", Icon: User },
  assistant: { label: "Agent", tone: "var(--status-input)", Icon: Bot },
  receipt: { label: "Tools", tone: "var(--fg-muted)", Icon: Wrench },
};

/** The matches come marked with `[[` and `]]`. Markdown signs are dropped, except those that names are written with. */
function snippetParts(snippet: string): Array<{ text: string; match: boolean }> {
  return snippet
    .replace(/\s*\n\s*/g, " ")
    .replace(/\*\*|`+/g, "")
    .replace(/(^|\s)#{1,6}\s+/g, "$1")
    .split(/\[\[(.*?)\]\]/)
    .map((text, i) => ({ text, match: i % 2 === 1 }))
    .filter(({ text }) => text);
}

function when(raw: string): { short: string; full: string } | null {
  const date = new Date(raw);
  if (Number.isNaN(date.getTime())) return null;
  const minutes = (Date.now() - date.getTime()) / 60_000;
  const thisYear = date.getFullYear() === new Date().getFullYear();
  const short =
    minutes < 1 ? "now"
    : minutes < 60 ? `${Math.floor(minutes)}m ago`
    : minutes < 1440 ? `${Math.floor(minutes / 60)}h ago`
    : date.toLocaleDateString(undefined, { month: "short", day: "numeric", year: thisYear ? undefined : "numeric" });
  return { short, full: date.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" }) };
}

function Choice({ pressed, onClick, children }: { pressed: boolean; onClick: () => void; children: string }) {
  return (
    <button
      type="button"
      aria-pressed={pressed}
      onClick={onClick}
      className={`rounded-md px-2 py-0.5 font-medium transition ${
        pressed ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
      }`}
    >
      {children}
    </button>
  );
}

/** Finds messages in every thread and opens the thread at the one that was picked. */
export function GlobalSearchModal({
  initialQuery,
  currentProjectId,
  currentProjectTitle,
  onSelectHit,
  onClose,
}: {
  initialQuery: string;
  currentProjectId: string | null;
  currentProjectTitle: string | null;
  onSelectHit: (hit: GlobalSearchHit) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState(initialQuery);
  const [inProject, setInProject] = useState(false);
  const [role, setRole] = useState("all");
  const [result, setResult] = useState<{ hits: GlobalSearchHit[]; indexing: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [at, setAt] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const dialogRef = useModalDialog({ open: true, onClose, initialFocusRef: inputRef });

  const text = query.trim();
  const projectId = inProject ? currentProjectId : null;
  const hits = result?.hits ?? [];

  useEffect(() => {
    setError(null);
    if (!text) {
      setResult(null);
      setLoading(false);
      return;
    }
    let stale = false;
    setLoading(true);
    const timer = window.setTimeout(() => {
      api
        .globalSearch(text, projectId, role, LIMIT)
        .then((res) => {
          if (stale) return;
          setResult({ hits: res.hits, indexing: res.indexing ?? false });
          setAt(0);
        })
        .catch((e) => {
          if (stale) return;
          setResult(null);
          setError(errorText(e));
        })
        .finally(() => !stale && setLoading(false));
    }, DEBOUNCE_MS);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [text, projectId, role, attempt]);

  const move = (step: number) => {
    if (hits.length === 0) return;
    const next = (at + step + hits.length) % hits.length;
    setAt(next);
    listRef.current?.querySelectorAll("[role=option]")[next]?.scrollIntoView({ block: "nearest" });
  };

  return createPortal(
    <div
      data-global-search-modal="true"
      className="nb-overlay flex items-start justify-center px-4 pt-[11vh] touch:px-2 touch:pt-2"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label="Search messages"
        tabIndex={-1}
        className="nb-pop nb-glass-popover flex max-h-[min(620px,78%)] w-full max-w-2xl flex-col overflow-hidden rounded-2xl focus:outline-none touch:max-h-[calc(100%-8px)]"
      >
        <div className="flex items-center gap-2.5 border-b border-[var(--border)] px-4 py-3 touch:py-1.5 touch:pr-2">
          {loading ? (
            <Loader2 className="h-4 w-4 shrink-0 animate-spin text-[var(--accent)]" aria-label="Searching" />
          ) : (
            <Search className="h-4 w-4 shrink-0 text-[var(--fg-subtle)]" aria-hidden="true" />
          )}
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === "ArrowDown") move(1);
              else if (e.key === "ArrowUp") move(-1);
              else if (e.key === "Enter" && hits[at] && !loading) onSelectHit(hits[at]);
              else return;
              e.preventDefault();
            }}
            data-global-search-input="true"
            role="combobox"
            aria-label="Search messages"
            aria-expanded={hits.length > 0}
            aria-controls="global-search-results"
            aria-activedescendant={hits[at] ? `global-search-hit-${hits[at].item_id}` : undefined}
            autoComplete="off"
            spellCheck={false}
            placeholder="Search messages in every thread"
            className="min-w-0 flex-1 bg-transparent text-[14px] text-[var(--fg)] placeholder-[var(--fg-subtle)] focus:outline-none"
          />
          <Tooltip label="Close" shortcut="Esc" side="bottom">
            <button
              type="button"
              onClick={onClose}
              className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        </div>

        <div className="flex flex-wrap items-center gap-2 border-b border-[var(--border)] px-3.5 py-2 text-[11px] touch:py-1 touch:text-[13px]">
          {currentProjectId && (
            <div role="group" aria-label="Where to search" className="nb-segmented-glass inline-flex min-w-0 rounded-lg p-0.5">
              <Choice pressed={!inProject} onClick={() => setInProject(false)}>All projects</Choice>
              <Choice pressed={inProject} onClick={() => setInProject(true)}>This project</Choice>
            </div>
          )}
          <div role="group" aria-label="Written by" className="nb-segmented-glass inline-flex rounded-lg p-0.5">
            <Choice pressed={role === "all"} onClick={() => setRole("all")}>Anyone</Choice>
            {Object.entries(ROLES).map(([id, { label }]) => (
              <Choice key={id} pressed={role === id} onClick={() => setRole(id)}>{label}</Choice>
            ))}
          </div>
          <span aria-live="polite" className="ml-auto tabular-nums text-[10.5px] text-[var(--fg-subtle)]">
            {result && !loading && `${hits.length}${hits.length >= LIMIT ? "+" : ""} result${hits.length === 1 ? "" : "s"}`}
          </span>
        </div>

        {error && (
          <div role="alert" className="mx-3 mt-3 flex items-center gap-2 rounded-xl bg-[color-mix(in_srgb,var(--danger)_11%,transparent)] px-3 py-2 text-xs text-[var(--danger)]">
            <AlertCircle className="h-4 w-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 flex-1 break-words">Could not search: {error}</span>
            <button type="button" onClick={() => setAttempt(attempt + 1)} className="shrink-0 rounded-md px-2 py-0.5 text-[11px] font-medium transition hover:bg-[color-mix(in_srgb,var(--danger)_16%,transparent)]">
              Try again
            </button>
          </div>
        )}
        {result?.indexing && (
          <p data-search-indexing="true" className="mx-3 mt-3 rounded-xl bg-[var(--accent-soft)] px-3 py-2 text-xs text-[var(--fg-muted)]">
            Older messages are still being added to the search, so some may be missing for now.
          </p>
        )}

        <div className="min-h-[180px] flex-1 overflow-y-auto p-2">
          {!text && (
            <div className="px-6 py-12 text-center">
              <p className="text-[13px] font-medium text-[var(--fg)]">Search every conversation</p>
              <p className="mx-auto mt-1 max-w-sm text-[12px] leading-relaxed text-[var(--fg-subtle)]">
                Type a word, a file name or an error. Put words in “quotes” to find them together.
              </p>
            </div>
          )}
          {text && result && !loading && hits.length === 0 && (
            <div data-global-search-empty="true" className="px-6 py-12 text-center">
              <p className="break-words text-[13px] font-medium text-[var(--fg)]">No message matches “{text}”</p>
              <p className="mt-1 text-[12px] text-[var(--fg-subtle)]">
                {projectId && currentProjectTitle ? `Searched in ${projectName(currentProjectTitle)}.` : "Try fewer or shorter words."}
              </p>
              {(projectId || role !== "all") && (
                <button
                  type="button"
                  onClick={() => {
                    setInProject(false);
                    setRole("all");
                    inputRef.current?.focus();
                  }}
                  className="mt-3 rounded-lg bg-[var(--accent-soft)] px-3 py-1 text-xs font-medium text-[var(--accent)] transition hover:brightness-110"
                >
                  Search everything
                </button>
              )}
            </div>
          )}

          <div ref={listRef} id="global-search-results" role="listbox" aria-label="Messages found" className={`flex flex-col gap-0.5 transition-opacity ${loading ? "opacity-65" : ""}`}>
            {hits.map((hit, i) => {
              const { label, tone, Icon } = ROLES[hit.role] ?? { label: "Message", tone: "var(--fg-subtle)", Icon: MessageSquare };
              const time = when(hit.created_at);
              return (
                <button
                  key={hit.item_id}
                  id={`global-search-hit-${hit.item_id}`}
                  type="button"
                  role="option"
                  tabIndex={-1}
                  aria-selected={i === at}
                  data-global-search-hit={hit.item_id}
                  onMouseMove={() => i !== at && setAt(i)}
                  onClick={() => onSelectHit(hit)}
                  className={`flex w-full flex-col gap-1 rounded-xl px-3 py-2 text-left ${i === at ? "bg-[var(--surface-active)]" : ""}`}
                >
                  <span className="flex w-full items-center gap-1.5 text-[11px] text-[var(--fg-subtle)]">
                    <Folder className="h-3 w-3 shrink-0" aria-hidden="true" />
                    <span className="max-w-[35%] shrink-0 truncate">{projectName(hit.project_title)}</span>
                    <span aria-hidden="true">/</span>
                    <span className="min-w-0 flex-1 truncate text-[12px] font-medium text-[var(--fg)]">{hit.thread_title?.trim() || "Project notes"}</span>
                    <span className="inline-flex shrink-0 items-center gap-1" style={{ color: tone }}>
                      <Icon className="h-3 w-3" aria-hidden="true" />
                      {label}
                    </span>
                    {time && (
                      <Tooltip label={time.full} side="left">
                        <time dateTime={hit.created_at} aria-label={time.full} className="shrink-0 tabular-nums">
                          {time.short}
                        </time>
                      </Tooltip>
                    )}
                  </span>
                  <span className="line-clamp-2 min-w-0 break-words text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
                    {snippetParts(hit.snippet).map((part, p) =>
                      part.match ? (
                        <mark key={p} className="rounded-[3px] bg-[color-mix(in_srgb,var(--accent)_28%,transparent)] font-medium text-[var(--fg)]">
                          {part.text}
                        </mark>
                      ) : (
                        part.text
                      ),
                    )}
                  </span>
                </button>
              );
            })}
          </div>
        </div>

        <div className="flex gap-3 border-t border-[var(--border)] px-4 py-2 text-[10px] text-[var(--fg-subtle)] touch:hidden">
          <span>↑↓ Choose</span>
          <span>↵ Open the message</span>
          <span className="ml-auto">{KEYS.searchAll}</span>
        </div>
      </div>
    </div>,
    document.body,
  );
}
