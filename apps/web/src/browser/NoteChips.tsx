import { useState } from "react";
import { isHostedWebOrigin } from "../daemonTransport";
import { Crosshair, Trash2, X } from "lucide-react";
import { CommentEditor } from "../review/CommentCard";
import { sourceLabel } from "../composer/message";
import { keyed } from "../key";
import { isDemo } from "./demoUrl";
import { notePlace, noteTitle, removePageNote, updatePageNote, type PageNote } from "./pageNotes";

/** The number a note has in the message and on the page. */
export const NUMBER = "flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-[var(--accent)] px-1 text-[10.5px] font-semibold tabular-nums text-[var(--accent-fg)]";

/** One note that goes out with the message: its picture, its number and what it says. */
export function NoteChip({ note, number, open, onOpen, onRemove }: { note: PageNote; number: number; open: boolean; onOpen: () => void; onRemove: () => void }) {
  return (
    <div data-page-note-chip={number} className="nb-reveal inline-flex max-w-full shrink-0 items-center gap-1 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/90 py-1 pl-1.5 pr-1 text-[11.5px] text-[var(--fg)]">
      <button type="button" aria-expanded={open} aria-label={`Note ${number} on ${noteTitle(note)}: ${note.note}`} onClick={onOpen} className="flex min-w-0 items-center gap-2 text-left transition-colors hover:text-[var(--accent)]">
        <span className="relative shrink-0">
          {note.picture ? (
            <img src={keyed(note.picture.preview_url)} alt="" className="h-8 w-11 rounded-lg object-cover" />
          ) : (
            <span className="flex h-8 w-11 items-center justify-center rounded-lg bg-[var(--accent-soft)] text-[var(--accent)]">
              <Crosshair className="h-3.5 w-3.5" />
            </span>
          )}
          <span className={`${NUMBER} absolute -left-1 -top-1`}>{number}</span>
        </span>
        <span className="min-w-0 leading-tight">
          <span className="block max-w-[180px] truncate font-medium">{note.note}</span>
          <span className="block max-w-[180px] truncate text-[10.5px] text-[var(--fg-subtle)]">{noteTitle(note)}</span>
        </span>
      </button>
      <button type="button" aria-label={`Remove note ${number}`} onClick={onRemove} className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-10 touch:w-10">
        <X className="h-3 w-3" />
      </button>
    </div>
  );
}

/** Everything a note tells the agent, to check or change before it is sent. */
export function NoteDetails({ draft, note, number, onClose }: { draft: string; note: PageNote; number: number; onClose: () => void }) {
  const [editing, setEditing] = useState(false);
  const { origin, picture } = note;
  const styles = Object.entries(note.styles);
  return (
    <div role="region" aria-label={`Note ${number}`} data-page-note={number} className="nb-reveal relative max-h-[min(340px,40vh)] space-y-2 overflow-y-auto px-3.5 pt-2.5 text-[12px] text-[var(--fg)]">
      <div className="flex items-start gap-3 max-sm:flex-col">
        {picture && (
          <a href={isHostedWebOrigin() ? undefined : keyed(picture.preview_url)} target="_blank" rel="noreferrer" title={isHostedWebOrigin() ? undefined : "Open the picture"} className="block max-w-[45%] shrink-0 overflow-hidden rounded-lg border border-[var(--border)] max-sm:max-w-full">
            <img src={keyed(picture.preview_url)} alt={`What note ${number} is about`} className="max-h-36 object-contain" />
          </a>
        )}
        <div className="min-w-0 flex-1 space-y-1">
          {editing ? (
            <CommentEditor
              label={`Edit note ${number}`}
              initial={note.note}
              action="Save"
              onCancel={() => setEditing(false)}
              onSave={(text) => {
                updatePageNote(draft, note.id, { note: text });
                setEditing(false);
              }}
            />
          ) : (
            <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{note.note}</p>
          )}
          <p className="truncate text-[11px] text-[var(--fg-muted)]" title={isDemo(note) ? undefined : note.url}>
            {noteTitle(note)} on {notePlace(note)}
          </p>
          {origin?.file &&
            (origin.in_project ? (
              <button
                type="button"
                title={`Open ${origin.file}`}
                onClick={() => window.dispatchEvent(new CustomEvent("nb-open-file", { detail: { path: origin.file, lineStart: origin.line ?? undefined, lineEnd: origin.line ?? undefined } }))}
                className="block max-w-full truncate font-mono text-[11px] text-[var(--accent)] hover:underline touch:min-h-11"
              >
                {sourceLabel(origin)}
              </button>
            ) : (
              <p className="truncate font-mono text-[11px] text-[var(--fg-muted)]" title="This file was not found in the project">
                {sourceLabel(origin)}
              </p>
            ))}
          {origin && origin.components.length > 0 && <p className="truncate text-[11px] text-[var(--fg-muted)]">{origin.components.join(" in ")}</p>}
        </div>
      </div>
      <details className="text-[11px] text-[var(--fg-muted)]">
        <summary className="w-fit cursor-pointer hover:text-[var(--fg)]">Selector and styles</summary>
        <dl className="mt-1.5 grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 font-mono text-[10.5px] text-[var(--fg-muted)]">
          <dt className="font-sans text-[var(--fg-subtle)]">Selector</dt>
          <dd className="[overflow-wrap:anywhere]">{note.selector}</dd>
          {styles.map(([name, value]) => (
            <div key={name} className="contents">
              <dt className="text-[var(--fg-subtle)]">{name}</dt>
              <dd className="[overflow-wrap:anywhere]">{value}</dd>
            </div>
          ))}
        </dl>
      </details>
      <div className="flex gap-1.5">
        {!editing && (
          <button type="button" onClick={() => setEditing(true)} className="nb-tool-btn">
            Edit
          </button>
        )}
        <button
          type="button"
          onClick={() => {
            removePageNote(draft, note.id);
            onClose();
          }}
          className="nb-tool-btn"
        >
          <Trash2 className="h-3 w-3" />
          Delete
        </button>
      </div>
    </div>
  );
}
