import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

const ROW = "[data-timeline-item-id], [data-work-rail-live]";
/** How far below the top edge the line being read is taken to be. */
const READING_LINE = 24;
const PLACES_KEPT = 50;
/** Scroll offsets have fractions, while heights are rounded numbers. */
const ROUNDING = 1;

/** What sits at the reading line, and how far from the top edge. */
interface Place {
  row: string;
  rowTop: number;
  element: Element | null;
  top: number;
}

const idOf = (row: HTMLElement) => row.dataset.timelineItemId ?? "live";
const endOf = (root: Element) => root.scrollHeight - root.clientHeight;

export function rowElement(root: Element, id: string): HTMLElement | null {
  return root.querySelector(`[data-timeline-item-id="${CSS.escape(id)}"]`);
}

/** Reading a page must not pull it away from a selection being made. */
function isSelecting(root: Element): boolean {
  const selection = window.getSelection();
  return selection?.type === "Range" && root.contains(selection.anchorNode);
}

/**
 * Scrolling for the conversation. It is in one of two states: following the newest text, or holding the place
 * being read. `settle` restores that state after every update and whenever something changes size, before the frame
 * is painted, so streaming text, late pictures and rows added above never move what is on screen.
 */
export function useTimelineScroll(threadKey: string | null, onNearTop: () => void) {
  const element = useRef<HTMLDivElement | null>(null);
  const following = useRef(true);
  const place = useRef<Place | null>(null);
  const lastTop = useRef(0);
  const lastEnd = useRef(0);
  const places = useRef(new Map<string, Place>());
  const key = useRef(threadKey);
  const nearTop = useRef(onNearTop);
  nearTop.current = onNearTop;
  const [away, setAway] = useState(false);

  const scroll = useMemo(() => {
    /** Client rects and scroll offsets use different units while the page is zoomed. */
    const scaleOf = (root: HTMLElement) => root.getBoundingClientRect().height / root.offsetHeight || 1;

    /** Everything the reader does from here on is measured against this. */
    const mark = () => {
      const root = element.current;
      if (!root) return;
      lastTop.current = root.scrollTop;
      lastEnd.current = endOf(root);
    };

    const remember = () => {
      const root = element.current;
      if (!root) return;
      mark();
      if (following.current) {
        place.current = null;
      } else {
        const box = root.getBoundingClientRect();
        const at = document.elementFromPoint(box.left + box.width / 3, box.top + READING_LINE);
        const row =
          at?.closest<HTMLElement>(ROW) ??
          [...root.querySelectorAll<HTMLElement>(ROW)].find((el) => el.getBoundingClientRect().bottom > box.top + READING_LINE);
        if (!row) return;
        const inner = at && row.contains(at) && at !== row ? at : null;
        place.current = {
          row: idOf(row),
          rowTop: row.getBoundingClientRect().top - box.top,
          element: inner,
          top: (inner ?? row).getBoundingClientRect().top - box.top,
        };
      }
      if (!key.current) return;
      places.current.delete(key.current);
      // Never retain live DOM Element references across inactive threads (would pin detached React Fiber trees in RAM).
      if (place.current) places.current.set(key.current, { ...place.current, element: null });
      if (places.current.size > PLACES_KEPT) places.current.delete(places.current.keys().next().value!);
    };

    /** Where the remembered place is now. A reply is drawn anew when it finishes, so its text is looked up again. */
    const find = (root: HTMLElement, held: Place): { element: Element; top: number } | null => {
      if (held.element?.isConnected && root.contains(held.element)) return { element: held.element, top: held.top };
      const row = rowElement(root, held.row) ?? [...root.querySelectorAll<HTMLElement>(ROW)].at(-1);
      if (!row) return null;
      const text = held.element?.textContent;
      const same = text && [...row.querySelectorAll(held.element!.tagName)].find((el) => el.textContent === text);
      if (same) return { element: same, top: held.top };
      return idOf(row) === held.row ? { element: row, top: held.rowTop } : null;
    };

    /**
     * Takes in what the reader scrolled since the last look. The browser tells of it only with the next frame, so
     * `settle` asks too: a redraw in between must not undo it.
     */
    const noticeReader = (root: HTMLElement): boolean => {
      const moved = root.scrollTop - lastTop.current;
      const below = endOf(root) - root.scrollTop;
      const gotShorter = below <= ROUNDING && endOf(root) < lastEnd.current;
      if (Math.abs(moved) < ROUNDING || (moved < 0 && gotShorter)) return false;
      // Any step up counts as reading, because a smooth scroll starts with steps of a pixel or two. Only coming back
      // down to the end follows again.
      if (moved < 0) following.current = false;
      else if (below < 40) following.current = true;
      if (place.current) {
        const by = moved * scaleOf(root);
        place.current = { ...place.current, top: place.current.top - by, rowTop: place.current.rowTop - by };
      }
      return true;
    };

    const settle = () => {
      if (document.hidden) return;
      const root = element.current;
      if (!root) return;
      const scrolled = noticeReader(root);
      // Setting the offset ends a smooth scroll, even when it stays the same, so it is only set to change it.
      if (following.current) {
        if (!isSelecting(root) && endOf(root) - root.scrollTop > ROUNDING) root.scrollTop = root.scrollHeight;
      } else if (place.current) {
        const found = find(root, place.current);
        const off = found ? found.element.getBoundingClientRect().top - root.getBoundingClientRect().top - found.top : 0;
        if (Math.abs(off) >= ROUNDING) root.scrollTop += off / scaleOf(root);
      }
      mark();
      if (scrolled) remember();
      setAway(endOf(root) - root.scrollTop > 280);
    };

    /** Stop following: the reader wants to stay where they are. */
    const hold = () => {
      following.current = false;
      remember();
    };

    return {
      element,
      mark,
      settle,
      hold,
      isFollowing: () => following.current,
      /** Go to the newest text and stay on it. */
      follow: () => {
        following.current = true;
        remember();
        settle();
      },
      /** Bring part of the conversation into view and stay there. */
      show: (target: Element | Range) => {
        const root = element.current;
        if (!root) return;
        const box = target.getBoundingClientRect();
        const view = root.getBoundingClientRect();
        // Something taller than the page starts at the top; anything else goes to the middle.
        const top = box.height > view.height * 0.6 ? 60 : (view.height - box.height) / 2.5;
        following.current = false;
        root.scrollTop += (box.top - view.top - top) / scaleOf(root);
        remember();
      },
      /** Go to a message. One that is not on the page yet is shown as soon as it is. */
      showRow: (id: string) => {
        hold();
        place.current = { row: id, rowTop: 72, element: null, top: 72 };
        settle();
      },
      /** The message to come back to in a thread. Undefined when it was left at the newest text. */
      placeIn: (thread: string) => places.current.get(thread)?.row,
      onScroll: () => {
        const root = element.current;
        if (!root) return;
        if (noticeReader(root)) remember();
        setAway(endOf(root) - root.scrollTop > 280);
        if (root.scrollTop < 600 && !following.current) nearTop.current();
      },
      /** Opening a section must not move it from under the pointer. */
      onClickCapture: (event: React.MouseEvent) => {
        if ((event.target as Element).closest("[aria-expanded], summary")) hold();
      },
    };
  }, []);

  useLayoutEffect(() => {
    const prevKey = key.current;
    if (prevKey && places.current.has(prevKey)) {
      const saved = places.current.get(prevKey)!;
      if (saved.element) places.current.set(prevKey, { ...saved, element: null });
    }
    key.current = threadKey;
    place.current = (threadKey && places.current.get(threadKey)) || null;
    following.current = !place.current;
    // The new thread's rows are not the ones remembered, so they are found by id.
    if (place.current) place.current = { ...place.current, element: null };
    scroll.mark();
  }, [threadKey]);

  // Not left to the observer alone: text can shrink and grow between two frames, and the scroll event that causes
  // would look like the reader scrolling up.
  useLayoutEffect(scroll.settle);

  const observer = useRef<ResizeObserver | null>(null);
  const attach = useCallback(
    (el: HTMLDivElement | null) => {
      element.current = el;
      observer.current?.disconnect();
      if (!el) return;
      scroll.mark();
      observer.current = new ResizeObserver(scroll.settle);
      observer.current.observe(el);
      if (el.firstElementChild) observer.current.observe(el.firstElementChild);
    },
    [scroll],
  );

  /** Leaves room under the last message for whatever stands above the message box. */
  const dockObserver = useRef<ResizeObserver | null>(null);
  const attachDock = useCallback(
    (el: HTMLDivElement | null) => {
      dockObserver.current?.disconnect();
      const dock = el?.firstElementChild;
      if (!dock) return;
      dockObserver.current = new ResizeObserver(() => {
        element.current?.style.setProperty("--dock-height", `${(dock as HTMLElement).offsetHeight}px`);
        scroll.settle();
      });
      dockObserver.current.observe(dock);
    },
    [scroll],
  );

  return { ...scroll, away, attach, attachDock };
}

let watcher: IntersectionObserver | null = null;
const waiting = new WeakMap<Element, () => void>();

/** False until the element comes within about two screens of the conversation's visible part, then true for good. */
export function useNearScreen(skip: boolean): [boolean, React.RefObject<HTMLDivElement | null>] {
  const ref = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState(skip);
  useEffect(() => {
    const el = ref.current;
    const root = el?.closest("[data-timeline-scroll]");
    if (near || !el || !root) return;
    if (watcher?.root !== root) {
      watcher?.disconnect();
      watcher = new IntersectionObserver(
        (entries) => {
          for (const entry of entries) if (entry.isIntersecting) waiting.get(entry.target)?.();
        },
        { root, rootMargin: "1600px 0px" },
      );
    }
    const watching = watcher;
    waiting.set(el, () => setNear(true));
    watching.observe(el);
    return () => watching.unobserve(el);
  }, [near]);
  return [near, ref];
}
