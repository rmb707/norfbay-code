import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { MoveHorizontal } from "lucide-react";
import { errorText } from "../api";
import { attachFiles, fileUrl } from "./attachFile";
import { PRIMARY, ResultView } from "./ResultView";

export interface Comparison {
  width: number;
  height: number;
  changed_percent: number;
  /** The largest first, in the pixels of the pictures. */
  places: Array<{ x: number; y: number; w: number; h: number }>;
  /** Paths of the pictures. The marked one is the new one with the changes in boxes. */
  before: string;
  after: string;
  marked: string;
  before_taken: string;
  same_size: boolean;
}

/** "10:42" */
export const clockTime = (at: string) => new Date(at).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });

function verdict({ changed_percent, places }: Comparison): string {
  if (places.length === 0) return "Nothing changed";
  const much = changed_percent < 0.1 ? "Less than 0.1%" : `${changed_percent < 10 ? changed_percent.toFixed(1) : Math.round(changed_percent)}%`;
  return `${much} changed, in ${places.length === 1 ? "1 place" : places.length === 20 ? "20 places or more" : `${places.length} places`}`;
}

/** A page before and after a change, one over the other. */
export function CompareView({ comparison, draft, onAdded, onClose, onError }: { comparison: Comparison; draft: string; onAdded: () => void; onClose: () => void; onError: (text: string) => void }) {
  const { width, height, before, after, marked, before_taken, same_size, places } = comparison;
  const [largest] = places;
  // Starts in the middle of the largest change, so that both sides of it show.
  const [split, setSplit] = useState(largest ? ((largest.x + largest.w / 2) / width) * 100 : 50);
  const [marks, setMarks] = useState(places.length > 0);
  const boxRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const box = boxRef.current!;
    const room = box.parentElement!;
    if (largest) room.scrollTop = ((largest.y + largest.h / 2) / height) * box.clientHeight - room.clientHeight / 2;
  }, []);
  const drag = (e: PointerEvent) => {
    if (e.type === "pointerdown") e.currentTarget.setPointerCapture(e.pointerId);
    else if (!e.buttons) return;
    const box = boxRef.current!.getBoundingClientRect();
    setSplit(Math.max(0, Math.min(100, ((e.clientX - box.left) / box.width) * 100)));
  };
  const step = (e: KeyboardEvent) => {
    const to = { ArrowLeft: split - 5, ArrowRight: split + 5, Home: 0, End: 100 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    setSplit(Math.max(0, Math.min(100, to)));
  };
  const add = () =>
    attachFiles(draft, [before, places.length ? marked : after]).then(
      () => {
        onClose();
        onAdded();
      },
      (err) => onError(`The pictures could not be added: ${errorText(err)}`),
    );
  return (
    <ResultView
      title={verdict(comparison)}
      about={`since ${clockTime(before_taken)}`}
      onClose={onClose}
      actions={
        <>
          {places.length > 0 && (
            <label className="mr-auto flex items-center gap-2 text-[12px] text-[var(--fg-muted)] touch:min-h-11">
              <input type="checkbox" checked={marks} onChange={(e) => setMarks(e.target.checked)} className="accent-[var(--accent)]" />
              Mark what changed
            </label>
          )}
          <button type="button" onClick={() => void add()} className={PRIMARY}>
            Add both to message
          </button>
        </>
      }
    >
      {!same_size && <p className="mx-3 mb-2 shrink-0 rounded-lg bg-[var(--warning)]/10 px-3 py-1.5 text-[12px]">The page had another size then, so much of it looks different.</p>}
      <div className="min-h-0 flex-1 overflow-auto px-3 pb-2">
        <div ref={boxRef} onPointerDown={drag} onPointerMove={drag} style={{ aspectRatio: `${width} / ${height}`, maxWidth: width }} className="relative mx-auto w-full cursor-ew-resize touch-pan-y select-none overflow-hidden rounded-lg bg-[var(--bg)] ring-1 ring-[var(--border)]">
          <img src={fileUrl(marks ? marked : after)} alt="The page now" draggable={false} className="absolute left-0 top-0 w-full" />
          <div style={{ clipPath: `inset(0 ${100 - split}% 0 0)` }} className="absolute inset-0 bg-[var(--bg)]">
            <img src={fileUrl(before)} alt="The page before" draggable={false} className="absolute left-0 top-0 w-full" />
          </div>
          <div style={{ left: `${split}%` }} className="absolute inset-y-0 -ml-px w-0.5 bg-[var(--accent)]">
            <button
              type="button"
              role="slider"
              aria-label="How much of the page before is shown"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.round(split)}
              onKeyDown={step}
              className="sticky left-1/2 top-1/2 flex h-7 w-7 -translate-x-[calc(50%-1px)] cursor-ew-resize items-center justify-center rounded-full bg-[var(--accent)] text-[var(--accent-fg)] shadow-lg"
            >
              <MoveHorizontal className="h-3.5 w-3.5" />
            </button>
          </div>
          <div aria-hidden="true" className="sticky top-2 flex justify-between px-2 text-[11px] font-medium text-[var(--fg)]">
            {[["Before", split > 18], ["Now", split < 85]].map(([name, seen]) => (
              <span key={String(name)} className={`rounded-md bg-[var(--surface-modal)] px-1.5 py-0.5 shadow transition-opacity ${seen ? "" : "opacity-0"}`}>
                {name}
              </span>
            ))}
          </div>
        </div>
      </div>
    </ResultView>
  );
}
