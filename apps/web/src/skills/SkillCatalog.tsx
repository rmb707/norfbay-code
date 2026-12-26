import { useEffect, useState } from "react";
import { api } from "../api";
import type { SkillRepo } from "../types";

/** Repositories with skills to look into, for those who have no address at hand. */
export function SkillCatalog({ onOpen }: { onOpen: (repo: string) => void }) {
  const [repos, setRepos] = useState<SkillRepo[]>([]);
  useEffect(() => {
    let here = true;
    // Typing an address works without the list.
    api.connectorCatalog().then((all) => here && setRepos(all.skills), () => {});
    return () => {
      here = false;
    };
  }, []);
  if (repos.length === 0) return null;
  return (
    <ul className="grid gap-2 sm:grid-cols-2">
      {repos.map(({ name, repo, description }) => (
        <li key={repo}>
          <button type="button" data-skill-repo={repo} onClick={() => onOpen(repo)}
            className="h-full w-full rounded-lg border border-[var(--border)] px-3 py-2 text-left hover:bg-[var(--surface-hover)]">
            <span className="flex items-baseline gap-1.5">
              <span className="font-medium">{name}</span>
              <span className="min-w-0 truncate font-mono text-[10.5px] text-[var(--fg-subtle)]">{repo}</span>
            </span>
            <span className="block text-[11.5px] leading-[1.4] text-[var(--fg-muted)]">{description}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}
