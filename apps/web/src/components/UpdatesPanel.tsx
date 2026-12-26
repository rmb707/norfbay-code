import { useEffect, useState } from "react";
import { AlertTriangle, ChevronRight, ExternalLink, Loader2, RefreshCw } from "lucide-react";
import { api, errorText } from "../api";
import { installAppUpdate } from "../appUpdate";
import { formatModelLabel } from "../modelLabels";
import { Segmented, SettingsGroup, SettingsRow } from "./SettingsRows";
import { Switch } from "./Switch";
import { badgeLabel, badgeStyle } from "./WhatsNewModal";
import type {
  AppInstallResult,
  CliUpdateExecution,
  FrontierModelOffer,
  UpdatePreferences,
  UpdatesSummaryPayload,
} from "../types";

function lastChecked(iso: string): string {
  if (!iso) return "Not checked yet";
  const minutes = Math.max(0, Math.floor((Date.now() - Date.parse(iso)) / 60_000));
  if (minutes < 1) return "Checked just now";
  if (minutes < 60) return `Checked ${minutes}m ago`;
  if (minutes < 1440) return `Checked ${Math.floor(minutes / 60)}h ago`;
  return `Checked ${Math.floor(minutes / 1440)}d ago`;
}

function fmtCtx(n?: number | null): string {
  if (!n) return "";
  if (n >= 1_000_000) return `${Math.round(n / 100_000) / 10}M`;
  return `${Math.round(n / 1000)}K`;
}

