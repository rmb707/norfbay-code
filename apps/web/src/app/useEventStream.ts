import { devicesChanged } from "../notices/Devices";
import { REVIEWS_CHANGED } from "../review/aiReview";
import { useEffect, useRef, useState } from "react";
import type { ActionRun } from "../actions/actions";
import { api, errorText, inPlaceOf } from "../api";
import type { BtwSideItem } from "../components/BtwSideCard";
import { hostWindow, windowIsWatched } from "../deepLinks";
import { openEventSocket } from "../eventSocket";
import { applyEvent, partialTurn } from "../liveTurn";
import { loadShortcuts } from "../keyboard/keys";
import { isPutOff } from "../snooze";
import { startOutbox } from "../outbox";
import { crewMovedOn, loadCrew } from "../crew/crew";
import { environmentChanged } from "../components/EnvironmentPicker";
import type { Goal, Automation, BackgroundTask, StreamEvent, ThreadLiveStatus } from "../types";
import type { ThreadPlan } from "../components/PlanCard";
import { learnFavoriteModels, type FavoriteModel } from "../favoriteModels";
import { projectName } from "../modelLabels";
import { tellRuleRuns } from "../threadRules";
import { useStableHandlers } from "../hooks/useStableHandlers";
import { mutedNow } from "../notices/alerts";
import { useNotices } from "../notices/useNotices";
import { LINK, PANE, EMBEDDED } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useTurns } from "./useTurns";
import type { useSidePanel } from "./useSidePanel";
import type { useTimeline } from "./useTimeline";
import type { useThreadActions } from "./useThreadActions";
import type { useRefresh } from "./useRefresh";

