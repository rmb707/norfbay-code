import { api } from "./api";
import type { AppInstallResult, UpdatesSummaryPayload } from "./types";

/**
 * Installs the update and waits until NB Code is back. The page then reloads itself when the new version
 * serves other files (see buildAutoRefresh). If the old version is back instead, the summary says so.
 */
export async function installAppUpdate(
  onStarted: (result: AppInstallResult) => void,
): Promise<UpdatesSummaryPayload> {
  const result = await api.installAppUpdate();
  onStarted(result);
  if (result.restarting) {
    await new Promise((resolve) => window.addEventListener("nb-daemon-reconnected", resolve, { once: true }));
    // The outcome is written down a moment after NB Code answers again.
    await new Promise((resolve) => window.setTimeout(resolve, 2_000));
  }
  const summary = await api.updatesStatus(false);
  if (result.restarting && summary.last_install?.ok === false) throw new Error(summary.last_install.message);
  return summary;
}
