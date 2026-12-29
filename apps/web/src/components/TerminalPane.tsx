import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { Terminal as XTerm, type ILink } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import {
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Columns2,
  Eraser,
  Plus,
  RefreshCw,
  Send,
  Terminal as TerminalIcon,
  X,
} from "lucide-react";
import { type ActionRun, describeRun, isActionTab, openAddress, projectActions, RUN_COLOR, startedHere, takeWantedTab } from "../actions/actions";
import { ActionStrip } from "../actions/ActionStrip";
import { api, errorText } from "../api";
import { isDevServer } from "../browser/address";
import { fenced } from "../composer/message";
import { openSocket } from "../key";
import { Tooltip } from "./Tooltip";

const MAX_TABS = 6;

type TerminalStatus = "connecting" | "live" | "lost" | "ended" | "failed";

interface TerminalTab {
  id: string;
  title: string;
  cwd: string;
  status: TerminalStatus;
  /** Why it ended or failed, in words. */
  detail: string;
  /** In the tab of a project's action, instead of a shell. */
  run?: ActionRun;
}

interface TerminalInstanceHandle {
  clear: () => void;
  selectionOrTail: () => string;
  run: (command: string) => void;
}

/** What this browser remembers about a project's tabs. The shells themselves live in the daemon. */
interface SavedTabs {
  titles: Record<string, string>;
  active?: string;
  split?: [string, string] | null;
}

const savedKey = (projectId: string) => `nb-terminal-tabs:${projectId}`;

function loadSaved(projectId: string): SavedTabs {
  try {
    const saved = JSON.parse(localStorage.getItem(savedKey(projectId)) ?? "{}") as Partial<SavedTabs>;
    return { ...saved, titles: saved.titles ?? {} };
  } catch {
    return { titles: {} };
  }
}

function newTab(title: string, cwd: string): TerminalTab {
  // Not crypto.randomUUID: it is missing when the app is opened over plain http from another device.
  const id = Array.from(crypto.getRandomValues(new Uint8Array(12)), (b) => b.toString(16).padStart(2, "0")).join("");
  return { id, title, cwd, status: "connecting", detail: "" };
}

function nextTitle(tabs: TerminalTab[]): string {
  const used = tabs.map((t) => Number(/^Shell (\d+)$/.exec(t.title)?.[1] ?? 0));
  return `Shell ${Math.max(0, ...used) + 1}`;
}

function shortPath(path: string): string {
  return path.replace(/^(\/Users|\/home)\/[^/]+/, "~");
}

const STATUS: Record<TerminalStatus, { dot: string; label: string }> = {
  connecting: { dot: "bg-[var(--warning)] animate-pulse", label: "Connecting…" },
  live: { dot: "bg-[var(--success)]", label: "Running" },
  lost: { dot: "bg-[var(--warning)] animate-pulse", label: "NB Code doesn't answer. Trying again…" },
  ended: { dot: "bg-[var(--fg-subtle)]/50", label: "Ended" },
  failed: { dot: "bg-[var(--danger)]", label: "Could not start" },
};

const codeFonts = () => {
  const chosen = getComputedStyle(document.documentElement).getPropertyValue("--nb-code-font").trim() || '"SF Mono"';
  return `${chosen}, "JetBrains Mono", ui-monospace, Menlo, monospace`;
};

export function xtermTheme() {
  const styles = getComputedStyle(document.documentElement);
  const color = (name: string) => styles.getPropertyValue(name).trim();
  const isLight = styles.colorScheme === "light";
  return {
    background: color("--code-bg"),
    foreground: color("--fg"),
    cursor: color("--accent"),
    cursorAccent: color("--code-bg"),
    selectionBackground: color("--accent-glow"),
    black: color(isLight ? "--fg" : "--surface-elevated"),
    red: color("--danger"),
    green: color("--success"),
    yellow: color("--warning"),
    blue: color("--accent"),
    magenta: color("--syn-kw"),
    cyan: color("--syn-fn"),
    white: color(isLight ? "--sidebar" : "--fg-muted"),
    brightBlack: color("--fg-subtle"),
    brightRed: color("--danger"),
    brightGreen: color("--success"),
    brightYellow: color("--syn-num"),
    brightBlue: color("--syn-type"),
    brightMagenta: color("--syn-attr"),
    brightCyan: color("--syn-fn"),
    brightWhite: color(isLight ? "--bg" : "--fg"),
  };
}

/** A longer address than this many screen rows on each side isn't recognised, so that one endless line costs nothing. */
const LINK_ROWS = 20;

