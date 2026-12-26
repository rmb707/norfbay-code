import { useEffect, useRef, useSyncExternalStore, type RefObject } from "react";
import { useKeysAround } from "../hooks/useKeysAround";

export const clamp = (value: number, least: number, most: number) => Math.min(most, Math.max(least, value));

// ---- Fingers and keys ----

type Pinch = Event & { scale: number; clientX: number; clientY: number };

/**
 * Two fingers on a trackpad or a screen, or ⌘ and the wheel. `by` says how much closer it gets, around the point `x`, `y`
 * of the window. At most once for each picture on the screen.
 */
export function usePinch(ref: RefObject<HTMLElement | null>, onPinch: (by: number, x: number, y: number) => void) {
  const latest = useRef(onPinch);
  latest.current = onPinch;
  useEffect(() => {
    const el = ref.current!;
    let [by, x, y, frame, before] = [1, 0, 0, 0, 1];
    const pinch = (e: Event, factor: number, point: { clientX: number; clientY: number }) => {
      e.preventDefault();
      e.stopPropagation();
      [by, x, y] = [by * factor, point.clientX, point.clientY];
      frame ||= requestAnimationFrame(() => {
        const told = by;
        [by, frame] = [1, 0];
        latest.current(told, x, y);
      });
    };
    // Chrome sends a pinch on the trackpad as a wheel with Ctrl.
    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey || e.metaKey) pinch(e, Math.exp(-clamp(e.deltaY * (e.deltaMode ? 16 : 1), -25, 25) / 100), e);
    };
    // Safari and the desktop app have events of their own.
    const onGesture = (e: Event) => {
      const { scale } = e as Pinch;
      pinch(e, e.type === "gesturestart" ? 1 : scale / before, e as Pinch);
      before = e.type === "gesturestart" ? 1 : scale;
    };
    const apart = ([a, b]: TouchList) => Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
    const onTouch = (e: TouchEvent) => {
      if (e.touches.length !== 2) return;
      const [a, b] = e.touches;
      const now = apart(e.touches);
      pinch(e, e.type === "touchstart" ? 1 : now / before, { clientX: (a.clientX + b.clientX) / 2, clientY: (a.clientY + b.clientY) / 2 });
      before = now;
    };
    const taps: [string, (e: never) => void][] =
      "GestureEvent" in window ? [["gesturestart", onGesture], ["gesturechange", onGesture]] : [["touchstart", onTouch], ["touchmove", onTouch]];
    const all = [["wheel", onWheel], ...taps] as [string, EventListener][];
    for (const [name, hear] of all) el.addEventListener(name, hear, { passive: false });
    return () => {
      cancelAnimationFrame(frame);
      for (const [name, hear] of all) el.removeEventListener(name, hear);
    };
  }, []);
}

/**
 * ⌘+, ⌘− and ⌘0 for the window or side panel around `ref`, in place of the zoom of the app. `bare` takes them without ⌘ too,
 * where nobody types.
 */
export function useZoomKeys(ref: RefObject<HTMLElement | null>, act: (step: 1 | -1 | 0) => void, { on = true, bare = false } = {}) {
  useKeysAround(ref, (e) => {
    if (!on || e.altKey || e.defaultPrevented || !(bare || e.metaKey || e.ctrlKey)) return;
    const step = e.key === "+" || e.key === "=" ? 1 : e.key === "-" ? -1 : e.key === "0" ? 0 : null;
    if (step === null) return;
    e.preventDefault();
    e.stopPropagation();
    act(step);
  });
}

// ---- The size of text in files ----

/** The large window is for reading, so text starts larger there. */
const USUAL = { window: 1.25, panel: 1 };
export type Where = keyof typeof USUAL;

const KEY = "nb-file-zoom";
const LEAST = 0.6;
const MOST = 3;

function saved(): Record<Where, number> {
  try {
    return { window: 1, panel: 1, ...(JSON.parse(localStorage.getItem(KEY) ?? "{}") as object) };
  } catch {
    return { window: 1, panel: 1 };
  }
}

let zooms = saved();
const listeners = new Set<() => void>();

function setZoom(where: Where, zoom: number) {
  zooms = { ...zooms, [where]: Math.round(clamp(zoom, LEAST, MOST) * 100) / 100 };
  try {
    localStorage.setItem(KEY, JSON.stringify(zooms));
  } catch {
    // Storage is full or blocked: it lasts until the page is closed.
  }
  listeners.forEach((listener) => listener());
}

/** The next tenth, also from a size that a pinch left in between. */
export const stepped = (zoom: number, step: 1 | -1) => (step > 0 ? Math.floor(zoom * 10 + 1.001) : Math.ceil(zoom * 10 - 1.001)) / 10;

export interface TextZoom {
  /** 1 is the usual size of this place. */
  zoom: number;
  /** Times the size that text has in the side panel. */
  scale: number;
  by: (factor: number) => void;
  step: (step: 1 | -1 | 0) => void;
}

export function useTextZoom(where: Where): TextZoom {
  const zoom = useSyncExternalStore(
    (listener) => (listeners.add(listener), () => void listeners.delete(listener)),
    () => zooms[where],
  );
  return {
    zoom,
    scale: zoom * USUAL[where],
    by: (factor) => setZoom(where, zooms[where] * factor),
    step: (step) => setZoom(where, step ? stepped(zooms[where], step) : 1),
  };
}

// ---- Pictures ----

export interface Size {
  width: number;
  height: number;
}

/** How large a picture is shown so that all of it is in view. A small one grows, but not until it is only blur. */
export function fitting(picture: Size, room: Size, sharp: boolean): number {
  const fit = Math.min(room.width / picture.width, room.height / picture.height);
  return Math.max(0.01, sharp ? fit : Math.min(fit, 2));
}
