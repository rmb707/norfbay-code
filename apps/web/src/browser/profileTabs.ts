export const DEFAULT_PROFILE_ID = "nb-default";

/** Normalizes an optional profile ID so blank/missing values always map to the default profile. */
export const profileIdOf = (id?: string | null): string => id || DEFAULT_PROFILE_ID;

export interface ProfilePageLike {
  session_id: string;
  profile_id?: string | null;
  by_person?: boolean;
  tabs?: Array<{ id: string }>;
}

export interface ProfileTabStats {
  /** Total open tabs (including sub-tabs inside a session). */
  tabs: number;
  /** Number of open sessions belonging to this profile. */
  sessions: number;
  /** Open tabs created by agents rather than a person. */
  agentTabs: number;
}

export interface OtherProfilesActivity {
  otherTabs: number;
  otherProfiles: number;
  otherAgentTabs: number;
}

export type ProfileSwitchPlan<T extends ProfilePageLike> =
  | { action: "show"; profileId: string; page: T }
  | { action: "open"; profileId: string };

/** Counts open tabs, sessions, and agent tabs grouped by normalized profile ID. */
export function summarizeProfileTabs(pages: readonly ProfilePageLike[]): Record<string, ProfileTabStats> {
  const stats: Record<string, ProfileTabStats> = {};
  for (const page of pages) {
    const id = profileIdOf(page.profile_id);
    const count = Math.max(1, page.tabs?.length ?? 1);
    const current = stats[id] ?? { tabs: 0, sessions: 0, agentTabs: 0 };
    current.tabs += count;
    current.sessions += 1;
    if (!page.by_person) current.agentTabs += count;
    stats[id] = current;
  }
  return stats;
}

/** Summarizes open tabs and agent tabs living in profiles other than `activeProfileId`. */
export function otherProfilesActivity(
  stats: Readonly<Record<string, ProfileTabStats>>,
  activeProfileId: string,
): OtherProfilesActivity {
  const active = profileIdOf(activeProfileId);
  let otherTabs = 0;
  let otherProfiles = 0;
  let otherAgentTabs = 0;
  for (const [id, entry] of Object.entries(stats)) {
    if (id === active || entry.tabs <= 0) continue;
    otherTabs += entry.tabs;
    otherProfiles += 1;
    otherAgentTabs += entry.agentTabs;
  }
  return { otherTabs, otherProfiles, otherAgentTabs };
}

/** Filters pages to the active profile unless `showAllProfiles` is enabled. */
export function filterPagesForProfile<T extends ProfilePageLike>(
  pages: readonly T[],
  activeProfileId: string,
  showAllProfiles: boolean,
): T[] {
  if (showAllProfiles) return [...pages];
  const active = profileIdOf(activeProfileId);
  return pages.filter((page) => profileIdOf(page.profile_id) === active);
}

/** Filters rendered tab items to the active profile unless `showAllProfiles` is enabled. */
export function filterTabsForProfile<T extends { profileId?: string }>(
  tabs: readonly T[],
  activeProfileId: string,
  showAllProfiles: boolean,
): T[] {
  if (showAllProfiles) return [...tabs];
  const active = profileIdOf(activeProfileId);
  return tabs.filter((tab) => profileIdOf(tab.profileId) === active);
}

/** Records the most recently viewed session for its profile and returns the normalized profile ID. */
export function rememberProfileSession(
  lastSessionByProfile: Map<string, string>,
  page: Pick<ProfilePageLike, "session_id" | "profile_id">,
): string {
  const id = profileIdOf(page.profile_id);
  lastSessionByProfile.set(id, page.session_id);
  return id;
}

/** Drops remembered sessions that are no longer open. */
export function pruneRememberedSessions(
  lastSessionByProfile: Map<string, string>,
  openSessionIds: Iterable<string>,
): void {
  const open = new Set(openSessionIds);
  for (const [profileId, sessionId] of lastSessionByProfile) {
    if (!open.has(sessionId)) lastSessionByProfile.delete(profileId);
  }
}

/**
 * Decides what to show when switching into `targetProfileId`:
 * - If that profile has open pages, restore its last viewed session (or fall back to its first open page).
 * - If it has no open pages yet, open a fresh tab in-place in that profile.
 */
export function resolveProfileTarget<T extends ProfilePageLike>(
  pages: readonly T[],
  targetProfileId: string,
  lastSessionByProfile: ReadonlyMap<string, string>,
): ProfileSwitchPlan<T> {
  const target = profileIdOf(targetProfileId);
  const own = pages.filter((page) => profileIdOf(page.profile_id) === target);
  if (own.length === 0) return { action: "open", profileId: target };
  const remembered = lastSessionByProfile.get(target);
  const match = remembered ? own.find((page) => page.session_id === remembered) : undefined;
  return { action: "show", profileId: target, page: match ?? own[0] };
}
