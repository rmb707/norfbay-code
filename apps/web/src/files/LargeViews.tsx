import { MessageSquarePlus, X } from "lucide-react";
import { useRef, type ReactNode } from "react";
import { PointBar } from "../browser/PointBar";
import { FullWindow } from "../components/FullWindow";
import { Tooltip } from "../components/Tooltip";
import { useDemoNotes } from "../visuals/useDemoNotes";
import { ScaledFrame } from "./ScaledFrame";
import { useTextZoom, useZoomKeys } from "./zoom";
import { ZoomPicture } from "./ZoomPicture";
import { ZoomSteps } from "./ZoomSteps";

function Large({ name, tools, onClose, children }: { name: string; tools?: ReactNode; onClose: () => void; children: ReactNode }) {
  return (
    <FullWindow label={name} framed onClose={onClose}>
      <div className="flex h-10 shrink-0 items-center gap-1 border-b border-[var(--border)] pr-1.5 pl-3.5 text-[12px] touch:h-12">
        <h2 dir="auto" className="min-w-0 flex-1 truncate font-medium">{name}</h2>
        {tools}
        <Tooltip label="Close" shortcut="Esc" side="bottom">
          <button type="button" data-large-close="true" onClick={onClose} className="nb-tool-btn">
            <X className="h-3.5 w-3.5" />
          </button>
        </Tooltip>
      </div>
      <div data-large-view="true" className="min-h-0 flex-1">{children}</div>
    </FullWindow>
  );
}

/** A picture or diagram of a reply that is no file. */
export function LargePicture({ onClose, ...picture }: { name: string; src: string; sharp?: boolean; plain?: boolean; onClose: () => void }) {
  return (
    <Large name={picture.name} onClose={onClose}>
      <ZoomPicture {...picture} />
    </Large>
  );
}

/** A page that an agent drew in a reply. `page` is all of it, `source` what the agent wrote. Notes on it go into `draft`. */
export function LargePage({ name, page, source, paper, draft, onClose }: { name: string; page: string; source: string; paper: boolean; draft: string | null; onClose: () => void }) {
  const { zoom, scale, step } = useTextZoom("window");
  const top = useRef<HTMLDivElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const { pointing, over } = useDemoNotes({ stage, frame, draft, name, source, scale });
  // While a note is written, + and 0 are part of it.
  useZoomKeys(top, step, { bare: !pointing.about });
  const tools = (
    <div ref={top} className="flex shrink-0 items-center gap-1">
      <ZoomSteps label={`${Math.round(zoom * 100)}%`} usual="Usual size" onStep={step} />
      {draft !== null && (
        <Tooltip label="Comment" hint="Write a note about something here for your agent" side="bottom" disabled={pointing.on}>
          <button type="button" aria-pressed={pointing.on} onClick={pointing.on ? pointing.stop : pointing.start} className="nb-tool-btn">
            <MessageSquarePlus className="h-3.5 w-3.5" />
            <span className="max-sm:hidden">Comment</span>
          </button>
        </Tooltip>
      )}
    </div>
  );
  return (
    <Large name={name} tools={tools} onClose={onClose}>
      <div ref={stage} className="relative h-full [--nb-page-corners:0] sm:[--nb-page-corners:0_0_17px_17px]">
        <ScaledFrame
          key={page}
          ref={frame}
          scale={scale}
          src="/api/visual"
          onLoad={(e) => e.currentTarget.contentWindow?.postMessage(page, "*")}
          title={name}
          sandbox="allow-scripts"
          className={paper ? "bg-white" : ""}
        />
        {over}
        <PointBar pointing={pointing} onDone={pointing.stop} />
      </div>
    </Large>
  );
}
