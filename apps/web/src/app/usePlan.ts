import { useRef, useState } from "react";
import { api, errorText } from "../api";
import type { Unsent } from "../outbox";
import type { PlanStep, PlanStepStatus } from "../components/PlanCard";
import type { TurnMode } from "../types";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";
import type { useRefresh } from "./useRefresh";

/** The plan of a thread, its mode, and going from plan to building. */
export function usePlan({
  notify, selectedThreadIdRef, selectedProjectIdRef, editThreadState, setNextThread, editThread, threadState, change,
  turnRunning, timeline, mode, refreshShown, giveBack, handleSend,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef" | "selectedProjectIdRef"> &
  Pick<ReturnType<typeof useWorkspaceData>, "editThreadState" | "setNextThread" | "editThread" | "threadState"> &
  Pick<ReturnType<typeof useFetching>, "change"> &
  Pick<ReturnType<typeof useTimeline>, "turnRunning" | "timeline"> &
  Pick<ReturnType<typeof useRoute>, "mode"> &
  Pick<ReturnType<typeof useRefresh>, "refreshShown"> &
  {
  giveBack: ({ threadId, projectId, content }: Pick<Unsent, "threadId" | "projectId" | "content">, err: unknown, what?: string, more?: Parameters<(msg: string, opts?: { tone?: import("../components/Notices").Toast["tone"]; actionLabel?: string; onAction?: () => void; durationMs?: number; }) => void>[1]) => void;
  handleSend: (customText: string) => Promise<void>;
}) {
  const [planBusy, setPlanBusy] = useState(false);

  /** The changes to a plan on their way to the daemon, one after the other. */
  const planSaves = useRef<{ planId: string; done: Promise<void> }>({ planId: "", done: Promise.resolve() });

  const handleUpdatePlan = async (
    planId: string,
    patch: { title?: string; steps?: PlanStep[]; checks?: string[] },
  ) => {
    // The thread of the plan, which isn't always the open one: a field is saved when it is left, also for another thread.
    const tid = plan?.thread_id;
    if (!tid) return;
    const before = planSaves.current.planId === planId ? planSaves.current.done.catch(() => {}) : Promise.resolve();
    const done = before.then(async () => {
      const saved = await api.updatePlan(tid, planId, patch);
      editThreadState(tid, (st) => ({ ...st, active_plan: saved.plan }));
    });
    planSaves.current = { planId, done };
    await done;
  };

  const handleApprovePlan = async (
    planId: string,
    payload: { steps?: PlanStep[]; checks?: string[]; note?: string },
  ) => {
    const tid = plan?.thread_id;
    if (!tid) return;
    setPlanBusy(true);
    try {
      // Without steps of its own it builds what is saved, so a change that could not be saved stops it.
      if (planSaves.current.planId === planId) await planSaves.current.done.catch((e) => { if (!payload.steps) throw e; });
      const { plan } = await api.approvePlan(tid, planId, payload);
      editThreadState(tid, (st) => ({
        ...st,
        thread: { ...st.thread, mode: "build", agent_mode: "" },
        active_plan: plan,
        }));
      await refreshShown();
    } finally {
      setPlanBusy(false);
    }
  };

  const handleRevisePlan = async (planId: string, feedback: string) => {
    const tid = plan?.thread_id;
    if (!tid) return;
    setPlanBusy(true);
    try {
      if (planSaves.current.planId === planId) await planSaves.current.done.catch(() => {});
      const { plan } = await api.revisePlan(tid, planId, feedback);
      editThreadState(tid, (st) => ({
        ...st,
        thread: { ...st.thread, mode: "plan", agent_mode: "" },
        active_plan: plan,
        }));
      await refreshShown();
    } finally {
      setPlanBusy(false);
    }
  };

  const handlePlanStepStatus = async (planId: string, stepId: string, status: PlanStepStatus) => {
    const tid = plan?.thread_id;
    if (!tid) return;
    const saved = await api.setPlanStepStatus(tid, planId, stepId, status);
    editThreadState(tid, (st) => ({ ...st, active_plan: saved.plan }));
  };

  const handleModeChange = async (next: TurnMode, own = ""): Promise<boolean> => {
    const tid = selectedThreadIdRef.current;
    if (!tid) {
      setNextThread((prev) => ({ ...prev, mode: next, agent_mode: own }));
      return true;
    }
    try {
      await change(
        () => editThread(tid, { mode: next, agent_mode: own }),
        () => api.updateThread(tid, { mode: next, agent_mode: own }),
      );
      if (turnRunning) notify("The running reply goes on as it started. The new mode is for your next message.");
      return true;
    } catch (e) {
      notify(`Could not change the mode: ${errorText(e)}`, { tone: "danger" });
      return false;
    }
  };

  const handleStartBuilding = async (note: string) => {
    if (plan && plan.state !== "completed") {
      const [threadId, projectId] = [selectedThreadIdRef.current, selectedProjectIdRef.current];
      try {
        await handleApprovePlan(plan.id, note ? { note } : {});
      } catch (e) {
        if (threadId && projectId) giveBack({ threadId, projectId, content: note }, e, "Could not start the plan");
      }
      return;
    }
    if (await handleModeChange("build")) await handleSend(["Go ahead with the plan.", note].filter(Boolean).join("\n\n"));
  };

  const goal = threadState?.goal;
  const lastPlan = threadState?.active_plan;
  const wentOn = !!lastPlan && timeline.some((item) => item.role === "user" && Date.parse(item.created_at) > Date.parse(lastPlan.updated_at));
  /** The plan, for as long as it is what the conversation is about. */
  const plan = lastPlan && (!wentOn || lastPlan.state === "executing" || (lastPlan.state !== "completed" && mode === "plan")) ? lastPlan : null;

  return {
    planBusy, handleUpdatePlan, handleApprovePlan, handleRevisePlan, handlePlanStepStatus, handleModeChange, handleStartBuilding,
    goal, plan,
  };
}
