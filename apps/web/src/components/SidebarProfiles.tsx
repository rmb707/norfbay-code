import { useMemo, useState } from "react";
import { LayoutGrid, Plus, X } from "lucide-react";
import { useMenu } from "../hooks/useMenu";
import { STATUS, topStatus } from "../threadStatus";
import type { ProjectTreeNode, WorkspaceProfile } from "../types";
import { PROFILE_COLORS, PROFILE_ICONS, ProfileIcon } from "./ProfilesSettingsSection";
import { Tooltip } from "./Tooltip";

/** One button per profile. A dot on another profile says a thread there is working or waiting. */
export function SidebarProfiles({
  nodes,
  profiles,
  activeProfile,
  onSelectProfile,
  onCreateProfile,
  onManageProfiles,
}: {
  nodes: ProjectTreeNode[];
  profiles: WorkspaceProfile[];
  activeProfile: WorkspaceProfile | null;
  onSelectProfile: (profileId: string | null) => void;
  onCreateProfile?: (body: { name: string; icon: string; color: string }) => Promise<void> | void;
  onManageProfiles?: () => void;
}) {
  const { open, setOpen, wrapRef, triggerRef } = useMenu();
  const [name, setName] = useState("");
  const [icon, setIcon] = useState<string>("sparkles");
  const [color, setColor] = useState<string>(PROFILE_COLORS[0].hex);
  const [busy, setBusy] = useState(false);

  const stats = useMemo(
    () =>
      new Map(
        profiles.map((profile) => {
          const own = nodes.filter((node) => node.project.profile_id === profile.id);
          return [profile.id, { count: own.length, top: topStatus(own.flatMap((node) => node.threads)) }];
        }),
      ),
    [nodes, profiles],
  );

  const create = async () => {
    if (!name.trim() || !onCreateProfile || busy) return;
    setBusy(true);
    await onCreateProfile({ name: name.trim(), icon, color });
    setBusy(false);
    setName("");
    setOpen(false);
  };

  // Each button is an icon, so that a handful of profiles fit in one row. The row scrolls when there are more.
  const button =
    "relative inline-flex size-7 shrink-0 items-center justify-center rounded-lg transition hover:bg-[var(--surface-hover)] active:scale-95 touch:size-11";

  return (
    <div ref={wrapRef} className="min-w-0" data-profile-switcher="true">
      <div role="group" aria-label="Profile" className="nb-no-scrollbar flex items-center overflow-x-auto">
        <Tooltip label="All profiles" hint={`${nodes.length} project${nodes.length === 1 ? "" : "s"}`} shortcut="⌥⌘0" side="top">
          <button
            type="button"
            data-profile-pill="all"
            aria-pressed={!activeProfile}
            onClick={() => onSelectProfile(null)}
            className={`${button} ${activeProfile ? "text-[var(--fg-subtle)] hover:text-[var(--fg)]" : "bg-[var(--surface-active)] text-[var(--fg)]"}`}
          >
            <LayoutGrid className="size-3.5" />
          </button>
        </Tooltip>
        {profiles.map((profile, i) => {
          const active = activeProfile?.id === profile.id;
          const { count, top } = stats.get(profile.id)!;
          const state = top && STATUS[top.status];
          const hint = `${count} project${count === 1 ? "" : "s"}${state ? ` · ${top.count} ${state.many}` : ""}`;
          return (
            <Tooltip key={profile.id} label={profile.name} hint={hint} shortcut={i < 9 ? `⌥⌘${i + 1}` : undefined} side="top">
              <button
                type="button"
                data-profile-pill={profile.id}
                aria-pressed={active}
                aria-label={`${profile.name}, ${hint}`}
                onClick={() => onSelectProfile(active ? null : profile.id)}
                style={{ "--tone": profile.color } as React.CSSProperties}
                className={`${button} text-[color-mix(in_srgb,var(--tone)_70%,var(--fg))] ${active ? "bg-[color-mix(in_srgb,var(--tone)_18%,transparent)]" : "opacity-75 hover:opacity-100"}`}
              >
                <ProfileIcon icon={profile.icon} size={14} />
                {state && !active && (
                  <span
                    className={`absolute right-1 top-1 size-1.5 rounded-full ring-2 ring-[var(--sidebar)] touch:right-2.5 touch:top-2.5 ${top.status === "working" ? "motion-safe:animate-pulse" : ""}`}
                    style={{ background: state.color }}
                  />
                )}
              </button>
            </Tooltip>
          );
        })}
        {onCreateProfile && (
          <Tooltip label="New profile" hint="A named group of projects" side="top" disabled={open}>
            <button
              ref={triggerRef}
              type="button"
              data-quick-add-profile="true"
              aria-haspopup="dialog"
              aria-expanded={open}
              onClick={() => setOpen(!open)}
              className={`${button} text-[var(--fg-subtle)] hover:text-[var(--fg)] aria-expanded:bg-[var(--accent-soft)] aria-expanded:text-[var(--accent)]`}
            >
              <Plus className="size-3" />
            </button>
          </Tooltip>
        )}
      </div>

      {open && (
        <div role="dialog" aria-label="New profile" data-quick-profile-popover="true" className="nb-pop nb-glass-popover absolute bottom-full left-2 right-2 z-50 mb-2 rounded-[20px] p-3.5 text-xs">
          <div className="mb-2 flex items-center justify-between">
            <span className="font-semibold text-[var(--fg)]">New profile</span>
            <div className="flex items-center gap-1">
              {onManageProfiles && (
                <button
                  type="button"
                  onClick={() => {
                    setOpen(false);
                    onManageProfiles();
                  }}
                  className="rounded-md px-1.5 py-0.5 text-[11px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)]"
                >
                  Manage all
                </button>
              )}
              <button type="button" aria-label="Close" onClick={() => setOpen(false)} className="inline-flex items-center justify-center rounded-md p-0.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>

          <input
            autoFocus
            data-quick-profile-name="true"
            aria-label="Profile name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing) void create();
            }}
            placeholder="Profile name"
            className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 py-1.5 text-xs text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none"
          />

          <div role="group" aria-label="Icon" className="mt-2.5 flex flex-wrap gap-1">
            {PROFILE_ICONS.map(({ id, label, Icon }) => (
              <Tooltip key={id} label={label} side="top">
                <button
                  type="button"
                  aria-pressed={icon === id}
                  onClick={() => setIcon(id)}
                  className={`flex h-6 w-6 items-center justify-center rounded-md transition ${
                    icon === id ? "bg-[var(--accent-soft)] text-[var(--fg)] ring-1 ring-[var(--accent)]/45" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                  }`}
                >
                  <Icon size={12} style={icon === id ? { color } : undefined} />
                </button>
              </Tooltip>
            ))}
          </div>

          <div className="mt-2 flex flex-wrap items-center justify-between gap-2">
            <div role="group" aria-label="Color" className="flex items-center gap-1.5">
              {PROFILE_COLORS.map(({ hex, label }) => (
                <Tooltip key={hex} label={label} side="top">
                  <button
                    type="button"
                    aria-pressed={color === hex}
                    onClick={() => setColor(hex)}
                    style={{ background: hex }}
                    className={`nb-inline-target h-4 w-4 rounded-full transition-transform touch:h-8 touch:w-8 ${
                      color === hex ? "ring-2 ring-[var(--fg)] ring-offset-1 ring-offset-[var(--surface-elevated)]" : "opacity-75 hover:opacity-100"
                    }`}
                  />
                </Tooltip>
              ))}
            </div>
            <button
              type="button"
              data-quick-profile-save="true"
              disabled={!name.trim() || busy}
              onClick={() => void create()}
              className="rounded-lg bg-[var(--accent)] px-3 py-1 text-[11px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110 active:scale-95 disabled:opacity-40"
            >
              {busy ? "Creating…" : "Create"}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
