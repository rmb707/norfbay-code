import { useEffect, useRef, useState, type PointerEvent, type ReactNode } from "react";
import { ArrowLeft, ArrowRight, Bot, Copy, CopyPlus, LayoutList, Loader2, Maximize2, Minimize2, Plus, RotateCw, Undo2, X } from "lucide-react";
import { anchorAtPointer, MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "../components/RowMenu";
import { Tooltip } from "../components/Tooltip";
import { keepTabInView, moveBetweenTabs } from "../tabKeys";
import { filterTabsForProfile } from "./profileTabs";
import { SiteIcon } from "./SiteIcon";

export interface PageTab {
  key: string;
  session: string;
  /** Which one, when its session has several. */
  tab?: string;
  /** The browser profile this tab belongs to. */
  profileId?: string;
  name: string;
  url: string;
  icon?: string;
  /** Of its account, when there is more than one. */
  color?: string;
  shown: boolean;
  loading: boolean;
  byAgent: boolean;
  /** It loads again once it is shown. */
  asleep: boolean;
}

function TabIcon({ tab }: { tab: PageTab }) {
  if (tab.loading) return <Loader2 className="h-3.5 w-3.5 shrink-0 text-[var(--accent)] motion-safe:animate-spin" />;
  return (
    <span className="relative flex h-3.5 w-3.5 shrink-0 items-center justify-center">
      <SiteIcon of={tab.icon ?? ""} session={tab.session} />
      {tab.byAgent && (
        <span title="An agent opened it" className="absolute -bottom-1 -right-1 rounded-full bg-[var(--surface-modal)] p-px text-[var(--accent)]">
          <Bot className="h-2.5 w-2.5" />
        </span>
      )}
    </span>
  );
}

/** The open pages, as in any browser. */
export function PageTabs({
  tabs,
  activeProfileId,
  showAllProfiles = false,
  profileMenu,
  opening,
  canReopen,
  full,
  onFull,
  onMove,
  onHome,
  onShow,
  onClose,
  onCloseOthers,
  onNew,
  onReload,
  onDuplicate,
  onReopen,
  onCopy,
}: {
  tabs: PageTab[];
  /** When set (and `showAllProfiles` is false), scopes the tab strip to this profile. */
  activeProfileId?: string;
  showAllProfiles?: boolean;
  /** Optional profile switcher control rendered inside the tab bar. */
  profileMenu?: ReactNode;
  opening: boolean;
  canReopen: boolean;
  /** The browser has the whole window. */
  full: boolean;
  onFull: () => void;
  /** Puts the tabs of a session where those of another one are. */
  onMove: (session: string, to: string) => void;
  onHome: () => void;
  onShow: (tab: PageTab, byPointer: boolean) => void;
  onClose: (tab: PageTab) => void;
  onCloseOthers: (tab: PageTab) => void;
  onNew: () => void;
  onReload: (tab: PageTab) => void;
  onDuplicate: (tab: PageTab) => void;
  onReopen: () => void;
  onCopy: (tab: PageTab) => void;
}) {
  const listRef = useRef<HTMLDivElement>(null);
  const [menu, setMenu] = useState<{ tab: PageTab; anchor: MenuAnchor } | null>(null);
  const visibleTabs = activeProfileId ? filterTabsForProfile(tabs, activeProfileId, showAllProfiles) : tabs;
  const shown = visibleTabs.find((tab) => tab.shown)?.key;
  useEffect(() => keepTabInView(listRef.current), [shown, visibleTabs.length]);

  const sessions = [...new Set(visibleTabs.map((tab) => tab.session))];
  const neighbour = (tab: PageTab, step: number) => sessions[sessions.indexOf(tab.session) + step];
  /** The tab under the mouse button, and whether it moves already: until then it can be a click. */
  const [dragged, setDragged] = useState("");
  const drag = useRef<{ session: string; from: number; moves: boolean } | null>(null);
  const onDrag = (e: PointerEvent<HTMLDivElement>) => {
    const now = drag.current;
    if (!now || !(e.buttons & 1) || (!now.moves && Math.abs(e.clientX - now.from) < 6)) return;
    if (!now.moves) {
      now.moves = true;
      setDragged(now.session);
      e.currentTarget.setPointerCapture(e.pointerId);
    }
    for (const el of e.currentTarget.querySelectorAll<HTMLElement>("[data-session]")) {
      const { left, right } = el.getBoundingClientRect();
      const to = el.dataset.session!;
      if (e.clientX < left || e.clientX >= right || to === now.session) continue;
      // Past its middle, so that two of different widths don't change places all the time.
      const forward = sessions.indexOf(to) > sessions.indexOf(now.session);
      if (forward === e.clientX > (left + right) / 2) onMove(now.session, to);
    }
  };

  const onDropped = () => {
    setDragged("");
    window.setTimeout(() => (drag.current = null)); // after the click that ends it
  };

  return (
    <div className="@container/tabs relative z-20 flex shrink-0 items-center gap-0.5 px-2 pt-1.5">
      <Tooltip label="All pages, sign-ins and computers" side="bottom">
        <button type="button" aria-label="Back to all pages and computers" aria-pressed={!shown} onClick={onHome} className="nb-tool-btn">
          <LayoutList className="h-3.5 w-3.5" />
        </button>
      </Tooltip>
      <div ref={listRef} role="tablist" aria-label="Open pages" onKeyDown={moveBetweenTabs} onPointerMove={onDrag} onLostPointerCapture={onDropped} className="nb-no-scrollbar flex min-w-0 flex-1 gap-0.5 overflow-x-auto text-[11.5px]">
        {visibleTabs.map((tab, at) => (
          <div
            key={tab.key}
            data-session={tab.session}
            onPointerDown={(e) => (drag.current = e.pointerType === "mouse" && e.button === 0 ? { session: tab.session, from: e.clientX, moves: false } : null)}
            onContextMenu={(e) => {
              e.preventDefault();
              setMenu({ tab, anchor: anchorAtPointer(e) });
            }}
            className={`group/tab flex h-8 min-w-[112px] max-w-[190px] flex-1 items-center rounded-lg touch:h-11 ${
              tab.shown ? "bg-[var(--surface-active)] text-[var(--fg)]" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]"
            } ${dragged === tab.session ? "cursor-grabbing ring-1 ring-[var(--border-strong)]" : ""}`}
          >
            <button
              type="button"
              role="tab"
              title={tab.url ? `${tab.name}\n${tab.url}` : tab.name}
              aria-selected={tab.shown}
              tabIndex={tab.shown || (!shown && at === 0) ? 0 : -1}
              onClick={(e) => !drag.current?.moves && onShow(tab, e.detail > 0)}
              onMouseDown={(e) => e.button === 1 && e.preventDefault()}
              onAuxClick={(e) => e.button === 1 && onClose(tab)}
              onKeyDown={(e) => {
                if (e.key !== "Delete" && e.key !== "Backspace") return;
                e.preventDefault();
                onClose(tab);
              }}
              className={`flex h-full min-w-0 flex-1 items-center gap-1.5 px-2 ${tab.asleep ? "opacity-60" : ""}`}
            >
              {tab.color && <span className="h-1.5 w-1.5 shrink-0 rounded-full" style={{ backgroundColor: tab.color }} />}
              <TabIcon tab={tab} />
              <span className="min-w-0 truncate">{tab.name}</span>
            </button>
            <button
              type="button"
              tabIndex={-1}
              aria-label={`Close ${tab.name}`}
              title="Close"
              onClick={() => onClose(tab)}
              // The name of the others gets all the room.
              className={`nb-inline-target mr-1 h-5 w-5 shrink-0 items-center justify-center rounded-md opacity-60 hover:bg-[var(--surface-hover)] group-hover/tab:flex group-hover/tab:opacity-100 touch:flex touch:h-9 touch:w-9 ${
                tab.shown ? "flex" : "hidden"
              }`}
            >
              <X className="h-3 w-3" />
            </button>
          </div>
        ))}
      </div>
      <Tooltip label="New tab" shortcut="⌘T" side="bottom">
        <button type="button" aria-label="New tab" disabled={opening} onClick={onNew} className="nb-tool-btn">
          {opening ? <Loader2 className="h-3.5 w-3.5 motion-safe:animate-spin" /> : <Plus className="h-3.5 w-3.5" />}
        </button>
      </Tooltip>
      {profileMenu}
      <Tooltip label={full ? "Back to the side panel" : "Full window"} side="bottom">
        <button type="button" aria-label="Full window" aria-pressed={full} onClick={onFull} className="nb-tool-btn">
          {full ? <Minimize2 className="h-3.5 w-3.5" /> : <Maximize2 className="h-3.5 w-3.5" />}
        </button>
      </Tooltip>

      {menu && (
        <RowMenu anchor={menu.anchor} label={`Tab ${menu.tab.name}`} onClose={() => setMenu(null)}>
          <MenuItem icon={Plus} shortcut="⌘T" onSelect={onNew}>New tab</MenuItem>
          <MenuItem icon={RotateCw} shortcut={menu.tab.shown ? "⌘R" : undefined} onSelect={() => onReload(menu.tab)}>Reload</MenuItem>
          <MenuItem icon={CopyPlus} onSelect={() => onDuplicate(menu.tab)}>Duplicate</MenuItem>
          <MenuItem icon={Copy} disabled={!menu.tab.url} onSelect={() => onCopy(menu.tab)}>Copy address</MenuItem>
          <MenuItem icon={ArrowLeft} disabled={!neighbour(menu.tab, -1)} onSelect={() => onMove(menu.tab.session, neighbour(menu.tab, -1)!)}>Move left</MenuItem>
          <MenuItem icon={ArrowRight} disabled={!neighbour(menu.tab, 1)} onSelect={() => onMove(menu.tab.session, neighbour(menu.tab, 1)!)}>Move right</MenuItem>
          <MenuDivider />
          <MenuItem icon={X} shortcut={menu.tab.shown ? "⌘W" : undefined} onSelect={() => onClose(menu.tab)}>Close</MenuItem>
          <MenuItem disabled={visibleTabs.length < 2} onSelect={() => onCloseOthers(menu.tab)}>Close the other tabs</MenuItem>
          <MenuItem icon={Undo2} shortcut="⇧⌘T" disabled={!canReopen} onSelect={onReopen}>Reopen closed tab</MenuItem>
        </RowMenu>
      )}
    </div>
  );
}
