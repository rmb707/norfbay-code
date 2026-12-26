import { FolderOpen, FolderPlus, GitBranch, Search } from "lucide-react";
import { KEYS } from "../shortcuts";
import type { NewProjectMode } from "./CreateProjectModal";
import { NorfBayMonogram } from "./NBCodeLogo";

const WAYS = [
  { mode: "create", label: "New folder", hint: "Start from nothing", Icon: FolderPlus },
  { mode: "open", label: "Existing folder", hint: "Work on code you have", Icon: FolderOpen },
  { mode: "clone", label: "Clone a repository", hint: "From GitHub or any git address", Icon: GitBranch },
] as const;

/** The middle of the window while no project is open: ways to add the first one, or to find one. */
export function NoProjectStage({
  first,
  onAddProject,
  onSearch,
  onSetUp,
  onAsk,
}: {
  first: boolean;
  onAddProject: (mode: NewProjectMode) => void;
  onSearch: () => void;
  onSetUp: () => void;
  onAsk: () => void;
}) {
  return (
    <div data-no-project={first ? "first" : "closed"} className="flex min-h-0 flex-1 flex-col items-center overflow-y-auto px-5 py-10">
      <div className="my-auto w-full max-w-xl text-center">
        <NorfBayMonogram className="mx-auto h-8 w-12 text-[var(--accent)]" />
        <h1 className="mt-5 text-[22px] font-semibold tracking-[-0.02em] text-[var(--fg)]">{first ? "Add your first project" : "No project is open"}</h1>
        <p className="mx-auto mt-1.5 max-w-md text-[13px] leading-relaxed text-[var(--fg-muted)]">
          {first ? "A project is a folder on your computer. Your agents read and change the files in it." : "Pick one from the sidebar, search for it, or add another."}
        </p>
        {!first && (
          <button type="button" onClick={onSearch} className="mt-5 inline-flex items-center gap-2 rounded-lg bg-[var(--accent)] px-4 py-2 text-[12.5px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110 active:scale-95">
            <Search className="h-3.5 w-3.5" />
            Find a project or thread
            <span className="font-normal opacity-80 touch:hidden">{KEYS.palette}</span>
          </button>
        )}
        <div className="mt-6 grid gap-2.5 sm:grid-cols-3">
          {WAYS.map(({ mode, label, hint, Icon }) => (
            <button
              key={mode}
              type="button"
              data-add-project={mode}
              onClick={() => onAddProject(mode)}
              className="nb-glass-card flex items-center gap-3 rounded-2xl p-4 text-left transition hover:bg-[var(--surface-hover)] active:scale-[0.98] sm:flex-col sm:items-start"
            >
              <Icon className="h-5 w-5 shrink-0 text-[var(--accent)]" />
              <span>
                <span className="block text-[13px] font-medium text-[var(--fg)]">{label}</span>
                <span className="mt-0.5 block text-[11.5px] text-[var(--fg-subtle)]">{hint}</span>
              </span>
            </button>
          ))}
        </div>
        <p className="mt-5 text-[12px] text-[var(--fg-muted)]">
          Only a quick question?{" "}
          <button type="button" data-ask-without-project="true" onClick={onAsk} className="nb-inline-target rounded px-0.5 font-medium text-[var(--accent)] hover:underline touch:py-3">
            Ask without a project
          </button>
        </p>
        {first && (
          <p className="mt-3 text-[12px] text-[var(--fg-muted)]">
            Agents run on your own subscriptions, keys or local models.{" "}
            <button type="button" onClick={onSetUp} className="nb-inline-target rounded px-0.5 font-medium text-[var(--accent)] hover:underline touch:py-3">
              Set one up
            </button>
          </p>
        )}
      </div>
    </div>
  );
}
