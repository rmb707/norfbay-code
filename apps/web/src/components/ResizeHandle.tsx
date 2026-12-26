import { useLayoutEffect, useRef, useState } from "react";
import { pageScale } from "../utils/pageScale";

/** How far past the smallest size a drag goes before it closes the column. */
const CLOSE_AFTER = 110;
const KEY_STEP = 16;

type ResizeHandleProps = {
  label: string;
  /** The size of the column this handle belongs to, and its limits. */
  value: number;
  min: number;
  max: number;
  unit?: "px" | "%";
  /** Units in a pixel of the page. */
  unitsPerPixel?: number;
  /** The column is to the right of its handle, so it grows when the handle moves left. */
  columnAfter?: boolean;
  onChange: (value: number) => void;
  onReset?: () => void;
  /** The column was dragged shut. */
  onClose?: () => void;
};

type Drag = {
  id: number;
  startX: number;
  /** The pointer's latest position, and the column's size when the drag began. */
  x: number;
  startValue: number;
  frame: number | null;
  restore: () => void;
};

/** The line between two columns. Drag it, or use the arrow keys; a double click goes back to the usual size. */
export function ResizeHandle(props: ResizeHandleProps) {
  const { label, value, min, max, unit = "px", unitsPerPixel = 1, columnAfter, onReset } = props;
  const drag = useRef<Drag | null>(null);
  const [active, setActive] = useState(false);
  const latest = useRef(props);
  useLayoutEffect(() => {
    latest.current = props;
  });
  useLayoutEffect(() => () => drag.current?.restore(), []);

  const direction = columnAfter ? -1 : 1;

  /** Follows the pointer from where the drag began, so the line stays under it after going past a limit. */
  function follow() {
    const state = drag.current;
    if (!state) return;
    state.frame = null;
    const { min, max, value, unitsPerPixel = 1, onChange, onClose } = latest.current;
    const moved = ((state.x - state.startX) / pageScale()) * unitsPerPixel * direction;
    const wanted = state.startValue + moved;
    if (onClose && wanted < min - CLOSE_AFTER * unitsPerPixel) {
      end(state.id);
      onClose();
      return;
    }
    const next = Math.max(min, Math.min(max, wanted));
    if (next !== value) onChange(next);
  }

  function end(id: number) {
    if (drag.current?.id !== id) return;
    drag.current.restore();
    setActive(false);
  }

  function finish(id: number) {
    if (drag.current?.id !== id) return;
    follow();
    end(id);
  }

  return (
    <div
      role="separator"
      tabIndex={0}
      aria-label={label}
      aria-orientation="vertical"
      aria-valuenow={Math.round(value)}
      aria-valuemin={Math.round(min)}
      aria-valuemax={Math.round(max)}
      aria-valuetext={`${Math.round(value)} ${unit}`}
      data-active={active}
      className="group relative z-10 w-px shrink-0 cursor-col-resize touch-none self-stretch bg-[var(--border)] outline-none select-none
        focus-visible:ring-2 focus-visible:ring-[var(--accent-soft)]"
      onDoubleClick={onReset}
      onKeyDown={(event) => {
        const steps = { ArrowLeft: -direction, ArrowRight: direction, Home: -Infinity, End: Infinity }[event.key];
        if (steps === undefined) return;
        event.preventDefault();
        event.stopPropagation();
        props.onChange(Math.max(min, Math.min(max, value + steps * KEY_STEP * unitsPerPixel)));
      }}
      onPointerDown={(event) => {
        if (!event.isPrimary || event.button !== 0 || drag.current) return;
        const target = event.currentTarget;
        const id = event.pointerId;
        target.setPointerCapture(id);
        const style = document.body.style;
        const { cursor, userSelect, webkitUserSelect } = style;
        style.cursor = "col-resize";
        style.userSelect = style.webkitUserSelect = "none";
        const blur = () => finish(id);
        window.addEventListener("blur", blur);
        drag.current = {
          id, startX: event.clientX, x: event.clientX, startValue: value, frame: null,
          restore() {
            if (this.frame !== null) cancelAnimationFrame(this.frame);
            drag.current = null;
            window.removeEventListener("blur", blur);
            style.cursor = cursor;
            style.userSelect = userSelect;
            style.webkitUserSelect = webkitUserSelect;
            if (target.hasPointerCapture(id)) target.releasePointerCapture(id);
          },
        };
        setActive(true);
      }}
      onPointerMove={(event) => {
        const state = drag.current;
        if (state?.id !== event.pointerId) return;
        state.x = event.clientX;
        state.frame ??= requestAnimationFrame(follow);
      }}
      onPointerUp={(event) => finish(event.pointerId)}
      onPointerCancel={(event) => finish(event.pointerId)}
      onLostPointerCapture={(event) => finish(event.pointerId)}
    >
      <span className="absolute inset-y-0 -inset-x-1 pointer-coarse:-inset-x-2.5" />
      <span className="pointer-events-none absolute inset-y-0 left-1/2 w-0.5 -translate-x-1/2 bg-[var(--accent)] opacity-0 transition-opacity duration-150
        group-hover:opacity-100 group-focus-visible:opacity-100 group-data-[active=true]:opacity-100 motion-reduce:transition-none" />
    </div>
  );
}
