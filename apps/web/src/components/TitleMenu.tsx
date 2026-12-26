import { useRef, useState, type ReactNode } from "react";
import { AlarmClock, ChartColumn, CheckCircle2, ChevronDown, Columns2, Compass, Crown, FolderInput, FolderPlus, History, Laptop, Monitor, Pencil, RotateCcw, ScanSearch, Search, Server, Target } from "lucide-react";
import { MuteItem } from "../notices/MuteItem";
import { KEYS } from "../shortcuts";
import type { TurnCheckpoint } from "../types";
import { CheckpointList } from "./CheckpointRewindBar";
import { DevServerList, useDevServers } from "./DevServers";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "./RowMenu";
import { hostName, ThreadHostMenu, type ThreadHostChoice } from "./ThreadHost";
import { Tooltip } from "./Tooltip";

const PANEL = "w-[368px] text-[var(--fg)]";

/** The title in the header. It opens everything that can be done with the thread; a part that is left out is not offered. */
export function TitleMenu({
  title,
  icon,
  projectId,
  worktreePath,
  thread,
  board,
  master,
  checkpoints,
  host,
  onSplit,
  onFind,
  onSearchAll,
  onUsage,
  onOpenInBrowser,
  onNotify,
}: {
  title: string;
  icon?: ReactNode;
  projectId: string;
  worktreePath?: string | null;
  thread?: {
    id: string;
    settled: boolean;
    onRename: () => void;
    onSettle: () => void;
    onSnooze: (anchor: MenuAnchor) => void;
    onMove: (anchor: MenuAnchor) => void;
    /** For a thread without a project. */
    onTurnIntoProject?: () => void;
  };
  board?: { open: boolean; onToggle: () => void };
  /** The project's Master: opening it, and handing the role to this thread. */
  master?: { open?: () => void; make?: () => void };
  checkpoints?: {
    /** Newest first. */
    list: TurnCheckpoint[];
    /** A reply is changing the files right now. */
    busy: boolean;
    onRewind: (checkpoint: TurnCheckpoint) => void;
    /** Throws when it fails. */
    onCreate: () => Promise<void>;
  };
  /** Left out when there is only this computer. */
  host?: ThreadHostChoice;
  onSplit?: () => void;
  onFind?: () => void;
  onSearchAll: () => void;
  onUsage?: () => void;
  onOpenInBrowser: (url: string) => void;
  onNotify: (msg: string, opts?: { tone?: "danger" }) => void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState<"menu" | "checkpoints" | "servers" | "host" | null>(null);
  const devServers = useDevServers(projectId, worktreePath, open === "menu" || open === "servers");
  const close = () => setOpen(null);
  const anchor = { button: button.current!, align: "left" } as const;

  return (
    <>
      <Tooltip label={title} hint="Settle, checkpoints, dev servers and search" side="bottom" disabled={open !== null}>
        <button
          ref={button}
          type="button"
          data-title-menu="true"
          data-header-thread-title={onFind ? "true" : undefined}
          aria-haspopup="menu"
          aria-expanded={open !== null}
          onClick={() => setOpen(open ? null : "menu")}
          className="inline-flex min-w-11 max-w-[360px] items-center gap-1.5 rounded-md px-1.5 py-0.5 text-left text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] aria-expanded:bg-[var(--surface-active)] aria-expanded:text-[var(--fg)] touch:min-h-11"
        >
          {icon}
          <span className="truncate">{title}</span>
          <ChevronDown aria-hidden className="h-3 w-3 shrink-0 opacity-60" />
        </button>
      </Tooltip>

      {open === "menu" && (
        <RowMenu
          anchor={anchor}
          label={title}
          className="w-64"
          // What an item opens has taken the menu's place by now.
          onClose={() => setOpen((now) => (now === "menu" ? null : now))}
          data-title-menu-list="true"
        >
          {thread && (
            <>
              <MenuItem icon={Pencil} shortcut="F2" data-header-rename="true" onSelect={thread.onRename}>Rename</MenuItem>
              <MenuItem
                icon={thread.settled ? RotateCcw : CheckCircle2}
                shortcut={KEYS.settle}
                data-header-settle-btn="true"
                data-settled={String(thread.settled)}
                onSelect={thread.onSettle}
              >
                {thread.settled ? "Reopen" : "Settle"}
              </MenuItem>
              <MenuItem icon={AlarmClock} data-header-snooze="true" onSelect={() => thread.onSnooze(anchor)}>Snooze…</MenuItem>
              <MuteItem projectId={projectId} threadId={thread.id} />
              {thread.onTurnIntoProject && (
                <MenuItem icon={FolderPlus} data-header-into-project="true" onSelect={thread.onTurnIntoProject}>Turn into a project…</MenuItem>
              )}
              <MenuItem icon={FolderInput} data-header-move="true" onSelect={() => thread.onMove(anchor)}>Move to a project…</MenuItem>
            </>
          )}
          {board && (
            <MenuItem icon={Target} data-master-board="true" onSelect={board.onToggle}>
              {board.open ? "Hide the board" : "Show the board"}
            </MenuItem>
          )}
          {master?.open && <MenuItem icon={Compass} data-header-open-master="true" onSelect={master.open}>Open Master</MenuItem>}
          {master?.make && (
            <MenuItem icon={Crown} data-header-make-master="true" hint="It plans and hands out the work of this project" onSelect={master.make}>
              Make project Master
            </MenuItem>
          )}
          {(thread || board || master) && <MenuDivider />}
          {checkpoints && (
            <MenuItem
              icon={History}
              count={checkpoints.list.length}
              hint={checkpoints.busy ? "When this reply is finished" : undefined}
              disabled={checkpoints.busy}
              data-checkpoint-history-button="true"
              onSelect={() => setOpen("checkpoints")}
            >
              Checkpoints
            </MenuItem>
          )}
          <MenuItem icon={Server} count={devServers.servers?.length} data-dev-server-pill="true" onSelect={() => setOpen("servers")}>
            Dev servers
          </MenuItem>
          {onUsage && <MenuItem icon={ChartColumn} data-title-usage="true" onSelect={onUsage}>What it used</MenuItem>}
          {host && (
            <MenuItem icon={host.current === "mac" ? Laptop : Monitor} data-title-host="true" onSelect={() => setOpen("host")}>
              Works on {host.current === "mac" ? "this computer" : hostName(host.machines, host.current)}
            </MenuItem>
          )}
          {onSplit && <MenuItem icon={Columns2} shortcut={KEYS.split} data-header-split="true" onSelect={onSplit}>Split view</MenuItem>}
          <MenuDivider />
          {onFind && <MenuItem icon={ScanSearch} shortcut={KEYS.find} data-header-find="true" onSelect={onFind}>Find in this thread</MenuItem>}
          <MenuItem icon={Search} shortcut={KEYS.searchAll} data-global-search-trigger="true" onSelect={onSearchAll}>
            Search all threads
          </MenuItem>
        </RowMenu>
      )}

      {open === "host" && host && <ThreadHostMenu {...host} anchor={anchor} onClose={() => setOpen((now) => (now === "host" ? null : now))} />}

      {open === "checkpoints" && checkpoints && (
        <RowMenu role="dialog" anchor={anchor} label="Checkpoints" className={PANEL} onClose={close} data-checkpoint-history-popover="true">
          <CheckpointList
            checkpoints={checkpoints.list}
            onCreate={checkpoints.onCreate}
            onRewind={(checkpoint) => {
              close();
              checkpoints.onRewind(checkpoint);
            }}
          />
        </RowMenu>
      )}

      {open === "servers" && (
        <RowMenu role="dialog" anchor={anchor} label="Dev servers" className={PANEL} onClose={close} data-dev-server-popover="true">
          <DevServerList
            {...devServers}
            projectId={projectId}
            onNotify={onNotify}
            onOpenInBrowser={(url) => {
              close();
              onOpenInBrowser(url);
            }}
          />
        </RowMenu>
      )}
    </>
  );
}
