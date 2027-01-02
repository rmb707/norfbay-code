import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  ArrowUpRight,
  Bot,
  ChevronRight,
  Clock,
  Compass,
  Cpu,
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

type FleetFilter = "all" | "working" | "input" | "unmanaged" | "mine";

function cadenceTag(minutes: number): string {
  if (!minutes || minutes <= 0) return "Manual";
  if (minutes % 60 === 0) return `${minutes / 60}h`;
  return `${minutes}m`;
}

function moodLabel(mood: string, enabled: boolean): string {
  if (!enabled) return "Paused";
  switch (mood) {
    case "working":
      return "On mission";
    case "satisfied":
      return "Verified";
    case "alert":
      return "Needs attention";
    default:
      return "Locked in";
  }
}

function roleDoctrineSummary(role: string): string {
  switch (role) {
    case "terry":
      return "Terry Operator Doctrine: verify every claim with tools, monitor host/disk/build health, ship bounded fixes, keep standing facts current, and report failures bluntly.";
    case "manager":
      return "Fleet Orchestrator Doctrine: inspect live project state first, trigger independent reviews on ready work, assign free slots, enforce pinned directions, and eliminate drift.";
    case "director":
      return "Visual Director Doctrine: enforce pinned Design Directions and reference bars with real before/after visual inspection.";
    case "qa":
      return "QA Sentinel Doctrine: verify finished work through the real user route plus a negative case and file reproducible pass/fail receipts.";
    case "ops":
      return "Build & Release Doctrine: protect green builds, clear disk/worktree blockers safely, and surface broken checks early.";
    case "scout":
      return "Research Scout Doctrine: gather primary-source facts with file/line citations and post reusable notes to the swarm board.";
    default:
      return "Grok-Bot Operating Doctrine: ground truth first, proactive unblock & review, pinned direction enforcement, zero collision, and executive-only reporting.";
  }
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

/** Plug-and-play model selector: never traps Terry on a small local model unless explicitly picked. */
function defaultRouteFor(
  providers: ProjectManagerStatus["available_providers"],
  preferred?: { provider_id?: string; model?: string; role?: string } | null,
): { providerId: string; model: string } {
  const configured = preferred?.provider_id ? providers.find(p => p.id === preferred.provider_id) : undefined;
  const fallback =
    configured ??
    providers.find(p => p.id === "antigravity") ??
    providers.find(p => p.id.startsWith("grok")) ??
    providers.find(p => p.id.startsWith("claude")) ??
    providers.find(p => p.id.startsWith("codex")) ??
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
  onCount,
  layout = "rail",
  selectedBotId,
  onSelectBotId,
  onOpenStudio,
}: {
  projectId: string;
  inspect: (id: string) => void;
  onReadout: (value: string) => void;
  onCount?: (count: number) => void;
  layout?: "rail" | "studio";
  selectedBotId?: string;
  onSelectBotId?: (id: string) => void;
  onOpenStudio?: (botId?: string) => void;
}) {
  const studio = layout === "studio";
  const toggle = useRef<HTMLButtonElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const writing = useRef(false);
  const pending = useRef(false);
  const [stale, setStale] = useState(false);
  const [status, setStatus] = useState<ProjectManagerStatus | null>(null);
  const [open, setOpen] = useState(studio);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  // Which bot is selected in the editor ("new" = adding an additional bot, or a bot id, or "" = primary setup).
  const [editingId, setEditingId] = useState<string>(selectedBotId ?? "");
  const [botName, setBotName] = useState("Project Manager");
  const [botRole, setBotRole] = useState("manager");
  const [botAvatar, setBotAvatar] = useState("bot");
  const [botMandate, setBotMandate] = useState("");
  const [providerId, setProviderId] = useState("");
  const [model, setModel] = useState("");
  const [cadenceMinutes, setCadenceMinutes] = useState(60);
  const [autoAdopt, setAutoAdopt] = useState(true);

  // Terry-style standing fact quick input + studio fleet filter
  const [factKey, setFactKey] = useState("");
  const [factValue, setFactValue] = useState("");
  const [fleetFilter, setFleetFilter] = useState<FleetFilter>("all");

  const ticket = useRef(0);
  const initialized = useRef(false);
  const dirty = useRef(false);
  const editingIdRef = useRef(editingId);
  editingIdRef.current = editingId;
  const selectedBotIdRef = useRef(selectedBotId ?? "");
  selectedBotIdRef.current = selectedBotId ?? "";
  const onSelectBotIdRef = useRef(onSelectBotId);
  onSelectBotIdRef.current = onSelectBotId;

  const syncEditorToBot = useCallback((data: ProjectManagerStatus, bot: ProjectBotSnapshot | null) => {
    const providers = data.available_providers ?? [];
    if (bot) {
      const route = defaultRouteFor(providers, bot);
      editingIdRef.current = bot.id;
      setEditingId(bot.id);
      onSelectBotIdRef.current?.(bot.id);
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
      editingIdRef.current = "";
      setEditingId("");
      setBotName("Project Manager");
      setBotRole("manager");
      setBotAvatar("bot");
      setBotMandate(data.presets?.find(p => p.id === "manager")?.mandate ?? "");
      setProviderId(route.providerId);
      setModel(route.model);
      setCadenceMinutes(60);
      setAutoAdopt(data.manager ? data.manager.auto_adopt : true);
    }
    initialized.current = true;
    dirty.current = false;
  }, []);

  const applyPreset = (preset: ProjectBotPreset, mode: "create" | "mandate" = "create") => {
    const providers = status?.available_providers ?? [];
    if (mode === "mandate") {
      setBotMandate(preset.mandate);
      dirty.current = true;
      return;
    }
    const route = defaultRouteFor(providers, { role: preset.role });
    editingIdRef.current = "new";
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
        const currentEditing = editingIdRef.current;
        if (currentEditing !== "new") {
          const preferredId = currentEditing || selectedBotIdRef.current;
          const current = preferredId ? list.find(b => b.id === preferredId) ?? list[0] ?? null : list[0] ?? null;
          syncEditorToBot(data, current);
        }
      }
    } catch {
      if (request === ticket.current) setStale(true);
    }
  }, [projectId, syncEditorToBot]);

  useEffect(() => {
    initialized.current = false;
    dirty.current = false;
    editingIdRef.current = selectedBotIdRef.current;
    setEditingId(selectedBotIdRef.current);
    setFleetFilter("all");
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
      const visible = studio ? !!rootRef.current?.getClientRects().length : !!toggle.current?.getClientRects().length;
      if (reading || document.hidden || !visible) return;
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
  }, [load, studio]);

  const act = async (
    work: () => Promise<ProjectManagerStatus>,
    opts?: { message?: string; selectBotId?: string; syncForm?: boolean },
  ): Promise<boolean> => {
    if (writing.current) return false;
    writing.current = true;
    const request = ++ticket.current;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const next = await work();
      if (request !== ticket.current) return false;
      setStatus(next);
      setStale(false);
      if (opts?.syncForm) {
        const list = next.bots ?? [];
        const targetId = opts.selectBotId ?? next.bot_id;
        const chosen = (targetId ? list.find(b => b.id === targetId) : null) ?? list[0] ?? null;
        syncEditorToBot(next, chosen);
      }
      if (opts?.message) setNotice(opts.message);
      return true;
    } catch (e) {
      if (request === ticket.current) setError(errorText(e));
      return false;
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

  const startAddingTerry = () => {
    const fallbackPreset: ProjectBotPreset =
      presets.find(p => p.id === "terry") ?? {
        id: "terry",
        name: "Terry",
        role: "terry",
        avatar: "terry",
        cadence_minutes: 60,
        auto_adopt: false,
        mandate:
          "Act like Terry (Batman Beyond autonomous operator) on whatever model is plugged in: verify every claim with real tools, watch cluster hosts, disk headroom, and build health, and ship bounded fixes cleanly.",
      };
    applyPreset(fallbackPreset, "create");
  };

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
    ).then(ok => {
      if (ok) {
        setFactKey("");
        setFactValue("");
      }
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
    if (status && !stale) onCount?.(botCount);
  }, [onReadout, readout, onCount, status, stale, botCount]);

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
  const filteredRows = rows.filter(t => {
    if (fleetFilter === "working") return t.live_status === "working";
    if (fleetFilter === "input") return t.live_status === "input" || t.live_status === "approval" || t.live_status === "error";
    if (fleetFilter === "unmanaged") return t.unled;
    if (fleetFilter === "mine" && activeBot) return t.bot_id === activeBot.id;
    return true;
  });

  const matchingPreset = presets.find(p => p.role === botRole);

  // Reusable Plug-and-Play Bot Editor Form (used cleanly in both rail drawer and full-width Bots Studio).
  const editorForm = (
    <form onSubmit={submit} className="manager-form">
      <div className="bot-doctrine-banner">
        <Cpu size={14} aria-hidden />
        <div>
          <strong>Grok-Bot Operating Doctrine · Plug &amp; Play</strong>
          <p>{roleDoctrineSummary(botRole)}</p>
        </div>
        {matchingPreset && botMandate.trim() !== matchingPreset.mandate.trim() && (
          <button
            type="button"
            className="doctrine-reset"
            disabled={busy}
            onClick={() => applyPreset(matchingPreset, "mandate")}
          >
            Load {matchingPreset.name} mandate
          </button>
        )}
      </div>

      <div className={`direction-fields ${studio ? "studio-route-3" : "manager-route"}`}>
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
            <option value="manager">Manager (Orchestrator)</option>
            <option value="terry">Terry (Batman Beyond Steward)</option>
            <option value="director">Visual Director</option>
            <option value="qa">QA Sentinel</option>
            <option value="builder">Builder</option>
            <option value="ops">Build &amp; Release Ops</option>
            <option value="scout">Research Scout</option>
            <option value="custom">Custom</option>
          </select>
        </label>
        {studio && (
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
        )}
      </div>

      <div className={`direction-fields ${studio ? "studio-route-3" : "manager-route"}`}>
        <label>
          Provider (plug &amp; play)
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
              <option key={p.id} value={p.id}>
                {p.display_name}
              </option>
            ))}
          </select>
        </label>
        <label>
          Model (any model)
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
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
        </label>
        {studio && (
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
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </label>
        )}
      </div>

      {!studio && (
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
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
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
      )}

      <label>
        Standing mandate
        <textarea
          name="mandate"
          rows={studio ? 3 : 2}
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
          <button type="button" disabled={busy} onClick={() => status && syncEditorToBot(status, bots[0] ?? null)}>
            Cancel
          </button>
        )}
        {!studio && !isAdding && activeBot && activeBot.thread_active && (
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
  );

  // Full-width Bots Studio workspace (zero narrow-rail cramping).
  if (studio) {
    return (
      <div ref={rootRef} className="nb-directions nb-manager is-studio" data-project-manager data-layout="studio" data-state={state}>
        <div className="bots-studio-grid" aria-busy={busy}>
          <aside className="bots-studio-roster" aria-label="Project bot roster">
            <header className="bots-roster-head">
              <div>
                <h2>Project Bots</h2>
                <p>
                  {botCount} assigned · {status?.managed_count ?? 0} managed
                  {status && status.unled_count > 0 ? ` · ${status.unled_count} unmanaged` : ""}
                </p>
              </div>
              <button type="button" className="bot-add-btn" disabled={busy} onClick={startAddingTerry}>
                <Plus size={13} aria-hidden /> Add bot
              </button>
            </header>

            {bots.length === 0 ? (
              <div className="bot-empty-roster">
                <p>No bots assigned yet. Enable a Project Manager or deploy Terry on any model to manage this project.</p>
              </div>
            ) : (
              <div className="bot-roster studio-roster-list" aria-label="Assigned project bots">
                {bots.map(bot => (
                  <div
                    key={bot.id}
                    className="bot-row"
                    data-bot-id={bot.id}
                    data-selected={!isAdding && activeBot?.id === bot.id}
                    data-mood={bot.mood}
                  >
                    <button
                      type="button"
                      className="bot-row-main"
                      aria-pressed={!isAdding && activeBot?.id === bot.id}
                      onClick={() => status && syncEditorToBot(status, bot)}
                    >
                      <span className="bot-row-avatar" data-avatar={bot.avatar}>
                        <BotAvatarIcon avatar={bot.avatar} size={16} />
                      </span>
                      <span className="bot-row-body">
                        <strong>
                          {bot.name}
                          <em className="bot-role-tag">{bot.role}</em>
                        </strong>
                        <small>
                          <i className="bot-mood-dot" data-mood={bot.mood} aria-hidden />
                          {moodLabel(bot.mood, bot.enabled)} · {cadenceTag(bot.cadence_minutes)}
                          {bot.managed_count > 0 ? ` · ${bot.managed_count} led` : ""}
                        </small>
                        <code className="bot-model-chip">{bot.model || bot.provider_id}</code>
                      </span>
                    </button>
                    {bot.thread_active && (
                      <div className="bot-row-actions">
                        <button
                          type="button"
                          title={`Check in ${bot.name}`}
                          aria-label={`Check in ${bot.name}`}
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
                          aria-label={`Open ${bot.name} chat`}
                          onClick={() => inspect(bot.thread_id)}
                        >
                          <ArrowUpRight size={13} aria-hidden />
                        </button>
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}

            {presets.length > 0 && (
              <div className="studio-preset-deck">
                <h3>Quick-add presets</h3>
                <div className="bot-presets" role="group" aria-label="Bot presets">
                  {presets.map(preset => (
                    <button
                      key={preset.id}
                      type="button"
                      aria-pressed={isAdding && botRole === preset.role && botName === preset.name}
                      onClick={() => applyPreset(preset, "create")}
                    >
                      <BotAvatarIcon avatar={preset.avatar} size={13} />
                      {preset.name}
                    </button>
                  ))}
                </div>
              </div>
            )}
          </aside>

          <div className="bots-studio-canvas">
            {error && <p role="alert">{error}</p>}
            {notice && <p role="status">{notice}</p>}
            {stale && (
              <p role="alert">
                Fleet refresh failed.{" "}
                <button type="button" onClick={() => void load()}>
                  Retry
                </button>
              </p>
            )}

            <section className="bot-studio-card" aria-label="Selected project bot">
              <header className="bot-studio-hero">
                <div className="bot-studio-identity">
                  <span className="bot-hero-avatar" data-avatar={isAdding ? botAvatar : activeBot?.avatar ?? botAvatar}>
                    <BotAvatarIcon avatar={isAdding ? botAvatar : activeBot?.avatar ?? botAvatar} size={22} />
                  </span>
                  <div>
                    <div className="bot-hero-title">
                      <h3>{isAdding ? `Deploy ${botName || "New Bot"}` : activeBot ? activeBot.name : "Enable Project Manager"}</h3>
                      <span className="bot-role-tag">{isAdding ? botRole : activeBot?.role ?? "manager"}</span>
                      {!isAdding && activeBot && (
                        <span className="bot-mood-pill" data-mood={activeBot.mood}>
                          <i className="bot-mood-dot" data-mood={activeBot.mood} aria-hidden />
                          {moodLabel(activeBot.mood, activeBot.enabled)}
                        </span>
                      )}
                    </div>
                    <p>
                      {isAdding
                        ? "Plug any NB Code provider and model into this bot. Grok-Bot operating instructions are injected automatically on every turn."
                        : activeBot
                          ? `${activeBot.provider_id} / ${activeBot.model} · ${cadenceTag(activeBot.cadence_minutes)} heartbeat · ${activeBot.managed_count} managed thread${activeBot.managed_count === 1 ? "" : "s"}`
                          : "Assign your first independent project orchestrator on any provider and model."}
                    </p>
                  </div>
                </div>

                {!isAdding && activeBot && activeBot.thread_active && (
                  <div className="bot-hero-actions">
                    <button
                      type="button"
                      className="primary"
                      disabled={busy || !activeBot.enabled}
                      onClick={() =>
                        void act(
                          () => api.changeProjectManager(projectId, { action: "check_in", bot_id: activeBot.id }),
                          { message: `Grok-Bot check-in dispatched to ${activeBot.name}.` },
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
                            { message: `${activeBot.name} adopted ${status.unled_count} unmanaged thread${status.unled_count === 1 ? "" : "s"}.` },
                          )
                        }
                      >
                        <Users size={13} /> Adopt {status.unled_count}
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
                      Open chat <ArrowUpRight size={13} />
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
                  </div>
                )}
              </header>

              {editorForm}
            </section>

            {!isAdding && activeBot && (
              <div className="bot-awareness-split">
                <section className="bot-studio-card bot-memory-panel" aria-label="Reflection diary">
                  <h4>
                    Reflection diary
                    <small>{activeBot.diary.length} recent</small>
                  </h4>
                  {activeBot.diary.length === 0 ? (
                    <p>No check-ins recorded yet. Trigger a check-in or schedule a heartbeat cadence.</p>
                  ) : (
                    <ul className="bot-diary">
                      {activeBot.diary.map((d, i) => (
                        <li key={i}>
                          <i className="bot-mood-dot" data-mood={d.mood} aria-hidden />
                          <span>{d.content}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </section>

                <section className="bot-studio-card bot-memory-panel" aria-label="Standing memory facts">
                  <h4>
                    Standing facts ({activeBot.name})
                    <small>{activeBot.facts.length} remembered</small>
                  </h4>
                  {activeBot.facts.length === 0 ? (
                    <p>Add key facts (hosts, rules, repos, targets) that {activeBot.name} receives on every turn.</p>
                  ) : (
                    <ul className="bot-facts">
                      {activeBot.facts.map(f => (
                        <li key={f.key}>
                          <strong>{f.key}:</strong> {f.content}
                        </li>
                      ))}
                    </ul>
                  )}
                  <form onSubmit={saveFact} className="bot-fact-form">
                    <input
                      type="text"
                      name="fact_key"
                      aria-label="Standing fact key"
                      placeholder="Fact key (e.g. gpu_host)"
                      maxLength={80}
                      disabled={busy}
                      value={factKey}
                      onChange={e => setFactKey(e.target.value)}
                    />
                    <input
                      type="text"
                      name="fact_value"
                      aria-label="Standing fact value"
                      placeholder="Value injected on every turn…"
                      maxLength={500}
                      disabled={busy}
                      value={factValue}
                      onChange={e => setFactValue(e.target.value)}
                    />
                    <button type="submit" disabled={busy || !factKey.trim() || !factValue.trim()}>
                      Remember
                    </button>
                  </form>
                </section>
              </div>
            )}

            {status && !stale && (
              <section className="bot-studio-card fleet fleet-studio" aria-label="Project thread fleet">
                <div className="fleet-studio-head">
                  <h3>
                    Project thread fleet
                    <small>{filteredRows.length} of {status.total_threads}</small>
                  </h3>
                  <div className="fleet-filters" role="group" aria-label="Filter project threads">
                    {(
                      [
                        ["all", `All (${rows.length})`],
                        ["working", `Working (${status.working_count})`],
                        ["input", `Attention (${status.needs_input_count + status.errored_count})`],
                        ["unmanaged", `Unmanaged (${status.unled_count})`],
                        ...(activeBot ? ([["mine", `Led by ${activeBot.name} (${activeBot.managed_count})`]] as const) : []),
                      ] as ReadonlyArray<readonly [FleetFilter, string]>
                    ).map(([id, label]) => (
                      <button
                        key={id}
                        type="button"
                        aria-pressed={fleetFilter === id}
                        onClick={() => setFleetFilter(id)}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>

                {!filteredRows.length ? (
                  <p>No project threads match this filter.</p>
                ) : (
                  <ul className="fleet-studio-list">
                    {filteredRows.map(thread => (
                      <li key={thread.id} className="fleet-studio-row" data-thread-id={thread.id}>
                        <button type="button" className="fleet-thread-open" data-live={thread.live_status} onClick={() => inspect(thread.id)}>
                          <i className="beacon" aria-hidden />
                          <strong>{thread.title || thread.id}</strong>
                          <ArrowUpRight size={14} aria-hidden />
                          <span>
                            <b>{labels[thread.live_status] ?? thread.live_status}</b>
                            <em data-managed={thread.managed}>
                              {thread.managed
                                ? thread.bot_name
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
                          {thread.live_detail && <small>{thread.live_detail}</small>}
                        </button>
                        {thread.kind !== "master" && bots.length > 0 && (
                          <div className="fleet-assign-cell">
                            <select
                              aria-label={`Assign ${thread.title || thread.id} to bot`}
                              value={thread.bot_id ?? ""}
                              disabled={busy}
                              onChange={e => {
                                const targetBotId = e.target.value;
                                if (!targetBotId) return;
                                const targetBot = bots.find(b => b.id === targetBotId);
                                void act(
                                  () =>
                                    api.changeProjectManager(projectId, {
                                      action: "assign_thread",
                                      bot_id: targetBotId,
                                      thread_id: thread.id,
                                    }),
                                  { message: `Assigned "${thread.title || thread.id}" to ${targetBot?.name ?? "bot"}.` },
                                );
                              }}
                            >
                              <option value="" disabled>
                                {thread.managed ? "Reassign bot…" : "Assign to bot…"}
                              </option>
                              {bots.map(b => (
                                <option key={b.id} value={b.id}>
                                  {b.name} ({b.role})
                                </option>
                              ))}
                            </select>
                          </div>
                        )}
                      </li>
                    ))}
                  </ul>
                )}
              </section>
            )}
          </div>
        </div>
      </div>
    );
  }

  // Compact Overview rail card (clean & scannable, with 1-click jump to full-width Bots Studio + backwards-compatible inline setup).
  return (
    <div
      ref={rootRef}
      className="nb-directions nb-manager"
      data-project-manager
      data-layout="rail"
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
                aria-pressed={open && !isAdding && activeBot?.id === bot.id}
                onClick={() => {
                  if (onOpenStudio && !open) {
                    onOpenStudio(bot.id);
                    return;
                  }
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
                      aria-label={`Check in ${bot.name}`}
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
                      aria-label={`Open ${bot.name} chat`}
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

      {onOpenStudio && !open && (
        <div className="rail-studio-link">
          <button type="button" onClick={() => onOpenStudio(activeBot?.id)}>
            Open Bots Studio <ArrowUpRight size={13} aria-hidden />
          </button>
        </div>
      )}

      {open && (
        <section aria-label="Project manager" aria-busy={busy}>
          {error && <p role="alert">{error}</p>}
          {notice && <p role="status">{notice}</p>}
          {stale && (
            <p role="alert">
              Fleet refresh failed.{" "}
              <button type="button" onClick={() => void load()}>
                Retry
              </button>
            </p>
          )}
          <div className="bot-section-head">
            <p>Assign independent Grok-Bot / Terry bots on any model, or open the full-width Bots Studio.</p>
            <div className="bot-section-head-actions">
              {onOpenStudio && (
                <button type="button" className="bot-studio-jump" onClick={() => onOpenStudio(activeBot?.id)}>
                  Studio <ArrowUpRight size={12} aria-hidden />
                </button>
              )}
              <button type="button" className="bot-add-btn" disabled={busy} onClick={startAddingTerry}>
                <Plus size={13} aria-hidden /> Add bot
              </button>
            </div>
          </div>

          {status && (
            <div className="direction-meta manager-stats">
              <span className="direction-pill">
                {botCount} bot{botCount === 1 ? "" : "s"}
              </span>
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
                  onClick={() => applyPreset(preset, "create")}
                >
                  <BotAvatarIcon avatar={preset.avatar} size={12} />
                  {preset.name}
                </button>
              ))}
            </div>
          )}

          {editorForm}

          {!isAdding && activeBot && (
            <div className="bot-memory-box">
              <h4>
                {activeBot.name} awareness &amp; memory
                <small>
                  {activeBot.facts.length} facts · {activeBot.diary.length} diary
                </small>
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
                  name="fact_key"
                  aria-label="Standing fact key"
                  placeholder="Fact key (e.g. gpu_host)"
                  maxLength={80}
                  disabled={busy}
                  value={factKey}
                  onChange={e => setFactKey(e.target.value)}
                />
                <input
                  type="text"
                  name="fact_value"
                  aria-label="Standing fact value"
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
