import { memo, useEffect, useMemo, useRef, useState } from "react";
import { ChevronRight, ChevronUp, Layers2, Square } from "lucide-react";
import { branches, byWork, canSettle, counts, inPlace, ledLine, liveLanes, needsOf, nextNeed, sorted, type FeedLevel } from "../led";
import { money, tokens } from "../usage/format";
import { STATUS, threadStatus } from "../threadStatus";
import type { SubagentLane, Thread, ThreadTreeNode } from "../types";
import { Ask } from "./master/Ask";
import { Broadcast } from "./master/Broadcast";
import { DeckContext, useDeckData, type DeckActions } from "./master/deck";
import { Headroom } from "./master/Headroom";
import { Agent, ThreadCard } from "./master/ThreadCard";
import type { ModelCatalog } from "./ModelRouteSelect";
import { Segmented } from "./SettingsRows";
import { relTime } from "./SidebarThread";
import { Tooltip } from "./Tooltip";

const KEPT = "nb-code-led-panel";
/** From this width on, the panel stands beside the conversation. Below, it opens over it. */
const BESIDE = 860;
const NEXT = "⌥J";

const FEED: ReadonlyArray<readonly [FeedLevel, string]> = [["quiet", "Quiet"], ["compact", "Compact"], ["full", "Full"]];

