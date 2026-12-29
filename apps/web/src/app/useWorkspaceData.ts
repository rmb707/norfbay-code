import { useRef, useState } from "react";
import type { SidebarSettings } from "../api";
import { withMessage } from "../threadTimeline";
import type { Machine } from "../machines";
import { LiveNews } from "../liveNews";
import { AnswerOrder } from "../utils/answerOrder";
import type {
  DiscoveredModel,
  LaneDetailPayload,
  Project,
  ProjectStatePayload,
  ProjectTreeNode,
  SystemStatusPayload,
  Thread,
  ThreadStatePayload,
  ThreadTreeNode,
  TimelineItem,
  WorkspaceProfile,
} from "../types";
import { NONE, USUAL } from "./shell";
import type { useSelection } from "./useSelection";

/** What the daemon has said about projects and threads, and how a change to it is shown. */
export function useWorkspaceData({
  selectedLaneId, selectedThreadId, selectedProjectId, selectedThreadIdRef,
}: Pick<ReturnType<typeof useSelection>, "selectedLaneId" | "selectedThreadId" | "selectedProjectId" | "selectedThreadIdRef">) {
  const [sys, setSys] = useState<SystemStatusPayload | null>(null);
  const [tree, setTree] = useState<ProjectTreeNode[]>([]);
  const [arrangement, setArrangement] = useState<SidebarSettings>({ project_sort: null, project_order: NONE });
  const [profiles, setProfiles] = useState<WorkspaceProfile[]>([]);
  const [activeProfileId, setActiveProfileId] = useState<string | null>(null);
  const [defaultThreadHost, setDefaultThreadHost] = useState<string>("mac");
  const [clusterDevices, setClusterDevices] = useState<Machine[]>([
    { id: "mac", label: "This computer", os: "", online: true, isLocal: true },
  ]);
  const [treeLoaded, setTreeLoaded] = useState(false);
  const [loadedLane, setLoadedLane] = useState<LaneDetailPayload | null>(null);
  const activeLaneData = loadedLane?.lane.id === selectedLaneId ? loadedLane : null;
  // What was loaded last may belong to the view before this one. Only the selected one is shown.
  const [loadedThread, setLoadedThread] = useState<ThreadStatePayload | null>(null);
  const [loadedProject, setLoadedProject] = useState<ProjectStatePayload | null>(null);
  const threadState = loadedThread?.thread.id === selectedThreadId ? loadedThread : null;
  const projectOnlyState =
    !selectedThreadId && loadedProject?.project.id === selectedProjectId ? loadedProject : null;
  const [loadError, setLoadError] = useState<string | null>(null);
  const [modelsByProvider, setModelsByProvider] = useState<Record<string, DiscoveredModel[]>>({});

  /** For the thread that the next message starts, while none is open. */
  const [nextThread, setNextThread] = useState<typeof USUAL>(USUAL);

  // Bounded in-memory LRU cache + hover prefetch + abortable nav for fast chat switching without retaining dozens of full timelines.
  const threadStateCacheRef = useRef<Map<string, ThreadStatePayload>>(new Map());
  const [answers] = useState(() => new AnswerOrder());
  const [news] = useState(() => new LiveNews());

  const threadStateRef = useRef<ThreadStatePayload | null>(threadState);
  threadStateRef.current = threadState;

  const cacheThreadState = (st: ThreadStatePayload) => {
    const cache = threadStateCacheRef.current;
    cache.delete(st.thread.id);
    cache.set(st.thread.id, st);
    if (cache.size > 6) {
      const oldest = cache.keys().next().value;
      if (oldest) cache.delete(oldest);
    }
  };

  const showThreadState = (st: ThreadStatePayload) => {
    cacheThreadState(st);
    if (selectedThreadIdRef.current !== st.thread.id) return;
    threadStateRef.current = st;
    setLoadedThread(st);
  };

  const editThreadState = (tid: string, edit: (st: ThreadStatePayload) => ThreadStatePayload) => {
    const shown = threadStateRef.current;
    const st = shown?.thread.id === tid ? shown : threadStateCacheRef.current.get(tid);
    if (st) showThreadState(edit(st));
  };

  /** Put messages that were just saved where they belong, without waiting for the next refresh. */
  const addSavedMessages = (tid: string, saved: Array<TimelineItem | null | undefined>) => {
    for (const item of saved) {
      if (!item) continue;
      news.message(tid, item.id, answers.ask(), item);
      editThreadState(tid, (st) => ({ ...st, timeline: withMessage(st.timeline, item) }));
    }
  };

  const editTreeThread = (tid: string, patch: Partial<ThreadTreeNode>) =>
    setTree((prev) =>
      prev.map((node) =>
        node.threads.some((tn) => tn.thread.id === tid)
          ? { ...node, threads: node.threads.map((tn) => (tn.thread.id === tid ? { ...tn, ...patch } : tn)) }
          : node,
      ),
    );

  /** Change a thread's own fields everywhere it is shown. */
  const editThread = (tid: string, patch: Partial<Thread>) => {
    const tn = treeRef.current.flatMap((n) => n.threads).find((x) => x.thread.id === tid);
    if (tn) editTreeThread(tid, { thread: { ...tn.thread, ...patch } });
    editThreadState(tid, (st) => ({ ...st, thread: { ...st.thread, ...patch } }));
  };

  /** Change a project's own fields everywhere it is shown. */
  const editProject = (pid: string, patch: Partial<Project>) => {
    const edit = <T extends { project: Project }>(x: T): T =>
      x.project.id === pid ? { ...x, project: { ...x.project, ...patch } } : x;
    setTree((prev) => prev.map(edit));
    setLoadedProject((prev) => prev && edit(prev));
    setLoadedThread((prev) => prev && edit(prev));
    for (const [tid, st] of threadStateCacheRef.current) threadStateCacheRef.current.set(tid, edit(st));
  };

  const treeRef = useRef<ProjectTreeNode[]>(tree);
  treeRef.current = tree;

  return {
    sys, setSys, setTree, tree, setArrangement, arrangement, setProfiles, profiles, setActiveProfileId, activeProfileId,
    setDefaultThreadHost, defaultThreadHost, setClusterDevices, clusterDevices, treeLoaded, setTreeLoaded, setLoadedLane,
    activeLaneData, setLoadedThread, loadedProject, setLoadedProject, threadState, projectOnlyState, setLoadError, loadError,
    setModelsByProvider, modelsByProvider, nextThread, setNextThread, threadStateCacheRef, answers, news, threadStateRef,
    cacheThreadState, showThreadState, editThreadState, addSavedMessages, editTreeThread, editThread, editProject, treeRef,
  };
}
