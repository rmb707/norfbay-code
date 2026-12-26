import { useEffect, useMemo, useRef, useState } from "react";
import { AlarmClock, CalendarClock, Hourglass, Search } from "lucide-react";
import { NO_PROJECT } from "../noProject";
import { projectName } from "../modelLabels";
import { snoozeChoices, UNTIL_FINISHED, wakeTime } from "../snooze";
import type { ProjectTreeNode } from "../types";
import { ProjectIcon } from "./ProjectIcon";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "./RowMenu";

const HEADING = "px-2.5 py-1 text-[11px] font-semibold text-[var(--fg-subtle)]";

export function SnoozeMenu({ anchor, working, onChoose, onPickDate, onClose }: {
  anchor: MenuAnchor;
  /** Offers to wait for the agent. */
  working: boolean;
  onChoose: (until: string) => void;
  onPickDate: () => void;
  onClose: () => void;
}) {
  const choices = useMemo(() => snoozeChoices(), []);
  return (
    <RowMenu anchor={anchor} label="Snooze until" className="w-64" onClose={onClose} data-snooze-menu="true">
      <div className={HEADING}>Snooze until</div>
      {working && (
        <MenuItem icon={Hourglass} data-snooze={UNTIL_FINISHED} onSelect={() => onChoose(UNTIL_FINISHED)}>
          The agent finishes
        </MenuItem>
      )}
      {choices.map(({ label, until, when }) => (
        <MenuItem key={label} icon={AlarmClock} data-snooze={label.toLowerCase().replaceAll(" ", "-")} onSelect={() => onChoose(until)}>
          {label}
          <span className="ml-auto text-[11px] tabular-nums text-[var(--fg-subtle)]">{when}</span>
        </MenuItem>
      ))}
      <MenuDivider />
      <MenuItem icon={CalendarClock} data-snooze="date" onSelect={onPickDate}>A date and time…</MenuItem>
    </RowMenu>
  );
}

/** A date the way a date field writes it, in the person's own time zone. */
const fieldValue = (date: Date) => new Date(date.getTime() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);

export function SnoozeDate({ anchor, onChoose, onClose }: { anchor: MenuAnchor; onChoose: (until: string) => void; onClose: () => void }) {
  const [value, setValue] = useState(() => fieldValue(new Date(snoozeChoices().find((choice) => choice.label === "Tomorrow")!.until)));
  const field = useRef<HTMLInputElement>(null);
  // After the menu has given the focus to its first button.
  useEffect(() => field.current?.focus(), []);
  const at = new Date(value);
  const past = !(at.getTime() > Date.now());
  return (
    <RowMenu role="dialog" anchor={anchor} label="Snooze until a date" className="w-64" onClose={onClose} data-snooze-date="true">
      <form
        className="space-y-2.5 p-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (past) return;
          onChoose(at.toISOString());
          onClose();
        }}
      >
        <label className="block text-[11px] font-semibold text-[var(--fg-subtle)]">
          Snooze until
          <input
            ref={field}
            type="datetime-local"
            value={value}
            min={fieldValue(new Date())}
            onChange={(e) => setValue(e.target.value)}
            className="mt-1.5 block h-8 w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs font-normal text-[var(--fg)] outline-none [color-scheme:light_dark] focus:border-[var(--accent)] touch:h-11 touch:text-[16px]"
          />
        </label>
        <div className="flex items-center justify-between gap-2">
          <span role="status" className="min-w-0 text-[11px] text-[var(--fg-muted)]">{past ? "Choose a time in the future." : `Back ${wakeTime(at.toISOString())}`}</span>
          <button type="submit" disabled={past} className="shrink-0 rounded-lg bg-[var(--accent)] px-3 py-1.5 font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-40 touch:min-h-11">
            Snooze
          </button>
        </div>
      </form>
    </RowMenu>
  );
}

/** Enough projects to need more than a look. */
const MANY = 8;

export function MoveMenu({ anchor, nodes, from, onChoose, onClose }: {
  anchor: MenuAnchor;
  nodes: ProjectTreeNode[];
  /** The projects the threads are in now. One that holds all of them is not offered. */
  from: string[];
  onChoose: (projectId: string) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => field.current?.focus(), []);
  const projects = nodes.filter(({ project }) => from.some((id) => id !== project.id));
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const found = projects.filter(({ project }) => words.every((word) => `${project.title} ${project.workspace_root}`.toLowerCase().includes(word)));
  return (
    <RowMenu role="dialog" anchor={anchor} label="Move to a project" className="w-64" onClose={onClose} data-move-menu="true">
      <div className={HEADING}>Move to</div>
      {projects.length > MANY && (
        <div className="mx-1 mb-1 flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)]/80 px-2 py-1 focus-within:border-[var(--accent)]/60">
          <Search className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
          <input
            ref={field}
            aria-label="Find a project"
            placeholder="Find a project"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Enter" || e.nativeEvent.isComposing || !found.length) return;
              e.preventDefault();
              onChoose(found[0].project.id);
              onClose();
            }}
            className="min-w-0 flex-1 bg-transparent text-[12px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:outline-none touch:min-h-9 touch:text-[16px]"
          />
        </div>
      )}
      <div className="max-h-[min(320px,50dvh)] overflow-y-auto">
        {found.map(({ project }) => (
          <MenuItem key={project.id} data-move-to={project.id} onSelect={() => onChoose(project.id)}>
            <ProjectIcon iconPath={project.icon_path} title={projectName(project.title)} size={14} />
            <span className="truncate">{projectName(project.title)}</span>
          </MenuItem>
        ))}
        {from.includes(NO_PROJECT) && <p className="px-2.5 py-1.5 text-[11px] text-[var(--fg-subtle)]">Files that were made in it stay where they are.</p>}
        {!found.length && <p className="px-2.5 py-2 text-[var(--fg-muted)]">{projects.length ? "No project has that name." : "There is no other project yet."}</p>}
      </div>
    </RowMenu>
  );
}
