import { useEffect, useMemo } from "react";
import { inAPause } from "../hooks/useModalDialog";
import { runningThreads } from "../threadStatus";
import { EMBEDDED } from "./shell";
import type { useDialogs } from "./useDialogs";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useTimeline } from "./useTimeline";
import type { useRefresh } from "./useRefresh";

/** Work that is under way, and the sign-ins and keys it waits for. */
export function useLiveWork({
  activeSignIn, setActiveSignIn, shownAsks, activeSecretPrompt, closedSecretPrompts, setActiveSecretPrompt, tree, sys,
  isAnyStreaming, refreshNow,
}: Pick<
    ReturnType<typeof useDialogs>,
    "activeSignIn" | "setActiveSignIn" | "shownAsks" | "activeSecretPrompt" | "closedSecretPrompts"
    | "setActiveSecretPrompt"
  > &
  Pick<ReturnType<typeof useWorkspaceData>, "tree" | "sys"> &
  Pick<ReturnType<typeof useTimeline>, "isAnyStreaming"> &
  Pick<ReturnType<typeof useRefresh>, "refreshNow">) {
  const running = useMemo(() => runningThreads(tree, sys?.active_thread_ids), [tree, sys?.active_thread_ids]);
  const hasAnyLiveWork = useMemo(
    () =>
      isAnyStreaming ||
      running.length > 0 ||
      tree.some((n) => n.active_threads > 0 || n.running_lanes > 0) ||
      (sys?.active_browser_sessions ?? 0) > 0 ||
      (sys?.browser_checkpoints?.length ?? 0) > 0 ||
      (sys?.pending_secret_prompts?.length ?? 0) > 0,
    [
      tree,
      running,
      isAnyStreaming,
      sys?.active_browser_sessions,
      sys?.browser_checkpoints?.length,
      sys?.pending_secret_prompts?.length,
    ],
  );

  const waitingPages = sys?.browser_checkpoints ?? [];
  const signInPage = waitingPages.find((page) => page.session_id === activeSignIn);
  // What an agent waits for opens by itself, and closes once it is answered anywhere.
  useEffect(() => {
    if (!sys || EMBEDDED) return;
    if (activeSignIn) {
      if (!signInPage) setActiveSignIn(null);
      return;
    }
    const asked = waitingPages.find((page) => page.ask && !page.ask.by_fingerprint && !shownAsks.current.has(page.ask.id));
    if (!asked) return;
    return inAPause(() => {
      shownAsks.current.add(asked.ask!.id);
      setActiveSignIn(asked.session_id);
    });
  }, [activeSignIn, sys]);

  // A request for a key opens by itself, one at a time, and closes once it is no longer waiting.
  useEffect(() => {
    if (!sys || EMBEDDED) return;
    const pending = sys.pending_secret_prompts ?? [];
    if (!activeSecretPrompt) {
      const next = pending.find((p) => !closedSecretPrompts.current.has(p.id));
      return next && inAPause(() => setActiveSecretPrompt(next));
    }
    if (!pending.some((p) => p.id === activeSecretPrompt.id)) setActiveSecretPrompt(null);
  }, [activeSecretPrompt, sys]);

  // The website can be newer than the daemon it shows.
  const hasToAsk = hasAnyLiveWork && sys !== null && !sys.tells_changes;
  useEffect(() => {
    if (!hasToAsk) return;
    const t = window.setInterval(() => {
      if (!document.hidden) void refreshNow();
    }, 2000);
    return () => window.clearInterval(t);
  }, [hasToAsk]);

  // A phone stops a page that nobody sees. Its connection can be gone long before that shows.
  useEffect(() => {
    const onVisible = () => {
      if (!document.hidden) void refreshNow();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, []);

  return { running, hasAnyLiveWork, waitingPages, signInPage };
}
