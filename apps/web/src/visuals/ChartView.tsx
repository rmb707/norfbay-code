import { ArrowDownRight, ArrowUpRight } from "lucide-react";
import { useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { parts, scale, written, type Chart, type ChartItem } from "./chart";

const HEIGHT = 180;
const MOST_BARS = 24;
const QUIET = "color-mix(in srgb, var(--fg-subtle) 55%, transparent)";

/** One series has the color of the app. More of them have the ones that people with any eyesight can tell apart. */
const colorOf = (at: number, of: number) => (of < 2 ? "var(--accent)" : `var(--chart-${at + 1})`);

function Legend({ chart, shape = "rounded-[3px] size-2.5" }: { chart: Chart; shape?: string }) {
  if (chart.series.length < 2) return null;
  return (
    <ul className="mb-2.5 flex flex-wrap gap-x-4 gap-y-1 text-[11.5px] text-[var(--fg-muted)]">
      {chart.series.map(({ name }, i) => (
        <li key={i} className="flex items-center gap-1.5">
          <span aria-hidden="true" className={shape} style={{ background: colorOf(i, chart.series.length) }} />
          <span dir="auto">{name}</span>
        </li>
      ))}
    </ul>
  );
}

/** Rows to compare: a name, a bar and its number, all from the same line. */
function Bars({ chart }: { chart: Chart }) {
  const { labels, series, unit, goal } = chart;
  const shown = labels.slice(0, MOST_BARS);
  const numbers = series.flatMap((line) => line.values.filter((value) => value !== null));
  const low = Math.min(0, ...numbers), high = Math.max(0, goal?.value ?? 0, ...numbers), span = high - low || 1;
  const at = (value: number) => ((value - low) / span) * 100;
  const longest = Math.max(...numbers.map((value) => written(value, unit).length));
  return (
    <div>
      <Legend chart={chart} />
      <div className="grid grid-cols-[minmax(0,max-content)_1fr] items-center gap-x-3 gap-y-1.5 text-[12px]" style={{ "--room": `${longest * 0.62 + 0.8}em` } as CSSProperties}>
        {shown.map((label, row) => (
          <div key={row} className="group/bar contents">
            <span dir="auto" title={label} className="max-w-[min(15rem,38cqw)] truncate text-right text-[var(--fg-muted)] group-hover/bar:text-[var(--fg)]">{label}</span>
            <div className="relative space-y-0.5 py-0.5 pr-[var(--room)]">
              {series.map((line, i) => {
                const value = line.values[row];
                if (value === null) return <div key={i} className="h-3" />;
                const quiet = chart.highlight && series.length < 2 && chart.highlight !== label;
                return (
                  <div key={i} className={`relative ${series.length < 2 ? "h-4" : "h-3"}`}>
                    <div
                      data-bar={value}
                      className={`nb-grow absolute inset-y-0 ${value < 0 ? "rounded-l-[4px] [--from:right]" : "rounded-r-[4px] [--from:left]"}`}
                      style={{ left: `${at(Math.min(0, value))}%`, width: `max(2px, ${(Math.abs(value) / span) * 100}%)`, background: quiet ? QUIET : colorOf(i, series.length), animationDelay: `${row * 25}ms` }}
                    />
                    <span className="absolute inset-y-0 flex items-center pl-1.5 text-[11.5px] leading-none tabular-nums whitespace-nowrap text-[var(--fg)]" style={{ left: `${at(Math.max(0, value))}%` }}>
                      {written(value, unit)}
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
        ))}
      </div>
      {goal && <p className="mt-2 text-[11.5px] text-[var(--fg-muted)]">{goal.name}: <span className="tabular-nums text-[var(--fg)]">{written(goal.value, unit)}</span></p>}
      {labels.length > shown.length && <p className="mt-2 text-[11.5px] text-[var(--fg-subtle)]">and {labels.length - shown.length} more in the table</p>}
    </div>
  );
}

function useWidth() {
  const ref = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(600);
  useLayoutEffect(() => {
    const watch = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width || 600));
    if (ref.current) watch.observe(ref.current);
    return () => watch.disconnect();
  }, []);
  return [ref, width] as const;
}

/** Lines, areas and columns along the same axis. What a place in it says shows when it is pointed at, or with the arrow keys. */
function Plot({ chart }: { chart: Chart }) {
  const { form, labels, series, unit, goal, stacked } = chart;
  const [at, setAt] = useState<number | null>(null);
  const [ref, width] = useWidth();
  const columns = form === "column";
  const sums = labels.map((_, i) => series.reduce((sum, line) => sum + (line.values[i] ?? 0), 0));
  const numbers = stacked && columns ? sums : series.flatMap((line) => line.values.filter((value) => value !== null));
  const steps = scale(goal ? [...numbers, goal.value] : numbers, form === "line");
  const [low, high] = [steps[0], steps[steps.length - 1]];
  const y = (value: number) => ((value - low) / (high - low)) * 100;
  const x = (i: number) => (columns ? ((i + 0.5) / labels.length) * 100 : labels.length < 2 ? 50 : (i / (labels.length - 1)) * 100);
  const longest = Math.max(1, ...labels.map((label) => label.length));
  const every = Math.max(1, Math.ceil((labels.length * (Math.min(longest, 18) * 6.2 + 24)) / width));
  const move = (e: React.KeyboardEvent) => {
    const last = labels.length - 1, now = at ?? last;
    const next = { ArrowLeft: Math.max(0, now - (at === null ? 0 : 1)), ArrowRight: Math.min(last, now + 1), Home: 0, End: last }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    setAt(next);
  };
  const point = (e: React.MouseEvent<HTMLDivElement>) => {
    const box = e.currentTarget.getBoundingClientRect(), share = (e.clientX - box.left) / box.width;
    const near = columns ? Math.floor(share * labels.length) : Math.round(share * (labels.length - 1));
    setAt(Math.max(0, Math.min(labels.length - 1, near)));
  };
  // A line stops where a number is missing.
  const runs = (values: (number | null)[]) =>
    values.reduce<number[][]>((all, value, i) => {
      if (value === null) all.push([]);
      else all[all.length - 1].push(i);
      return all;
    }, [[]]).filter((run) => run.length > 0);
  const path = (values: (number | null)[], run: number[]) => run.map((i, n) => `${n ? "L" : "M"}${x(i)} ${100 - y(values[i]!)}`).join("");
  return (
    <div>
      <Legend chart={chart} shape={columns ? undefined : "h-[3px] w-3.5 rounded-full"} />
      <div
        role="group"
        tabIndex={0}
        aria-label={`${chart.title || "Chart"}. Arrow keys go through the values.`}
        onKeyDown={move}
        onBlur={() => setAt(null)}
        onMouseLeave={() => setAt(null)}
        className="flex rounded-lg focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-[var(--accent)]"
      >
        <div aria-hidden="true" className="relative w-14 shrink-0 text-right text-[10.5px] tabular-nums text-[var(--fg-subtle)]" style={{ height: HEIGHT }}>
          {steps.map((value) => (
            <span key={value} className="absolute right-2.5 translate-y-1/2 leading-none whitespace-nowrap" style={{ bottom: `${y(value)}%` }}>{written(value, unit, true)}</span>
          ))}
        </div>
        <div ref={ref} onMouseMove={point} className={`relative min-w-0 flex-1 ${columns ? "" : "mr-2"}`} style={{ height: HEIGHT }}>
          {steps.map((value) => (
            <div key={value} aria-hidden="true" className={`absolute inset-x-0 h-px ${value === 0 ? "bg-[var(--border-strong)]" : "bg-[var(--border)]"}`} style={{ bottom: `${y(value)}%` }} />
          ))}
          {columns ? (
            <div aria-hidden="true" className="absolute inset-0 flex">
              {labels.map((label, i) => {
                let [up, down] = [0, 0];
                return (
                  <div key={i} className={`relative flex min-w-0 flex-1 justify-center gap-0.5 px-[8%] transition-opacity duration-150 ${at === null || at === i ? "" : "opacity-50"}`}>
                    {series.map((line, n) => {
                      const value = line.values[i];
                      if (value === null) return stacked ? null : <div key={n} className="max-w-6 flex-1" />;
                      const from = stacked ? (value < 0 ? down : up) : 0;
                      if (value < 0) down += value;
                      else up += value;
                      const quiet = chart.highlight && series.length < 2 && chart.highlight !== label;
                      const last = !stacked || series.slice(n + 1).every((after) => !after.values[i]);
                      const bar = (
                        <div
                          data-bar={value}
                          className={`nb-grow absolute inset-x-0 ${value < 0 ? `[--from:top] ${last ? "rounded-b-[4px]" : ""}` : `[--from:bottom] ${last ? "rounded-t-[4px]" : ""}`}`}
                          style={{ bottom: `${y(Math.min(from, from + value))}%`, height: `calc(max(2px, ${(Math.abs(value) / (high - low)) * 100}%)${last ? "" : " - 2px"})`, background: quiet ? QUIET : colorOf(n, series.length), animationDelay: `${i * 15}ms` }}
                        />
                      );
                      return stacked ? <div key={n} className="pointer-events-none absolute inset-y-0 left-1/2 w-[84%] max-w-6 -translate-x-1/2">{bar}</div> : <div key={n} className="relative max-w-6 flex-1">{bar}</div>;
                    })}
                  </div>
                );
              })}
            </div>
          ) : (
            <svg aria-hidden="true" viewBox="0 0 100 100" preserveAspectRatio="none" className="absolute inset-0 size-full overflow-visible">
              {series.map((line, n) =>
                runs(line.values).map((run, i) => (
                  <g key={`${n}-${i}`} className="nb-draw">
                    {form === "area" && <path d={`${path(line.values, run)}L${x(run[run.length - 1])} ${100 - y(0)}L${x(run[0])} ${100 - y(0)}Z`} fill={colorOf(n, series.length)} opacity={0.12} />}
                    <path d={path(line.values, run)} fill="none" stroke={colorOf(n, series.length)} strokeWidth={2} strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
                  </g>
                )),
              )}
            </svg>
          )}
          {goal && (
            <div aria-hidden="true" className="pointer-events-none absolute inset-x-0 border-t-[1.5px] border-dashed border-[var(--fg-muted)]" style={{ bottom: `${y(goal.value)}%` }}>
              <span className="absolute right-0 bottom-0.5 rounded bg-[var(--surface)]/85 px-1 text-[10.5px] tabular-nums text-[var(--fg-muted)]">{goal.name} {written(goal.value, unit)}</span>
            </div>
          )}
          {!columns && at !== null && <div aria-hidden="true" className="absolute inset-y-0 w-px bg-[var(--border-strong)]" style={{ left: `${x(at)}%` }} />}
          {!columns &&
            series.map((line, n) => {
              // The end of a line is marked, and the place that is pointed at.
              const i = at ?? line.values.findLastIndex((value) => value !== null);
              const value = line.values[i];
              return value == null ? null : (
                <span key={n} aria-hidden="true" className="absolute size-2 -translate-x-1/2 translate-y-1/2 rounded-full ring-2 ring-[var(--surface)]" style={{ left: `${x(i)}%`, bottom: `${y(value)}%`, background: colorOf(n, series.length) }} />
              );
            })}
          {at !== null && (
            <div
              role="status"
              className="nb-glass-popover pointer-events-none absolute top-0 z-10 w-max max-w-60 min-w-28 rounded-xl px-3 py-2 text-[11.5px] shadow-lg"
              style={x(at) < 50 ? { left: `calc(${x(at)}% + 14px)` } : { right: `calc(${100 - x(at)}% + 14px)` }}
            >
              <div dir="auto" className="text-[var(--fg-muted)]">{labels[at]}</div>
              {series.map((line, n) => (
                <div key={n} className="mt-0.5 flex items-center gap-2 text-[var(--fg-muted)]">
                  {series.length > 1 && <span aria-hidden="true" className="h-[3px] w-3 shrink-0 rounded-full" style={{ background: colorOf(n, series.length) }} />}
                  <span className="text-[13px] font-semibold tabular-nums text-[var(--fg)]">{line.values[at] === null ? "no value" : written(line.values[at]!, unit)}</span>
                  {series.length > 1 && <span dir="auto" className="min-w-0 truncate">{line.name}</span>}
                </div>
              ))}
              {stacked && series.length > 1 && <div className="mt-1 border-t border-[var(--border)] pt-1 tabular-nums text-[var(--fg)]">{written(sums[at], unit)} in all</div>}
            </div>
          )}
        </div>
      </div>
      <div aria-hidden="true" className={`relative mt-2 ml-14 h-3.5 text-[10.5px] tabular-nums text-[var(--fg-subtle)] ${columns ? "" : "mr-2"}`}>
        {labels.map((label, i) =>
          i % every === 0 ? (
            <span key={i} dir="auto" title={label} className={`absolute max-w-28 truncate whitespace-nowrap ${!columns && i === labels.length - 1 ? "-translate-x-full" : "-translate-x-1/2"}`} style={{ left: `${x(i)}%` }}>{label}</span>
          ) : null,
        )}
      </div>
    </div>
  );
}

/** One whole and its parts. */
function Share({ chart }: { chart: Chart }) {
  const shown = parts(chart.items), all = shown.reduce((sum, it) => sum + it.value, 0) || 1;
  const percent = (value: number) => written(Math.round((value / all) * 1000) / 10, "%");
  return (
    <div>
      <div aria-hidden="true" className="nb-grow flex h-7 gap-0.5 [--from:left]">
        {shown.map((it, i) => (
          <div key={i} title={`${it.label}: ${percent(it.value)}`} className="min-w-1 rounded-[4px]" style={{ flexGrow: it.value, flexBasis: 0, background: `var(--chart-${i + 1})` }} />
        ))}
      </div>
      <ul className="mt-3 grid grid-cols-[repeat(auto-fill,minmax(11rem,1fr))] gap-x-5 gap-y-1.5 text-[12px]">
        {shown.map((it, i) => (
          <li key={i} className="flex min-w-0 items-center gap-2">
            <span aria-hidden="true" className="size-2.5 shrink-0 rounded-[3px]" style={{ background: `var(--chart-${i + 1})` }} />
            <span dir="auto" className="min-w-0 truncate text-[var(--fg-muted)]" title={it.label}>{it.label}</span>
            <span className="ml-auto shrink-0 font-medium tabular-nums text-[var(--fg)]">{percent(it.value)}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

function Change({ it, unit }: { it: ChartItem; unit: string }) {
  if (it.was === undefined || it.was === it.value) return null;
  const more = it.value > it.was, good = more !== !!it.lessIsBetter;
  const by = it.was === 0 ? written(it.value - it.was, unit) : written(Math.round((Math.abs(it.value - it.was) / Math.abs(it.was)) * 1000) / 10, "%");
  const Icon = more ? ArrowUpRight : ArrowDownRight;
  return (
    <span className="mt-1 flex items-center gap-1 text-[11.5px] text-[var(--fg-muted)]">
      <Icon aria-hidden="true" className={`size-3.5 ${good ? "text-[var(--success)]" : "text-[var(--danger)]"}`} />
      <span className="tabular-nums">{by} {more ? "more" : "less"} than {written(it.was, unit)}</span>
    </span>
  );
}

function Spark({ points }: { points: number[] }) {
  if (points.length < 2) return null;
  const low = Math.min(...points), span = Math.max(...points) - low || 1;
  const path = points.map((value, i) => `${i ? "L" : "M"}${(i / (points.length - 1)) * 100} ${30 - ((value - low) / span) * 26 - 2}`).join("");
  return (
    <svg aria-hidden="true" viewBox="0 0 100 30" preserveAspectRatio="none" className="mt-2 h-7 w-full overflow-visible">
      <path d={path} fill="none" stroke="var(--accent)" strokeWidth={2} strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

function Stats({ chart }: { chart: Chart }) {
  return (
    <div className="grid grid-cols-[repeat(auto-fit,minmax(8.5rem,1fr))] gap-2">
      {chart.items.map((it, i) => {
        const unit = it.unit ?? chart.unit;
        return (
          <div key={i} className="min-w-0 rounded-xl border border-[var(--border)] bg-[var(--glass-card)] px-3.5 py-2.5">
            <div dir="auto" className="truncate text-[11.5px] text-[var(--fg-muted)]" title={it.label}>{it.label}</div>
            <div className="mt-0.5 truncate text-[22px] leading-tight font-semibold tracking-tight text-[var(--fg)]" title={written(it.value, unit)}>{written(it.value, unit)}</div>
            <Change it={it} unit={unit} />
            <Spark points={it.trend ?? []} />
          </div>
        );
      })}
    </div>
  );
}

/** How far along each of them is. */
function Meters({ chart }: { chart: Chart }) {
  return (
    <ul className="grid grid-cols-[minmax(0,max-content)_1fr_auto] items-center gap-x-3 gap-y-2.5 text-[12px]">
      {chart.items.map((it, i) => {
        const unit = it.unit ?? chart.unit, of = it.of ?? (unit === "%" ? 100 : Math.max(...chart.items.map((other) => other.value)) || 1);
        return (
          <li key={i} className="contents">
            <span dir="auto" className="max-w-[min(15rem,38cqw)] truncate text-[var(--fg-muted)]" title={it.label}>{it.label}</span>
            <span aria-hidden="true" className="h-2 overflow-hidden rounded-full bg-[var(--accent-soft)]">
              <span className="nb-grow block h-full rounded-full bg-[var(--accent)] [--from:left]" style={{ width: `${Math.max(0, Math.min(100, (it.value / of) * 100))}%` }} />
            </span>
            <span className="text-right tabular-nums whitespace-nowrap text-[var(--fg)]">{it.of === undefined ? written(it.value, unit) : `${written(it.value)} of ${written(it.of, unit)}`}</span>
          </li>
        );
      })}
    </ul>
  );
}

export function ChartView({ chart, arrives }: { chart: Chart; arrives: boolean }) {
  const View = { bar: Bars, column: Plot, line: Plot, area: Plot, share: Share, stats: Stats, meter: Meters }[chart.form];
  return (
    <div data-chart={chart.form} data-arrives={arrives || undefined} className="@container px-3.5 pt-3 pb-3.5">
      <View chart={chart} />
      <div className="sr-only"><ChartTable chart={chart} /></div>
    </div>
  );
}

/** Every number of a chart, for those who can't see it or want to copy it. */
export function ChartTable({ chart }: { chart: Chart }) {
  const { items, labels, series, unit, form } = chart;
  const cell = "border-t border-[var(--border)] px-3.5 py-1.5";
  if (form === "stats" || form === "meter" || form === "share") {
    const all = items.reduce((sum, it) => sum + it.value, 0) || 1;
    return (
      <div tabIndex={0} role="group" aria-label={chart.title || "Values"} className="mt-2 max-h-[360px] overflow-auto">
        <table className="w-full text-left text-[12px]">
          <tbody>
            {items.map((it, i) => (
              <tr key={i}>
                <th scope="row" className={`${cell} font-normal text-[var(--fg-muted)]`}>{it.label}</th>
                <td className={`${cell} text-right tabular-nums text-[var(--fg)]`}>{written(it.value, it.unit ?? unit)}</td>
                {form === "share" && <td className={`${cell} text-right tabular-nums text-[var(--fg-muted)]`}>{written(Math.round((it.value / all) * 1000) / 10, "%")}</td>}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    );
  }
  return (
    <div tabIndex={0} role="group" aria-label={chart.title || "Values"} className="mt-2 max-h-[360px] overflow-auto">
      <table className="w-full text-left text-[12px]">
        <thead>
          <tr className="text-[11.5px] text-[var(--fg-subtle)]">
            <td className="px-3.5 py-1.5" />
            {series.map((line, i) => <th key={i} scope="col" className="px-3.5 py-1.5 text-right font-medium">{line.name || "Value"}</th>)}
          </tr>
        </thead>
        <tbody>
          {labels.map((label, row) => (
            <tr key={row}>
              <th scope="row" className={`${cell} font-normal text-[var(--fg-muted)]`}>{label}</th>
              {series.map((line, i) => <td key={i} className={`${cell} text-right tabular-nums text-[var(--fg)]`}>{line.values[row] === null ? "" : written(line.values[row]!, unit)}</td>)}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
