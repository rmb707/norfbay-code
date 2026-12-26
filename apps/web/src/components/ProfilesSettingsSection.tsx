import { useEffect, useMemo, useState } from "react";
import {
  Briefcase,
  Check,
  Code2,
  Cpu,
  Folder,
  Gamepad2,
  Globe,
  Pencil,
  Plus,
  Rocket,
  Search,
  Sparkles,
  Trash2,
  Video,
  Wand2,
} from "lucide-react";
import { formatProviderName, projectName } from "../modelLabels";
import { api, errorText } from "../api";
import { keysHere } from "../shortcuts";
import type { Project, ProviderInstanceConfig, WorkspaceProfile } from "../types";
import { Tooltip } from "./Tooltip";

export const PROFILE_ICONS = [
  { id: "gamepad", label: "Games", Icon: Gamepad2 },
  { id: "briefcase", label: "Work", Icon: Briefcase },
  { id: "cpu", label: "Chip", Icon: Cpu },
  { id: "code", label: "Code", Icon: Code2 },
  { id: "video", label: "Media", Icon: Video },
  { id: "rocket", label: "Launch", Icon: Rocket },
  { id: "sparkles", label: "AI", Icon: Sparkles },
  { id: "globe", label: "Web", Icon: Globe },
  { id: "folder", label: "General", Icon: Folder },
] as const;

export const PROFILE_COLORS = [
  { hex: "#a78bfa", label: "Purple" },
  { hex: "#60a5fa", label: "Blue" },
  { hex: "#34d399", label: "Green" },
  { hex: "#fbbf24", label: "Yellow" },
  { hex: "#f472b6", label: "Pink" },
  { hex: "#fb7185", label: "Red" },
] as const;

export function ProfileIcon({
  icon,
  color,
  size = 14,
}: {
  icon?: string | null;
  color?: string | null;
  size?: number;
}) {
  const match = PROFILE_ICONS.find((x) => x.id === icon) ?? PROFILE_ICONS[8];
  const Icon = match.Icon;
  return <Icon size={size} style={color ? { color } : undefined} className="shrink-0" />;
}

interface DraftProfile {
  id?: string;
  name: string;
  icon: string;
  color: string;
  description: string;
  default_provider: string;
  default_model: string;
}

const emptyDraft: DraftProfile = {
  name: "",
  icon: "folder",
  color: "#60a5fa",
  description: "",
  default_provider: "",
  default_model: "",
};

