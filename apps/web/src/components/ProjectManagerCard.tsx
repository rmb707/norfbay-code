import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  ArrowUpRight,
  Bot,
  ChevronRight,
  Clock,
  Compass,
  Eye,
  Pause,
  Play,
  Plus,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  Trash2,
  Users,
  Wrench,
} from "lucide-react";
import { api, errorText } from "../api";
import type { ProjectBotPreset, ProjectBotSnapshot, ProjectManagerStatus } from "../types";
import "./ProjectDirections.css";

const CADENCE_OPTIONS: ReadonlyArray<{ value: number; label: string }> = [
  { value: 0, label: "Manual / event-driven" },
  { value: 15, label: "Every 15 min" },
  { value: 30, label: "Every 30 min" },
  { value: 60, label: "Every 1 hour" },
  { value: 180, label: "Every 3 hours" },
  { value: 360, label: "Every 6 hours" },
];

function cadenceTag(minutes: number): string {
  if (!minutes || minutes <= 0) return "Manual";
  if (minutes % 60 === 0) return `${minutes / 60}h`;
  return `${minutes}m`;
}

/** Iconic Terry Batman Beyond crimson emblem inline SVG (zero network calls). */
function BotAvatarIcon({ avatar, size = 15 }: { avatar?: string; size?: number }) {
  if (avatar === "terry") {
    return (
      <svg className="bot-avatar-terry" width={size} height={size} viewBox="0 0 24 24" aria-hidden>
        <path
          fill="currentColor"
          d="M12 7.5 10.6 6 9.5 7.7 4.2 6.3 6.8 9.8 2.5 10.8 7.8 13l2-1.2L12 17.5l2.2-5.7 2 1.2 5.3-2.2-4.3-1 2.6-3.5-5.3 1.4-1.1-1.7z"
        />
      </svg>
    );
  }
  if (avatar === "director") return <Eye size={size} aria-hidden />;
  if (avatar === "sentinel") return <ShieldCheck size={size} aria-hidden />;
  if (avatar === "spark") return <Sparkles size={size} aria-hidden />;
  if (avatar === "ops") return <Wrench size={size} aria-hidden />;
  return <Bot size={size} aria-hidden />;
}

function defaultRouteFor(
  providers: ProjectManagerStatus["available_providers"],
  preferred?: { provider_id?: string; model?: string; role?: string } | null,
): { providerId: string; model: string } {
  const configured = preferred?.provider_id ? providers.find(p => p.id === preferred.provider_id) : undefined;
  const byRole =
    !configured && preferred?.role === "terry"
      ? providers.find(p => p.id === "custom-terry") ?? providers.find(p => p.id === "antigravity")
      : undefined;
  const fallback =
    configured ??
    byRole ??
    providers.find(p => p.id === "antigravity") ??
    providers.find(p => p.id.startsWith("grok")) ??
    providers[0];
  if (!fallback) return { providerId: "", model: "" };
  const preferredModel =
    configured && preferred?.model && fallback.models.includes(preferred.model)
      ? preferred.model
      : fallback.default_model || fallback.models[0] || "";
  return { providerId: fallback.id, model: preferredModel };
}

