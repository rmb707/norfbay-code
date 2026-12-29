import { useCallback, useEffect, useImperativeHandle, useRef, useState, type Ref } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  BookMarked,
  Crosshair,
  CircleDot,
  Diff,
  FileDown,
  Hash,
  History as HistoryIcon,
  ImageDown,
  Keyboard,
  KeyRound,
  RotateCw,
  Search,
  Smartphone,
  SquareTerminal,
  Star,
  WifiOff,
  X,
} from "lucide-react";
import { ApiError, api, errorText } from "../api";
import { KEYS, MAC } from "../shortcuts";
import type { BrowserObservation, Download } from "../types";
import { AddressBox } from "../browser/AddressBox";
import { BLANK_PAGE, isDevServer, searchUrl, shortAddress, shown, withoutPassword } from "../browser/address";
import { dropBookmark, keepBookmark, useBookmarks } from "../browser/bookmarks";
import { NewTab } from "../browser/NewTab";
import type { PageTab } from "../browser/PageTabs";
import { PlacesDialog, type PlacesPart } from "../browser/PlacesDialog";
import { BookmarksBar } from "../browser/BookmarksBar";
import { DownloadsBar } from "../browser/DownloadsBar";
import { BesideView } from "../browser/BesideView";
import { clockTime, CompareView, type Comparison } from "../browser/CompareView";
import { FilesWanted } from "../browser/FilesWanted";
import { PageContextMenu, type PageSpot } from "../browser/PageContextMenu";
import { PageFindBar } from "../browser/PageFindBar";
import { see, seenOf } from "../browser/pageMemory";
import { PageMenu, type PageMenuItem } from "../browser/PageMenu";
import { PointBar } from "../browser/PointBar";
import { PointLayer, usePointing } from "../browser/PointLayer";
import { ProblemsBar } from "../browser/ProblemsBar";
import { RecordingBar, type RecordingNow } from "../browser/RecordingBar";
import { RecordingView, type Recording } from "../browser/RecordingView";
import { looksLike, PHONE, SizeMenu, USUAL_LOOK, zoomedBy, type PageLook } from "../browser/SizeMenu";
import { fenced } from "../composer/message";
import { addToDraft } from "../composer/useDraft";
import { BrowserInspector } from "./BrowserInspector";
import { BrowserLiveView, type LiveViewHandle, type PageNote } from "./BrowserLiveView";
import type { Page } from "./ControlPane";
import { Tooltip } from "./Tooltip";

const CHECK_EVERY = 2500;
/** Whether pages follow the size of the panel, once someone chose. Until then their own do, and those of agents don't. */
let fitsPanel: boolean | null = null;
const BAR = "nb-bookmarks-bar";
/** The room that the panel has for a page. */
let room = { width: 0, height: 0 };
/** The size for a new page, so that it needn't change right away. */
export const sizeOfNew = (fallback?: { width: number; height: number } | null) => {
  if (fitsPanel === false) return {};
  const at =
    room.width > 0
      ? room
      : fallback && fallback.width > 0
        ? { width: Math.max(320, Math.round(fallback.width)), height: Math.max(320, Math.round(fallback.height)) }
        : null;
  return at ? { ...at, mobile: false } : {};
};

export type BrowserTask = "point" | "record";

/** What the keys of a browser do with the page on screen. */
export interface PageKeys {
  /** The keys go to the page, or to the address of an empty one. */
  focus: () => void;
  address: () => void;
  bookmark: () => void;
  bookmarksBar: () => void;
  history: () => void;
  reload: () => void;
  back: () => void;
  forward: () => void;
  /** 0 is the usual size. */
  zoom: (step: number) => void;
}

