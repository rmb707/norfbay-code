import { useLayoutEffect, useRef, useState, type HTMLAttributes, type ReactNode } from "react";

/** How far outside the visible part things are drawn already, in pixels. */
const MARGIN = 800;
/** Safari doesn't hold the page still by itself when something above gets taller. */
const HOLDS_STILL = CSS.supports("overflow-anchor", "auto");

interface Watcher {
  observer: IntersectionObserver;
  tell: Map<Element, (near: boolean) => void>;
}
const watchers = new WeakMap<Element, Watcher>();

export function scrollerOf(el: Element): Element {
  for (let at = el.parentElement; at; at = at.parentElement) {
    if (/auto|scroll/.test(getComputedStyle(at).overflowY)) return at;
  }
  return document.documentElement;
}

/** Tells whether something is near the visible part of what scrolls, now and each time that changes. */
export function watch(el: Element, scroller: Element, tell: (near: boolean) => void): () => void {
  let watcher = watchers.get(scroller);
  if (!watcher) {
    const all: Watcher["tell"] = new Map();
    const observer = new IntersectionObserver((entries) => entries.forEach((entry) => all.get(entry.target)?.(entry.isIntersecting)), {
      root: scroller,
      rootMargin: `${MARGIN}px 0px`,
    });
    watcher = { observer, tell: all };
    watchers.set(scroller, watcher);
  }
  const { observer, tell: all } = watcher;
  all.set(el, tell);
  observer.observe(el);
  return () => {
    all.delete(el);
    observer.unobserve(el);
  };
}

/** A part of a long page that is drawn only while it is near what can be seen. Until then it keeps the place free. */
export function Nearby({ height, as: Tag = "div", children, ...rest }: {
  /** About how tall it will be. */
  height: number;
  as?: "div" | "li";
  children: () => ReactNode;
} & Omit<HTMLAttributes<HTMLElement>, "children"> & { [data: `data-${string}`]: string | number | undefined }) {
  const box = useRef<HTMLElement>(null);
  const scroller = useRef<Element>(null);
  const [near, setNear] = useState(false);
  /** How tall it was when it was last drawn. */
  const [seen, setSeen] = useState({ height: 0, planned: -1 });
  const planned = useRef(height);
  planned.current = height;
  const room = seen.planned === height ? seen.height : height;

  useLayoutEffect(() => {
    const el = box.current!;
    const root = (scroller.current = scrollerOf(el));
    const [here, frame] = [el.getBoundingClientRect(), root.getBoundingClientRect()];
    // Drawn right away when it is in view, so nothing flashes.
    if (here.bottom > frame.top - MARGIN && here.top < frame.bottom + MARGIN) setNear(true);
    return watch(el, root, (isNear) => {
      // Something is being written in it.
      if (!isNear && el.querySelector("textarea")) return;
      if (!isNear) setSeen({ height: el.offsetHeight, planned: planned.current });
      setNear(isNear);
    });
  }, []);

  useLayoutEffect(() => {
    const el = box.current!;
    if (!near || HOLDS_STILL) return;
    const grown = el.offsetHeight - room;
    if (grown && el.getBoundingClientRect().bottom - grown <= scroller.current!.getBoundingClientRect().top) scroller.current!.scrollTop += grown;
  }, [near]);

  return (
    <Tag ref={box as never} style={near ? undefined : { height: room }} {...rest}>
      {near && children()}
    </Tag>
  );
}