/** The one socket that carries the events of every thread, and what each event changes. */
export function useEventStream({
  notify, readOut, activeArenaIdRef, openSettingsTab, closeSecretPrompt, selectedThreadIdRef, selectedLaneIdRef,
  selectedThreadId, treeRef, editTreeThread, news, answers, threadStateRef, threadStateCacheRef, editThreadState, setSys,
  addSavedMessages, pendingEventsRef, turnsRef, setTurn, joinThread, endTurn, dropMessage, splitShownRef, splitShown, led,
  setBtwByThread, refreshNow, showNewsSoon, refreshAllSoon, refreshShown, refreshAll, refreshStatusNow, threadTitle, openById,
  loadArena,
}: Pick<ReturnType<typeof useNotify>, "notify" | "readOut"> &
  Pick<ReturnType<typeof useDialogs>, "activeArenaIdRef" | "openSettingsTab" | "closeSecretPrompt"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef" | "selectedLaneIdRef" | "selectedThreadId"> &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "treeRef" | "editTreeThread" | "news" | "answers" | "threadStateRef" | "threadStateCacheRef" | "editThreadState"
    | "setSys" | "addSavedMessages"
  > &
  Pick<ReturnType<typeof useTurns>, "pendingEventsRef" | "turnsRef" | "setTurn" | "joinThread" | "endTurn" | "dropMessage"> &
  Pick<ReturnType<typeof useSidePanel>, "splitShownRef" | "splitShown"> &
  Pick<ReturnType<typeof useTimeline>, "led"> &
  Pick<ReturnType<typeof useThreadActions>, "setBtwByThread"> &
  Pick<
    ReturnType<typeof useRefresh>,
    "refreshNow" | "showNewsSoon" | "refreshAllSoon" | "refreshShown" | "refreshAll" | "refreshStatusNow"
  > &
  {
  threadTitle: (tid: string) => string;
  openById: (id: string) => void;
  loadArena: (id: string, quiet?: boolean) => Promise<void>;
}) {
  const threadIsOpen = (tid: string) =>
    selectedThreadIdRef.current === tid || splitShownRef.current.includes(tid);
  const threadIsWatched = (tid: string) => threadIsOpen(tid) && windowIsWatched();
  /** The host window speaks for its panes; a popped-out pane only for its own thread. */
  const alertsBelongElsewhere = (tid: string) =>
    PANE && (hostWindow() !== null || tid !== LINK.threadId);
  const notices = useNotices({
    threads: () => [selectedThreadIdRef.current, ...splitShownRef.current].filter((id) => id !== null),
    send: (text) => eventSocketRef.current?.send(text),
    say: (text, failed) => notify(text, { tone: failed ? "danger" : "default" }),
  });

  /** Mark a thread in the sidebar and say so in this window. The daemon tells people who look elsewhere. */
  const announce = (
    tid: string,
    status: "input" | "approval" | "done" | "attention" | "error",
    detail: string,
    alert: { headline: string; body: string; action: string; durationSecs?: number },
    isNew = false,
  ) => {
    const node = treeRef.current.find((n) => n.threads.some((tn) => tn.thread.id === tid));
    if (!isNew) editTreeThread(tid, { live_status: status, live_detail: detail });
    if (alertsBelongElsewhere(tid)) return;
    // A thread that was just opened: the list has it in a moment, and says whose it is and whether this still holds.
    if (!node && !isNew) return void window.setTimeout(() => announce(tid, status, detail, alert, true), 1500);
    if (isNew && node?.threads.find((tn) => tn.thread.id === tid)?.live_status !== status) return;
    const thread = node?.threads.find((tn) => tn.thread.id === tid)?.thread;
    const label = thread ? `${projectName(node!.project.title)} / ${thread.title}` : "A thread";
    if (threadIsOpen(tid)) {
      readOut(`The agent ${alert.headline}. ${alert.body}`);
      return;
    }
    // Its question shows in the message box of the thread that leads it.
    if (status === "input" && led.some((tn) => tn.thread.id === tid)) return;
    if ((status === "done" && ((alert.durationSecs ?? 0) < 15 || isPutOff(thread))) || mutedNow(tid, node?.project.id ?? "")) return;
    notify(`${label} ${alert.headline}`, {
      tone: status === "error" ? "danger" : status === "done" ? "success" : "warning",
      actionLabel: alert.action,
      onAction: () => openById(tid),
    });
  };
  /** Threads whose stream has ended, but whose `turn_complete` is still to come. */
  const endingRef = useRef(new Set<string>());
  const flushTimersRef = useRef<{ shown?: number; others?: number; shownRaf?: number }>({});
  /** Coalesced /btw token deltas so streaming side questions don't re-render App on every token. */
  const btwPendingRef = useRef(new Map<string, Map<string, string>>());
  const btwFlushTimerRef = useRef<number | undefined>(undefined);
  const flushBtwDeltas = () => {
    window.clearTimeout(btwFlushTimerRef.current);
    btwFlushTimerRef.current = undefined;
    if (btwPendingRef.current.size === 0) return;
    const batch = btwPendingRef.current;
    btwPendingRef.current = new Map();
    setBtwByThread((prev) => {
      const next = { ...prev };
      for (const [tid, byBid] of batch) {
        const list = next[tid];
        if (!list) continue;
        next[tid] = list.map((x) => {
          const delta = byBid.get(x.id);
          return delta ? { ...x, answer: x.answer + delta } : x;
        });
      }
      return next;
    });
  };
  /** Take in the stream events that arrived, for the thread on screen or for background threads. */
  const flushEvents = (which: "shown" | "others") => {
    if (which === "shown" && flushTimersRef.current.shownRaf !== undefined) {
      window.cancelAnimationFrame(flushTimersRef.current.shownRaf);
      flushTimersRef.current.shownRaf = undefined;
    }
    window.clearTimeout(flushTimersRef.current[which]);
    flushTimersRef.current[which] = undefined;
    for (const [tid, events] of pendingEventsRef.current) {
      const isShown = tid === selectedThreadIdRef.current;
      if (which === "shown" && !isShown) continue;
      if (which === "others" && isShown) continue;
      const turn = turnsRef.current[tid];
      // A new run waits a moment for the last reply to be on screen as a saved message.
      if (turn?.replaceSince && Date.now() - turn.replaceSince < 3000) {
        flushSoon(which);
        continue;
      }
      pendingEventsRef.current.delete(tid);
      setTurn(tid, events.reduce(applyEvent, turn ?? partialTurn(tid)));
    }
  };
  // Text is taken in on animation frame for the visible thread, and gently coalesced for background ones.
  const flushSoon = (which: "shown" | "others") => {
    if (which === "shown") {
      if (flushTimersRef.current.shownRaf !== undefined || flushTimersRef.current.shown !== undefined) return;
      if (typeof window.requestAnimationFrame === "function" && !document.hidden) {
        flushTimersRef.current.shownRaf = window.requestAnimationFrame(() => {
          flushTimersRef.current.shownRaf = undefined;
          flushEvents("shown");
        });
      } else {
        flushTimersRef.current.shown = window.setTimeout(() => flushEvents("shown"), 65);
      }
      return;
    }
    flushTimersRef.current.others ??= window.setTimeout(() => flushEvents("others"), 450);
  };

  /** Events were missed. What the daemon has now replaces every running turn. */
  const catchUp = () => {
    pendingEventsRef.current.clear();
    endingRef.current.clear();
    for (const [tid, turn] of Object.entries(turnsRef.current)) {
      setTurn(tid, tid === selectedThreadIdRef.current ? { ...turn, replaceSince: Date.now() } : null);
    }
    void refreshNow();
    void loadCrew().catch(() => {});
    devicesChanged();
  };

  const onEventMessage = (data: string) => {
    const env = JSON.parse(data) as {
      thread_id?: string;
      project_id?: string;
      event?:
        | StreamEvent
        | {
            type:
              | "stopped"
              | "turn_complete"
              | "question_closed"
              | "queue_updated"
              | "thread_updated"
              | "thread_woke"
              | "rule_ran"
              | "resync"
              | "chats_restored"
              | "pull_requests_changed"
              | "code_reviews_changed"
              | "lane_updated"
              | "crew_updated"
              | "devices_changed"
              | "environment"
              | "crew_answered"
              | "btw_started"
              | "btw_delta"
              | "btw_done"
              | "btw_error"
              | "secret_prompt_requested"
              | "secret_prompt_resolved"
              | "sign_ins_changed"
              | "spending_warning"
              | "shortcuts_changed"
              | "favorite_models_changed"
              | "swarm_updated"
              | "memories_changed"
              | "workspace_diff_updated"
              | "thread_compacted"
              | "settings_updated"
              | "approval_decided"
              | "goal_updated"
              | "plan_updated"
              | "arena_updated"
              | "goal_checking"
              | "turn_waits"
              | "background_changed"
              | "activity"
              | "list_changed"
              | "thread_shown"
              | "message_taken_back"
              | "automation_updated"
              | "watched"
              | "action_run_changed";
            automation?: Automation;
            tasks?: BackgroundTask[];
            favorite_models?: FavoriteModel[];
            suggested?: { id: string; title: string }[];
            goal?: Goal | null;
            plan?: ThreadPlan | null;
            arena_id?: string;
            id?: string;
            run?: ActionRun;
            prompt_id?: string;
            ok?: boolean;
            lane_id?: string;
            of?: string;
            status?: string;
            live_activity?: string;
            provider_id?: string;
            root?: string;
            additions?: number;
            deletions?: number;
            files?: number;
            btw_id?: string;
            question?: string;
            answer?: string;
            title?: string;
            text?: string;
            model?: string;
            error?: string;
            name?: string;
            failed?: boolean;
            awaiting_approval?: boolean;
            needs_input?: boolean;
            attention?: "input" | "approval" | "done" | "attention" | "error";
            detail?: string;
            timed?: boolean;
          };
    };
    const tid = env.thread_id || "";
    const ev = env.event;
    if (!ev || notices.take(ev)) return;

    if (ev.type === "watched") {
      const thread = treeRef.current.flatMap((node) => node.threads).find((tn) => tn.thread.id === tid)?.thread;
      if (threadIsWatched(tid) || alertsBelongElsewhere(tid) || isPutOff(thread) || mutedNow(tid, env.project_id ?? "")) return;
      notify(ev.title!, { actionLabel: "Open", onAction: () => openById(tid) });
      return;
    }

    if (ev.type === "btw_started" && tid && ev.btw_id) {
      const bid = ev.btw_id;
      setBtwByThread((prev) => {
        const list = prev[tid] ?? [];
        if (list.some((x) => x.id === bid)) return prev;
        const next: Record<string, BtwSideItem[]> = {
          ...prev,
          [tid]: [
            ...list.slice(-19),
            {
              id: bid,
              question: ev.question ?? "",
              status: "running",
              answer: "",
              model: ev.model,
              startedAt: Date.now(),
            },
          ],
        };
        const keys = Object.keys(next);
        if (keys.length > 20) {
          for (const oldKey of keys.slice(0, keys.length - 20)) {
            if (oldKey !== tid && oldKey !== selectedThreadIdRef.current) delete next[oldKey];
          }
        }
        return next;
      });
      return;
    }
    if (ev.type === "btw_delta" && tid && ev.btw_id) {
      const bid = ev.btw_id;
      const chunk = ev.text ?? "";
      if (chunk) {
        let byBid = btwPendingRef.current.get(tid);
        if (!byBid) {
          byBid = new Map();
          btwPendingRef.current.set(tid, byBid);
        }
        byBid.set(bid, (byBid.get(bid) ?? "") + chunk);
        btwFlushTimerRef.current ??= window.setTimeout(flushBtwDeltas, 60);
      }
      return;
    }
    if (ev.type === "btw_done" && tid && ev.btw_id) {
      flushBtwDeltas();
      const bid = ev.btw_id;
      setBtwByThread((prev) => ({
        ...prev,
        [tid]: (prev[tid] ?? []).map((x) =>
          x.id === bid
            ? {
                ...x,
                status: "done",
                answer: ev.answer || x.answer,
                model: ev.model || x.model,
                finishedAt: Date.now(),
              }
            : x,
        ),
      }));
      return;
    }
    if (ev.type === "btw_error" && tid && ev.btw_id) {
      const bid = ev.btw_id;
      setBtwByThread((prev) => ({
        ...prev,
        [tid]: (prev[tid] ?? []).map((x) =>
          x.id === bid
            ? {
                ...x,
                status: "error",
                error: ev.error || "Side question failed",
                finishedAt: Date.now(),
              }
            : x,
        ),
      }));
      return;
    }

    if (ev.type === "environment") {
      if (env.thread_id) environmentChanged(env.thread_id);
      return;
    }

    if (ev.type === "devices_changed") {
      devicesChanged();
      return;
    }

    if (ev.type === "crew_updated") {
      void loadCrew().catch(() => {});
      return;
    }

    if (ev.type === "crew_answered") {
      if (threadIsOpen(tid)) readOut(`${ev.name} ${ev.failed ? "could not finish" : "answered"}`);
      else if (!alertsBelongElsewhere(tid) && !mutedNow(tid, env.project_id ?? "")) {
        notify(`${ev.name} ${ev.failed ? "could not finish" : "answered"} in “${threadTitle(tid)}”`, {
          tone: ev.failed ? "danger" : "success",
          actionLabel: "Open",
          onAction: () => openById(tid),
        });
      }
      return;
    }

    if (ev.type === "activity") {
      // Whoever sees a reply end has read it. Its "turn_complete" tells the daemon so.
      const read = ev.status === "done" && threadIsWatched(ev.of!);
      news.thread(ev.of!, answers.ask(), read || !ev.status ? null : (ev.status as ThreadLiveStatus), ev.detail ?? null);
      showNewsSoon();
      return;
    }

    if (ev.type === "lane_updated") {
      crewMovedOn(ev);
      const id = ev.lane_id!;
      // With a model it begins something. Otherwise a helper at work only says what it does now.
      if (ev.status === "running" && ev.live_activity && !ev.provider_id) {
        const isListed = treeRef.current.some((node) => node.threads.some((tn) => tn.lanes.some((lane) => lane.id === id && lane.status === "running")));
        const wasHeardOf = news.helper(id, answers.ask(), ev.live_activity);
        showNewsSoon();
        // The answer that should have brought it into the open thread can get lost.
        const shown = threadStateRef.current;
        const isMissing = shown?.thread.id === tid && !shown.lanes.some((lane) => lane.id === id);
        if (!isMissing && (isListed || wasHeardOf)) return;
      } else {
        news.forgetHelper(id);
      }
      refreshAllSoon();
      if (!tid || tid === selectedThreadIdRef.current || selectedLaneIdRef.current === id) {
        void refreshShown();
      } else {
        threadStateCacheRef.current.delete(tid);
      }
      return;
    }

    if (ev.type === "list_changed") {
      refreshAllSoon();
      void refreshShown();
      return;
    }

    if (ev.type === "swarm_updated") {
      window.dispatchEvent(
        new CustomEvent("nb-swarm-updated", {
          detail: { project_id: env.project_id },
        }),
      );
      return;
    }

    if (ev.type === "memories_changed") {
      window.dispatchEvent(new CustomEvent("nb-memories-changed"));
      const [memory] = ev.suggested ?? [];
      if (memory && tid === selectedThreadIdRef.current && !EMBEDDED) {
        notify(`Should agents remember this? ${memory.title}`, {
          durationMs: 10_000,
          actionLabel: "Remember",
          onAction: () =>
            void api.updateMemory(memory.id, { status: "active" }).then(
              ({ replaced }) => notify(inPlaceOf("Remembered", replaced)),
              (e) => notify(`Could not remember it: ${errorText(e)}`, { tone: "danger" }),
            ),
        });
      }
      return;
    }

    if (ev.type === "automation_updated") {
      window.dispatchEvent(new CustomEvent("nb-automation-updated", { detail: ev.automation }));
      return;
    }

    if (ev.type === "rule_ran") {
      void refreshAll();
      if (!PANE) void tellRuleRuns(notify).catch(() => {});
      return;
    }

    if (ev.type === "thread_woke") {
      void refreshAll();
      if (ev.timed && !alertsBelongElsewhere(tid) && !mutedNow(tid, env.project_id ?? "")) {
        notify(`“${ev.title}” is back from snooze`, { tone: "accent", actionLabel: "Open", onAction: () => openById(tid) });
      }
      return;
    }

    if (ev.type === "action_run_changed") {
      window.dispatchEvent(new CustomEvent("nb-action-run", { detail: ev.run }));
      return;
    }

    if (ev.type === "settings_updated") {
      void refreshStatusNow();
      return;
    }

    if (ev.type === "thread_updated" || ev.type === "approval_decided") refreshAllSoon();
    if (ev.type === "thread_updated" || ev.type === "thread_compacted" || ev.type === "queue_updated" || ev.type === "approval_decided") {
      if (tid && selectedThreadIdRef.current === tid) void refreshShown();
      else threadStateCacheRef.current.delete(tid);
      return;
    }

    if (ev.type === "goal_updated") {
      editThreadState(tid, (st) => ({ ...st, goal: ev.goal }));
      return;
    }

    if (ev.type === "plan_updated" && tid && ev.plan) {
      const updatedPlan = ev.plan;
      editThreadState(tid, (st) => ({
        ...st,
        active_plan: updatedPlan,
      }));
      return;
    }

    if (ev.type === "arena_updated") {
      if (ev.arena_id && ev.arena_id === activeArenaIdRef.current) {
        void loadArena(ev.arena_id, true);
      }
      refreshAllSoon();
      return;
    }

    if (ev.type === "workspace_diff_updated") {
      news.folder(ev.root!, answers.ask(), { lines_added: ev.additions, lines_deleted: ev.deletions, changed_files: ev.files });
      showNewsSoon();
      return;
    }

    if (ev.type === "thread_shown") {
      joinThread(tid);
      return;
    }

    if (ev.type === "resync") {
      catchUp();
      return;
    }

    // Everything on the page may be another chat now, or none.
    if (ev.type === "chats_restored") {
      if (EMBEDDED) return;
      sessionStorage.setItem("nb-code-chats-restored", "1");
      window.location.reload();
      return;
    }

    if (ev.type === "code_reviews_changed") {
      window.dispatchEvent(new CustomEvent(REVIEWS_CHANGED, { detail: { projectId: env.project_id } }));
      return;
    }

    if (ev.type === "pull_requests_changed") {
      window.dispatchEvent(new CustomEvent("nb-pull-requests-changed", { detail: { threadId: tid } }));
      return;
    }

    if (ev.type === "spending_warning" && ev.text && !EMBEDDED) {
      notify(ev.text, { tone: "warning", actionLabel: "Limits", onAction: () => openSettingsTab("usage", undefined, "Spending limits"), durationMs: 20_000 });
      return;
    }
    if (ev.type === "shortcuts_changed") {
      if (!EMBEDDED) void loadShortcuts().catch(() => {});
      return;
    }
    if (ev.type === "favorite_models_changed") {
      answers.outdate("workspace");
      learnFavoriteModels(ev.favorite_models);
      return;
    }
    if (ev.type === "sign_ins_changed") {
      void refreshAll();
      return;
    }

    // A status that was asked for earlier doesn't know of this yet. It would open or close the window wrongly.
    if (ev.type === "secret_prompt_requested" || ev.type === "secret_prompt_resolved") answers.outdate("status");

    if (ev.type === "secret_prompt_requested" && !EMBEDDED) {
      void api
        .secretPromptsList()
        .then((res) => {
          const prompts = res.prompts ?? [];
          setSys((prev) =>
            prev ? { ...prev, pending_secret_prompts: prompts } : prev,
          );
        })
        .catch(() => {});
      void refreshAll();
      return;
    }

    if (ev.type === "secret_prompt_resolved") {
      closeSecretPrompt(ev.prompt_id!);
      setSys((prev) =>
        prev ? { ...prev, pending_secret_prompts: prev.pending_secret_prompts?.filter((p) => p.id !== ev.prompt_id) } : prev,
      );
      void refreshAll();
      return;
    }
    // "question_closed": a question from outside, in a chat where no reply is running.
    // "goal_checking": the turn ended, and a check decides whether the agent goes on.
    // "turn_waits": it ended and needs nobody: its work goes on, or it only said how things stand.
    const quiet = ev.type === "question_closed" || ev.type === "goal_checking" || ev.type === "turn_waits";
    if (quiet || ev.type === "stopped" || ev.type === "turn_complete") {
      if (!tid) return;
      // Read before the turn is put away: a joined run began before our first event.
      const run = threadStateRef.current?.active_run;
      const startedAt =
        (run?.thread_id === tid ? run.started_at_ms : 0) || turnsRef.current[tid]?.startedAt;
      flushEvents(tid === selectedThreadIdRef.current ? "shown" : "others");
      pendingEventsRef.current.delete(tid);
      // The daemon looks at the changed files before it reports the end. The next turn may be
      // under way by then, and this is not its end.
      const late = (ev.type === "turn_complete" || ev.type === "goal_checking" || ev.type === "turn_waits") && endingRef.current.delete(tid);
      const turn = turnsRef.current[tid];
      if (!(late && turn && !turn.over)) endTurn(tid, true);
      answers.outdate(tid);
      if (tid === selectedThreadIdRef.current) void refreshShown();
      else threadStateCacheRef.current.delete(tid);
      if (!quiet && threadIsWatched(tid)) {
        readOut(
          ev.type === "stopped" ? "Stopped"
            : ev.attention === "input" || ev.attention === "approval" ? "The agent needs your answer"
            : ev.ok === false ? "The reply failed"
            : "Reply finished",
        );
      }
      // One that tries again by itself goes on saying so.
      if (ev.type === "turn_waits" && (ev.attention as ThreadLiveStatus | undefined) !== "waiting" && threadIsWatched(tid)) {
        editTreeThread(tid, { live_status: "idle", live_detail: null });
        void api.ackThread(tid).catch(() => {});
      }
      if (ev.type === "turn_complete") {
        const status = ev.attention ?? (ev.ok === false ? "error" : "done");
        const detail =
          ev.detail ??
          {
            input: "Needs your input",
            approval: "Needs approval",
            attention: "Needs you",
            error: "The turn failed",
            done: "Reply ready",
          }[status];
        if (!threadIsWatched(tid)) {
          announce(tid, status, detail, {
            headline: status === "error" ? "failed" : status === "done" ? "finished" : "needs you",
            body: detail,
            action: "Open",
            durationSecs: startedAt ? (Date.now() - startedAt) / 1000 : undefined,
          });
        } else {
          if (status === "done") {
            editTreeThread(tid, { live_status: "idle", live_detail: null });
            void api.ackThread(tid).catch(() => {});
          } else {
            editTreeThread(tid, { live_status: status, live_detail: detail });
          }
        }
        window.dispatchEvent(
          new CustomEvent("nb-turn-complete", {
            detail: { projectId: env.project_id, threadId: tid },
          }),
        );
      }
      refreshAllSoon();
      return;
    }

    if (!tid) return;
    if (ev.type === "background_changed") {
      const tasks = ev.tasks ?? [];
      editThreadState(tid, (st) => ({ ...st, background: tasks }));
      editTreeThread(tid, { left_running: tasks.map((task) => task.what) });
      return;
    }
    if (ev.type === "message_taken_back") {
      dropMessage(tid, ev.id!);
      return;
    }
    if (ev.type === "meta" && ev.started) {
      // Another window, an automation or an agent may have sent the message, and in a new thread.
      refreshAllSoon();
      if (tid === selectedThreadIdRef.current) void refreshShown();
    }
    // The list also has the question of a thread that another one leads.
    if (ev.type === "user_input_required" || ev.type === "user_input_resolved") refreshAllSoon();
    // Whichever thread is open shows what waits for an approval anywhere.
    if (ev.type === "approval_required") void refreshShown();
    if (ev.type === "done") endingRef.current.add(tid);
    // It is no part of a turn, so none begins with it.
    if (ev.type === "told") return addSavedMessages(tid, [ev.message]);
    if (ev.type === "steer_queued") addSavedMessages(tid, [ev.message]);
    if (ev.type === "steer_applied") addSavedMessages(tid, ev.parts ?? []);
    if (ev.type === "user_input_resolved") addSavedMessages(tid, [...(ev.parts ?? []), ev.message]);
    const queue = pendingEventsRef.current.get(tid) ?? [];
    queue.push(ev as StreamEvent);
    pendingEventsRef.current.set(tid, queue);
    const which = tid === selectedThreadIdRef.current ? "shown" : "others";
    // Text can wait for the next batch. Steps, questions and endings show at once.
    if (/_delta$|^(meta|usage|context|plan_update|note)$/.test(ev.type)) flushSoon(which);
    else flushEvents(which);
    if (ev.type === "user_input_required") {
      announce(tid, "input", "Needs your input", {
        headline: "needs your input",
        body: ev.question.slice(0, 120),
        action: "Answer",
      });
    } else if (ev.type === "approval_required") {
      announce(tid, "approval", `Approve ${ev.approval.tool_name}`, {
        headline: "needs approval",
        body: ev.approval.reason || ev.approval.tool_name,
        action: "Review",
      });
    } else if (ev.type === "steer_queued" || ev.type === "steer_applied") {
      if (which === "shown") void refreshShown();
      else threadStateCacheRef.current.delete(tid);
    }
  };

  const [offline, setOffline] = useState(false);
  const connectedOnceRef = useRef(false);
  const eventSocketRef = useRef<ReturnType<typeof openEventSocket> | null>(null);
  // The daemon tells this window all about these threads, and little about the others. Every connection has to hear it anew.
  const sayShown = () => {
    const threads = [selectedThreadId, ...splitShown].filter(Boolean);
    eventSocketRef.current?.send(JSON.stringify({ type: "subscribe", threads }));
  };
  const onEventSocket = useStableHandlers({
    onMessage: onEventMessage,
    onUp: () => {
      setOffline(false);
      sayShown();
      outboxRef.current?.now();
      notices.connected();
      if (!connectedOnceRef.current) {
        connectedOnceRef.current = true;
        return;
      }
      window.dispatchEvent(new CustomEvent("nb-daemon-reconnected"));
      catchUp();
    },
    onDown: () => setOffline(true),
  });
  // One socket carries the events of every thread and project.
  useEffect(() => {
    const socket = openEventSocket(onEventSocket);
    eventSocketRef.current = socket;
    return () => {
      socket.close();
      if (flushTimersRef.current.shownRaf !== undefined) window.cancelAnimationFrame(flushTimersRef.current.shownRaf);
      window.clearTimeout(flushTimersRef.current.shown);
      window.clearTimeout(flushTimersRef.current.others);
      window.clearTimeout(btwFlushTimerRef.current);
    };
  }, []);

  useEffect(sayShown, [selectedThreadId, splitShown]);

  const outboxRef = useRef<ReturnType<typeof startOutbox> | null>(null);

  return { threadIsOpen, offline, eventSocketRef, outboxRef };
}
