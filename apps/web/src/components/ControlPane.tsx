import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { ArrowUp, Bot, Check, Fingerprint, Globe, KeyRound, Monitor, RefreshCw, X } from "lucide-react";
import { api, errorText } from "../api";
import { BLANK_PAGE, sameSite, shortAddress, shown, toUrl } from "../browser/address";
import type { BrowserObservation, BrowserProfileInfo, BrowserSessionSummary, ClusterTarget, SignInCheckpoint, SystemChromeProfileHint } from "../types";
import { BrowserPane, type BrowserTask } from "./BrowserPane";
import { BrowserProfileMenu, profileColor } from "./BrowserProfileMenu";
import { ComputerPane } from "./ComputerPane";
import { SignIns } from "./SignIns";
import { Tooltip } from "./Tooltip";

const CHECK_EVERY = 2500;

export type Page = Pick<BrowserSessionSummary, "session_id" | "url" | "title" | "profile_id" | "mode" | "viewport_w" | "viewport_h">;
type Shown = { page: Page } | { computer: ClusterTarget };

/** What to come back to when the panel is opened again. */
let last: Shown | null = null;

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
  const [profiles, setProfiles] = useState<BrowserProfileInfo[]>([]);
  const [chromeAccounts, setChromeAccounts] = useState<SystemChromeProfileHint[]>([]);
  const [profileId, setProfileId] = useState("nb-default");
  const [sessions, setSessions] = useState<BrowserSessionSummary[] | null>(null);
  const [chromeFound, setChromeFound] = useState(true);
  const [reachable, setReachable] = useState(true);
  const [computers, setComputers] = useState<ClusterTarget[]>([]);
  const [checked, setChecked] = useState(false);
  const [now, setNow] = useState(last);
  const [address, setAddress] = useState("");
  const [busy, setBusy] = useState("");
  const [wanted, setWanted] = useState("");

  const show = useCallback((what: Shown | null) => {
    last = what;
    setNow(what);
  }, []);

  const loadProfiles = useCallback(async () => {
    const res = await api.browserProfiles();
    setProfiles(res.profiles);
    setChromeAccounts(res.chrome_profiles ?? []);
    setProfileId(res.active_profile_id);
  }, []);

  /** Only the newest answer counts: an older one doesn't know what was opened or closed meanwhile. */
  const turn = useRef(0);
  const loadSessions = useCallback(async () => {
    const mine = ++turn.current;
    const list = await api.browserSessions();
    if (mine !== turn.current) return;
    setSessions(list.sessions.toSorted((a, b) => a.created_at.localeCompare(b.created_at)));
    setChromeFound(list.available);
  }, []);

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
  }, [loadSessions]);

  const work = async (what: string, failed: string, action: () => Promise<void>) => {
    if (busy) return;
    setBusy(what);
    try {
      await action();
    } catch (err) {
      onNotify(`${failed}: ${errorText(err)}`, { tone: "danger" });
    } finally {
      setBusy("");
    }
  };

  const shownPage = (page: BrowserObservation) => {
    turn.current++;
    show({ page });
  };

  const openPage = (url: string) =>
    work("open", "The page didn't open", async () => {
      const { observation } = await api.browserCreate({ label: "Tab", url, profile_id: profileId });
      setAddress("");
      shownPage(observation);
    });

  const closePage = (id: string) =>
    work(id, "The page didn't close", async () => {
      await api.browserClose(id);
      if (now && "page" in now && now.page.session_id === id) show(null);
      await loadSessions();
    });

  const openWindow = (profile: string, url: string) => api.browserWindow(profile, url).then(loadSessions);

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

  const pages = (sessions ?? []).filter((s) => !s.beside);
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
        {heading(
          "Pages",
          chromeFound && (
            <BrowserProfileMenu
              profiles={profiles}
              chromeAccounts={chromeAccounts}
              activeId={profileId}
              onChanged={loadProfiles}
              onAddChromeAccount={async (account, color) => {
                const name = account.email && !account.name.includes(account.email) ? `${account.name} (${account.email})` : account.name;
                const { profile } = await api.browserCreateProfile({ name: name.slice(0, 78), color });
                await api.browserSetProfile(profile.id);
                await openWindow(profile.id, "https://accounts.google.com");
              }}
              onCloseTabsOf={async (id) => {
                await Promise.all((sessions ?? []).filter((s) => s.profile_id === id).map((s) => api.browserClose(s.session_id)));
                await loadSessions();
              }}
              onNotify={onNotify}
            />
          ),
        )}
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
              <Tooltip label="Sign in in a Chrome window" hint="It opens on the computer NB Code runs on. Your agents can then use the site signed in">
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void work("window", "Chrome didn't open", () => openWindow(profileId, toUrl(address) || "https://accounts.google.com"))}
                  className="nb-tool-btn h-8"
                >
                  <KeyRound className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
              {busy === "open" && <RefreshCw className="my-auto h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)] motion-safe:animate-spin" aria-label="Opening" />}
            </form>
            <ul>
              {pages.map((page) => {
                const name = shown(page.url) ? page.title || shortAddress(page.url) : "Blank page";
                const window = page.mode === "real_chrome";
                return row(
                  page.session_id,
                  <span className="mx-1 h-1.5 w-1.5 shrink-0 rounded-full" style={{ backgroundColor: profileColor(profiles, page.profile_id) }} />,
                  name,
                  window ? "In a Chrome window on your computer" : shortAddress(shown(page.url)),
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
                    <button type="button" disabled={Boolean(busy)} onClick={() => void closePage(page.session_id)} aria-label={`Close ${name}`} title="Close" className="nb-tool-btn">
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

      <SignIns onNotify={onNotify} />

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

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      {!reachable && (
        <div role="status" className="shrink-0 border-b border-[var(--border)] bg-[var(--danger)]/10 px-3 py-1.5 text-[12px] text-[var(--danger)]">
          NB Code doesn't answer. Trying again…
        </div>
      )}
      {now && "page" in now ? (
        <BrowserPane
          key={now.page.session_id}
          page={sessions?.find((s) => s.session_id === now.page.session_id) ?? now.page}
          gone={Boolean(sessions) && !sessions!.some((s) => s.session_id === now.page.session_id) && !busy}
          besideId={sessions?.find((s) => s.beside === now.page.session_id)?.session_id}
          onListChanged={loadSessions}
          onReopen={(url) => openPage(url || BLANK_PAGE)}
          onBack={() => show(null)}
          onClose={() => void closePage(now.page.session_id)}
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
}