/** The threads under the open one, at the top right of its chat: what needs the person, who works, and what can be done. */
export const LedPanel = memo(function LedPanel({ leader, led, catalog, feed, onFeed, lanes, ...actions }: DeckActions & {
  leader: Thread;
  led: ThreadTreeNode[];
  /** The agents that the leader started itself. */
  lanes: SubagentLane[];
  catalog: ModelCatalog;
  /** How much of its work the chat shows. Left out where it always shows everything. */
  feed?: FeedLevel;
  onFeed: (level: FeedLevel) => void;
}) {
  const ref = useRef<HTMLElement>(null);
  const [beside, setBeside] = useState(true);
  const [kept, setKept] = useState(() => localStorage.getItem(KEPT) !== "folded");
  const [over, setOver] = useState(false);
  const [doneOpen, setDoneOpen] = useState(false);
  const [telling, setTelling] = useState(false);
  const [picked, setPicked] = useState<ReadonlySet<string> | null>(null);
  const [now, setNow] = useState(Date.now);
  const open = led.length > 0 && (beside ? kept : over);
  const { approvals, totals, extras, providers, reload } = useDeckData(leader.id, led, open);
  const all = useMemo(() => branches(leader.id, led), [leader.id, led]);
  const { live, done } = useMemo(() => byWork(all), [all]);
  const places = useRef<string[]>([]);
  const needs = useMemo(() => inPlace(needsOf(led, approvals), places.current), [led, approvals]);
  const { working } = useMemo(() => sorted(led), [led]);
  const count = useMemo(() => counts(led), [led]);
  const own = liveLanes(lanes);
  const line = ledLine(led);

  useEffect(() => {
    const stage = ref.current!.closest<HTMLElement>(".nb-stage-cq") ?? ref.current!.parentElement!;
    const watch = new ResizeObserver(() => setBeside(stage.clientWidth >= BESIDE));
    watch.observe(stage);
    return () => watch.disconnect();
  }, []);

  useEffect(() => setNow(Date.now()), [led]);
  useEffect(() => {
    if (!open) return;
    const every = window.setInterval(() => setNow(Date.now()), 15_000);
    return () => window.clearInterval(every);
  }, [open]);

  useEffect(() => {
    if (!open || beside) return;
    // Its menus and dialogs lie outside of it.
    const away = (e: PointerEvent) => !(e.target as Element).closest("[data-led-panel], [role=menu], [role=dialog]") && setOver(false);
    const escape = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || document.querySelector("[data-led-actions]") || (e.target as Element).closest("[data-led-open]")) return;
      e.stopPropagation();
      setOver(false);
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", escape, true);
    };
  }, [open, beside]);

  const unfold = (next: boolean) => {
    if (!beside) return setOver(next);
    localStorage.setItem(KEPT, next ? "open" : "folded");
    setKept(next);
  };

  const ids = needs.map((need) => need.tn.thread.id);
  useEffect(() => void (places.current = needs.filter(canSettle).map((need) => need.tn.thread.id)), [needs]);
  const goToNext = () => {
    const at = document.activeElement?.closest<HTMLElement>("[data-need]")?.dataset.need ?? null;
    const next = nextNeed(ids, at);
    if (!next) return;
    if (!open) unfold(true);
    // Once it is drawn, in case the panel was folded.
    requestAnimationFrame(() => {
      const row = ref.current?.querySelector<HTMLElement>(`[data-need="${CSS.escape(next)}"]`);
      row?.scrollIntoView({ block: "nearest" });
      row?.focus({ preventScroll: true });
    });
  };
  const jump = useRef<(() => void) | null>(null);
  jump.current = ids.length ? goToNext : null;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.code !== "KeyJ" || !e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
      // It writes a letter on some keyboards, and does when nobody needs the person.
      if (!jump.current) return;
      e.preventDefault();
      jump.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const openThread = (thread: Thread) => {
    setOver(false);
    actions.onOpen(thread);
  };
  const pick = (id: string) =>
    setPicked((before) => {
      const next = new Set(before);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  const used = totals && totals.tokens_in + totals.tokens_out;

  return (
    <DeckContext.Provider value={{ ...actions, onOpen: openThread, catalog, providers, extras, picked, onPick: pick, now }}>
      <aside
        ref={ref}
        aria-label="Its threads"
        data-led-panel={open ? (beside ? "beside" : "over") : "folded"}
        className={`nb-glass-chip absolute top-3 right-3 z-20 flex flex-col overflow-hidden sm:right-4 ${open ? "max-h-[calc(100%-var(--dock-height,220px)-32px)] min-h-24 w-[360px] max-w-[calc(100%-24px)] rounded-2xl" : "max-w-[calc(100%-24px)] rounded-full"}`}
      >
        <div className={`flex shrink-0 items-center gap-1 ${open ? "py-1 pr-1.5 pl-3" : "p-0.5"}`}>
          {led.length > 0 && (
            <button
              type="button"
              data-led-fold="true"
              aria-expanded={open}
              onClick={() => unfold(!open)}
              className={`flex min-w-0 items-center gap-1.5 rounded-lg text-left text-[12px] font-medium text-[var(--fg)] touch:text-[13.5px] ${open ? "mr-auto py-1" : "px-2 py-1"}`}
            >
              {!open && <Layers2 aria-hidden="true" style={{ color: line.tone }} className="size-3.5 shrink-0" />}
              <span className="truncate tabular-nums" aria-live="polite">
                {open || (!line.attention && !working.length) ? `${led.length} thread${led.length === 1 ? "" : "s"}` : line.words}
              </span>
              <ChevronUp aria-hidden="true" className={`size-3 shrink-0 text-[var(--fg-subtle)] transition-transform ${open ? "" : "rotate-180"}`} />
            </button>
          )}
          {feed && (open || !led.length || beside) && (
            <span data-feed={feed} className="shrink-0">
              <Segmented label="How much of its work the chat shows" value={feed} options={FEED} onChange={onFeed} />
            </span>
          )}
          {open && working.length > 0 && (
            <Tooltip label={working.length === 1 ? "Stop the thread at work" : `Stop all ${working.length} threads at work`} tone="danger" side="bottom">
              <button
                type="button"
                data-stop-led="true"
                aria-label="Stop the threads at work"
                onClick={() => actions.onStop(working.map((tn) => tn.thread.id))}
                className="inline-flex size-7 shrink-0 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--danger)]/14 hover:text-[var(--danger)] active:scale-95"
              >
                <Square className="size-2.5 fill-current" />
              </button>
            </Tooltip>
          )}
        </div>
        {open && (
          <>
            <div data-led-overview="true" className="shrink-0 space-y-1.5 border-t border-[var(--border)]/70 px-3 py-2">
              <dl className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 text-[11px] text-[var(--fg-muted)] touch:text-[13px]">
                <Stat name="Working" value={count.working} tone={count.working ? "var(--accent)" : undefined} />
                <Stat name="Needs you" value={needs.length} tone={needs.length ? "var(--status-input)" : undefined} />
                <Stat name="Agents" value={count.agents + own.length} />
                {!!used && <Stat name="Tokens" value={tokens(used)} />}
                {!!totals?.price_usd && <Stat name="Cost" value={money(totals.price_usd)} />}
              </dl>
              <Headroom providers={providers} />
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto border-t border-[var(--border)]/70 px-1.5 py-1.5">
              {needs.length > 0 && (
                <Part name="Needs you" count={needs.length} tone="var(--status-input)">
                  {needs.map((need) => {
                    const { tn } = need;
                    const status = threadStatus(tn);
                    // Only a request of one of its agents makes a thread wait that doesn't say so itself.
                    const { label, color, Icon } = STATUS[need.approvals.length ? "approval" : status === "idle" ? "input" : status];
                    return (
                      <li key={tn.thread.id} data-need={tn.thread.id} tabIndex={-1} aria-label={`${tn.thread.title}: ${label}`} className="rounded-lg focus:bg-[var(--surface-hover)] focus:outline-none">
                        <button type="button" data-need-open={tn.thread.id} onClick={() => openThread(tn.thread)} className="flex w-full items-center gap-1.5 rounded-lg px-2 py-1 text-left hover:bg-[var(--surface-hover)]">
                          <Icon aria-hidden="true" style={{ color }} className="size-3 shrink-0" />
                          <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium text-[var(--fg)] touch:text-[14px]">{tn.thread.title}</span>
                          <time dateTime={tn.thread.updated_at} className="shrink-0 text-[10px] tabular-nums text-[var(--fg-subtle)]">{relTime(tn.thread.updated_at, now)}</time>
                        </button>
                        <Ask need={need} onSettled={reload} />
                      </li>
                    );
                  })}
                  {needs.length > 1 && (
                    <li>
                      <Tooltip label="Go to the next one" shortcut={NEXT} side="bottom">
                        <button type="button" data-need-next="true" onClick={goToNext} className="rounded-lg px-2 py-1 text-[11px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
                          Next
                        </button>
                      </Tooltip>
                    </li>
                  )}
                </Part>
              )}
              {own.length > 0 && <Part name="Its own agents" count={own.length}>{own.map((lane) => <Agent key={lane.id} lane={lane} />)}</Part>}
              {live.length > 0 && <Part name="Threads" count={live.length}>{live.map((one) => <li key={one.tn.thread.id}><ThreadCard branch={one} /></li>)}</Part>}
              {done.length > 0 && (
                <Part name="Done" count={done.length} folded={!doneOpen} onFold={() => setDoneOpen(!doneOpen)}>
                  {done.map((one) => <li key={one.tn.thread.id}><ThreadCard branch={one} /></li>)}
                </Part>
              )}
            </div>
            <Broadcast
              leader={leader}
              all={all}
              open={telling}
              onOpen={(next) => {
                setTelling(next);
                if (!next) setPicked(null);
              }}
              onPicking={(picking) => {
                setPicked(picking ? new Set() : null);
                // Those that are done can be picked too.
                if (picking) setDoneOpen(true);
              }}
            />
          </>
        )}
      </aside>
    </DeckContext.Provider>
  );
});

