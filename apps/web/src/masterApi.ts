import { api, ApiError, errorText, jsonFetch } from "./api";
import { bySender } from "./composer/message";
import { arrived } from "./outbox";
import { lastRequest } from "./threadTimeline";
import { readTurnMeta } from "./turnFailure";
import { usageApi, type Plan } from "./usage/usage";
import type { ApprovalRequest, BroadcastResult, MasterTreeResponse, ProviderHeadroom, Thread, TimelineItem } from "./types";

/**
 * What a Master asks of NB Code. A daemon from before these routes has none of them, so each falls back to what that
 * one can do.
 */

const id = encodeURIComponent;

const missing = new Set<string>();

/** The answer of a newer daemon, or of the fallback where the route is missing. A missing one is asked for once. */
async function newer<T>(route: string, ask: () => Promise<T>, older: () => Promise<T>): Promise<T> {
  if (missing.has(route)) return older();
  try {
    return await ask();
  } catch (err) {
    if (!(err instanceof ApiError && err.missingRoute)) throw err;
    missing.add(route);
    return older();
  }
}

const post = <T>(url: string, body: unknown) => jsonFetch<T>(url, { method: "POST", body: JSON.stringify(body) });

/**
 * Makes a thread the project's Master, or opens the one it has. An older daemon can't hand the role to a thread: it
 * leads in Master mode instead, and `leadsOnly` says so.
 */
export function promoteProjectMaster(projectId: string, threadId?: string): Promise<{ thread: Thread; leadsOnly?: boolean }> {
  return newer(
    "master",
    () => post<{ thread: Thread }>(`/api/projects/${id(projectId)}/master`, { thread_id: threadId ?? null }),
    async () => (threadId ? { ...(await api.updateThread(threadId, { mode: "lead" })), leadsOnly: true } : api.enableMaster(projectId)),
  );
}

/** Tokens, cost and time of every thread under one. Null on an older daemon, which has no such thing. */
export function masterTree(threadId: string, signal?: AbortSignal): Promise<MasterTreeResponse | null> {
  return newer<MasterTreeResponse | null>(
    "tree",
    () => jsonFetch(`/api/threads/${id(threadId)}/tree`, { signal }),
    async () => null,
  );
}

export interface Broadcast {
  content?: string;
  threadIds: string[];
  route?: { provider_id: string; model: string; effort: string };
}

/** One message, another model, or both, for several threads at once. */
export async function broadcast(leaderId: string, { content, threadIds, route }: Broadcast, titleOf: (threadId: string) => string): Promise<BroadcastResult[]> {
  return newer(
    "broadcast",
    async () => (await post<{ sent: BroadcastResult[] }>(`/api/threads/${id(leaderId)}/broadcast`, { content, thread_ids: threadIds, ...route, when_busy: "deliver" })).sent,
    () =>
      Promise.all(
        threadIds.map(async (thread_id): Promise<BroadcastResult> => {
          const told = { thread_id, title: titleOf(thread_id) };
          try {
            if (route) await api.updateThread(thread_id, route);
            if (!content) return { ...told, status: "rerouted" };
            // Reaches one at work in the middle of its reply, and starts one that rests.
            const { mode } = await api.steerThread(thread_id, { content, ...route });
            return { ...told, status: mode === "started" ? "delivered" : mode === "queued" ? "queued" : "steered" };
          } catch (err) {
            return { ...told, status: "error", error: errorText(err) };
          }
        }),
      ),
  );
}

/**
 * Stops threads and, with them, the agents named. Stopping twice does no harm, and an older daemon ignores `cascade`,
 * so everything under the thread is named as well.
 */
export async function stopThreads(threadIds: string[], lanes: { project_id: string; id: string }[], cascade: boolean): Promise<void> {
  const stopped = await Promise.allSettled([
    ...threadIds.map(async (thread) => {
      await arrived(thread);
      return post(`/api/threads/${id(thread)}/stop`, { cascade, stopped_by: "person" });
    }),
    ...lanes.map((lane) => api.cancelLane(lane.project_id, lane.id)),
  ]);
  const failed = stopped.find((one) => one.status === "rejected");
  if (failed) throw failed.reason;
}

