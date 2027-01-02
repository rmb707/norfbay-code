// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { PageTabs, type PageTab } from "../browser/PageTabs";
import { BrowserProfileMenu } from "../components/BrowserProfileMenu";
import {
  DEFAULT_PROFILE_ID,
  filterPagesForProfile,
  filterTabsForProfile,
  otherProfilesActivity,
  profileIdOf,
  pruneRememberedSessions,
  rememberProfileSession,
  resolveProfileTarget,
  summarizeProfileTabs,
  type ProfilePageLike,
} from "../browser/profileTabs";

interface MockPage extends ProfilePageLike {
  title: string;
}

const page = (
  session_id: string,
  profile_id: string | undefined,
  title: string,
  opts: { by_person?: boolean; tabs?: Array<{ id: string }> } = {},
): MockPage => ({
  session_id,
  profile_id,
  title,
  by_person: opts.by_person ?? true,
  tabs: opts.tabs,
});

const tab = (session: string, profileId: string | undefined, name: string, shown = false): PageTab => ({
  key: session,
  session,
  profileId,
  name,
  url: `https://example.com/${session}`,
  shown,
  loading: false,
  byAgent: false,
  asleep: false,
});

describe("seamless browser profile switching", () => {
  test("remembers the last viewed tab per profile and restores it when switching back", () => {
    const pages = [
      page("def-1", DEFAULT_PROFILE_ID, "GitHub"),
      page("def-2", DEFAULT_PROFILE_ID, "Docs"),
      page("rob-1", "prof_rob-norfbay-com", "Gmail"),
      page("rob-2", "prof_rob-norfbay-com", "Cloudflare"),
    ];
    const remembered = new Map<string, string>();

    // Viewing Docs in Default, then switching to rob@norfbay.com (no history yet -> first tab).
    rememberProfileSession(remembered, pages[1]);
    const toRob = resolveProfileTarget(pages, "prof_rob-norfbay-com", remembered);
    expect(toRob).toEqual({ action: "show", profileId: "prof_rob-norfbay-com", page: pages[2] });

    // User switches to Cloudflare inside rob@norfbay.com, then switches back to Default.
    rememberProfileSession(remembered, pages[3]);
    const backToDefault = resolveProfileTarget(pages, DEFAULT_PROFILE_ID, remembered);
    expect(backToDefault).toEqual({ action: "show", profileId: DEFAULT_PROFILE_ID, page: pages[1] });

    // Switching back to rob@norfbay.com restores Cloudflare, not Gmail.
    const backToRob = resolveProfileTarget(pages, "prof_rob-norfbay-com", remembered);
    expect(backToRob).toEqual({ action: "show", profileId: "prof_rob-norfbay-com", page: pages[3] });
  });

  test("falls back to first open tab when the remembered tab was closed and prunes stale entries", () => {
    const pages = [
      page("rob-1", "prof_rob-norfbay-com", "Gmail"),
      page("rob-2", "prof_rob-norfbay-com", "Cloudflare"),
    ];
    const remembered = new Map<string, string>();
    rememberProfileSession(remembered, pages[1]);

    // Close rob-2, leaving only rob-1 open.
    const remaining = [pages[0]];
    const next = resolveProfileTarget(remaining, "prof_rob-norfbay-com", remembered);
    expect(next).toEqual({ action: "show", profileId: "prof_rob-norfbay-com", page: pages[0] });

    pruneRememberedSessions(remembered, remaining.map((p) => p.session_id));
    expect(remembered.has("prof_rob-norfbay-com")).toBe(false);
  });

  test("opens a fresh tab in-place when switching to a profile that has no open tabs", () => {
    const pages = [
      page("def-1", DEFAULT_PROFILE_ID, "GitHub"),
      page("rob-1", "prof_rob-norfbay-com", "Gmail"),
    ];
    const remembered = new Map<string, string>([["prof_robseris-gmail-com", "closed-tab"]]);

    const plan = resolveProfileTarget(pages, "prof_robseris-gmail-com", remembered);
    expect(plan).toEqual({ action: "open", profileId: "prof_robseris-gmail-com" });

    // Existing profiles' tabs remain untouched in the list.
    expect(pages).toHaveLength(2);
  });

  test("syncs active profile when showing a tab from another profile or missing profile_id", () => {
    const remembered = new Map<string, string>();
    expect(rememberProfileSession(remembered, page("s-default", undefined, "Home"))).toBe(DEFAULT_PROFILE_ID);
    expect(remembered.get(DEFAULT_PROFILE_ID)).toBe("s-default");

    const synced = rememberProfileSession(remembered, page("s-work", "prof_rob-norfbay-com", "Inbox"));
    expect(synced).toBe("prof_rob-norfbay-com");
    expect(remembered.get("prof_rob-norfbay-com")).toBe("s-work");
    expect(profileIdOf(null)).toBe(DEFAULT_PROFILE_ID);
    expect(profileIdOf("")).toBe(DEFAULT_PROFILE_ID);
  });

  test("summarizes open tab counts and agent activity per profile and across other profiles", () => {
    const pages = [
      page("def-1", undefined, "Home", { by_person: true }),
      page("def-2", DEFAULT_PROFILE_ID, "Multi", { by_person: true, tabs: [{ id: "a" }, { id: "b" }] }),
      page("rob-1", "prof_rob-norfbay-com", "Inbox", { by_person: true }),
      page("rob-2", "prof_rob-norfbay-com", "Agent scrape", { by_person: false }),
      page("gmail-1", "prof_robseris-gmail-com", "YouTube", { by_person: true }),
    ];

    const stats = summarizeProfileTabs(pages);
    expect(stats[DEFAULT_PROFILE_ID]).toEqual({ tabs: 3, sessions: 2, agentTabs: 0 });
    expect(stats["prof_rob-norfbay-com"]).toEqual({ tabs: 2, sessions: 2, agentTabs: 1 });
    expect(stats["prof_robseris-gmail-com"]).toEqual({ tabs: 1, sessions: 1, agentTabs: 0 });

    expect(otherProfilesActivity(stats, DEFAULT_PROFILE_ID)).toEqual({
      otherTabs: 3,
      otherProfiles: 2,
      otherAgentTabs: 1,
    });
    expect(otherProfilesActivity(stats, "prof_rob-norfbay-com")).toEqual({
      otherTabs: 4,
      otherProfiles: 2,
      otherAgentTabs: 0,
    });
  });

  test("scopes PageTabs cleanly to the active profile while supporting All profiles view and profileMenu slot", () => {
    const allTabs: PageTab[] = [
      tab("def-1", DEFAULT_PROFILE_ID, "Default Tab", true),
      tab("rob-1", "prof_rob-norfbay-com", "Norfbay Mail", false),
      tab("rob-2", "prof_rob-norfbay-com", "Norfbay Admin", false),
    ];

    expect(filterTabsForProfile(allTabs, "prof_rob-norfbay-com", false).map((t) => t.name)).toEqual([
      "Norfbay Mail",
      "Norfbay Admin",
    ]);
    expect(filterTabsForProfile(allTabs, "prof_rob-norfbay-com", true).map((t) => t.name)).toEqual([
      "Default Tab",
      "Norfbay Mail",
      "Norfbay Admin",
    ]);

    const pages = [
      page("def-1", undefined, "Default Tab"),
      page("rob-1", "prof_rob-norfbay-com", "Norfbay Mail"),
    ];
    expect(filterPagesForProfile(pages, DEFAULT_PROFILE_ID, false).map((p) => p.session_id)).toEqual(["def-1"]);
    expect(filterPagesForProfile(pages, "prof_empty", false)).toEqual([]);

    const noop = () => {};
    const scopedHtml = renderToStaticMarkup(
      createElement(PageTabs, {
        tabs: allTabs,
        activeProfileId: "prof_rob-norfbay-com",
        showAllProfiles: false,
        profileMenu: createElement("button", { type: "button", "aria-label": "Browser profile: rob@norfbay.com" }, "rob@norfbay.com"),
        opening: false,
        canReopen: false,
        full: false,
        onFull: noop,
        onMove: noop,
        onHome: noop,
        onShow: noop,
        onClose: noop,
        onCloseOthers: noop,
        onNew: noop,
        onReload: noop,
        onDuplicate: noop,
        onReopen: noop,
        onCopy: noop,
      }),
    );

    expect(scopedHtml).toContain("Norfbay Mail");
    expect(scopedHtml).toContain("Norfbay Admin");
    expect(scopedHtml).not.toContain("Default Tab");
    expect(scopedHtml).toContain('aria-label="Browser profile: rob@norfbay.com"');
    expect(scopedHtml).toContain('aria-label="Open pages"');
    expect(scopedHtml).toContain('aria-label="New tab"');
    expect(scopedHtml).toContain('aria-label="Full window"');
    expect(scopedHtml).toContain('aria-label="Back to all pages and computers"');

    const allHtml = renderToStaticMarkup(
      createElement(PageTabs, {
        tabs: allTabs,
        activeProfileId: "prof_rob-norfbay-com",
        showAllProfiles: true,
        opening: false,
        canReopen: false,
        full: false,
        onFull: noop,
        onMove: noop,
        onHome: noop,
        onShow: noop,
        onClose: noop,
        onCloseOthers: noop,
        onNew: noop,
        onReload: noop,
        onDuplicate: noop,
        onReopen: noop,
        onCopy: noop,
      }),
    );

    expect(allHtml).toContain("Default Tab");
    expect(allHtml).toContain("Norfbay Mail");
    expect(allHtml).toContain("Norfbay Admin");
  });

  test("BrowserProfileMenu trigger keeps accessible labels and exposes other-profile tab & agent indicators", () => {
    const profiles = [
      { id: DEFAULT_PROFILE_ID, name: "NB Code Default", source: "builtin", path: "/tmp/def", active: true, note: "", color: "#3b82f6" },
      { id: "prof_rob-norfbay-com", name: "rob@norfbay.com", source: "custom", path: "/tmp/rob", active: false, note: "", color: "#10b981", is_custom: true },
    ];
    const asyncNoop = async () => {};
    const htmlWithOtherTabs = renderToStaticMarkup(
      createElement(BrowserProfileMenu, {
        profiles,
        chromeAccounts: [],
        activeId: DEFAULT_PROFILE_ID,
        compact: true,
        tabCounts: {
          [DEFAULT_PROFILE_ID]: { tabs: 1, sessions: 1, agentTabs: 0 },
          "prof_rob-norfbay-com": { tabs: 3, sessions: 3, agentTabs: 0 },
        },
        onChanged: asyncNoop,
        onAddChromeAccount: asyncNoop,
        onCloseTabsOf: asyncNoop,
        onNotify: () => {},
      }),
    );

    expect(htmlWithOtherTabs).toContain('aria-label="Browser profile: Default"');
    expect(htmlWithOtherTabs).toContain('data-other-profiles-indicator="tabs"');
    expect(htmlWithOtherTabs).toContain("+3");

    const htmlWithAgentTab = renderToStaticMarkup(
      createElement(BrowserProfileMenu, {
        profiles,
        chromeAccounts: [],
        activeId: DEFAULT_PROFILE_ID,
        compact: true,
        tabCounts: {
          [DEFAULT_PROFILE_ID]: { tabs: 1, sessions: 1, agentTabs: 0 },
          "prof_rob-norfbay-com": { tabs: 2, sessions: 2, agentTabs: 1 },
        },
        onChanged: asyncNoop,
        onAddChromeAccount: asyncNoop,
        onCloseTabsOf: asyncNoop,
        onNotify: () => {},
      }),
    );
    expect(htmlWithAgentTab).toContain('data-other-profiles-indicator="agent"');

    const htmlAllProfiles = renderToStaticMarkup(
      createElement(BrowserProfileMenu, {
        profiles,
        chromeAccounts: [],
        activeId: "prof_rob-norfbay-com",
        compact: true,
        showAllProfiles: true,
        tabCounts: {
          [DEFAULT_PROFILE_ID]: { tabs: 1, sessions: 1, agentTabs: 0 },
          "prof_rob-norfbay-com": { tabs: 2, sessions: 2, agentTabs: 0 },
        },
        onChanged: asyncNoop,
        onAddChromeAccount: asyncNoop,
        onCloseTabsOf: asyncNoop,
        onNotify: () => {},
      }),
    );
    expect(htmlAllProfiles).toContain('aria-label="Browser profile: All profiles"');
    expect(htmlAllProfiles).toContain("All profiles");
    expect(htmlAllProfiles).not.toContain("data-other-profiles-indicator");
  });
});
