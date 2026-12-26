import { useEffect, useRef } from "react";
import { hostWindow, windowIsWatched } from "../deepLinks";
import { useStableHandlers } from "../hooks/useStableHandlers";
import { playSubtleChime } from "../utils/notifications";
import { loadAlerts, MUTE_DONE } from "./alerts";
import { keepUp, showHere, tellWorker, thisDevice } from "./device";

type NoticeEvent =
  | { type: "ping" }
  | { type: "alerts_changed" }
  | { type: "notice_closed"; threads: string[] }
  | {
      type: "notice";
      kind?: "question" | "approval" | "failed" | "finished" | "watched";
      notice: { id: string; thread_id: string; title: string; body: string };
      show_in: string[];
      chime_in: string | null;
    };

/** This page among all that are open. */
const WINDOW_ID = Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => b.toString(16)).join("");
/** Someone who comes back after this long may have missed that a notice was held for them. */
const AWAY_MS = 60_000;
const TOUCHED = "nb-touched";

/**
 * Tells the daemon what someone looks at in this window, so nobody gets a notice about what is in front of them, and
 * does what the daemon decides: show, sound, take away. A pane of split view only passes on that it was touched.
 */
export function useNotices({
  threads,
  send,
  say,
}: {
  threads: () => string[];
  send: (text: string) => void;
  say: (text: string, failed: boolean) => void;
}) {
  const touchedAt = useRef(Date.now());
  const on = useStableHandlers({
    report: () => {
      if (hostWindow()) return;
      const { id, sound, way } = thisDevice();
      send(
        JSON.stringify({
          window: WINDOW_ID,
          device: id,
          threads: threads(),
          focused: windowIsWatched(),
          hidden: document.hidden,
          idle_ms: Date.now() - touchedAt.current,
          shows: way === "page",
          // Browsers keep a page silent until someone has used it.
          sound: sound && navigator.userActivation?.hasBeenActive !== false,
        }),
      );
    },
    muted: (e: Event) => {
      const { text, failed } = (e as CustomEvent<{ text: string; failed: boolean }>).detail;
      say(text, failed);
    },
  });

  useEffect(() => {
    let told = 0;
    const onTouch = () => {
      const host = hostWindow();
      const now = Date.now();
      if (host) {
        if (now - told < 1000) return;
        told = now;
        host.dispatchEvent(new Event(TOUCHED));
        return;
      }
      const wasAway = now - touchedAt.current > AWAY_MS;
      touchedAt.current = now;
      if (wasAway) on.report();
    };
    // A click into a pane takes the focus from this document for a moment only.
    const onFocusChange = () =>
      window.setTimeout(() => {
        if (windowIsWatched()) touchedAt.current = Date.now();
        on.report();
      });
    const onVisible = () => {
      onFocusChange();
      if (!document.hidden && !hostWindow()) void loadAlerts().then(({ open }) => tellWorker({ open }), () => {});
    };
    const touches = ["pointerdown", "pointermove", "keydown", "wheel", TOUCHED];
    touches.forEach((name) => window.addEventListener(name, onTouch, { capture: true, passive: true }));
    window.addEventListener("focus", onFocusChange);
    window.addEventListener("blur", onFocusChange);
    document.addEventListener("visibilitychange", onVisible);
    window.addEventListener(MUTE_DONE, on.muted);
    return () => {
      touches.forEach((name) => window.removeEventListener(name, onTouch, { capture: true }));
      window.removeEventListener("focus", onFocusChange);
      window.removeEventListener("blur", onFocusChange);
      document.removeEventListener("visibilitychange", onVisible);
      window.removeEventListener(MUTE_DONE, on.muted);
    };
  }, []);

  // Another thread came on screen.
  const onScreen = threads().join();
  useEffect(on.report, [onScreen]);

  return {
    /** The connection is there, for the first time or again. */
    connected: () => {
      on.report();
      if (!hostWindow()) void keepUp().then(on.report).catch((e) => console.warn("Notification settings:", e));
    },
    /** True for an event that was meant for this. */
    take: (event: { type: string }): boolean => {
      const ev = event as NoticeEvent;
      if (ev.type === "ping") on.report();
      else if (ev.type === "alerts_changed") void loadAlerts().catch(() => {});
      else if (ev.type === "notice_closed") tellWorker({ close: ev.threads });
      else if (ev.type === "notice") {
        if (ev.show_in.includes(WINDOW_ID)) void showHere(ev.notice);
        if (ev.chime_in === WINDOW_ID) playSubtleChime(ev.kind === "failed" ? "error" : ev.kind === "finished" ? "complete" : "attention");
      } else return false;
      return true;
    },
  };
}