export function ProfilesSettingsSection({
  profiles,
  providers,
  activeProfileId,
  onChanged,
  onNotify,
}: {
  profiles: WorkspaceProfile[];
  providers: Pick<ProviderInstanceConfig, "id" | "display_name" | "enabled" | "default_model" | "allowed_models">[];
  activeProfileId: string | null;
  onChanged: () => Promise<void>;
  onNotify: (msg: string) => void;
}) {
  const [projects, setProjects] = useState<Project[]>([]);
  const [loadingProjects, setLoadingProjects] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<DraftProfile>(emptyDraft);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [filterProfile, setFilterProfile] = useState<string>("all");
  const [query, setQuery] = useState("");

  const loadProjects = async () => {
    try {
      const res = await api.projects();
      setProjects(res.projects);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setLoadingProjects(false);
    }
  };

  useEffect(() => {
    void loadProjects();
  }, []);

  const countsByProfile = useMemo(() => {
    const map: Record<string, number> = {};
    let unassigned = 0;
    for (const p of projects) {
      if (p.profile_id && profiles.some((pr) => pr.id === p.profile_id)) {
        map[p.profile_id] = (map[p.profile_id] ?? 0) + 1;
      } else {
        unassigned += 1;
      }
    }
    return { map, unassigned };
  }, [projects, profiles]);

  // A saved choice stays listed after its provider was removed or turned off.
  const choices = providers.filter((p) => p.enabled || p.id === draft.default_provider);
  const chosen = providers.find((p) => p.id === draft.default_provider);
  const models = chosen ? [...new Set([chosen.default_model, ...chosen.allowed_models])].filter(Boolean) : [];

  const filteredProjects = useMemo(() => {
    const q = query.trim().toLowerCase();
    return projects.filter((p) => {
      if (filterProfile === "unassigned") {
        if (p.profile_id && profiles.some((pr) => pr.id === p.profile_id)) return false;
      } else if (filterProfile !== "all") {
        if (p.profile_id !== filterProfile) return false;
      }
      if (!q) return true;
      return (
        p.title.toLowerCase().includes(q) ||
        p.workspace_root.toLowerCase().includes(q)
      );
    });
  }, [projects, profiles, filterProfile, query]);

  async function saveProfile() {
    if (!draft.name.trim()) {
      setError("Profile name is required.");
      return;
    }
    setBusy(true);
    setError("");
    try {
      await api.saveProfile({
        id: draft.id,
        name: draft.name.trim(),
        icon: draft.icon,
        color: draft.color,
        description: draft.description.trim(),
        default_provider: draft.default_provider.trim() || null,
        default_model: draft.default_model.trim() || null,
      });
      setEditing(false);
      setDraft(emptyDraft);
      await onChanged();
      onNotify(`${draft.name.trim()} was ${draft.id ? "saved" : "added"}`);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  async function removeProfile(p: WorkspaceProfile) {
    setBusy(true);
    setError("");
    try {
      await api.deleteProfile(p.id);
      setConfirmDelete(null);
      await Promise.all([onChanged(), loadProjects()]);
      onNotify(`${p.name} was deleted. Its projects are kept.`);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  async function activateProfile(pid: string | null) {
    setBusy(true);
    try {
      await api.setActiveProfile(pid);
      await onChanged();
      const label = pid ? profiles.find((x) => x.id === pid)?.name ?? pid : "all projects";
      onNotify(`Showing ${label}`);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  async function autoOrganize() {
    setBusy(true);
    setError("");
    try {
      const res = await api.autoAssignProfiles();
      await Promise.all([onChanged(), loadProjects()]);
      onNotify(
        res.assigned > 0
          ? `Sorted ${res.assigned} project${res.assigned === 1 ? "" : "s"} into profiles`
          : "No other project clearly belongs to a profile",
      );
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  async function assignProject(projectId: string, profileId: string | null) {
    setProjects((prev) =>
      prev.map((p) => (p.id === projectId ? { ...p, profile_id: profileId } : p)),
    );
    try {
      await api.setProjectProfile(projectId, profileId);
      await onChanged();
    } catch (e) {
      setError(errorText(e));
      await loadProjects();
    }
  }

  return (
    <div className="space-y-5" data-settings-profiles="true">
      {error && (
        <div role="alert" className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] text-[var(--danger)]">
          {error}
        </div>
      )}

      <section className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border)] bg-[var(--surface-elevated)] p-4">
        <div className="min-w-0 flex-[1_1_12rem]">
          <h2 className="font-semibold text-[var(--fg)]">Profiles</h2>
          <p className="mt-1 text-[var(--fg-muted)]">
            Group projects, then show one group at a time in the sidebar.
            <span className="touch:hidden"> {keysHere("⌘⌥1 to ⌘⌥9 switch, ⌘⌥0 shows all.")}</span>
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <Tooltip label="Sort for me" hint="Puts projects without a profile where their name and folder suggest" side="bottom">
            <button
              type="button"
              disabled={busy}
              onClick={() => void autoOrganize()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[11.5px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)] disabled:opacity-40"
            >
              <Wand2 size={13} />
              Sort for me
            </button>
          </Tooltip>
          <button
            type="button"
            disabled={busy}
            data-new-profile-btn="true"
            onClick={() => {
              setDraft(emptyDraft);
              setEditing(true);
              setError("");
            }}
            className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[11.5px] font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-40"
          >
            <Plus size={13} />
            New profile
          </button>
        </div>
      </section>

      {editing && (
        <section className="space-y-3.5 rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] p-4">
          <div className="flex items-center justify-between">
            <h3 className="font-semibold text-[var(--fg)]">
              {draft.id ? `Edit ${profiles.find((p) => p.id === draft.id)?.name ?? "profile"}` : "New profile"}
            </h3>
            <button
              type="button"
              onClick={() => {
                setEditing(false);
                setDraft(emptyDraft);
              }}
              className="text-[11px] text-[var(--fg-muted)] hover:text-[var(--fg)]"
            >
              Cancel
            </button>
          </div>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <label className="grid gap-1 text-[11px] text-[var(--fg-muted)]">
              <span>Profile name</span>
              <input
                autoFocus
                value={draft.name}
                placeholder="Clients"
                onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
                className="h-8 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]"
              />
            </label>
            <label className="grid gap-1 text-[11px] text-[var(--fg-muted)]">
              <span>Description</span>
              <input
                value={draft.description}
                placeholder="What belongs here (optional)"
                onChange={(e) => setDraft((d) => ({ ...d, description: e.target.value }))}
                className="h-8 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]"
              />
            </label>
            <label className="grid gap-1 text-[11px] text-[var(--fg-muted)]">
              <span>Provider for new projects</span>
              <select
                value={draft.default_provider}
                onChange={(e) => setDraft((d) => ({ ...d, default_provider: e.target.value, default_model: "" }))}
                className="h-8 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]"
              >
                <option value="">Choose for me</option>
                {choices.map((p) => (
                  <option key={p.id} value={p.id}>{formatProviderName(p.id, p.display_name)}</option>
                ))}
                {draft.default_provider && !chosen && <option value={draft.default_provider}>{draft.default_provider} (removed)</option>}
              </select>
            </label>
            {draft.default_provider && (
              <label className="grid gap-1 text-[11px] text-[var(--fg-muted)]">
                <span>Model for new projects</span>
                <input
                  list="nb-profile-models"
                  value={draft.default_model}
                  placeholder={chosen?.default_model || "The provider's default"}
                  onChange={(e) => setDraft((d) => ({ ...d, default_model: e.target.value }))}
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  className="h-8 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]"
                />
                <datalist id="nb-profile-models">
                  {models.map((id) => <option key={id} value={id} />)}
                </datalist>
              </label>
            )}
          </div>
          <div className="flex flex-wrap gap-4">
            <div className="space-y-1.5">
              <div className="text-[11px] text-[var(--fg-muted)]">Icon</div>
              <div className="flex flex-wrap gap-1.5">
                {PROFILE_ICONS.map(({ id, label, Icon }) => (
                  <Tooltip key={id} label={label} side="top">
                    <button
                      type="button"
                      aria-pressed={draft.icon === id}
                      onClick={() => setDraft((d) => ({ ...d, icon: id }))}
                      className={`grid h-8 w-8 place-items-center rounded-lg border transition ${
                        draft.icon === id
                          ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--fg)]"
                          : "border-[var(--border)] bg-[var(--bg)] text-[var(--fg-muted)] hover:text-[var(--fg)]"
                      }`}
                    >
                      <Icon size={14} style={draft.icon === id ? { color: draft.color } : undefined} />
                    </button>
                  </Tooltip>
                ))}
              </div>
            </div>
            <div className="space-y-1.5">
              <div className="text-[11px] text-[var(--fg-muted)]">Color</div>
              <div className="flex items-center gap-2">
                {PROFILE_COLORS.map(({ hex, label }) => (
                  <Tooltip key={hex} label={label} side="top">
                    <button
                      type="button"
                      aria-pressed={draft.color === hex}
                      onClick={() => setDraft((d) => ({ ...d, color: hex }))}
                      style={{ background: hex }}
                      className={`grid h-6 w-6 place-items-center rounded-full transition ${
                        draft.color === hex ? "ring-2 ring-[var(--fg)] ring-offset-2 ring-offset-[var(--surface-elevated)]" : "opacity-75 hover:opacity-100"
                      }`}
                    >
                      {draft.color === hex && <Check size={12} className="text-black" />}
                    </button>
                  </Tooltip>
                ))}
              </div>
            </div>
          </div>
          <div className="flex justify-end gap-2 pt-1">
            <button
              type="button"
              disabled={busy || !draft.name.trim()}
              onClick={() => void saveProfile()}
              className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3.5 py-1.5 font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-40"
            >
              <Check size={13} />
              {draft.id ? "Save changes" : "Add profile"}
            </button>
          </div>
        </section>
      )}

      <section className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
        {profiles.map((prof) => {
          const isActive = activeProfileId === prof.id;
          const count = countsByProfile.map[prof.id] ?? 0;
          return (
            <div
              key={prof.id}
              data-profile-card={prof.id}
              className={`flex flex-col justify-between gap-3 rounded-xl border p-3.5 transition ${
                isActive
                  ? "border-[var(--accent)] bg-[var(--accent-soft)]/50"
                  : "border-[var(--border)] bg-[var(--surface-elevated)]"
              }`}
            >
              <div className="flex items-start justify-between gap-2">
                <div className="flex min-w-0 items-center gap-2.5">
                  <span
                    className="grid h-8 w-8 shrink-0 place-items-center rounded-lg border border-[var(--border)] bg-[var(--surface)]"
                  >
                    <ProfileIcon icon={prof.icon} color={prof.color} size={15} />
                  </span>
                  <div className="min-w-0">
                    <div className="truncate font-semibold text-[var(--fg)]">{prof.name}</div>
                    <div className="text-[11px] tabular-nums text-[var(--fg-muted)]">
                      {count} project{count === 1 ? "" : "s"}
                    </div>
                  </div>
                </div>
                {isActive && (
                  <span className="rounded-full bg-[var(--accent)] px-2 py-0.5 text-[10px] font-medium text-[var(--accent-fg)]">
                    Shown
                  </span>
                )}
              </div>
              {prof.description && (
                <p className="line-clamp-2 text-[11px] leading-relaxed text-[var(--fg-muted)]">
                  {prof.description}
                </p>
              )}
              <div className="flex items-center gap-1.5 border-t border-[var(--border)] pt-2.5">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => void activateProfile(isActive ? null : prof.id)}
                  className="rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)]"
                >
                  {isActive ? "Show all" : "Show only this"}
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => {
                    setDraft({
                      id: prof.id,
                      name: prof.name,
                      icon: prof.icon,
                      color: prof.color,
                      description: prof.description,
                      default_provider: prof.default_provider ?? "",
                      default_model: prof.default_model ?? "",
                    });
                    setEditing(true);
                  }}
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border)] px-2 py-1 text-[11px] text-[var(--fg-muted)] hover:text-[var(--fg)]"
                >
                  <Pencil size={11} /> Edit
                </button>
                <Tooltip label="Delete profile" hint="Its projects are kept" side="top">
                  <button
                    type="button"
                    aria-label={confirmDelete === prof.id ? `Delete ${prof.name}` : undefined}
                    disabled={busy}
                    onBlur={() => setConfirmDelete((cur) => (cur === prof.id ? null : cur))}
                    onClick={() => {
                      if (confirmDelete === prof.id) {
                        void removeProfile(prof);
                      } else {
                        setConfirmDelete(prof.id);
                      }
                    }}
                    className="ml-auto inline-flex items-center gap-1 rounded-md px-1.5 py-1 text-[11px] text-[var(--fg-subtle)] hover:text-[var(--danger)]"
                  >
                    <Trash2 size={12} />
                    {confirmDelete === prof.id && "Delete?"}
                  </button>
                </Tooltip>
              </div>
            </div>
          );
        })}
      </section>

      <section className="space-y-3 rounded-2xl border border-[var(--border)] bg-[var(--surface-elevated)] p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="font-semibold text-[var(--fg)]">Projects</h3>
            <p className="text-[11px] text-[var(--fg-muted)]">
              A project belongs to one profile, or to none.
            </p>
          </div>
          <label className="relative min-w-[180px]">
            <Search size={13} className="absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--fg-subtle)]" />
            <input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              aria-label="Filter projects by name or folder"
              placeholder="Filter projects"
              className="h-7 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] pl-8 pr-2.5 text-[11.5px] text-[var(--fg)] outline-none focus:border-[var(--accent)]"
            />
          </label>
        </div>

        <div className="flex flex-wrap gap-1">
          {[
            { id: "all", label: `All (${projects.length})`, color: null as string | null },
            ...profiles.map((pr) => ({
              id: pr.id,
              label: `${pr.name} (${countsByProfile.map[pr.id] ?? 0})`,
              color: pr.color,
            })),
            { id: "unassigned", label: `No profile (${countsByProfile.unassigned})`, color: null },
          ].map((tab) => (
            <button
              key={tab.id}
              type="button"
              aria-pressed={filterProfile === tab.id}
              onClick={() => setFilterProfile(tab.id)}
              className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-[11px] font-medium transition ${
                filterProfile === tab.id
                  ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                  : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              }`}
            >
              {tab.color && <span className="h-1.5 w-1.5 rounded-full" style={{ background: tab.color }} />}
              {tab.label}
            </button>
          ))}
        </div>

        <div className="max-h-72 divide-y divide-[var(--border)] overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--surface)]">
          {loadingProjects ? (
            <div className="p-4 text-center text-[var(--fg-subtle)]">Loading projects…</div>
          ) : filteredProjects.length === 0 ? (
            <div className="p-4 text-center text-[var(--fg-subtle)]">{projects.length ? "No project matches." : "You have no projects yet."}</div>
          ) : (
            filteredProjects.map((proj) => {
              const assigned = profiles.find((pr) => pr.id === proj.profile_id);
              return (
                <div
                  key={proj.id}
                  className="flex items-center justify-between gap-3 px-3 py-2 hover:bg-[var(--surface-hover)]/60"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span
                        className="h-2 w-2 shrink-0 rounded-full"
                        style={{ background: assigned?.color ?? "var(--fg-subtle)" }}
                      />
                      <span className="truncate font-medium text-[var(--fg)]">{projectName(proj.title)}</span>
                    </div>
                    <div className="truncate pl-4 font-mono text-[10px] text-[var(--fg-subtle)]">
                      {proj.workspace_root}
                    </div>
                  </div>
                  <select
                    aria-label={`Profile for ${projectName(proj.title)}`}
                    value={assigned?.id ?? ""}
                    onChange={(e) => void assignProject(proj.id, e.target.value || null)}
                    className="h-7 shrink-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2 text-[11px] text-[var(--fg)] outline-none focus:border-[var(--accent)]"
                  >
                    <option value="">No profile</option>
                    {profiles.map((pr) => (
                      <option key={pr.id} value={pr.id}>
                        {pr.name}
                      </option>
                    ))}
                  </select>
                </div>
              );
            })
          )}
        </div>
      </section>
    </div>
  );
}
