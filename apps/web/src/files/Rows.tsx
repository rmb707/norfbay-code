import { useEffect, useRef, useState, type ReactNode } from "react";

/** A long list that only draws what is on screen. Every row has the same height. */
export function Rows({ count, height, header, label, table, children }: {
  count: number;
  height: number;
  /** Stays in view while the rows scroll. */
  header?: ReactNode;
  label: string;
  /** The rows are those of a table. */
  table?: boolean;
  children: (index: number) => ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [shown, setShown] = useState({ from: 0, to: 60 });
  useEffect(() => {
    const el = ref.current!;
    const update = () => {
      const from = Math.max(0, Math.floor(el.scrollTop / height) - 20);
      const to = Math.ceil((el.scrollTop + el.clientHeight) / height) + 20;
      setShown((old) => (old.from === from && old.to === to ? old : { from, to }));
    };
    update();
    el.addEventListener("scroll", update, { passive: true });
    const watch = new ResizeObserver(update);
    watch.observe(el);
    return () => {
      el.removeEventListener("scroll", update);
      watch.disconnect();
    };
  }, [height]);
  const to = Math.min(count, shown.to);
  const from = Math.min(shown.from, to);
  return (
    <div ref={ref} role="region" aria-label={label} tabIndex={0} className="h-full min-h-0 overflow-auto focus-visible:outline-none">
      <div role={table ? "table" : undefined} aria-label={table ? label : undefined} aria-rowcount={table ? count + 1 : undefined} className="min-w-fit">
        {header && <div className="sticky top-0 z-10">{header}</div>}
        <div style={{ height: from * height }} />
        {Array.from({ length: to - from }, (_, at) => children(from + at))}
        <div style={{ height: (count - to) * height }} />
      </div>
    </div>
  );
}