/** One page, live: a person clicks and types in it, together with their agents. */
export function BrowserPane({
  page: listed,
  gone,
  besideId,
  goTo,
  onWent,
  onListChanged,
  onReopen,
  onOpen,
  onLoading,
  otherTabs,
  onShowTab,
  projectId,
  parentThreadId,
  task: wantedTask,
  onTaskStarted,
  draft,
  onAdded,
  root,
  onOpenSignIn,
  onNotify,
  ref,
}: {
  /** What the list of pages knows of it. */
  page: Page;
  /** It is no longer open. */
  gone: boolean;
  /** The same page in a second size. */
  besideId?: string;
  /** Where a new page goes first. */
  goTo?: string;
  onWent: () => void;
  onListChanged: () => Promise<void>;
  onReopen: (url: string) => void;
  /** Opens another tab, and shows it or stays here. */
  onOpen: (url: string, show: boolean) => void;
  onLoading: (loading: boolean) => void;
  otherTabs: PageTab[];
  onShowTab: (tab: PageTab) => void;
  projectId: string;
  parentThreadId: string | null;
  /** Something to do with the page, chosen elsewhere. */
  task: BrowserTask | null;
  onTaskStarted: () => void;
  /** The message that notes on a page go out with. */
  draft: string;
  /** Something went into the message, which this panel may cover. */
  onAdded: () => void;
  /** Where the files of the project or thread are. */
  root: string;
  onOpenSignIn: () => void;
  onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void;
  ref?: Ref<PageKeys>;
}) {
  const id = listed.session_id;
  const account = listed.profile_id ?? "nb-default";
  const [current, setPage] = useState<BrowserObservation | null>(() => {
    const { page } = seenOf(id);
    // The list knows newer ones.
    return page ? { ...page, url: listed.url, title: listed.title } : null;
  });
  useEffect(() => {
    if (current) see(id, { page: { ...current, screenshot_jpeg_base64: null } });
  }, [id, current]);
  const [failed, setFailed] = useState("");
  const [working, setWorking] = useState(0);
  const [loading, setLoading] = useState(false);
  const [live, setLive] = useState(false);
  const [downloads, setDownloads] = useState<Download[]>([]);
  const viewRef = useRef<LiveViewHandle>(null);

  /** Where the page is on its way to. */
  const [heading, setHeading] = useState("");
  const addressRef = useRef<{ focus: () => void }>(null);
  const paneRef = useRef<HTMLDivElement>(null);
  const [places, setPlaces] = useState<PlacesPart | null>(null);
  const bookmarks = useBookmarks();
  const [bar, setBar] = useState(() => localStorage.getItem(BAR) === "1");
  const [numbers, setNumbers] = useState(false);
  const [details, setDetails] = useState(false);
  const [fit, setFit] = useState(fitsPanel ?? Boolean(listed.by_person));
  const [reloads, setReloads] = useState(0);
  const [finding, setFinding] = useState(false);
  const [wanted, setWanted] = useState<{ several: boolean } | null>(null);
  const [found, setFound] = useState<{ at: number; count: number } | null>(null);
  const [hiddenErrors, setHiddenErrors] = useState("");
  const [crashed, setCrashed] = useState(false);
  const [recording, setRecording] = useState<RecordingNow | null>(null);
  const [ending, setEnding] = useState(false);
  /** Shown over the page until it is closed. */
  const [result, setResult] = useState<{ recording: Recording } | { comparison: Comparison } | null>(null);
  const [waking, setWaking] = useState(Boolean(listed.asleep));
  const [menu, setMenu] = useState<{ spot: PageSpot; at: { x: number; y: number } } | null>(null);
  const stopped = gone || (listed.asleep && !waking) ? "It was closed, or its browser stopped." : failed;
  const liveRef = useRef(live);
  liveRef.current = live;
  const url = shown(current?.url ?? listed.url);
  const title = (url && (current?.title || listed.title || shortAddress(url))) || "Blank page";
  const look: PageLook = current?.look ?? { ...USUAL_LOOK, width: listed.viewport_w, height: listed.viewport_h };
  const view = { width: current?.viewport_w ?? listed.viewport_w, height: current?.viewport_h ?? listed.viewport_h };
  const pointing = usePointing({
    draft,
    url,
    view,
    closer: (spot) => api.browserCloser(id, { spot, project_id: projectId, thread_id: parentThreadId }),
    send: (message) => viewRef.current?.send(message),
    onError: (text) => onNotify(text, { tone: "danger" }),
  });
  const errors = current?.errors ?? 0;

  const fail = useCallback((what: string, err: unknown) => onNotify(`${what}: ${errorText(err)}`, { tone: "danger" }), [onNotify]);

  const listChanged = useRef(onListChanged);
  listChanged.current = onListChanged;
  const loadPage = useCallback(async () => {
    try {
      setPage((await api.browserState(id)).observation);
      return true;
    } catch (err) {
      // A page that still shows live pictures is only busy, and one that asks something waits for the answer.
      if (err instanceof ApiError && err.status !== 409 && !liveRef.current) setFailed(errorText(err));
      return false;
    }
  }, [id]);

  const wake = async () => {
    setWaking(true);
    setFailed("");
    // One that someone closed is gone for good, so its address opens in a new one.
    if (await loadPage()) await listChanged.current().catch(() => {});
    else if (!listed.asleep) onReopen(url);
    setWaking(false);
  };
  useEffect(() => {
    if (listed.asleep) void wake();
  }, []);

  // The names of tabs come from the list.
  const names = `${current?.url} ${current?.title}`;
  const listedNames = useRef("");
  listedNames.current = `${listed.url} ${listed.title}`;
  useEffect(() => {
    if (current && names !== listedNames.current) void listChanged.current().catch(() => {});
  }, [names]);
  const shownTab = listed.tabs?.find((tab) => tab.current)?.id;
  const lastTab = useRef(shownTab);
  useEffect(() => {
    if (lastTab.current !== shownTab) void loadPage();
    lastTab.current = shownTab;
  }, [shownTab, loadPage]);

  // The live picture needs no polling. The rest does while it is on screen.
  const watching = !live || numbers || details;
  const rests = waking || Boolean(stopped);
  useEffect(() => {
    if (rests) return; // Looking at a page that sleeps would wake it.
    let done = false;
    let timer = 0;
    const check = async (first: boolean) => {
      if (first || (watching && !document.hidden)) await loadPage();
      if (!done) timer = window.setTimeout(() => void check(false), CHECK_EVERY);
    };
    void check(true);
    return () => {
      done = true;
      window.clearTimeout(timer);
    };
  }, [watching, rests, loadPage]);

  // What the person just did may have changed the title, the numbers or the sign-in notice.
  const settleRef = useRef(0);
  const refreshSoon = useCallback(() => {
    window.clearTimeout(settleRef.current);
    settleRef.current = window.setTimeout(() => {
      settleRef.current = 0;
      void loadPage();
    }, 500);
  }, [loadPage]);
  useEffect(
    () => () => {
      // Whoever clicks a link and leaves at once finds the page by its new name.
      if (settleRef.current) void api.browserState(id).catch(() => {});
      window.clearTimeout(settleRef.current);
    },
    [id],
  );


  const onNote = (note: PageNote) => {
    if (note.type === "gone") {
      setFailed(note.message);
    } else if (note.type === "loading") {
      setLoading(note.loading);
      if (!note.loading) refreshSoon();
    } else if (note.type === "problems") {
      setPage((page) => page && { ...page, errors: note.count });
    } else if (note.type === "crashed") {
      setCrashed(note.crashed);
    } else if (note.type === "found") {
      setFound(note);
    } else if (note.type === "files_wanted") {
      setWanted(note);
    } else if (note.type === "failed") {
      onNotify(note.message, { tone: "danger" });
    } else if (note.type === "recording") {
      setRecording(note.now);
    } else if (note.type === "downloads") {
      setDownloads(note.files);
    } else if (note.type !== "address") {
      pointing.onNote(note);
    } else {
      setPage((page) => page && { ...page, url: note.url });
    }
  };

  const work = async (failed: string, action: () => Promise<void>) => {
    setWorking((n) => n + 1);
    try {
      await action();
      return true;
    } catch (err) {
      fail(failed, err);
      return false;
    } finally {
      setWorking((n) => n - 1);
    }
  };

  const act = (failed: string, body: Parameters<typeof api.browserAct>[1]) =>
    work(failed, async () => {
      // Whoever moves on leaves an open question of the page unanswered.
      const { observation } = await api.browserAct(id, { ...body, accept_dialog: false });
      setPage(observation);
    });

  const fitRef = useRef(0);
  const changeLook = (change: Partial<PageLook>) => {
    if (change.width) {
      window.clearTimeout(fitRef.current); // Or the panel, which had just changed, would take it back.
      fitsPanel = false;
      setFit(false);
    }
    void act("The size could not be changed", { action: "set_viewport", ...change });
  };

  const fitPanel = (change: Partial<PageLook> = {}) => {
    fitsPanel = true;
    setFit(true);
    // A narrow panel is still no phone.
    const to = { ...change, ...room, mobile: false };
    if (!looksLike(look, to)) void act("The size could not be changed", { action: "set_viewport", ...to });
  };

  const onRoom = (width: number, height: number) => {
    if (width === 0 || height === 0) return; // It is about to go.
    const first = room.width === 0;
    room = { width: Math.max(320, width), height: Math.max(320, height) }; // No page gets smaller.
    if (!fit) return;
    window.clearTimeout(fitRef.current);
    if (first) fitPanel();
    else fitRef.current = window.setTimeout(() => fitPanel(), 300);
  };
  useEffect(() => () => window.clearTimeout(fitRef.current), []);

  const toggleBeside = () =>
    work(besideId ? "The second size didn't close" : "The page didn't open a second time", async () => {
      if (besideId) await api.browserClose(besideId);
      else {
        const other = look.width < 520 ? USUAL_LOOK : PHONE;
        await api.browserCreate({ label: "Second size", url: url || BLANK_PAGE, profile_id: listed.profile_id, beside: id, width: other.width, height: other.height, mobile: other.mobile });
      }
      await onListChanged();
    });

  const reload = () => {
    setReloads((n) => n + 1);
    void act("The page didn't reload", { action: "reload" });
  };

  const savePdf = () =>
    work("The page could not be saved", async () => {
      await api.browserAct(id, { action: "save_pdf" });
    });

  const startRecording = () => void act("The recording didn't start", { action: "record_start" });
  const stopRecording = async () => {
    setEnding(true);
    await work("The recording could not be finished", async () => {
      const { observation } = await api.browserAct(id, { action: "record_stop" });
      setResult({ recording: observation.result as Recording });
    });
    setEnding(false);
  };

  const copyText = (text: string, said: string) => {
    navigator.clipboard.writeText(text).then(
      () => onNotify(said, { tone: "success" }),
      (err) => fail("It could not be copied", err),
    );
  };
  const paste = async () => {
    try {
      const text = await navigator.clipboard.readText();
      if (text) viewRef.current?.send({ type: "text", text });
    } catch (err) {
      fail(`The text could not be pasted. ${MAC ? "⌘V" : "Ctrl+V"} works`, err);
    }
  };

  const donePointing = () => {
    pointing.stop();
    if (pointing.here.length > 0) onAdded();
  };

  const closeResult = () => {
    setResult(null);
    viewRef.current?.focus();
  };

  const keepPicture = () =>
    act("The picture could not be kept", { action: "keep_picture" }).then((kept) => kept && onNotify("Kept. Compare the page with it after a change", { tone: "success" }));
  const compare = () =>
    work("The page could not be compared", async () => {
      const { observation } = await api.browserAct(id, { action: "compare_picture" });
      setResult({ comparison: observation.result as Comparison });
    });

  useEffect(() => {
    if (!wantedTask) return;
    onTaskStarted();
    if (wantedTask === "point") pointing.start();
    else if (!recording) startRecording();
  }, [wantedTask]);

  /** Puts the page's errors into the message, where they can be read and added to before they go out. */
  const askToFix = async () => {
    try {
      const { problems } = await api.browserProblems(id, { project_id: projectId, thread_id: parentThreadId });
      if (problems.length === 0) return onNotify("The page has no errors any more");
      addToDraft(draft, { text: `Find out why this happens on ${url.slice(0, 300)} and fix it:\n\n${fenced(problems.join("\n\n"))}` });
      setHiddenErrors(errorsKey);
      onAdded();
    } catch (err) {
      fail("The errors could not be read", err);
    }
  };

  const go = (target: string) => {
    paneRef.current?.focus({ preventScroll: true }); // Until the page can take the keys, those of the browser work.
    setHeading(withoutPassword(target));
    void act("The page didn't open", { action: "navigate", url: target }).then(() => {
      setHeading("");
      if (document.activeElement === paneRef.current) viewRef.current?.focus();
    });
  };
  const kept = bookmarks.some((one) => one.url === url);
  const keep = () => {
    if (!url) return;
    const does = kept ? dropBookmark(url) : keepBookmark({ url, title: title || shortAddress(url), folder: "" });
    void does.then(() => onNotify(kept ? "Removed the bookmark" : "Added a bookmark", { tone: "success" }), (err) => fail("The bookmark could not be changed", err));
  };
  const toggleBar = () => {
    setBar(!bar);
    localStorage.setItem(BAR, bar ? "" : "1");
  };
  const isBlank = !url && !goTo && working === 0;
  useEffect(() => {
    if (goTo) {
      onWent();
      go(goTo);
    } else if (isBlank && !waking) addressRef.current?.focus();
  }, []);

  const back = () => void act("The page didn't change", { action: "back" });
  const forward = () => void act("The page didn't change", { action: "forward" });
  const zoom = (step: number) => changeLook({ zoom: step ? zoomedBy(look.zoom, step) : 1 });
  useImperativeHandle(ref, () => ({ focus: () => (isBlank ? addressRef.current : viewRef.current)?.focus(), address: () => addressRef.current?.focus(), reload, back, forward, zoom, bookmark: keep, bookmarksBar: toggleBar, history: () => setPlaces({ part: "history" }) }));

  // Pages in development tell their errors to someone who can do something about them.
  const building = isDevServer(url);
  const errorsKey = `${url} ${errors}`;
  const menuItems: PageMenuItem[] = [
    ...(errors > 0 ? [{ icon: AlertTriangle, label: "Ask the agent to fix", hint: errors === 1 ? "1 error" : `${errors} errors`, danger: true, run: () => void askToFix() }] : []),
    { icon: Search, label: "Find on page", hint: KEYS.find, run: () => setFinding(true) },
    { icon: CircleDot, label: recording ? "Stop recording" : "Record what I do", run: recording ? () => void stopRecording() : startRecording },
    ...(current?.kept_at ? [{ icon: Diff, label: `Compare with ${clockTime(current.kept_at)}`, run: () => void compare() }] : []),
    { icon: ImageDown, label: current?.kept_at ? "Keep a new picture" : "Keep a picture to compare", run: () => void keepPicture() },
    { icon: FileDown, label: "Save as PDF", run: () => void savePdf() },
    { icon: HistoryIcon, label: "History", hint: MAC ? "⌘Y" : "Ctrl+H", run: () => setPlaces({ part: "history" }) },
    { icon: Star, label: "Bookmarks", run: () => setPlaces({ part: "bookmarks" }) },
    { icon: BookMarked, label: "Bookmarks bar", hint: bar ? undefined : MAC ? "⇧⌘B" : "Ctrl+Shift+B", on: bar, run: toggleBar },
    { icon: SquareTerminal, label: "Console and network", on: details, run: () => setDetails((v) => !v) },
    { icon: Hash, label: "Number what can be clicked", on: numbers, run: () => setNumbers((v) => !v) },
  ];

  const busy = working > 0 || loading;
  useEffect(() => onLoading(busy || waking), [busy, waking]);
  if (stopped && !waking) {
    return (
      <div ref={paneRef} tabIndex={-1} className="flex min-h-0 min-w-0 flex-1 flex-col outline-none">
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 p-6 text-center text-[12px]">
          <AlertTriangle className="h-6 w-6 text-[var(--warning)]" />
          <div className="max-w-[300px] space-y-1">
            <h3 className="text-[13px] font-semibold text-[var(--fg)]">This page stopped</h3>
            <p className="leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere]">{stopped}</p>
          </div>
          <button type="button" onClick={() => void wake()} className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110">
            Open it again
          </button>
        </div>
      </div>
    );
  }

  return (
    <div ref={paneRef} tabIndex={-1} className="@container flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden outline-none">
      <div className="relative z-10 flex shrink-0 items-center gap-0.5 border-b border-[var(--border)] px-2 py-1.5 pointer-coarse:flex-wrap">
        <Tooltip label="Back" shortcut="⌘[" side="bottom">
          <button type="button" onClick={back} className="nb-tool-btn">
            <ArrowLeft className="h-3.5 w-3.5" />
          </button>
        </Tooltip>
        <Tooltip label="Forward" shortcut="⌘]" side="bottom">
          <button type="button" onClick={forward} className="nb-tool-btn">
            <ArrowRight className="h-3.5 w-3.5" />
          </button>
        </Tooltip>
        {(loading || heading) && !crashed ? (
          <Tooltip label="Stop loading" side="bottom">
            <button type="button" onClick={() => viewRef.current?.send({ type: "stop" })} className="nb-tool-btn">
              <X className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        ) : (
          <Tooltip label="Reload" shortcut="⌘R" side="bottom">
            <button type="button" onClick={reload} className="nb-tool-btn">
              <RotateCw className={`h-3.5 w-3.5 ${busy ? "motion-safe:animate-spin" : ""}`} />
            </button>
          </Tooltip>
        )}
        <AddressBox
          ref={addressRef}
          url={heading || url}
          account={account}
          tabs={otherTabs}
          kept={kept}
          onGo={go}
          onLeave={() => (isBlank ? paneRef : viewRef).current?.focus()}
          onShowTab={onShowTab}
          onKeep={keep}
        />
        <button type="button" aria-label="Type in the page" title="Type in the page" onClick={() => viewRef.current?.focus()} className="nb-tool-btn ml-auto hidden pointer-coarse:inline-flex">
          <Keyboard className="h-3.5 w-3.5" />
        </button>
        <Tooltip label="Point at something" hint="Write a note about it for your agent" side="bottom" disabled={pointing.on}>
          <button type="button" aria-pressed={pointing.on} onClick={pointing.on ? pointing.stop : pointing.start} className="nb-tool-btn">
            <Crosshair className="h-3.5 w-3.5" />
          </button>
        </Tooltip>
        <SizeMenu
          look={look}
          fit={fit}
          onChange={changeLook}
          usuallyFit={listed.by_person}
          onFit={fitPanel}
          onBeside={{ shown: Boolean(besideId), toggle: () => void toggleBeside() }}
          trigger={<Smartphone className="h-3.5 w-3.5" />}
          triggerClass="nb-tool-btn"
        />
        <PageMenu items={menuItems} alert={errors > 0} />
      </div>

      {bar && <BookmarksBar bookmarks={bookmarks} onGo={(to, behind) => (behind ? onOpen(to, false) : go(to))} />}
      {current?.auth_gate && (
        <div className="flex shrink-0 items-center gap-2 border-b border-[var(--border)] bg-[var(--warning)]/10 px-3 py-1.5 text-[12px] text-[var(--fg)]">
          <KeyRound className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
          <span className="min-w-0 flex-1 truncate" title={current.auth_gate.reason}>
            {current.auth_gate.reason}
          </span>
          <button
            type="button"
            onClick={onOpenSignIn}
            className="h-7 shrink-0 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)]"
          >
            Sign in
          </button>
        </div>
      )}
      {look.network !== "normal" && (
        <div role="status" className="flex shrink-0 items-center gap-2 border-b border-[var(--border)] bg-[var(--warning)]/10 px-3 py-1 text-[12px] text-[var(--fg)]">
          <WifiOff className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
          <span className="min-w-0 flex-1">{look.network === "offline" ? "This page is offline, because you asked for that" : "This page has a slow connection, because you asked for that"}</span>
          <button type="button" onClick={() => changeLook({ network: "normal" })} className="nb-tool-btn">
            Back to normal
          </button>
        </div>
      )}
      {recording && <RecordingBar now={recording} ending={ending} onStop={() => void stopRecording()} />}
      <div className="@container flex min-h-0 flex-1">
        <div className="flex min-h-0 min-w-0 flex-1 @max-[640px]:flex-col">
          <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
            {waking ? (
              <div role="status" className="flex flex-1 items-center justify-center text-[12px] text-[var(--fg-subtle)]">
                Opening it again…
              </div>
            ) : (
            <BrowserLiveView
              ref={viewRef}
              sessionId={id}
              title={title}
              picture={current?.screenshot_jpeg_base64}
              viewport={{ width: listed.viewport_w, height: listed.viewport_h }}
              zoom={look.zoom}
              onRoom={onRoom}
              onNote={onNote}
              onInput={refreshSoon}
              onLive={setLive}
              onLeave={() => addressRef.current?.focus()}
              onFind={() => setFinding(true)}
              onOpen={onOpen}
              onMenu={(spot, at) => setMenu({ spot, at })}
              onError={(text) => onNotify(text, { tone: "danger" })}
              onPicture={pointing.onPicture}
              onScroll={pointing.onScroll}
              over={(frame) => (
                <>
                  <PointLayer frame={frame} pointing={pointing} elements={current?.elements ?? []} />
                  {/* Under the page if there is room, else over its end. */}
                  <PointBar pointing={pointing} draws bottom={Math.max(16 + frame.foot, frame.room.height - frame.size.height * frame.scale - 64)} onDone={donePointing} />
                </>
              )}
            >
              {(crashed || current?.load_error) && (
                <div role="alert" className="absolute inset-x-0 bottom-0 bg-[var(--surface-modal)] px-3 py-2 text-[12px] text-[var(--danger)]">
                  {crashed ? "This page crashed. Reload it to go on." : current?.load_error}
                </div>
              )}
              {numbers &&
                current?.elements.map((el) => (
                  <span
                    key={el.index}
                    aria-hidden="true"
                    style={{ left: `${(el.x / current.viewport_w) * 100}%`, top: `${(el.y / current.viewport_h) * 100}%` }}
                    className="pointer-events-none absolute -translate-x-1/3 -translate-y-1/2 rounded bg-[var(--accent)] px-1 text-[10px] font-semibold leading-tight tabular-nums text-[var(--accent-fg)]"
                  >
                    {el.index}
                  </span>
                ))}
            </BrowserLiveView>
            )}
            {isBlank && !waking && (
              <NewTab account={account} onGo={go} onBookmarks={(find) => setPlaces({ part: "bookmarks", find })} onImport={() => setPlaces({ part: "import" })} />
            )}
            {menu && (
              <PageContextMenu
                spot={menu.spot}
                at={menu.at}
                onClose={() => setMenu(null)}
                does={{
                  open: (address) => onOpen(address, false),
                  search: (text) => onOpen(searchUrl(text), true),
                  copyText,
                  copy: (cut) => viewRef.current?.copy(cut),
                  paste: () => void paste(),
                  selectAll: () => viewRef.current?.selectAll(),
                  back,
                  forward,
                  reload,
                  point: pointing.start,
                }}
              />
            )}
            {wanted && (
              <FilesWanted
                sessionId={id}
                several={wanted.several}
                root={root}
                onChoose={(paths) => {
                  viewRef.current?.send({ type: "files", paths });
                  setWanted(null);
                  viewRef.current?.focus();
                }}
                onCancel={() => {
                  setWanted(null);
                  viewRef.current?.focus();
                }}
              />
            )}
            {result && "recording" in result && <RecordingView recording={result.recording} draft={draft} onAdded={onAdded} onClose={closeResult} />}
            {result && "comparison" in result && <CompareView comparison={result.comparison} draft={draft} onAdded={onAdded} onClose={closeResult} onError={(text) => onNotify(text, { tone: "danger" })} />}
            {finding && (
              <PageFindBar
                found={found}
                send={(message) => viewRef.current?.send(message)}
                onClose={() => {
                  setFinding(false);
                  setFound(null);
                  viewRef.current?.focus();
                }}
              />
            )}
          </div>
          {besideId && (
            <BesideView key={besideId} sessionId={besideId} url={url} reloads={reloads} onError={(text) => onNotify(text, { tone: "danger" })} onClose={() => void toggleBeside()} />
          )}
        </div>
      </div>
      {building && !recording && !result && errors > 0 && hiddenErrors !== errorsKey && !details && (
        <ProblemsBar count={errors} onFix={() => void askToFix()} onShow={() => setDetails(true)} onClose={() => setHiddenErrors(errorsKey)} />
      )}
      {places && (
        <PlacesDialog
          account={account}
          open={places}
          onGo={(to, behind) => {
            if (behind) return onOpen(to, false);
            setPlaces(null);
            go(to);
          }}
          onClose={() => setPlaces(null)}
          onNotify={onNotify}
        />
      )}
      <DownloadsBar files={downloads} draft={draft} onAdded={onAdded} onNotify={onNotify} />
      {details && current && <BrowserInspector page={current} onFix={errors > 0 ? () => void askToFix() : undefined} onClickElement={(el) => viewRef.current?.click(el.x + el.w / 2, el.y + el.h / 2)} />}
    </div>
  );
}
