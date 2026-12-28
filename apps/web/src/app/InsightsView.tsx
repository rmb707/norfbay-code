import { Suspense } from "react";
import { Play, RefreshCw, Send, X } from "lucide-react";
import { api, errorText } from "../api";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { ApprovalReason } from "../components/ApprovalReason";
import { readTurnMeta } from "../turnFailure";
import { ROLES } from "../crew/roles";
import { openFile } from "../files/openFiles";
import { PANEL_LOADING, CodemapView, MemoryRulesPanel } from "./panels";

/** Approvals, findings, memory and the searches of a project. */
export function InsightsView({
  notify, sys, wsSubTab, openPanel, activeState, filePlace, repowiseReindexing, setRepowiseReindexing, recallLoading,
  setRecallLoading, setRecallError, recallError, rwLoading, setRwLoading, setRwError, rwError, setCardDraft, cardDraft,
  savingCard, recallQ, setRecallQ, setRecallOut, recallOut, rwQ, setRwQ, setRwOut, rwOut, refreshShown, handleSaveCard,
  handleDecideApproval, handleDismissFinding, handleDispatchFinding, cardText, openFindings, pendingApprovals, lastReply,
}: {
  notify: (msg: string, opts?: { tone?: import("../components/Notices").Toast["tone"]; actionLabel?: string; onAction?: () => void; durationMs?: number; }) => void;
  sys: import("../types").SystemStatusPayload | null;
  wsSubTab: import("./shell").WorkspaceSubTab;
  openPanel: (panel: import("../deepLinks").LinkPanel) => void;
  activeState: import("../types").ProjectStatePayload;
  filePlace: import("../files/fileApi").Place | null;
  repowiseReindexing: boolean;
  setRepowiseReindexing: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  recallLoading: boolean;
  setRecallLoading: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  setRecallError: import("react").Dispatch<import("react").SetStateAction<string | null>>;
  recallError: string | null;
  rwLoading: boolean;
  setRwLoading: import("react").Dispatch<import("react").SetStateAction<boolean>>;
  setRwError: import("react").Dispatch<import("react").SetStateAction<string | null>>;
  rwError: string | null;
  setCardDraft: import("react").Dispatch<import("react").SetStateAction<string | null>>;
  cardDraft: string | null;
  savingCard: boolean;
  recallQ: string;
  setRecallQ: import("react").Dispatch<import("react").SetStateAction<string>>;
  setRecallOut: import("react").Dispatch<import("react").SetStateAction<{ backend: string; reranked: boolean; hits: Array<{ source: string; path_or_id: string; snippet: string; score: number; }>; } | null>>;
  recallOut: { backend: string; reranked: boolean; hits: Array<{ source: string; path_or_id: string; snippet: string; score: number; }>; } | null;
  rwQ: string;
  setRwQ: import("react").Dispatch<import("react").SetStateAction<string>>;
  setRwOut: import("react").Dispatch<import("react").SetStateAction<string | null>>;
  rwOut: string | null;
  refreshShown: () => Promise<void>;
  handleSaveCard: () => Promise<void>;
  handleDecideApproval: (id: string, approve: boolean) => Promise<void>;
  handleDismissFinding: (id: string) => Promise<void>;
  handleDispatchFinding: (f: import("../types").ProjectStatePayload["findings"][number]) => Promise<void>;
  cardText: string;
  openFindings: import("../types").Finding[];
  pendingApprovals: import("../types").ApprovalRequest[];
  lastReply: () => import("../types").TimelineItem | undefined;
}) {
  return (
    <>
      {(wsSubTab === "radar" || wsSubTab === "context") && (
      <div className="space-y-2.5">
        {pendingApprovals.length > 0 && (
          <div className="space-y-2 rounded-xl border border-[var(--warning)]/35 bg-[var(--warning)]/10 p-3">
            <div className="font-medium text-[var(--warning)]">
              Waiting for your approval
            </div>
            {pendingApprovals.map((a) => (
              <div
                key={a.id}
                className="rounded-lg bg-[var(--surface)] p-2 tabular-nums text-[11px]"
              >
                <div className="text-[var(--fg)]"><ApprovalReason text={a.reason} /></div>
                <div className="mt-2 flex gap-1.5 font-sans">
                  <button
                    onClick={() => void handleDecideApproval(a.id, true)}
                    className="rounded-md bg-[var(--accent)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent-fg)]"
                  >
                    Approve and continue
                  </button>
                  <button
                    onClick={() => void handleDecideApproval(a.id, false)}
                    className="rounded-md border border-[var(--border-strong)] px-2.5 py-1 text-[11px] text-[var(--fg-muted)]"
                  >
                    Deny
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}

        {openFindings.length === 0 ? (
          <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-4 text-center text-[var(--fg-subtle)]">
            No open findings.
          </div>
        ) : (
          openFindings.map((f) => (
            <div
              key={f.id}
              className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3"
            >
              <div className="flex items-center justify-between">
                <span className="tabular-nums text-[10px] text-[var(--fg-subtle)] capitalize">
                  {f.source}
                </span>
                <button
                  type="button"
                  aria-label={`Dismiss ${f.title}`}
                  title="Dismiss"
                  onClick={() => void handleDismissFinding(f.id)}
                  className="text-[var(--fg-subtle)] hover:text-[var(--fg)]"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </div>
              <div className="mt-1 font-medium text-[var(--fg)]">{f.title}</div>
              <div className="mt-1 line-clamp-3 tabular-nums text-[11px] text-[var(--fg-muted)]">
                {f.detail}
              </div>
              <div className="mt-2.5 flex items-center justify-between">
                <span className="tabular-nums text-[10px] text-[var(--fg-subtle)]">
                  {ROLES[f.suggested_role]}
                </span>
                <button
                  onClick={() => void handleDispatchFinding(f)}
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border-strong)] bg-[var(--surface-elevated)] px-2 py-1 text-[11px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)]"
                >
                  <Play className="h-2.5 w-2.5" /> Give it to an agent
                </button>
              </div>
            </div>
          ))
        )}
      </div>
              )}

              {(wsSubTab === "context" || wsSubTab === "radar") && (
      <div className="space-y-3">
        <ErrorBoundary scope="panel" label="Memory and rules" resetKey={activeState.project.id}>
          <Suspense fallback={PANEL_LOADING}>
            <MemoryRulesPanel projectId={activeState.project.id} lastReply={readTurnMeta(lastReply()?.metadata_json ?? "").guidance} onNotify={notify} />
          </Suspense>
        </ErrorBoundary>
        {sys?.obsidian_vault && (
        <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
          <div className="mb-1.5 flex items-center justify-between">
            <span className="font-medium text-[var(--fg)]">Obsidian card</span>
            <span className="tabular-nums text-[10px] text-[var(--fg-subtle)]">
              {cardText.length}/1800
            </span>
          </div>
          <textarea
            rows={6}
            value={cardText}
            onChange={(e) => setCardDraft(e.target.value)}
            className="w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] p-2 font-mono text-[11px] text-[var(--fg)] focus:border-[var(--accent)]"
          />
          <div className="mt-2 flex justify-end">
            <button
              onClick={() => void handleSaveCard()}
              disabled={savingCard || cardDraft === null || cardDraft.length > 1800}
              className="rounded-md bg-[var(--accent)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent-fg)] disabled:opacity-40"
            >
              Save
            </button>
          </div>
        </div>
        )}

        <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
          <div className="mb-1.5 font-medium text-[var(--fg)]">Search notes</div>
          <div className="flex gap-1.5">
            <input
              value={recallQ}
              onChange={(e) => setRecallQ(e.target.value)}
              onKeyDown={async (e) => {
                if (e.key === "Enter" && recallQ.trim() && !recallLoading) {
                  setRecallLoading(true);
                  setRecallError(null);
                  try {
                    setRecallOut(await api.recall(activeState.project.id, recallQ.trim()));
                  } catch (err) {
                    setRecallError(errorText(err));
                  } finally {
                    setRecallLoading(false);
                  }
                }
              }}
              placeholder="Search your notes and chats"
              className="flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1 text-xs text-[var(--fg)] focus:border-[var(--accent)]"
            />
            <button
              disabled={recallLoading}
              onClick={async () => {
                if (recallQ.trim() && !recallLoading) {
                  setRecallLoading(true);
                  setRecallError(null);
                  try {
                    setRecallOut(await api.recall(activeState.project.id, recallQ.trim()));
                  } catch (err) {
                    setRecallError(errorText(err));
                  } finally {
                    setRecallLoading(false);
                  }
                }
              }}
              className="rounded-lg border border-[var(--border-strong)] px-2.5 py-1 text-xs text-[var(--fg-muted)] hover:text-[var(--fg)] disabled:opacity-45"
            >
              {recallLoading ? "Searching…" : "Search"}
            </button>
          </div>
          {recallError && (
            <div className="mt-2 rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-2 py-1 text-[10.5px] text-[var(--danger)]">
              {recallError}
            </div>
          )}
          {recallOut && (
            <div className="mt-2 space-y-1.5 tabular-nums text-[10.5px]">
              <div className="text-[var(--fg-subtle)]">{recallOut.backend}</div>
              {recallOut.hits.map((h, i) => (
                <div key={i} className="rounded-lg bg-[var(--surface-elevated)] p-2">
                  <div className="flex items-center justify-between gap-1.5">
                    <button
                      type="button"
                      onClick={() => {
                        if (h.path_or_id.includes("/") || h.path_or_id.endsWith(".md")) {
                          window.dispatchEvent(
                            new CustomEvent("nb-open-file", { detail: { path: h.path_or_id } }),
                          );
                        }
                      }}
                      className="min-w-0 flex-1 truncate text-left text-[var(--fg)] hover:text-[var(--accent)] hover:underline"
                      title={`Inspect ${h.path_or_id}`}
                    >
                      {h.path_or_id}
                    </button>
                    <button
                      type="button"
                      title="Add to your message"
                      onClick={() => {
                        window.dispatchEvent(
                          new CustomEvent("nb-composer-insert", {
                            detail: {
                              text: `Context from \`${h.path_or_id}\`:\n> ${h.snippet}`,
                              append: true,
                            },
                          }),
                        );
                        notify("Added to your message");
                      }}
                      className="shrink-0 rounded p-0.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--accent)]"
                    >
                      <Send className="h-2.5 w-2.5" />
                    </button>
                  </div>
                  <div className="mt-0.5 text-[var(--fg-muted)]">{h.snippet}</div>
                </div>
              ))}
            </div>
          )}
        </div>

        {sys?.repowise_available && (
        <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
          <div className="mb-1.5 flex items-center justify-between">
            <span className="font-medium text-[var(--fg)]">Search code</span>
            <div className="flex items-center gap-1.5">
              <span className="tabular-nums text-[10px] text-[var(--fg-subtle)]">
                {activeState.radar.repowise.indexed ? "Indexed" : "Not indexed yet"}
              </span>
              <button
                type="button"
                disabled={repowiseReindexing}
                onClick={async () => {
                  setRepowiseReindexing(true);
                  try {
                    await api.repowiseReindex(activeState.project.id);
                    notify("Project code read again", { tone: "success" });
                    await refreshShown();
                  } catch (err) {
                    notify(`Could not read the project code: ${errorText(err)}`, { tone: "danger" });
                  } finally {
                    setRepowiseReindexing(false);
                  }
                }}
                title="Read this project's code again"
                className="inline-flex items-center gap-1 rounded-md border border-[var(--border)] px-1.5 py-0.5 tabular-nums text-[10px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40"
              >
                <RefreshCw className={`h-2.5 w-2.5 ${repowiseReindexing ? "animate-spin" : ""}`} />
                {activeState.radar.repowise.indexed ? "Refresh" : "Index"}
              </button>
            </div>
          </div>
          <div className="flex gap-1.5">
            <input
              value={rwQ}
              onChange={(e) => setRwQ(e.target.value)}
              onKeyDown={async (e) => {
                if (e.key === "Enter" && rwQ.trim() && !rwLoading) {
                  setRwLoading(true);
                  setRwError(null);
                  try {
                    const r = await api.repowise(activeState.project.id, rwQ.trim());
                    setRwOut(r.output);
                  } catch (err) {
                    setRwError(errorText(err));
                  } finally {
                    setRwLoading(false);
                  }
                }
              }}
              placeholder="Function, file or idea"
              className="flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1 text-xs text-[var(--fg)] focus:border-[var(--accent)]"
            />
            <button
              disabled={rwLoading}
              onClick={async () => {
                if (rwQ.trim() && !rwLoading) {
                  setRwLoading(true);
                  setRwError(null);
                  try {
                    const r = await api.repowise(activeState.project.id, rwQ.trim());
                    setRwOut(r.output);
                  } catch (err) {
                    setRwError(errorText(err));
                  } finally {
                    setRwLoading(false);
                  }
                }
              }}
              className="rounded-lg border border-[var(--border-strong)] px-2.5 py-1 text-xs text-[var(--fg-muted)] hover:text-[var(--fg)] disabled:opacity-45"
            >
              {rwLoading ? "Searching…" : "Search"}
            </button>
          </div>
          {rwError && (
            <div className="mt-2 rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-2 py-1 text-[10.5px] text-[var(--danger)]">
              {rwError}
            </div>
          )}
          {(rwOut ?? (activeState.radar.repowise.indexed && activeState.radar.repowise.health_summary)) && (
            <pre className="mt-2 max-h-36 overflow-y-auto whitespace-pre-wrap rounded-lg bg-[var(--code-bg)] p-2 font-mono text-[10.5px] text-[var(--fg-muted)]">
              {rwOut ?? activeState.radar.repowise.health_summary}
            </pre>
          )}
        </div>
        )}

        {filePlace && (
          <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
            <div className="mb-2 font-medium text-[var(--fg)]">Map of the code</div>
            <Suspense fallback={PANEL_LOADING}>
              <CodemapView
                projectId={activeState.project.id}
                threadId={filePlace.threadId}
                onOpenFile={(path, line) => {
                  openFile(filePlace.root, { path, from: line, focus: Boolean(line) });
                  openPanel("files");
                }}
              />
            </Suspense>
          </div>
        )}
      </div>
              )}
    </>
  );
}
