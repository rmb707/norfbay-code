import { useState } from "react";
import {
  AlertTriangle,
  ArrowUpRight,
  Check,
  CheckCircle2,
  FileCode2,
  GitBranch,
  Lock,
  Plus,
  RefreshCw,
  Send,
  Settings2,
  Users,
  X,
} from "lucide-react";
import { api, errorText } from "../api";
import type { TeamEvent, TeamProjectState } from "../types";
import { LineCounts } from "./LineCounts";
import { Tooltip } from "./Tooltip";

function formatRemainingMinutes(iso: string): string {
  const diffMs = new Date(iso).getTime() - Date.now();
  if (!Number.isFinite(diffMs) || diffMs <= 0) return "ending";
  return `${Math.ceil(diffMs / 60_000)} min left`;
}

/** Why a teammate's work may clash with yours. */
const OVERLAP: Record<string, string> = {
  direct_file: "Same file",
  symbol_overlap: "Same function",
  blast_radius_1hop: "A file that depends on it",
};

/** Teammates' computers send these names. */
// The names that are saved and sent. Versions before 0.14 said "Local Glimmer".
const ENGINE: Record<string, string> = { "Own Frontier Seat": "Cloud model", "Local Glimmer": "Local model" };

const FIELD =
  "h-8 w-full min-w-0 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 text-[11.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none";

