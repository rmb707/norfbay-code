import { lazy, Suspense, useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { AppWindow, ArrowLeft, ArrowUp, Columns2, Bot, Check, Fingerprint, Globe, KeyRound, LockKeyhole, Monitor, RefreshCw, X } from "lucide-react";
import { api, errorText } from "../api";
import { sameSite, shortAddress, shown, toUrl } from "../browser/address";
import { openBrowserWindow } from "../browser/BrowserWindow";
import { keepOnly } from "../browser/pageMemory";
import { PageTabs, type PageTab } from "../browser/PageTabs";
import {
  DEFAULT_PROFILE_ID,
  filterPagesForProfile,
  profileIdOf,
  pruneRememberedSessions,
  rememberProfileSession,
  resolveProfileTarget,
  summarizeProfileTabs,
} from "../browser/profileTabs";
import { inOrder, moveTab, opensBehind } from "../browser/tabOrder";
import { useLostKeys } from "../hooks/useKeysAround";
import { combinationOf, MAC } from "../keyboard/keys";
import { browserProfileName } from "../modelLabels";
import type { BrowserProfileInfo, BrowserSessionSummary, ClusterTarget, SignInCheckpoint, SystemChromeProfileHint } from "../types";
import { BrowserPane, sizeOfNew, type BrowserTask, type PageKeys } from "./BrowserPane";
import { BrowserProfileMenu, profileColor, type BrowserProfileMenuHandle } from "./BrowserProfileMenu";
import { ComputerPane } from "./ComputerPane";
import { FullWindow } from "./FullWindow";
import { SignIns } from "./SignIns";
import { Tooltip } from "./Tooltip";

const BrowserPair = lazy(() => import("./BrowserPair").then(m => ({ default: m.BrowserPair })));
const PrivatePreview = lazy(() => import("./PrivatePreview").then(m => ({ default: m.PrivatePreview })));
const VirtualDesktop = lazy(() => import("./VirtualDesktop").then(m => ({ default: m.VirtualDesktop })));
const views = [
  { id: "compare", label: "Compare side by side", icon: Columns2 },
  { id: "private", label: "Private preview", icon: LockKeyhole },
  { id: "desktop", label: "Background program", icon: AppWindow },
] as const;

const CHECK_EVERY = 2500;

export type Page = Pick<BrowserSessionSummary, "session_id" | "url" | "title" | "profile_id" | "mode" | "viewport_w" | "viewport_h" | "tabs" | "asleep" | "by_person">;
type Shown = { page: Page } | { computer: ClusterTarget };

/** What to come back to when the panel is opened again, all of it at once. */
let last: Shown | null = null;
let lastSessions: BrowserSessionSummary[] | null = null;
let lastProfiles: BrowserProfileInfo[] = [];
let lastProfileId = DEFAULT_PROFILE_ID;
let lastShowAllProfiles = false;
/** Remembers the last viewed tab session per profile for instant in-place switching. */
const lastSessionByProfile = new Map<string, string>();
/** The tabs that were closed here, the newest at the end. */
const closed: Array<{ url: string; profile?: string }> = [];

/**
 * What agents use besides files and commands: web pages and the screens of computers. It lists them, with the sign-ins
 * for them, and shows a picture only of the one someone wants to see.
 */
export function ControlPane({
  projectId,
  parentThreadId,
  waiting,
  openUrl,
  onUrlOpened,
  showSession,
  onSessionShown,
  task,
  onTaskStarted,
  draft,
  onAdded,
  root,
  onAgentSpawned,
  onOpenSignIn,
  onNotify,
}: {
  projectId: string;
  parentThreadId: string | null;
  /** Pages that wait for their owner. */
  waiting: SignInCheckpoint[];
  /** An address to show, such as a dev server someone clicked. */
  openUrl: string | null;
  onUrlOpened: () => void;
  /** An open page to show. */
  showSession: string | null;
  onSessionShown: () => void;
  /** Something to do with the page, chosen elsewhere. */
  task: BrowserTask | null;
  onTaskStarted: () => void;
  /** The message that notes on a page go out with. */
  draft: string;
  /** Something went into the message, which this panel may cover. */
  onAdded: () => void;
  /** Where the files of the project or thread are. */
  root: string;
  onAgentSpawned: (laneId: string) => void;
  onOpenSignIn: (sessionId: string) => void;
  onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void;
}) {
  const [profiles, setProfiles] = useState(lastProfiles);
  const [chromeAccounts, setChromeAccounts] = useState<SystemChromeProfileHint[]>([]);
  const [profileId, setProfileId] = useState(() => (last && "page" in last ? profileIdOf(last.page.profile_id) : lastProfileId));
  const [showAllProfiles, setShowAllProfiles] = useState(lastShowAllProfiles);
  const [sessions, setSessions] = useState(lastSessions);
  const [chromeFound, setChromeFound] = useState(true);
  const [reachable, setReachable] = useState(true);
  const [computers, setComputers] = useState<ClusterTarget[]>([]);
  const [checked, setChecked] = useState(false);
  const [now, setNow] = useState(last);
  const [tool, setTool] = useState<{ thread: string; id: typeof views[number]["id"] } | null>(null);
  const selected = parentThreadId && tool?.thread === parentThreadId ? views.find(v => v.id === tool.id) : null;
  const [address, setAddress] = useState("");
  const [busy, setBusy] = useState("");
  const [wanted, setWanted] = useState("");
  /** Where a new page goes first. */
  const [goes, setGoes] = useState<{ id: string; url: string } | null>(null);
  const [loading, setLoading] = useState(false);
  const [full, setFull] = useState(false);
  /** The tab that was just chosen, until its session shows it. */
  const [chosen, setChosen] = useState("");
  const closing = useRef(new Set<string>());
  const pageRef = useRef<PageKeys>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const profileMenuRef = useRef<BrowserProfileMenuHandle>(null);
  const profileIdRef = useRef(profileId);
  profileIdRef.current = profileId;
  const profileTurn = useRef(0);
  const profilesRefreshTurn = useRef(0);
  const profileSwitchPending = useRef(false);
  /** Someone chose what is shown now, so their next keys are for it. */
  const takesKeys = useRef(false);

  const show = useCallback((what: Shown | null) => {
    setTool(null);
    last = what;
    setNow(what);
    if (what && "page" in what) {
      const pageProfile = rememberProfileSession(lastSessionByProfile, what.page);
      if (pageProfile !== profileIdRef.current) {
        profileTurn.current++;
        profileSwitchPending.current = false;
        lastProfileId = pageProfile;
        profileIdRef.current = pageProfile;
        setProfileId(pageProfile);
        void api.browserSetProfile(pageProfile).catch(() => {});
      }
    }
  }, []);

  const loadProfiles = useCallback(async () => {
    const mine = ++profilesRefreshTurn.current;
    const switchBefore = profileTurn.current;
    const res = await api.browserProfiles();
    if (mine !== profilesRefreshTurn.current) return;
    setProfiles((lastProfiles = res.profiles));
    setChromeAccounts(res.chrome_profiles ?? []);
    if (profileSwitchPending.current || switchBefore !== profileTurn.current) return;
    const active = last && "page" in last ? profileIdOf(last.page.profile_id) : profileIdOf(res.active_profile_id);
    lastProfileId = active;
    profileIdRef.current = active;
    setProfileId(active);
  }, []);

  /** Only the newest answer counts: an older one doesn't know what was opened or closed meanwhile. */
  const turn = useRef(0);
  const loadSessions = useCallback(async () => {
    const mine = ++turn.current;
    const list = await api.browserSessions();
    if (mine !== turn.current) return;
    const open = list.sessions.filter((s) => !closing.current.has(s.session_id));
    setSessions(inOrder(open));
    setChromeFound(list.available);
  }, []);

  useEffect(() => {
    lastSessions = sessions;
    if (sessions) {
      const openIds = sessions.map((s) => s.session_id);
      keepOnly(openIds);
      pruneRememberedSessions(lastSessionByProfile, openIds);
    }
  }, [sessions]);

  /** `check` connects to every computer to see which ones answer, so it only happens when asked for. */
  const loadComputers = useCallback(async (check: boolean) => {
    const { targets } = await api.computerTargets(check);
    setComputers(targets.filter((t) => t.id !== "mac" || t.available));
    setChecked(check);
  }, []);

  useEffect(() => {
    loadProfiles().catch(() => {});
    loadComputers(false).catch(() => {});
  }, [loadProfiles, loadComputers]);

  useEffect(() => {
    if (selected) return;
    let done = false;
    let timer = 0;
    const check = async (first: boolean) => {
      if (first || !document.hidden) {
        try {
          await loadSessions();
          setReachable(true);
        } catch {
          setReachable(false);
        }
      }
      if (!done) timer = window.setTimeout(() => void check(false), CHECK_EVERY);
    };
    void check(true);
    return () => {
      done = true;
      window.clearTimeout(timer);
    };
  }, [loadSessions, selected]);

  const work = async (what: string, failed: string, action: () => Promise<void>) => {
    if (busy) return false;
    setBusy(what);
    try {
      await action();
      return true;
    } catch (err) {
      onNotify(`${failed}: ${errorText(err)}`, { tone: "danger" });
      return false;
    } finally {
      setBusy("");
    }
  };

  const panelRoom = () => {
    const box = rootRef.current?.getBoundingClientRect();
    return box && box.width > 0 && box.height > 0 ? { width: box.width, height: Math.max(320, box.height - 76) } : null;
  };

  /** The tab is there at once, and its page loads in it. `from` is the page whose link it is. */
  const openPage = (url = "", profile = profileIdRef.current, from: string | null = null) =>
    work("open", "The page didn't open", async () => {
      opensBehind(from);
      const { observation: page } = await api.browserCreate({ label: "Tab", profile_id: profile, ...sizeOfNew(panelRoom()) }, parentThreadId);
      const { session_id, label, title, state_id, viewport_w, viewport_h, profile_id, mode } = page;
      const at = new Date().toISOString();
      const opened = { session_id, label, title, state_id, viewport_w, viewport_h, profile_id, mode, url: page.url, element_count: 0, console_errors: 0, by_person: true, created_at: at, updated_at: at };
      turn.current++;
      setSessions((list) => inOrder([...(list ?? []), opened]));
      setAddress("");
      setGoes(shown(url) ? { id: session_id, url } : null);
      show({ page: opened });
    });

  /** Opens a tab behind the one that is shown. */
  const openBehind = async (url: string, profile: string | undefined, from: string) => {
    opensBehind(from);
    const opens = api.browserCreate({ label: "Tab", url, profile_id: profile, ...sizeOfNew(panelRoom()) }, parentThreadId);
    window.setTimeout(() => void loadSessions().catch(() => {}), 250);
    await opens.catch((err) => onNotify(`The page didn't open: ${errorText(err)}`, { tone: "danger" }));
    await loadSessions().catch(() => {});
  };

  const closePages = async (ids: string[]) => {
    turn.current++;
    for (const id of ids) closing.current.add(id);
    setSessions((list) => list && list.filter((s) => !ids.includes(s.session_id) && !ids.includes(s.beside ?? "")));
    if (now && "page" in now && ids.includes(now.page.session_id)) show(null);
    const results = await Promise.allSettled(ids.map((id) => api.browserClose(id)));
    for (const id of ids) closing.current.delete(id);
    const failed = results.find((result) => result.status === "rejected");
    if (failed) onNotify(`The page didn't close: ${errorText(failed.reason)}`, { tone: "danger" });
    await loadSessions().catch(() => {});
  };

  const openWindow = (profile: string | Promise<string>, url: string) => openBrowserWindow(profile, url).then(loadSessions);

  const windowDone = (id: string) =>
    work(id, "The sign-in could not be taken over", async () => {
      await api.browserWindowDone(id);
      await Promise.all([loadSessions(), loadProfiles()]);
      onNotify("Your agents can use the sites you signed in to", { tone: "success" });
    });

  // A dev server someone clicked: show the page that already has it, or a new one.
  useEffect(() => {
    if (!openUrl || !sessions) return;
    onUrlOpened();
    const open = sessions.find((s) => !s.beside && sameSite(s.url, openUrl));
    if (open) show({ page: open });
    else void openPage(openUrl);
  }, [openUrl, sessions]);

  useEffect(() => {
    const wanted = showSession && sessions?.find((s) => s.session_id === showSession);
    if (!wanted) return;
    onSessionShown();
    show({ page: wanted });
  }, [showSession, sessions]);

  useEffect(() => {
    if (!task || (now && "page" in now)) return;
    onTaskStarted();
    onNotify("Show a page first");
  }, [task, now]);

  const askAgent = (e: FormEvent) => {
    e.preventDefault();
    const text = wanted.trim();
    if (!text) return;
    const page = now && "page" in now ? now.page : null;
    const place = page
      ? `Use the open page \`${page.session_id}\` (${shown(page.url) || "still blank"}) with computer_observe and computer_act, passing expected_state_id`
      : "Use websites or computers with the computer_ tools";
    void work("ask", "No agent could be started", async () => {
      const { lane } = await api.spawnLane(projectId, {
        role: "operator",
        title: text.slice(0, 52),
        prompt: `${place}, to do this:\n${text}\nLeave the page open so the person can look at it.`,
        parent_thread_id: parentThreadId,
      });
      setWanted("");
      onNotify("An agent is working on it", { tone: "success" });
      onAgentSpawned(lane.id);
    });
  };

  const pages = (sessions ?? []).filter((s) => !s.beside && !s.profile_id?.startsWith("prof_comparison-"));
  const shownId = now && "page" in now ? now.page.session_id : "";
  const profileStats = summarizeProfileTabs(pages);
  const accounts = Object.keys(profileStats).length;
  const allTabsCount = Object.values(profileStats).reduce((sum, entry) => sum + entry.tabs, 0);
  const visiblePages = filterPagesForProfile(pages, profileId, showAllProfiles);
  const tabs = visiblePages.flatMap((page): PageTab[] => {
    const own = page.tabs ?? [{ id: "", title: page.title, url: page.url, current: true }];
    const chosenHere = own.some((tab) => tab.id && tab.id === chosen);
    return own.map((tab) => {
      const { title, url } = tab.current ? page : tab;
      return {
        key: page.session_id + tab.id,
        session: page.session_id,
        tab: tab.id || undefined,
        profileId: profileIdOf(page.profile_id),
        name: shown(url) ? title || shortAddress(url) : "New tab",
        url: shown(url),
        icon: (tab.current && page.icon) || undefined,
        color: showAllProfiles && accounts > 1 ? profileColor(profiles, page.profile_id) : undefined,
        shown: page.session_id === shownId && (chosenHere ? tab.id === chosen : tab.current),
        loading: loading && page.session_id === shownId && tab.current,
        byAgent: !page.by_person,
        asleep: Boolean(page.asleep),
      };
    });
  });

  const switchProfile = async (nextId: string) => {
    const target = profileIdOf(nextId);
    const mine = ++profileTurn.current;
    profileSwitchPending.current = true;
    const prevProfile = profileIdRef.current;
    const prevNow = now;
    const prevShowAll = showAllProfiles;
    const inBrowser = Boolean(now && "page" in now);
    if (now && "page" in now) rememberProfileSession(lastSessionByProfile, now.page);

    lastProfileId = target;
    profileIdRef.current = target;
    setProfileId(target);
    lastShowAllProfiles = false;
    setShowAllProfiles(false);

    const plan = inBrowser ? resolveProfileTarget(pages, target, lastSessionByProfile) : null;
    if (plan?.action === "show") {
      takesKeys.current = true;
      show({ page: plan.page });
    }

    try {
      await api.browserSetProfile(target);
      if (plan?.action === "open" && mine === profileTurn.current) {
        const opened = await openPage("", target);
        if (!opened && mine === profileTurn.current && prevNow && "page" in prevNow) {
          const restored = profileIdOf(prevNow.page.profile_id);
          lastProfileId = restored;
          profileIdRef.current = restored;
          setProfileId(restored);
          lastShowAllProfiles = prevShowAll;
          setShowAllProfiles(prevShowAll);
          void api.browserSetProfile(restored).catch(() => {});
        }
      }
    } catch (err) {
      if (mine === profileTurn.current) {
        lastProfileId = prevProfile;
        profileIdRef.current = prevProfile;
        setProfileId(prevProfile);
        lastShowAllProfiles = prevShowAll;
        setShowAllProfiles(prevShowAll);
        if (plan?.action === "show") show(prevNow);
      }
      throw err;
    } finally {
      if (mine === profileTurn.current) profileSwitchPending.current = false;
    }
  };

  const toggleAllProfiles = () => {
    const next = !showAllProfiles;
    lastShowAllProfiles = next;
    setShowAllProfiles(next);
  };

  const profileMenu = (compact: boolean) => (
    <BrowserProfileMenu
      ref={profileMenuRef}
      profiles={profiles}
      chromeAccounts={chromeAccounts}
      activeId={profileId}
      tabCounts={profileStats}
      showAllProfiles={showAllProfiles}
      compact={compact}
      keepOpenOnCreate={!compact}
      onSwitchProfile={switchProfile}
      onToggleAllProfiles={toggleAllProfiles}
      onChanged={loadProfiles}
      onAddChromeAccount={async (account, color) => {
        const name = account.email && !account.name.includes(account.email) ? `${account.name} (${account.email})` : account.name;
        const id = api.browserCreateProfile({ name: name.slice(0, 78), color }).then(async ({ profile }) => {
          await api.browserSetProfile(profile.id);
          return profile.id;
        });
        await openWindow(id, "https://accounts.google.com");
      }}
      onCloseTabsOf={async (id) => {
        const target = profileIdOf(id);
        const ids = (sessions ?? []).filter((s) => profileIdOf(s.profile_id) === target).map((s) => s.session_id);
        if (ids.length > 0) await closePages(ids);
      }}
      onNotify={onNotify}
    />
  );
  useEffect(() => {
    if (!takesKeys.current) return;
    takesKeys.current = false;
    rootRef.current?.focus({ preventScroll: true }); // for a page that can't take them yet
    pageRef.current?.focus();
  }, [shownId, chosen, full]);
  const profileOf = (tab: PageTab) => pages.find((page) => page.session_id === tab.session)?.profile_id;

  const actOn = async (tab: PageTab, failed: string, action: string) => {
    await api.browserAct(tab.session, { action, tab: tab.tab, accept_dialog: false }).catch((err) => onNotify(`${failed}: ${errorText(err)}`, { tone: "danger" }));
    await loadSessions().catch(() => {});
  };
  const showTab = (tab: PageTab) => {
    const page = pages.find((page) => page.session_id === tab.session);
    if (!page) return;
    show({ page });
    if (!tab.tab || page.tabs?.find((one) => one.id === tab.tab)?.current) return;
    setChosen(tab.tab);
    void actOn(tab, "The tab didn't open", "switch_tab").finally(() => setChosen(""));
  };
  const closeTab = (tab: PageTab) => {
    if (tab.url) closed.push({ url: tab.url, profile: profileOf(tab) });
    if (tabs.filter((other) => other.session === tab.session).length > 1) return void actOn(tab, "The tab didn't close", "close_tab");
    const at = tabs.findIndex((other) => other.key === tab.key);
    const next = tab.shown && (tabs[at + 1] ?? tabs[at - 1]);
    takesKeys.current = tab.shown;
    void closePages([tab.session]);
    if (next) showTab(next);
  };
  const reopen = () => {
    const one = closed.pop();
    if (one) void openPage(one.url, one.profile);
  };

  /** The keys of any browser, while the keyboard is in this panel. */
  const onKeys = (e: KeyboardEvent) => {
    const keys = combinationOf(e);
    if (!keys) return;
    const at = tabs.findIndex((tab) => tab.shown);
    const goTo = (tab: PageTab | undefined) => tab && (() => showTab(tab));
    const next = (by: number) => goTo(tabs[(at + by + tabs.length) % tabs.length]);
    const number = Number(/^mod\+([1-9])$/.exec(keys)?.[1]);
    const page = pageRef.current;
    const does: Record<string, (() => void) | null | undefined> = {
      "mod+t": () => void openPage(),
      "mod+shift+t": reopen,
      "mod+shift+m": chromeFound ? () => profileMenuRef.current?.toggle() : undefined,
      "mod+w": tabs[at] && (() => closeTab(tabs[at])),
      "mod+tab": next(1),
      "mod+shift+tab": next(-1),
      "mod+l": page?.address,
      "mod+r": page?.reload,
      f5: page?.reload,
      "mod+[": page?.back,
      "mod+]": page?.forward,
      "mod+=": page && (() => page.zoom(1)),
      "mod+shift+=": page && (() => page.zoom(1)),
      "mod+-": page && (() => page.zoom(-1)),
      "mod+0": page && (() => page.zoom(0)),
      "mod+d": page?.bookmark,
      "mod+shift+b": page?.bookmarksBar,
      [MAC ? "mod+y" : "mod+h"]: page?.history,
    };
    const run = number ? goTo(number === 9 ? tabs.at(-1) : tabs[number - 1]) : does[keys];
    if (!run) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat && !keys.endsWith("tab")) return;
    takesKeys.current = number > 0 || keys.endsWith("tab");
    run();
  };
  useLostKeys(rootRef, onKeys);
  const row = (key: string, icon: ReactNode, title: string, about: ReactNode, actions: ReactNode) => (
    <li key={key} className="flex items-center gap-2 rounded-lg py-1 pl-2 hover:bg-[var(--surface-hover)]">
      {icon}
      <div className="min-w-0 flex-1">
        <div className="truncate text-[var(--fg)]" title={title}>
          {title}
        </div>
        {about && <div className="truncate text-[11px] text-[var(--fg-subtle)]">{about}</div>}
      </div>
      {actions}
    </li>
  );
  const heading = (text: string, more?: ReactNode) => (
    <div className="flex min-h-7 items-center gap-1.5">
      <h3 className="min-w-0 flex-1 font-semibold text-[var(--fg)]">{text}</h3>
      {more}
    </div>
  );

  const list = (
    <div className="min-h-0 flex-1 space-y-5 overflow-y-auto p-3 text-[12px]">
      {waiting.length > 0 && (
        <section aria-label="Needs you">
          {heading("Needs you")}
          <ul>
            {waiting.map((one) =>
              row(
                one.session_id,
                one.ask?.by_fingerprint ? <Fingerprint className="h-4 w-4 shrink-0 text-[var(--accent)]" /> : <KeyRound className="h-4 w-4 shrink-0 text-[var(--accent)]" />,
                one.ask?.site || one.gate.domain,
                one.ask?.by_fingerprint ? "Give your fingerprint" : one.gate.kind === "login_form" ? one.title : one.gate.reason,
                !one.ask?.by_fingerprint && (
                  <button type="button" onClick={() => onOpenSignIn(one.session_id)} className="h-7 shrink-0 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110">
                    Sign in
                  </button>
                ),
              ),
            )}
          </ul>
        </section>
      )}

      <section aria-label="Pages">
        {heading("Pages", chromeFound && profileMenu(false))}
        {!chromeFound ? (
          <p className="leading-relaxed text-[var(--fg-muted)]">Install Google Chrome or Chromium on the computer NB Code runs on, then restart NB Code.</p>
        ) : (
          <>
            <form
              onSubmit={(e) => {
                e.preventDefault();
                if (address.trim()) void openPage(toUrl(address));
              }}
              className="flex gap-1.5 py-1"
            >
              <input
                inputMode="url"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                value={address}
                onChange={(e) => setAddress(e.target.value)}
                aria-label="Address"
                placeholder="Open a page"
                className="h-8 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none pointer-coarse:h-10"
              />
              <Tooltip label="Sign in separately" hint="A separate window opens. Your agents can then use the site signed in">
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void work("window", "The window didn't open", () => openWindow(profileId, toUrl(address) || "https://accounts.google.com"))}
                  className="nb-tool-btn h-8"
                >
                  <KeyRound className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
              {busy === "open" && <RefreshCw className="my-auto h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)] motion-safe:animate-spin" aria-label="Opening" />}
            </form>
            <ul>
              {pages.map((page) => {
                const name = shown(page.url) ? page.title || shortAddress(page.url) : "New tab";
                const window = page.mode === "window" || page.mode === "real_chrome";
                const pageProfile = profiles.find((p) => p.id === profileIdOf(page.profile_id));
                const profileLabel = accounts > 1 && pageProfile ? browserProfileName(pageProfile.name) : "";
                const where = window ? "In a separate window" : shortAddress(shown(page.url));
                const about = profileLabel && where ? `${profileLabel} · ${where}` : profileLabel || where;
                return row(
                  page.session_id,
                  <span className="mx-1 h-1.5 w-1.5 shrink-0 rounded-full" style={{ backgroundColor: profileColor(profiles, page.profile_id) }} />,
                  name,
                  about,
                  <>
                    {window && (
                      <button type="button" disabled={Boolean(busy)} title="Closes the window. Your agents stay signed in" onClick={() => void windowDone(page.session_id)} className="nb-tool-btn">
                        <Check className="h-3.5 w-3.5" />
                        Done
                      </button>
                    )}
                    <button type="button" onClick={() => show({ page })} aria-label={`Show ${name}`} className="nb-tool-btn">
                      Show
                    </button>
                    <button type="button" disabled={Boolean(busy)} onClick={() => void closePages([page.session_id])} aria-label={`Close ${name}`} title="Close" className="nb-tool-btn">
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </>,
                );
              })}
            </ul>
            {sessions?.length === 0 && <p className="px-2 py-1 text-[var(--fg-subtle)]">Pages your agents use show up here.</p>}
          </>
        )}
      </section>

      {parentThreadId && (
        <section aria-label="Thread tools">
          {heading("In this thread")}
          <div className="flex flex-wrap gap-1.5">
            {views.map(({ id, icon: Icon, label }) => (
              <button key={id} type="button" data-thread-view={id} data-private-preview-show={id === "private" || undefined} onClick={() => setTool({ id, thread: parentThreadId })}
                className="inline-flex min-h-8 items-center gap-1.5 rounded-lg border border-[var(--border)] px-2.5 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11">
                <Icon className="size-3.5 text-[var(--accent)]" />{label}
              </button>
            ))}
          </div>
        </section>
      )}
      <SignIns onNotify={onNotify} onOpenSite={url => void openPage(url)} />

      {computers.length > 0 && (
        <section aria-label="Computers">
          {heading(
            "Computers",
            <Tooltip label="Check all computers" hint="Connects to each one to see which answer">
              <button type="button" disabled={Boolean(busy)} onClick={() => void work("computers", "The computers could not be checked", () => loadComputers(true))} className="nb-tool-btn">
                <RefreshCw className={`h-3.5 w-3.5 ${busy === "computers" ? "motion-safe:animate-spin" : ""}`} />
              </button>
            </Tooltip>,
          )}
          <ul>
            {computers.map((computer) => {
              const [name] = computer.label.split(/\s*\(/);
              const known = checked || computer.id === "mac";
              return row(
                computer.id,
                <Monitor className={`h-3.5 w-3.5 shrink-0 ${known && !computer.available ? "text-[var(--danger)]" : "text-[var(--fg-subtle)]"}`} />,
                name,
                known && !computer.available ? "Doesn't answer" : known && computer.screen_setup === "install" ? "Not set up" : known && computer.permissions_ok === false ? (computer.id === "mac" ? "Needs a permission" : computer.transport === "ssh" ? "Its screen doesn't answer" : "Locked") : null,
                <button type="button" onClick={() => show({ computer })} aria-label={`Show ${name}`} className="nb-tool-btn mr-7">
                  Show
                </button>,
              );
            })}
          </ul>
        </section>
      )}
    </div>
  );

  if (selected && parentThreadId) {
    return (
      <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
        <header className="flex items-center gap-2 border-b border-[var(--border)] px-2 py-1.5 text-xs">
          <button type="button" className="nb-tool-btn" aria-label="Back to all pages and computers" onClick={() => setTool(null)}>
            <ArrowLeft className="size-4" />
          </button>
          <span className="font-medium">{selected.label}</span>
        </header>
        <Suspense fallback={<div className="m-auto text-xs text-[var(--fg-muted)]" role="status">Opening…</div>}>
          {selected.id === "compare" && <BrowserPair threadId={parentThreadId} projectId={projectId} />}
          {selected.id === "private" && <PrivatePreview key={parentThreadId} threadId={parentThreadId} projectId={projectId} />}
          {selected.id === "desktop" && <VirtualDesktop threadId={parentThreadId} projectId={projectId} />}
        </Suspense>
      </div>
    );
  }

  const view = (
    <div ref={rootRef} tabIndex={-1} onKeyDown={(e) => onKeys(e.nativeEvent)} className="flex outline-none min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      {!reachable && (
        <div role="status" className="shrink-0 border-b border-[var(--border)] bg-[var(--danger)]/10 px-3 py-1.5 text-[12px] text-[var(--danger)]">
          NB Code doesn't answer. Trying again…
        </div>
      )}
      {(shownId || busy === "open" || (!now && tabs.length > 0)) && (
        <PageTabs
          tabs={tabs}
          activeProfileId={profileId}
          showAllProfiles={showAllProfiles}
          profileMenu={shownId && chromeFound ? profileMenu(true) : undefined}
          opening={busy === "open"}
          canReopen={closed.length > 0}
          full={full}
          onFull={() => {
            takesKeys.current = true;
            setFull(!full);
          }}
          onMove={(session, to) => {
            moveTab(session, to);
            setSessions((list) => list && inOrder(list));
          }}
          onHome={() => show(null)}
          onShow={(tab, byPointer) => {
            takesKeys.current = byPointer;
            showTab(tab);
          }}
          onClose={closeTab}
          onCloseOthers={(tab) => {
            showTab(tab);
            void closePages([...new Set(tabs.map((other) => other.session))].filter((id) => id !== tab.session));
          }}
          onNew={() => void openPage()}
          onReload={(tab) => (tab.shown ? pageRef.current?.reload() : void actOn(tab, "The page didn't reload", "reload"))}
          onDuplicate={(tab) => void openPage(tab.url, profileOf(tab), tab.session)}
          onReopen={reopen}
          onCopy={(tab) => navigator.clipboard.writeText(tab.url).then(() => onNotify("Copied address", { tone: "success" }), (err) => onNotify(`The address could not be copied: ${errorText(err)}`, { tone: "danger" }))}
        />
      )}
      {now && "page" in now ? (
        <BrowserPane
          ref={pageRef}
          key={now.page.session_id}
          page={sessions?.find((s) => s.session_id === now.page.session_id) ?? now.page}
          gone={Boolean(sessions) && !sessions!.some((s) => s.session_id === now.page.session_id) && !busy}
          besideId={sessions?.find((s) => s.beside === now.page.session_id)?.session_id}
          goTo={goes?.id === now.page.session_id ? goes.url : undefined}
          onWent={() => setGoes(null)}
          onListChanged={loadSessions}
          onReopen={(url) => void openPage(url, now.page.profile_id)}
          onOpen={(url, show) => void (show ? openPage(url, now.page.profile_id, now.page.session_id) : openBehind(url, now.page.profile_id, now.page.session_id))}
          onLoading={setLoading}
          otherTabs={tabs.filter((tab) => !tab.shown)}
          onShowTab={(tab) => {
            takesKeys.current = true;
            showTab(tab);
          }}
          projectId={projectId}
          parentThreadId={parentThreadId}
          task={task}
          onTaskStarted={onTaskStarted}
          draft={draft}
          onAdded={onAdded}
          root={root}
          onOpenSignIn={() => onOpenSignIn(now.page.session_id)}
          onNotify={onNotify}
        />
      ) : now ? (
        <ComputerPane key={now.computer.id} computer={now.computer} onBack={() => show(null)} onNotify={onNotify} />
      ) : sessions === null && reachable ? (
        <div role="status" className="flex flex-1 items-center justify-center gap-2 text-[12px] text-[var(--fg-subtle)]">
          <Globe className="h-3.5 w-3.5" />
          Loading…
        </div>
      ) : (
        list
      )}

      <form onSubmit={askAgent} className="flex shrink-0 items-center gap-2 border-t border-[var(--border)] px-3 py-2">
        <Bot className="h-4 w-4 shrink-0 text-[var(--fg-muted)]" />
        <input
          value={wanted}
          onChange={(e) => setWanted(e.target.value)}
          disabled={busy === "ask"}
          aria-label={now && "page" in now ? "Ask an agent to use this page" : "Ask an agent to use a website or computer"}
          placeholder={now && "page" in now ? "Ask an agent to use this page" : "Ask an agent to use a website"}
          className="h-8 min-w-0 flex-1 bg-transparent text-[12.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:outline-none"
        />
        <Tooltip label="Start the agent">
          <button type="submit" disabled={!wanted.trim() || Boolean(busy)} className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-[var(--accent)] text-[var(--accent-fg)] disabled:opacity-35">
            {busy === "ask" ? <RefreshCw className="h-3.5 w-3.5 motion-safe:animate-spin" /> : <ArrowUp className="h-3.5 w-3.5" />}
          </button>
        </Tooltip>
      </form>
    </div>
  );
  return full && (allTabsCount > 0 || Boolean(shownId) || busy === "open") ? <FullWindow label="Browser" onClose={() => setFull(false)}>{view}</FullWindow> : view;
}
