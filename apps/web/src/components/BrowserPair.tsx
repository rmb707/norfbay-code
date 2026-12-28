import { useEffect, useRef, useState, type FormEvent } from "react";
import { ChevronDown, RotateCw, Square } from "lucide-react";
import { api, errorText, jsonFetch } from "../api";
import { toUrl } from "../browser/address";
import { PRIMARY } from "../browser/ResultView";
import { lookLabel, PHONE, SizeMenu, USUAL_LOOK, type PageLook } from "../browser/SizeMenu";
import { BrowserLiveView, type PageNote } from "./BrowserLiveView";

/** Two open pages with separate temporary profiles (`browser_pairs.rs`). */
interface Pair {
  url: string;
  sides: Array<{ session_id: string; width: number; height: number; mobile: boolean }>;
}

const SIZES = [PHONE, { width: USUAL_LOOK.width, height: USUAL_LOOK.height, mobile: USUAL_LOOK.mobile }];
/** The sizes share a row at the top, where their menus have room. The pages are below it, on a phone one under the other. */
const PLACES = [
  { name: "First page", align: "left", menu: "col-start-1", page: "col-start-1 row-start-2" },
  { name: "Second page", align: "right", menu: "col-start-2", page: "col-start-2 row-start-2 border-l @max-[440px]:col-start-1 @max-[440px]:row-start-3 @max-[440px]:border-l-0 @max-[440px]:border-t" },
] as const;

function PairSide({ place, side, reloads }: { place: (typeof PLACES)[number]; side: Pair["sides"][number]; reloads: number }) {
  const id = side.session_id;
  const [look, setLook] = useState<PageLook>({ ...USUAL_LOOK, width: side.width, height: side.height, mobile: side.mobile });
  const [title, setTitle] = useState("");
  const [gone, setGone] = useState("");
  const [crashed, setCrashed] = useState(false);
  const [failed, setFailed] = useState("");

  const show = async (asked: ReturnType<typeof api.browserState>) => {
    const { observation } = await asked;
    setTitle(observation.title);
    setFailed(observation.load_error ?? "");
    if (observation.look) setLook(observation.look);
  };
  const act = (body: Parameters<typeof api.browserAct>[1]) => show(api.browserAct(id, body)).catch((err) => setFailed(errorText(err)));

  // Its size can have changed since it opened. If it can't be read, the live view says why.
  useEffect(() => void show(api.browserState(id)).catch(() => {}), [id]);
  const seen = useRef(reloads);
  useEffect(() => {
    if (seen.current === reloads) return;
    seen.current = reloads;
    void act({ action: "reload" });
  }, [reloads]);

  const onNote = (note: PageNote) => {
    if (note.type === "gone") setGone(note.message);
    else if (note.type === "crashed") setCrashed(note.crashed);
    else if (note.type === "failed") setFailed(note.message);
  };
  const problem = crashed ? "This page crashed. Reload both to go on." : failed;

  return (
    <section aria-label={place.name} className="contents">
      <div className={`relative z-10 row-start-1 flex h-9 min-w-0 items-center px-2.5 touch:h-12 ${place.menu}`}>
        <SizeMenu
          look={look}
          align={place.align}
          onChange={(change) => void act({ action: "set_viewport", ...change })}
          triggerClass="nb-tool-btn"
          trigger={
            <>
              {lookLabel(look)}
              <ChevronDown className="h-3 w-3" />
            </>
          }
        />
      </div>
      <div className={`flex min-h-0 min-w-0 flex-col border-[var(--border)] @max-[440px]:col-span-2 ${place.page}`}>
        {gone ? (
          <p role="status" className="m-auto max-w-[260px] p-4 text-center text-[12px] text-[var(--fg-muted)]">
            {gone}
          </p>
        ) : (
          <BrowserLiveView sessionId={id} title={`${title}, ${lookLabel(look)}`} viewport={look} zoom={look.zoom} onNote={onNote} onLeave={() => {}} onError={setFailed}>
            {problem && (
              <div role="alert" className="absolute inset-x-0 bottom-0 bg-[var(--surface-modal)] px-3 py-2 text-[12px] text-[var(--danger)]">
                {problem}
              </div>
            )}
          </BrowserLiveView>
        )}
      </div>
    </section>
  );
}

