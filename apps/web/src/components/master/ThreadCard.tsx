import { useState } from "react";
import { Bot, ChevronRight, CircleStop, CornerLeftUp, Cpu, ExternalLink, MessageSquare, MoreHorizontal, RotateCcw, Send, Square, TextSearch } from "lucide-react";
import { errorText } from "../../api";
import { useCrew } from "../../crew/crew";
import { nameOf } from "../../crew/roles";
import { counts, liveLanes, useUnfolded, within, type ThreadBranch } from "../../led";
import { agentOutput, broadcast, lastWords, retryThread, stopThreads, type AgentOutput } from "../../masterApi";
import { formatDuration, formatModelLabel } from "../../modelLabels";
import { STATUS, threadStatus } from "../../threadStatus";
import type { SubagentLane } from "../../types";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "../RowMenu";
import { FIELD, PRIMARY } from "../SettingsRows";
import { relTime } from "../SidebarThread";
import { Tooltip } from "../Tooltip";
import { useDeck } from "./deck";
import { RoutePicker } from "./RoutePicker";

type Open = "message" | "model" | "peek" | null;

const ICON = "inline-flex size-6 shrink-0 items-center justify-center rounded-md text-[var(--fg-subtle)] hover:bg-[var(--surface-active)] hover:text-[var(--fg)] touch:size-11";
const PILL = "max-w-36 truncate rounded bg-[var(--surface-elevated)] px-1 py-px";