/** Web addresses on the wrapped line that contains screen row `y` (counted from 1). */
function linksAt(term: XTerm, y: number): ILink[] {
  const buffer = term.buffer.active;
  let first = y - 1;
  while (first > 0 && first > y - LINK_ROWS && buffer.getLine(first)?.isWrapped) first--;
  let text = "";
  // Where each character of `text` is on screen: some are two cells wide, others share one.
  const places: { x: number; y: number }[] = [];
  for (let row = first; row === first || (row < y + LINK_ROWS && buffer.getLine(row)?.isWrapped); row++) {
    for (let x = 0; x < term.cols; x++) {
      const cell = buffer.getLine(row)?.getCell(x);
      if (!cell?.getWidth()) continue;
      const chars = cell.getChars() || " ";
      text += chars;
      for (let i = 0; i < chars.length; i++) places.push({ x: x + 1, y: row + 1 });
    }
  }
  return Array.from(text.matchAll(/https?:\/\/[^\s"'<>`]*[^\s"'<>`.,:;!?)\]}]/g), (match) => ({
    text: match[0],
    range: { start: places[match.index], end: places[match.index + match[0].length - 1] },
    activate: openLink,
  }));
}

/** A server of the project opens beside the thread, from another device too. With ⌘, everything opens in the usual browser. */
const openLink = (event: MouseEvent, url: string) =>
  isDevServer(url) && !event.metaKey && !event.ctrlKey ? openAddress(url) : void window.open(url, "_blank", "noopener,noreferrer");

/** Links and pasted text, the same in every terminal of the app. */
export function connectPage(term: XTerm, el: HTMLElement) {
  term.registerLinkProvider({ provideLinks: (y, found) => found(linksAt(term, y)) });
  // A program can put any address behind its words, so pointing at them shows it.
  term.options.linkHandler = { activate: openLink, hover: (_event, url) => (el.title = url), leave: () => (el.title = "") };
  // A shell runs a pasted line only after Enter, until it reads the sign that the paste is over. Text copied
  // from a web page can contain that sign, and would run what follows it.
  el.addEventListener(
    "paste",
    (e) => {
      e.preventDefault();
      e.stopPropagation();
      term.paste((e.clipboardData?.getData("text/plain") ?? "").replaceAll("\x1b", ""));
    },
    true,
  );
}

const TOUCH_KEYS = [
  { label: "Esc", data: "\x1b" },
  { label: "Tab", data: "\t" },
  { label: "Left", data: "\x1b[D", icon: ArrowLeft },
  { label: "Down", data: "\x1b[B", icon: ArrowDown },
  { label: "Up", data: "\x1b[A", icon: ArrowUp },
  { label: "Right", data: "\x1b[C", icon: ArrowRight },
];

