import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent } from "react";
import { pageScale } from "../utils/pageScale";
import { useMediaDragOut } from "./dragOut";
import { clamp, fitting, usePinch, useZoomKeys, type Size } from "./zoom";
import { ZoomSteps } from "./ZoomSteps";

const CLOSEST = 8;
/** The pointer moved less than this: it was a click. */
const STILL = 4;

/** A picture that fits the view, and comes closer where someone points: a click, a pinch, the keys or the buttons. */
export function ZoomPicture({ src, name, filePath, sharp = false, plain = false, onBroken }: {
  src: string;
  name: string;
  /** Local path when this picture can be dragged straight out to another app while fitted. */
  filePath?: string;
  /** A drawing stays sharp at every size. */
  sharp?: boolean;
  /** Made for the background of the app, so nothing shows through that someone should know about. */
  plain?: boolean;
  onBroken?: () => void;
}) {
  const view = useRef<HTMLDivElement>(null);
  const picture = useRef<HTMLImageElement>(null);
  /** Null fits the view. Otherwise times the picture's own size. */
  const [zoom, setZoom] = useState<number | null>(null);
  const [size, setSize] = useState<Size | null>(null);
  const [room, setRoom] = useState<Size>({ width: 0, height: 0 });
  /** What has to stay where it is on the screen: a point of the picture, from 0 to 1, and one of the window. */
  const still = useRef<{ across: number; down: number; x: number; y: number } | null>(null);
  const drag = useRef<{ x: number; y: number; left: number; top: number; moved: boolean } | null>(null);

  const fit = size && room.width > 0 ? fitting(size, room, sharp) : 0;
  const shown = zoom ?? fit;
  const canDragOut = Boolean(filePath) && zoom === null;
  const dragOut = useMediaDragOut({
    path: filePath ?? "",
    enabled: canDragOut,
    getPreviewEl: () => picture.current,
  });

  useEffect(() => {
    const watch = new ResizeObserver(([entry]) => setRoom({ width: entry.contentRect.width, height: entry.contentRect.height }));
    watch.observe(view.current!);
    return () => watch.disconnect();
  }, []);

  const zoomTo = (next: number | null, x?: number, y?: number) => {
    if (!fit) return;
    const [box, around] = [picture.current!.getBoundingClientRect(), view.current!.getBoundingClientRect()];
    const point = { x: x ?? around.left + around.width / 2, y: y ?? around.top + around.height / 2 };
    still.current = { ...point, across: clamp((point.x - box.left) / box.width, 0, 1), down: clamp((point.y - box.top) / box.height, 0, 1) };
    setZoom(next === null || (next < shown && next <= fit) ? null : Math.min(next, Math.max(CLOSEST, fit * 4)));
  };
  useLayoutEffect(() => {
    const at = still.current;
    still.current = null;
    if (!at) return;
    const box = picture.current!.getBoundingClientRect();
    const scale = pageScale();
    view.current!.scrollLeft += (box.left + at.across * box.width - at.x) / scale;
    view.current!.scrollTop += (box.top + at.down * box.height - at.y) / scale;
  }, [shown]);

  const step = (direction: 1 | -1 | 0) => zoomTo(direction ? shown * (direction > 0 ? 1.5 : 1 / 1.5) : null);
  usePinch(view, (by, x, y) => zoomTo(shown * by, x, y));
  useZoomKeys(view, step, { bare: true });

  const onPointerDown = (e: PointerEvent) => {
    drag.current = null;
    if (e.pointerType !== "mouse" || e.button !== 0) return;
    const { scrollLeft: left, scrollTop: top } = view.current!;
    drag.current = { x: e.clientX, y: e.clientY, left, top, moved: false };
    if (zoom !== null) e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onPointerMove = (e: PointerEvent) => {
    const from = drag.current;
    if (!from || zoom === null || !e.buttons) return;
    const [across, down] = [e.clientX - from.x, e.clientY - from.y];
    from.moved ||= Math.hypot(across, down) > STILL;
    if (!from.moved) return;
    view.current!.scrollLeft = from.left - across / pageScale();
    view.current!.scrollTop = from.top - down / pageScale();
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* Auto margins, not centring: a picture wider than the view must still scroll to its left edge. */}
      <div ref={view} tabIndex={0} role="region" aria-label="Picture" data-picture={zoom === null ? "fits" : "zoomed"} className={`flex min-h-0 flex-1 touch-pan-x touch-pan-y p-4 focus-visible:outline-none ${zoom === null ? "overflow-hidden" : "overflow-auto"}`}>
        <img
          ref={picture}
          src={src}
          alt={name}
          data-drag-file={canDragOut ? filePath : undefined}
          data-dragging={dragOut.dragging ? "true" : undefined}
          // Fitting, it can be dragged into another app. Zoomed in, dragging moves it.
          draggable={filePath ? dragOut.dragProps.draggable : zoom === null}
          onDragStart={filePath ? dragOut.dragProps.onDragStart : undefined}
          onDragEnd={filePath ? dragOut.dragProps.onDragEnd : undefined}
          onLoad={(e) => setSize({ width: e.currentTarget.naturalWidth || 300, height: e.currentTarget.naturalHeight || 150 })}
          onError={onBroken}
          onPointerDown={(e) => {
            onPointerDown(e);
            if (canDragOut) dragOut.dragProps.onPointerDown(e);
          }}
          onPointerMove={onPointerMove}
          onClick={(e) => {
            if (drag.current?.moved || dragOut.wasDragged()) return;
            zoomTo(zoom !== null ? null : fit < 0.8 ? 1 : fit * 2, e.clientX, e.clientY);
          }}
          style={size && shown ? { width: size.width * shown, height: size.height * shown } : undefined}
          className={`m-auto max-w-none shrink-0 rounded-lg ${plain ? "" : "bg-[repeating-conic-gradient(var(--surface-hover)_0_25%,transparent_0_50%)] bg-[length:16px_16px]"} ${
            size ? "" : "invisible"
          } ${zoom === null ? "cursor-zoom-in" : "cursor-grab active:cursor-grabbing"}`}
        />
      </div>
      <div className="flex shrink-0 items-center gap-1 border-t border-[var(--border)] px-2 py-1 text-[11.5px] tabular-nums text-[var(--fg-muted)]">
        <span className="mr-auto px-1">{size && !sharp && `${size.width} × ${size.height}`}</span>
        <ZoomSteps label={zoom === null ? "Fit" : `${Math.round(zoom * 100)}%`} usual="Fit to the view" onStep={step} />
      </div>
    </div>
  );
}
