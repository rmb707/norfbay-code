import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../api";
import { usageApi, type Plans } from "./usage";

const REFRESH_MS = 30_000;

/** What every provider has left, read again while it is looked at. `refresh` asks them all anew, which can take a while. */
export function usePlans() {
  const [state, setState] = useState<{ data: Plans | null; error: string }>({ data: null, error: "" });
  const [refreshing, setRefreshing] = useState(false);
  const gone = useRef<AbortController>(null);
  const latest = useRef(0);
  const busy = useRef(false);

  const read = useCallback(async (anew: boolean) => {
    const turn = ++latest.current;
    const signal = gone.current?.signal;
    try {
      const data = await usageApi.plans(signal, anew);
      // A slow answer never replaces a newer one.
      if (turn === latest.current) setState({ data, error: "" });
    } catch (e) {
      if (!signal?.aborted && turn === latest.current) setState((old) => ({ data: old.data, error: errorText(e) }));
    }
  }, []);

  useEffect(() => {
    gone.current = new AbortController();
    void read(false);
    const timer = window.setInterval(() => document.visibilityState === "visible" && !busy.current && void read(false), REFRESH_MS);
    return () => {
      gone.current?.abort();
      window.clearInterval(timer);
    };
  }, [read]);

  const refresh = useCallback(async () => {
    if (busy.current) return;
    busy.current = true;
    setRefreshing(true);
    await read(true);
    busy.current = false;
    setRefreshing(false);
  }, [read]);

  /** The server answered, but could not ask everyone. */
  const failed = state.data?.error ? `Some accounts could not be asked: ${state.data.error}.` : "";
  return { data: state.data, error: state.error || failed, refreshing, refresh };
}

/** The newest reading there is, which says how old the page is. */
export function asOf({ plans, observed_at }: Plans): string {
  const read = plans.flatMap((plan) => (plan.observed_at ? [plan.observed_at] : [])).sort();
  return new Date(read.at(-1) ?? observed_at).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}
