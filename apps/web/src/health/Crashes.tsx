import { useCallback } from "react";
import { jsonFetch, errorText } from "../api";
import { copyText } from "../components/CopyButton";
import { Problem, SECONDARY, useFresh } from "../usage/UsageSection";
import { type Crash, PARTS, happened, standing, wentOn } from "./crashText";

/** What failed in NB Code itself, newest first. It stays on this computer. */
export function Crashes({ onNotify }: { onNotify: (text: string) => void }) {
  const load = useCallback((signal: AbortSignal) => jsonFetch<{ entries: Crash[]; version: string }>("/api/crashes", { signal }), []);
  const { data, error, again } = useFresh(load);

  const copy = async (crash: Crash) => onNotify((await copyText(crash.report)) ? "Report copied" : "The report could not be copied");
  const markFixed = async (crash: Crash) => {
    try {
      await jsonFetch(`/api/crashes/${crash.fingerprint}/fixed`, { method: "POST" });
      onNotify(`Noted as fixed in ${data?.version}`);
    } catch (e) {
      onNotify(`It could not be noted: ${errorText(e)}`);
    }
    again();
  };

  return (
    <section data-setting="Crashes and errors" className="space-y-3">
      <h3 className="px-1 text-[13px] font-semibold text-[var(--fg)]">Crashes and errors</h3>
      {error && <Problem text={error} onRetry={again} />}
      {data?.entries.length === 0 && <p className="px-1 text-[12px] text-[var(--fg-muted)]">Nothing has failed so far.</p>}
      {!!data?.entries.length && (
        <ul className="divide-y divide-[var(--border)] rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/70">
          {data.entries.map((crash) => {
            const { text, isBack } = standing(crash);
            const window = wentOn(crash);
            return (
              <li key={crash.fingerprint} data-crash={crash.fingerprint} className="flex flex-wrap items-center gap-x-3 gap-y-2 px-3.5 py-2.5">
                <div className="min-w-0 flex-1 basis-52">
                  <div className="line-clamp-3 text-[12.5px] break-words text-[var(--fg)]">{PARTS[crash.part]}: {crash.text}</div>
                  <div className="mt-0.5 text-[11.5px] break-words text-[var(--fg-muted)]">{happened(crash)}</div>
                  {window && <div className="mt-0.5 text-[11.5px] break-words text-[var(--fg-muted)]">{window}</div>}
                  {text && <div className={`mt-0.5 text-[11.5px] ${isBack ? "text-[var(--danger)]" : "text-[var(--success)]"}`}>{text}</div>}
                </div>
                <div className="flex gap-2">
                  <button type="button" onClick={() => void copy(crash)} className={SECONDARY}>Copy report</button>
                  {(!crash.fixed_in || isBack) && <button type="button" onClick={() => void markFixed(crash)} className={SECONDARY}>Mark as fixed</button>}
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
