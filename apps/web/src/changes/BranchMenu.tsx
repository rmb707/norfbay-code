import { useEffect, useState } from "react";
import { GitBranch } from "lucide-react";
import { api, errorText } from "../api";
import { Tooltip } from "../components/Tooltip";
import { useMenu } from "../hooks/useMenu";
import type { GitBranchesPayload } from "../types";

/** The branch the folder is on, and a menu to switch to another or make one. */
export function BranchMenu({
  projectId,
  threadId,
  branch,
  busy,
  onSwitch,
}: {
  projectId: string;
  threadId?: string;
  branch: string;
  busy: boolean;
  onSwitch: (name: string, create: boolean) => Promise<boolean>;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const [branches, setBranches] = useState<GitBranchesPayload | null>(null);
  const [error, setError] = useState("");
  const [name, setName] = useState("");

  useEffect(() => {
    if (!open) return;
    setError("");
    api.gitBranches(projectId, threadId).then(setBranches, (err) => setError(errorText(err)));
  }, [open, projectId, threadId]);

  const choose = async (wanted: string, create: boolean) => {
    if (await onSwitch(wanted, create)) setName("");
    setOpen(false);
  };
  const wanted = name.trim();
  const others = branches?.branches.filter((other) => other !== branch && other.toLowerCase().includes(wanted.toLowerCase())) ?? [];
  const isNew = wanted !== "" && !branches?.branches.includes(wanted);

  return (
    <div ref={wrapRef} className="relative min-w-0">
      <Tooltip label="Switch branch" side="bottom" disabled={open}>
        <button
          ref={triggerRef}
          type="button"
          data-git-branch-trigger="true"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          className="inline-flex h-7 max-w-44 items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] hover:bg-[var(--surface-hover)]"
        >
          <GitBranch className="h-3 w-3 shrink-0 text-[var(--accent)]" />
          <span className="truncate font-mono">{branch}</span>
        </button>
      </Tooltip>
      {open && (
        <div ref={menuRef} className="nb-pop nb-glass-popover absolute left-0 top-full z-30 mt-1 w-64 rounded-xl p-1.5">
          <input
            autoFocus
            aria-label="Find or create a branch"
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Enter") return;
              e.preventDefault();
              if (isNew && others.length !== 1) void choose(wanted, true);
              else if (others[0]) void choose(others[0], false);
            }}
            placeholder="Find or create a branch"
            spellCheck={false}
            autoCapitalize="off"
            className="mb-1 h-8 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 font-mono text-[11.5px] placeholder:font-sans placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none"
          />
          <div className="max-h-56 overflow-y-auto">
            {error && <p role="alert" className="px-2 py-1.5 text-[var(--danger)]">{error}</p>}
            {!branches && !error && <p className="px-2 py-1.5 text-[var(--fg-muted)]">Reading the branches…</p>}
            {others.map((other) => (
              <button
                key={other}
                type="button"
                disabled={busy}
                onClick={() => void choose(other, false)}
                className="block w-full truncate rounded-lg px-2 py-1.5 text-left font-mono text-[11.5px] hover:bg-[var(--surface-hover)] focus:bg-[var(--surface-hover)] focus:outline-none"
              >
                {other}
              </button>
            ))}
            {branches && others.length === 0 && !isNew && <p className="px-2 py-1.5 text-[var(--fg-muted)]">No other branches yet.</p>}
            {isNew && (
              <button
                type="button"
                disabled={busy}
                onClick={() => void choose(wanted, true)}
                className="block w-full truncate rounded-lg px-2 py-1.5 text-left text-[var(--accent)] hover:bg-[var(--surface-hover)] focus:bg-[var(--surface-hover)] focus:outline-none"
              >
                Create <span className="font-mono">{wanted}</span> from {branch}
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
