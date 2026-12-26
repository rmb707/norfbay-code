import { ArrowUpRight, Loader2, Plug } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api, errorText } from "../api";
import { integrations, type GitHubStatus, type GitLabStatus, type LinearStatus, type SlackStatus } from "../integrations";
import { jira, type JiraAccount } from "../jira/jira";
import type { McpConnectorCard } from "../types";
import { ConnectorIcon } from "./ConnectorIcons";
import { UNIFIED_MCP_IDS } from "./IntegrationsSettings";
import { Switch } from "./Switch";
import { Tooltip } from "./Tooltip";

interface SummarySnapshot {
  github: GitHubStatus | null;
  gitlab: GitLabStatus | null;
  linear: LinearStatus | null;
  jira: JiraAccount | null;
  slack: SlackStatus | null;
  connectors: McpConnectorCard[];
  leftOut: string[];
}

/**
 * Compact composer popover showing active native integrations and per-project MCP tool toggles
 * right where the user types, without leaving their conversation.
 */
export function IntegrationsPopover({
  projectId,
  onOpenIntegrations,
  onNotify,
}: {
  projectId?: string | null;
  onOpenIntegrations: (focus?: string) => void;
  onNotify: (msg: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [snap, setSnap] = useState<SummarySnapshot | null>(null);
  const wrapRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    let active = true;
    setLoading(true);
    Promise.all([
      integrations.github.status().catch(() => null),
      integrations.gitlab.status().catch(() => null),
      integrations.linear.status().catch(() => null),
      jira.account().then((r) => r.account).catch(() => null),
      integrations.slack.status().catch(() => null),
      api.mcpList().then((r) => r.connectors).catch(() => []),
      projectId && projectId !== "no-project"
        ? api.leftOutConnectors(projectId).then((r) => r.left_out).catch(() => [])
        : Promise.resolve([]),
    ])
      .then(([github, gitlab, linear, jiraAcc, slack, connectors, leftOut]) => {
        if (active) setSnap({ github, gitlab, linear, jira: jiraAcc, slack, connectors, leftOut });
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [open, projectId]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setOpen(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  const builtIns = snap
    ? [
        {
          id: "github",
          name: "GitHub",
          on: Boolean(snap.github?.signed_in),
          detail: snap.github?.active_account ? `@${snap.github.active_account}` : "Not signed in",
        },
        {
          id: "gitlab",
          name: "GitLab",
          on: Boolean(snap.gitlab?.enabled && snap.gitlab?.configured),
          detail: snap.gitlab?.viewer ? `@${snap.gitlab.viewer}` : snap.gitlab?.configured ? snap.gitlab.host : "Not connected",
        },
        {
          id: "linear",
          name: "Linear",
          on: Boolean(snap.linear?.enabled && snap.linear?.configured),
          detail: snap.linear?.viewer || (snap.linear?.configured ? "Connected" : "Not connected"),
        },
        {
          id: "jira",
          name: "Jira",
          on: Boolean(snap.jira?.enabled),
          detail: snap.jira?.name || "Not connected",
        },
        {
          id: "slack",
          name: "Slack",
          on: Boolean(snap.slack?.enabled && snap.slack?.has_bot_token),
          detail:
            snap.slack?.socket_status === "connected"
              ? `${snap.slack.workspace || "Slack"} · Live`
              : snap.slack?.workspace || "Not connected",
        },
      ]
    : [];

  const activeBuiltIns = builtIns.filter((b) => b.on);
  const enabledMcps = (snap?.connectors ?? []).filter((c) => c.enabled && !UNIFIED_MCP_IDS.has(c.id));
  const canToggleProject = Boolean(projectId && projectId !== "no-project");

  const toggleProjectMcp = async (card: McpConnectorCard, next: boolean) => {
    if (!projectId || !snap) return;
    setBusyId(card.id);
    try {
      const { left_out } = await api.useConnectorInProject(projectId, card.name, next);
      setSnap({ ...snap, leftOut: left_out });
    } catch (err) {
      onNotify(`Couldn’t update ${card.display_name}: ${errorText(err)}`);
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div ref={wrapRef} className="relative">
      <Tooltip label="Integrations & tools" hint="See active connections and toggle project tools" side="top">
        <button
          type="button"
          data-composer-integrations-btn="true"
          aria-label="Integrations and tools"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className={`nb-composer-icon nb-c-hide-5 relative ${open ? "bg-[var(--surface-hover)] text-[var(--fg)]" : ""}`}
        >
          <Plug className="size-4" />
          {(activeBuiltIns.length > 0 || enabledMcps.length > 0) && (
            <span
              aria-hidden="true"
              className="absolute right-1.5 top-1.5 size-1.5 rounded-full bg-[var(--success)]"
            />
          )}
        </button>
      </Tooltip>

      {open && (
        <div
          role="dialog"
          aria-label="Integrations and tools"
          data-integrations-popover="true"
          className="nb-glass-popover nb-pop absolute bottom-full right-0 z-50 mb-2 w-[310px] max-w-[calc(100vw-24px)] overflow-hidden rounded-2xl text-xs text-[var(--fg)] shadow-xl"
        >
          <div className="flex items-center justify-between border-b border-[var(--border)] px-3 py-2.5">
            <span className="text-[12.5px] font-semibold">Integrations</span>
            {loading && <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--fg-subtle)]" />}
          </div>

          <div className="max-h-[340px] space-y-3 overflow-y-auto p-2.5">
            <div className="space-y-1">
              <div className="px-1 text-[10.5px] font-medium uppercase tracking-wide text-[var(--fg-subtle)]">
                Built-in
              </div>
              <div className="space-y-0.5">
                {builtIns.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    data-popover-integration={item.id}
                    onClick={() => {
                      setOpen(false);
                      onOpenIntegrations(item.name);
                    }}
                    className="flex w-full items-center gap-2.5 rounded-lg px-2 py-1.5 text-left transition hover:bg-[var(--surface-hover)]"
                  >
                    <ConnectorIcon name={item.id} displayName={item.name} size={22} />
                    <span className="min-w-0 flex-1 truncate font-medium text-[var(--fg)]">{item.name}</span>
                    <span className="flex shrink-0 items-center gap-1.5 text-[11px] text-[var(--fg-muted)]">
                      <span
                        className="size-1.5 rounded-full"
                        style={{ background: item.on ? "var(--success)" : "var(--fg-subtle)" }}
                      />
                      <span className="max-w-[110px] truncate">{item.detail}</span>
                    </span>
                  </button>
                ))}
              </div>
            </div>

            {enabledMcps.length > 0 && (
              <div className="space-y-1 border-t border-[var(--border)] pt-2">
                <div className="px-1 text-[10.5px] font-medium uppercase tracking-wide text-[var(--fg-subtle)]">
                  {canToggleProject ? "Tools in this project" : "Connected tools"}
                </div>
                <div className="space-y-1">
                  {enabledMcps.map((card) => {
                    const activeInProject = !snap?.leftOut.includes(card.id);
                    return (
                      <div
                        key={card.id}
                        data-popover-connector={card.id}
                        className="flex items-center gap-2.5 rounded-lg px-2 py-1"
                      >
                        <ConnectorIcon name={card.name} displayName={card.display_name} size={22} />
                        <span className="min-w-0 flex-1 truncate text-[12px] font-medium">{card.display_name}</span>
                        {canToggleProject ? (
                          <Switch
                            label={`Use ${card.display_name} in this project`}
                            value={activeInProject}
                            disabled={busyId === card.id}
                            onChange={(next) => void toggleProjectMcp(card, next)}
                          />
                        ) : (
                          <span className="text-[11px] text-[var(--fg-muted)]">
                            {card.cached_tool_count ? `${card.cached_tool_count} tools` : "Ready"}
                          </span>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </div>

          <div className="border-t border-[var(--border)] bg-[var(--bg)]/40 p-2">
            <button
              type="button"
              onClick={() => {
                setOpen(false);
                onOpenIntegrations();
              }}
              className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[11.5px] font-medium text-[var(--accent)] transition hover:bg-[var(--surface-hover)]"
            >
              <span>Manage all integrations</span>
              <ArrowUpRight size={13} />
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
