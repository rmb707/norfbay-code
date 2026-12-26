import { CalendarDays, CircleX, GitPullRequest, type LucideIcon, Plus } from "lucide-react";
import { describeSchedule } from "../automationSchedule";
import type { AutomationDraft } from "../types";

type Idea = Pick<AutomationDraft, "title" | "prompt" | "schedule" | "thread_mode"> & { icon: LucideIcon };

const IDEAS: Idea[] = [
  {
    icon: CalendarDays,
    title: "Morning overview",
    prompt: "What changed in this project since yesterday? List the commits, open pull requests and failing checks that matter, and what you would do first. Change nothing.",
    schedule: { kind: "daily", time: "09:00", days: [1, 2, 3, 4, 5] },
    thread_mode: "new",
  },
  {
    icon: GitPullRequest,
    title: "Review new pull requests",
    prompt: "Review this pull request. Look for mistakes, missing tests and anything a reader would trip over. Name the file and line for each. Change nothing.",
    schedule: { kind: "pull_request", opened: true, new_commits: false, everyone: false },
    thread_mode: "copy",
  },
  {
    icon: CircleX,
    title: "Fix failed checks",
    prompt: "A check failed. Find out why, fix the cause, and run the check here to prove it. Don't push.",
    schedule: { kind: "check_failed", pull_requests: true, main_branch: true, everyone: false },
    thread_mode: "copy",
  },
];

/** What to start from while there are no automations. Each one opens the form filled in, and nothing is saved before that. */
export function AutomationIdeas({ onPick }: { onPick: (idea: Omit<Idea, "icon">) => void }) {
  return (
    <div className="divide-y divide-[var(--border)] overflow-hidden rounded-2xl border border-[var(--border)]">
      {IDEAS.map(({ icon: Icon, ...idea }) => (
        <button
          key={idea.title}
          type="button"
          data-automation-idea={idea.schedule.kind}
          onClick={() => onPick(idea)}
          className="flex w-full items-center gap-3 px-3.5 py-3 text-left transition-colors hover:bg-[var(--surface-hover)] touch:min-h-11"
        >
          <Icon aria-hidden className="h-4 w-4 shrink-0 text-[var(--accent)]" />
          <span className="min-w-0 flex-1">
            <span className="block text-[13px] font-medium text-[var(--fg)]">{idea.title}</span>
            <span className="block text-[11px] text-[var(--fg-muted)]">{describeSchedule(idea.schedule, () => undefined)}</span>
          </span>
          <Plus aria-hidden className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
        </button>
      ))}
    </div>
  );
}
