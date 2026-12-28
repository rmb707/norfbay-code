import { useEffect, useRef, useState, type ReactNode } from "react";
import { FileUp, KeyRound, Search, Trash2, X } from "lucide-react";
import { api, errorText } from "../api";
import { Modal } from "../components/Modal";
import type { Place, SystemChromeProfileHint } from "../types";
import { shortAddress } from "./address";
import { dropBookmark, loadBookmarks, readBookmarks, useBookmarks } from "./bookmarks";
import { bringPasswords } from "./passwordFile";
import { SiteIcon } from "./SiteIcon";

/** Which part of it is open, and what is looked for there. */
export interface PlacesPart {
  part: "history" | "bookmarks" | "import";
  find?: string;
}
const TITLES = { history: "History", bookmarks: "Bookmarks", import: "Bring over" } as const;

/** Where someone was, what they keep, and how both come here from another browser. */
export function PlacesDialog({ account, open, onGo, onClose, onNotify }: {
  account: string;
  open: PlacesPart;
  /** `behind` opens it in a tab behind this one. */
  onGo: (url: string, behind: boolean) => void;
  onClose: () => void;
  onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void;
}) {
  const [part, setPart] = useState(open.part);
  const [find, setFind] = useState(open.find ?? "");
  const failed = (what: string) => (err: unknown) => onNotify(`${what}: ${errorText(err)}`, { tone: "danger" });
  const row = (key: string, url: string, title: string, about: string, remove: () => void) => (
    <li key={key} className="group flex items-center gap-1 rounded-lg hover:bg-[var(--surface-hover)]">
      <button type="button" title={url} onClick={(e) => onGo(url, e.metaKey || e.ctrlKey)} className="flex min-w-0 flex-1 items-center gap-2.5 px-2 py-1.5 text-left pointer-coarse:min-h-11">
        <SiteIcon of={url} />
        <span className="min-w-0 max-w-[60%] shrink-0 truncate text-[var(--fg)]">{title || shortAddress(url)}</span>
        <span className="min-w-0 flex-1 truncate text-[11px] text-[var(--fg-subtle)]">{shortAddress(url)}</span>
        <span className="shrink-0 text-[11px] tabular-nums text-[var(--fg-subtle)]">{about}</span>
      </button>
      <button type="button" aria-label={`Remove ${title || shortAddress(url)}`} title="Remove" onClick={remove} className="nb-tool-btn mr-1 opacity-0 focus-visible:opacity-100 group-hover:opacity-100 pointer-coarse:opacity-100">
        <X className="h-3.5 w-3.5" />
      </button>
    </li>
  );
  return (
    <Modal title="History and bookmarks" wide onClose={onClose}>
      <div className="flex h-[min(560px,65vh)] flex-col gap-3 text-[12px]">
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          <div role="tablist" aria-label="What to show" className="flex gap-1">
            {(Object.keys(TITLES) as PlacesPart["part"][]).map((name) => (
              <button key={name} type="button" role="tab" aria-selected={part === name} onClick={() => (setPart(name), setFind(""))} className="nb-tool-btn aria-selected:bg-[var(--surface-hover)] aria-selected:text-[var(--fg)]">
                {TITLES[name]}
              </button>
            ))}
          </div>
          {part !== "import" && (
            <label className="flex h-8 min-w-[180px] flex-1 items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 focus-within:border-[var(--border-strong)]">
              <Search className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
              <input value={find} onChange={(e) => setFind(e.target.value)} aria-label={`Search in ${TITLES[part].toLowerCase()}`} placeholder={`Search in ${TITLES[part].toLowerCase()}`} className="min-w-0 flex-1 bg-transparent text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:outline-none" />
            </label>
          )}
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto">
          {part === "history" && <History account={account} find={find} row={row} failed={failed} />}
          {part === "bookmarks" && <Bookmarks find={find} row={row} failed={failed} />}
          {part === "import" && (
            <Import
              account={account}
              onDone={(said, next) => {
                onNotify(said, { tone: "success" });
                setPart(next);
              }}
              failed={failed("They could not be brought over")}
            />
          )}
        </div>
      </div>
    </Modal>
  );
}