function Stat({ name, value, tone }: { name: string; value: number | string; tone?: string }) {
  return (
    <div className="flex items-baseline gap-1">
      <dt>{name}</dt>
      <dd style={{ color: tone }} className="font-semibold tabular-nums text-[var(--fg)]">{value}</dd>
    </div>
  );
}

function Part({ name, count, tone = "var(--fg-subtle)", folded = false, onFold, children }: {
  name: string;
  count: number;
  tone?: string;
  folded?: boolean;
  onFold?: () => void;
  children: React.ReactNode;
}) {
  const words = (
    <>
      {name}
      <span className="tabular-nums opacity-80">{count}</span>
    </>
  );
  const look = "flex items-center gap-1.5 px-2 pt-1.5 pb-1 text-[11px] font-medium touch:text-[12.5px]";
  return (
    <section aria-label={name}>
      {onFold ? (
        <button type="button" data-led-done="true" aria-expanded={!folded} onClick={onFold} style={{ color: tone }} className={`${look} w-full rounded-lg transition hover:text-[var(--fg)]!`}>
          {words}
          <ChevronRight aria-hidden="true" className={`size-3 transition-transform ${folded ? "" : "rotate-90"}`} />
        </button>
      ) : (
        <h3 style={{ color: tone }} className={look}>{words}</h3>
      )}
      {!folded && <ul>{children}</ul>}
    </section>
  );
}