/** Tries a server on this computer in two separate browsers at once. Nothing opens until someone starts it. */
export function BrowserPair({ threadId, projectId }: { threadId: string; projectId: string }) {
  return <PairOfChat key={threadId} threadId={threadId} projectId={projectId} />;
}

function PairOfChat({ threadId, projectId }: { threadId: string; projectId: string }) {
  const [pair, setPair] = useState<Pair | null>();
  const [address, setAddress] = useState("");
  const [busy, setBusy] = useState<"" | "start" | "stop">("");
  const [failed, setFailed] = useState("");
  const [reloads, setReloads] = useState(0);
  const path = `/api/browser/pairs/${encodeURIComponent(threadId)}`;

  const load = () => jsonFetch<{ pair: Pair | null }>(path).then((shown) => setPair(shown.pair));
  useEffect(() => {
    load().catch((err) => {
      setPair(null);
      setFailed(errorText(err));
    });
    api.devServers(projectId).then(
      ({ servers }) => {
        const own = servers.find((server) => server.matches_project);
        if (own) setAddress((typed) => typed || own.url);
      },
      () => {}, // The address can still be typed.
    );
  }, []);

  const work = async (what: "start" | "stop", action: () => Promise<unknown>) => {
    setBusy(what);
    setFailed("");
    try {
      await action();
    } catch (err) {
      setFailed(errorText(err));
    }
    // Also after a failure: the answer can have got lost, or another window was first.
    await load().catch(() => {});
    setBusy("");
  };
  const start = (e: FormEvent) => {
    e.preventDefault();
    void work("start", () => jsonFetch(path, { method: "POST", body: JSON.stringify({ url: toUrl(address), sides: SIZES }) }));
  };

  if (pair === undefined) {
    return (
      <p role="status" className="m-auto p-4 text-[12px] text-[var(--fg-subtle)]">
        Loading…
      </p>
    );
  }
  const problem = failed && (
    <p role="alert" className="px-3 py-2 text-[12px] text-[var(--danger)] [overflow-wrap:anywhere]">
      {failed}
    </p>
  );
  return (
    <section aria-label="Side by side" className="@container flex min-h-0 min-w-0 flex-1 flex-col text-[12px] text-[var(--fg)]">
      {pair ? (
        <>
          <header className="flex shrink-0 items-center gap-1 border-b border-[var(--border)] py-1.5 pl-3 pr-1.5">
            <span className="min-w-0 flex-1 truncate text-[var(--fg-muted)]" title={pair.url}>
              {pair.url}
            </span>
            <button type="button" disabled={busy !== ""} onClick={() => setReloads(reloads + 1)} className="nb-tool-btn">
              <RotateCw className="h-3.5 w-3.5" />
              Reload both
            </button>
            <button type="button" disabled={busy !== ""} onClick={() => void work("stop", () => jsonFetch(path, { method: "DELETE" }))} className="nb-tool-btn">
              <Square className="h-3.5 w-3.5" />
              {busy === "stop" ? "Stopping…" : "Stop both"}
            </button>
          </header>
          {problem}
          <div className="grid min-h-0 flex-1 grid-cols-2 grid-rows-[auto_minmax(0,1fr)] @max-[440px]:grid-rows-[auto_minmax(0,1fr)_minmax(0,1fr)]">
            {pair.sides.map((side, at) => (
              <PairSide key={side.session_id} place={PLACES[at]} side={side} reloads={reloads} />
            ))}
          </div>
        </>
      ) : (
        <form onSubmit={start} className="flex flex-col gap-2 p-3">
          <p className="text-[var(--fg-muted)]">Opens a server on this computer as a phone and as a laptop. The two share no cookies, and what they keep is deleted when you stop.</p>
          <div className="flex gap-2">
            <input
              value={address}
              onChange={(e) => setAddress(e.target.value)}
              aria-label="Address for both pages"
              placeholder="localhost:3000"
              inputMode="url"
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              className="h-8 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none touch:h-11"
            />
            <button type="submit" disabled={busy !== "" || !address.trim()} className={`${PRIMARY} shrink-0`}>
              {busy === "start" ? "Starting…" : "Start both"}
            </button>
          </div>
          {problem}
        </form>
      )}
    </section>
  );
}
