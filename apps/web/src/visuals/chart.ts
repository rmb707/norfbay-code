/** What an agent writes in a ```chart block, in the few shapes models like to write it. */
export type ChartForm = "bar" | "column" | "line" | "area" | "share" | "stats" | "meter";

export interface ChartSeries {
  name: string;
  values: (number | null)[];
}

export interface ChartItem {
  label: string;
  value: number;
  unit?: string;
  /** What it was before. */
  was?: number;
  /** What it can be at most. */
  of?: number;
  /** Whether less of it is better. */
  lessIsBetter?: boolean;
  trend?: number[];
}

export interface Chart {
  form: ChartForm;
  title: string;
  note: string;
  unit: string;
  labels: string[];
  series: ChartSeries[];
  items: ChartItem[];
  stacked: boolean;
  goal?: { name: string; value: number };
  /** The one bar the chart is about. */
  highlight?: string;
}

const FORMS: Record<string, ChartForm> = {
  bar: "bar", bars: "bar", hbar: "bar", horizontalbar: "bar", ranking: "bar",
  column: "column", columns: "column", histogram: "column", stacked: "column",
  line: "line", lines: "line", trend: "line", area: "area",
  share: "share", pie: "share", donut: "share", doughnut: "share",
  stats: "stats", stat: "stats", kpi: "stats", metrics: "stats", number: "stats",
  meter: "meter", meters: "meter", progress: "meter", gauge: "meter",
};

/** More than this is a table, not a picture. */
const MOST_SERIES = 8;
const MOST_LABELS = 400;

type Loose = Record<string, unknown>;
const isObject = (it: unknown): it is Loose => typeof it === "object" && it !== null && !Array.isArray(it);
const list = (it: unknown): unknown[] => (Array.isArray(it) ? it : []);
const words = (it: unknown): string => (typeof it === "string" || typeof it === "number" ? String(it) : "");
const first = (from: Loose, ...names: string[]) => names.map((name) => from[name]).find((it) => it !== undefined && it !== null);

/** Also "1,284", "42%" and "$3.50", which models write although they were asked for numbers. */
export function amount(it: unknown): number | null {
  if (typeof it === "number") return Number.isFinite(it) ? it : null;
  if (typeof it !== "string") return null;
  const plain = it.replace(/[,\s$€£%]/g, "");
  return /^[-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?$/i.test(plain) ? Number(plain) : null;
}

function itemFrom(it: unknown): ChartItem | null {
  if (!isObject(it)) return null;
  const value = amount(first(it, "value", "amount", "count", "y"));
  if (value === null) return null;
  const good = words(first(it, "good", "better")).toLowerCase();
  return {
    label: words(first(it, "label", "name", "title", "x")),
    value,
    unit: words(first(it, "unit", "suffix")) || undefined,
    was: amount(first(it, "was", "before", "previous")) ?? undefined,
    of: amount(first(it, "of", "max", "total", "limit")) ?? undefined,
    lessIsBetter: good === "down" || good === "less" || good === "lower",
    trend: list(it.trend).map(amount).filter((point) => point !== null),
  };
}

/** The chart, or why it can't be drawn. */
export function readChart(source: string): Chart | string {
  let spec: unknown;
  try {
    // A comma too many is the usual slip.
    spec = JSON.parse(source.replace(/,(\s*[\]}])/g, "$1"));
  } catch {
    return "It is not valid JSON.";
  }
  if (!isObject(spec)) return "It has to be one JSON object.";
  const data = isObject(spec.data) ? spec.data : spec;
  const asked = words(first(spec, "type", "form", "kind")).toLowerCase().replace(/[-_\s]|chart$/g, "");
  const form = FORMS[asked];
  if (!form) return asked ? `There is no chart of the type “${asked}”.` : "It doesn't say its type.";

  const rows = list(first(spec, "items", "rows", "tiles") ?? (Array.isArray(spec.data) ? spec.data : data.items)).map(itemFrom);
  let items = rows.filter((it) => it !== null);
  if (items.length < rows.length) return `${rows.length - items.length} of its ${rows.length} values are not numbers.`;
  let labels = list(first(data, "labels", "categories", "x")).map(words);
  const lines = list(first(data, "series", "datasets"));
  let series = lines.filter(isObject).map((line, i) => ({
    name: words(first(line, "name", "label")) || `Series ${i + 1}`,
    values: list(first(line, "values", "data", "y")).map(amount),
  }));
  const alone = list(first(data, "values", "y")).map(amount);
  if (series.length === 0 && alone.length > 0) series = [{ name: words(first(spec, "name")) || words(spec.title), values: alone }];
  if (series.length === 0 && items.length > 0) {
    labels = items.map((it) => it.label);
    series = [{ name: words(first(spec, "name")) || words(spec.title), values: items.map((it) => it.value) }];
  }
  if (items.length === 0 && series.length > 0) {
    items = labels.flatMap((label, i) => (series[0].values[i] == null ? [] : [{ label, value: series[0].values[i] }]));
  }
  if (items.length === 0 && !series.some((line) => line.values.some((value) => value !== null))) return "It has no numbers.";
  if (series.length > MOST_SERIES) return `It has ${series.length} series. More than ${MOST_SERIES} can't be told apart.`;
  if (labels.length > MOST_LABELS) return `It has ${labels.length} labels, which is more than fits.`;
  if (form === "share" && items.some((it) => it.value < 0)) return "Parts of a whole can't be less than nothing.";
  const goal = isObject(spec.goal) ? { name: words(first(spec.goal, "name", "label")) || "Goal", value: amount(spec.goal.value) } : { name: "Goal", value: amount(spec.goal) };
  return {
    form,
    title: words(spec.title),
    note: words(first(spec, "note", "source", "caption")),
    unit: words(first(spec, "unit", "suffix")),
    labels,
    series: series.map((line) => ({ ...line, values: labels.map((_, i) => line.values[i] ?? null) })),
    items,
    stacked: spec.stacked === true || asked === "stacked",
    goal: goal.value === null ? undefined : { name: goal.name, value: goal.value },
    highlight: words(spec.highlight) || undefined,
  };
}