type Row = (key: string, url: string, title: string, about: string, remove: () => void) => ReactNode;
type Failed = (what: string) => (err: unknown) => void;
const heading = (text: string) => <h3 className="sticky top-0 bg-[var(--surface-modal,var(--surface))] px-2 py-1.5 font-semibold text-[var(--fg)]">{text}</h3>;
const empty = (text: string) => <p className="px-2 py-6 text-center text-[var(--fg-muted)]">{text}</p>;

function grouped<One>(all: One[], by: (one: One) => string): [string, One[]][] {
  const groups = new Map<string, One[]>();
  for (const one of all) groups.set(by(one), [...(groups.get(by(one)) ?? []), one]);
  return [...groups];
}

function dayName(at: number): string {
  const day = new Date(at).toDateString();
  if (day === new Date().toDateString()) return "Today";
  if (day === new Date(Date.now() - 86_400_000).toDateString()) return "Yesterday";
  return new Date(at).toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric" });
}

function History({ account, find, row, failed }: { account: string; find: string; row: Row; failed: Failed }) {
  const [places, setPlaces] = useState<Place[] | null>(null);
  const [more, setMore] = useState(false);
  const [sure, setSure] = useState(false);
  const turn = useRef(0);
  const load = (after: Place[] = []) => {
    const mine = ++turn.current;
    api.browserHistory(account, find, after.at(-1)?.last_visit ?? undefined).then(({ places }) => {
      if (mine !== turn.current) return;
      setPlaces([...after, ...places]);
      setMore(places.length === 200);
    }, failed("Your history could not be read"));
  };
  useEffect(() => load(), [account, find]);
  if (!places) return null;
  if (places.length === 0) return empty(find ? "Nothing found" : "Pages you open show up here");
  return (
    <>
      {grouped(places, (place) => dayName(place.last_visit ?? 0)).map(([day, visited]) => (
        <section key={day} aria-label={day} className="pb-3">
          {heading(day)}
          <ul>
            {visited.map(({ url, title, last_visit }) =>
              row(url, url, title, new Date(last_visit ?? 0).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }), () => {
                setPlaces(places.filter((place) => place.url !== url));
                api.browserForget(account, url).catch(failed("It could not be removed"));
              }),
            )}
          </ul>
        </section>
      ))}
      <div className="flex justify-center gap-2 py-2">
        {more && (
          <button type="button" onClick={() => load(places)} className="nb-tool-btn">
            Show older pages
          </button>
        )}
        {!find && (
          <button
            type="button"
            onBlur={() => setSure(false)}
            onClick={() => {
              if (!sure) return setSure(true);
              api.browserForget(account).then(() => load(), failed("Your history could not be deleted"));
              setSure(false);
            }}
            className={`nb-tool-btn ${sure ? "text-[var(--danger)]" : ""}`}
          >
            <Trash2 className="h-3.5 w-3.5" />
            {sure ? "Really delete all of it?" : "Delete all history"}
          </button>
        )}
      </div>
    </>
  );
}

function Bookmarks({ find, row, failed }: { find: string; row: Row; failed: Failed }) {
  const words = find.toLowerCase().split(/\s+/);
  const all = useBookmarks();
  const found = all.filter((one) => words.every((word) => `${one.url} ${one.title} ${one.folder}`.toLowerCase().includes(word)));
  if (found.length === 0) return empty(all.length > 0 ? "Nothing found" : "The star beside a page's address keeps it here");
  return grouped(found, (one) => one.folder).map(([folder, kept]) => (
    <section key={folder} aria-label={folder || "Bookmarks"} className="pb-3">
      {folder && heading(folder)}
      <ul>{kept.map(({ url, title }) => row(url, url, title, "", () => void dropBookmark(url).catch(failed("It could not be removed"))))}</ul>
    </section>
  ));
}

