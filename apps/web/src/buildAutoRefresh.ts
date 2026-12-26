const REFRESH_SHA_KEY = "nb-code-auto-refresh-sha";
const HEALTH_POLL_INTERVAL_MS = 20_000;

interface HealthBuildInfo {
  web_dist_sha?: string | null;
  frontend_backend_matched?: boolean | null;
}

/** Whether the page that is served now loads the same program as this window. */
async function servesThisWindow(): Promise<boolean> {
  const own = document.querySelector('script[type="module"][src]')?.getAttribute("src");
  const page = await (await fetch("/", { cache: "no-store" })).text();
  return !own || page.includes(own);
}

/**
 * Watches `/api/health` on WS reconnect, window focus, visibility restore, and
 * a quiet 20s poll. When a hot-swap lands a new matched frontend bundle, the
 * current window refreshes itself automatically while preserving drafts and
 * the active thread from localStorage.
 */
export function installBuildAutoRefresh(
  onRefreshing: () => void,
): () => void {
  let active = true;
  let windowSha = "";
  let checking = false;
  let scheduled = false;
  let reloadTimer: number | null = null;

  const check = async () => {
    if (!active || checking || scheduled) return;
    checking = true;
    try {
      const resp = await fetch("/api/health", { cache: "no-store" });
      if (!resp.ok) return;
      const health = (await resp.json()) as HealthBuildInfo;
      const servedSha = (health.web_dist_sha || "").trim();
      if (!servedSha || health.frontend_backend_matched !== true) return;
      if (!windowSha) {
        // The first answer can come from a newer NB Code than the one that served this window.
        if (await servesThisWindow()) windowSha = servedSha;
      }
      if (servedSha === windowSha) return;
      // Once for each build: if reloading did not help, doing it again would not either.
      if (window.sessionStorage.getItem(REFRESH_SHA_KEY) === servedSha) return;
      window.sessionStorage.setItem(REFRESH_SHA_KEY, servedSha);

      scheduled = true;
      onRefreshing();
      reloadTimer = window.setTimeout(() => {
        if (active) {
          window.location.reload();
        }
      }, 650);
    } catch {
      // Daemon briefly unreachable during swap; next reconnect/poll retries cleanly
    } finally {
      checking = false;
    }
  };

  void check();
  const intervalId = window.setInterval(() => {
    void check();
  }, HEALTH_POLL_INTERVAL_MS);

  const onReconnect = () => {
    void check();
  };
  const onFocus = () => {
    void check();
  };
  const onVisibility = () => {
    if (document.visibilityState === "visible") {
      void check();
    }
  };

  window.addEventListener("nb-daemon-reconnected", onReconnect);
  window.addEventListener("focus", onFocus);
  document.addEventListener("visibilitychange", onVisibility);

  return () => {
    active = false;
    window.clearInterval(intervalId);
    if (reloadTimer !== null) {
      window.clearTimeout(reloadTimer);
    }
    window.removeEventListener("nb-daemon-reconnected", onReconnect);
    window.removeEventListener("focus", onFocus);
    document.removeEventListener("visibilitychange", onVisibility);
  };
}