/** Multi-Bot Project Fleet (Project Manager, Terry, Visual Director, QA, Ops, or custom bots) on any NB Code model. */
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

  // Which bot is selected in the editor ("new" = adding an additional bot, or a bot id, or "" = primary setup).
  const [editingId, setEditingId] = useState<string>("");
  const [botName, setBotName] = useState("Project Manager");
  const [botRole, setBotRole] = useState("manager");
  const [botAvatar, setBotAvatar] = useState("bot");
  const [botMandate, setBotMandate] = useState("");
  const [providerId, setProviderId] = useState("");
  const [model, setModel] = useState("");
  const [cadenceMinutes, setCadenceMinutes] = useState(0);
  const [autoAdopt, setAutoAdopt] = useState(true);

  // Terry-style standing fact quick input
  const [factKey, setFactKey] = useState("");
  const [factValue, setFactValue] = useState("");

  const ticket = useRef(0);
  const initialized = useRef(false);
  const dirty = useRef(false);

  const syncEditorToBot = (data: ProjectManagerStatus, bot: ProjectBotSnapshot | null) => {
    const providers = data.available_providers ?? [];
    if (bot) {
      const route = defaultRouteFor(providers, bot);
      setEditingId(bot.id);
      setBotName(bot.name);
      setBotRole(bot.role);
      setBotAvatar(bot.avatar);
      setBotMandate(bot.mandate);
      setProviderId(route.providerId);
      setModel(route.model);
      setCadenceMinutes(bot.cadence_minutes ?? 0);
      setAutoAdopt(bot.auto_adopt);
    } else {
      const route = defaultRouteFor(providers, data.manager);
      setEditingId("");
      setBotName("Project Manager");
      setBotRole("manager");
      setBotAvatar("bot");
      setBotMandate("");
      setProviderId(route.providerId);
      setModel(route.model);
      setCadenceMinutes(0);
      setAutoAdopt(data.manager ? data.manager.auto_adopt : true);
    }
    initialized.current = true;
    dirty.current = false;
  };

  const applyPreset = (preset: ProjectBotPreset) => {
    const providers = status?.available_providers ?? [];
    const route = defaultRouteFor(providers, { role: preset.role });
    setEditingId("new");
    setBotName(preset.name);
    setBotRole(preset.role);
    setBotAvatar(preset.avatar);
    setBotMandate(preset.mandate);
    setCadenceMinutes(preset.cadence_minutes);
    setAutoAdopt(preset.auto_adopt);
    setProviderId(route.providerId);
    setModel(route.model);
    dirty.current = true;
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
        const list = data.bots ?? [];
        const current = editingId && editingId !== "new" ? list.find(b => b.id === editingId) ?? list[0] ?? null : list[0] ?? null;
        if (editingId !== "new") syncEditorToBot(data, current);
      }
    } catch {
      if (request === ticket.current) setStale(true);
    }
  }, [projectId, editingId]);

  useEffect(() => {
    initialized.current = false;
    dirty.current = false;
    setEditingId("");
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

  const act = async (
    work: () => Promise<ProjectManagerStatus>,
    opts?: { message?: string; selectBotId?: string; syncForm?: boolean },
  ) => {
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
      if (opts?.syncForm) {
        const list = next.bots ?? [];
        const targetId = opts.selectBotId ?? next.bot_id;
        const chosen = (targetId ? list.find(b => b.id === targetId) : null) ?? list[0] ?? null;
        syncEditorToBot(next, chosen);
      }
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

  const bots = status?.bots ?? [];
  const presets = status?.presets ?? [];
  const providers = status?.available_providers ?? [];
  const selectedProvider = providers.find(p => p.id === providerId) ?? providers[0];
  const effectiveProviderId = selectedProvider?.id ?? "";
  const models = selectedProvider?.models ?? [];
  const effectiveModel = models.includes(model) ? model : selectedProvider?.default_model || models[0] || "";
  const mgr = status?.manager ?? null;
  const activeBot = editingId && editingId !== "new" ? bots.find(b => b.id === editingId) ?? bots[0] ?? null : bots[0] ?? null;
  const isAdding = editingId === "new";

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (isAdding) {
      void act(
        () =>
          api.changeProjectManager(projectId, {
            action: "create_bot",
            name: botName.trim() || "Project Bot",
            role: botRole,
            avatar: botAvatar,
            mandate: botMandate.trim(),
            provider_id: effectiveProviderId,
            model: effectiveModel,
            cadence_minutes: cadenceMinutes,
            auto_adopt: autoAdopt,
            enabled: true,
          }),
        { message: `${botName.trim() || "Bot"} added to project.`, syncForm: true },
      );
      return;
    }
    if (activeBot) {
      void act(
        () =>
          api.changeProjectManager(projectId, {
            action: "update_bot",
            bot_id: activeBot.id,
            name: botName.trim() || activeBot.name,
            role: botRole,
            avatar: botAvatar,
            mandate: botMandate.trim(),
            provider_id: effectiveProviderId,
            model: effectiveModel,
            cadence_minutes: cadenceMinutes,
            auto_adopt: autoAdopt,
          }),
        { message: `${botName.trim() || activeBot.name} saved.`, selectBotId: activeBot.id, syncForm: true },
      );
      return;
    }
    void act(
      () =>
        api.changeProjectManager(projectId, {
          action: "configure",
          name: botName.trim() || "Project Manager",
          role: botRole,
          avatar: botAvatar,
          mandate: botMandate.trim(),
          provider_id: effectiveProviderId,
          model: effectiveModel,
          cadence_minutes: cadenceMinutes,
          auto_adopt: autoAdopt,
          enabled: true,
        }),
      { message: "Project bot enabled.", syncForm: true },
    );
  };

  const saveFact = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!activeBot || !factKey.trim() || !factValue.trim()) return;
    const k = factKey.trim();
    const v = factValue.trim();
    void act(
      () => api.changeProjectManager(projectId, { action: "remember", bot_id: activeBot.id, key: k, value: v }),
      { message: `Saved fact "${k}" to ${activeBot.name}.`, selectBotId: activeBot.id, syncForm: false },
    ).then(() => {
      setFactKey("");
      setFactValue("");
    });
  };

  const activeBotCount = status?.active_bot_count ?? (mgr?.enabled && status?.thread_active ? 1 : 0);
  const botCount = status?.bot_count ?? (mgr ? 1 : 0);

  const state = stale
    ? "Unavailable"
    : !status
      ? "Loading…"
      : botCount === 0
        ? "Not set up"
        : activeBotCount > 0
          ? "Active"
          : mgr && !status.thread_active
            ? "Offline"
            : "Paused";

  const badge =
    status && !stale
      ? [
          state,
          botCount > 1 ? `${botCount} bots` : mgr?.model,
          `${status.managed_count} managed`,
          status.unled_count ? `${status.unled_count} unmanaged` : "",
        ]
          .filter(Boolean)
          .join(" · ")
      : state;

  const readout =
    !status || stale
      ? state
      : `${state}${botCount > 1 ? ` · ${botCount} bots` : ""} · ${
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
  const rows = [...(status?.threads ?? [])].sort((a, b) => (rank[a.live_status] ?? 4) - (rank[b.live_status] ?? 4));

  return (
    <div
      className="nb-directions nb-manager"
      data-project-manager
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
        <BotAvatarIcon avatar={bots[0]?.avatar ?? "bot"} size={18} />
        <strong>{botCount > 1 ? "Project bots" : "Project manager"}</strong>
        <span>{badge}</span>
        <ChevronRight size={15} aria-hidden />
      </button>

      {bots.length > 0 && !stale && (
        <div className="bot-roster" aria-label="Assigned project bots">
          {bots.map(bot => (
            <div
              key={bot.id}
              className="bot-row"
              data-bot-id={bot.id}
              data-selected={open && !isAdding && activeBot?.id === bot.id}
              data-mood={bot.mood}
            >
              <button
                type="button"
                className="bot-row-main"
                onClick={() => {
                  if (!open) setOpen(true);
                  if (status) syncEditorToBot(status, bot);
                }}
              >
                <span className="bot-row-avatar" data-avatar={bot.avatar}>
                  <BotAvatarIcon avatar={bot.avatar} size={14} />
                </span>
                <span className="bot-row-body">
                  <strong>
                    {bot.name}
                    <em className="bot-role-tag">{bot.role}</em>
                  </strong>
                  <small>
                    <i className="bot-mood-dot" data-mood={bot.mood} aria-hidden />
                    {bot.enabled ? bot.mood : "paused"} · {bot.model} · {cadenceTag(bot.cadence_minutes)}
                    {bot.managed_count > 0 ? ` · ${bot.managed_count} led` : ""}
                  </small>
                </span>
              </button>
              <div className="bot-row-actions">
                {bot.thread_active && (
                  <>
                    <button
                      type="button"
                      title={`Check in ${bot.name}`}
                      disabled={busy || !bot.enabled}
                      onClick={() =>
                        void act(
                          () => api.changeProjectManager(projectId, { action: "check_in", bot_id: bot.id }),
                          { message: `Check-in sent to ${bot.name}.` },
                        )
                      }
                    >
                      <RefreshCw size={12} aria-hidden />
                    </button>
                    <button
                      type="button"
                      title={`Open ${bot.name} chat`}
                      onClick={() => inspect(bot.thread_id)}
                    >
                      <ArrowUpRight size={13} aria-hidden />
                    </button>
                  </>
                )}
              </div>
            </div>
          ))}
        </div>
      )}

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
          <div className="bot-section-head">
            <p>
              Assign as many independent NB Code bots as this project needs — Manager, Terry, Director, QA, Ops, or custom — on any provider.
            </p>
            <button
              type="button"
              className="bot-add-btn"
              disabled={busy}
              onClick={() => {
                const fallbackPreset: ProjectBotPreset =
                  presets.find(p => p.id === "terry") ?? {
                    id: "terry",
                    name: "Terry",
                    role: "terry",
                    avatar: "terry",
                    cadence_minutes: 60,
                    auto_adopt: false,
                    mandate: "Watch cluster hosts, disk headroom, build health, and bounded quick fixes.",
                  };
                applyPreset(fallbackPreset);
              }}
            >
              <Plus size={13} aria-hidden /> Add bot
            </button>
          </div>

          {status && (
            <div className="direction-meta manager-stats">
              <span className="direction-pill">{botCount} bot{botCount === 1 ? "" : "s"}</span>
              <span className="direction-pill">{status.managed_count} managed</span>
              {status.unled_count > 0 && <span className="direction-pill kind-rules">{status.unled_count} unmanaged</span>}
              {status.working_count > 0 && <span className="direction-pill kind-design">{status.working_count} working</span>}
              {status.needs_input_count > 0 && <span className="direction-pill kind-rules">{status.needs_input_count} needs input</span>}
            </div>
          )}

          {isAdding && presets.length > 0 && (
            <div className="bot-presets" role="group" aria-label="Bot presets">
              {presets.map(preset => (
                <button
                  key={preset.id}
                  type="button"
                  aria-pressed={botRole === preset.role && botName === preset.name}
                  onClick={() => applyPreset(preset)}
                >
                  <BotAvatarIcon avatar={preset.avatar} size={12} />
                  {preset.name}
                </button>
              ))}
            </div>
          )}

          <form onSubmit={submit} className="manager-form">
            <div className="direction-fields manager-route">
              <label>
                Bot name
                <input
                  type="text"
                  name="bot_name"
                  maxLength={60}
                  disabled={busy}
                  value={botName}
                  placeholder="Terry, Visual Director, QA Sentinel…"
                  onChange={e => {
                    dirty.current = true;
                    setBotName(e.target.value);
                  }}
                />
              </label>
              <label>
                Role
                <select
                  name="bot_role"
                  disabled={busy}
                  value={botRole}
                  onChange={e => {
                    dirty.current = true;
                    const r = e.target.value;
                    setBotRole(r);
                    if (r === "terry") setBotAvatar("terry");
                    else if (r === "director") setBotAvatar("director");
                    else if (r === "qa") setBotAvatar("sentinel");
                    else if (r === "scout") setBotAvatar("spark");
                    else if (r === "ops" || r === "builder") setBotAvatar("ops");
                    else setBotAvatar("bot");
                  }}
                >
                  <option value="manager">Manager</option>
                  <option value="terry">Terry (Steward)</option>
                  <option value="director">Visual Director</option>
                  <option value="qa">QA Sentinel</option>
                  <option value="builder">Builder</option>
                  <option value="ops">Build & Release Ops</option>
                  <option value="scout">Research Scout</option>
                  <option value="custom">Custom</option>
                </select>
              </label>
            </div>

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

            <div className="direction-fields manager-route">
              <label>
                <span className="bot-label-inline">
                  <Clock size={12} aria-hidden /> Heartbeat cadence
                </span>
                <select
                  name="cadence_minutes"
                  disabled={busy}
                  value={cadenceMinutes}
                  onChange={e => {
                    dirty.current = true;
                    setCadenceMinutes(Number(e.target.value));
                  }}
                >
                  {CADENCE_OPTIONS.map(opt => (
                    <option key={opt.value} value={opt.value}>{opt.label}</option>
                  ))}
                </select>
              </label>
              <label>
                <span className="bot-label-inline">
                  <Compass size={12} aria-hidden /> Avatar
                </span>
                <select
                  name="bot_avatar"
                  disabled={busy}
                  value={botAvatar}
                  onChange={e => {
                    dirty.current = true;
                    setBotAvatar(e.target.value);
                  }}
                >
                  <option value="bot">Command Bot</option>
                  <option value="terry">Terry (Batman Beyond)</option>
                  <option value="director">Director Eye</option>
                  <option value="sentinel">QA Shield</option>
                  <option value="ops">Ops Wrench</option>
                  <option value="spark">Scout Spark</option>
                </select>
              </label>
            </div>

            <label>
              Standing mandate
              <textarea
                name="mandate"
                rows={2}
                maxLength={1200}
                disabled={busy}
                value={botMandate}
                placeholder="What this bot owns, checks on each heartbeat, and never touches…"
                onChange={e => {
                  dirty.current = true;
                  setBotMandate(e.target.value);
                }}
              />
            </label>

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
                {isAdding ? "Create bot" : activeBot ? "Save bot" : "Enable manager"}
              </button>
              {isAdding && bots.length > 0 && (
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => status && syncEditorToBot(status, bots[0] ?? null)}
                >
                  Cancel
                </button>
              )}
              {!isAdding && activeBot && activeBot.thread_active && (
                <>
                  <button
                    type="button"
                    disabled={busy || !activeBot.enabled}
                    onClick={() =>
                      void act(
                        () => api.changeProjectManager(projectId, { action: "check_in", bot_id: activeBot.id }),
                        { message: `Check-in sent to ${activeBot.name}.` },
                      )
                    }
                  >
                    <RefreshCw size={13} /> Check in now
                  </button>
                  {status && status.unled_count > 0 && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        void act(
                          () => api.changeProjectManager(projectId, { action: "adopt_all", bot_id: activeBot.id }),
                          { message: `${activeBot.name} adopted unmanaged threads.` },
                        )
                      }
                    >
                      <Users size={13} /> Adopt {status.unled_count} thread{status.unled_count === 1 ? "" : "s"}
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() =>
                      void act(
                        () =>
                          api.changeProjectManager(projectId, {
                            action: activeBot.enabled ? "pause" : "resume",
                            bot_id: activeBot.id,
                          }),
                        { selectBotId: activeBot.id, syncForm: true },
                      )
                    }
                  >
                    {activeBot.enabled ? <Pause size={13} /> : <Play size={13} />}
                    {activeBot.enabled ? "Pause" : "Resume"}
                  </button>
                  <button type="button" onClick={() => inspect(activeBot.thread_id)}>
                    Open {activeBot.name} <ArrowUpRight size={13} />
                  </button>
                  {bots.length > 1 && (
                    <button
                      type="button"
                      className="retire"
                      disabled={busy}
                      onClick={() =>
                        void act(
                          () => api.changeProjectManager(projectId, { action: "delete_bot", bot_id: activeBot.id }),
                          { message: `Removed ${activeBot.name} (threads preserved).`, syncForm: true },
                        )
                      }
                    >
                      <Trash2 size={13} /> Remove
                    </button>
                  )}
                </>
              )}
            </div>
          </form>

          {!isAdding && activeBot && (
            <div className="bot-memory-box">
              <h4>
                {activeBot.name} awareness & memory
                <small>{activeBot.facts.length} facts · {activeBot.diary.length} diary</small>
              </h4>
              {activeBot.diary.length > 0 && (
                <ul className="bot-diary">
                  {activeBot.diary.slice(0, 3).map((d, i) => (
                    <li key={i}>
                      <i className="bot-mood-dot" data-mood={d.mood} aria-hidden />
                      <span>{d.content}</span>
                    </li>
                  ))}
                </ul>
              )}
              {activeBot.facts.length > 0 && (
                <ul className="bot-facts">
                  {activeBot.facts.slice(0, 6).map(f => (
                    <li key={f.key}>
                      <strong>{f.key}:</strong> {f.content}
                    </li>
                  ))}
                </ul>
              )}
              <form onSubmit={saveFact} className="bot-fact-form">
                <input
                  type="text"
                  placeholder="Fact key (e.g. gpu_host)"
                  maxLength={80}
                  disabled={busy}
                  value={factKey}
                  onChange={e => setFactKey(e.target.value)}
                />
                <input
                  type="text"
                  placeholder="Value this bot always remembers…"
                  maxLength={500}
                  disabled={busy}
                  value={factValue}
                  onChange={e => setFactValue(e.target.value)}
                />
                <button type="submit" disabled={busy || !factKey.trim() || !factValue.trim()}>
                  Remember
                </button>
              </form>
            </div>
          )}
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
                        ? thread.bot_name && botCount > 1
                          ? `Managed · ${thread.bot_name}`
                          : "Managed"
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
