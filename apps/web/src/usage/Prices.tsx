import { useEffect, useState } from "react";
import { Pencil } from "lucide-react";
import { errorText } from "../api";
import { formatModelLabel, formatProviderName } from "../modelLabels";
import { SettingsGroup } from "../components/SettingsRows";
import { longDay, usageApi, type Price, type PriceTable } from "./usage";
import { Problem, QUIET, SECONDARY, useFresh } from "./UsageSection";

const PARTS = [["in", "Read"], ["read", "Read from cache"], ["write", "Written to cache"], ["out", "Written"]] as const;
const SHOWN = 12;
const dollars = (n: number) => `$${n.toLocaleString(undefined, { minimumFractionDigits: Number.isInteger(n) ? 0 : 2, maximumFractionDigits: 4 })}`;

type Row = PriceTable["rows"][number];

/** What a million tokens cost, for each model that was used. */
export function Prices({ onNotify }: { onNotify: (text: string) => void }) {
  const { data, error, again } = useFresh(usageApi.prices);
  const [table, setTable] = useState<PriceTable | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [all, setAll] = useState(false);
  useEffect(() => setTable(data), [data]);

  if (!table) return error ? <Problem text={error} onRetry={again} /> : <div role="status" aria-label="Loading" className="h-64 animate-pulse rounded-2xl bg-[var(--surface-elevated)]/50 motion-reduce:animate-none" />;

  const run = async (work: () => Promise<PriceTable>, done: string) => {
    setBusy(true);
    setProblem("");
    try {
      setTable(await work());
      setEditing(null);
      onNotify(done);
    } catch (e) {
      setProblem(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <SettingsGroup
      title="Prices"
      hint={`In US dollars for a million tokens. From models.dev, as of ${longDay(table.as_of)}. They update by themselves every few days, and a price you set yourself stays.`}
      action={<button type="button" disabled={busy} onClick={() => run(usageApi.refreshPrices, "Prices are up to date")} className={SECONDARY}>{busy && !editing ? "Updating…" : "Update prices"}</button>}
    >
      {problem && <p role="alert" className="px-3.5 py-2.5 text-[11.5px] text-[var(--danger)]">{problem}</p>}
      {!table.rows.length && <p className="px-3.5 py-6 text-center text-[12px] text-[var(--fg-muted)]">Models that cost something are listed here once you have used them.</p>}
      {table.rows.slice(0, all ? undefined : SHOWN).map((row) => {
        const key = `${row.provider_id}/${row.model}`;
        const name = formatModelLabel(row.model);
        return editing === key ? (
          <PriceEditor
            key={key}
            name={name}
            row={row}
            busy={busy}
            onCancel={() => { setEditing(null); setProblem(""); }}
            onSave={(price) => run(() => usageApi.setPrice(row.provider_id, row.model, price), price ? "Price saved" : "Back to the published price")}
          />
        ) : (
          <div key={key} data-price={key} className="flex min-h-11 items-center gap-3 px-3.5 py-2">
            <div className="min-w-0 flex-1">
              <div className="truncate text-[12.5px] text-[var(--fg)]" title={row.model}>{name}</div>
              <div className="truncate text-[11px] text-[var(--fg-subtle)]">{formatProviderName(row.provider_id, table.agent_names[row.provider_id])}</div>
            </div>
            <div className="text-right text-[11px] text-[var(--fg-muted)]">
              {row.price ? (
                <>
                  <div className="tabular-nums text-[var(--fg)]">{dollars(row.price.in)} read, {dollars(row.price.out)} written</div>
                  <div className="tabular-nums">{row.own ? "Your price" : row.price.read === undefined ? "" : `${dollars(row.price.read)} from cache`}</div>
                  {row.off_peak && <div>Double at busy hours</div>}
                </>
              ) : (
                "No price"
              )}
            </div>
            <button type="button" aria-label={`Change the price of ${name}`} title="Change the price" onClick={() => { setEditing(key); setProblem(""); }} className={`${QUIET} touch:p-3`}>
              <Pencil size={13} aria-hidden />
            </button>
          </div>
        );
      })}
      {table.rows.length > SHOWN && (
        <button type="button" onClick={() => setAll(!all)} className="w-full px-3.5 py-2 text-left text-[11px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
          {all ? "Show fewer" : `Show all ${table.rows.length}`}
        </button>
      )}
    </SettingsGroup>
  );
}

function PriceEditor({ name, row, busy, onSave, onCancel }: { name: string; row: Row; busy: boolean; onSave: (price: Price | null) => void; onCancel: () => void }) {
  const [text, setText] = useState(() => Object.fromEntries(PARTS.map(([key]) => [key, row.price?.[key] === undefined ? "" : String(row.price[key])])) as Record<keyof Price, string>);
  const numbers = PARTS.map(([key]) => [key, text[key].trim() === "" ? undefined : Number(text[key].replace(",", "."))] as const);
  const wrong = numbers.some(([key, n]) => (n === undefined ? key === "in" || key === "out" : !Number.isFinite(n) || n < 0));
  return (
    <form
      aria-label={`Price of ${name}`}
      className="space-y-3 bg-[var(--surface-hover)] px-3.5 py-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (!wrong) onSave(Object.fromEntries(numbers.filter(([, n]) => n !== undefined)) as unknown as Price);
      }}
    >
      <div className="text-[12.5px] text-[var(--fg)]">{name}</div>
      <div className="grid grid-cols-4 gap-2 max-sm:grid-cols-2">
        {PARTS.map(([key, label], i) => (
          <label key={key} className="text-[11px] text-[var(--fg-muted)]">
            {label}
            <input
              autoFocus={i === 0}
              inputMode="decimal"
              placeholder={key === "read" || key === "write" ? "As read" : ""}
              value={text[key]}
              onChange={(e) => setText({ ...text, [key]: e.target.value })}
              className="mt-1 h-8 w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs tabular-nums text-[var(--fg)] outline-none focus:border-[var(--accent)]"
            />
          </label>
        ))}
      </div>
      <div className="flex items-center gap-2">
        <button type="submit" disabled={busy || wrong} className="rounded-lg bg-[var(--accent)] px-3.5 py-1.5 text-[11px] font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-40">Save price</button>
        <button type="button" data-escape onClick={onCancel} className={QUIET}>Cancel</button>
        {row.own && <button type="button" disabled={busy} onClick={() => onSave(null)} className={`${QUIET} ml-auto`}>Use the published price</button>}
      </div>
    </form>
  );
}
