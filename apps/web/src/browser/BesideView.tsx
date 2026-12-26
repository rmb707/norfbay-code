import { useEffect, useRef, useState } from "react";
import { ChevronDown, X } from "lucide-react";
import { api, errorText } from "../api";
import { BrowserLiveView, type PageNote } from "../components/BrowserLiveView";
import { lookLabel, SizeMenu, USUAL_LOOK, type PageLook } from "./SizeMenu";
import { samePage } from "./pageNotes";

/** The same page a second time, in another size. It goes where the first one goes. */
export function BesideView({ sessionId, url, reloads, onError, onClose }: {
  sessionId: string;
  /** Where the first one is. */
  url: string;
  /** Goes up when the first one loads again. */
  reloads: number;
  onError: (message: string) => void;
  onClose: () => void;
}) {
  const [look, setLook] = useState<PageLook>({ ...USUAL_LOOK });
  const [title, setTitle] = useState("");
  const [gone, setGone] = useState("");
  const urlRef = useRef("");
  const act = async (body: Parameters<typeof api.browserAct>[1]) => {
    try {
      const { observation } = await api.browserAct(sessionId, body);
      urlRef.current = observation.url;
      setTitle(observation.title);
      if (observation.look) setLook(observation.look);
    } catch (err) {
      onError(`The second size could not follow: ${errorText(err)}`);
    }
  };

  useEffect(() => {
    api.browserState(sessionId).then(
      ({ observation }) => {
        urlRef.current = observation.url;
        setTitle(observation.title);
        if (observation.look) setLook(observation.look);
      },
      (err) => setGone(errorText(err)),
    );
  }, [sessionId]);

  const seen = useRef(reloads);
  useEffect(() => {
    if (!url || !urlRef.current) return;
    if (!samePage(urlRef.current, url)) void act({ action: "navigate", url });
    else if (seen.current !== reloads) void act({ action: "reload" });
    seen.current = reloads;
  }, [url, reloads]);

  const onNote = (note: PageNote) => {
    if (note.type === "gone") setGone(note.message);
    else if (note.type === "address") urlRef.current = note.url;
  };

  return (
    <section aria-label="The page in a second size" className="flex min-h-0 min-w-0 flex-1 flex-col border-[var(--border)] @max-[640px]:border-t @min-[640px]:border-l">
      <div className="relative z-10 flex h-9 shrink-0 items-center gap-1 px-2.5">
        <SizeMenu
          look={look}
          align="left"
          onChange={(change) => void act({ action: "set_viewport", ...change })}
          triggerClass="nb-tool-btn tabular-nums"
          trigger={
            <>
              {lookLabel(look)}
              <ChevronDown className="h-3 w-3" />
            </>
          }
        />
        <button type="button" aria-label="Close the second size" title="Close" onClick={onClose} className="nb-tool-btn ml-auto">
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
      {gone ? (
        <p role="status" className="m-auto max-w-[260px] p-4 text-center text-[12px] text-[var(--fg-muted)]">
          {gone}
        </p>
      ) : (
        <BrowserLiveView sessionId={sessionId} title={`${title}, ${lookLabel(look)}`} viewport={look} zoom={look.zoom} onNote={onNote} onLeave={() => {}} onError={onError} />
      )}
    </section>
  );
}
