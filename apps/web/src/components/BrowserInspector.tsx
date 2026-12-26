import { useState } from "react";
import { Play } from "lucide-react";
import { api, errorText } from "../api";
import { moveBetweenTabs } from "../tabKeys";
import type { BrowserElement, BrowserNetworkEntry, BrowserObservation } from "../types";
import { CopyButton } from "./CopyButton";

type Tab = "console" | "network" | "elements" | "script";

interface ScriptRun {
  id: number;
  script: string;
  ok: boolean;
  output: string;
}

const failed = (entry: BrowserNetworkEntry) => !entry.ok || (entry.status ?? 0) >= 400;

/** The page's console, its requests, what an agent can click, and a place to run a script. */
export function BrowserInspector({ page, onFix, onClickElement }: {
  page: BrowserObservation;
  /** Puts the page's errors into the message. */
  onFix?: () => void;
  onClickElement: (element: BrowserElement) => void;
}) {
  const [tab, setTab] = useState<Tab>("console");
  const [filter, setFilter] = useState("");
  const [script, setScript] = useState("");
  const [running, setRunning] = useState(false);
  const [runs, setRuns] = useState<ScriptRun[]>([]);
  const requests = page.network ?? [];
  const query = filter.trim().toLowerCase();
  const elements = page.elements.filter((el) => [el.tag, el.text, el.placeholder, el.href, String(el.index)].some((text) => text.toLowerCase().includes(query)));
  const tabs = [
    { id: "console", label: "Console", count: page.console.length, bad: page.console.some((c) => c.level === "error") },
    { id: "network", label: "Network", count: requests.length, bad: requests.some(failed) },
    { id: "elements", label: "Elements", count: page.elements.length, bad: false },
    { id: "script", label: "Script", count: runs.length, bad: false },
  ] as const;

  const run = async () => {
    const text = script.trim();
    if (!text || running) return;
    setRunning(true);
    let outcome: Pick<ScriptRun, "ok" | "output">;
    try {
      const { ok, type, value, error } = (await api.browserEvaluate(page.session_id, text)).result;
      outcome = { ok, output: error ?? (type === "undefined" ? type : typeof value === "string" ? value : JSON.stringify(value, null, 2)) };
    } catch (err) {
      outcome = { ok: false, output: errorText(err) };
    }
    setRuns((all) => [{ id: Date.now(), script: text, ...outcome }, ...all].slice(0, 20));
    setRunning(false);
  };

  const empty = (text: string) => <div className="py-6 text-center font-sans text-[11.5px] text-[var(--fg-subtle)]">{text}</div>;

  return (
    <section aria-label="Page details" className="flex h-56 max-h-[45%] shrink-0 flex-col border-t border-[var(--border)] bg-[var(--surface)]">
      <div className="flex shrink-0 items-center gap-2 border-b border-[var(--border)] px-2 py-1 text-[11.5px]">
        <div role="tablist" aria-label="Page details" onKeyDown={moveBetweenTabs} className="flex min-w-0 flex-1 gap-0.5 overflow-x-auto">
          {tabs.map(({ id, label, count, bad }) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={tab === id}
              tabIndex={tab === id ? 0 : -1}
              onClick={() => setTab(id)}
              className={`inline-flex shrink-0 items-center gap-1.5 rounded-lg px-2 py-1 font-medium transition-colors ${
                tab === id ? "bg-[var(--surface-active)] text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
              }`}
            >
              {label}
              {count > 0 && <span className={`text-[10.5px] tabular-nums ${bad ? "text-[var(--danger)]" : "text-[var(--fg-subtle)]"}`}>{count}</span>}
            </button>
          ))}
        </div>
        {onFix && (
          <button type="button" onClick={onFix} className="h-7 shrink-0 rounded-lg bg-[var(--accent)] px-2.5 font-medium text-[var(--accent-fg)] hover:brightness-110 touch:h-11">
            Ask the agent to fix
          </button>
        )}
      </div>

      <div role="tabpanel" aria-label={tabs.find((t) => t.id === tab)?.label} className="min-h-0 flex-1 overflow-y-auto p-2 font-mono text-[10.5px]">
        {tab === "console" &&
          (page.console.length === 0
            ? empty("Messages the page writes to its console show here.")
            : page.console.slice(-50).map((c, i) => (
                <div
                  key={`${c.timestamp}-${i}`}
                  className={`[overflow-wrap:anywhere] rounded-md px-2 py-0.5 ${
                    c.level === "error" ? "bg-[var(--danger)]/10 text-[var(--danger)]" : c.level.startsWith("warn") ? "bg-[var(--warning)]/10 text-[var(--warning)]" : "text-[var(--fg-muted)]"
                  }`}
                >
                  {c.text}
                </div>
              )))}

        {tab === "network" &&
          (requests.length === 0
            ? empty("Requests the page makes show here.")
            : requests.slice(-80).map((entry, i) => (
                <div key={`${entry.timestamp}-${i}`} title={entry.url} className="flex items-center gap-2 rounded-md px-2 py-0.5">
                  <span className={`w-9 shrink-0 tabular-nums ${failed(entry) ? "text-[var(--danger)]" : "text-[var(--success)]"}`}>{entry.status ?? (entry.ok ? "…" : "failed")}</span>
                  <span className="w-10 shrink-0 text-[var(--fg-muted)]">{entry.method}</span>
                  <span className="min-w-0 flex-1 truncate text-[var(--fg)]">{entry.url}</span>
                  <span className="shrink-0 text-[var(--fg-subtle)]">{entry.error ?? entry.resource_type.toLowerCase()}</span>
                </div>
              )))}

        {tab === "elements" && (
          <>
            <input
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder="Find by text, tag or number"
              aria-label="Find an element"
              className="mb-1 h-7 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 font-sans text-[11.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none"
            />
            {elements.length === 0 && empty(query ? "Nothing on this page matches." : "Nothing on this page can be clicked.")}
            {elements.map((el) => (
              <button
                key={el.index}
                type="button"
                title="Click it on the page"
                onClick={() => onClickElement(el)}
                className="flex w-full items-center gap-2 rounded-md px-2 py-0.5 text-left text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              >
                <span className="w-6 shrink-0 text-right tabular-nums text-[var(--accent)]">{el.index}</span>
                <span className="shrink-0 text-[var(--fg-subtle)]">{el.tag}</span>
                <span className="truncate">{el.text || el.placeholder || el.href}</span>
              </button>
            ))}
          </>
        )}

        {tab === "script" && (
          <>
            <form
              onSubmit={(e) => {
                e.preventDefault();
                void run();
              }}
              className="mb-1.5 flex items-center gap-1.5"
            >
              <input
                value={script}
                onChange={(e) => setScript(e.target.value)}
                aria-label="JavaScript to run in the page"
                placeholder="document.title"
                spellCheck={false}
                autoCapitalize="off"
                className="h-7 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 text-[11px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none"
              />
              <button
                type="submit"
                disabled={!script.trim() || running}
                className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg bg-[var(--accent)] px-2.5 font-sans text-[11px] font-medium text-[var(--accent-fg)] disabled:opacity-45"
              >
                <Play className="h-3 w-3" />
                {running ? "Running…" : "Run"}
              </button>
            </form>
            {runs.length === 0 && empty("Runs JavaScript in the page and shows what it returns.")}
            {runs.map((item) => (
              <div key={item.id} className="mb-1 rounded-lg bg-[var(--code-bg)] px-2 py-1">
                <div className="flex items-center gap-2 text-[var(--fg-subtle)]">
                  <span className="min-w-0 flex-1 truncate">{item.script}</span>
                  <CopyButton text={item.output} label="Copy the result" iconOnly className="nb-tool-btn" />
                </div>
                <pre className={`max-h-28 overflow-auto whitespace-pre-wrap [overflow-wrap:anywhere] ${item.ok ? "text-[var(--fg)]" : "text-[var(--danger)]"}`}>{item.output}</pre>
              </div>
            ))}
          </>
        )}
      </div>
    </section>
  );
}
