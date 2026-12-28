import { Globe, Keyboard, Maximize2, Minimize2, Pause, Play, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { ApiError, errorText, jsonFetch } from "../api";
import { FRAME, TOOL } from "../visuals/Visual";
import { BrowserLiveView, type LiveViewHandle, type PageNote } from "./BrowserLiveView";

type Page = { width: number; height: number; host: string | null; profile: string; headed: boolean };

/** Only the daemon can resolve a reference into the page this chat opened. Never navigate to a URL from the answer. */
export default function InlineBrowser({ threadId, sessionId }: { threadId: string; sessionId: string }) {
  const path = `/api/threads/${encodeURIComponent(threadId)}/pages/${encodeURIComponent(sessionId)}`;
  const [page, setPage] = useState<Page>();
  const [visible, setVisible] = useState(false);
  const [paused, setPaused] = useState(false);
  const [large, setLarge] = useState(false);
  const [live, setLive] = useState(false);
  const [problem, setProblem] = useState("");
  const [ended, setEnded] = useState("");
  const [attempt, setAttempt] = useState(0);
  const box = useRef<HTMLDivElement>(null);
  const view = useRef<LiveViewHandle>(null);
  const pause = useRef<HTMLButtonElement>(null);
  const watching = visible && !paused && !ended;

  useEffect(() => {
    const observer = new IntersectionObserver(([entry]) => setVisible(entry.isIntersecting));
    observer.observe(box.current!);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (!watching) {
      setLive(false);
      return;
    }
    const controller = new AbortController();
    const { signal } = controller;
    jsonFetch<Page>(path, { signal }).then((result) => {
      if (!signal.aborted) {
        setPage(result);
        setProblem("");
      }
    }).catch((err) => {
      if (signal.aborted) return;
      if (err instanceof ApiError && err.status === 404) setEnded("Page unavailable in this chat");
      else setProblem(errorText(err));
    });
    return () => controller.abort();
  }, [watching, path, attempt]);

  const close = async () => {
    try {
      await jsonFetch(path, { method: "DELETE" });
      setEnded("Page closed");
    } catch (err) {
      setProblem(errorText(err));
    }
  };

  const note = (message: PageNote) => {
    if (message.type === "gone") setEnded("Page closed");
    if (message.type === "crashed") setProblem(message.crashed ? "The page crashed. Open it in the browser panel to reload it." : "");
    if (message.type === "failed") setProblem(message.message);
    if (message.type === "files_wanted") setProblem("Choose the file in the browser panel.");
    if (message.type === "address") {
      let host = "";
      try { host = new URL(message.url).hostname; } catch { /* a blank page */ }
      setPage(current => current && { ...current, host });
    }
  };

  return (
    <div ref={box} data-inline-browser="" data-live={live && !ended ? "true" : "false"} className={FRAME}>
      <div className="flex min-w-0 items-center gap-1 px-3 py-2 text-xs">
        <Globe aria-hidden className="mr-1 size-4 shrink-0 text-[var(--accent)]" />
        <span className="min-w-0 flex-1 truncate font-medium" title={page?.host ?? ""}>{ended || page?.host || "Browser"}</span>
        {page && !ended && <>
          <span className="hidden truncate text-[var(--fg-muted)] sm:inline">{page.headed ? "Window" : "Headless"} · {page.profile}</span>
          <span role="status" className="mx-1 inline-flex items-center gap-1 text-[11px] text-[var(--fg-muted)]">
            <span className={`size-1.5 rounded-full ${live ? "bg-[var(--success)]" : "bg-[var(--fg-muted)]"}`} />
            {paused ? "Paused" : live ? "Live" : "Connecting"}
          </span>
          {watching && <button className={`${TOOL} not-touch:hidden`} type="button" aria-label="Type on page" onClick={() => view.current?.focus()}><Keyboard className="size-4" /></button>}
          <button className={TOOL} type="button" ref={pause} aria-label={paused ? "Resume viewing" : "Pause viewing"} title={paused ? "Resume viewing" : "Pause viewing"} onClick={() => setPaused(!paused)}>
            {paused ? <Play className="size-4" /> : <Pause className="size-4" />}
          </button>
          <button className={TOOL} type="button" aria-label={large ? "Shrink page" : "Expand page"} onClick={() => setLarge(!large)}>
            {large ? <Minimize2 className="size-4" /> : <Maximize2 className="size-4" />}
          </button>
          <button className={TOOL} type="button" title="Close page" aria-label="Close page" onClick={() => void close()}><X className="size-4" /></button>
        </>}
      </div>
      {!ended && problem && <div role="alert" className="flex items-center gap-2 px-3 py-1 text-xs text-[var(--fg-muted)]">
        {problem}<button className={TOOL} type="button" onClick={() => setAttempt(n => n + 1)}>Try again</button>
      </div>}
      {!ended && !paused && (
        <div className={`flex border-t border-[var(--border)] ${large ? "h-[72dvh]" : "h-[clamp(230px,42dvh,450px)]"}`}>
          {watching && page && <BrowserLiveView
            ref={view}
            sessionId={sessionId}
            threadId={threadId}
            viewport={page}
            title={page.host || "Browser"}
            onNote={note}
            onLive={(connected) => {
              setLive(connected);
              if (!connected) setAttempt(n => n + 1);
            }}
            onLeave={() => pause.current?.focus()}
            onError={setProblem}
          />}
        </div>
      )}
    </div>
  );
}
