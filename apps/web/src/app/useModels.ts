import { useEffect, useRef } from "react";
import { api } from "../api";
import { threadMachines } from "../machines";
import { loadCrew } from "../crew/crew";
import { reuse } from "../utils/reuse";
import { MODELS_FRESH_MS } from "./shell";
import type { useWorkspaceData } from "./useWorkspaceData";

/** The models of a provider and the computers a thread can work on. */
export function useModels({ setModelsByProvider, setDefaultThreadHost, setClusterDevices }: Pick<ReturnType<typeof useWorkspaceData>, "setModelsByProvider" | "setDefaultThreadHost" | "setClusterDevices">) {
  /** When each provider was last asked for its models. Not kept after an error, so that the next look asks again. */
  const modelsAskedAt = useRef(new Map<string, number>());
  const ensureModels = (pid: string, describe?: string) => {
    const asked = describe ? `${pid} ${describe}` : pid;
    if (!pid || Date.now() - (modelsAskedAt.current.get(asked) ?? 0) < MODELS_FRESH_MS) return;
    modelsAskedAt.current.set(asked, Date.now());
    api
      .providerModels(pid, describe)
      .then((res) => {
        if (res.error) modelsAskedAt.current.delete(asked);
        setModelsByProvider((prev) => (res.error && prev[pid] ? prev : reuse(prev, { ...prev, [pid]: res.models })));
      })
      .catch(() => modelsAskedAt.current.delete(asked));
  };

  const refreshClusterDevices = async () => {
    try {
      const ts = await api.tailscaleStatus(false);
      if (ts.default_thread_host) setDefaultThreadHost(ts.default_thread_host);
      setClusterDevices(threadMachines(ts));
    } catch {
      // keep local Mac fallback
    }
  };

  useEffect(() => {
    void refreshClusterDevices();
    void loadCrew().catch(() => {});
  }, []);

  return { modelsAskedAt, ensureModels };
}
