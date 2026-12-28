import { api, errorText } from "../api";
import { openAgents } from "../codingAgents";
import { exceedsWindow } from "../contextWindows";
import { sanitizeModelId } from "../modelLabels";
import type { AutonomyPolicy, SandboxMode } from "../types";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";

/** Changing the model, the permissions and the limits. */
export function useRouteSettings({
  notify, setShowSettings, selectedProjectIdRef, selectedThreadIdRef, sys, editThread, setNextThread, modelsByProvider,
  threadStateRef, editProject, setSys, change, activeThread, turnRunning, effort, providerId, policy, routeProject, model,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setShowSettings"> &
  Pick<ReturnType<typeof useSelection>, "selectedProjectIdRef" | "selectedThreadIdRef"> &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "sys" | "editThread" | "setNextThread" | "modelsByProvider" | "threadStateRef" | "editProject" | "setSys"
  > &
  Pick<ReturnType<typeof useFetching>, "change"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useTimeline>, "turnRunning"> &
  Pick<ReturnType<typeof useRoute>, "effort" | "providerId" | "policy" | "routeProject" | "model">) {
  /** Has an agent answer in what is open. */
  const chooseAgent = (id: string, itsModel: string) => {
    openAgents(null);
    setShowSettings(false);
    if (!selectedProjectIdRef.current) return notify("Open a project, then choose it below the message box.");
    void handleRouteChange(id, itsModel || (sys?.providers.find((p) => p.id === id)?.default_model ?? ""), effort);
  };
  const isAddedAgent = (id: string) => sys?.providers.some((p) => p.id === id && p.driver === "acp_agent");

  const handleContextWindowChange = async (nextCtx: number | null) => {
    const t = activeThread;
    if (!t) return;
    try {
      await change(
        () => editThread(t.id, { context_window_override: nextCtx }),
        () => api.updateThread(t.id, { context_window_override: nextCtx ?? 0 }),
      );
      notify(
        nextCtx
          ? `Context window set to ${nextCtx >= 950_000 ? "1M" : `${Math.round(nextCtx / 1000)}K`}`
          : "Context window reset to model default",
        { tone: "accent" },
      );
    } catch (err) {
      notify(`Could not change the context window: ${errorText(err)}`, { tone: "danger" });
    }
  };

  const handleRouteChange = async (provider_id: string, model: string, effort: string, speed = ""): Promise<boolean> => {
    const [pid, tid] = [selectedProjectIdRef.current, selectedThreadIdRef.current];
    if (!tid) setNextThread((prev) => ({ ...prev, speed, agent_mode: provider_id === providerId ? prev.agent_mode : "" }));
    try {
      if (tid) {
        const route = { provider_id, model, effort, speed };
        const next = modelsByProvider[provider_id]?.find((m) => sanitizeModelId(m.id) === sanitizeModelId(model));
        const tooLarge = exceedsWindow(threadStateRef.current?.thread.context_window_override, next);
        await change(
          () => editThread(tid, { ...route, ...(tooLarge && { context_window_override: null }) }),
          () => api.updateThread(tid, { ...route, ...(tooLarge && { context_window_override: 0 }) }),
        );
      } else if (pid) {
        const defaults = { default_provider: provider_id, default_model: model, default_effort: effort };
        await change(
          () => editProject(pid, defaults),
          () => api.updateProject(pid, { ...defaults, autonomy_policy: policy }),
        );
      }
      return true;
    } catch (e) {
      notify(`Could not change the model: ${errorText(e)}`, { tone: "danger" });
      return false;
    }
  };

  const handlePolicyChange = async (nextPolicy: AutonomyPolicy) => {
    if (!routeProject) return;
    // In a thread the picker shows the thread's model. The project keeps its own default.
    const { id, default_provider, default_model, default_effort } = routeProject;
    try {
      await change(
        () => editProject(id, { autonomy_policy: nextPolicy }),
        () =>
          api.updateProject(id, {
            default_provider,
            default_model,
            default_effort,
            autonomy_policy: nextPolicy,
          }),
      );
    } catch (e) {
      notify(`Could not change what the agent may do: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleProjectSandboxChange = async (nextMode: SandboxMode) => {
    if (!routeProject) return;
    const { id, default_provider, default_model, default_effort, autonomy_policy } = routeProject;
    try {
      await change(
        () => editProject(id, { sandbox_mode: nextMode }),
        () =>
          api.updateProject(id, {
            default_provider,
            default_model,
            default_effort,
            autonomy_policy,
            sandbox_mode: nextMode,
          }),
      );
      if (turnRunning) notify("The running reply goes on as it started. The new sandbox applies to the next command.");
    } catch (e) {
      notify(`Could not change the sandbox: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleSandboxPortsChange = async (ports: number[]) => {
    if (!routeProject) return;
    const { id } = routeProject;
    try {
      await change(
        () => editProject(id, { sandbox_ports: ports }),
        () => api.saveSandboxPorts(id, ports),
      );
    } catch (e) {
      notify(`Could not change the local ports: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleThreadSandboxChange = async (nextMode: SandboxMode | null) => {
    const tid = selectedThreadIdRef.current;
    if (!tid) return;
    try {
      await change(
        () => editThread(tid, { sandbox_mode: nextMode }),
        () => api.updateThread(tid, { sandbox_mode: nextMode ?? "" }),
      );
      if (turnRunning) notify("The running reply goes on as it started. The new sandbox applies to the next command.");
    } catch (e) {
      notify(`Could not change the sandbox of this chat: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleMaxTokensChange = async (pid: string, mid: string, nextTokens: number | null) => {
    const baseGov = sys?.model_governance ?? {
      disabled_models: [],
      disabled_efforts: [],
      frontier_orchestrator_priority: [
        "antigravity",
        "claude-code",
        "codex",
        "muse",
        "cursor",
      ],
      orchestrator_local_subagents: true,
      max_output_tokens_by_model: {},
    };
    const key = `${pid}::${mid}`;
    const nextMap: Record<string, number> = {};
    for (const [k, v] of Object.entries(baseGov.max_output_tokens_by_model ?? {})) {
      if (k.toLowerCase() !== key.toLowerCase() && v > 0) {
        nextMap[k] = v;
      }
    }
    if (nextTokens != null && nextTokens > 0) {
      nextMap[key] = Math.round(nextTokens);
    }
    const nextGov = { ...baseGov, max_output_tokens_by_model: nextMap };
    setSys((prev) => (prev ? { ...prev, model_governance: nextGov } : prev));
    try {
      const saved = await api.saveModelGovernance(nextGov);
      setSys((prev) =>
        prev
          ? {
              ...prev,
              model_governance: saved.model_governance,
              orchestrator_preview:
                saved.orchestrator_preview !== undefined
                  ? saved.orchestrator_preview
                  : prev.orchestrator_preview,
            }
          : prev,
      );
      notify(
        nextTokens && nextTokens > 0
          ? `Output limit for ${mid}: ${nextTokens.toLocaleString()} tokens`
          : `No limit on output tokens for ${mid}`,
      );
    } catch (e) {
      setSys((prev) => (prev ? { ...prev, model_governance: baseGov } : prev));
      notify(`Could not save the token limit: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** The limit on reply length set for a model, if any. */
  const maxOutputTokens = (route = { provider_id: providerId, model }) => {
    const key = `${route.provider_id}::${route.model}`.toLowerCase();
    const limits = Object.entries(sys?.model_governance?.max_output_tokens_by_model ?? {});
    return limits.find(([k, v]) => k.toLowerCase() === key && v > 0)?.[1] ?? null;
  };

  return {
    chooseAgent, isAddedAgent, handleContextWindowChange, handleRouteChange, handlePolicyChange, handleProjectSandboxChange,
    handleSandboxPortsChange, handleThreadSandboxChange, handleMaxTokensChange, maxOutputTokens,
  };
}
