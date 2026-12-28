import { api, ApiError, errorText } from "../api";
import { partialTurn, type StreamingTurn } from "../liveTurn";
import { goalCommand } from "../composer/goal";
import { arrived, sendOrKeep, type Unsent } from "../outbox";
import { shortMessage, toDraft } from "../composer/message";
import type { ModelRoute } from "../modelChoices";
import { editInBox } from "../composer/useDraft";
import { callInto, callsCrew, linkCalls, type AgentName } from "../crew/crew";
import { formatModelLabel } from "../modelLabels";
import type { ProjectStatePayload, QueuedThought, TimelineItem } from "../types";
import { HANDED_OVER, unsentMessage } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useTurns } from "./useTurns";
import type { useFetching } from "./useFetching";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";
import type { useRefresh } from "./useRefresh";
import type { useNewThread } from "./useNewThread";
import type { useRouteSettings } from "./useRouteSettings";

/** Sending, queueing, steering and stopping messages. */
export function useSend({
  notify, setShowOnboarding, selectedThreadIdRef, selectedProjectIdRef, threadStateRef, editThread, editTreeThread,
  editThreadState, sys, answers, setLoadedProject, turnsRef, setTurn, endTurn, dropMessage, change, insertIntoComposer,
  composerKey, activeThread, scroll, turnRunning, providerId, model, effort, maxOutputTokens, refreshShown, refreshAll,
  refreshNow, startThread, handleGoal,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setShowOnboarding"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef" | "selectedProjectIdRef"> &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "threadStateRef" | "editThread" | "editTreeThread" | "editThreadState" | "sys" | "answers" | "setLoadedProject"
  > &
  Pick<ReturnType<typeof useTurns>, "turnsRef" | "setTurn" | "endTurn" | "dropMessage"> &
  Pick<ReturnType<typeof useFetching>, "change"> &
  Pick<ReturnType<typeof useSidePanel>, "insertIntoComposer" | "composerKey"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useTimeline>, "scroll" | "turnRunning"> &
  Pick<ReturnType<typeof useRoute>, "providerId" | "model" | "effort"> &
  Pick<ReturnType<typeof useRouteSettings>, "maxOutputTokens"> &
  Pick<ReturnType<typeof useRefresh>, "refreshShown" | "refreshAll" | "refreshNow"> &
  Pick<ReturnType<typeof useNewThread>, "startThread"> &
  {
  handleGoal: (tid: string | null, what: "pause" | "resume" | "clear") => Promise<void>;
}) {
  /** Its model may have been changed elsewhere since. A message from here leaves that to the thread. */
  const isKept = (tid: string) => threadStateRef.current?.thread.id === tid && Boolean(threadStateRef.current.kept);

  /** Puts the text of a message that NB Code didn't take back into its box. */
  const giveBack = ({ threadId, projectId, content }: Pick<Unsent, "threadId" | "projectId" | "content">, err: unknown, what = "", more: Parameters<typeof notify>[1] = {}) => {
    // The box of a thread that was deleted meanwhile never opens again.
    const isGone = err instanceof ApiError && err.status === 404;
    insertIntoComposer(content, isGone ? `proj:${projectId}` : threadId);
    const said = isGone ? "The thread of this message was deleted. Its text is in the project's message box" : [what, errorText(err)].filter(Boolean).join(": ");
    notify(said, { tone: "danger", durationMs: 8000, ...more });
  };

  const openModelPicker = () => document.querySelector<HTMLElement>("[data-model-picker-trigger]")?.click();

  const runDirectMessage = async (pid: string, tid: string, content: string, route: ModelRoute = { provider_id: providerId, model, effort }) => {
    if (selectedThreadIdRef.current === tid) scroll.follow();
    const how = isKept(tid) ? {} : { ...route, max_output_tokens: maxOutputTokens(route) };
    const before = turnsRef.current[tid] ?? null;
    let shown: StreamingTurn | null = null;
    /** What was there before the message. The last reply may not be saved yet, and a turn that really began stays. */
    const takeBack = () => {
      if (shown && turnsRef.current[tid] === shown) setTurn(tid, before);
    };
    try {
      // The reply arrives over the event socket, so sending holds no connection open.
      const sent = await sendOrKeep({ threadId: tid, projectId: pid, how: "send", content, route: how }, (once) =>
        change(
          () => {
            if (activeThread?.status === "completed") editThread(tid, { status: "active" });
            // What the last reply asked is answered, so the thread doesn't wait for input any more.
            editTreeThread(tid, { live_status: "working", live_detail: null });
            editThreadState(tid, (st) => ({
              ...st,
              timeline: [...st.timeline, unsentMessage(pid, content)],
            }));
            shown = { ...partialTurn(tid), provider_id: route.provider_id, model: route.model, partial: false };
            setTurn(tid, shown);
          },
          () => api.sendThreadMessage(tid, { content, ...how }, once),
        ),
      );
      if (!sent) return takeBack();
      if (sent.queued) {
        // A turn was already running, started from another window: show that one instead.
        setTurn(tid, null);
        notify("Queued. This thread is still answering another message.");
      }
    } catch (e) {
      takeBack();
      const hasAgent = sys?.providers.some((p) => p.enabled && p.provider_tier !== "orchestrator");
      const next = !hasAgent
        ? { actionLabel: "Set up an agent", onAction: () => setShowOnboarding(true) }
        : route.provider_id === "frontier-orchestrator" && sys?.orchestrator_preview === null
          ? { actionLabel: "Choose a model", onAction: openModelPicker }
          : {};
      giveBack({ threadId: tid, projectId: pid, content }, e, "Could not send", next);
    }
  };

  const handleStopThread = async (tid: string): Promise<boolean> => {
    const before = turnsRef.current[tid] ?? null;
    endTurn(tid, false);
    try {
      await arrived(tid);
      await api.stopThread(tid);
      endTurn(tid, true);
      answers.outdate(tid);
      notify("Stopped");
      return true;
    } catch (e) {
      setTurn(tid, before);
      notify(`Could not stop it: ${errorText(e)}`, { tone: "danger" });
      return false;
    } finally {
      await refreshShown();
      void refreshAll();
    }
  };

  /** Start another agent on a task. Null, with the reason shown, when that fails. */
  const spawnAgent = async (pid: string, body: Parameters<typeof api.spawnLane>[1]) => {
    try {
      const { lane } = await api.spawnLane(pid, { parent_thread_id: selectedThreadIdRef.current, ...body });
      void refreshNow();
      return lane;
    } catch (e) {
      notify(`Could not start the agent: ${errorText(e)}`, { tone: "danger" });
      return null;
    }
  };

  /** Gives a message to an agent instead of the thread's own: to whom it names, or else to a helper on the model that helpers use. */
  const handleDispatchSubagent = async (text: string) => {
    const content = text.trim();
    const pid = selectedProjectIdRef.current;
    if (!content || !pid) return;
    if (callsCrew(content)) return handleSend(content);
    const key = composerKey();
    const lane = await spawnAgent(pid, { role: "builder", title: shortMessage(content) || "Subagent task", prompt: content });
    if (lane) notify(`${lane.title}: a helper works on it with ${formatModelLabel(lane.model)}`);
    else insertIntoComposer(content, key);
  };

  /** Take messages out of the queue on screen while `save` does so in the daemon. */
  const removeQueued = <T,>(gone: (q: QueuedThought) => boolean, save: () => Promise<T>) =>
    change(() => {
      const without = <S extends ProjectStatePayload>(st: S): S => ({
        ...st,
        queued_thoughts: (st.queued_thoughts ?? []).filter((q) => !gone(q)),
      });
      const tid = selectedThreadIdRef.current;
      if (tid) editThreadState(tid, without);
      else setLoadedProject((prev) => prev && without(prev));
    }, save);

  const handleDeleteThought = async (id: string) => {
    try {
      await removeQueued((q) => q.id === id, () => api.deleteThought(id));
    } catch (e) {
      notify(`Could not remove the queued message: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Takes a message out of the queue to edit it. */
  const handleEditQueued = async (message: QueuedThought) => {
    const key = message.thread_id ?? composerKey();
    if (!key) return;
    try {
      const { removed } = await removeQueued((q) => q.id === message.id, () => api.deleteThought(message.id));
      const aside = removed ? await editInBox(key, { ...toDraft(message.content), queued: true }) : "It was sent already";
      if (aside) notify(aside);
    } catch (e) {
      notify(`Could not take it out of the queue: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Takes back a message the agent has not read yet, to write it anew or to drop it. */
  const handleTakeBack = async (item: TimelineItem, edit: boolean) => {
    const tid = item.thread_id;
    if (!tid) return;
    try {
      const { content } = await api.takeBack(tid, item.id);
      dropMessage(tid, item.id);
      const aside = edit ? await editInBox(tid, toDraft(content)) : "Taken back. The agent never read it";
      if (aside) notify(aside);
    } catch (e) {
      notify(errorText(e), { tone: "danger" });
    }
  };

  const handleDispatchQueuedThought = async (qt: QueuedThought) => {
    await handleDeleteThought(qt.id);
    await handleDispatchSubagent(qt.content);
  };

  const handleQueueMessage = async (customText: string) => {
    const content = customText.trim();
    const pid = selectedProjectIdRef.current;
    const targetThreadId = selectedThreadIdRef.current;
    if (!content || !pid) return;
    const goal = goalCommand(content);
    if (!targetThreadId || (goal && goal !== "set")) {
      // Nothing is running on a project's home, so there is nothing to wait for.
      await handleSend(content);
      return;
    }
    scroll.follow();
    try {
      const res = await sendOrKeep({ threadId: targetThreadId, projectId: pid, how: "queue", content, route: {} }, (once) =>
        api.enqueueThought(pid, targetThreadId, content, once),
      );
      if (!res) return;
      const { thought } = res;
      if (!thought) return void refreshShown();
      editThreadState(targetThreadId, (st) => ({
        ...st,
        queued_thoughts: [...(st.queued_thoughts ?? []).filter((q) => q.id !== thought.id), thought],
      }));
    } catch (e) {
      giveBack({ threadId: targetThreadId, projectId: pid, content }, e, "Could not queue");
    }
  };

  const handleSteerThread = async (customText: string) => {
    const content = customText.trim();
    const pid = selectedProjectIdRef.current;
    const tid = selectedThreadIdRef.current;
    if (!content || !pid || !tid) return;
    // A goal starts with a turn of its own.
    if (goalCommand(content)) return handleQueueMessage(content);
    scroll.follow();

    const message = unsentMessage(pid, content);
    const route = isKept(tid) ? {} : { provider_id: providerId, model, effort, max_output_tokens: maxOutputTokens() };
    try {
      const res = await sendOrKeep({ threadId: tid, projectId: pid, how: "steer", content, route }, (once) =>
        change(
          () => {
            editThreadState(tid, (st) => ({ ...st, timeline: [...st.timeline, message] }));
            const turn = turnsRef.current[tid];
            if (turn) setTurn(tid, { ...turn, unread: [...turn.unread, message.id] });
          },
          () => api.steerThread(tid, { content, ...route }, once),
        ),
      );
      if (!res) return;
      if (res.mode === "checkpoint_handoff") notify(HANDED_OVER);
      if (res.why) notify(res.why);
      void refreshShown();
    } catch (e) {
      giveBack({ threadId: tid, projectId: pid, content }, e, "Could not steer");
    }
  };

  /** Calls the agents a message begins with. They answer in the thread next to whatever runs there. */
  /** Sends a message that NB Code takes care of itself, so no reply is on its way. */
  const sendAside = async (pid: string, tid: string, content: string) => {
    if (selectedThreadIdRef.current === tid) scroll.follow();
    const route = isKept(tid) ? {} : { provider_id: providerId, model, effort, max_output_tokens: maxOutputTokens() };
    try {
      await sendOrKeep({ threadId: tid, projectId: pid, how: "steer", content, route }, (once) =>
        change(
          () => editThreadState(tid, (st) => ({ ...st, timeline: [...st.timeline, unsentMessage(pid, content)] })),
          () => api.steerThread(tid, { content, ...route }, once),
        ),
      );
    } catch (e) {
      giveBack({ threadId: tid, projectId: pid, content }, e);
    }
    void refreshShown();
  };

  /** Puts an agent in front of the open message, which then is a task for it. */
  const askAgent = (agent: AgentName) => {
    const key = composerKey();
    if (!key) return notify("Open a thread or a project first");
    callInto(key, agent);
    window.requestAnimationFrame(() => {
      const box = document.querySelector<HTMLTextAreaElement>("[data-composer-shell] textarea");
      box?.focus();
      box?.setSelectionRange(box.value.length, box.value.length);
    });
  };

  /** The daemon takes the queue and sends it in one step, so a lost connection can't lose it on the way. */
  const handleSendQueuedNow = async () => {
    const pid = selectedProjectIdRef.current;
    const tid = selectedThreadIdRef.current;
    const waiting = (threadStateRef.current?.queued_thoughts ?? []).filter((q) => q.thread_id === tid);
    if (!pid || !tid || !waiting.length) return;
    const turn = turnsRef.current[tid];
    const running = turn && !turn.over;
    // A goal starts with a turn of its own.
    const goalAt = waiting.findIndex((q) => goalCommand(q.content));
    const next = goalAt < 0 ? waiting : waiting.slice(0, running ? goalAt : Math.max(1, goalAt));
    if (!next.length) return notify("The goal starts when this reply is done");
    scroll.follow();
    const message = unsentMessage(pid, next.map((q) => q.content).join("\n\n"));
    try {
      const { mode } = await change(
        () => {
          editThreadState(tid, (st) => ({
            ...st,
            timeline: [...st.timeline, message],
            queued_thoughts: (st.queued_thoughts ?? []).filter((q) => !next.some(({ id }) => id === q.id)),
          }));
          setTurn(
            tid,
            running
              ? { ...turn, unread: [...turn.unread, message.id] }
              : { ...partialTurn(tid), provider_id: providerId, model, partial: false },
          );
        },
        () =>
          api.sendQueue(tid, {
            provider_id: providerId,
            model,
            effort,
            max_output_tokens: maxOutputTokens(),
          }),
      );
      if (mode === "checkpoint_handoff") notify(HANDED_OVER);
      if (mode === "queued" && !running) setTurn(tid, null);
    } catch (e) {
      if (!running) setTurn(tid, turn ?? null);
      notify(`Could not send the queued messages: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleStopAndSend = async (text: string) => {
    const pid = selectedProjectIdRef.current;
    const tid = selectedThreadIdRef.current;
    if (!pid || !tid) return;
    if (!(await handleStopThread(tid))) {
      if (text) insertIntoComposer(text, tid);
    } else if (text) {
      await runDirectMessage(pid, tid, text);
    } else {
      await handleSendQueuedNow();
    }
  };

  // Always-Live Composer: Enter sends immediately when idle, or steers live without losing context when busy!
  const handleSend = async (customText: string) => {
    const content = customText.trim();
    const pid = selectedProjectIdRef.current;
    if (!content || !pid) return;
    let targetThreadId = selectedThreadIdRef.current;
    const goal = goalCommand(content);
    if (goal === "show") {
      insertIntoComposer("/goal ", targetThreadId ?? `proj:${pid}`);
      return notify("Say what should be true when it's done, for example: /goal all tests pass");
    }
    if (goal && goal !== "set") return handleGoal(targetThreadId, goal);
    scroll.follow();

    // Neither a call to an agent nor `/remember` starts a turn of this thread.
    const aside = callsCrew(content) || /^\/remember(\s|$)/.test(content);
    if (targetThreadId && turnRunning && !aside) {
      await handleSteerThread(content);
      return;
    }

    if (!targetThreadId) {
      try {
        targetThreadId = (await startThread(pid, undefined, shortMessage(content, 52))).id;
      } catch (e) {
        insertIntoComposer(content, `proj:${pid}`);
        notify(`Could not start a thread: ${errorText(e)}`, { tone: "danger" });
        return;
      }
    }
    await (aside ? sendAside(pid, targetThreadId, linkCalls(content)) : runDirectMessage(pid, targetThreadId, content));
  };

  return {
    giveBack, openModelPicker, runDirectMessage, handleStopThread, spawnAgent, handleDispatchSubagent, handleDeleteThought,
    handleEditQueued, handleTakeBack, handleDispatchQueuedThought, handleQueueMessage, handleSteerThread, askAgent,
    handleSendQueuedNow, handleStopAndSend, handleSend,
  };
}
