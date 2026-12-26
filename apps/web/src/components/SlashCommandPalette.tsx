import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  BookOpen,
  Bot,
  Brain,
  Columns2,
  Compass,
  Layers,
  Lock,
  Minimize2,
  MessageSquare,
  MessageSquarePlus,
  RotateCw,
  Search,
  Sparkles,
  Target,
  Wand2,
  Plug,
  UserPlus,
  Users,
} from "lucide-react";
import { commandOf, type CrewMember } from "../crew/crew";

export interface SlashCommandEntry {
  name: string;
  description: string;
  hint?: string;
  category?: string;
  readOnly?: boolean;
  /** The coding agent that brings it, for one that isn't NB Code's own. */
  agent?: string;
}

export interface TailoredSkillEntry {
  name: string;
  description: string;
  source?: "project" | "user" | "builtin" | string;
  scope?: string;
  path?: string;
  filePath?: string;
  baseDir?: string;
  hint?: string;
  disableModelInvocation?: boolean;
}

export type SlashSelectionItem =
  | { kind: "command"; entry: SlashCommandEntry }
  | { kind: "agent"; entry: CrewMember }
  | { kind: "skill"; entry: TailoredSkillEntry };

function commandIcon(name: string) {
  switch (name.toLowerCase()) {
    case "btw":
      return MessageSquarePlus;
    case "clear":
      return RotateCw;
    case "compare":
      return Columns2;
    case "compact":
      return Minimize2;
    case "plan":
      return Compass;
    case "goal":
      return Target;
    case "grill-me":
      return MessageSquare;
    case "swarm":
      return Layers;
    case "refine":
      return Wand2;
    case "remember":
      return Brain;
    case "skills":
      return BookOpen;
    case "mcp":
      return Plug;
    case "spawn":
      return UserPlus;
    case "agents":
      return Users;
    default:
      return Sparkles;
  }
}

/** One-line summaries for the built-in commands. Others show the text they came with. */
const COMMAND_SUMMARY: Record<string, string> = {
  btw: "Ask a side question while the agent keeps working",
  spawn: "Give a task to an agent, next to whatever runs here",
  agents: "See everyone you can call, and change what they do",
  clear: "Start fresh, with an empty history",
  compact: "Summarize earlier messages to free up room",
  compare: "Give one job to up to four models, side by side, and keep the best",
  plan: "Get a step-by-step plan before any file changes",
  goal: "Keep working until your goal is met and checked",
  persistent: "Work for hours in the background and pick up after a restart",
  "grill-me": "Get asked the questions that settle a design",
  swarm: "Split the work between several agents",
  refine: "Learn from recent runs, or undo what was learned",
  remember: "Tell agents something for all later chats",
  skills: "Switch skills on and off, add new ones and keep them up to date",
  mcp: "Open integrations and MCP connectors",
  image: "Make or edit a picture on your own machines",
  video: "Make a short video with sound on your own machines",
};

type Tab = "all" | "commands" | "agents" | "skills";
interface Section {
  title: string;
  items: SlashSelectionItem[];
}

