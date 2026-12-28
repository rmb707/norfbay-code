import { useState } from "react";
import { ChevronDown, Folder } from "lucide-react";
import { MenuItem, RowMenu, type MenuAnchor } from "../components/RowMenu";
import type { Bookmark } from "../types";
import { shortAddress } from "./address";
import { SiteIcon } from "./SiteIcon";

/** The bookmarks under the address, as in any browser. */
export function BookmarksBar({ bookmarks, onGo }: { bookmarks: Bookmark[]; onGo: (url: string, behind: boolean) => void }) {
  const [menu, setMenu] = useState<{ folder: string; anchor: MenuAnchor } | null>(null);
  const folders = [...new Set(bookmarks.map((one) => one.folder.split(" / ")[0]).filter(Boolean))];
  const chip = "flex h-6 max-w-[150px] shrink-0 items-center gap-1.5 rounded-md px-1.5 hover:bg-[var(--surface-hover)] touch:h-10";
  return (
    <div role="toolbar" aria-label="Bookmarks bar" className="nb-no-scrollbar flex shrink-0 items-center gap-0.5 overflow-x-auto border-b border-[var(--border)] px-2 py-1 text-[11.5px] text-[var(--fg-muted)]">
      {bookmarks.length === 0 && <span className="px-1.5 py-1">The star beside a page's address puts it here</span>}
      {bookmarks.filter((one) => !one.folder).map((one) => (
        <button key={one.url} type="button" title={`${one.title}\n${one.url}`} onClick={(e) => onGo(one.url, e.metaKey || e.ctrlKey)} onAuxClick={(e) => e.button === 1 && onGo(one.url, true)} className={chip}>
          <SiteIcon of={one.url} />
          <span className="truncate">{one.title || shortAddress(one.url)}</span>
        </button>
      ))}
      {folders.map((folder) => (
        <button key={`folder ${folder}`} type="button" aria-haspopup="menu" aria-expanded={menu?.folder === folder} onClick={(e) => setMenu({ folder, anchor: { button: e.currentTarget, align: "left" } })} className={chip}>
          <Folder className="h-3.5 w-3.5 shrink-0" />
          <span className="truncate">{folder}</span>
          <ChevronDown className="h-3 w-3 shrink-0" />
        </button>
      ))}
      {menu && (
        <RowMenu anchor={menu.anchor} label={menu.folder} className="max-h-[60vh] w-64 overflow-y-auto" onClose={() => setMenu(null)}>
          {bookmarks.filter((one) => one.folder.split(" / ")[0] === menu.folder).map((one) => (
            <MenuItem key={one.url} onSelect={() => onGo(one.url, false)}>{one.title || shortAddress(one.url)}</MenuItem>
          ))}
        </RowMenu>
      )}
    </div>
  );
}
