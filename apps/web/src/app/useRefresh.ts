import { useEffect, useRef, useState } from "react";
import { api, ApiError, errorText, type WorkspaceTree } from "../api";
import { threadAsKept, treeAsKept } from "../keptState";
import { WALLET_CHANGED } from "../daemonTransport";
import { learnFavoriteModels } from "../favoriteModels";
import { learnModelNames, learnOwnModels } from "../modelLabels";
import { coalesce } from "../utils/coalesce";
import { reuse } from "../utils/reuse";
import type { LaneDetailPayload, ProjectTreeNode, Thread } from "../types";
import { LINK, PANE, BACKGROUND_MS, NEWEST_PAGE, NONE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";

/** Bringing the list, the status and the open view up to date. */
export function useRefresh({
  notify, setShowOnboarding, setUpdates, selectedThreadIdRef, setViewLoaded, hasInitializedSelectionRef, selectedProjectIdRef,
  selectedLaneIdRef, answers, setSys, setTree, setProfiles, setActiveProfileId, setDefaultThreadHost, setArrangement,
  showThreadState, news, setTreeLoaded, setLoadError, treeRef, setLoadedProject, setLoadedLane, threadStateRef, select,
  fetchThread, fetchProject, loadAgain, landingIn,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setShowOnboarding" | "setUpdates"> &
  Pick<
    ReturnType<typeof useSelection>,
    "selectedThreadIdRef" | "setViewLoaded" | "hasInitializedSelectionRef" | "selectedProjectIdRef"
    | "selectedLaneIdRef"
  > &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "answers" | "setSys" | "setTree" | "setProfiles" | "setActiveProfileId" | "setDefaultThreadHost" | "setArrangement"
    | "showThreadState" | "news" | "setTreeLoaded" | "setLoadError" | "treeRef" | "setLoadedProject" | "setLoadedLane"
    | "threadStateRef"
  > &
  Pick<ReturnType<typeof useFetching>, "select" | "fetchThread" | "fetchProject"> &
  {
  loadAgain: import("react").ActionDispatch<[]>;
  landingIn: (nodes: ProjectTreeNode[], pid: string) => Thread | undefined;
}) {
  const refreshStatusNow = async () => {
    const asked = answers.ask();
    try {
      const s = await api.status(AbortSignal.timeout(BACKGROUND_MS));
      if (!s.cluster) refreshAllSoon();
      if (!answers.accept("status", asked)) return;
      learnModelNames(s.model_names);
      learnOwnModels(s.own_models);
      learnFavoriteModels(s.favorite_models);
      // What an answer leaves out is still being found out. A daemon that was put back to an older one leaves this out for good.
      setSys((prev) => reuse(prev, { ...prev, ...s, tells_changes: s.tells_changes }));
    } catch {
      // The next refresh catches up.
    }
  };

  const showWorkspace = (w: WorkspaceTree) => {
    if (w.model_names) learnModelNames(w.model_names);
    if (w.own_models !== undefined) learnOwnModels(w.own_models);
    setTree((prev) => reuse(prev, w.nodes));
    if (w.profiles) setProfiles((prev) => reuse(prev, w.profiles!));
    if (w.active_profile_id !== undefined) setActiveProfileId(w.active_profile_id ?? null);
    if (w.default_thread_host) setDefaultThreadHost(w.default_thread_host);
    setArrangement((prev) => reuse(prev, { project_sort: w.project_sort ?? null, project_order: w.project_order ?? NONE }));
  };

  /** On another device: what was here last time, until the answers arrive. Which thread opens is left to those. */
  const showKept = async () => {
    const asked = answers.ask();
    const tid = selectedThreadIdRef.current;
    const [w, st] = await Promise.all([api.keptWorkspaceTree(), tid ? api.keptThreadState(tid, NEWEST_PAGE) : null]);
    if (w && answers.accept("workspace", asked)) showWorkspace({ ...w, nodes: treeAsKept(w.nodes) });
    if (tid && st && answers.accept(tid, asked)) showThreadState(threadAsKept(st));
  };

  const refreshThreadsNow = async () => {
    const asked = answers.ask();
    try {
      const answer = await api.workspaceTree(AbortSignal.timeout(BACKGROUND_MS));
      // A copy: the answer itself is kept, and given again when the daemon says that nothing changed.
      const w = { ...answer, nodes: news.nodes(answer.nodes, asked) };
      if (!answers.accept("workspace", asked)) return;
      showWorkspace(w);
      setTreeLoaded(true);

      // Select an initial project/thread ONLY ONCE on first boot (never auto-swap away from user's active chat!)
      if (w.nodes.length === 0) {
        if (!selectedThreadIdRef.current) select(null, null);
        setViewLoaded(true);
      }
      if (!hasInitializedSelectionRef.current && w.nodes.length > 0) {
        hasInitializedSelectionRef.current = true;
        const curPid = selectedProjectIdRef.current;
        const curTid = selectedThreadIdRef.current;
        // A linked thread may be archived, so it isn't in the tree. Loading it decides.
        const savedTidValid =
          Boolean(curTid) &&
          (curTid === LINK.threadId ||
            w.nodes.some((n) => n.threads.some((t) => t.thread.id === curTid)));
        const savedPidValid = Boolean(curPid) && w.nodes.some((n) => n.project.id === curPid);
        if (!savedTidValid && !savedPidValid) {
          const firstWithThread = w.nodes.find((n) => n.threads.length > 0);
          if (firstWithThread) select(firstWithThread.project.id, firstWithThread.threads[0].thread.id);
          else select(w.nodes[0].project.id, null);
        } else if (!curTid) {
          const latest = curPid && landingIn(w.nodes, curPid);
          if (latest) select(curPid, latest.id);
          else loadAgain();
        }
      }
    } catch {
      // The connection banner says so, and the next refresh catches up.
    }
  };

  const refreshThreadsRef = useRef(refreshThreadsNow);
  refreshThreadsRef.current = refreshThreadsNow;
  const [refreshAll] = useState(() => {
    const status = coalesce(refreshStatusNow);
    const threads = coalesce(() => refreshThreadsRef.current());
    // The status asks computers and providers, which can take seconds, so the threads don't wait for it.
    return async () => {
      await Promise.all([status(), threads()]);
    };
  });
  // Agents on every project report changes. Take those in at most about once a second.
  const refreshSoonTimer = useRef<number | null>(null);
  const refreshAllSoon = () => {
    refreshSoonTimer.current ??= window.setTimeout(() => {
      refreshSoonTimer.current = null;
      void refreshAll();
    }, 900);
  };

  const refreshShownNow = async () => {
    const [pid, tid, lid] = [selectedProjectIdRef.current, selectedThreadIdRef.current, selectedLaneIdRef.current];
    const signal = AbortSignal.timeout(BACKGROUND_MS);
    // Not waited for: one that never answers would hold up every later refresh of the thread.
    if (pid && lid) void refreshLane(pid, lid);
    try {
      if (tid) await fetchThread(tid, signal);
      else if (pid) await fetchProject(pid, signal);
    } catch {
      // Keep what is on screen. The connection banner explains a lost connection.
    }
  };
  const refreshShownRef = useRef(refreshShownNow);
  refreshShownRef.current = refreshShownNow;
  /** Bring the thread or project on screen up to date, with the helper that is open in it. */
  const [refreshShown] = useState(() => coalesce(() => refreshShownRef.current()));
  const refreshNow = async () => {
    await Promise.all([refreshShown(), refreshAll()]);
  };

  /** Load the view that was just selected. */
  const openSelected = async (signal: AbortSignal) => {
    const [pid, tid] = [selectedProjectIdRef.current, selectedThreadIdRef.current];
    if (!tid && !pid) return;
    // Which thread a link to a project opens is only known once the list of threads is here.
    if (!tid && !hasInitializedSelectionRef.current) return;
    setLoadError(null);
    try {
      if (tid) await fetchThread(tid, signal);
      else if (pid) await fetchProject(pid, signal);
    } catch (err) {
      if (signal.aborted) return;
      if (tid && err instanceof ApiError && err.status === 404) {
        notify("That thread no longer exists", { tone: "warning" });
        if (!PANE) {
          // The start page of its project. Some other thread instead would look like the one that was asked for.
          const known = treeRef.current.some((node) => node.project.id === pid);
          // On a fresh start nothing is known yet, and the first thread opens.
          if (!known) hasInitializedSelectionRef.current = false;
          select(known ? pid : null, null);
          void refreshAll();
          return;
        }
      }
      setLoadError(errorText(err));
    }
    setViewLoaded(true);
  };

  const withNews = (shown: LaneDetailPayload, asked: number): LaneDetailPayload => {
    const [lane] = news.lanes([shown.lane], asked);
    const child_lanes = shown.child_lanes && news.lanes(shown.child_lanes, asked);
    return lane === shown.lane && child_lanes === shown.child_lanes ? shown : { ...shown, lane, child_lanes };
  };
  const newsTimer = useRef<number | null>(null);
  const newsShownAt = useRef(0);
  /** Put what events said on screen. Many come together, and each time the list is drawn again. */
  const showNewsSoon = () => {
    newsTimer.current ??= window.setTimeout(() => {
      newsTimer.current = null;
      const shown = newsShownAt.current;
      newsShownAt.current = answers.ask();
      setTree((prev) => news.nodes(prev, shown));
      setLoadedProject((prev) => prev && news.state(prev, shown));
      setLoadedLane((prev) => prev && withNews(prev, shown));
      const open = threadStateRef.current;
      const st = open && news.state(open, shown);
      if (st && st !== open) showThreadState(st);
    }, 450);
  };

  const refreshLane = async (pid: string, lid: string) => {
    const asked = answers.ask();
    try {
      const res = await api.laneTimeline(pid, lid, AbortSignal.timeout(BACKGROUND_MS));
      if (answers.accept(lid, asked)) setLoadedLane((prev) => reuse(prev, withNews(res, asked)));
    } catch {}
  };

  useEffect(() => {
    const onWalletChanged = () => void refreshAll();
    window.addEventListener(WALLET_CHANGED, onWalletChanged);
    return () => window.removeEventListener(WALLET_CHANGED, onWalletChanged);
  }, [refreshAll]);

  useEffect(() => {
    void showKept();
    void refreshAll();
    if (PANE) {
      const timer = window.setInterval(() => {
        if (!document.hidden) void refreshNow();
      }, 30_000);
      return () => window.clearInterval(timer);
    }
    // Load live update status (non-blocking SWR) without auto-popping blocking modals over chat
    fetch("/api/settings")
      .then((r) => (r.ok ? r.json() : null))
      .then((cfg: { onboarding_completed?: boolean } | null) => {
        if (cfg && cfg.onboarding_completed === false) {
          setShowOnboarding(true);
        }
      })
      .catch(() => {})
      .finally(() => {
        api
          .updatesStatus(false)
          .then((u) => {
            // Never slam a blocking release-notes modal over the user's workspace on startup;
            // surface quietly via the sidebar Updates/Version badge so the user opens it when ready.
            setUpdates(u);
          })
          .catch(() => {});
      });
    // Events say what changes. This is for one that got lost, and for what changes outside NB Code.
    const timer = window.setInterval(() => {
      if (!document.hidden) void refreshNow();
    }, 30_000);
    const updatePoll = window.setInterval(() => {
      if (document.hidden) return;
      api
        .updatesStatus(false)
        .then((u) => setUpdates(u))
        .catch(() => {});
    }, 300_000);
    return () => {
      window.clearInterval(timer);
      window.clearInterval(updatePoll);
    };
  }, []);

  return { refreshStatusNow, refreshAll, refreshAllSoon, refreshShown, refreshNow, openSelected, showNewsSoon, refreshLane };
}