export const SlashCommandPalette = memo(function SlashCommandPalette({
  open,
  query,
  showInlineSearch,
  commands,
  agents,
  skills,
  loading,
  selectedIndex,
  onSelectedIndexChange,
  onVisibleItemsChange,
  onSelect,
  onClose,
}: {
  open: boolean;
  query: string;
  showInlineSearch?: boolean;
  commands: SlashCommandEntry[];
  agents: CrewMember[];
  skills: TailoredSkillEntry[];
  loading: boolean;
  selectedIndex: number;
  onSelectedIndexChange: (idx: number) => void;
  onVisibleItemsChange?: (items: SlashSelectionItem[]) => void;
  onSelect: (item: SlashSelectionItem) => void;
  onClose: () => void;
}) {
  const [tab, setTab] = useState<Tab>("all");
  const [localQuery, setLocalQuery] = useState("");
  const listRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  const inlineSearchVisible = showInlineSearch ?? !query;

  useEffect(() => {
    if (!open) {
      setLocalQuery("");
      return;
    }
    if (inlineSearchVisible) {
      const raf = requestAnimationFrame(() => searchRef.current?.focus());
      return () => cancelAnimationFrame(raf);
    }
  }, [open, inlineSearchVisible]);

  const effectiveQuery = (inlineSearchVisible ? localQuery : query).trim().toLowerCase();
  const q = effectiveQuery;

  const { sections, flatItems, counts } = useMemo(() => {
    const match = (name: string, desc: string) => !q || name.toLowerCase().includes(q) || desc.toLowerCase().includes(q);
    const score = (name: string) => {
      if (!q) return 0;
      const n = name.toLowerCase();
      if (n === q) return -3;
      if (n.startsWith(q)) return -2;
      if (n.includes(q)) return -1;
      return 0;
    };

    const cmds = commands
      .filter((c) => match(c.name, c.description))
      .sort((a, b) => Number(!!a.agent) - Number(!!b.agent) || score(a.name) - score(b.name));
    const crew = agents.filter((a) => match(a.name, a.does)).sort((a, b) => score(a.name) - score(b.name));
    const sks = skills
      .filter((s) => match(s.name, s.description))
      .sort((a, b) => score(a.name) - score(b.name) || a.name.localeCompare(b.name));

    const command = (entry: SlashCommandEntry): SlashSelectionItem => ({ kind: "command", entry });
    const own: Section = { title: "Commands", items: cmds.filter((c) => !c.agent).map(command) };
    const others = cmds.filter((c) => c.agent);
    const called: Section = { title: "Agents", items: crew.map((entry) => ({ kind: "agent", entry })) };
    const all: (Section & { tab: Tab })[] = [
      { ...own, tab: "commands" },
      { ...called, tab: "agents" },
      { title: `Commands of ${others[0]?.agent}`, items: others.map(command), tab: "commands" },
      { title: "Skills", items: sks.map((entry) => ({ kind: "skill", entry })), tab: "skills" },
    ];
    // Whose name fits better comes first, so that Enter takes what was typed.
    if (crew[0] && score(crew[0].name) < Math.min(0, ...cmds.slice(0, 1).map((c) => score(c.name)))) all.unshift(...all.splice(1, 1));
    const shown = all.filter((section) => section.items.length > 0 && (tab === "all" || tab === section.tab));
    return {
      sections: shown,
      flatItems: shown.flatMap((section) => section.items),
      counts: { all: cmds.length + crew.length + sks.length, commands: cmds.length, agents: crew.length, skills: sks.length },
    };
  }, [commands, agents, skills, q, tab]);

  useEffect(() => {
    if (open) {
      onVisibleItemsChange?.(flatItems);
    }
  }, [open, flatItems, onVisibleItemsChange]);

  useEffect(() => {
    if (selectedIndex >= flatItems.length && flatItems.length > 0) {
      onSelectedIndexChange(0);
    }
  }, [flatItems.length, selectedIndex, onSelectedIndexChange]);

  useEffect(() => {
    if (!open) return;
    const active = listRef.current?.querySelector<HTMLElement>(
      `[data-slash-idx="${selectedIndex}"]`,
    );
    active?.scrollIntoView({ block: "nearest" });
  }, [open, selectedIndex]);

  // A path such as /usr is not a command, so nothing covers the thread while it is typed.
  if (!open || (!inlineSearchVisible && !loading && counts.all === 0)) return null;

  return (
    <div
      role="listbox"
      aria-label="Commands, agents and skills"
      data-slash-palette="true"
      className="nb-horizon-popover nb-glass-popover absolute bottom-[calc(100%+10px)] left-0 z-40 w-full max-w-[540px] overflow-hidden rounded-2xl text-xs text-[var(--fg)]"
    >
      {/* Inline Search + Tabs */}
      <div className="space-y-2 border-b border-[var(--border)] bg-[var(--surface)]/75 px-3 py-2.5">
        {inlineSearchVisible && (
          <div className="flex items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)]/80 px-2.5 py-1.5 focus-within:border-[var(--accent)]">
            <Search className="size-3.5 shrink-0 text-[var(--fg-subtle)]" />
            <input
              ref={searchRef}
              value={localQuery}
              onChange={(e) => {
                setLocalQuery(e.target.value);
                onSelectedIndexChange(0);
              }}
              onKeyDown={(e) => {
                if (e.key === "ArrowDown" && flatItems.length > 0) {
                  e.preventDefault();
                  onSelectedIndexChange((selectedIndex + 1) % flatItems.length);
                } else if (e.key === "ArrowUp" && flatItems.length > 0) {
                  e.preventDefault();
                  onSelectedIndexChange((selectedIndex - 1 + flatItems.length) % flatItems.length);
                } else if ((e.key === "Enter" || e.key === "Tab") && flatItems[selectedIndex]) {
                  e.preventDefault();
                  onSelect(flatItems[selectedIndex]);
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  onClose();
                }
              }}
              placeholder="Search commands, agents and skills"
              aria-label="Search commands, agents and skills"
              className="min-w-0 flex-1 bg-transparent text-[12px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:outline-none"
            />
          </div>
        )}
        <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1">
          {(
            [
              ["all", `All (${counts.all})`],
              ["commands", `Commands (${counts.commands})`],
              ["agents", `Agents (${counts.agents})`],
              ["skills", `Skills (${counts.skills})`],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              data-slash-tab={id}
              onMouseDown={(e) => {
                e.preventDefault();
                setTab(id);
                onSelectedIndexChange(0);
              }}
              className={`rounded-md px-2 py-0.5 tabular-nums text-[10.5px] transition ${
                tab === id
                  ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                  : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              }`}
            >
              {label}
            </button>
          ))}
        </div>
        <div className="flex items-center gap-2 text-[10px] text-[var(--fg-subtle)]">
          {q && (
            <span className="inline-flex items-center gap-1 rounded bg-[var(--surface-active)] px-1.5 py-0.5 text-[var(--fg)]">
              <Search className="size-2.5 text-[var(--accent)]" />/{q}
            </span>
          )}
          <span className="hidden sm:inline touch:hidden">↑↓ to move, ↵ to pick</span>
        </div>
        </div>
      </div>

      {/* Scrollable Results */}
      <div ref={listRef} className="max-h-[296px] overflow-y-auto p-1.5 pb-3">
        {loading && flatItems.length === 0 ? (
          <div className="px-3 py-6 text-center tabular-nums text-[11px] text-[var(--fg-subtle)]">
            Loading…
          </div>
        ) : flatItems.length === 0 ? (
          <div className="px-3 py-6 text-center text-[11.5px] text-[var(--fg-subtle)]">
            Nothing matches <span className="font-mono text-[var(--fg)]">/{effectiveQuery}</span>
          </div>
        ) : (
          <div className="space-y-2">
            {sections.map(({ title, items }) => (
              <div key={title}>
                <div className="px-2 py-1 text-[11px] font-semibold text-[var(--fg-subtle)]">{title}</div>
                <div className="space-y-0.5">
                  {items.map((item) => {
                    const idx = flatItems.indexOf(item);
                    return <Row key={item.entry.name} item={item} idx={idx} active={idx === selectedIndex} onPoint={onSelectedIndexChange} onSelect={onSelect} />;
                  })}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
});

function Row({ item, idx, active, onPoint, onSelect }: { item: SlashSelectionItem; idx: number; active: boolean; onPoint: (idx: number) => void; onSelect: (item: SlashSelectionItem) => void }) {
  return (
    <button
      type="button"
      role="option"
      aria-selected={active}
      data-slash-idx={idx}
      data-slash-item={item.entry.name}
      data-slash-kind={item.kind}
      onMouseEnter={() => onPoint(idx)}
      onMouseDown={(e) => {
        e.preventDefault();
        onSelect(item);
      }}
      className={`flex w-full items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-left transition-colors ${
        active ? "bg-[var(--accent-soft)] text-[var(--fg)]" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
      }`}
    >
      <Sign item={item} active={active} />
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1.5">
          <span className="truncate font-mono text-[11.5px] font-semibold text-[var(--fg)]">{item.kind === "agent" ? commandOf(item.entry) : `/${item.entry.name}`}</span>
          {item.kind === "command" && item.entry.hint && <span className="truncate font-mono text-[10px] text-[var(--fg-subtle)]">{item.entry.hint}</span>}
          {item.kind === "command" && item.entry.readOnly && (
            <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-[var(--surface-active)] px-1.5 py-0.5 text-[10px] text-[var(--fg-muted)]">
              <Lock className="size-2.5" />
              Read-only
            </span>
          )}
          {item.kind === "skill" && (item.entry.source === "project" || item.entry.scope === "project") && (
            <span className="shrink-0 rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] text-[var(--accent)]">Project</span>
          )}
        </span>
        <span className="block truncate text-[11px] text-[var(--fg-muted)]" title={aboutOf(item)}>
          {(item.kind === "command" && !item.entry.agent && COMMAND_SUMMARY[item.entry.name]) || aboutOf(item)}
        </span>
      </span>
    </button>
  );
}

const aboutOf = (item: SlashSelectionItem) => (item.kind === "agent" ? item.entry.does : item.entry.description);

function Sign({ item, active }: { item: SlashSelectionItem; active: boolean }) {
  const Icon = item.kind === "agent" ? Bot : item.kind === "skill" ? Sparkles : commandIcon(item.entry.name);
  const isBtw = item.kind === "command" && item.entry.name.toLowerCase() === "btw";
  const lit = item.kind === "skill" ? "bg-[var(--success)]/18 text-[var(--success)]" : "bg-[var(--accent)]/20 text-[var(--accent)]";
  return (
    <span
      className={`flex size-6 shrink-0 items-center justify-center rounded-lg ${
        isBtw ? "bg-[var(--status-input-soft)] text-[var(--status-input)]" : active ? lit : "bg-[var(--surface)] text-[var(--fg-subtle)]"
      }`}
    >
      <Icon className={item.kind === "skill" ? "size-3" : "size-3.5"} />
    </span>
  );
}
