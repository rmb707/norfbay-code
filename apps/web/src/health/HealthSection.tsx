import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { CircleCheck, CircleMinus, CircleX, Search, TriangleAlert } from "lucide-react";
import { api, errorText, jsonFetch } from "../api";
import { copyText } from "../components/CopyButton";
import { Segmented } from "../components/SettingsRows";
import type { SettingsSection } from "../components/SettingsModal";
import { Problem, SECONDARY, useFresh } from "../usage/UsageSection";
import { Crashes } from "./Crashes";

type State = "ok" | "warn" | "bad" | "off";
interface Check {
  id: string;
  title: string;
  state: State;
  detail: string;
  fix: { kind: "command" | "settings" | "link"; value: string } | { kind: "backup" } | null;
}
interface Answer {
  checks: Check[];
  report: string;
  checked_at: string;
}
interface LogEntry {
  at: string | null;
  level: "error" | "warning" | "info" | "detail";
  text: string;
}
type Level = "error" | "warning" | "info" | "detail";

const LOOK: Record<State, { icon: typeof CircleCheck; colour: string; name: string; order: number }> = {
  bad: { icon: CircleX, colour: "text-[var(--danger)]", name: "Doesn’t work", order: 0 },
  warn: { icon: TriangleAlert, colour: "text-[var(--warning)]", name: "Needs a look", order: 1 },
  ok: { icon: CircleCheck, colour: "text-[var(--success)]", name: "Works", order: 2 },
  off: { icon: CircleMinus, colour: "text-[var(--fg-subtle)]", name: "Not in use", order: 3 },
};
const LEVELS: ReadonlyArray<readonly [Level, string]> = [["error", "Errors"], ["warning", "Warnings"], ["info", "Events"], ["detail", "Everything"]];
const LEVEL_COLOUR: Record<Level, string> = { error: "text-[var(--danger)]", warning: "text-[var(--warning)]", info: "text-[var(--fg)]", detail: "text-[var(--fg-muted)]" };

/** Shown at once the next time, while everything is asked again. */
let last: Answer | null = null;

/** Whether everything works, with what helps beside what doesn't, and the log. */
export function HealthSection({ find, onOpenSection, onNotify }: {
  find: string | null;
  onOpenSection: (section: SettingsSection) => void;
  onNotify: (text: string) => void;
}) {
  const [tab, setTab] = useState<"checks" | "log">("checks");
  useEffect(() => {
    if (find) setTab(find === "Log" ? "log" : "checks");
  }, [find]);
  return (
    <div className="space-y-5">
      <Segmented label="Show" value={tab} onChange={setTab} options={[["checks", "Checks"], ["log", "Log"]]} />
      {tab === "checks" ? (
        <>
          <Checks onOpenSection={onOpenSection} onNotify={onNotify} />
          <Crashes onNotify={onNotify} />
        </>
      ) : (
        <Log onNotify={onNotify} />
      )}
    </div>
  );
}

function Checks({ onOpenSection, onNotify }: { onOpenSection: (section: SettingsSection) => void; onNotify: (text: string) => void }) {
  const [answer, setAnswer] = useState(last);
  const [error, setError] = useState("");
  const [asking, setAsking] = useState(true);
  const [round, setRound] = useState(0);

  useEffect(() => {
    let gone = false;
    setAsking(true);
    jsonFetch<Answer>("/api/health/checks").then(
      (next) => {
        last = next;
        if (gone) return;
        setAnswer(next);
        setError("");
      },
      (e) => !gone && setError(errorText(e)),
    ).finally(() => !gone && setAsking(false));
    return () => {
      gone = true;
    };
  }, [round]);

  const again = () => setRound((n) => n + 1);
  const backUp = async () => {
    try {
      await api.backUpNow();
      onNotify("Chats backed up");
    } catch (e) {
      onNotify(`The backup failed: ${errorText(e)}`);
    }
    again();
  };

  const rows = [...(answer?.checks ?? [])].sort((a, b) => LOOK[a.state].order - LOOK[b.state].order);
  const open = rows.filter((row) => row.state === "bad" || row.state === "warn").length;
  return (
    <section data-setting="Checks" className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p role="status" className="px-1 text-[13px] font-semibold text-[var(--fg)]">
          {!answer ? (asking ? "Checking everything…" : "Not checked") : open === 0 ? "Everything works" : open === 1 ? "One thing needs you" : `${open} things need you`}
        </p>
        <div className="flex gap-2">
          <button type="button" disabled={asking} onClick={again} className={SECONDARY}>{asking ? "Checking…" : "Check again"}</button>
          <button
            type="button"
            disabled={!answer}
            title="Without names, folders, addresses or anything from a chat"
            onClick={async () => onNotify((await copyText(answer?.report ?? "")) ? "Report copied. It has no names, folders or chats in it" : "The report could not be copied")}
            className={SECONDARY}
          >
            Copy report
          </button>
        </div>
      </div>
      {error && <Problem text={error} onRetry={again} />}
      {!answer && asking && <div aria-hidden className="h-[380px] animate-pulse rounded-xl bg-[var(--surface-elevated)]/50 motion-reduce:animate-none" />}
      {rows.length > 0 && (
        <ul className="divide-y divide-[var(--border)] rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/70">
          {rows.map((row) => <Row key={row.id} row={row} onOpenSection={onOpenSection} onBackUp={backUp} onNotify={onNotify} />)}
        </ul>
      )}
    </section>
  );
}

