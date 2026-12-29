import { lazy, useEffect, useRef, useState } from "react";
import { api, errorText } from "../api";
import type { BrowserSessionSummary } from "../types";

const BrowserLiveView = lazy(() => import("../components/BrowserLiveView").then((m) => ({ default: m.BrowserLiveView })));

export async function openBrowserWindow(profile: string | Promise<string>, url: string) {
  const invoke = window.__TAURI_INTERNALS__?.invoke;
  // Browsers allow a new tab only during the click, before the page or even its profile is ready.
  const tab = invoke ? null : window.open("", "_blank");
  if (tab) tab.opener = null;
  let sessionId: string | undefined;
  try {
    const page = await api.browserWindow(await profile, url);
    if (page.mode !== "window") {
      tab?.close();
      return page.session_id;
    }
    sessionId = page.session_id;
    if (invoke) await invoke("open_browser_window", { sessionId });
    else if (tab && !tab.closed) tab.location.replace(`/?browser=${encodeURIComponent(sessionId)}`);
    else throw new Error("Allow pop-ups for NB Code and try again.");
    return sessionId;
  } catch (error) {
    tab?.close();
    if (sessionId) await api.browserClose(sessionId).catch(() => {});
    throw error;
  }
}

function showOrigin(url: string) {
  document.title = URL.canParse(url) ? `${new URL(url).origin} — NB Browser` : "NB Browser";
}

export function BrowserWindow({ sessionId }: { sessionId: string }) {
  const [page, setPage] = useState<BrowserSessionSummary>();
  const [error, setError] = useState("");
  const resize = useRef<number>(0);
  useEffect(() => {
    document.title = "NB Browser";
    let done = false;
    void api.browserSessions().then(({ sessions }) => {
      if (done) return;
      const found = sessions.find((s) => s.session_id === sessionId && s.mode === "window");
      if (!found) return setError("This page has closed.");
      setPage(found);
      showOrigin(found.url);
    }).catch((err) => setError(errorText(err)));
    return () => {
      done = true;
      window.clearTimeout(resize.current);
    };
  }, [sessionId]);

  if (!page) return <p className="m-4">{error || "Opening…"}</p>;
  return (
    <main className="flex h-dvh flex-col">
      {error && <p role="alert" className="px-3 pt-2">{error}</p>}
      <BrowserLiveView
        sessionId={sessionId}
        title="NB Browser"
        viewport={{ width: page.viewport_w, height: page.viewport_h }}
        onLive={(live) => {
          if (live) document.documentElement.dataset.nbReady ??= "1";
        }}
        onRoom={(width, height) => {
          window.clearTimeout(resize.current);
          if (!width || !height) return;
          resize.current = window.setTimeout(() => {
            void api.browserAct(sessionId, { action: "set_viewport", width, height }).catch((err) => setError(errorText(err)));
          }, 200);
        }}
        onNote={(note) => {
          if (note.type === "address") showOrigin(note.url);
          if (note.type === "failed") setError(note.message);
          if (note.type === "gone") {
            window.clearTimeout(resize.current);
            setPage(undefined);
            setError("This page has closed.");
            window.close();
          }
        }}
        onLeave={() => (document.activeElement as HTMLElement)?.blur()}
        onError={setError}
      />
    </main>
  );
}
