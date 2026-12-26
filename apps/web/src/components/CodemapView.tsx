import { ExternalLink, RefreshCw, Repeat, Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { errorText } from "../api";
import { codeApi, type CodeSymbol, type CodemapGraph, type CodemapNode } from "../files/codeApi";
import { BOX, filterNodes, layoutMap, type Box } from "./codemapLayout";
import { Tooltip } from "./Tooltip";

const count = (n: number, what: string) => `${n.toLocaleString()} ${what}${n === 1 ? "" : "s"}`;
const short = (text: string, most: number) => (text.length > most ? `…${text.slice(1 - most)}` : text);

/** Which files use which. A large project begins with its folders. */
export function CodemapView({ projectId, threadId, onOpenFile }: {
  projectId: string;
  threadId?: string;
  onOpenFile: (path: string, line?: number) => void;
}) {
  const [graph, setGraph] = useState<CodemapGraph | null>(null);
  const [focus, setFocus] = useState("");
  const [query, setQuery] = useState("");
  const [symbols, setSymbols] = useState<CodeSymbol[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [asked, setAsked] = useState(0);
  const reload = useCallback(() => setAsked((n) => n + 1), []);

  useEffect(() => {
    window.addEventListener("nb-turn-complete", reload);
    window.addEventListener("focus", reload);
    return () => {
      window.removeEventListener("nb-turn-complete", reload);
      window.removeEventListener("focus", reload);
    };
  }, [reload]);
  useEffect(() => {
    let current = true;
    setLoading(true);
    codeApi.codemap(projectId, { focus, threadId }).then(
      (next) => {
        if (!current) return;
        setGraph(next);
        setError(null);
        setLoading(false);
      },
      (e) => {
        if (!current) return;
        setError(errorText(e));
        setLoading(false);
      },
    );
    return () => {
      current = false;
    };
  }, [projectId, threadId, focus, asked]);

  const wanted = query.trim();
  useEffect(() => {
    if (wanted.length < 2) {
      setSymbols([]);
      return;
    }
    let current = true;
    const timer = window.setTimeout(() => {
      codeApi.symbols(projectId, wanted, threadId).then(
        ({ found }) => current && setSymbols(found),
        (e) => current && setError(errorText(e)),
      );
    }, 180);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [projectId, threadId, wanted]);

  const go = (to: string) => {
    setFocus(to);
    setQuery("");
  };
  const nodes = useMemo(() => filterNodes(graph?.nodes ?? [], query), [graph, query]);
  const layout = useMemo(() => layoutMap(nodes, graph?.edges ?? []), [nodes, graph]);
  const focused = graph?.nodes.find((node) => node.id === focus && !node.is_folder);
  const steps = focus.split("/").filter(Boolean);

  return (
    <div data-codemap-view="true" className="flex flex-col gap-2 text-[12px] text-[var(--fg)]">
      <div className="flex items-center gap-1">
        <label className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 focus-within:border-[var(--accent)]">
          <Search className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
          <input
            data-codemap-search="true"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Find a function, type or file"
            aria-label="Find a function, type or file"
            spellCheck={false}
            autoCapitalize="off"
            className="min-w-0 flex-1 bg-transparent placeholder:text-[var(--fg-subtle)] focus:outline-none"
          />
        </label>
        <Tooltip label="Refresh" side="bottom">
          <button type="button" aria-label="Refresh" onClick={reload} className="nb-tool-btn">
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
          </button>
        </Tooltip>
      </div>

      {symbols.length > 0 && (
        <ul aria-label="Where it is defined" className="max-h-44 overflow-y-auto rounded-lg border border-[var(--border)] py-1">
          {symbols.map((symbol) => (
            <li key={`${symbol.file}:${symbol.line}:${symbol.name}`}>
              <button
                type="button"
                data-codemap-symbol={symbol.name}
                onClick={() => onOpenFile(symbol.file, symbol.line)}
                className="flex w-full items-baseline gap-2 px-2.5 py-1 text-left hover:bg-[var(--surface-hover)] touch:min-h-11 touch:items-center"
              >
                <span className="min-w-0 truncate font-mono">{symbol.name}</span>
                <span className="shrink-0 text-[10.5px] text-[var(--fg-subtle)]">{symbol.kind.replace("_", " ")}</span>
                <span className="min-w-0 flex-1 truncate text-right font-mono text-[10.5px] text-[var(--fg-subtle)]">{symbol.file}:{symbol.line}</span>
              </button>
            </li>
          ))}
        </ul>
      )}

      <div className="flex min-h-7 flex-wrap items-center gap-x-2 gap-y-1">
        <nav aria-label="Place in the project" className="flex min-w-0 flex-wrap items-center text-[var(--fg-muted)]">
          <button
            type="button"
            data-codemap-all="true"
            onClick={() => go("")}
            aria-current={focus ? undefined : "location"}
            className="rounded px-1 py-0.5 hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] aria-[current]:font-medium aria-[current]:text-[var(--fg)] touch:min-h-11"
          >
            Project
          </button>
          {steps.map((step, at) => (
            <span key={at} className="flex min-w-0 items-center">
              <span aria-hidden="true" className="text-[var(--fg-subtle)]">/</span>
              <button
                type="button"
                onClick={() => go(steps.slice(0, at + 1).join("/"))}
                aria-current={at === steps.length - 1 ? "location" : undefined}
                className="truncate rounded px-1 py-0.5 hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] aria-[current]:font-medium aria-[current]:text-[var(--fg)] touch:min-h-11"
              >
                {step === "." ? "Files at the top" : step}
              </button>
            </span>
          ))}
        </nav>
        <span className="flex-1" />
        {focused && (
          <button
            type="button"
            data-codemap-open={focused.id}
            onClick={() => onOpenFile(focused.id)}
            className="inline-flex h-7 items-center gap-1 rounded-md border border-[var(--border-strong)] px-2 font-medium hover:bg-[var(--surface-hover)] touch:h-11"
          >
            <ExternalLink className="h-3 w-3" /> Open file
          </button>
        )}
      </div>

      {error && <p role="alert" className="rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2 text-[var(--danger)]">{error}</p>}
      {nodes.length > 0 ? (
        <Drawing nodes={nodes} graph={graph!} layout={layout} focus={focus} onChoose={(node) => (node.id === focus ? onOpenFile(node.id) : go(node.id))} />
      ) : (
        !error && (
          <p className="py-6 text-center text-[var(--fg-muted)]">
            {!graph ? "Reading the code…" : wanted ? "Nothing on this map has that name." : "No code here that can be drawn."}
          </p>
        )
      )}
      {graph && (
        <p className="flex flex-wrap items-center gap-x-2 text-[11px] text-[var(--fg-subtle)]">
          <span>{count(graph.total_files, "file")}, {count(graph.total_symbols, "symbol")}</span>
          {graph.cycle_count > 0 && (
            <span data-codemap-cycles={graph.cycle_count} title={groupsText(graph)} className="inline-flex items-center gap-1">
              <Repeat className="h-3 w-3" /> {count(graph.cycle_count, "group")} of files that all need each other
            </span>
          )}
          {graph.truncated && <span>Not everything fits. Choose a folder to see all of it.</span>}
        </p>
      )}
    </div>
  );
}

function groupsText({ cycles, cycle_count }: CodemapGraph): string {
  const groups = cycles.map((files) => files.slice(0, 8).join(", ") + (files.length > 8 ? ` and ${files.length - 8} more` : ""));
  return [...groups, ...(cycle_count > cycles.length ? [`and ${cycle_count - cycles.length} more groups`] : [])].join("\n");
}

function Drawing({ nodes, graph, layout, focus, onChoose }: {
  nodes: CodemapNode[];
  graph: CodemapGraph;
  layout: ReturnType<typeof layoutMap>;
  focus: string;
  onChoose: (node: CodemapNode) => void;
}) {
  const [pointed, setPointed] = useState("");
  const lit = pointed || focus;
  const line = (from: Box, to: Box) => {
    const forward = to.x > from.x;
    const [x1, y1] = [from.x + (forward ? BOX.width : 0), from.y + BOX.height / 2];
    const [x2, y2] = [to.x + (forward ? 0 : BOX.width), to.y + BOX.height / 2];
    // In one column it goes around on the left.
    if (from.x === to.x) return `M ${x1} ${y1} C ${x1 - 36} ${y1}, ${x1 - 36} ${y2}, ${x1} ${y2}`;
    const bend = Math.max(24, Math.abs(x2 - x1) * 0.45) * (forward ? 1 : -1);
    return `M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2} ${y2}`;
  };
  return (
    <div className="max-h-[60vh] overflow-auto rounded-lg border border-[var(--border)] bg-[var(--surface)]">
      <svg data-codemap-svg="true" width={layout.width} height={layout.height} role="group" aria-label="Map of the code" className="block">
        {graph.edges.map(({ from, to }) => {
          const [a, b] = [layout.boxes.get(from), layout.boxes.get(to)];
          if (!a || !b || from === to) return null;
          const on = lit === from || lit === to;
          return (
            <path
              key={`${from}>${to}`}
              d={line(a, b)}
              fill="none"
              stroke={on ? "var(--accent)" : "var(--fg-subtle)"}
              strokeWidth={on ? 1.6 : 1}
              strokeOpacity={on ? 1 : lit ? 0.25 : 0.7}
            />
          );
        })}
        {nodes.map((node) => {
          const { x, y } = layout.boxes.get(node.id)!;
          const problems = node.error_count || node.warning_count;
          const color = node.error_count ? "var(--danger)" : "var(--warning)";
          const about = node.is_folder ? count(node.file_count, "file") : count(node.symbol_count, "symbol");
          const name = node.id === "." ? "Files at the top" : node.label;
          return (
            <g
              key={node.id}
              data-codemap-node={node.id}
              role="button"
              tabIndex={0}
              aria-label={`${name}, ${about}${problems ? `, ${node.error_count ? count(node.error_count, "error") : count(node.warning_count, "warning")}` : ""}`}
              onClick={() => onChoose(node)}
              onKeyDown={(e) => {
                if (e.key !== "Enter" && e.key !== " ") return;
                e.preventDefault();
                onChoose(node);
              }}
              onPointerEnter={() => setPointed(node.id)}
              onPointerLeave={() => setPointed("")}
              onFocus={() => setPointed(node.id)}
              onBlur={() => setPointed("")}
              className="cursor-pointer outline-none"
            >
              <title>{[node.id, node.key_symbols.join(", "), `Used by ${node.incoming_count}, uses ${node.outgoing_count}`].filter(Boolean).join("\n")}</title>
              <rect
                x={x}
                y={y}
                width={BOX.width}
                height={BOX.height}
                rx={8}
                fill="var(--bg)"
                stroke={lit === node.id ? "var(--accent)" : problems ? color : "var(--border-strong)"}
                strokeWidth={lit === node.id ? 2 : 1}
              />
              <text x={x + 10} y={y + 20} fill="var(--fg)" fontSize="12" fontWeight="600">{short(name, problems ? 16 : 20)}</text>
              <text x={x + 10} y={y + 36} fill="var(--fg-subtle)" fontSize="10.5">{short(node.is_folder ? about : node.module === "." ? about : node.module, 26)}</text>
              {problems > 0 && (
                <text data-codemap-errors={node.error_count} x={x + BOX.width - 10} y={y + 20} textAnchor="end" fill={color} fontSize="11.5" fontWeight="700">
                  {problems}
                </text>
              )}
            </g>
          );
        })}
      </svg>
    </div>
  );
}
