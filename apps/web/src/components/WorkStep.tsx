import { memo, useState } from "react";
import {
  Check,
  CheckCircle2,
  ChevronRight,
  Circle,
  FileEdit,
  FileText,
  AppWindow,
  Globe,
  Loader2,
  Plug,
  Search,
  Terminal,
  Wrench,
  XCircle,
  type LucideIcon,
} from "lucide-react";
import { formatDuration } from "../modelLabels";
import type { PlanStepEntry } from "../types";
import { argument, classifyTool, commandOf, toolTarget, type StepKind, type WorkToolStep } from "../workLog";
import { CopyButton } from "./CopyButton";
import { CodeBlock } from "./MarkdownView";

export const CATEGORIES: Record<StepKind, { icon: LucideIcon; doing: string; did: string }> = {
  command: { icon: Terminal, doing: "Running", did: "Ran" },
  edit: { icon: FileEdit, doing: "Editing", did: "Edited" },
  read: { icon: FileText, doing: "Reading", did: "Read" },
  search: { icon: Search, doing: "Searching", did: "Searched" },
  web: { icon: Globe, doing: "Browsing", did: "Browsed" },
  browser: { icon: AppWindow, doing: "Using", did: "Used" },
  mcp: { icon: Plug, doing: "Using", did: "Used" },
  other: { icon: Wrench, doing: "Using", did: "Used" },
};

/** What these did is in the tool's own name. */
export const goesByName = (kind: StepKind) => kind === "browser" || kind === "mcp" || kind === "other";

/** "mcp__github__create_issue" reads as "create issue (github)". */
function toolLabel(name: string): string {
  const mcp = /^mcp__(.+?)__(.+)$/.exec(name);
  const words = (mcp ? mcp[2] : name.replace(/^[a-z_]+:\s*/i, "")).replace(/^nb_/, "").replaceAll("_", " ").trim();
  return mcp ? `${words} (${/^nb.code$/.test(mcp[1]) ? "NB Code" : mcp[1]})` : words || "a tool";
}

/** What an agent is said to be writing while it sums up older messages. It is silent for minutes then. */
export const SUMS_UP = "sums_up_older_messages";

export const draftKind = (name: string): StepKind => classifyTool({ id: "", name, arguments: "" });

/** What the model is doing while it writes the call of a tool, before the tool runs. */
export const draftWords = (name: string) =>
  name === SUMS_UP ? "Summing up older messages…" : draftKind(name) === "edit" ? "Writing a file…" : "Preparing the next step…";

/** What a running tool does, in a few words for the header. The daemon says the same for the sidebar: `step_words.rs`. */
export function doingNow(tool: WorkToolStep): string {
  if (/wait_?subagents/i.test(tool.name)) return "Waiting for its agents";
  const category = classifyTool(tool);
  const target = toolTarget(tool, category);
  const [one, named] = {
    command: ["a command", ""],
    edit: ["a file", target],
    read: ["a file", target],
    search: ["", ""],
    web: ["", ""],
    browser: [toolLabel(tool.name), ""],
    mcp: [toolLabel(tool.name), ""],
    other: [/subagent/i.test(tool.name) ? "another agent" : toolLabel(tool.name), ""],
  }[category];
  return `${CATEGORIES[category].doing} ${named.split("/").at(-1) || one}`.trim();
}

export const DISCLOSURE =
  "flex w-full items-center gap-2 rounded-lg px-1 py-0.5 text-start text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11";

