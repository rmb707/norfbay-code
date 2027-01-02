import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { ArrowUpRight, Bot, ChevronRight, Pause, Play, RefreshCw, Users } from "lucide-react";
import { api, errorText } from "../api";
import type { ProjectManagerStatus } from "../types";
import "./ProjectDirections.css";

function resolveRoute(data: ProjectManagerStatus): { providerId: string; model: string } {
  const providers = data.available_providers ?? [];
  const configured = data.manager ? providers.find(p => p.id === data.manager?.provider_id) : undefined;
  const fallback =
    configured ??
    providers.find(p => p.id.startsWith("grok")) ??
    providers.find(p => p.id === "antigravity") ??
    providers[0];
  if (!fallback) return { providerId: "", model: "" };
  const preferredModel = configured && data.manager?.model && fallback.models.includes(data.manager.model)
    ? data.manager.model
    : fallback.default_model || fallback.models[0] || "";
  return { providerId: fallback.id, model: preferredModel };
}

/** Dedicated Manager Bot (e.g. Grok or Helium) that tracks and coordinates every thread in the project. */
export function ProjectManagerCard({ projectId, inspect }: { projectId: string; inspect: (id: string) => void }) {
  const [status, setStatus] = useState<ProjectManagerStatus | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [providerId, setProviderId] = useState("");
  const [model, setModel] = useState("");
  const [autoAdopt, setAutoAdopt] = useState(true);
  const ticket = useRef(0);
  const initialized = useRef(false);
  const dirty = useRef(false);

  const applyFormFrom = (data: ProjectManagerStatus) => {
    const route = resolveRoute(data);
    setProviderId(route.providerId);
    setModel(route.model);
    setAutoAdopt(data.manager ? data.manager.auto_adopt : true);
    initialized.current = true;
    dirty.current = false;
  };

  const load = useCallback(async () => {
    const request = ++ticket.current;
    try {
      const data = await api.projectManager(projectId);
      if (request !== ticket.current) return;
      setStatus(data);
      setError("");
      if (!initialized.current || !dirty.current) {
        applyFormFrom(data);
      }
    } catch (e) {
      if (request === ticket.current) setError(errorText(e));
    }
  }, [projectId]);

  useEffect(() => {
    initialized.current = false;
    dirty.current = false;
    void load();
    const onUpdated = (e: Event) => {
      const changed = (e as CustomEvent<{ project_id?: string }>).detail?.project_id;
      if (!changed || changed === projectId) void load();
    };
    window.addEventListener("nb-swarm-updated", onUpdated);
    return () => {
      ++ticket.current;
      window.removeEventListener("nb-swarm-updated", onUpdated);
    };
  }, [projectId, load]);

  const act = async (work: () => Promise<ProjectManagerStatus>, opts?: { message?: string; syncForm?: boolean }) => {
    if (busy) return;
    const request = ++ticket.current;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const next = await work();
      if (request !== ticket.current) return;
      setStatus(next);
      if (opts?.syncForm) applyFormFrom(next);
      if (opts?.message) setNotice(opts.message);
    } catch (e) {
      if (request === ticket.current) setError(errorText(e));
    } finally {
      if (request === ticket.current) setBusy(false);
    }
  };

  const providers = status?.available_providers ?? [];
  const selectedProvider = providers.find(p => p.id === providerId) ?? providers[0];
  const effectiveProviderId = selectedProvider?.id ?? "";
  const models = selectedProvider?.models ?? [];
  const effectiveModel = models.includes(model) ? model : selectedProvider?.default_model || models[0] || "";
  const mgr = status?.manager ?? null;

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    void act(
      () => api.changeProjectManager(projectId, {
        action: "configure",
        provider_id: effectiveProviderId,
        model: effectiveModel,
        auto_adopt: autoAdopt,
        enabled: true,
      }),
      { message: "Project manager updated.", syncForm: true },
    );
  };

  const badge = mgr
    ? [
        mgr.enabled ? "Active" : "Paused",
        mgr.model,
        `${status?.managed_count ?? 0} managed`,
        status?.unled_count ? `${status.unled_count} unmanaged` : "",
      ].filter(Boolean).join(" · ")
    : "Assign a bot (e.g. Grok or Helium) to watch all threads";

  return (
    <div className="nb-directions nb-manager">
      <button className="direction-toggle" aria-expanded={open} type="button" onClick={() => setOpen(!open)}>
        <Bot size={16} />
        <strong>Project manager</strong>
        <span>{badge}</span>
        <ChevronRight size={15} />
      </button>
      {open && (
        <section aria-label="Project manager" aria-busy={busy}>
          {error && <p role="alert">{error}</p>}
          {notice && <p role="status">{notice}</p>}
          <p>
            A dedicated manager thread watches every thread in this project, stays grounded in Vision &amp; Tracker and Current Project Direction, and adopts standalone threads so nothing drifts or gets lost.
          </p>
          {status && (
            <div className="direction-meta manager-stats">
              <span className="direction-pill">{status.managed_count} managed</span>
              {status.unled_count > 0 && <span className="direction-pill kind-rules">{status.unled_count} unmanaged</span>}
              {status.working_count > 0 && <span className="direction-pill kind-design">{status.working_count} working</span>}
              {status.needs_input_count > 0 && <span className="direction-pill kind-rules">{status.needs_input_count} needs input</span>}
            </div>
          )}
          <form onSubmit={submit} className="manager-form">
            <div className="direction-fields manager-route">
              <label>
                Provider
                <select
                  name="provider_id"
                  disabled={busy || providers.length === 0}
                  value={effectiveProviderId}
                  onChange={e => {
                    const nextId = e.target.value;
                    dirty.current = true;
                    setProviderId(nextId);
                    const nextProv = providers.find(p => p.id === nextId);
                    setModel(nextProv?.default_model || nextProv?.models[0] || "");
                  }}
                >
                  {providers.map(p => (
                    <option key={p.id} value={p.id}>{p.display_name}</option>
                  ))}
                </select>
              </label>
              <label>
                Model
                <select
                  name="model"
                  disabled={busy || models.length === 0}
                  value={effectiveModel}
                  onChange={e => {
                    dirty.current = true;
                    setModel(e.target.value);
                  }}
                >
                  {models.map(m => (
                    <option key={m} value={m}>{m}</option>
                  ))}
                </select>
              </label>
            </div>
            <label className="direction-pin-check">
              <input
                type="checkbox"
                name="auto_adopt"
                disabled={busy}
                checked={autoAdopt}
                onChange={e => {
                  dirty.current = true;
                  setAutoAdopt(e.target.checked);
                }}
              />
              <span>Auto-adopt standalone and new project threads</span>
            </label>
            <div className="direction-actions">
              <button type="submit" className="save" disabled={busy || !effectiveProviderId || !effectiveModel}>
                {mgr ? "Save manager" : "Enable manager"}
              </button>
              {mgr && status?.thread_active && (
                <>
                  <button
                    type="button"
                    disabled={busy || !mgr.enabled}
                    onClick={() => void act(() => api.changeProjectManager(projectId, { action: "check_in" }), { message: "Check-in sent to manager." })}
                  >
                    <RefreshCw size={13} /> Check in now
                  </button>
                  {status.unled_count > 0 && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void act(() => api.changeProjectManager(projectId, { action: "adopt_all" }), { message: "Adopted unmanaged threads." })}
                    >
                      <Users size={13} /> Adopt {status.unled_count} thread{status.unled_count === 1 ? "" : "s"}
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void act(() => api.changeProjectManager(projectId, { action: mgr.enabled ? "pause" : "resume" }))}
                  >
                    {mgr.enabled ? <Pause size={13} /> : <Play size={13} />}
                    {mgr.enabled ? "Pause" : "Resume"}
                  </button>
                  <button type="button" onClick={() => inspect(mgr.thread_id)}>
                    Open manager <ArrowUpRight size={13} />
                  </button>
                </>
              )}
            </div>
          </form>
        </section>
      )}
    </div>
  );
}
