import { useState } from "react";
import { ArrowRight, BookOpen, Bot, Lightbulb, ListTodo, MessageSquarePlus, Radar, Sparkles, X, type LucideIcon } from "lucide-react";
import type { AutonomyPolicy, MasterBoard, QueuedThought } from "../types";
import { InlineRename } from "./SidebarThread";
import { SwarmBoardPanel } from "./SwarmBoardPanel";
import { Tooltip } from "./Tooltip";

export type BoardContent = Pick<MasterBoard, "focus" | "thoughts" | "next_up" | "learned">;
type ListName = "thoughts" | "next_up" | "learned";

const ACTION =
  "inline-flex items-center gap-1.5 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2.5 py-1.5 text-xs text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40";

function EntryButton({ label, Icon, danger, data, onClick }: { label: string; Icon: LucideIcon; danger?: boolean; data?: string; onClick: () => void }) {
  return (
    <Tooltip label={label} side="top">
      <button
        type="button"
        data-board-action={data}
        onClick={onClick}
        className={`inline-flex shrink-0 items-center justify-center rounded p-1 touch:size-11 text-[var(--fg-subtle)] hover:bg-[var(--surface-active)] ${danger ? "hover:text-[var(--danger)]" : "hover:text-[var(--accent)]"}`}
      >
        <Icon className="h-3 w-3" />
      </button>
    </Tooltip>
  );
}

function BoardList({
  title,
  Icon,
  tone,
  entries,
  addLabel,
  onAdd,
  onRemove,
  actions = [],
  children,
}: {
  title: string;
  Icon: LucideIcon;
  tone: string;
  entries: string[];
  addLabel: string;
  onAdd: (text: string) => Promise<boolean>;
  onRemove: (entry: string) => void;
  actions?: { id: string; label: string; Icon: LucideIcon; run: (entry: string) => void }[];
  children?: React.ReactNode;
}) {
  const [draft, setDraft] = useState("");
  return (
    <section aria-label={title} className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
      <h3 className="mb-1.5 flex items-center gap-1.5 text-xs font-semibold text-[var(--fg)]">
        <Icon className="h-3 w-3" style={{ color: tone }} />
        {title}
      </h3>
      <div className="space-y-1.5 text-xs">
        {children}
        {entries.map((entry, i) => (
          <div key={`${i}:${entry}`} className="flex items-start justify-between gap-1 rounded-md px-1.5 py-0.5 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]">
            <span className="min-w-0 flex-1 break-words py-0.5">{entry}</span>
            {actions.map((action) => <EntryButton key={action.id} data={action.id} label={action.label} Icon={action.Icon} onClick={() => action.run(entry)} />)}
            <EntryButton label="Remove" Icon={X} danger onClick={() => onRemove(entry)} />
          </div>
        ))}
        <input
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={async (e) => {
            const text = draft.trim();
            if (e.key !== "Enter" || e.nativeEvent.isComposing || !text) return;
            if (await onAdd(text)) setDraft((now) => (now.trim() === text ? "" : now));
          }}
          aria-label={addLabel}
          placeholder={`${addLabel}…`}
          className="mt-1 w-full rounded-md border border-[var(--border)] bg-[var(--bg)] px-2 py-1.5 text-xs text-[var(--fg)] placeholder-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none"
        />
      </div>
    </section>
  );
}

