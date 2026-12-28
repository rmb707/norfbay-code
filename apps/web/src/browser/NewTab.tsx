import { useEffect, useState } from "react";
import { Folder, Import } from "lucide-react";
import { api } from "../api";
import type { Place } from "../types";
import { shortAddress } from "./address";
import { useBookmarks } from "./bookmarks";
import { SiteIcon } from "./SiteIcon";

const SHOWN_BOOKMARKS = 16;

/** What a new tab shows until it has an address: the sites someone uses most, and their bookmarks. */
export function NewTab({ account, onGo, onBookmarks, onImport }: { account: string; onGo: (url: string) => void; onBookmarks: (find: string) => void; onImport: () => void }) {
  const bookmarks = useBookmarks();
  const [places, setPlaces] = useState<Place[] | null>(null);
  useEffect(() => {
    api.browserPlaces(account, "").then(({ places }) => setPlaces(places), () => setPlaces([]));
  }, [account, bookmarks]);
  if (!places) return null;
  const folders = [...new Set(bookmarks.map((one) => one.folder.split(" / ")[0]).filter(Boolean))];
  const loose = bookmarks.filter((one) => !one.folder);
  return (
    <div className="absolute inset-0 overflow-y-auto bg-[var(--bg)] px-5 py-6 text-[12px] text-[var(--fg)]">
      <div className="mx-auto flex max-w-[560px] flex-col gap-6">
        {places.length > 0 && (
          <section aria-label="Sites you use most" className="grid grid-cols-[repeat(auto-fill,minmax(84px,1fr))] gap-1">
            {places.map((place) => (
              <button key={place.url} type="button" title={place.url} onClick={() => onGo(place.url)} className="flex flex-col items-center gap-2 rounded-xl px-1.5 py-3 hover:bg-[var(--surface-hover)]">
                <span className="flex h-10 w-10 items-center justify-center rounded-full bg-[var(--surface)]">
                  <SiteIcon of={place.url} className="h-5 w-5" />
                </span>
                <span className="w-full truncate text-center">{place.title || shortAddress(place.url)}</span>
              </button>
            ))}
          </section>
        )}
        {bookmarks.length > 0 && (
          <section aria-label="Bookmarks">
            <div className="flex items-center gap-1.5 pb-1.5">
              <h3 className="flex-1 font-semibold">Bookmarks</h3>
              <button type="button" onClick={() => onBookmarks("")} className="nb-tool-btn">
                Show all
              </button>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {folders.map((folder) => (
                <button key={`folder ${folder}`} type="button" onClick={() => onBookmarks(folder)} className={CHIP}>
                  <Folder className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />
                  <span className="truncate">{folder}</span>
                </button>
              ))}
              {loose.slice(0, SHOWN_BOOKMARKS).map((one) => (
                <button key={one.url} type="button" title={one.url} onClick={() => onGo(one.url)} className={CHIP}>
                  <SiteIcon of={one.url} />
                  <span className="truncate">{one.title}</span>
                </button>
              ))}
            </div>
          </section>
        )}
        {bookmarks.length === 0 && (
          <button type="button" onClick={onImport} className="flex items-center gap-3 rounded-xl border border-[var(--border)] p-3 text-left hover:bg-[var(--surface-hover)]">
            <Import className="h-4 w-4 shrink-0 text-[var(--accent)]" />
            <span className="min-w-0 flex-1">
              <span className="block font-medium">Bring your bookmarks and history</span>
              <span className="block text-[var(--fg-muted)]">From Chrome on this computer, or from a file of any browser</span>
            </span>
          </button>
        )}
      </div>
    </div>
  );
}
const CHIP = "flex max-w-[180px] items-center gap-2 rounded-lg border border-[var(--border)] px-2.5 py-1.5 hover:bg-[var(--surface-hover)] pointer-coarse:min-h-11";