const plain = (text: string) => text.replace(/[*_`#>]+/g, "").replace(/\s+/g, " ").trim();

/** An agent of a thread. A click shows what it said last. */
export function Agent({ lane }: { lane: SubagentLane }) {
  const { now, onSelectLane, onNotify } = useDeck();
  const [output, setOutput] = useState<AgentOutput | null>(null);
  const [open, setOpen] = useState(false);
  const name = nameOf(lane, useCrew());
  const live = liveLanes([lane]).length > 0;
  const state = lane.status === "awaiting_approval" ? STATUS.approval : lane.status === "failed" ? STATUS.error : live ? STATUS.working : null;
  const took = (live ? now : Date.parse(lane.updated_at)) - Date.parse(lane.created_at);
  const toggle = async () => {
    setOpen(!open);
    if (open) return;
    try {
      setOutput(await agentOutput(lane.project_id, lane.id));
    } catch (e) {
      setOpen(false);
      onNotify(`Could not read what it said: ${errorText(e)}`, { tone: "danger" });
    }
  };
  return (
    <li data-led-agent={lane.id}>
      <button type="button" aria-expanded={open} onClick={() => void toggle()} className="flex w-full flex-col rounded-md px-1.5 py-1 text-left hover:bg-[var(--surface-hover)] touch:min-h-11 touch:justify-center">
        <span className="flex w-full items-center gap-1.5 text-[11.5px] touch:text-[13px]">
          {state ? (
            <state.Icon aria-label={state.label} style={{ color: state.color }} className={`size-3 shrink-0 ${state === STATUS.working ? "motion-safe:animate-spin" : ""}`} />
          ) : (
            <Bot aria-label="Finished" className="size-3 shrink-0 text-[var(--fg-subtle)]" />
          )}
          <span className="shrink-0 rounded bg-[var(--surface-elevated)] px-1 text-[10px] text-[var(--fg-subtle)]">{name}</span>
          <span className="min-w-0 flex-1 truncate text-[var(--fg)]">{lane.title}</span>
          <span className="shrink-0 text-[10px] tabular-nums text-[var(--fg-subtle)]">{formatDuration(Math.max(0, took))}</span>
        </span>
        <span className="block w-full truncate pl-[18px] text-[10px] text-[var(--fg-subtle)]">
          {[formatModelLabel(lane.model), live && lane.activity_detail].filter(Boolean).join(" · ")}
        </span>
      </button>
      {open && (
        <div data-led-output={lane.id} className="mx-1.5 mb-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] p-2 text-[11.5px]">
          <div className="max-h-40 overflow-y-auto whitespace-pre-wrap text-[var(--fg-muted)] [overflow-wrap:anywhere]">{output ? output.text || "It has not said anything yet." : "Reading…"}</div>
          {output && output.changedFiles.length > 0 && <div className="mt-1 text-[10.5px] text-[var(--fg-subtle)]">Changed {output.changedFiles.join(", ")}</div>}
          <button type="button" onClick={() => onSelectLane(lane)} className="mt-1 rounded-md px-1 text-[11px] font-medium text-[var(--accent)] hover:underline touch:min-h-11">
            Open agent
          </button>
        </div>
      )}
    </li>
  );
}

/** One thread under a leader: what it does, what can be done with it, its agents and the threads it leads itself. */
export function ThreadCard({ branch }: { branch: ThreadBranch }) {
  const { tn } = branch;
  const t = tn.thread;
  const { extras, picked, now, onPick, onOpen, onStop, onRoute, onRelease, onNotify } = useDeck();
  const [chosen, choose] = useUnfolded(t.id, "panel");
  const [open, setOpen] = useState<Open>(null);
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  const [draft, setDraft] = useState("");
  const [reply, setReply] = useState<string | null>(null);

  const status = threadStatus(tn);
  const state = status === "idle" ? null : status === "done" ? { ...STATUS.done, label: "Done" } : STATUS[status];
  const all = within(branch).slice(1);
  const unfoldable = tn.lanes.length > 0 || branch.children.length > 0;
  const unfolded = unfoldable && (chosen ?? (liveLanes(tn.lanes).length > 0 || all.some((one) => threadStatus(one) === "working")));
  const extra = extras.get(t.id);
  const agents = liveLanes(tn.lanes).length;
  const added = tn.lines_added ?? 0;
  const deleted = tn.lines_deleted ?? 0;
  const total = all.length > 0 ? counts(all) : null;
  const working = status === "working";
  const words = working ? plain(tn.live_detail || "") : status === "idle" && tn.left_running?.length ? `Waiting for ${tn.left_running[0]}` : "";

  const show = (what: Open) => {
    setOpen(open === what ? null : what);
    if (what !== "peek" || open === what) return;
    setReply(null);
    lastWords(t.id).then(setReply, (e) => onNotify(`Could not read it: ${errorText(e)}`, { tone: "danger" }));
  };
  const send = async () => {
    const content = draft.trim();
    if (!content) return;
    const [result] = await broadcast(t.led_by!, { content, threadIds: [t.id] }, () => t.title);
    if (result?.status === "error") return onNotify(`Could not send it: ${result.error}`, { tone: "danger" });
    setDraft("");
    setOpen(null);
    onNotify(result?.status === "queued" ? `“${t.title}” reads it when its reply is done` : `Sent to “${t.title}”`);
  };
  const act = async (what: () => Promise<void>, failed: string) => {
    try {
      await what();
    } catch (e) {
      onNotify(`${failed}: ${errorText(e)}`, { tone: "danger" });
    }
  };
  const stopAll = () => {
    const threads = within(branch);
    void act(() => stopThreads(threads.map((one) => one.thread.id), threads.flatMap((one) => liveLanes(one.lanes)), true), "Could not stop them");
  };

  const quick = [
    { id: "message", label: "Message it", Icon: MessageSquare, run: () => show("message") },
    { id: "model", label: "Switch model", Icon: Cpu, run: () => show("model") },
    { id: "peek", label: "Latest reply", Icon: TextSearch, run: () => show("peek") },
    ...(working ? [{ id: "stop", label: "Stop", Icon: Square, run: () => onStop([t.id]) }] : []),
    ...(status === "error" ? [{ id: "retry", label: "Retry", Icon: RotateCcw, run: () => void act(() => retryThread(t.id), "Could not try again") }] : []),
  ];

  return (
    <div data-led-card={t.id}>
      <div className="group/card flex items-start gap-1 rounded-lg px-1 py-1 hover:bg-[var(--surface-hover)] focus-within:bg-[var(--surface-hover)]">
        {picked && (
          <label className="inline-flex size-5 shrink-0 cursor-pointer items-center justify-center touch:size-11">
            <input type="checkbox" data-led-pick={t.id} aria-label={`Pick ${t.title}`} checked={picked.has(t.id)} onChange={() => onPick(t.id)} className="accent-[var(--accent)]" />
          </label>
        )}
        {unfoldable ? (
          <button type="button" data-led-unfold={t.id} aria-expanded={unfolded} aria-label={unfolded ? `Fold ${t.title}` : `Unfold ${t.title}`} onClick={() => choose(!unfolded)} className="nb-inline-target inline-flex h-5 w-4 shrink-0 items-center justify-center rounded text-[var(--fg-subtle)] hover:text-[var(--fg)] touch:h-11 touch:w-7">
            <ChevronRight aria-hidden="true" className={`size-3 transition-transform ${unfolded ? "rotate-90" : ""}`} />
          </button>
        ) : (
          <span aria-hidden="true" className="w-4 shrink-0 touch:w-7" />
        )}
        <button type="button" data-led-thread={t.id} onClick={() => onOpen(t)} className="min-w-0 flex-1 text-left touch:min-h-11">
          <span className="flex items-center gap-1.5">
            {state ? (
              <state.Icon aria-label={state.label} style={{ color: state.color }} className={`size-3 shrink-0 ${working ? "motion-safe:animate-spin" : ""}`} />
            ) : (
              <span aria-label="Idle" className="mx-[3px] size-1.5 shrink-0 rounded-full bg-[var(--fg-subtle)]" />
            )}
            <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium text-[var(--fg)] touch:text-[14px]">{t.title}</span>
          </span>
          <span className="mt-0.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-[10px] tabular-nums text-[var(--fg-subtle)] touch:text-[12px]">
            <span data-led-model="true" className={PILL}>{formatModelLabel(t.model)}</span>
            <time dateTime={t.updated_at}>{extra?.elapsed_secs != null ? formatDuration(extra.elapsed_secs * 1000) : relTime(t.updated_at, now)}</time>
            {(added > 0 || deleted > 0) && (
              <span data-led-lines="true">
                <span className="text-[var(--success)]">+{added}</span> <span className="text-[var(--danger)]">−{deleted}</span>
              </span>
            )}
            {t.branch && <span className={PILL}>{t.branch}</span>}
            {agents > 0 && <span data-led-agents="true" className={PILL}>{agents} agent{agents === 1 ? "" : "s"}</span>}
            {total && (
              <span data-led-under="true">
                {[`${all.length} thread${all.length === 1 ? "" : "s"}`, total.working && `${total.working} working`, total.needs && `${total.needs} need${total.needs === 1 ? "s" : ""} you`].filter(Boolean).join(" · ")}
              </span>
            )}
          </span>
          {words && <span className="line-clamp-1 text-[11px] text-[var(--fg-muted)] [overflow-wrap:anywhere] touch:text-[13px]">{words}</span>}
        </button>
        <span className="flex shrink-0 items-center">
          <span data-led-quick="true" className="hidden items-center group-hover/card:inline-flex group-focus-within/card:inline-flex touch:!hidden">
            {quick.map(({ id, label, Icon, run }) => (
              <Tooltip key={id} label={label} side="top">
                <button type="button" data-led-act={id} aria-label={label} onClick={run} className={ICON}>
                  <Icon className="size-3" />
                </button>
              </Tooltip>
            ))}
          </span>
          <button
            type="button"
            data-led-menu={t.id}
            aria-label={`Actions for ${t.title}`}
            aria-haspopup="menu"
            aria-expanded={menu !== null}
            onClick={(e) => setMenu(menu ? null : { button: e.currentTarget })}
            className={ICON}
          >
            <MoreHorizontal className="size-3.5" />
          </button>
        </span>
      </div>

      {menu && (
        <RowMenu anchor={menu} label={`Actions for ${t.title}`} onClose={() => setMenu(null)} data-led-actions={t.id}>
          {quick.map(({ id, label, Icon, run }) => (
            <MenuItem key={id} icon={Icon} data-led-item={id} onSelect={run}>{label}</MenuItem>
          ))}
          {(all.length > 0 || agents > 0) && <MenuItem icon={CircleStop} data-led-item="stop-all" onSelect={stopAll}>Stop with all under it</MenuItem>}
          <MenuDivider />
          <MenuItem icon={ExternalLink} data-led-item="open" onSelect={() => onOpen(t)}>Open thread</MenuItem>
          <MenuItem icon={CornerLeftUp} data-led-item="release" hint="It stands on its own again" onSelect={() => onRelease(t)}>Release from Master</MenuItem>
        </RowMenu>
      )}

      {open && (
        <div data-led-open={open} className="nb-glass-card mx-1 mb-1.5 rounded-lg p-2" onKeyDown={(e) => {
          if (e.key !== "Escape") return;
          e.stopPropagation();
          setOpen(null);
        }}>
          {open === "message" && (
            <form
              className="flex items-end gap-1.5"
              onSubmit={(e) => {
                e.preventDefault();
                void send();
              }}
            >
              <input autoFocus aria-label={`Message to ${t.title}`} placeholder="Tell it what to do" value={draft} onChange={(e) => setDraft(e.target.value)} className={`${FIELD} flex-1 touch:h-11`} />
              <button type="submit" data-led-send="true" aria-label="Send" disabled={!draft.trim()} className={`${PRIMARY} inline-flex h-8 items-center touch:h-11`}>
                <Send className="size-3.5" />
              </button>
            </form>
          )}
          {open === "model" && (
            <RoutePicker
              current={{ provider_id: t.provider_id, model: t.model, effort: t.effort }}
              apply="Use this model"
              onApply={(route) => {
                setOpen(null);
                onRoute(t, route);
              }}
            />
          )}
          {open === "peek" && (
            <div data-led-reply="true" className="max-h-40 overflow-y-auto whitespace-pre-wrap text-[11.5px] text-[var(--fg-muted)] [overflow-wrap:anywhere]">
              {reply === null ? "Reading…" : reply || "It has not replied yet."}
            </div>
          )}
        </div>
      )}

      {unfolded && (
        // What opened by itself folds once all is done, but not away from under someone who uses it.
        <div onClickCapture={() => chosen === null && choose(true)} className="ml-3 border-l border-[var(--border)] pl-1.5">
          {tn.lanes.length > 0 && (
            <ul aria-label={`Agents of ${t.title}`}>
              {tn.lanes.map((lane) => (
                <Agent key={lane.id} lane={lane} />
              ))}
            </ul>
          )}
          {branch.children.map((one) => (
            <ThreadCard key={one.tn.thread.id} branch={one} />
          ))}
        </div>
      )}
    </div>
  );
}