export interface AgentOutput {
  text: string;
  changedFiles: string[];
}

/** What an agent said last, or the whole of its report. */
export function agentOutput(projectId: string, laneId: string): Promise<AgentOutput> {
  type Said = { role: string; content: string };
  const read = (messages: Said[], receipt?: { summary?: string; changed_files?: string[] } | null): AgentOutput => ({
    text: receipt?.summary || messages.findLast((message) => message.role === "assistant" && message.content.trim())?.content || "",
    changedFiles: receipt?.changed_files ?? [],
  });
  return newer(
    "subagents",
    async () => {
      const found = await jsonFetch<{ messages: Said[]; receipt?: { summary?: string; changed_files?: string[] } | null }>(`/api/projects/${id(projectId)}/subagents/${id(laneId)}`);
      return read(found.messages, found.receipt);
    },
    async () => {
      const found = await api.laneTimeline(projectId, laneId);
      return read(found.timeline as TimelineItem[], found.lane.receipt);
    },
  );
}

/** Below this share of a plan, it is running low. */
export const LOW = 15;

const statusOf = (left: number | null): ProviderHeadroom["status"] => (left === null ? "unknown" : left <= 0 ? "exhausted" : left < LOW ? "low" : "available");

/** The limits that the usage page shows, as headroom. The window with the least left decides. */
export function headroomFromPlans(plans: Plan[]): ProviderHeadroom[] {
  // The page also shows balances and computers. An older server names no kind, because it has only plans.
  const own = plans.filter((plan) => (plan.kind ?? "plan") === "plan" && plan.status !== "signed_out");
  return own.map((plan) => {
    const windows = plan.windows.map((window) => ({ label: window.label, remaining_pct: window.left_percent, reset_at: window.resets_at }));
    // The limit of a single model doesn't stop the others.
    const general = plan.windows.flatMap((window, i) => (window.model ? [] : windows[i]));
    const tightest = general.sort((a, b) => a.remaining_pct - b.remaining_pct)[0];
    const left = tightest?.remaining_pct ?? null;
    return { provider_id: plan.id, name: plan.name ?? plan.id, status: statusOf(left), remaining_pct: left, reset_at: tightest?.reset_at, windows, subscriptions: plan.subscriptions };
  });
}

/** What the plans have left that the person is signed in to. */
export function headroom(signal?: AbortSignal): Promise<ProviderHeadroom[]> {
  return newer(
    "headroom",
    async () => (await jsonFetch<{ providers: ProviderHeadroom[] }>("/api/usage/headroom", { signal })).providers.filter((one) => one.signed_in !== false),
    async () => headroomFromPlans((await usageApi.plans(signal)).plans),
  );
}

/** Every request for approval that waits, in any thread. */
export const pendingApprovals = (signal?: AbortSignal) => jsonFetch<{ approvals: ApprovalRequest[] }>("/api/approvals", { signal }).then((found) => found.approvals);

/** What a thread said last. */
export async function lastWords(threadId: string): Promise<string> {
  const state = await api.threadState(threadId, 30);
  return state.timeline.findLast((item) => item.role === "assistant" && item.content.trim())?.content.trim() ?? "";
}

/**
 * Sends a thread the message that it failed on once more, as it was: its pictures and files are in the text, and so is
 * who wrote it. What an agent or a website wrote doesn't become the person's own words.
 */
export async function retryThread(threadId: string): Promise<void> {
  const last = await lastRequest(threadId);
  if (!last?.content.trim()) throw new Error("There is no message to send again.");
  // Of a pull request or an issue the chat shows a line, and the agent got all of it.
  const { sent } = readTurnMeta(last.metadata_json);
  const by_agent = Boolean(sent) || bySender(last.content).every((part) => part.from !== null);
  await api.sendThreadMessage(threadId, { content: sent || last.content, by_agent });
}