export function Chevron({ open }: { open: boolean }) {
  return <ChevronRight className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ${open ? "rotate-90" : ""}`} />;
}

export function PlanSteps({ plan, live }: { plan: PlanStepEntry[]; live?: boolean }) {
  return (
    <ul className="space-y-1 text-[12px] text-[var(--fg-muted)]">
      {plan.map((step, i) => {
        const done = isDone(step);
        const current = live && step.status === "in_progress";
        return (
          <li key={i} className="flex items-start gap-2">
            {done ? (
              <CheckCircle2 aria-label="Done:" className="mt-0.5 h-3 w-3 shrink-0 text-[var(--success)]" />
            ) : current ? (
              <Loader2 aria-label="In progress:" className="mt-0.5 h-3 w-3 shrink-0 text-[var(--accent)] motion-safe:animate-spin" />
            ) : (
              <Circle aria-label="To do:" className="mt-0.5 h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
            )}
            <span className={done ? "opacity-70" : current ? "font-medium text-[var(--fg)]" : ""}>{step.content}</span>
          </li>
        );
      })}
    </ul>
  );
}

export function isDone(step: PlanStepEntry): boolean {
  return step.status === "completed" || step.status === "done";
}

const OLD_TEXT = ["old_string", "old_text", "old_str", "OldString", "TargetContent"];
const NEW_TEXT = ["new_string", "new_text", "new_str", "NewString", "ReplacementContent"];

/** What an edit changed, as a diff. Empty when the tool did not say. */
function editDiff(tool: WorkToolStep): string {
  const patch = argument(tool, ["patch", "diff"]);
  if (patch) return patch;
  const before = argument(tool, OLD_TEXT);
  const after = argument(tool, NEW_TEXT) || argument(tool, ["content", "new_content", "CodeContent"]);
  const mark = (text: string, sign: string) => (text ? text.replace(/\n$/, "").split("\n").map((line) => sign + line) : []);
  return [...mark(before, "-"), ...mark(after, "+")].join("\n");
}

export function isRunning(tool: WorkToolStep): boolean {
  return tool.status === "running" || (tool.status === undefined && tool.output === undefined && !tool.is_error);
}

/** Arguments and results used to be saved up to here, without saying that the rest was missing. */
const OLD_LIMIT = 400;

function argumentsAreCut(text: string): boolean {
  if (text.length < OLD_LIMIT) return false;
  try {
    JSON.parse(text);
  } catch {
    return true;
  }
  return /\[… \d+ characters left out …\]/.test(text);
}

/** One thing the agent did. Opens to show the whole command or change, and what came back. */
export const ToolStep = memo(function ToolStep({ tool, problem, onLoadOutput }: { tool: WorkToolStep; problem?: string; onLoadOutput?: () => void }) {
  const [open, setOpen] = useState(false);
  const category = classifyTool(tool);
  const { icon: Icon, did } = CATEGORIES[category];
  const target = toolTarget(tool, category);
  const command = category === "command" ? commandOf(tool) : "";
  const diff = open && category === "edit" ? editDiff(tool) : "";
  const known = Boolean(command || diff);
  const unloaded = tool.has_output && tool.output === undefined;
  return (
    <div data-tool-step={tool.name} className={`rounded-lg transition-colors ${open ? "bg-[var(--surface)] ring-1 ring-[var(--border)]" : "hover:bg-[var(--surface-hover)]"}`}>
      <button
        type="button"
        aria-expanded={open}
        title={toolLabel(tool.name)}
        onClick={() => {
          if (!open && unloaded) onLoadOutput?.();
          setOpen(!open);
        }}
        className="flex w-full items-center gap-2 px-2 py-1 text-start text-[12px] text-[var(--fg-muted)] transition hover:text-[var(--fg)] touch:min-h-11"
      >
        <Icon className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
        <span className="shrink-0">{goesByName(category) || !target ? toolLabel(tool.name) : did}</span>
        <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-[var(--fg)]">{target}</span>
        {tool.duration_ms != null && tool.duration_ms >= 1000 && (
          <span className="shrink-0 text-[11px] tabular-nums text-[var(--fg-subtle)]">{formatDuration(tool.duration_ms)}</span>
        )}
        {tool.is_error ? (
          <span className="flex shrink-0 items-center gap-1 text-[11px] font-medium text-[var(--danger)]">
            <XCircle className="h-3 w-3" />
            Failed
          </span>
        ) : (
          <Check aria-label="Done" className="h-3 w-3 shrink-0 text-[var(--success)]" />
        )}
        <Chevron open={open} />
      </button>
      {open && (
        <div className="nb-reveal space-y-2 border-t border-[var(--border)]/60 p-2 text-[12px]">
          {command && <CodeBlock lang="sh" code={command} />}
          {diff && <CodeBlock lang="diff" code={diff} />}
          {!known && tool.arguments && tool.arguments !== "{}" && <CodeBlock lang="json" code={prettyJson(tool.arguments)} />}
          {!unloaded && argumentsAreCut(tool.arguments) && (
            <p className="px-1 text-[11.5px] text-[var(--fg-subtle)]">This step was long. Only part of what it was given was saved.</p>
          )}
          {tool.output?.length === OLD_LIMIT && <p className="px-1 text-[11.5px] text-[var(--fg-subtle)]">Only the start of the result was saved.</p>}
          {tool.output?.trim() ? (
            <div className="relative">
              <pre
                tabIndex={0}
                aria-label="Result"
                className={`max-h-72 overflow-auto whitespace-pre-wrap rounded-lg bg-[var(--code-bg)] p-2.5 pe-10 font-mono text-[11.5px] leading-relaxed [overflow-wrap:anywhere] ${
                  tool.is_error ? "text-[var(--danger)]" : "text-[var(--fg-muted)]"
                }`}
              >
                {tool.output}
              </pre>
              <CopyButton
                text={tool.output}
                title="Copy result"
                iconOnly
                className="absolute end-1.5 top-1.5 inline-flex h-6 w-6 items-center justify-center rounded-md text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11 touch:w-11"
              />
            </div>
          ) : unloaded && problem ? (
            <p role="alert" className="flex flex-wrap items-center gap-x-2 px-1 text-[var(--danger)]">
              Could not load the result: {problem}
              <button type="button" onClick={onLoadOutput} className="font-medium text-[var(--accent)] hover:underline touch:min-h-11">
                Try again
              </button>
            </p>
          ) : (
            <p className="px-1 text-[var(--fg-subtle)]">{unloaded ? "Loading the result…" : "It returned nothing."}</p>
          )}
        </div>
      )}
    </div>
  );
});

function prettyJson(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}
