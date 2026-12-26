import type { ReactNode } from "react";
import { openJira } from "../jira/jira";
import { openPullRequest, type ListTab } from "./pulls";

const TABS: { id: ListTab | "jira"; label: string }[] = [
  { id: "pulls", label: "Pull requests" },
  { id: "issues", label: "Issues" },
  { id: "linear", label: "Linear" },
  { id: "jira", label: "Jira" },
];

/** What there is to do in a project, wherever it is written down. Jira's issues have a window of their own in the same place. */
export function ListTabs({ at, projectId }: { at: ListTab | "jira"; projectId: string }) {
  return (
    <Group label="What to look for">
      {TABS.map(({ id, label }) => (
        <Choice key={id} tab={id} pressed={at === id} onClick={() => (id === "jira" ? openJira(projectId) : openPullRequest({ projectId, tab: id }))}>
          {label}
        </Choice>
      ))}
    </Group>
  );
}

export function Group({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div role="group" aria-label={label} className="nb-segmented-glass inline-flex min-w-0 rounded-lg p-0.5">
      {children}
    </div>
  );
}

export function Choice({ pressed, tab, onClick, children }: { pressed: boolean; tab?: string; onClick: () => void; children: string }) {
  return (
    <button
      type="button"
      data-pull-tab={tab}
      aria-pressed={pressed}
      onClick={onClick}
      className={`whitespace-nowrap rounded-md px-2 py-0.5 font-medium transition ${pressed ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"}`}
    >
      {children}
    </button>
  );
}
