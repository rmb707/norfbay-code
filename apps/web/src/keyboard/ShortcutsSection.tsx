import { useEffect, useRef, useState } from "react";
import { RotateCcw, Search } from "lucide-react";
import { errorText } from "../api";
import { ConfirmButton, SettingsGroup } from "../components/SettingsRows";
import { Tooltip } from "../components/Tooltip";
import { QUIET, SECONDARY } from "../usage/UsageSection";
import {
  changeShortcut, combinationOf, COMMANDS, isChanged, keysHere, keysOf, loadShortcuts, resetShortcuts, shown, useShortcuts, userOf,
  type Command,
} from "./keys";
import { FIXED } from "./fixed";
import { recordKeys } from "./listen";

const GROUPS = [...new Set(COMMANDS.map((command) => command.group))];
const FIELD = "h-8 w-full min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] pr-2.5 pl-7 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]";

/** What stands under a command after its keys could not simply be changed. */
type Note = { id: string; text: string; take?: string | null };

export function ShortcutsSection({ find }: { find: string | null }) {
  useShortcuts();
  const [query, setQuery] = useState("");
  const [recording, setRecording] = useState<string | null>(null);
  const [note, setNote] = useState<Note | null>(null);
  const [file, setFile] = useState<{ path: string; problems: string[]; error: string }>({ path: "", problems: [], error: "" });
  const [said, setSaid] = useState("");

  const show = (answer: { file: string; problems: string[] }) => setFile({ path: answer.file, problems: answer.problems, error: "" });
  useEffect(() => {
    void loadShortcuts().then(show, (e) => setFile((old) => ({ ...old, error: errorText(e) })));
  }, []);
  // The one that was searched for has to be in the list.
  useEffect(() => {
    if (find) setQuery("");
  }, [find]);

  const change = async (command: Command, keys: string | null, instead: boolean) => {
    const wanted = keys === null ? command.keys : keys ? [keys] : [];
    const other = wanted.map((one) => userOf(one, command.id)).find(Boolean);
    if (other && !instead) {
      setNote({ id: command.id, text: `${wanted.map(shown).join(" and ")} is already used for “${other.label}”.`, take: keys });
      return;
    }
    setNote(null);
    try {
      show(await changeShortcut(command.id, keys, instead));
      setSaid(`${command.label}: ${keysOf(command).map(shown).join(" or ") || "no keys"}`);
    } catch (e) {
      setNote({ id: command.id, text: errorText(e) });
    }
  };

  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = (label: string, group: string, keys: string) => {
    const text = `${label} ${group} ${keys}`.toLowerCase();
    return words.every((word) => text.includes(word));
  };
  const listed = COMMANDS.filter((command) => matches(command.label, command.group, keysOf(command).map(shown).join(" ")));
  const fixed = FIXED.filter((row) => matches(row.label, row.group, keysHere(row.keys)));

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-40 flex-1">
          <Search size={13} aria-hidden className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-[var(--fg-subtle)]" />
          <input type="search" aria-label="Filter shortcuts" placeholder="Filter by name or keys" value={query} onChange={(e) => setQuery(e.target.value)} className={FIELD} />
        </div>
        {COMMANDS.some(isChanged) && (
          <ConfirmButton
            label="Reset all"
            question="Give every command its standard keys?"
            confirm="Reset all"
            className={SECONDARY}
            onConfirm={() => void resetShortcuts().then(show, (e) => setFile((old) => ({ ...old, error: errorText(e) })))}
          >
            Reset all
          </ConfirmButton>
        )}
      </div>
      <p className="hidden text-[11.5px] text-[var(--fg-muted)] touch:block">Connect a keyboard to change these.</p>
      {(file.error || file.problems.length > 0) && (
        <div role="alert" className="rounded-xl border border-[var(--warning)]/40 bg-[var(--warning)]/10 px-3.5 py-2.5 text-[11.5px] text-[var(--fg)]">
          {file.error || (
            <>
              Some lines in <code className="break-all">{file.path}</code> can’t be used, so those commands keep their standard keys:
              <ul className="mt-1.5 list-disc space-y-0.5 pl-4 text-[var(--fg-muted)]">
                {file.problems.map((problem) => <li key={problem} className="break-words">{problem}</li>)}
              </ul>
            </>
          )}
        </div>
      )}
      <span role="status" className="sr-only">{said}</span>

      {GROUPS.map((group) => {
        const rows = listed.filter((command) => command.group === group);
        return rows.length > 0 && (
          <SettingsGroup key={group} title={group}>
            {rows.map((command) => (
              <div key={command.id} data-setting={command.label} data-shortcut={command.id} className="py-0.5 pr-2 pl-3.5">
                <div className="flex min-h-7 items-center justify-between gap-3">
                  <span className="min-w-0 text-[12.5px] text-[var(--fg)]">{command.label}</span>
                  <span className="flex shrink-0 items-center gap-1">
                    {isChanged(command) && recording !== command.id && (
                      <Tooltip label="Back to standard" hint={command.keys.map(shown).join(" or ") || "No keys"} side="top">
                        <button
                          type="button"
                          aria-label={`Back to standard: ${command.label}`}
                          onClick={() => void change(command, null, false)}
                          className="grid size-7 place-items-center rounded-lg text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                        >
                          <RotateCcw size={12} />
                        </button>
                      </Tooltip>
                    )}
                    <Keys
                      command={command}
                      recording={recording === command.id}
                      onRecord={(on) => {
                        setRecording((old) => (on ? command.id : old === command.id ? null : old));
                        if (on) setNote(null);
                      }}
                      onKeys={(keys) => void change(command, keys, false)}
                    />
                  </span>
                </div>
                {note?.id === command.id && (
                  <div role="alert" className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 pb-1.5 text-[11.5px] text-[var(--fg-muted)]">
                    <span className="min-w-0 break-words">{note.text}</span>
                    {note.take !== undefined && (
                      <span className="flex gap-1.5">
                        <button type="button" autoFocus onClick={() => void change(command, note.take ?? null, true)} className={SECONDARY}>Use it here instead</button>
                        <button type="button" data-escape onClick={() => setNote(null)} className={QUIET}>Cancel</button>
                      </span>
                    )}
                  </div>
                )}
              </div>
            ))}
          </SettingsGroup>
        );
      })}
      {fixed.length > 0 && (
        <details open={words.length > 0 || undefined} className="group">
          <summary className="cursor-pointer rounded-lg px-1 text-[12.5px] font-medium text-[var(--fg-muted)] hover:text-[var(--fg)]">Keys that can’t be changed</summary>
          <dl className="mt-2 divide-y divide-[var(--border)] rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/70">
            {fixed.map((row) => (
              <div key={row.keys} className="flex items-center justify-between gap-3 px-3.5 py-1.5 text-[12px]">
                <dt className="text-[var(--fg-muted)]">{row.label}</dt>
                <dd className="shrink-0 text-[11.5px] tabular-nums text-[var(--fg)]">{keysHere(row.keys)}</dd>
              </div>
            ))}
          </dl>
        </details>
      )}
      {listed.length + fixed.length === 0 && <p role="status" className="px-1 text-[12px] text-[var(--fg-subtle)]">No command or key matches.</p>}
      {file.path && <p className="px-1 text-[11px] leading-relaxed text-[var(--fg-subtle)]">Saved in <code className="break-all">{file.path}</code>, which you can edit too.</p>}
    </div>
  );
}

