import { Activity, Bot, Check, FileDiff, Files, GitPullRequest, Globe, Lightbulb, MoreHorizontal, Terminal, Users, X } from "lucide-react";
import { useEffect, useRef } from "react";
import { useMenu } from "../hooks/useMenu";
import { KEYS } from "../shortcuts";
import { keepTabInView, moveBetweenTabs } from "../tabKeys";
import { Tooltip } from "./Tooltip";

export type SidePanelView = "pull_request" | "changes" | "files" | "live" | "agents" | "terminal" | "system" | "team" | "insights";

const TABS = [
  { view: "changes", label: "Changes", hint: "What changed in your files", icon: FileDiff },
  { view: "files", label: "Files", hint: "Every file of the project", icon: Files },
  { view: "live", label: "Browser", hint: "Pages, sign-ins and computers you share with your agents", icon: Globe },
  { view: "agents", label: "Agents", hint: "The agents that help in this thread", icon: Bot },
] as const;

const MORE = [
  { view: "pull_request", label: "Pull request", hint: "Its checks, comments and changes", icon: GitPullRequest },
  { view: "system", label: "System", hint: "Your model router, workflows and computers", icon: Activity },
  { view: "team", label: "Team", hint: "Teammates, claims and handoffs", icon: Users },
  { view: "insights", label: "Insights", hint: "Findings, notes and code search", icon: Lightbulb },
] as const;

export function SidePanelHeader({
  view,
  liveSessions,
  counts,
  hasSystem,
  hasPullRequest,
  onSelect,
  onClose,
}: {
  view: SidePanelView;
  liveSessions: number;
  counts: { team: number; insights: number };
  /** Without a model router, other computers or cloud machines there is nothing to see in System. */
  hasSystem: boolean;
  /** The thread has one, or one was opened from the list. */
  hasPullRequest: boolean;
  onSelect: (view: SidePanelView) => void;
  onClose: () => void;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const extra = MORE.find((item) => item.view === view);
  const more = MORE.filter((item) => (item.view !== "system" || hasSystem) && (item.view !== "pull_request" || hasPullRequest));
  const waiting = counts.team + counts.insights;
  const tabsRef = useRef<HTMLDivElement>(null);
  useEffect(() => keepTabInView(tabsRef.current), [view]);

  return (
    <div className="@container relative z-40 flex h-12 shrink-0 items-center gap-1 border-b border-[var(--border)]/70 px-3 max-sm:px-2 touch:h-14">
      <div ref={tabsRef} role="tablist" aria-label="Side panel" onKeyDown={moveBetweenTabs} className="nb-segmented-glass nb-no-scrollbar flex min-w-0 gap-0.5 overflow-x-auto rounded-[10px] p-0.5 text-[12px]">
        {TABS.map(({ view: id, label, hint, icon: Icon }) => (
          <button
            key={id}
            type="button"
            role="tab"
            data-panel-view={id}
            title={hint}
            aria-selected={view === id}
            tabIndex={view === id || (id === "changes" && !TABS.some((t) => t.view === view)) ? 0 : -1}
            onClick={() => onSelect(id)}
            className={`inline-flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-[8px] px-2.5 py-1 @max-[440px]:px-2 @max-[400px]:px-1 @max-[300px]:text-[11px] font-medium transition-colors ${
              view === id ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
            }`}
          >
            <Icon className="h-3.5 w-3.5 shrink-0 @max-[440px]:hidden" />
            {label}
            {id === "live" && liveSessions > 0 && (
              <span
                className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--success)]"
                title={`${liveSessions} ${liveSessions === 1 ? "page" : "pages"} open`}
              />
            )}
          </button>
        ))}
      </div>

      <div className="ml-auto flex shrink-0 items-center gap-0.5">
        <Tooltip label="Terminal" shortcut={KEYS.terminal} side="bottom">
          <button
            type="button"
            data-panel-view="terminal"
            aria-pressed={view === "terminal"}
            onClick={() => onSelect("terminal")}
            className="nb-tool-btn"
          >
            <Terminal className="h-4 w-4" />
          </button>
        </Tooltip>
        <div ref={wrapRef} className="relative">
          <Tooltip label="More" hint={more.map((item) => item.label).join(", ")} side="bottom" disabled={open}>
            <button
              ref={triggerRef}
              type="button"
              data-panel-more="true"
              data-on={extra ? "true" : undefined}
              aria-haspopup="menu"
              aria-expanded={open}
              onClick={() => setOpen((v) => !v)}
              className="nb-tool-btn"
            >
              {extra ? (
                <>
                  <extra.icon className="h-4 w-4" />
                  <span className="@max-[470px]:sr-only">{extra.label}</span>
                </>
              ) : (
                <MoreHorizontal className="h-4 w-4" />
              )}
              {!extra && waiting > 0 && (
                <span className="absolute right-0.5 top-0.5 h-1.5 w-1.5 rounded-full bg-[var(--accent)]" />
              )}
            </button>
          </Tooltip>
          {open && (
            <div
              ref={menuRef}
              role="menu"
              aria-label="More panels"
              className="nb-pop nb-glass-popover absolute right-0 top-full z-50 mt-2 w-[248px] rounded-2xl p-1.5 text-[var(--fg)]"
            >
              {more.map(({ view: id, label, hint, icon: Icon }) => {
                const count = id === "team" ? counts.team : id === "insights" ? counts.insights : 0;
                return (
                  <button
                    key={id}
                    type="button"
                    role="menuitem"
                    data-panel-view={id}
                    onClick={() => {
                      setOpen(false);
                      onSelect(id);
                    }}
                    className="flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)]"
                  >
                    <Icon className="h-4 w-4 shrink-0 text-[var(--fg-muted)]" />
                    <span className="min-w-0 flex-1">
                      <span className="block text-[12px] font-medium">{label}</span>
                      <span className="block truncate text-[11px] text-[var(--fg-subtle)]">{hint}</span>
                    </span>
                    {count > 0 && <span className="text-[11px] tabular-nums text-[var(--accent)]">{count}</span>}
                    {view === id && <Check className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />}
                  </button>
                );
              })}
            </div>
          )}
        </div>
        <Tooltip label="Close panel" side="bottom">
          <button type="button" aria-label="Close side panel" onClick={onClose} className="nb-tool-btn">
            <X className="h-4 w-4" />
          </button>
        </Tooltip>
      </div>
    </div>
  );
}
