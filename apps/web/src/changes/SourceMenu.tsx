import { useEffect, useState } from "react";
import { ArrowLeft, Check, ChevronDown, ChevronRight, Search } from "lucide-react";
import { errorText } from "../api";
import { RowMenu, type MenuAnchor } from "../components/RowMenu";
import { readChoices, type Choices, type Source } from "./changes";

/** What is being looked at, in the words of the button that opens the menu. */
export interface Chosen {
  from: Source;
  label: string;
}
export const UNCOMMITTED: Chosen = { from: "uncommitted", label: "Not committed" };

const ROW =
  "flex w-full min-w-0 items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] focus-visible:outline-none touch:min-h-11";

const when = (iso: string) => {
  const date = new Date(iso);
  const today = date.toDateString() === new Date().toDateString();
  return date.toLocaleString(undefined, today ? { hour: "2-digit", minute: "2-digit" } : { month: "short", day: "numeric" });
};

/** Chooses which changes to look at: those not committed, a reply's, the whole branch's or a commit's. */
export function SourceMenu({ projectId, threadId, chosen, base, onChoose }: {
  projectId: string;
  threadId?: string;
  chosen: Chosen;
  /** What a branch is compared with, once that was read. */
  base: string | null;
  onChoose: (chosen: Chosen) => void;
}) {
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  const [page, setPage] = useState<"start" | "commits" | "replies">("start");
  const [choices, setChoices] = useState<Choices | null>(null);
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");

  const open = menu !== null;
  useEffect(() => {
    if (!open) return;
    setError("");
    setPage("start");
    readChoices(projectId, threadId).then(setChoices, (err) => setError(errorText(err)));
  }, [open, projectId, threadId]);
  useEffect(() => setQuery(""), [page]);

  const choose = (next: Chosen) => {
    onChoose(next);
    setMenu(null);
    if (menu && "button" in menu) menu.button.focus();
  };
  const item = (next: Chosen, text: string, hint?: string, side?: string) => (
    <button key={next.from} type="button" data-diff-source={next.from} aria-pressed={chosen.from === next.from} onClick={() => choose(next)} className={ROW}>
      <span className="min-w-0 flex-1">
        <span className="block truncate">{text}</span>
        {hint && <span className="block truncate text-[10.5px] text-[var(--fg-subtle)]">{hint}</span>}
      </span>
      {side && <span className="shrink-0 tabular-nums text-[10.5px] text-[var(--fg-subtle)]">{side}</span>}
      {chosen.from === next.from && <Check className="h-3 w-3 shrink-0 text-[var(--accent)]" />}
    </button>
  );
  const more = (to: "commits" | "replies", text: string) => (
    <button type="button" data-diff-source-more={to} onClick={() => setPage(to)} className={ROW}>
      <span className="flex-1">{text}</span>
      <ChevronRight className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
    </button>
  );

  const wanted = query.trim().toLowerCase();
  const [latest, ...earlier] = choices?.replies ?? [];
  const list =
    page === "commits"
      ? (choices?.commits ?? [])
          .filter((commit) => `${commit.subject} ${commit.author} ${commit.sha}`.toLowerCase().includes(wanted))
          .map((commit) => item({ from: `commit:${commit.sha}`, label: commit.subject }, commit.subject, `${commit.author} · ${commit.sha.slice(0, 7)}${commit.pushed ? "" : " · not pushed"}`, when(commit.at)))
      : earlier
          .filter((reply) => reply.label.toLowerCase().includes(wanted))
          .map((reply) => item({ from: `reply:${reply.id}`, label: reply.label || "Earlier reply" }, reply.label || "Earlier reply", undefined, when(reply.at)));

  return (
    <>
      <button
        type="button"
        data-diff-source-trigger="true"
        aria-haspopup="dialog"
        aria-expanded={open}
        title="Choose which changes to see"
        onClick={(e) => setMenu(open ? null : { button: e.currentTarget, align: "left" })}
        className="inline-flex h-7 min-w-0 items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 text-[12px] font-medium hover:bg-[var(--surface-hover)] touch:h-11"
      >
        <span className="truncate">{chosen.label}</span>
        <ChevronDown className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
      </button>
      {menu && (
        <RowMenu key={page} anchor={menu} label="Which changes to see" role="dialog" className="w-72" onClose={() => setMenu(null)} data-diff-source-menu="true">
          {page === "start" ? (
            <>
              {item(UNCOMMITTED, UNCOMMITTED.label, "Everything since the last commit")}
              {latest && item({ from: "reply", label: "Latest reply" }, "Latest reply", latest.label)}
              {(choices?.base || chosen.from === "branch") && item({ from: "branch", label: "Whole branch" }, "Whole branch", `Everything since ${choices?.base ?? base ?? "it began"}`)}
              {choices && choices.commits.length > 0 && more("commits", "One commit")}
              {earlier.length > 0 && more("replies", "An earlier reply")}
              {error && <p role="alert" className="px-2.5 py-1.5 text-[var(--danger)]">{error}</p>}
            </>
          ) : (
            <>
              <div className="mb-1 flex items-center gap-1">
                <button type="button" aria-label="Back" title="Back" onClick={() => setPage("start")} className="nb-tool-btn">
                  <ArrowLeft className="h-3.5 w-3.5" />
                </button>
                <label className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 focus-within:border-[var(--accent)] touch:h-11">
                  <Search className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
                  <input
                    ref={(el) => el?.focus({ preventScroll: true })}
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    aria-label={page === "commits" ? "Find a commit" : "Find a reply"}
                    placeholder={page === "commits" ? "Find a commit" : "Find a reply"}
                    className="min-w-0 flex-1 bg-transparent placeholder:text-[var(--fg-subtle)] focus:outline-none"
                  />
                </label>
              </div>
              {list.length > 0 ? list : <p className="px-2.5 py-1.5 text-[var(--fg-muted)]">Nothing matches “{query.trim()}”.</p>}
            </>
          )}
        </RowMenu>
      )}
    </>
  );
}
