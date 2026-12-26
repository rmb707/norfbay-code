import { useEffect, useRef, useState } from "react";
import { ChevronRight, ExternalLink, Loader2, RotateCcw } from "lucide-react";
import { errorText } from "../api";
import { CopyButton } from "../components/CopyButton";
import { CHECK_WORDS, Failure, QUIET, SectionTitle } from "./parts";
import { count, pullRequests, type PullRequest, type PullRequestCheck } from "./pulls";
import type { Pull } from "./usePull";

const ORDER = ["failed", "waiting", "running", "cancelled", "passed", "skipped"] as const;
/** What went wrong is near the end. The rest is one press away. */
const LINES_AT_FIRST = 300;

export function PullRequestChecks({ it, pull }: { it: Pull; pull: PullRequest }) {
  const [all, setAll] = useState(false);
  const sorted = [...pull.checks].sort((a, b) => ORDER.indexOf(a.state) - ORDER.indexOf(b.state));
  const done = sorted.filter((check) => check.state === "passed" || check.state === "skipped");
  const rest = sorted.filter((check) => !done.includes(check));
  // Hiding a single row, or the only ones there are, saves nothing.
  const foldable = done.length > 1 && rest.length + done.length > 4;
  const shown = all || !foldable ? sorted : rest;
  const summary = ORDER.map((state) => [pull.checks.filter((check) => check.state === state).length, CHECK_WORDS[state].label.toLowerCase()] as const)
    .filter(([n]) => n > 0)
    .map(([n, label]) => (label === "waits for approval" ? `${n} ${n === 1 ? "waits" : "wait"} for approval` : `${n} ${label}`))
    .join(", ");
  return (
    <section aria-label="Checks" data-pull-checks="true">
      <SectionTitle aside={<span className="tabular-nums">{summary}</span>}>Checks</SectionTitle>
      <ul className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)]">
        {shown.map((check) => (
          <CheckRow key={check.id} it={it} url={pull.url} check={check} />
        ))}
        {foldable && (
          <li className="border-t border-[var(--border)] first:border-0">
            <button
              type="button"
              aria-expanded={all}
              onClick={() => setAll(!all)}
              className="h-8 w-full px-3 text-left text-[12px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11"
            >
              {all ? "Hide the ones that are fine" : `Show ${count(done.length, "check")} that ${done.length === 1 ? "is" : "are"} fine`}
            </button>
          </li>
        )}
      </ul>
      {it.failed?.action === "rerun" && (
        <div className="mt-1.5">
          <Failure>{it.failed.problem.text}</Failure>
        </div>
      )}
    </section>
  );
}

function took(check: PullRequestCheck): string {
  if (!check.started_at || !check.finished_at) return "";
  const seconds = Math.round((Date.parse(check.finished_at) - Date.parse(check.started_at)) / 1000);
  return seconds < 1 ? "" : seconds < 90 ? `${seconds}s` : seconds < 5400 ? `${Math.round(seconds / 60)}m` : `${Math.round(seconds / 3600)}h`;
}

