import { useEffect, useState } from "react";
import { api } from "./api";
import type { AllBotsSnapshot } from "./types";

export type BotsTarget = { botId?: string; projectId?: string };

export const openBots = (target: BotsTarget = {}) => {
  window.dispatchEvent(new CustomEvent<BotsTarget>("nb-open-bots", { detail: target }));
};

export const closeBots = () => {
  window.dispatchEvent(new Event("nb-close-bots"));
};

export const refreshBots = () => {
  window.dispatchEvent(new Event("nb-bots-changed"));
};

/** Compact polling hook for the top-level Sidebar Bots button badge. */
export function useBotsSummary() {
  const [summary, setSummary] = useState<AllBotsSnapshot["summary"]>({
    total: 0,
    active: 0,
    working: 0,
    errored: 0,
    routines_count: 0,
    pending_reminders: 0,
  });

  useEffect(() => {
    let request: AbortController | undefined;
    let timer = 0;

    async function read() {
      window.clearTimeout(timer);
      request?.abort();
      if (document.hidden) return;
      const next = (request = new AbortController());
      let delay = 20_000;
      try {
        const res = await api.allBots(next.signal);
        if (next.signal.aborted) return;
        if (res.summary.working > 0) delay = 5_000;
        setSummary(prev => (JSON.stringify(prev) === JSON.stringify(res.summary) ? prev : res.summary));
      } catch {
        // Keep last known summary on transient reconnect.
      } finally {
        if (!next.signal.aborted) timer = window.setTimeout(read, delay);
      }
    }

    let debounce = 0;
    const onChanged = () => {
      window.clearTimeout(debounce);
      debounce = window.setTimeout(() => void read(), 400);
    };

    void read();
    window.addEventListener("nb-bots-changed", onChanged);
    window.addEventListener("nb-swarm-updated", onChanged);
    document.addEventListener("visibilitychange", onChanged);
    return () => {
      request?.abort();
      window.clearTimeout(timer);
      window.clearTimeout(debounce);
      window.removeEventListener("nb-bots-changed", onChanged);
      window.removeEventListener("nb-swarm-updated", onChanged);
      document.removeEventListener("visibilitychange", onChanged);
    };
  }, []);

  return summary;
}