/** The keys of one command. Pressed once, it takes the next combination. */
function Keys({ command, recording, onRecord, onKeys }: {
  command: Command;
  recording: boolean;
  onRecord: (on: boolean) => void;
  onKeys: (keys: string) => void;
}) {
  const now = keysOf(command);
  const button = useRef<HTMLButtonElement>(null);
  const latest = useRef({ onRecord, onKeys });
  latest.current = { onRecord, onKeys };
  useEffect(() => {
    if (!recording) return;
    return recordKeys((e) => {
      const keys = combinationOf(e);
      if (!keys) return;
      latest.current.onRecord(false);
      // Tab leaves the button as usual, but not with the keys half chosen.
      if (keys === "escape" || keys === "tab" || keys === "shift+tab") return;
      latest.current.onKeys(keys === "backspace" || keys === "delete" ? "" : keys);
    });
  }, [recording]);

  return (
    <>
      {recording && now.length > 0 && (
        <button
          type="button"
          // Pressing it must not end the recording before the click arrives.
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => {
            onRecord(false);
            onKeys("");
          }}
          className={QUIET}
        >
          No keys
        </button>
      )}
      <button
        ref={button}
        type="button"
        aria-label={recording ? `${command.label}: press the new keys, or Escape to keep the old ones` : `${command.label}: ${now.map(shown).join(" or ") || "no keys"}. Change`}
        aria-pressed={recording}
        onClick={() => onRecord(!recording)}
        onBlur={() => onRecord(false)}
        className={`min-h-7 rounded-lg border px-2 text-right text-[11.5px] tabular-nums transition ${
          recording
            ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--fg)]"
            : `border-transparent hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)] ${now.length ? "text-[var(--fg)]" : "text-[var(--fg-subtle)]"}`
        }`}
      >
        {recording ? "Press the new keys" : now.map(shown).join(" or ") || <><span className="touch:hidden">Add keys</span><span className="not-touch:hidden">None</span></>}
      </button>
    </>
  );
}