function Row({ row, onOpenSection, onBackUp, onNotify }: {
  row: Check;
  onOpenSection: (section: SettingsSection) => void;
  onBackUp: () => void;
  onNotify: (text: string) => void;
}) {
  const { icon: Icon, colour, name } = LOOK[row.state];
  const { fix } = row;
  return (
    <li data-check={row.id} data-state={row.state} className="flex flex-wrap items-center gap-x-3 gap-y-2 px-3.5 py-2">
      <Icon size={15} role="img" aria-label={name} className={`shrink-0 ${colour}`} />
      <div className="min-w-0 flex-1 basis-52">
        <div className="text-[12.5px] text-[var(--fg)]">{row.title}</div>
        <div className="mt-0.5 text-[11.5px] break-words text-[var(--fg-muted)]">{row.detail.split("`").map((part, i) => (i % 2 ? <code key={i}>{part}</code> : part))}</div>
      </div>
      {fix?.kind === "command" && (
        <button
          type="button"
          title="Copy, to run in a terminal on the computer with NB Code"
          onClick={async () => onNotify((await copyText(fix.value)) ? "Copied. Run it in a terminal on the computer with NB Code" : "The command could not be copied")}
          className={`${SECONDARY} max-w-full text-left`}
        >
          Copy <code className="break-all">{fix.value}</code>
        </button>
      )}
      {fix?.kind === "settings" && <button type="button" onClick={() => onOpenSection(fix.value as SettingsSection)} className={SECONDARY}>{row.state === "off" ? "Set up" : "Open"}</button>}
      {fix?.kind === "backup" && <button type="button" onClick={onBackUp} className={SECONDARY}>Back up now</button>}
      {fix?.kind === "link" && <a href={fix.value} target="_blank" rel="noreferrer" className={SECONDARY}>Download</a>}
    </li>
  );
}

function Log({ onNotify }: { onNotify: (text: string) => void }) {
  const [level, setLevel] = useState<Level>("info");
  const [query, setQuery] = useState("");
  const load = useCallback((signal: AbortSignal) => {
    const wanted = new URLSearchParams({ level, q: query });
    return jsonFetch<{ entries: LogEntry[] }>(`/api/logs?${wanted}`, { signal });
  }, [level, query]);
  const { data, error, stale, again } = useFresh(load, 4_000);

  // The newest entry stays in view, unless someone scrolled up to read.
  const box = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);
  useLayoutEffect(() => {
    if (box.current && atEnd.current) box.current.scrollTop = box.current.scrollHeight;
  }, [data]);

  const entries = data?.entries ?? [];
  const time = (at: string | null) => (at ? new Date(at).toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit" }) : "");
  const copy = async () => {
    const text = entries.map((entry) => `${entry.at ?? ""} ${entry.level} ${entry.text}`.trim()).join("\n");
    onNotify((await copyText(text)) ? `${entries.length} entries copied. Look through them before you share them` : "The log could not be copied");
  };
  return (
    <section data-setting="Log" className="space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-40 flex-1">
          <Search size={13} aria-hidden className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-[var(--fg-subtle)]" />
          <input
            type="search"
            aria-label="Filter the log"
            placeholder="Filter"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            className="h-8 w-full min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] pr-2.5 pl-7 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]"
          />
        </div>
        <Segmented label="How much" value={level} onChange={setLevel} options={LEVELS} />
        <button type="button" disabled={!entries.length} onClick={() => void copy()} className={SECONDARY}>Copy</button>
      </div>
      {error && <Problem text={error} onRetry={again} />}
      <div
        ref={box}
        role="log"
        aria-label="Log"
        aria-live="off"
        tabIndex={0}
        onScroll={(e) => {
          const { scrollHeight, scrollTop, clientHeight } = e.currentTarget;
          atEnd.current = scrollHeight - scrollTop - clientHeight < 24;
        }}
        className={`h-[min(460px,60vh)] overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2.5 font-mono text-[11px] leading-[1.55] transition-opacity ${stale ? "opacity-60" : ""}`}
      >
        {data && entries.length === 0 && (
          <p className="font-sans text-[12px] text-[var(--fg-subtle)]">{query ? "Nothing in the log matches." : level === "error" ? "No errors." : level === "warning" ? "No errors or warnings." : "The log is empty."}</p>
        )}
        {entries.map((entry, i) => (
          <div key={`${entry.at}-${i}`} data-level={entry.level} className="flex gap-3 max-sm:block">
            <time className="shrink-0 tabular-nums max-sm:mr-2 text-[var(--fg-subtle)]" dateTime={entry.at ?? undefined}>{time(entry.at)}</time>
            <span className={`min-w-0 break-words whitespace-pre-wrap ${LEVEL_COLOUR[entry.level]}`}>
              {entry.level === "error" && <span className="sr-only">Error: </span>}
              {entry.text}
            </span>
          </div>
        ))}
      </div>
      <p className="px-1 text-[11px] text-[var(--fg-subtle)]">Keys and passwords are taken out. Titles and addresses can be in it.</p>
    </section>
  );
}
