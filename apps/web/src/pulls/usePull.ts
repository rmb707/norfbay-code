import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { problemOf, pullRequests, type HostProblem, type PullRequest, type PullRequestAction } from "./pulls";

/** What was read last, so that going back to a pull request shows it at once. */
const lastRead = new Map<string, PullRequest>();
/** The commit of each pull request the person has seen. Merging a newer one asks them to look first. */
const seenHeads = new Map<string, string>();

/** One pull request, kept up to date while it's on screen. The component using it is keyed by `url`. */
export function usePull(url: string) {
  const [pull, setPull] = useState<PullRequest | null>(() => lastRead.get(url) ?? null);
  const [problem, setProblem] = useState<HostProblem | null>(null);
  const [loading, setLoading] = useState(true);
  /** Names the action that runs. */
  const [busy, setBusy] = useState("");
  const [failed, setFailed] = useState<{ action: string; problem: HostProblem } | null>(null);
  /** What there is to say about something that worked. */
  const [note, setNote] = useState("");
  const [seenHead, setSeenHead] = useState(() => seenHeads.get(url) ?? "");
  // An answer that was asked for earlier must not replace a newer one.
  const asked = useRef(0);

  const markSeen = useCallback(
    (head: string) => {
      seenHeads.set(url, head);
      setSeenHead(head);
    },
    [url],
  );
  const take = useCallback(
    (next: PullRequest) => {
      lastRead.set(url, next);
      setPull(next);
      setProblem(null);
      if (!seenHeads.has(url)) markSeen(next.head);
    },
    [url, markSeen],
  );

  const refresh = useCallback(
    async (fresh = false) => {
      const turn = ++asked.current;
      setLoading(true);
      try {
        const next = await pullRequests.read(url, fresh);
        if (turn === asked.current) take(next);
      } catch (err) {
        if (turn === asked.current) setProblem(problemOf(err));
      } finally {
        if (turn === asked.current) setLoading(false);
      }
    },
    [url, take],
  );

  /** Does something and shows what came of it. False when it failed, with the reason in `failed`. */
  const run = useCallback(
    async (action: string, work: () => Promise<(PullRequest & { review_note?: string }) | void>): Promise<boolean> => {
      setBusy(action);
      setFailed(null);
      setNote("");
      try {
        const next = await work();
        if (next) {
          asked.current++;
          setLoading(false);
          take(next);
          setNote(next.review_note ?? "");
        }
        return true;
      } catch (err) {
        const why = problemOf(err);
        setFailed({ action, problem: why });
        // What was on screen isn't how it is anymore.
        if (why.kind === "moved" || why.kind === "refused") void refresh(true);
        return false;
      } finally {
        setBusy("");
      }
    },
    [take, refresh],
  );
  const act = useCallback((name: string, action: PullRequestAction) => run(name, () => pullRequests.act(url, action)), [run, url]);

  const moving =
    pull?.stage === "open" && (pull.conflicts === null || pull.in_queue || pull.checks.some((check) => check.state === "running"));
  const over = pull !== null && pull.stage !== "open";
  useEffect(() => {
    if (over) return;
    const look = () => document.visibilityState === "visible" && void refresh();
    const timer = window.setInterval(look, moving ? 15_000 : 45_000);
    return () => window.clearInterval(timer);
  }, [refresh, moving, over]);
  useEffect(() => {
    void refresh();
    const again = () => void refresh();
    window.addEventListener("focus", again);
    window.addEventListener("nb-turn-complete", again);
    return () => {
      window.removeEventListener("focus", again);
      window.removeEventListener("nb-turn-complete", again);
    };
  }, [refresh]);

  // The same object while nothing changed: long diffs hang on it.
  return useMemo(
    () => ({ pull, problem, loading, busy, failed, note, refresh, run, act, seenHead, markSeen }),
    [pull, problem, loading, busy, failed, note, refresh, run, act, seenHead, markSeen],
  );
}

export type Pull = ReturnType<typeof usePull>;
