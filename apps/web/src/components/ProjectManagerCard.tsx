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
export function ProjectManagerCard({
  projectId,
  inspect,
  onReadout,
}: {
  projectId: string;
  inspect: (id: string) => void;
  onReadout: (value: string) => void;
}) {
  const toggle = useRef<HTMLButtonElement>(null);
  const writing = useRef(false);
  const pending = useRef(false);
  const [stale, setStale] = useState(false);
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
    if (writing.current) {
      pending.current = true;
      return;
    }
    const request = ++ticket.current;
    try {
      const data = await api.projectManager(projectId);
      if (request !== ticket.current) return;
      setStatus(data);
      setStale(false);
      if (!initialized.current || !dirty.current) {
        applyFormFrom(data);
      }
    } catch {
      if (request === ticket.current) {
        setStale(true);
      }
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

  useEffect(() => {
    let reading = false;
    const sync = async () => {
      if (reading || document.hidden || !toggle.current?.getClientRects().length) return;
      reading = true;
      try {
        await load();
      } finally {
        reading = false;
      }
    };
    const timer = window.setInterval(sync, 15_000);
    window.addEventListener("nb-daemon-reconnected", sync);
    document.addEventListener("visibilitychange", sync);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("nb-daemon-reconnected", sync);
      document.removeEventListener("visibilitychange", sync);
    };
  }, [load]);

  const act = async (work: () => Promise<ProjectManagerStatus>, opts?: { message?: string; syncForm?: boolean }) => {
    if (writing.current) return;
    writing.current = true;
    const request = ++ticket.current;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const next = await work();
      if (request !== ticket.current) return;
      setStatus(next);
      setStale(false);
      if (opts?.syncForm) applyFormFrom(next);
      if (opts?.message) setNotice(opts.message);
    } catch (e) {
      if (request === ticket.current) setError(errorText(e));
    } finally {
      writing.current = false;
      if (request === ticket.current) {
        setBusy(false);
        if (pending.current) {
          pending.current = false;
          void load();
        }
      }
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

  const state = stale
    ? "Unavailable"
    : !status
      ? "Loading…"
      : !mgr
        ? "Not set up"
        : !status.thread_active
          ? "Offline"
          : mgr.enabled
            ? "Active"
            : "Paused";

  const badge = status && !stale
    ? [
        state,
        mgr?.model,
        `${status.managed_count} managed`,
        status.unled_count ? `${status.unled_count} unmanaged` : "",
      ].filter(Boolean).join(" · ")
    : state;

  const readout = !status || stale
    ? state
    : `${state} · ${
        status.needs_input_count
          ? `${status.needs_input_count} awaiting input`
          : status.errored_count
            ? `${status.errored_count} failed`
            : `${status.working_count} working`
      }`;

  useEffect(() => {
    onReadout(readout);
  }, [onReadout, readout]);

  const labels: Record<string, string> = {
    approval: "Approval",
    input: "Needs input",
    working: "Working",
    idle: "Idle",
    error: "Error",
  };
  const rank: Record<string, number> = {
    approval: 0,
    input: 1,
    error: 2,
    working: 3,
  };
  const rows = [...(status?.threads ?? [])].sort(
    (a, b) => (rank[a.live_status] ?? 4) - (rank[b.live_status] ?? 4),
  );

  return (
    <div
      className="nb-directions nb-manager"
      data-state={state}
      onKeyDown={e => {
        if (!open || e.key !== "Escape" || e.defaultPrevented || e.nativeEvent.isComposing) return;
        e.preventDefault();
        e.stopPropagation();
        setOpen(false);
        toggle.current?.focus();
      }}
    >
      <button
        ref={toggle}
        className="direction-toggle"
        aria-expanded={open}
        type="button"
        onClick={() => {
          if (!open) void load();
          setOpen(!open);
        }}
      >
        <Bot size={18} aria-hidden />
        <strong>Project manager</strong>
        <span>{badge}</span>
        <ChevronRight size={15} aria-hidden />
      </button>
      {open && (
        <section aria-label="Project manager" aria-busy={busy}>
          {error && <p role="alert">{error}</p>}
          {notice && <p role="status">{notice}</p>}
          {stale && (
            <p role="alert">
              Fleet refresh failed.{" "}
              <button type="button" onClick={() => void load()}>Retry</button>
            </p>
          )}
          <p>
            Coordinate threads against this milestone and the current direction.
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
      {status && !stale && (
        <div className="fleet">
          <h3>
            Thread fleet
            <small>{status.total_threads}</small>
          </h3>
          {!rows.length && <p>No project threads to show.</p>}
          <ul>
            {(open ? rows : rows.slice(0, 3)).map(thread => (
              <li key={thread.id}>
                <button type="button" data-live={thread.live_status} onClick={() => inspect(thread.id)}>
                  <i className="beacon" aria-hidden />
                  <strong>{thread.title || thread.id}</strong>
                  <ArrowUpRight size={14} aria-hidden />
                  <span>
                    <b>{labels[thread.live_status] ?? thread.live_status}</b>
                    <em data-managed={thread.managed}>
                      {thread.managed
                        ? "Managed"
                        : thread.unled
                          ? "Unmanaged"
                          : thread.kind === "master"
                            ? "Master"
                            : "Other lead"}
                    </em>
                    <code>{thread.model || thread.provider_id}</code>
                  </span>
                  {open && thread.live_detail && <small>{thread.live_detail}</small>}
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