function CheckRow({ it, url, check }: { it: Pull; url: string; check: PullRequestCheck }) {
  const [open, setOpen] = useState(false);
  const { icon: Icon, tone, label } = CHECK_WORDS[check.state];
  const detail = [check.note !== check.name && check.note, took(check)].filter(Boolean).join(" · ");
  return (
    <li data-pull-check={check.name} data-state={check.state} className="border-t border-[var(--border)] first:border-0">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="flex min-h-8 w-full items-center gap-2 px-3 py-1.5 text-left hover:bg-[var(--surface-hover)] touch:min-h-11"
      >
        <Icon aria-hidden="true" className={`h-3.5 w-3.5 shrink-0 ${tone} ${check.state === "running" ? "motion-safe:animate-pulse" : ""}`} />
        <span className="sr-only">{label}:</span>
        <span className="min-w-0 max-w-full shrink-[1] truncate font-medium" title={check.name}>
          {check.name}
        </span>
        <span className="min-w-0 flex-1 shrink-[4] truncate tabular-nums text-[11.5px] text-[var(--fg-muted)]">{detail}</span>
        {check.required && <span className="shrink-0 text-[11px] text-[var(--fg-subtle)]">Required</span>}
        <ChevronRight aria-hidden="true" className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ${open ? "rotate-90" : ""}`} />
      </button>
      {open && <Log it={it} url={url} check={check} />}
    </li>
  );
}

function Log({ it, url, check }: { it: Pull; url: string; check: PullRequestCheck }) {
  const [log, setLog] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [whole, setWhole] = useState(false);
  const box = useRef<HTMLPreElement>(null);
  useEffect(() => {
    let current = true;
    setError("");
    pullRequests.log(url, check.id).then(
      (answer) => current && setLog(answer.log.trimEnd()),
      (err) => current && setError(errorText(err)),
    );
    return () => {
      current = false;
    };
  }, [url, check.id, check.state]);
  // The last error is what people look for. Cleaning up comes after it.
  useEffect(() => {
    const el = box.current;
    if (!el || whole) return;
    const errors = el.querySelectorAll<HTMLElement>("[data-error]");
    const last = errors[errors.length - 1];
    el.scrollTop = last ? last.offsetTop - el.clientHeight * 0.7 : el.scrollHeight;
  }, [log, whole]);

  const lines = log?.split("\n") ?? [];
  // Lines that look the same are one element: a long log has tens of thousands.
  const parts: { text: string; error: boolean; wrong: boolean }[] = [];
  for (const line of whole ? lines : lines.slice(-LINES_AT_FIRST)) {
    const wrong = /^Error: |^\s*(?:error|fail(?:ed|ure)?|panicked)\b/i.test(line);
    const last = parts.at(-1);
    if (last && !wrong && !last.wrong) last.text += `${line}\n`;
    else parts.push({ text: `${line}\n`, error: line.startsWith("Error: "), wrong });
  }
  return (
    <div className="nb-reveal border-t border-[var(--border)] bg-[var(--code-bg)]">
      {error ? (
        <p role="alert" className="px-3 py-3 text-[12px] text-[var(--fg-muted)]">{error}</p>
      ) : log === null ? (
        <p role="status" className="flex items-center gap-2 px-3 py-3 text-[12px] text-[var(--fg-muted)]">
          <Loader2 aria-hidden="true" className="h-3 w-3 animate-spin" />
          Reading the log…
        </p>
      ) : log ? (
        <pre ref={box} tabIndex={0} role="region" aria-label={`Log of ${check.name}`} data-pull-log="true" className="relative max-h-72 overflow-auto px-3 py-2 font-mono text-[11px] leading-[1.6]">
          {parts.map(({ text, error, wrong }, i) => (
            <div key={i} data-error={error || undefined} className={`whitespace-pre-wrap [overflow-wrap:anywhere] ${wrong ? "text-[var(--danger)]" : ""}`}>
              {text}
            </div>
          ))}
        </pre>
      ) : (
        <p className="px-3 py-3 text-[12px] text-[var(--fg-muted)]">This check has no log here.</p>
      )}
      <div className="flex flex-wrap items-center gap-0.5 border-t border-[var(--border)] px-1.5 py-0.5">
        {check.can_rerun && (
          <button type="button" disabled={it.busy !== ""} onClick={() => void it.act("rerun", { kind: "rerun", check: check.id })} className={QUIET}>
            {it.busy === "rerun" ? <Loader2 className="h-3 w-3 animate-spin" /> : <RotateCcw className="h-3 w-3" />}
            Run it again
          </button>
        )}
        {check.url && (
          <a href={/^https?:\/\//i.test(check.url) ? check.url : undefined} target="_blank" rel="noopener noreferrer" className={QUIET}>
            <ExternalLink className="h-3 w-3" />
            Open its page
          </a>
        )}
        {log && <CopyButton text={log} label="Copy" className={QUIET} />}
        {lines.length > LINES_AT_FIRST && (
          <button type="button" onClick={() => setWhole(!whole)} className={`${QUIET} ml-auto tabular-nums`}>
            {whole ? "Show the end" : `Show all ${lines.length.toLocaleString()} lines`}
          </button>
        )}
      </div>
    </div>
  );
}