function Import({ account, onDone, failed }: { account: string; onDone: (said: string, next: PlacesPart["part"]) => void; failed: (err: unknown) => void }) {
  const [chrome, setChrome] = useState<SystemChromeProfileHint[]>([]);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    api.browserProfiles().then((found) => setChrome(found.chrome_profiles ?? []), () => {});
  }, []);
  const work = async (next: PlacesPart["part"], action: () => Promise<string>) => {
    setBusy(true);
    try {
      onDone(await action(), next);
    } catch (err) {
      failed(err);
    }
    setBusy(false);
  };
  const bring = (from: () => Promise<Parameters<typeof api.browserImport>[0]>) =>
    work("bookmarks", async () => {
      const { bookmarks, pages } = await api.browserImport(await from());
      await loadBookmarks();
      return `Brought over ${bookmarks.toLocaleString()} new ${bookmarks === 1 ? "bookmark" : "bookmarks"}${pages ? ` and ${pages.toLocaleString()} visited ${pages === 1 ? "page" : "pages"}` : ""}`;
    });
  const choice = "flex w-full items-center gap-3 rounded-xl border border-[var(--border)] px-3 py-2.5 text-left hover:bg-[var(--surface-hover)] disabled:opacity-50";
  return (
    <div className="space-y-2 px-0.5">
      <p className="pb-1 leading-relaxed text-[var(--fg-muted)]">Your bookmarks and history stay on the computer that NB Code runs on, and NB Code gives neither to agents. Nothing changes in the other browser.</p>
      {chrome.map(({ directory, name, email }) => (
        <button key={directory} type="button" disabled={busy} onClick={() => void bring(async () => ({ chrome: { folder: directory, account } }))} className={choice}>
          <span className="min-w-0 flex-1">
            <span className="block truncate font-medium text-[var(--fg)]">Chrome: {name}</span>
            <span className="block truncate text-[var(--fg-muted)]">{email && email !== name ? `${email}, ` : ""}bookmarks and history</span>
          </span>
        </button>
      ))}
      <label className={`${choice} cursor-pointer`}>
        <FileUp className="h-4 w-4 shrink-0 text-[var(--fg-muted)]" />
        <span className="min-w-0 flex-1">
          <span className="block font-medium text-[var(--fg)]">A file with bookmarks</span>
          <span className="block text-[var(--fg-muted)]">Chrome, Safari, Firefox, Edge and others can export one</span>
        </span>
        <input
          type="file"
          accept=".html,.htm,text/html"
          disabled={busy}
          className="sr-only"
          onChange={(e) => {
            const file = e.target.files?.[0];
            e.target.value = "";
            if (!file) return;
            void bring(async () => {
              const bookmarks = readBookmarks(await file.text());
              if (bookmarks.length === 0) throw new Error("There are no bookmarks in this file");
              return { bookmarks };
            });
          }}
        />
      </label>
      <label className={`${choice} cursor-pointer`}>
        <KeyRound className="h-4 w-4 shrink-0 text-[var(--fg-muted)]" />
        <span className="min-w-0 flex-1">
          <span className="block font-medium text-[var(--fg)]">A file with passwords</span>
          <span className="block text-[var(--fg-muted)]">In Chrome: Settings, Passwords, Export. Agents can sign in with them after your yes, and never see them</span>
        </span>
        <input
          type="file"
          accept=".csv,text/csv"
          disabled={busy}
          className="sr-only"
          onChange={(e) => {
            const file = e.target.files?.[0];
            e.target.value = "";
            if (file) void work("import", () => bringPasswords(file));
          }}
        />
      </label>
      {busy && <p role="status" className="text-[var(--fg-muted)]">Bringing them over…</p>}
    </div>
  );
}
