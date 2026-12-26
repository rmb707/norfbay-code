/** Exactly what will run: the command, where, and what the script behind it does. */
export function WhatItDoes({ command, folder, runs }: { command: string; folder: string; runs: string | null }) {
  return (
    <div
      tabIndex={0}
      role="region"
      aria-label="What will run"
      className="max-h-60 overflow-auto rounded-xl bg-[var(--code-bg)] px-3 py-2.5 font-mono text-[11.5px] leading-[1.6] text-[var(--fg)]"
    >
      <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{command}</p>
      {folder && <p className="mt-1 font-sans text-[11px] text-[var(--fg-subtle)]">In the folder {folder}</p>}
      {runs && (
        <>
          <p className="mt-2 font-sans text-[11px] text-[var(--fg-subtle)]">Which runs</p>
          <p className="whitespace-pre-wrap text-[var(--fg-muted)] [overflow-wrap:anywhere]">{runs}</p>
        </>
      )}
    </div>
  );
}