const PLAIN = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });
const SHORT = new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 });

/** A number with its unit, as people write it: $3.50, 42%, 1,284 ms. */
export function written(value: number, unit = "", short = false): string {
  const digits = (short && Math.abs(value) >= 10_000 ? SHORT : PLAIN).format(Math.abs(value));
  const sign = value < 0 ? "−" : "";
  if (/^[$€£¥]$/.test(unit)) return `${sign}${unit}${digits}`;
  return `${sign}${digits}${unit && !/^[%°×x]/.test(unit) ? " " : ""}${unit}`;
}

/** Round numbers from below the smallest value to above the largest. The length of a bar only says something from zero on,
 *  so zero is one of them, unless `free` is set for lines that lie close together far from it. */
export function scale(values: number[], free = false, most = 5): number[] {
  const [least, largest] = [Math.min(...values), Math.max(...values)];
  const near = !free || largest - least > Math.max(Math.abs(least), Math.abs(largest)) * 0.4 || largest === least;
  const low = near ? Math.min(0, least) : least, high = near ? Math.max(0, largest) : largest;
  const span = high - low || 1;
  const rough = span / most, power = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 2.5, 5, 10].map((it) => it * power).find((it) => it >= rough * 0.999) ?? 10 * power;
  const steps: number[] = [];
  for (let i = Math.floor(low / step + 1e-9); i <= Math.ceil(high / step - 1e-9); i++) steps.push(Number((i * step).toPrecision(12)));
  return steps.length > 1 ? steps : [0, 1];
}

/** The largest parts, and the rest as one, because more than six can't be told apart in one bar. */
export function parts(items: ChartItem[], most = 6): ChartItem[] {
  const shown = items.filter((it) => it.value > 0);
  if (shown.length <= most) return shown;
  const sorted = shown.toSorted((a, b) => b.value - a.value);
  const rest = sorted.slice(most - 1);
  return [...sorted.slice(0, most - 1), { label: `${rest.length} others`, value: rest.reduce((sum, it) => sum + it.value, 0) }];
}
