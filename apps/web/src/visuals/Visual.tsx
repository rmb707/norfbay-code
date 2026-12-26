import { ChartColumn, Code2, Eye, Table2, Workflow, type LucideIcon } from "lucide-react";
import { lazy, Suspense, useMemo, useRef, useState, type ReactNode } from "react";
import { CopyButton } from "../components/CopyButton";
import { readChart, type Chart } from "./chart";
import { ChartTable, ChartView } from "./ChartView";

const Diagram = lazy(() => import("./Diagram"));

export const TOOL =
  "inline-flex h-6 items-center justify-center gap-1 rounded-md px-1.5 text-[11px] text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11 touch:min-w-11";

/** Stands where something to look at is still being written, in place of its code. */
export function Coming({ what, icon: Icon = ChartColumn }: { what: string; icon?: LucideIcon }) {
  return (
    <div data-visual="coming" role="status" className="my-2 flex h-24 items-center justify-center gap-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)] text-[12px] text-[var(--fg-muted)]">
      <Icon aria-hidden="true" className="size-4 text-[var(--accent)] motion-safe:animate-pulse" />
      {what}
    </div>
  );
}

export const FRAME = "my-2 overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm";
export const HEAD = "flex min-w-0 flex-wrap items-center gap-1 px-3.5 pt-2.5 text-[11px]";
export const NAME = "mr-auto min-w-0 pr-2 text-[13px] font-semibold leading-snug text-[var(--fg)] [overflow-wrap:anywhere]";

/** A chart or a diagram that an agent wrote in its reply. */
export function Visual({ lang, source, live = false }: { lang: "chart" | "mermaid"; source: string; live?: boolean }) {
  // One that was watched arriving draws itself. In an old chat it's just there.
  const arrives = useRef(live);
  const [view, setView] = useState<"picture" | "table" | "code">("picture");
  const [wrong, setWrong] = useState("");
  const chart = useMemo(() => (lang === "chart" && !live ? readChart(source) : null), [lang, source, live]);
  const problem = typeof chart === "string" ? chart : wrong;
  const drawn = chart && typeof chart === "object" ? (chart as Chart) : null;
  const name = drawn?.title || (lang === "mermaid" ? "Diagram" : drawn?.form === "stats" ? "Key figures" : drawn?.form === "meter" ? "Progress" : "Chart");

  if (live) return lang === "chart" ? <Coming what="Drawing a chart…" /> : <Coming what="Drawing a diagram…" icon={Workflow} />;
  const shown = problem ? "code" : view;
  let body: ReactNode;
  if (shown === "code") body = <pre tabIndex={0} className="max-h-[360px] overflow-auto bg-[var(--code-bg)] p-3 font-mono text-[12px] leading-relaxed text-[var(--fg)]">{source}</pre>;
  else if (!drawn) body = <Suspense fallback={<div className="h-40" />}><Diagram source={source} onWrong={setWrong} /></Suspense>;
  else body = shown === "table" ? <ChartTable chart={drawn} /> : <ChartView chart={drawn} arrives={arrives.current} />;
  return (
    <figure data-visual={problem ? "broken" : lang} aria-label={name} className={FRAME}>
      <figcaption className={HEAD}>
        <span dir="auto" className={NAME}>{name}</span>
        {drawn && (
          <button type="button" data-visual-table="true" aria-pressed={view === "table"} onClick={() => setView(view === "table" ? "picture" : "table")} className={TOOL}>
            {view === "table" ? <Eye className="size-3" /> : <Table2 className="size-3" />}
            {view === "table" ? "Chart" : "Table"}
          </button>
        )}
        {!drawn && !problem && (
          <button type="button" aria-pressed={view === "code"} onClick={() => setView(view === "code" ? "picture" : "code")} className={TOOL}>
            {view === "code" ? <Eye className="size-3" /> : <Code2 className="size-3" />}
            {view === "code" ? "Diagram" : "Code"}
          </button>
        )}
        <CopyButton text={source} className={TOOL} />
      </figcaption>
      {problem && <p className="px-3.5 pt-1 pb-2 text-[12px] text-[var(--fg-muted)]">This {lang === "chart" ? "chart" : "diagram"} can't be drawn. {problem}</p>}
      {body}
      {drawn?.note && !problem && <p dir="auto" className="px-3.5 pb-3 text-[11.5px] text-[var(--fg-subtle)]">{drawn.note}</p>}
    </figure>
  );
}