function formatAge(iso: string): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - new Date(iso).getTime()) / 1000));
  if (diffSec < 60) return "just now";
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)}m ago`;
  if (diffSec < 86_400) return `${Math.floor(diffSec / 3600)}h ago`;
  return `${Math.floor(diffSec / 86_400)}d ago`;
}

function initials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
}

export function TeamPanel({
  projectId,
  teamState,
  onRefresh,
  onPullIntoComposer,
  onOpenTeamSettings,
  onNotify,
}: {
  projectId: string;
  teamState: TeamProjectState | null;
  onRefresh: () => Promise<void> | void;
  onPullIntoComposer: (draftText: string) => void;
  onOpenTeamSettings: () => void;
  onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void;
}) {
  const [syncing, setSyncing] = useState(false);
  const [showClaimForm, setShowClaimForm] = useState(false);
  const [claimFiles, setClaimFiles] = useState("");
  const [claimSymbols, setClaimSymbols] = useState("");
  const [claimIntent, setClaimIntent] = useState("");
  const [claiming, setClaiming] = useState(false);

  const [handoffSummary, setHandoffSummary] = useState("");
  const [handoffTarget, setHandoffTarget] = useState("");
  const [handoffKind, setHandoffKind] = useState<"handoff" | "note">("handoff");
  const [posting, setPosting] = useState(false);

  const fail = (what: string, err: unknown) => onNotify(`${what}: ${errorText(err)}`, { tone: "danger" });

  const handleSync = async () => {
    setSyncing(true);
    try {
      const res = await api.syncTeamMesh();
      await onRefresh();
      onNotify(
        res.peers_probed === 0
          ? "None of your teammates' computers is online"
          : `${res.peers_synced} of ${res.peers_probed} ${res.peers_probed === 1 ? "computer" : "computers"} answered`,
      );
    } catch (err) {
      fail("Your teammates could not be reached", err);
    } finally {
      setSyncing(false);
    }
  };

  const handleCreateLease = async () => {
    const filePaths = claimFiles
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    const symbols = claimSymbols
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    if (filePaths.length === 0 && symbols.length === 0) return;
    setClaiming(true);
    try {
      await api.createTeamLease(projectId, {
        file_paths: filePaths,
        symbols,
        intent: claimIntent.trim() || `Working on ${filePaths.join(", ") || symbols.join(", ")}`,
      });
      setClaimFiles("");
      setClaimSymbols("");
      setClaimIntent("");
      setShowClaimForm(false);
      await onRefresh();
      onNotify("Your teammates' agents now see that you are working on it", { tone: "success" });
    } catch (err) {
      fail("It could not be reserved", err);
    } finally {
      setClaiming(false);
    }
  };

  const handleReleaseLease = async (leaseId: string) => {
    try {
      await api.releaseTeamLease(leaseId);
      await onRefresh();
    } catch (err) {
      fail("It is still reserved", err);
    }
  };

  const handlePostHandoff = async () => {
    if (!handoffSummary.trim()) return;
    setPosting(true);
    try {
      await api.postTeamHandoff(projectId, {
        kind: handoffKind,
        summary: handoffSummary.trim(),
        target_member: handoffTarget.trim() || undefined,
      });
      setHandoffSummary("");
      setHandoffTarget("");
      await onRefresh();
      onNotify(handoffKind === "handoff" ? "Handoff sent" : "Note sent", { tone: "success" });
    } catch (err) {
      fail("It was not sent", err);
    } finally {
      setPosting(false);
    }
  };

  const handlePullEvent = async (ev: TeamEvent) => {
    const filesLine = ev.files_changed.length ? `\nFiles touched: ${ev.files_changed.join(", ")}` : "";
    const shaLine = ev.commit_sha ? ` @ \`${ev.commit_sha}\`` : "";
    const prompt = `Reviewing teammate @${ev.member_name}'s ${ev.kind} on branch \`${ev.branch}\`${shaLine}:\n> ${ev.summary}${filesLine}\n\nPlease check our current workspace against this update (without clobbering any active peer claims) and outline the cleanest next step.`;
    onPullIntoComposer(prompt);
    if (!ev.is_local && !ev.acknowledged) {
      try {
        await api.ackTeamEvent(ev.id);
        await onRefresh();
      } catch {
        // It stays marked as new. The text is in the message box, which is what counts.
      }
    }
  };

  const handleAck = async (eventId: string) => {
    try {
      await api.ackTeamEvent(eventId);
      await onRefresh();
    } catch (err) {
      fail("It could not be marked as read", err);
    }
  };

  if (!teamState) return <div role="status" className="py-8 text-center text-[12px] text-[var(--fg-subtle)]">Loading your team…</div>;

  const remotePeers = teamState.presence.filter((p) => !p.is_local);
  const localPresence = teamState.presence.find((p) => p.is_local);
  const remoteLeases = teamState.leases.filter((l) => !l.is_local);
  const localLeases = teamState.leases.filter((l) => l.is_local);
  const events = teamState.events;
  const collisions = teamState.active_collisions;

  return (
    <div data-team-panel="true" className="space-y-3">
      <div className="nb-inspector-well rounded-[16px] p-3">
        <div className="flex items-center justify-between gap-2">
          <div className="min-w-0">
            <div className="flex items-center gap-1.5 text-[12px] font-semibold tracking-[-0.01em] text-[var(--fg)]">
              <Users className="size-3.5 text-[var(--accent)]" />
              <span>Team</span>
            </div>
            <div className="mt-0.5 truncate font-mono text-[10.5px] text-[var(--fg-subtle)]">{teamState.repo_slug}</div>
          </div>
          <div className="flex items-center gap-1">
            <Tooltip label="Check now" hint="Asks your teammates' computers for news" side="bottom">
              <button type="button" data-team-sync-btn="true" disabled={syncing} onClick={() => void handleSync()} className="nb-tool-btn">
                <RefreshCw className={`size-3.5 ${syncing ? "motion-safe:animate-spin" : ""}`} />
              </button>
            </Tooltip>
            <Tooltip label="Team settings" side="bottom">
              <button type="button" onClick={onOpenTeamSettings} className="nb-tool-btn">
                <Settings2 className="size-3.5" />
              </button>
            </Tooltip>
          </div>
        </div>

        <p data-team-sovereignty-pill="true" className="mt-1.5 text-[11px] leading-relaxed text-[var(--fg-subtle)]">
          See who works on what. Only computers in your Tailscale network can see it. When two people edit the same file, your agents{" "}
          {teamState.config.collision_policy === "strict_approval" ? "ask first" : "get a warning"}.
        </p>
      </div>

      
      {collisions.length > 0 && (
        <div
          data-team-collision-alert="true"
          className="rounded-[15px] border border-[var(--warning)]/40 bg-[var(--warning)]/10 p-3"
        >
          <div className="flex items-center gap-1.5 text-[11.5px] font-semibold text-[var(--warning)]">
            <AlertTriangle className="size-3.5 shrink-0" />
            <span>
              A teammate is working on {collisions.length === 1 ? "the same file" : `${collisions.length} of your files`}
            </span>
          </div>
          <div className="mt-2 space-y-1.5">
            {collisions.map((c) => (
              <div
                key={`${c.lease_id}-${c.matched_on}`}
                className="rounded-[10px] bg-[var(--bg)]/60 px-2.5 py-1.5 text-[10.5px]"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate font-mono text-[var(--fg)]">{c.matched_on}</span>
                  <span className="shrink-0 tabular-nums text-[10px] text-[var(--warning)]">
                    {c.member_name} · {formatRemainingMinutes(c.expires_at)}
                  </span>
                </div>
                <div className="mt-0.5 truncate text-[10px] text-[var(--fg-muted)]">
                  {OVERLAP[c.overlap_kind] ?? c.overlap_kind} on <span className="font-mono">{c.branch}</span>. {c.intent}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      
      <div className="nb-inspector-well rounded-[16px] p-3">
        <div className="flex items-center justify-between">
          <span className="tabular-nums text-[11px] font-semibold text-[var(--fg-subtle)]">
            Teammates{remotePeers.length > 0 && ` (${remotePeers.length})`}
          </span>
          {localPresence && (
            <span className="inline-flex items-center gap-1 tabular-nums text-[10px] text-[var(--fg-subtle)]">
              <span
                className="size-2 rounded-full"
                style={{ backgroundColor: localPresence.member_color }}
              />
              You: {localPresence.member_name}
            </span>
          )}
        </div>

        {remotePeers.length === 0 ? (
          <div className="mt-2.5 rounded-[12px] border border-dashed border-[var(--border)] px-3 py-3 text-center text-[11px] leading-relaxed text-[var(--fg-subtle)]">
            {teamState.config.enabled ? "Nobody else is working on this project right now. Turn on" : "Sharing is off, so you and your teammates don't see each other. Turn on"}{" "}
            <button
              type="button"
              onClick={onOpenTeamSettings}
              className="font-medium text-[var(--accent)] underline-offset-2 hover:underline"
            >
              team presence
            </button>{" "}
            {teamState.config.enabled ? "on their computers to see them here." : "to start."}
          </div>
        ) : (
          <div className="mt-2 space-y-1.5">
            {remotePeers.map((p) => (
              <div
                key={`${p.peer_id}-${p.repo_slug}`}
                data-team-peer-card="true"
                className="rounded-[12px] border border-[var(--border)]/70 bg-[var(--surface)]/75 px-2.5 py-2"
              >
                <div className="flex items-center gap-2">
                  <div
                    className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-[10px] font-semibold text-white shadow-xs"
                    style={{ backgroundColor: p.member_color || "#60a5fa" }}
                  >
                    {initials(p.member_name)}
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5">
                      <span className="truncate text-[11.5px] font-semibold text-[var(--fg)]">
                        {p.member_name}
                      </span>
                      <span
                        className={`inline-flex items-center gap-1 rounded-full px-1.5 py-0.5 tabular-nums text-[10px] font-medium ${
                          p.status === "editing"
                            ? "bg-[var(--success)]/15 text-[var(--success)]"
                            : p.status === "verifying"
                              ? "bg-[var(--warning)]/15 text-[var(--warning)]"
                              : "bg-[var(--surface-elevated)] text-[var(--fg-muted)]"
                        }`}
                      >
                        <span
                          className={`size-1.5 rounded-full ${
                            p.status === "editing"
                              ? "bg-[var(--success)]"
                              : p.status === "verifying"
                                ? "bg-[var(--warning)]"
                                : "bg-[var(--fg-subtle)]"
                          }`}
                        />
                        {{ editing: "Editing", planning: "Planning", verifying: "Checking", idle: "Idle" }[p.status] ?? p.status}
                      </span>
                    </div>
                    <div className="mt-0.5 flex items-center gap-1.5 font-mono text-[10px] text-[var(--fg-subtle)]">
                      <GitBranch className="size-2.5 shrink-0" />
                      <span className="truncate">{p.branch}</span>
                      <span>·</span>
                      <span>{p.base_sha}</span>
                      <span>·</span>
                      <span className="truncate text-[var(--fg-muted)]">{ENGINE[p.engine_label] ?? p.engine_label}</span>
                    </div>
                  </div>
                </div>
                {p.active_intent && (
                  <div className="mt-1.5 truncate pl-8 text-[10.5px] text-[var(--fg-muted)]">
                    {p.active_intent}
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>

      
      <div className="nb-inspector-well rounded-[16px] p-3">
        <div className="flex items-center justify-between">
          <span className="tabular-nums text-[11px] font-semibold text-[var(--fg-subtle)]">
            Files being edited{remoteLeases.length + localLeases.length > 0 && ` (${remoteLeases.length + localLeases.length})`}
          </span>
          <button
            type="button"
            data-team-claim-toggle="true"
            onClick={() => setShowClaimForm((v) => !v)}
            className="inline-flex items-center gap-1 rounded-[8px] px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--accent)] transition hover:bg-[var(--accent-soft)]"
          >
            <Plus className="size-3" />
            <span>Reserve</span>
          </button>
        </div>

        {showClaimForm && (
          <div className="mt-2 space-y-1.5 rounded-[12px] border border-[var(--border)] bg-[var(--surface)] p-2.5">
            <p className="text-[11px] text-[var(--fg-subtle)]">Your teammates' agents are told to stay away from these files for {Math.round(teamState.config.lease_ttl_secs / 60)} minutes.</p>
            <input value={claimFiles} onChange={(e) => setClaimFiles(e.target.value)} aria-label="Files, separated by commas" placeholder="Files, such as src/auth.rs" className={`${FIELD} font-mono`} />
            <input value={claimSymbols} onChange={(e) => setClaimSymbols(e.target.value)} aria-label="Functions, separated by commas" placeholder="Functions (optional)" className={`${FIELD} font-mono`} />
            <input value={claimIntent} onChange={(e) => setClaimIntent(e.target.value)} aria-label="What you are doing" placeholder="What you are doing (optional)" className={FIELD} />
            <div className="flex justify-end gap-1.5 pt-0.5">
              <button
                type="button"
                onClick={() => setShowClaimForm(false)}
                className="rounded-[8px] px-2 py-1 text-[10.5px] text-[var(--fg-muted)] hover:text-[var(--fg)]"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={claiming || (!claimFiles.trim() && !claimSymbols.trim())}
                onClick={() => void handleCreateLease()}
                className="rounded-[8px] bg-[var(--accent)] px-2.5 py-1 text-[10.5px] font-medium text-[var(--accent-fg)] disabled:opacity-40"
              >
                {claiming ? "Reserving…" : "Reserve"}
              </button>
            </div>
          </div>
        )}

        {remoteLeases.length === 0 && localLeases.length === 0 ? (
          <div className="mt-2 text-[11px] text-[var(--fg-subtle)]">
            Files your agents edit show here for {Math.round(teamState.config.lease_ttl_secs / 60)} minutes.
          </div>
        ) : (
          <div className="mt-2 space-y-1.5">
            {[...remoteLeases, ...localLeases].map((l) => (
              <div
                key={l.id}
                data-team-lease-card="true"
                data-lease-remote={!l.is_local ? "true" : "false"}
                className={`rounded-[11px] border px-2.5 py-2 ${
                  l.is_local
                    ? "border-[var(--border)]/70 bg-[var(--surface)]/65"
                    : "border-[var(--accent)]/30 bg-[var(--accent-soft)]/35"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <Lock className="size-3 shrink-0 text-[var(--fg-muted)]" />
                    <span className="truncate text-[11px] font-semibold text-[var(--fg)]">
                      {l.is_local ? "You" : l.member_name}
                    </span>
                    <span className="truncate font-mono text-[10px] text-[var(--fg-subtle)]">
                      {l.branch}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-center gap-1.5">
                    <span className="tabular-nums text-[10px] text-[var(--fg-subtle)]">
                      {formatRemainingMinutes(l.expires_at)}
                    </span>
                    {l.is_local && (
                      <Tooltip label="Stop reserving">
                        <button type="button" onClick={() => void handleReleaseLease(l.id)} className="nb-tool-btn">
                          <X className="size-3" />
                        </button>
                      </Tooltip>
                    )}
                  </div>
                </div>
                <div className="mt-1 flex flex-wrap gap-1">
                  {l.file_paths.map((fp) => (
                    <span
                      key={fp}
                      className="inline-flex items-center gap-1 rounded-[6px] bg-[var(--bg)]/75 px-1.5 py-0.5 font-mono text-[10px] text-[var(--fg)]"
                    >
                      <FileCode2 className="size-2.5 text-[var(--accent)]" />
                      {fp}
                    </span>
                  ))}
                  {l.symbols.map((sym) => (
                    <span
                      key={sym}
                      className="rounded-[6px] border border-[var(--border)] bg-[var(--surface)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--fg-muted)]"
                    >
                      ƒ {sym}
                    </span>
                  ))}
                </div>
                {l.intent && (
                  <div className="mt-1 truncate text-[10.5px] text-[var(--fg-muted)]">
                    {l.intent}
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>

      
      <div className="nb-inspector-well rounded-[16px] p-3">
        <div className="flex items-center justify-between">
          <span className="tabular-nums text-[11px] font-semibold text-[var(--fg-subtle)]">
            Updates and handoffs{events.length > 0 && ` (${events.length})`}
          </span>
        </div>

        
        <div className="mt-2 space-y-1.5 rounded-[12px] border border-[var(--border)] bg-[var(--surface)] p-2">
          <div className="flex items-center gap-1.5">
            <select
              value={handoffKind}
              onChange={(e) => setHandoffKind(e.target.value as "handoff" | "note")}
              aria-label="What to send"
              className="h-8 shrink-0 rounded-[7px] border border-[var(--border)] bg-[var(--bg)] px-1.5 tabular-nums text-[10px] text-[var(--fg)] outline-none"
            >
              <option value="handoff">Handoff</option>
              <option value="note">Note</option>
            </select>
            <input
              value={handoffTarget}
              onChange={(e) => setHandoffTarget(e.target.value)}
              aria-label="For which teammate"
              placeholder="For everyone, or a name"
              className={FIELD}
            />
          </div>
          <div className="flex items-center gap-1.5">
            <input
              data-team-handoff-input="true"
              value={handoffSummary}
              onChange={(e) => setHandoffSummary(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void handlePostHandoff();
                }
              }}
              aria-label="Message to your team"
              placeholder="What should your team know?"
              className={FIELD}
            />
            <button
              type="button"
              aria-label="Send to your team"
              title="Send to your team"
              data-team-handoff-send="true"
              disabled={posting || !handoffSummary.trim()}
              onClick={() => void handlePostHandoff()}
              className="inline-flex h-8 items-center gap-1 rounded-[8px] bg-[var(--accent)] px-2.5 text-[10.5px] font-medium text-[var(--accent-fg)] transition disabled:bg-[var(--surface-active)] disabled:text-[var(--fg-subtle)] disabled:opacity-60"
            >
              <Send className="size-3" />
            </button>
          </div>
        </div>

        
        <div className="mt-2.5 space-y-2">
          {events.length === 0 ? (
            <div className="py-2 text-center text-[11px] text-[var(--fg-subtle)]">
              Finished work and handoffs appear here. Conversations never do.
            </div>
          ) : (
            events.slice(0, 14).map((ev) => (
              <div
                key={ev.id}
                data-team-event-card="true"
                className={`rounded-[12px] border p-2.5 transition ${
                  !ev.is_local && !ev.acknowledged && ev.kind === "handoff"
                    ? "border-[var(--accent)]/45 bg-[var(--accent-soft)]/30"
                    : "border-[var(--border)]/70 bg-[var(--surface)]/75"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span
                      className="size-2 shrink-0 rounded-full"
                      style={{ backgroundColor: ev.member_color || "#60a5fa" }}
                    />
                    <span className="truncate text-[11px] font-semibold text-[var(--fg)]">
                      {ev.is_local ? "You" : ev.member_name}
                    </span>
                    {ev.target_member && (
                      <span className="tabular-nums text-[10px] text-[var(--accent)]">
                        to {ev.target_member.replace(/^@/, "")}
                      </span>
                    )}
                    <span className="rounded bg-[var(--bg)]/80 px-1.5 py-0.5 text-[10px] text-[var(--fg-subtle)]">
                      {{ turn_receipt: "Finished work", handoff: "Handoff", note: "Note" }[ev.kind] ?? ev.kind}
                    </span>
                  </div>
                  <span className="shrink-0 tabular-nums text-[10px] text-[var(--fg-subtle)]">
                    {formatAge(ev.created_at)}
                  </span>
                </div>

                <p className="mt-1.5 text-[11px] leading-relaxed text-[var(--fg)]">{ev.summary}</p>

                <div className="mt-1.5 flex flex-wrap items-center gap-1.5 font-mono text-[10px] text-[var(--fg-subtle)]">
                  <span>{ev.branch}</span>
                  {ev.commit_sha && <span>@ {ev.commit_sha}</span>}
                  <LineCounts added={ev.lines_added} removed={ev.lines_deleted} />
                  {ev.verify_passed === true && (
                    <span className="inline-flex items-center gap-0.5 text-[var(--success)]">
                      <CheckCircle2 className="size-2.5" /> checks passed
                    </span>
                  )}
                  <span className="ml-auto text-[var(--fg-muted)]">{ENGINE[ev.engine_label] ?? ev.engine_label}</span>
                </div>

                {ev.files_changed.length > 0 && (
                  <div className="mt-1.5 flex flex-wrap gap-1">
                    {ev.files_changed.slice(0, 4).map((f) => (
                      <span
                        key={f}
                        className="rounded bg-[var(--bg)]/70 px-1.5 py-0.5 font-mono text-[10px] text-[var(--fg-muted)]"
                      >
                        {f}
                      </span>
                    ))}
                  </div>
                )}

                {!ev.is_local && (
                  <div className="mt-2 flex items-center gap-1.5 border-t border-[var(--border)]/50 pt-2">
                    <button
                      type="button"
                      data-team-pull-composer-btn="true"
                      onClick={() => void handlePullEvent(ev)}
                      className="inline-flex items-center gap-1 rounded-[8px] border border-[var(--accent)]/35 bg-[var(--accent-soft)] px-2 py-1 text-[10px] font-medium text-[var(--accent)] transition hover:brightness-110"
                    >
                      <ArrowUpRight className="size-3" />
                      <span>Continue in my chat</span>
                    </button>
                    {!ev.acknowledged && (
                      <button
                        type="button"
                        onClick={() => void handleAck(ev.id)}
                        className="inline-flex items-center gap-1 rounded-[8px] border border-[var(--border)] px-2 py-1 text-[10px] text-[var(--fg-muted)] transition hover:text-[var(--fg)]"
                      >
                        <Check className="size-3" />
                        <span>Mark as read</span>
                      </button>
                    )}
                  </div>
                )}
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
}