/** What the project's master agent works from: its focus, thoughts, next tasks and lessons. */
export function MasterBoardStrip({
  projectId,
  board,
  queuedThoughts,
  epochNumber,
  policy,
  sweeping,
  onPolicyChange,
  onSweep,
  onRollover,
  onDeleteThought,
  onSendQueuedNow,
  onDispatchTask,
  onDispatchThread,
  onChangeBoard,
}: {
  projectId: string;
  board: MasterBoard | null | undefined;
  queuedThoughts: QueuedThought[];
  epochNumber: number;
  policy: AutonomyPolicy;
  sweeping: boolean;
  onPolicyChange: (p: AutonomyPolicy) => void;
  onSweep: () => void;
  onRollover: () => void;
  onDeleteThought: (id: string) => void;
  onSendQueuedNow: () => void;
  onDispatchTask: (task: string) => void;
  /** Opens a thread of its own for a task, led by the Master. */
  onDispatchThread: (task: string, taskId?: string) => Promise<void>;
  /** Applies a change to the board as it is now. False when it could not be saved. */
  onChangeBoard: (change: (board: BoardContent) => BoardContent) => Promise<boolean>;
}) {
  const [view, setView] = useState<"board" | "shared" | "mission">("board");
  const [editingFocus, setEditingFocus] = useState(false);
  const focus = board?.focus.trim() ?? "";

  const add = (list: ListName) => (text: string) => onChangeBoard((now) => ({ ...now, [list]: [...now[list], text] }));
  const without = (entries: string[], entry: string) => entries.filter((_, i) => i !== entries.indexOf(entry));
  const remove = (list: ListName) => (entry: string) => void onChangeBoard((now) => ({ ...now, [list]: without(now[list], entry) }));

  return (
    <div className={`@container ${view === "mission" ? "max-h-[68vh]" : "max-h-[42vh]"} min-w-0 shrink-0 overflow-y-auto border-b border-[var(--border)] bg-[var(--surface)]/75 px-5 py-3.5 backdrop-blur-sm`}>
      <div className="mx-auto max-w-[48rem] space-y-3 text-xs">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 flex-1 basis-64 items-center gap-2">
            <div role="group" aria-label="Board view" className="inline-flex max-w-full flex-wrap items-center rounded-lg border border-[var(--border)] bg-[var(--bg)] p-0.5 text-[11px]">
              {([["board", "Board"], ["mission", "Mission Control"], ["shared", "Shared by agents"]] as const).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  aria-pressed={view === id}
                  onClick={() => setView(id)}
                  className={`rounded-md px-2 py-0.5 font-medium transition-colors ${view === id ? "bg-[var(--surface-active)] text-[var(--fg)]" : "text-[var(--fg-subtle)] hover:text-[var(--fg-muted)]"}`}
                >
                  {label}
                </button>
              ))}
            </div>
            {view === "board" &&
              (editingFocus ? (
                <InlineRename label="Focus of this project" value={focus} onSave={(next) => void onChangeBoard((now) => ({ ...now, focus: next }))} onDone={() => setEditingFocus(false)} />
              ) : (
                <Tooltip label="Change the focus" hint="What the master agent works towards" side="bottom">
                  <button type="button" data-board-focus="true" onClick={() => setEditingFocus(true)} className="min-w-0 truncate rounded-md px-1.5 py-0.5 text-left text-[12.5px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)]">
                    {focus || "Set a focus"}
                  </button>
                </Tooltip>
              ))}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <select
              aria-label="What agents may do without asking"
              value={policy}
              onChange={(e) => onPolicyChange(e.target.value as AutonomyPolicy)}
              className="rounded-md border border-[var(--border)] bg-[var(--surface)] px-2.5 py-1.5 text-xs text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] focus:outline-none"
            >
              <option value="manual">Manual</option>
              <option value="propose">Supervised</option>
              <option value="auto_bounded">Auto-bounded</option>
              <option value="full_bypass">Unsupervised</option>
            </select>
            <Tooltip label="Check project" hint="Looks at git, notes and documentation for things that need work" side="bottom">
              <button type="button" onClick={onSweep} disabled={sweeping} className={ACTION}>
                <Radar className={`h-3 w-3 ${sweeping ? "motion-safe:animate-spin" : ""}`} />
                Check
              </button>
            </Tooltip>
            <Tooltip label="Start fresh" hint={`Writes a summary, then the master agent continues from it with an empty context.${epochNumber > 1 ? ` Done ${epochNumber - 1} times so far.` : ""}`} side="bottom">
              <button type="button" onClick={onRollover} className={ACTION}>
                <Sparkles className="h-3 w-3" />
                Start fresh
              </button>
            </Tooltip>
          </div>
        </div>

        {view !== "board" ? (
          <SwarmBoardPanel key={view} projectId={projectId} assign={view === "mission" ? onDispatchThread : undefined} />
        ) : (
          <div className="grid grid-cols-1 gap-3 @2xl:grid-cols-3">
            <BoardList
              title="Thoughts"
              Icon={Lightbulb}
              tone="var(--warning)"
              entries={board?.thoughts ?? []}
              addLabel="Add a thought"
              onAdd={add("thoughts")}
              onRemove={remove("thoughts")}
              actions={[{
                id: "next",
                label: "Move to next up",
                Icon: ArrowRight,
                run: (entry) => void onChangeBoard((now) => ({ ...now, thoughts: without(now.thoughts, entry), next_up: [...now.next_up, entry] })),
              }]}
            >
              {queuedThoughts.map((thought) => (
                <div key={thought.id} className="flex items-start justify-between gap-1.5 rounded-md bg-[var(--warning)]/10 px-2 py-1 text-[var(--fg)]">
                  <span className="min-w-0 flex-1 break-words py-0.5">{thought.content}</span>
                  <EntryButton label="Remove" Icon={X} danger onClick={() => onDeleteThought(thought.id)} />
                </div>
              ))}
              {queuedThoughts.length > 0 && (
                <button type="button" onClick={onSendQueuedNow} className="rounded-md bg-[var(--accent-soft)] px-2 py-1 text-[11px] font-medium text-[var(--accent)] hover:opacity-90">
                  Send {queuedThoughts.length} waiting now
                </button>
              )}
            </BoardList>
            <BoardList
              title="Next up"
              Icon={ListTodo}
              tone="var(--accent)"
              entries={board?.next_up ?? []}
              addLabel="Add a task"
              onAdd={add("next_up")}
              onRemove={remove("next_up")}
              actions={[
                { id: "thread", label: "Start a thread on this", Icon: MessageSquarePlus, run: onDispatchThread },
                { id: "agent", label: "Start an agent on this", Icon: Bot, run: onDispatchTask },
              ]}
            />
            <BoardList title="Lessons" Icon={BookOpen} tone="var(--success)" entries={board?.learned ?? []} addLabel="Add a lesson" onAdd={add("learned")} onRemove={remove("learned")} />
          </div>
        )}
      </div>
    </div>
  );
}