export function UpdatesPanel({
  updates,
  onUpdated,
  onOpenWhatsNew,
  onNotify,
  onCatalogChanged,
}: {
  updates: UpdatesSummaryPayload | null;
  onUpdated: (next: UpdatesSummaryPayload) => void;
  onOpenWhatsNew: (incoming?: boolean) => void;
  onNotify: (msg: string) => void;
  onCatalogChanged?: () => Promise<void>;
}) {
  const [summary, setSummary] = useState<UpdatesSummaryPayload | null>(updates);
  const [checking, setChecking] = useState(false);
  const [updatingCli, setUpdatingCli] = useState<Record<string, boolean>>({});
  const [updatingAll, setUpdatingAll] = useState(false);
  const [applyingModels, setApplyingModels] = useState<Record<string, boolean>>({});
  const [installingApp, setInstallingApp] = useState(false);
  const [installLog, setInstallLog] = useState<AppInstallResult | null>(null);
  const [cliLogs, setCliLogs] = useState<Record<string, CliUpdateExecution>>({});
  const [expandedLog, setExpandedLog] = useState<string | null>(null);
  const [prefsDraft, setPrefsDraft] = useState<UpdatePreferences | null>(
    updates?.preferences ?? null,
  );
  const [savingPrefs, setSavingPrefs] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (updates) {
      setSummary(updates);
      setPrefsDraft(updates.preferences);
    }
  }, [updates]);

  useEffect(() => {
    if (!summary) {
      setChecking(true);
      void api
        .updatesStatus(false)
        .then((res) => {
          setSummary(res);
          setPrefsDraft(res.preferences);
          onUpdated(res);
        })
        .catch((e) => setError(errorText(e)))
        .finally(() => setChecking(false));
    }
  }, []);

  const checkNow = async () => {
    setChecking(true);
    setError("");
    try {
      const fresh = await api.updatesStatus(true);
      setSummary(fresh);
      setPrefsDraft(fresh.preferences);
      onUpdated(fresh);
      const cliCount = fresh.clis.filter((c) => c.update_available).length;
      if (fresh.app.update_available || cliCount > 0 || fresh.model_offers.some((m) => m.is_new)) {
        onNotify(
          `Found ${[
            fresh.app.update_available ? `NB Code ${fresh.app.latest_version}` : "",
            cliCount ? `${cliCount} tool update${cliCount > 1 ? "s" : ""}` : "",
            fresh.model_offers.some((m) => m.is_new) ? "new models" : "",
          ]
            .filter(Boolean)
            .join(" · ")}`,
        );
      } else if (fresh.app.latest_version) {
        onNotify("Everything is up to date");
      }
    } catch (e) {
      setError(errorText(e));
    } finally {
      setChecking(false);
    }
  };

  const runCliUpdate = async (id: string, name: string) => {
    setUpdatingCli((p) => ({ ...p, [id]: true }));
    setError("");
    try {
      const res = await api.runCliUpdate(id);
      if (res.execution) {
        setCliLogs((p) => ({ ...p, [id]: res.execution! }));
        setExpandedLog(id);
      }
      if (res.summary) {
        setSummary(res.summary);
        onUpdated(res.summary);
      }
      if (res.ok) {
        onNotify(
          `${name} updated${
            res.execution?.new_version ? ` → ${res.execution.new_version}` : ""
          }`,
        );
        if (onCatalogChanged) await onCatalogChanged();
      } else {
        setError(res.error || res.execution?.output || `${name} update failed`);
      }
    } catch (e) {
      setError(errorText(e));
    } finally {
      setUpdatingCli((p) => ({ ...p, [id]: false }));
    }
  };

  const runAllCliUpdates = async () => {
    setUpdatingAll(true);
    setError("");
    try {
      const res = await api.runAllCliUpdates();
      const map: Record<string, CliUpdateExecution> = { ...cliLogs };
      for (const ex of res.executions) map[ex.id] = ex;
      setCliLogs(map);
      setSummary(res.summary);
      onUpdated(res.summary);
      const okCount = res.executions.filter((e) => e.ok).length;
      onNotify(`Updated ${okCount} of ${res.executions.length} tools`);
      if (onCatalogChanged) await onCatalogChanged();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setUpdatingAll(false);
    }
  };

  const applyModels = async (targets: Array<{ provider_id: string; model_id: string }>, key: string) => {
    setApplyingModels((p) => ({ ...p, [key]: true }));
    setError("");
    try {
      const res = await api.applyModelOffers(targets);
      setSummary(res.summary);
      onUpdated(res.summary);
      onNotify(`Added ${res.added} model${res.added === 1 ? "" : "s"} to the model picker`);
      if (onCatalogChanged) await onCatalogChanged();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setApplyingModels((p) => ({ ...p, [key]: false }));
    }
  };

  const installApp = async () => {
    setInstallingApp(true);
    setError("");
    try {
      const fresh = await installAppUpdate((started) => {
        setInstallLog(started);
        onNotify(started.message);
      });
      setSummary(fresh);
      onUpdated(fresh);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setInstallingApp(false);
    }
  };

  const savePrefs = async (next: UpdatePreferences) => {
    setSavingPrefs(true);
    setPrefsDraft(next);
    setError("");
    try {
      const res = await api.saveUpdatePreferences(next);
      setSummary(res.summary);
      setPrefsDraft(res.preferences);
      onUpdated(res.summary);
      onNotify("Saved");
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSavingPrefs(false);
    }
  };

  if (!summary) {
    return (
      <div className="flex items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)] px-4 py-5 text-xs text-[var(--fg-muted)]">
        <Loader2 className="h-4 w-4 animate-spin text-[var(--accent)]" />
        <span>Checking for updates…</span>
      </div>
    );
  }

  const outdatedClis = summary.clis.filter((c) => c.installed && c.update_available);
  const prefs = prefsDraft ?? summary.preferences;
  const newModels = summary.model_offers.filter((offer) => offer.is_new);
  const olderModels = summary.model_offers.filter((offer) => !offer.is_new);
  const applyOffers = (offers: FrontierModelOffer[], key: string) =>
    applyModels(offers.map(({ provider_id, model_id }) => ({ provider_id, model_id })), key);

  const offerRow = (offer: FrontierModelOffer) => {
    const key = `${offer.provider_id}::${offer.model_id}`;
    const busy = Boolean(applyingModels[key] || applyingModels["all"]);
    return (
      <div key={key} data-model-offer={key}>
        <SettingsRow
          label={formatModelLabel(offer.model_id, offer.display_name)}
          hint={[offer.provider_name, offer.context_window && `${fmtCtx(offer.context_window)} context`].filter(Boolean).join(" · ")}
        >
          <button type="button" disabled={busy} onClick={() => void applyOffers([offer], key)} className="rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50">
            {busy ? "Adding…" : "Add"}
          </button>
        </SettingsRow>
      </div>
    );
  };

  return (
    <div data-updates-panel="true" className="space-y-6">
      {error && (
        <div
          role="alert"
          className="rounded-xl border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3.5 py-2.5 text-[11.5px] text-[var(--danger)]"
        >
          {error}
        </div>
      )}

      <SettingsGroup>
        {/* Not a SettingsRow: beside two buttons the text would get four words a line on a phone. */}
        <div className="flex min-h-11 flex-wrap items-center gap-x-2 gap-y-1 px-3.5 py-2">
          <div className="min-w-0 flex-[1_1_11rem]">
            <div className="text-[12.5px] font-semibold text-[var(--fg)]">NB Code {summary.app.current_version}</div>
            <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">
              {!summary.checked_at
                ? ""
                : !summary.app.latest_version
                  ? `Latest version unknown${summary.app.error ? `: ${summary.app.error}` : ""} · `
                  : !summary.app.update_available
                    ? "Up to date · "
                    : summary.app.latest_version !== summary.app.current_version
                      ? `${summary.app.latest_version} is available · `
                      : `${summary.app.commits_ahead} change${summary.app.commits_ahead === 1 ? "" : "s"} available · `}
              {lastChecked(summary.checked_at)}
            </div>
          </div>
          <div className="flex items-center gap-2">
            <button type="button" data-open-whats-new="true" onClick={() => onOpenWhatsNew(false)} className="rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50">
              What's new
            </button>
            <button type="button" disabled={checking} data-check-updates-now="true" onClick={() => void checkNow()} className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] px-3 py-1.5 text-[11px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)] disabled:opacity-50">
              <RefreshCw className={`h-3.5 w-3.5 ${checking ? "animate-spin" : ""}`} />
              {checking ? "Checking…" : "Check now"}
            </button>
          </div>
        </div>

        {summary.last_install?.ok === false && (
          <div data-last-install-failed="true" className="flex items-start gap-2 px-3.5 py-2.5 text-[11.5px] leading-relaxed text-[var(--fg)]">
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
            <span className="min-w-0 break-words">The last update did not work. {summary.last_install.message}</span>
          </div>
        )}

        {summary.app.update_available && summary.app.incoming_release && (
          <div className="p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-[12px] font-semibold text-[var(--fg)]">{summary.app.incoming_release.headline}</span>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => onOpenWhatsNew(true)}
                  className="rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                >
                  Read all
                </button>
                {summary.app.can_install ? (
                  <button
                    type="button"
                    data-install-app-update="true"
                    disabled={installingApp}
                    onClick={() => void installApp()}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[11px] font-medium text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50"
                  >
                    {installingApp && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                    {!installingApp ? "Update and restart" : installLog ? "Restarting…" : summary.app.install_mode === "source_rebuild" ? "Building…" : "Downloading…"}
                  </button>
                ) : summary.app.html_url ? (
                  <a
                    href={summary.app.html_url}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-strong)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)]"
                  >
                    Open the download page
                    <ExternalLink className="h-3 w-3" />
                  </a>
                ) : null}
              </div>
            </div>
            <p className="mt-1 text-[11px] leading-relaxed text-[var(--fg-subtle)]">
              {summary.app.status_note ??
                (summary.app.install_mode === "source_rebuild"
                  ? "Building takes a few minutes. Running chats are saved first and go on afterwards."
                  : "Running chats are saved first and go on afterwards.")}
            </p>

            {summary.app.git_dirty && (
              <div className="mt-2.5 flex items-center gap-1.5 rounded-lg border border-[var(--warning)]/35 bg-[var(--warning)]/10 px-2.5 py-1.5 text-[11px] text-[var(--warning)]">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                <span>
                  The local copy has uncommitted changes. Commit them before updating from source.
                </span>
              </div>
            )}

            {summary.app.incoming_release.highlights.length > 0 && (
              <div className="mt-3 grid gap-1.5">
                {summary.app.incoming_release.highlights.slice(0, 4).map((h, i) => (
                  <div key={i} className="flex min-w-0 items-center gap-2 text-[11px]">
                    <span
                      className={`inline-flex shrink-0 rounded border px-1.5 tabular-nums text-[10px] font-semibold ${badgeStyle(
                        h.badge,
                      )}`}
                    >
                      {badgeLabel(h.badge)}
                    </span>
                    <span className="truncate font-medium text-[var(--fg)]">{h.title}</span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {installLog && (
          <pre className="max-h-40 overflow-y-auto bg-[var(--bg)] p-3.5 font-mono text-[10px] text-[var(--fg-muted)]">
            {installLog.message}
            {installLog.log ? `\n\n${installLog.log}` : ""}
          </pre>
        )}

      </SettingsGroup>

      {newModels.length > 0 && (
        <SettingsGroup
          title="New models"
          action={
            <button type="button" disabled={Boolean(applyingModels["all"])} onClick={() => void applyOffers(newModels, "all")} className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[11px] font-medium text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50">
              {applyingModels["all"] ? "Adding…" : `Add ${newModels.length === 1 ? "it" : `all ${newModels.length}`}`}
            </button>
          }
        >
          {newModels.map(offerRow)}
        </SettingsGroup>
      )}

      <SettingsGroup
        title="Command-line tools"
        action={
          outdatedClis.length > 1 && (
            <button type="button" disabled={updatingAll} onClick={() => void runAllCliUpdates()} className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[11px] font-medium text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50">
              {updatingAll ? "Updating…" : `Update all ${outdatedClis.length}`}
            </button>
          )
        }
      >
        {[...summary.clis]
          .sort((a, b) => Number(b.update_available) - Number(a.update_available) || Number(b.installed) - Number(a.installed))
          .map((cli) => {
            const running = Boolean(updatingCli[cli.id] || updatingAll);
            const execLog = cliLogs[cli.id];
            const logOpen = expandedLog === cli.id && Boolean(execLog);
            return (
              <div key={cli.id} data-cli-row={cli.id} className="group/cli">
                <SettingsRow
                  label={<span title={cli.source_label}>{cli.name}</span>}
                  hint={
                    <span className="tabular-nums" title={cli.status_note ?? undefined}>
                      {!cli.installed ? (
                        "Not installed"
                      ) : cli.update_available ? (
                        <>
                          {cli.installed_version} →{" "}
                          <span data-cli-update-badge={cli.id} className="font-medium text-[var(--accent)]">
                            {cli.latest_version ?? "newer version"}
                          </span>
                        </>
                      ) : (
                        `${cli.installed_version ?? "Installed"} · ${cli.latest_version ? "Up to date" : "Latest version unknown"}`
                      )}
                    </span>
                  }
                >
                  {execLog && (
                    <button type="button" aria-expanded={logOpen} onClick={() => setExpandedLog(logOpen ? null : cli.id)} className="rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50">
                      {logOpen ? "Hide log" : "Show log"}
                    </button>
                  )}
                  {cli.installed && cli.can_auto_update && (
                    <button
                      type="button"
                      disabled={running}
                      title={`Runs ${cli.update_command_preview}`}
                      data-cli-update-btn={cli.id}
                      onClick={() => void runCliUpdate(cli.id, cli.name)}
                      className={
                        cli.update_available
                          ? "inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[11px] font-medium text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50"
                          : `rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50 ${running ? "" : "opacity-0 touch:opacity-100 focus-visible:opacity-100 group-hover/cli:opacity-100"}`
                      }
                    >
                      {running ? "Updating…" : cli.update_available ? "Update" : "Reinstall"}
                    </button>
                  )}
                </SettingsRow>
                {logOpen && execLog && (
                  <pre className="max-h-40 overflow-y-auto border-t border-[var(--border)] bg-[var(--bg)] p-3.5 font-mono text-[10.5px] text-[var(--fg-muted)]">
                    {`$ ${execLog.command}\n${execLog.output || "(no output)"}`}
                  </pre>
                )}
              </div>
            );
          })}
      </SettingsGroup>

      <SettingsGroup title="Automatic updates">
        {(
          [
            ["auto_check_enabled", "Check for updates", "NB Code, command-line tools and models"],
            ["auto_add_models", "Add new models", "They appear in the model picker as soon as they're released"],
            ["show_whats_new_popups", "Show what's new after an update", ""],
          ] as const
        ).map(([key, label, hint]) => (
          <SettingsRow key={key} label={label} hint={hint}>
            <Switch label={label} disabled={savingPrefs} value={prefs[key]} onChange={(v) => void savePrefs({ ...prefs, [key]: v })} />
          </SettingsRow>
        ))}
        <SettingsRow label="Check every">
          <Segmented
            label="Check every"
            value={prefs.check_interval_hours}
            options={[1, 6, 12, 24].map((hours) => [hours, `${hours}h`] as const)}
            disabled={savingPrefs}
            onChange={(hours) => void savePrefs({ ...prefs, check_interval_hours: hours })}
          />
        </SettingsRow>
        <SettingsRow label="Release channel">
          <Segmented
            label="Release channel"
            value={prefs.channel}
            options={[["stable", "Stable"], ["beta", "Beta"]]}
            disabled={savingPrefs}
            onChange={(channel) => void savePrefs({ ...prefs, channel })}
          />
        </SettingsRow>
      </SettingsGroup>

      <details className="group/more" open={Boolean(prefs.custom_feed_url) || undefined}>
        <summary className="flex w-fit cursor-pointer list-none items-center gap-1 rounded-md px-1 py-0.5 text-[12px] text-[var(--fg-muted)] hover:text-[var(--fg)]">
          <ChevronRight className="h-3.5 w-3.5 transition-transform group-open/more:rotate-90" />
          Advanced
        </summary>
        <div className="mt-3 space-y-6">
          <SettingsGroup title="Release feed" hint="Where NB Code looks for its own updates. Leave it empty for the usual place.">
            <div className="flex items-center gap-2 p-2">
              <input
                type="url"
                aria-label="Release feed URL"
                value={prefs.custom_feed_url}
                onChange={(e) => setPrefsDraft({ ...prefs, custom_feed_url: e.target.value })}
                placeholder="https://example.com/feed.json"
                className="h-8 min-w-0 flex-1 rounded-lg bg-transparent px-2 font-mono text-[11px] text-[var(--fg)] outline-none placeholder:text-[var(--fg-subtle)] focus:bg-[var(--bg)]"
              />
              <button type="button" disabled={savingPrefs} onClick={() => void savePrefs(prefs)} className="rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50">
                Save
              </button>
            </div>
          </SettingsGroup>
          {olderModels.length > 0 && (
            <SettingsGroup title="Older models" hint="Your tools can run these too. Add one to see it in the model picker.">
              {olderModels.map(offerRow)}
            </SettingsGroup>
          )}
        </div>
      </details>
    </div>
  );
}