function TerminalInstance({
  projectId,
  threadId,
  tab,
  isVisible,
  isActive,
  isSplit,
  suppressFocus,
  className,
  onRegisterHandle,
  onFocusPane,
  onStatus,
  onReplace,
}: {
  projectId: string;
  threadId?: string | null;
  tab: TerminalTab;
  isVisible: boolean;
  isActive: boolean;
  isSplit: boolean;
  suppressFocus: boolean;
  className: string;
  onRegisterHandle: (tabId: string, handle: TerminalInstanceHandle | null) => void;
  onFocusPane: (tabId: string) => void;
  onStatus: (tabId: string, status: TerminalStatus, detail?: string) => void;
  onReplace: (tabId: string) => void;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<XTerm | null>(null);
  const sendRef = useRef<(data: string) => void>(() => {});
  const ctrlRef = useRef(false);
  const [ctrl, setCtrl] = useState(false);
  const wantsFocus = isActive && isVisible && !suppressFocus;
  const wantsFocusRef = useRef(wantsFocus);
  wantsFocusRef.current = wantsFocus;

  const holdCtrl = (held: boolean) => {
    ctrlRef.current = held;
    setCtrl(held);
  };

  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;

    const term = new XTerm({
      cursorBlink: true,
      fontSize: 12,
      lineHeight: 1.35,
      scrollback: 2000,
      fontFamily: codeFonts(),
      theme: xtermTheme(),
      // Programs pick colours for a black background; this keeps them readable on every theme.
      minimumContrastRatio: 4.5,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(el);
    termRef.current = term;

    let socket: WebSocket | null = null;
    let retry = 0;
    let retryTimer = 0;
    let over = false;
    let seenBefore = false;
    let expectReplay = false;
    let replaying = false;
    let printed = false;
    let drawn = 0;
    const waiting: string[] = [];

    const send = (message: object) => {
      if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
    };
    const type = (data: string) => send({ type: "input", data });
    sendRef.current = type;

    const fitToPane = () => {
      if (el.offsetWidth > 0 && el.offsetHeight > 0) fit.fit();
    };
    const sendSize = () => {
      if (el.offsetWidth === 0) return;
      fitToPane();
      send({ type: "resize", cols: term.cols, rows: term.rows });
    };

    const connect = () => {
      window.clearTimeout(retryTimer);
      fitToPane();
      const threadParam = threadId ? `&thread_id=${encodeURIComponent(threadId)}` : "";
      const ws = openSocket(
        `/api/projects/${projectId}/terminal/ws?session=${tab.id}&cols=${term.cols}&rows=${term.rows}&cwd=${encodeURIComponent(tab.cwd)}${threadParam}`,
      );
      ws.binaryType = "arraybuffer";
      socket = ws;
      ws.onopen = () => {
        retry = 0;
        onStatus(tab.id, "live");
        sendSize();
        if (wantsFocusRef.current) term.focus();
      };
      ws.onmessage = ({ data }: MessageEvent<string | ArrayBuffer>) => {
        if (typeof data === "string") {
          const message = JSON.parse(data) as { type: string; resumed?: boolean; code?: number; message?: string };
          if (message.type === "screen") {
            term.reset();
            if (seenBefore && !message.resumed) {
              term.writeln("\x1b[2mNB Code restarted, which ended the earlier shell. This is a new one.\x1b[0m");
            }
            seenBefore = true;
            expectReplay = true;
            drawn = 0;
          } else {
            over = true;
            if (message.type === "exit") onStatus(tab.id, "ended", String(message.code));
            else onStatus(tab.id, "failed", message.message);
          }
          return;
        }
        // Old output can contain questions to the terminal. Answering them again would type into the shell.
        const isReplay = expectReplay;
        expectReplay = false;
        if (isReplay) replaying = true;
        term.write(new Uint8Array(data), () => {
          if (isReplay) replaying = false;
          drawn += data.byteLength;
          if (drawn > 64 * 1024) {
            send({ type: "drawn", bytes: drawn });
            drawn = 0;
          }
        });
        if (data.byteLength > 0 && !printed) {
          printed = true;
          for (const command of waiting.splice(0)) type(`${command}\r`);
        }
      };
      ws.onclose = () => {
        if (over || socket !== ws) return;
        // A short gap is over before anyone could read about it.
        onStatus(tab.id, retry > 1 ? "lost" : "connecting");
        retryTimer = window.setTimeout(connect, Math.min(500 * 2 ** retry++, 10_000));
      };
    };
    connect();

    const connectNow = () => {
      if (!over && document.visibilityState === "visible" && socket?.readyState === WebSocket.CLOSED) connect();
    };
    window.addEventListener("online", connectNow);
    document.addEventListener("visibilitychange", connectNow);

    term.onData((data) => {
      if (replaying) return;
      if (ctrlRef.current && /^[a-z@[\\\]^_]$/i.test(data)) {
        holdCtrl(false);
        type(String.fromCharCode(data.toUpperCase().charCodeAt(0) & 31));
      } else {
        type(data);
      }
    });
    term.attachCustomKeyEventHandler((e) => {
      // Ctrl+C belongs to the program, so Linux and Windows terminals copy with Shift. Pasting works by itself.
      if (e.type === "keydown" && e.ctrlKey && e.shiftKey && e.key.toLowerCase() === "c") {
        e.preventDefault();
        e.stopPropagation();
        if (term.hasSelection()) document.execCommand("copy");
        return false;
      }
      return true;
    });
    connectPage(term, el);

    onRegisterHandle(tab.id, {
      clear: () => term.clear(),
      selectionOrTail: () => {
        const selected = term.getSelection().trim();
        if (selected) return selected;
        const buffer = term.buffer.active;
        const lines: string[] = [];
        for (let i = Math.max(0, buffer.length - 40); i < buffer.length; i++) {
          lines.push(buffer.getLine(i)?.translateToString(true) ?? "");
        }
        return lines.join("\n").trim();
      },
      run: (command) => {
        if (printed && socket?.readyState === WebSocket.OPEN) type(`${command}\r`);
        else waiting.push(command);
      },
    });

    const themeWatch = new MutationObserver(() => {
      term.options.theme = xtermTheme();
      if (term.options.fontFamily === codeFonts()) return;
      term.options.fontFamily = codeFonts();
      sendSize();
    });
    themeWatch.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "style"] });

    let resizeFrame = 0;
    const resizeWatch = new ResizeObserver(() => {
      cancelAnimationFrame(resizeFrame);
      resizeFrame = requestAnimationFrame(sendSize);
    });
    resizeWatch.observe(el);
    // Another window may have resized the shell to fit itself.
    term.textarea?.addEventListener("focus", sendSize);

    return () => {
      window.clearTimeout(retryTimer);
      window.removeEventListener("online", connectNow);
      document.removeEventListener("visibilitychange", connectNow);
      themeWatch.disconnect();
      resizeWatch.disconnect();
      cancelAnimationFrame(resizeFrame);
      onRegisterHandle(tab.id, null);
      const last = socket;
      socket = null;
      if (last) last.onopen = last.onmessage = null;
      last?.close();
      term.dispose();
      termRef.current = null;
    };
  }, [projectId, tab.id, tab.cwd, onRegisterHandle, onStatus]);

  // Focus the active pane, but leave a tab that is being renamed alone.
  useEffect(() => {
    if (!wantsFocus) return;
    const frame = requestAnimationFrame(() => termRef.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, [wantsFocus]);

  return (
    <div
      data-terminal-pane={tab.id}
      data-active={isActive}
      onMouseDown={() => onFocusPane(tab.id)}
      className={isVisible ? `flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden ${className}` : "hidden"}
    >
      {isSplit && (
        <div
          className={`relative flex h-6 shrink-0 items-center gap-1.5 border-b border-[var(--border)] px-2.5 text-[10.5px] ${
            isActive ? "bg-[var(--surface)] text-[var(--fg)]" : "bg-[var(--sidebar)] text-[var(--fg-subtle)]"
          }`}
        >
          {isActive && <span aria-hidden="true" className="absolute inset-x-0 top-0 h-[1.5px] bg-[var(--accent)]" />}
          <span className="shrink-0 font-medium">{tab.title}</span>
          <span title={tab.cwd} className="min-w-0 truncate font-mono text-[10px] text-[var(--fg-subtle)]">
            {shortPath(tab.cwd).split("/").slice(-2).join("/")}
          </span>
        </div>
      )}

      {tab.run && <ActionStrip run={tab.run} />}
      {tab.status === "lost" && (
        <p role="status" className="shrink-0 border-b border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 text-[11.5px] text-[var(--fg-muted)]">
          {STATUS.lost.label}
        </p>
      )}
      {tab.run && tab.status === "failed" && (
        <p role="status" className="shrink-0 border-b border-[var(--border)] px-3 py-1.5 text-[11.5px] text-[var(--fg-muted)]">
          {tab.detail}
        </p>
      )}
      {!tab.run && (tab.status === "ended" || tab.status === "failed") && (
        <div
          role="status"
          className="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 text-[11.5px] text-[var(--fg-muted)]"
        >
          <span className="min-w-0">
            {tab.status === "ended" ? `This shell ended with code ${tab.detail}.` : tab.detail}
          </span>
          <button
            type="button"
            onClick={() => onReplace(tab.id)}
            className="h-7 shrink-0 rounded-md bg-[var(--accent)] px-2.5 font-medium text-[var(--accent-fg)]"
          >
            {tab.status === "ended" ? "New shell" : "Try again"}
          </button>
        </div>
      )}

      <div ref={hostRef} className="min-h-0 min-w-0 flex-1 overflow-hidden px-2.5 py-2" />

      <div
        role="toolbar"
        aria-label="Keys missing from the on-screen keyboard"
        className={`hidden shrink-0 gap-1 overflow-x-auto border-t border-[var(--border)] bg-[var(--sidebar)] p-1 ${isActive ? "touch:flex" : ""}`}
        // Keeps the keyboard open.
        onPointerDown={(e) => e.preventDefault()}
        onMouseDown={(e) => e.preventDefault()}
      >
        <button
          type="button"
          aria-pressed={ctrl}
          onClick={() => holdCtrl(!ctrl)}
          className="nb-tool-btn min-h-11 min-w-11 flex-1"
        >
          Ctrl
        </button>
        {TOUCH_KEYS.map(({ label, data, icon: Icon }) => (
          <button
            key={label}
            type="button"
            aria-label={label}
            onClick={() => sendRef.current(data)}
            className="nb-tool-btn min-h-11 min-w-11 flex-1"
          >
            {Icon ? <Icon className="h-4 w-4" /> : label}
          </button>
        ))}
      </div>
    </div>
  );
}

export function TerminalPane(props: {
  projectId: string;
  workspaceRoot: string;
  threadId?: string | null;
  /** Commands from "Run" buttons in the conversation, waiting for a shell. */
  commands: RefObject<string[]>;
}) {
  return <ProjectTerminals key={props.projectId} {...props} />;
}

function ProjectTerminals({
  projectId,
  workspaceRoot,
  threadId,
  commands,
}: {
  projectId: string;
  workspaceRoot: string;
  threadId?: string | null;
  commands: RefObject<string[]>;
}) {
  const [tabs, setTabs] = useState<TerminalTab[] | null>(null);
  const [loadError, setLoadError] = useState("");
  const [activeId, setActiveId] = useState("");
  const [split, setSplit] = useState<[string, string] | null>(null);
  const [editing, setEditing] = useState<{ id: string; value: string } | null>(null);
  const [asking, setAsking] = useState<{ id: string; action: "close" | "restart"; program: string } | null>(null);
  const handlesRef = useRef(new Map<string, TerminalInstanceHandle>());
  const renameInputRef = useRef<HTMLInputElement>(null);
  const tabListRef = useRef<HTMLDivElement>(null);
  const rootRef = useRef(workspaceRoot);
  rootRef.current = workspaceRoot;
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;

  const load = useCallback(() => {
    setLoadError("");
    api
      .terminals(projectId)
      .then(({ terminals }) => {
        const saved = loadSaved(projectId);
        const open = terminals.map((shell, i): TerminalTab => ({
          id: shell.id,
          title: shell.run?.name ?? saved.titles[shell.id] ?? `Shell ${i + 1}`,
          cwd: shell.cwd,
          status: "connecting",
          detail: "",
          run: shell.run ?? undefined,
        }));
        const next = open.length > 0 ? open : [newTab("Shell 1", rootRef.current)];
        const known = (id?: string | null) => next.some((t) => t.id === id);
        setTabs(next);
        const wanted = takeWantedTab();
        setActiveId([wanted, saved.active].find(known) ?? next[0].id);
        setSplit(saved.split?.every(known) ? saved.split : null);
      })
      .catch((err) => setLoadError(errorText(err)));
  }, [projectId]);
  useEffect(load, [load]);

  useEffect(() => {
    const onRun = (e: Event) => {
      const run = (e as CustomEvent<ActionRun>).detail;
      if (run.project_id !== projectId) return;
      setTabs((prev) => {
        if (!prev) return prev;
        if (prev.some((t) => t.id === run.id)) return prev.map((t) => (t.id === run.id ? { ...t, run } : t));
        const tab: TerminalTab = { id: run.id, title: run.name, cwd: run.root, status: "connecting", detail: "", run };
        return run.status === "running" ? [...prev, tab] : prev;
      });
    };
    const onShow = (e: Event) => {
      const run = (e as CustomEvent<ActionRun>).detail;
      if (run.project_id !== projectId || !tabsRef.current) return;
      takeWantedTab();
      if (tabsRef.current.some((t) => t.id === run.id)) {
        setActiveId(run.id);
        setSplit((pair) => (pair?.includes(run.id) ? pair : null));
      } else {
        setTabs([...tabsRef.current, { id: run.id, title: run.name, cwd: run.root, status: "connecting", detail: "", run }]);
        setActiveId(run.id);
        setSplit(null);
      }
    };
    window.addEventListener("nb-action-run", onRun);
    window.addEventListener("nb-show-action-output", onShow);
    return () => {
      window.removeEventListener("nb-action-run", onRun);
      window.removeEventListener("nb-show-action-output", onShow);
    };
  }, [projectId]);

  useEffect(() => {
    if (!tabs) return;
    const titles = Object.fromEntries(tabs.map((t) => [t.id, t.title]));
    localStorage.setItem(savedKey(projectId), JSON.stringify({ titles, active: activeId, split } satisfies SavedTabs));
  }, [projectId, tabs, activeId, split]);

  const registerHandle = useCallback((tabId: string, handle: TerminalInstanceHandle | null) => {
    if (handle) handlesRef.current.set(tabId, handle);
    else handlesRef.current.delete(tabId);
  }, []);

  const removeTab = useCallback((id: string) => {
    const before = tabsRef.current ?? [];
    const rest = before.filter((t) => t.id !== id);
    const neighbour = rest[Math.max(0, before.findIndex((t) => t.id === id) - 1)]?.id ?? "";
    setTabs(rest);
    setActiveId((active) => (active === id ? neighbour : active));
    setSplit((pair) => (pair?.includes(id) ? null : pair));
  }, []);

  const handleStatus = useCallback(
    (id: string, status: TerminalStatus, detail = "") => {
      if (status === "ended" && detail === "0" && !isActionTab(id)) {
        removeTab(id);
        return;
      }
      setTabs((prev) => prev && prev.map((t) => (t.id === id ? { ...t, status, detail } : t)));
    },
    [removeTab],
  );

  const full = (tabs?.filter((t) => !t.run).length ?? 0) >= MAX_TABS;
  const addTab = (): string | null => {
    if (!tabs || full) return null;
    const tab = newTab(nextTitle(tabs), workspaceRoot);
    setTabs([...tabs, tab]);
    if (split) setSplit(split[0] === activeId ? [split[0], tab.id] : [tab.id, split[1]]);
    setActiveId(tab.id);
    return tab.id;
  };

  const selectTab = (id: string) => {
    if (split && !split.includes(id)) setSplit(split[0] === activeId ? [id, split[1]] : [split[0], id]);
    setActiveId(id);
  };

  const toggleSplit = () => {
    if (!tabs) return;
    if (split) return setSplit(null);
    const companion = tabs.find((t) => t.id !== activeId)?.id;
    if (companion) return setSplit([activeId, companion]);
    const added = addTab();
    if (added && activeId) setSplit([activeId, added]);
  };

  /** Puts a new shell in the tab's place. The old one ends. */
  const replaceTab = (id: string) => {
    if (!tabs) return;
    const run = tabs.find((t) => t.id === id)?.run;
    if (run) {
      startedHere.add(id);
      void projectActions.run(projectId, run.thread_id, run.action, run).catch((e) => handleStatus(id, "failed", errorText(e)));
      return;
    }
    void api.closeTerminal(projectId, id).catch(() => {});
    const fresh = newTab("", workspaceRoot);
    setTabs(tabs.map((t) => (t.id === id ? { ...fresh, title: t.title } : t)));
    setSplit(split && [split[0] === id ? fresh.id : split[0], split[1] === id ? fresh.id : split[1]]);
    if (activeId === id) setActiveId(fresh.id);
  };

  const closeTab = (id: string) => {
    void api.closeTerminal(projectId, id).catch(() => {});
    removeTab(id);
  };

  const running = async (id: string) =>
    isActionTab(id)
      ? tabs?.find((t) => t.id === id && t.run?.status === "running")?.run?.command ?? null
      : (await api.terminals(projectId).catch(() => null))?.terminals.find((t) => t.id === id)?.running ?? null;

  /** Closing or restarting ends whatever runs in the shell, so ask first when something does. */
  const askThen = async (id: string, action: "close" | "restart") => {
    const program = await running(id);
    if (program) {
      selectTab(id);
      setAsking({ id, action, program });
    } else if (action === "close") closeTab(id);
    else replaceTab(id);
  };

  const runWaiting = useRef(() => {});
  runWaiting.current = () => {
    if (!tabs || commands.current.length === 0) return;
    const taken = commands.current.splice(0);
    void (async () => {
      // Typing into a program that is already running would not run the command.
      const target = activeId && !isActionTab(activeId) && !(await running(activeId)) ? activeId : addTab();
      const send = () => {
        const handle = target && handlesRef.current.get(target);
        if (handle) for (const command of taken) handle.run(command);
      };
      if (target === activeId) send();
      else requestAnimationFrame(send);
    })();
  };
  const loaded = tabs !== null;
  useEffect(() => {
    const onRun = () => runWaiting.current();
    if (loaded) onRun();
    window.addEventListener("nb-terminal-run", onRun);
    return () => window.removeEventListener("nb-terminal-run", onRun);
  }, [loaded]);

  const editingId = editing?.id;
  useLayoutEffect(() => {
    if (editingId) renameInputRef.current?.select();
  }, [editingId]);

  const finishRename = (keep: boolean) => {
    const title = editing?.value.trim();
    if (keep && title) setTabs(tabs && tabs.map((t) => (t.id === editing?.id ? { ...t, title } : t)));
    setEditing(null);
  };

  // What has ended in the separate copies of other threads would only be in the way.
  const shown = (tabs ?? []).filter(
    ({ id, run }) => !run || run.status === "running" || run.root === workspaceRoot || id === activeId || split?.includes(id),
  );
  const onTabKey = (e: React.KeyboardEvent, tab: TerminalTab) => {
    const at = shown.indexOf(tab);
    const to = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: shown.length - 1 }[e.key];
    if (to !== undefined) {
      const next = shown[(to + shown.length) % shown.length];
      selectTab(next.id);
      tabListRef.current?.querySelector<HTMLElement>(`[data-terminal-tab="${next.id}"]`)?.focus();
    } else if (e.key === "F2" && !tab.run) {
      setEditing({ id: tab.id, value: tab.title });
    } else if (e.key === "Delete") {
      void askThen(tab.id, "close");
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };

  const sendToChat = () => {
    const snippet = handlesRef.current.get(activeId)?.selectionOrTail();
    if (!snippet) return;
    window.dispatchEvent(
      new CustomEvent("nb-composer-insert", {
        detail: { text: fenced(snippet.slice(-4000), "text"), append: true },
      }),
    );
  };

  if (!tabs) {
    return (
      <div className="flex flex-1 flex-col items-center justify-center gap-3 bg-[var(--code-bg)] px-6 text-center text-[12.5px] text-[var(--fg-muted)]">
        {loadError ? (
          <>
            <p role="alert">Could not open a terminal: {loadError}</p>
            <button
              type="button"
              onClick={load}
              className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)]"
            >
              Try again
            </button>
          </>
        ) : (
          <p role="status">Opening the terminal…</p>
        )}
      </div>
    );
  }

  return (
    <div className="flex h-full min-h-0 w-full flex-col border-t border-[var(--border)] bg-[var(--code-bg)]">
      <div className="flex min-h-9 shrink-0 items-center gap-1.5 border-b border-[var(--border)] bg-[var(--sidebar)] px-2 text-[11.5px]">
        <div
          ref={tabListRef}
          data-terminal-tabs="true"
          role="tablist"
          aria-label="Open shells"
          className="nb-no-scrollbar flex min-w-0 items-center gap-1 overflow-x-auto py-0.5"
        >
          {shown.map((tab) => {
            const isActive = tab.id === activeId;
            if (editing?.id === tab.id) {
              return (
                <input
                  key={tab.id}
                  ref={renameInputRef}
                  autoFocus
                  aria-label={`Rename ${tab.title}`}
                  value={editing.value}
                  maxLength={32}
                  onChange={(e) => setEditing({ id: tab.id, value: e.target.value })}
                  onKeyDown={(e) => {
                    e.stopPropagation();
                    if (e.key !== "Enter" && e.key !== "Escape") return;
                    e.preventDefault();
                    finishRename(e.key === "Enter");
                  }}
                  onBlur={() => finishRename(true)}
                  className="h-6 w-28 shrink-0 rounded-md border border-[var(--accent)] bg-[var(--bg)] px-2 text-[11px] text-[var(--fg)] outline-none"
                />
              );
            }
            return (
              <div
                key={tab.id}
                role="presentation"
                onAuxClick={(e) => e.button === 1 && void askThen(tab.id, "close")}
                className={`flex h-6 shrink-0 items-center rounded-md border text-[11px] transition-colors touch:h-10 ${
                  isActive
                    ? "border-[var(--border-strong)] bg-[var(--surface-elevated)] text-[var(--fg)]"
                    : split?.includes(tab.id)
                      ? "border-[var(--border)] bg-[var(--surface)] text-[var(--fg-muted)]"
                      : "border-transparent text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                }`}
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={isActive}
                  tabIndex={isActive ? 0 : -1}
                  data-terminal-tab={tab.id}
                  data-status={tab.status}
                  title={tab.run ? `${tab.run.command}\n${describeRun(tab.run)}` : `${shortPath(tab.cwd)}\n${STATUS[tab.status].label}\nDouble-click to rename`}
                  onClick={() => selectTab(tab.id)}
                  onDoubleClick={() => !tab.run && setEditing({ id: tab.id, value: tab.title })}
                  onKeyDown={(e) => onTabKey(e, tab)}
                  className="flex h-full items-center gap-1.5 rounded-md pl-2 pr-1 font-medium"
                >
                  <span aria-hidden="true" className={`h-1.5 w-1.5 shrink-0 rounded-full ${tab.run ? "" : STATUS[tab.status].dot}`} style={tab.run && { background: RUN_COLOR[tab.run.status] }} />
                  <span className="max-w-28 truncate">{tab.title}</span>
                </button>
                <button
                  type="button"
                  tabIndex={-1}
                  onClick={() => void askThen(tab.id, "close")}
                  aria-label={`Close ${tab.title}`}
                  title="Close"
                  className="mr-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded text-[var(--fg-subtle)] hover:bg-[var(--surface-active)] hover:text-[var(--fg)]"
                >
                  <X className="h-3 w-3" />
                </button>
              </div>
            );
          })}
        </div>

        <Tooltip label={full ? `At most ${MAX_TABS} shells per project` : "New shell"} side="bottom">
          <button
            type="button"
            data-terminal-new-tab="true"
            aria-disabled={full}
            onClick={addTab}
            className={`nb-tool-btn ${full ? "opacity-40" : ""}`}
          >
            <Plus className="h-3.5 w-3.5" />
          </button>
        </Tooltip>

        {tabs.length > 0 && (
          <div className="ml-auto flex shrink-0 items-center">
            <Tooltip label={split ? "Show one shell" : "Two shells side by side"} side="bottom">
              <button
                type="button"
                data-terminal-split-btn="true"
                aria-pressed={split !== null}
                onClick={toggleSplit}
                className="nb-tool-btn max-sm:hidden"
              >
                <Columns2 className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
            <Tooltip label="Add to message" hint="The selected output, or the last lines" side="bottom">
              <button type="button" onClick={sendToChat} className="nb-tool-btn">
                <Send className="h-3 w-3" />
              </button>
            </Tooltip>
            <Tooltip label="Clear output" side="bottom">
              <button type="button" onClick={() => handlesRef.current.get(activeId)?.clear()} className="nb-tool-btn">
                <Eraser className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
            <Tooltip label="Restart shell" side="bottom">
              <button type="button" onClick={() => void askThen(activeId, "restart")} className="nb-tool-btn">
                <RefreshCw className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
          </div>
        )}
      </div>

      {asking && (
        <div
          role="alertdialog"
          aria-label={asking.action === "close" ? "Close this shell?" : "Restart this shell?"}
          onKeyDown={(e) => {
            if (e.key !== "Escape") return;
            e.preventDefault();
            e.stopPropagation();
            setAsking(null);
          }}
          className="flex shrink-0 flex-wrap items-center gap-2 border-b border-[var(--warning)]/30 bg-[var(--warning)]/10 px-3 py-2 text-[12px] text-[var(--fg)]"
        >
          <p className="min-w-0 flex-1 basis-48">
            <span className="font-mono">{asking.program}</span> is still running in{" "}
            {tabs.find((t) => t.id === asking.id)?.title}. {asking.action === "close" ? "Closing" : "Restarting"} the shell
            ends it.
          </p>
          <button
            type="button"
            autoFocus
            onClick={() => setAsking(null)}
            className="h-7 rounded-md px-2.5 font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
          >
            Keep running
          </button>
          <button
            type="button"
            onClick={() => {
              (asking.action === "close" ? closeTab : replaceTab)(asking.id);
              setAsking(null);
            }}
            className="h-7 rounded-md bg-[var(--danger)] px-2.5 font-medium text-[var(--danger-fg)]"
          >
            End and {asking.action}
          </button>
        </div>
      )}

      {tabs.length === 0 && (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 text-center text-[12.5px] text-[var(--fg-muted)]">
          <TerminalIcon className="h-5 w-5 text-[var(--fg-subtle)]" />
          <p>No shell is open.</p>
          <button
            type="button"
            onClick={addTab}
            className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)]"
          >
            New shell
          </button>
        </div>
      )}

      {/* Every shell stays mounted: hiding one keeps its scroll position. */}
      <div data-terminal-split={split !== null} className={tabs.length === 0 ? "hidden" : "flex min-h-0 flex-1 overflow-hidden"}>
        {shown.map((tab) => (
          <TerminalInstance
            // An action that runs again starts in a new terminal.
            key={tab.id + (tab.run?.started_at ?? "")}
            projectId={projectId}
            threadId={threadId}
            tab={tab}
            isVisible={split ? split.includes(tab.id) : tab.id === activeId}
            isActive={tab.id === activeId}
            isSplit={split !== null}
            suppressFocus={editing !== null || asking !== null}
            className={split?.[0] === tab.id ? "order-1 border-r border-[var(--border)]" : "order-2"}
            onRegisterHandle={registerHandle}
            onFocusPane={setActiveId}
            onStatus={handleStatus}
            onReplace={replaceTab}
          />
        ))}
      </div>
    </div>
  );
}
