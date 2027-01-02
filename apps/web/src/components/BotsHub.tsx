import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  Activity,
  ArrowRightLeft,
  ArrowUpRight,
  Bell,
  Bot,
  Clock,
  Cpu,
  Eye,
  FileCode2,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Send,
  Shield,
  ShieldCheck,
  Sparkles,
  Trash2,
  Users,
  Wrench,
  X,
} from "lucide-react";
import { api, errorText } from "../api";
import { refreshBots } from "../openBots";
import type { AllBotsSnapshot, BotBrainSnapshot, ProjectBotPreset } from "../types";
import "./BotsHub.css";

type HubTab = "activity" | "brain" | "autonomy" | "fleet";
type BrainFileKey = "soul" | "heartbeat" | "memory";

function AvatarMark({ avatar, size = 16 }: { avatar?: string; size?: number }) {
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

function moodText(mood: string, enabled: boolean): string {
  if (!enabled) return "Paused";
  if (mood === "working") return "On mission";
  if (mood === "satisfied") return "Verified";
  if (mood === "alert") return "Needs attention";
  return "Locked in";
}

function formatWhen(iso: string): string {
  try {
    return new Date(iso).toLocaleString([], { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
  } catch {
    return iso;
  }
}

function pickFrontierDefault(providers: AllBotsSnapshot["available_providers"]) {
  const best =
    providers.find(p => p.id === "antigravity") ??
    providers.find(p => p.id.startsWith("grok")) ??
    providers.find(p => p.id.startsWith("claude")) ??
    providers.find(p => p.id.startsWith("codex")) ??
    providers[0];
  return {
    providerId: best?.id ?? "",
    model: best?.default_model || best?.models[0] || "",
  };
}

/**
 * Top-level NB Code Bots Command Center:
 * Messenger-style coworker roster across all projects, Meta-Muse live Activity Feed,
 * inspectable SOUL.md / HEARTBEAT.md / MEMORY.md brain files, Context Window Shield,
 * Active Focus Failover, Named Routines, Dynamic Self-Reminders, and Bot-to-Bot Handoffs.
 */
export default function BotsHub({
  currentProjectId,
  initialBotId,
  onOpenThread,
  onClose,
}: {
  currentProjectId: string | null;
  initialBotId?: string;
  onOpenThread: (threadId: string) => void;
  onClose: () => void;
}) {
  const [roster, setRoster] = useState<AllBotsSnapshot | null>(null);
  const [scope, setScope] = useState<"all" | "project">("all");
  const [selectedId, setSelectedId] = useState<string>(initialBotId ?? "");
  const [creating, setCreating] = useState(false);
  const [detail, setDetail] = useState<BotBrainSnapshot | null>(null);
  const [tab, setTab] = useState<HubTab>("activity");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  // Direct command & handoff state
  const [commandText, setCommandText] = useState("");
  const [handoffTarget, setHandoffTarget] = useState("");
  const [handoffMsg, setHandoffMsg] = useState("");

  // Brain files editor state
  const [brainFile, setBrainFile] = useState<BrainFileKey>("soul");
  const [brainDraft, setBrainDraft] = useState("");
  const brainDirty = useRef(false);

  // Autonomy & failover settings draft
  const [primaryProvider, setPrimaryProvider] = useState("");
  const [primaryModel, setPrimaryModel] = useState("");
  const [cadence, setCadence] = useState(60);
  const [fallbackProvider, setFallbackProvider] = useState("");
  const [fallbackModel, setFallbackModel] = useState("");
  const [rolloverPct, setRolloverPct] = useState(65);
  const [reactError, setReactError] = useState(true);
  const [reactReview, setReactReview] = useState(true);

  // Add routine / reminder drafts
  const [routineName, setRoutineName] = useState("");
  const [routinePrompt, setRoutinePrompt] = useState("");
  const [routineInterval, setRoutineInterval] = useState(60);
  const [reminderNote, setReminderNote] = useState("");
  const [reminderMins, setReminderMins] = useState(15);

  // Create new bot draft
  const [newProjectId, setNewProjectId] = useState(currentProjectId ?? "");
  const [newName, setNewName] = useState("Terry");
  const [newRole, setNewRole] = useState("terry");
  const [newAvatar, setNewAvatar] = useState("terry");
  const [newProvider, setNewProvider] = useState("");
  const [newModel, setNewModel] = useState("");
  const [newCadence, setNewCadence] = useState(60);
  const [newMandate, setNewMandate] = useState("");

  const selectedRef = useRef(selectedId);
  selectedRef.current = selectedId;
  const brainFileRef = useRef(brainFile);
  brainFileRef.current = brainFile;
  const autonomyDirty = useRef(false);

  const syncDetailState = useCallback((snap: BotBrainSnapshot) => {
    setDetail(snap);
    if (!autonomyDirty.current) {
      setPrimaryProvider(snap.bot.provider_id);
      setPrimaryModel(snap.bot.model);
      setCadence(snap.bot.cadence_minutes);
      setFallbackProvider(snap.settings.fallback_provider_id);
      setFallbackModel(snap.settings.fallback_model);
      setRolloverPct(snap.settings.auto_rollover_percent);
      setReactError(snap.settings.react_on_error);
      setReactReview(snap.settings.react_on_review);
    }
    if (!brainDirty.current) {
      setBrainDraft(snap.brain[brainFileRef.current]);
    }
    setHandoffTarget(prev => (snap.peers.some(p => p.id === prev) ? prev : snap.peers[0]?.id ?? ""));
  }, []);

  const loadRoster = useCallback(async () => {
    try {
      const data = await api.allBots();
      setRoster(data);
      const current = selectedRef.current;
      const stillExists = current && data.bots.some(b => b.id === current);
      if (!stillExists) {
        const preferred =
          (initialBotId ? data.bots.find(b => b.id === initialBotId) : undefined) ??
          (currentProjectId ? data.bots.find(b => b.project_id === currentProjectId && b.role === "terry") : undefined) ??
          (currentProjectId ? data.bots.find(b => b.project_id === currentProjectId) : undefined) ??
          data.bots[0];
        setSelectedId(preferred?.id ?? "");
      }
      if (data.projects.length > 0) {
        setNewProjectId(prev =>
          prev && data.projects.some(p => p.id === prev)
            ? prev
            : currentProjectId && data.projects.some(p => p.id === currentProjectId)
              ? currentProjectId
              : data.projects[0].id,
        );
      }
      if (data.available_providers.length > 0) {
        const route = pickFrontierDefault(data.available_providers);
        setNewProvider(prev => prev || route.providerId);
        setNewModel(prev => prev || route.model);
      }
    } catch (e) {
      setError(errorText(e));
    }
  }, [currentProjectId, initialBotId]);

  useEffect(() => {
    if (initialBotId) {
      setCreating(false);
      setSelectedId(initialBotId);
    }
  }, [initialBotId]);

  const loadDetail = useCallback(
    async (botId: string) => {
      if (!botId) return;
      try {
        const snap = await api.botBrain(botId);
        if (selectedRef.current !== botId) return;
        syncDetailState(snap);
      } catch (e) {
        if (selectedRef.current === botId) setError(errorText(e));
      }
    },
    [syncDetailState],
  );

  useEffect(() => {
    void loadRoster();
    const onUpdated = () => {
      void loadRoster();
      if (selectedRef.current) void loadDetail(selectedRef.current);
    };
    window.addEventListener("nb-swarm-updated", onUpdated);
    window.addEventListener("nb-bots-changed", onUpdated);
    return () => {
      window.removeEventListener("nb-swarm-updated", onUpdated);
      window.removeEventListener("nb-bots-changed", onUpdated);
    };
  }, [loadRoster, loadDetail]);

  useEffect(() => {
    if (!selectedId) {
      setDetail(null);
      return;
    }
    brainDirty.current = false;
    autonomyDirty.current = false;
    setError("");
    setNotice("");
    void loadDetail(selectedId);
  }, [selectedId, loadDetail]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || e.isComposing) return;
      e.preventDefault();
      e.stopPropagation();
      if (creating) setCreating(false);
      else onClose();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [creating, onClose]);

  const runBrainAction = async (work: () => Promise<BotBrainSnapshot>, msg: string, opts?: { clearBrainDirty?: boolean }) => {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const next = await work();
      if (opts?.clearBrainDirty) brainDirty.current = false;
      syncDetailState(next);
      setNotice(msg);
      refreshBots();
      void loadRoster();
      return true;
    } catch (e) {
      setError(errorText(e));
      return false;
    } finally {
      setBusy(false);
    }
  };

  const applyCreatePreset = (preset: ProjectBotPreset) => {
    setNewName(preset.name);
    setNewRole(preset.role);
    setNewAvatar(preset.avatar);
    setNewCadence(preset.cadence_minutes);
    setNewMandate(preset.mandate);
    if (roster?.available_providers.length) {
      const route = pickFrontierDefault(roster.available_providers);
      setNewProvider(route.providerId);
      setNewModel(route.model);
    }
  };

  const startDeploy = () => {
    setCreating(true);
    setError("");
    setNotice("");
    const terryPreset = roster?.presets.find(p => p.id === "terry");
    if (terryPreset) applyCreatePreset(terryPreset);
    if (roster?.projects.length) {
      setNewProjectId(currentProjectId && roster.projects.some(p => p.id === currentProjectId) ? currentProjectId : roster.projects[0].id);
    }
  };

  const submitDeploy = async (e: FormEvent) => {
    e.preventDefault();
    if (!newProjectId || !newProvider || !newModel) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const res = await api.changeProjectManager(newProjectId, {
        action: "create_bot",
        name: newName.trim() || "Terry",
        role: newRole,
        avatar: newAvatar,
        mandate: newMandate.trim(),
        provider_id: newProvider,
        model: newModel,
        cadence_minutes: newCadence,
        auto_adopt: newRole === "manager",
        enabled: true,
      });
      setCreating(false);
      refreshBots();
      await loadRoster();
      if (res.bot_id) {
        setSelectedId(res.bot_id);
        setNotice(`${newName.trim() || "Bot"} deployed and ready.`);
      }
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };

  const visibleBots = (roster?.bots ?? []).filter(b => scope === "all" || !currentProjectId || b.project_id === currentProjectId);
  const providers = detail?.available_providers ?? roster?.available_providers ?? [];
  const primaryProvObj = providers.find(p => p.id === primaryProvider) ?? providers[0];
  const fallbackProvObj = providers.find(p => p.id === fallbackProvider);
  const newProvObj = providers.find(p => p.id === newProvider) ?? providers[0];

  return (
    <div className="nb-bots-hub" data-bots-hub>
      <div className="nb-bots-shell">
      <aside className="nb-bots-roster" aria-label="Bots roster">
        <div className="nb-bots-roster-head">
          <div className="nb-bots-roster-title">
            <AvatarMark avatar="terry" size={18} />
            <div>
              <h1>Bots</h1>
              <small>
                {roster ? `${roster.summary.active} active · ${roster.summary.working} working` : "Loading…"}
              </small>
            </div>
          </div>
          <button type="button" className="nb-bots-btn primary" data-deploy-bot onClick={startDeploy}>
            <Plus size={13} aria-hidden /> Deploy
          </button>
        </div>

        {currentProjectId && (
          <div className="nb-bots-scope" role="group" aria-label="Filter bots by project">
            <button type="button" aria-pressed={scope === "all"} onClick={() => setScope("all")}>
              All projects ({roster?.bots.length ?? 0})
            </button>
            <button type="button" aria-pressed={scope === "project"} onClick={() => setScope("project")}>
              This project
            </button>
          </div>
        )}

        <div className="nb-bots-list">
          {visibleBots.length === 0 ? (
            <p className="text-xs text-[var(--fg-muted)]">No bots deployed yet. Click Deploy to add Terry or a Project Manager.</p>
          ) : (
            visibleBots.map(bot => (
              <button
                key={bot.id}
                type="button"
                className="nb-bot-card"
                data-hub-bot-id={bot.id}
                aria-pressed={!creating && selectedId === bot.id}
                onClick={() => {
                  setCreating(false);
                  setSelectedId(bot.id);
                }}
              >
                <span className="nb-bot-badge" data-avatar={bot.avatar}>
                  <AvatarMark avatar={bot.avatar} size={16} />
                </span>
                <span className="nb-bot-card-body">
                  <span className="nb-bot-card-top">
                    <strong>{bot.name}</strong>
                    <span className="nb-bot-project-tag">{bot.project_title}</span>
                  </span>
                  <span className="nb-bot-card-meta">
                    <i className="nb-bots-mood-dot" data-mood={bot.mood} aria-hidden />
                    {moodText(bot.mood, bot.enabled)} · {bot.model}
                  </span>
                  <span className="nb-bot-ctx-bar">
                    <span>Ctx {bot.context_health.percent}%</span>
                    <span className="nb-bot-ctx-track" aria-hidden>
                      <span
                        className="nb-bot-ctx-fill"
                        data-warn={bot.context_health.percent >= 50}
                        style={{ width: `${Math.max(4, Math.min(100, bot.context_health.percent))}%` }}
                      />
                    </span>
                    <span>{bot.context_health.shield_enabled ? "Shield" : "Off"}</span>
                  </span>
                </span>
              </button>
            ))
          )}
        </div>
      </aside>

      <main className="nb-bots-main" aria-label="Bot workspace">
        {error && <div role="alert" className="nb-bots-alert">{error}</div>}
        {notice && <div role="status" className="nb-bots-notice">{notice}</div>}

        {creating ? (
          <section className="nb-bots-card" aria-label="Deploy a new bot">
            <div className="nb-bots-hero">
              <div className="nb-bots-hero-id">
                <span className="nb-bots-hero-avatar" data-avatar={newAvatar}>
                  <AvatarMark avatar={newAvatar} size={22} />
                </span>
                <div>
                  <h2>Deploy {newName || "New Assistant"}</h2>
                  <p>Plug any frontier or local model into Terry or a specialist bot — Context Window Shield &amp; Grok-Bot Doctrine come built in.</p>
                </div>
              </div>
              <button type="button" className="nb-bots-btn" onClick={() => setCreating(false)}>
                <X size={13} aria-hidden /> Cancel
              </button>
            </div>

            {roster?.presets && (
              <div className="nb-bots-brain-files" role="group" aria-label="Bot presets">
                {roster.presets.map(p => (
                  <button
                    key={p.id}
                    type="button"
                    aria-pressed={newRole === p.role && newName === p.name}
                    onClick={() => applyCreatePreset(p)}
                  >
                    {p.name}
                  </button>
                ))}
              </div>
            )}

            <form onSubmit={submitDeploy} className="nb-bots-grid-form">
              <div className="nb-bots-cols-2">
                <label className="nb-bots-field">
                  Project
                  <select name="new_project" value={newProjectId} onChange={e => setNewProjectId(e.target.value)} disabled={busy}>
                    {(roster?.projects ?? []).map(p => (
                      <option key={p.id} value={p.id}>{p.title}</option>
                    ))}
                  </select>
                </label>
                <label className="nb-bots-field">
                  Assistant name
                  <input name="new_name" value={newName} onChange={e => setNewName(e.target.value)} maxLength={60} disabled={busy} />
                </label>
                <label className="nb-bots-field">
                  Provider (plug &amp; play)
                  <select
                    name="new_provider"
                    value={newProvider}
                    disabled={busy}
                    onChange={e => {
                      setNewProvider(e.target.value);
                      const p = providers.find(x => x.id === e.target.value);
                      setNewModel(p?.default_model || p?.models[0] || "");
                    }}
                  >
                    {providers.map(p => (
                      <option key={p.id} value={p.id}>{p.display_name}</option>
                    ))}
                  </select>
                </label>
                <label className="nb-bots-field">
                  Model (any model)
                  <select name="new_model" value={newModel} onChange={e => setNewModel(e.target.value)} disabled={busy}>
                    {(newProvObj?.models ?? []).map(m => (
                      <option key={m} value={m}>{m}</option>
                    ))}
                  </select>
                </label>
              </div>
              <label className="nb-bots-field">
                Standing mandate
                <textarea rows={3} value={newMandate} onChange={e => setNewMandate(e.target.value)} disabled={busy} />
              </label>
              <div className="nb-bots-hero-actions">
                <button type="submit" className="nb-bots-btn primary" disabled={busy || !newProjectId || !newProvider || !newModel}>
                  Deploy assistant
                </button>
              </div>
            </form>
          </section>
        ) : !detail ? (
          <section className="nb-bots-card">
            <div className="nb-bots-hero">
              <div className="nb-bots-hero-id">
                <span className="nb-bots-hero-avatar" data-avatar="terry">
                  <AvatarMark avatar="terry" size={22} />
                </span>
                <div>
                  <h2>NB Code Bots Command Center</h2>
                  <p>Select an assistant from the left roster or deploy Terry on any model to push your projects forward 24/7.</p>
                </div>
              </div>
              <button type="button" className="nb-bots-btn" onClick={onClose}>
                <X size={13} aria-hidden /> Close
              </button>
            </div>
          </section>
        ) : (
          <>
            <header className="nb-bots-hero">
              <div className="nb-bots-hero-id">
                <span className="nb-bots-hero-avatar" data-avatar={detail.bot.avatar}>
                  <AvatarMark avatar={detail.bot.avatar} size={22} />
                </span>
                <div>
                  <h2>
                    {detail.bot.name}
                    <span className="nb-bots-pill">{detail.bot.project_title}</span>
                    <span className="nb-bots-pill">
                      <i className="nb-bots-mood-dot" data-mood={detail.bot.mood} aria-hidden />
                      {moodText(detail.bot.mood, detail.bot.enabled)}
                    </span>
                    <span className="nb-bots-pill shield" title="Context Window Shield automatically distills MEMORY.md and rolls context before hitting limits">
                      <Shield size={11} aria-hidden />
                      Ctx {detail.context_health.percent}% · {detail.context_health.shield_enabled ? `Shield ${detail.context_health.auto_rollover_percent}%` : "Shield off"}
                    </span>
                  </h2>
                  <p>
                    Brain: <code>{detail.bot.provider_id}/{detail.bot.model}</code>
                    {detail.settings.fallback_model ? (
                      <> · Failover: <code>{detail.settings.fallback_provider_id}/{detail.settings.fallback_model}</code></>
                    ) : null}
                    {" · "}
                    {detail.routines.length} routine{detail.routines.length === 1 ? "" : "s"} · {detail.reminders.length} reminder{detail.reminders.length === 1 ? "" : "s"}
                  </p>
                </div>
              </div>

              <div className="nb-bots-hero-actions">
                <button
                  type="button"
                  className="nb-bots-btn"
                  disabled={busy}
                  data-fresh-context
                  title="Roll context window now while preserving SOUL.md, HEARTBEAT.md & MEMORY.md"
                  onClick={() =>
                    void runBrainAction(
                      () => api.changeBotBrain(detail.bot.id, { action: "rollover_now" }),
                      `Context Shield refreshed ${detail.bot.name} cleanly — brain files preserved.`,
                    )
                  }
                >
                  <RefreshCw size={13} aria-hidden /> Fresh context
                </button>
                <button
                  type="button"
                  className="nb-bots-btn"
                  disabled={busy}
                  onClick={async () => {
                    setBusy(true);
                    setError("");
                    try {
                      await api.changeProjectManager(detail.bot.project_id, {
                        action: detail.bot.enabled ? "pause" : "resume",
                        bot_id: detail.bot.id,
                      });
                      refreshBots();
                      await loadDetail(detail.bot.id);
                      await loadRoster();
                    } catch (e) {
                      setError(errorText(e));
                    } finally {
                      setBusy(false);
                    }
                  }}
                >
                  {detail.bot.enabled ? <Pause size={13} aria-hidden /> : <Play size={13} aria-hidden />}
                  {detail.bot.enabled ? "Pause" : "Resume"}
                </button>
                <button
                  type="button"
                  className="nb-bots-btn primary"
                  onClick={() => {
                    onClose();
                    onOpenThread(detail.bot.thread_id);
                  }}
                >
                  Open live chat <ArrowUpRight size={13} aria-hidden />
                </button>
                <button type="button" className="nb-bots-btn" aria-label="Close Bots Hub" onClick={onClose}>
                  <X size={14} aria-hidden />
                </button>
              </div>
            </header>

            <form
              className="nb-bots-command"
              onSubmit={e => {
                e.preventDefault();
                if (!commandText.trim() || busy) return;
                const text = commandText.trim();
                void runBrainAction(
                  () => api.changeBotBrain(detail.bot.id, { action: "send_prompt", prompt: text }),
                  `Dispatched command to ${detail.bot.name}.`,
                ).then(ok => {
                  if (ok) setCommandText("");
                });
              }}
            >
              <input
                type="text"
                name="bot_command"
                aria-label={`Give ${detail.bot.name} an immediate command`}
                placeholder={`Tell ${detail.bot.name} what to push forward right now…`}
                disabled={busy || !detail.bot.enabled}
                value={commandText}
                onChange={e => setCommandText(e.target.value)}
              />
              <button type="submit" className="nb-bots-btn primary" disabled={busy || !detail.bot.enabled || !commandText.trim()}>
                <Send size={13} aria-hidden /> Run now
              </button>
            </form>

            <nav className="nb-bots-tabs" role="tablist" aria-label="Bot workspace sections">
              <button type="button" role="tab" data-hub-tab="activity" aria-selected={tab === "activity"} onClick={() => setTab("activity")}>
                <Activity size={13} aria-hidden /> Activity &amp; Handoffs ({detail.activity.length})
              </button>
              <button type="button" role="tab" data-hub-tab="brain" aria-selected={tab === "brain"} onClick={() => setTab("brain")}>
                <FileCode2 size={13} aria-hidden /> Brain Files (SOUL / HEARTBEAT / MEMORY)
              </button>
              <button type="button" role="tab" data-hub-tab="autonomy" aria-selected={tab === "autonomy"} onClick={() => setTab("autonomy")}>
                <Cpu size={13} aria-hidden /> Autonomy, Routines &amp; Failover
              </button>
              <button type="button" role="tab" data-hub-tab="fleet" aria-selected={tab === "fleet"} onClick={() => setTab("fleet")}>
                <Users size={13} aria-hidden /> Project Fleet ({detail.threads.length})
              </button>
            </nav>

            {tab === "activity" && (
              <>
                {detail.peers.length > 0 && (
                  <section className="nb-bots-card" aria-label="Bot-to-bot handoff">
                    <h3>
                      <span><ArrowRightLeft size={14} className="inline mr-1.5" aria-hidden />Bot-to-Bot Handoff</span>
                      <small>Wake a peer bot in {detail.bot.project_title}</small>
                    </h3>
                    <form
                      className="nb-bots-handoff-bar"
                      onSubmit={e => {
                        e.preventDefault();
                        if (!handoffTarget || !handoffMsg.trim() || busy) return;
                        const msg = handoffMsg.trim();
                        void runBrainAction(
                          () => api.changeBotBrain(detail.bot.id, { action: "handoff", target_bot_id: handoffTarget, message: msg }),
                          "Handoff sent and logged in both bots' Activity Feeds.",
                        ).then(ok => {
                          if (ok) setHandoffMsg("");
                        });
                      }}
                    >
                      <select
                        name="handoff_target"
                        aria-label="Target peer bot"
                        value={handoffTarget}
                        onChange={e => setHandoffTarget(e.target.value)}
                        disabled={busy}
                      >
                        {detail.peers.map(p => (
                          <option key={p.id} value={p.id}>{p.name} ({p.role})</option>
                        ))}
                      </select>
                      <input
                        type="text"
                        name="handoff_message"
                        aria-label="Handoff message"
                        placeholder="Hand off an infra check, review, or blocker to this peer bot…"
                        value={handoffMsg}
                        onChange={e => setHandoffMsg(e.target.value)}
                        disabled={busy}
                      />
                      <button type="submit" className="nb-bots-btn primary" disabled={busy || !handoffTarget || !handoffMsg.trim()}>
                        Hand off
                      </button>
                    </form>
                  </section>
                )}

                <section className="nb-bots-card" aria-label="Live Activity Feed">
                  <h3>
                    Live Activity Feed
                    <small>Transparent audit trail of check-ins, triggers, rollovers, failovers &amp; handoffs</small>
                  </h3>
                  {detail.activity.length === 0 ? (
                    <p className="text-xs text-[var(--fg-muted)]">No activity logged yet. Send a command, refresh context, or run a routine to populate the live feed.</p>
                  ) : (
                    <ul className="nb-bots-activity">
                      {detail.activity.map((item, idx) => (
                        <li key={`${item.ts}-${idx}`} data-kind={item.kind}>
                          <span className="nb-bots-activity-kind">{item.kind.replace("_", " ")}</span>
                          <div className="nb-bots-activity-body">
                            <strong>{item.title}</strong>
                            {item.detail && <p>{item.detail}</p>}
                            <time dateTime={item.ts}>{formatWhen(item.ts)}</time>
                          </div>
                        </li>
                      ))}
                    </ul>
                  )}
                </section>
              </>
            )}

            {tab === "brain" && (
              <section className="nb-bots-card" aria-label="Persistent Brain Files">
                <h3>
                  File-Backed Brain
                  <small><code>{detail.brain.dir}</code></small>
                </h3>
                <div className="nb-bots-brain-files" role="group" aria-label="Select brain file">
                  {(
                    [
                      ["soul", "SOUL.md"],
                      ["heartbeat", "HEARTBEAT.md"],
                      ["memory", "MEMORY.md"],
                    ] as const
                  ).map(([key, filename]) => (
                    <button
                      key={key}
                      type="button"
                      data-brain-file={key}
                      aria-pressed={brainFile === key}
                      onClick={() => {
                        setBrainFile(key);
                        brainDirty.current = false;
                        setBrainDraft(detail.brain[key]);
                      }}
                    >
                      {filename}
                    </button>
                  ))}
                </div>
                <textarea
                  className="nb-bots-editor"
                  name="brain_content"
                  aria-label={`${brainFile}.md content`}
                  value={brainDraft}
                  disabled={busy}
                  onChange={e => {
                    brainDirty.current = true;
                    setBrainDraft(e.target.value);
                  }}
                />
                <div className="nb-bots-hero-actions">
                  <button
                    type="button"
                    className="nb-bots-btn primary"
                    data-save-brain
                    disabled={busy}
                    onClick={() =>
                      void runBrainAction(
                        () => api.changeBotBrain(detail.bot.id, { action: "save_file", file: brainFile, content: brainDraft }),
                        `Saved ${brainFile.toUpperCase()}.md to disk.`,
                        { clearBrainDirty: true },
                      )
                    }
                  >
                    Save {brainFile.toUpperCase()}.md
                  </button>
                </div>
              </section>
            )}

            {tab === "autonomy" && (
              <>
                <section className="nb-bots-card" aria-label="Plug-and-Play Brain, Context Shield & Active Focus Failover">
                  <h3>
                    Plug-and-Play Brain, Context Shield &amp; Failover
                    <small>Swap any model; never stall on quota or context limits</small>
                  </h3>
                  <form
                    className="nb-bots-grid-form"
                    onSubmit={async e => {
                      e.preventDefault();
                      setBusy(true);
                      setError("");
                      setNotice("");
                      try {
                        await api.changeProjectManager(detail.bot.project_id, {
                          action: "update_bot",
                          bot_id: detail.bot.id,
                          provider_id: primaryProvider,
                          model: primaryModel,
                          cadence_minutes: cadence,
                        });
                        const next = await api.changeBotBrain(detail.bot.id, {
                          action: "save_settings",
                          fallback_provider_id: fallbackProvider,
                          fallback_model: fallbackModel,
                          auto_rollover_percent: rolloverPct,
                          react_on_error: reactError,
                          react_on_review: reactReview,
                        });
                        autonomyDirty.current = false;
                        syncDetailState(next);
                        setNotice("Saved brain route, Context Window Shield, failover & event triggers.");
                        refreshBots();
                        void loadRoster();
                      } catch (err) {
                        setError(errorText(err));
                      } finally {
                        setBusy(false);
                      }
                    }}
                  >
                    <div className="nb-bots-cols-2">
                      <label className="nb-bots-field">
                        Primary provider
                        <select
                          name="primary_provider"
                          value={primaryProvider}
                          disabled={busy}
                          onChange={e => {
                            autonomyDirty.current = true;
                            setPrimaryProvider(e.target.value);
                            const p = providers.find(x => x.id === e.target.value);
                            setPrimaryModel(p?.default_model || p?.models[0] || "");
                          }}
                        >
                          {providers.map(p => (
                            <option key={p.id} value={p.id}>{p.display_name}</option>
                          ))}
                        </select>
                      </label>
                      <label className="nb-bots-field">
                        Primary model
                        <select name="primary_model" value={primaryModel} onChange={e => { autonomyDirty.current = true; setPrimaryModel(e.target.value); }} disabled={busy}>
                          {(primaryProvObj?.models ?? []).map(m => (
                            <option key={m} value={m}>{m}</option>
                          ))}
                        </select>
                      </label>
                      <label className="nb-bots-field">
                        Active Focus failover provider
                        <select
                          name="fallback_provider"
                          value={fallbackProvider}
                          disabled={busy}
                          onChange={e => {
                            autonomyDirty.current = true;
                            setFallbackProvider(e.target.value);
                            const p = providers.find(x => x.id === e.target.value);
                            setFallbackModel(p?.default_model || p?.models[0] || "");
                          }}
                        >
                          <option value="">None (no auto-failover)</option>
                          {providers.map(p => (
                            <option key={p.id} value={p.id}>{p.display_name}</option>
                          ))}
                        </select>
                      </label>
                      <label className="nb-bots-field">
                        Active Focus failover model
                        <select
                          name="fallback_model"
                          value={fallbackModel}
                          disabled={busy || !fallbackProvider}
                          onChange={e => { autonomyDirty.current = true; setFallbackModel(e.target.value); }}
                        >
                          <option value="">Select model…</option>
                          {(fallbackProvObj?.models ?? []).map(m => (
                            <option key={m} value={m}>{m}</option>
                          ))}
                        </select>
                      </label>
                      <label className="nb-bots-field">
                        Context Window Shield
                        <select name="rollover_pct" value={rolloverPct} onChange={e => { autonomyDirty.current = true; setRolloverPct(Number(e.target.value)); }} disabled={busy}>
                          <option value={50}>Auto-rollover at 50% (ultra fresh)</option>
                          <option value={65}>Auto-rollover at 65% (recommended)</option>
                          <option value={80}>Auto-rollover at 80%</option>
                          <option value={0}>Off (manual only)</option>
                        </select>
                      </label>
                      <label className="nb-bots-field">
                        Standing heartbeat cadence
                        <select name="cadence" value={cadence} onChange={e => { autonomyDirty.current = true; setCadence(Number(e.target.value)); }} disabled={busy}>
                          <option value={0}>Manual / routines only</option>
                          <option value={15}>Every 15 min</option>
                          <option value={30}>Every 30 min</option>
                          <option value={60}>Every 1 hour</option>
                          <option value={180}>Every 3 hours</option>
                          <option value={360}>Every 6 hours</option>
                        </select>
                      </label>
                    </div>
                    <label className="nb-bots-check">
                      <input type="checkbox" checked={reactError} onChange={e => { autonomyDirty.current = true; setReactError(e.target.checked); }} disabled={busy} />
                      <span>Auto-wake when a worker thread in {detail.bot.project_title} errors (5m cooldown)</span>
                    </label>
                    <label className="nb-bots-check">
                      <input type="checkbox" checked={reactReview} onChange={e => { autonomyDirty.current = true; setReactReview(e.target.checked); }} disabled={busy} />
                      <span>Proactively dispatch independent review when tasks complete</span>
                    </label>
                    <div className="nb-bots-hero-actions">
                      <button type="submit" className="nb-bots-btn primary" data-save-autonomy disabled={busy}>
                        Save autonomy settings
                      </button>
                    </div>
                  </form>
                </section>

                <section className="nb-bots-card" aria-label="Named Routines">
                  <h3>
                    <span><Clock size={14} className="inline mr-1.5" aria-hidden />Named Routines</span>
                    <small>{detail.routines.length} configured</small>
                  </h3>
                  {detail.routines.length > 0 && (
                    <ul className="nb-bots-item-list">
                      {detail.routines.map(r => (
                        <li key={r.id}>
                          <div>
                            <strong>{r.name}</strong> <span className="nb-bots-pill">every {r.interval_minutes}m</span>
                            <div className="text-xs text-[var(--fg-muted)] mt-0.5">{r.prompt}</div>
                          </div>
                          <div className="nb-bots-hero-actions">
                            <button
                              type="button"
                              className="nb-bots-btn"
                              disabled={busy}
                              onClick={() =>
                                void runBrainAction(
                                  () => api.changeBotBrain(detail.bot.id, { action: "toggle_routine", routine_id: r.id, enabled: !r.enabled }),
                                  `${r.name} ${r.enabled ? "paused" : "enabled"}.`,
                                )
                              }
                            >
                              {r.enabled ? "Pause" : "Enable"}
                            </button>
                            <button
                              type="button"
                              className="nb-bots-btn danger"
                              aria-label={`Delete routine ${r.name}`}
                              disabled={busy}
                              onClick={() =>
                                void runBrainAction(
                                  () => api.changeBotBrain(detail.bot.id, { action: "delete_routine", routine_id: r.id }),
                                  `Deleted routine ${r.name}.`,
                                )
                              }
                            >
                              <Trash2 size={13} aria-hidden />
                            </button>
                          </div>
                        </li>
                      ))}
                    </ul>
                  )}
                  <form
                    className="nb-bots-grid-form"
                    onSubmit={e => {
                      e.preventDefault();
                      if (!routineName.trim() || !routinePrompt.trim() || busy) return;
                      void runBrainAction(
                        () =>
                          api.changeBotBrain(detail.bot.id, {
                            action: "add_routine",
                            name: routineName.trim(),
                            prompt: routinePrompt.trim(),
                            interval_minutes: routineInterval,
                          }),
                        `Added routine "${routineName.trim()}".`,
                      ).then(ok => {
                        if (ok) {
                          setRoutineName("");
                          setRoutinePrompt("");
                        }
                      });
                    }}
                  >
                    <div className="nb-bots-cols-2">
                      <input
                        type="text"
                        name="routine_name"
                        aria-label="Routine name"
                        placeholder="Routine name (e.g. Hourly build & disk audit)"
                        value={routineName}
                        onChange={e => setRoutineName(e.target.value)}
                        disabled={busy}
                      />
                      <select
                        name="routine_interval"
                        aria-label="Routine interval"
                        value={routineInterval}
                        onChange={e => setRoutineInterval(Number(e.target.value))}
                        disabled={busy}
                      >
                        <option value={15}>Every 15 min</option>
                        <option value={30}>Every 30 min</option>
                        <option value={60}>Every 1 hour</option>
                        <option value={180}>Every 3 hours</option>
                        <option value={720}>Every 12 hours</option>
                        <option value={1440}>Daily</option>
                      </select>
                    </div>
                    <input
                      type="text"
                      name="routine_prompt"
                      aria-label="Routine instructions"
                      placeholder="What should this bot check and push forward on each run?"
                      value={routinePrompt}
                      onChange={e => setRoutinePrompt(e.target.value)}
                      disabled={busy}
                    />
                    <div className="nb-bots-hero-actions">
                      <button type="submit" className="nb-bots-btn" data-add-routine disabled={busy || !routineName.trim() || !routinePrompt.trim()}>
                        <Plus size={13} aria-hidden /> Add routine
                      </button>
                    </div>
                  </form>
                </section>

                <section className="nb-bots-card" aria-label="Dynamic Self-Reminders">
                  <h3>
                    <span><Bell size={14} className="inline mr-1.5" aria-hidden />Pending Self-Reminders</span>
                    <small>{detail.reminders.length} queued</small>
                  </h3>
                  {detail.reminders.length > 0 && (
                    <ul className="nb-bots-item-list">
                      {detail.reminders.map(rem => (
                        <li key={rem.id}>
                          <div>
                            <strong>{rem.note}</strong>
                            <div className="text-xs text-[var(--fg-muted)]">Due {formatWhen(rem.due_at)}</div>
                          </div>
                          <button
                            type="button"
                            className="nb-bots-btn danger"
                            disabled={busy}
                            onClick={() =>
                              void runBrainAction(
                                () => api.changeBotBrain(detail.bot.id, { action: "cancel_reminder", reminder_id: rem.id }),
                                "Reminder cancelled.",
                              )
                            }
                          >
                            Cancel
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}
                  <form
                    className="nb-bots-handoff-bar"
                    onSubmit={e => {
                      e.preventDefault();
                      if (!reminderNote.trim() || busy) return;
                      void runBrainAction(
                        () => api.changeBotBrain(detail.bot.id, { action: "add_reminder", note: reminderNote.trim(), in_minutes: reminderMins }),
                        `Scheduled wake-up reminder in ${reminderMins}m.`,
                      ).then(ok => {
                        if (ok) setReminderNote("");
                      });
                    }}
                  >
                    <select
                      name="reminder_minutes"
                      aria-label="Reminder delay"
                      value={reminderMins}
                      onChange={e => setReminderMins(Number(e.target.value))}
                      disabled={busy}
                    >
                      <option value={5}>In 5 min</option>
                      <option value={15}>In 15 min</option>
                      <option value={30}>In 30 min</option>
                      <option value={60}>In 1 hour</option>
                      <option value={180}>In 3 hours</option>
                    </select>
                    <input
                      type="text"
                      name="reminder_note"
                      aria-label="Reminder note"
                      placeholder="Wake up and check…"
                      value={reminderNote}
                      onChange={e => setReminderNote(e.target.value)}
                      disabled={busy}
                    />
                    <button type="submit" className="nb-bots-btn" data-add-reminder disabled={busy || !reminderNote.trim()}>
                      Remind
                    </button>
                  </form>
                </section>
              </>
            )}

            {tab === "fleet" && (
              <section className="nb-bots-card" aria-label="Project threads managed by bots">
                <h3>
                  {detail.bot.project_title} Thread Fleet
                  <small>{detail.threads.length} threads</small>
                </h3>
                {detail.threads.length === 0 ? (
                  <p className="text-xs text-[var(--fg-muted)]">No project threads yet.</p>
                ) : (
                  <ul className="nb-bots-item-list">
                    {detail.threads.map(t => (
                      <li key={t.id}>
                        <button
                          type="button"
                          className="text-left bg-transparent border-0 text-[var(--fg)] cursor-pointer p-0"
                          onClick={() => {
                            onClose();
                            onOpenThread(t.id);
                          }}
                        >
                          <strong className="text-sm">{t.title || t.id}</strong>
                          <div className="text-xs text-[var(--fg-muted)]">
                            {t.live_status} · {t.bot_name ? `Managed by ${t.bot_name}` : t.kind === "master" ? "Master" : "Unmanaged"} · {t.model}
                          </div>
                        </button>
                        {t.kind !== "master" && (
                          <button
                            type="button"
                            className="nb-bots-btn"
                            disabled={busy || t.bot_id === detail.bot.id}
                            onClick={async () => {
                              setBusy(true);
                              try {
                                await api.changeProjectManager(detail.bot.project_id, {
                                  action: "assign_thread",
                                  bot_id: detail.bot.id,
                                  thread_id: t.id,
                                });
                                setNotice(`Assigned "${t.title || t.id}" to ${detail.bot.name}.`);
                                await loadDetail(detail.bot.id);
                                await loadRoster();
                              } catch (err) {
                                setError(errorText(err));
                              } finally {
                                setBusy(false);
                              }
                            }}
                          >
                            {t.bot_id === detail.bot.id ? "Assigned here" : `Assign to ${detail.bot.name}`}
                          </button>
                        )}
                      </li>
                    ))}
                  </ul>
                )}
              </section>
            )}
          </>
        )}
      </main>
      </div>
    </div>
  );
}
