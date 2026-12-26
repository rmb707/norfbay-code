import { Fragment, useEffect, useRef, useState, type ReactNode } from "react";
import { X } from "lucide-react";
import { buildDeepLink } from "../deepLinks";
import { ResizeHandle } from "./ResizeHandle";
import { Tooltip } from "./Tooltip";

const MIN_PANE_PX = 340;
const SIZES_KEY = "nb-code:split-sizes";

/** Width shares per pane count, so a 2-way and a 3-way split each keep their own. */
type SavedSizes = Record<string, number[]>;

function loadSizes(): SavedSizes {
  try {
    const raw = JSON.parse(localStorage.getItem(SIZES_KEY) || "{}");
    return raw && typeof raw === "object" ? (raw as SavedSizes) : {};
  } catch {
    return {};
  }
}

function sharesFor(saved: SavedSizes, count: number): number[] {
  const shares = saved[count];
  const usable =
    Array.isArray(shares) && shares.length === count && shares.every((n) => Number.isFinite(n) && n > 0);
  return usable ? shares : Array.from({ length: count }, () => 1 / count);
}

/** One extra thread: the app itself in pane mode, in a same-origin frame. */
function ThreadFrame({ threadId, title }: { threadId: string; title: string }) {
  const ref = useRef<HTMLIFrameElement>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    if (!loading) return;
    const timer = window.setInterval(() => {
      if (ref.current?.contentDocument?.documentElement?.dataset.nbReady === "1") setLoading(false);
    }, 120);
    // A pane opened while the daemon was away holds the browser's error page.
    const loadAgain = () => {
      if (ref.current) ref.current.src = buildDeepLink({ threadId, pane: true });
    };
    window.addEventListener("nb-daemon-reconnected", loadAgain);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("nb-daemon-reconnected", loadAgain);
    };
  }, [loading, threadId]);

  return (
    <iframe
      ref={ref}
      data-split-frame={threadId}
      data-nb-loading={loading ? "true" : undefined}
      src={buildDeepLink({ threadId, pane: true })}
      title={title}
      allow="clipboard-write; microphone"
      className="h-full w-full border-0 bg-[var(--bg)]"
    />
  );
}

/**
 * The main thread plus up to three more beside it. `children` keeps its place in
 * the tree whether or not the view is split, so opening a split never resets it.
 */
export function SplitView({
  panes,
  titleFor,
  mainTitle,
  onCloseMain,
  children,
}: {
  panes: string[];
  titleFor: (threadId: string) => string;
  mainTitle: string;
  onCloseMain: () => void;
  children: ReactNode;
}) {
  const rowRef = useRef<HTMLDivElement>(null);
  const [saved, setSaved] = useState<SavedSizes>(loadSizes);
  const count = panes.length + 1;
  const shares = sharesFor(saved, count);
  const split = panes.length > 0;

  const save = (next: number[]) =>
    setSaved((prev) => {
      const all = { ...prev, [count]: next };
      try {
        localStorage.setItem(SIZES_KEY, JSON.stringify(all));
      } catch {
        // Storage disabled: the sizes last until reload.
      }
      return all;
    });

  // Panes that would get too narrow scroll sideways, so the row can be wider than what is seen of it.
  const [seenWidth, setSeenWidth] = useState(0);
  const rowWidth = Math.max(seenWidth, count * MIN_PANE_PX);
  useEffect(() => {
    const row = rowRef.current;
    if (!row || !split) return;
    const observer = new ResizeObserver(() => setSeenWidth(row.clientWidth));
    observer.observe(row);
    return () => observer.disconnect();
  }, [split]);

  /** The least share a pane keeps beside its right neighbour. */
  const paneMin = (left: number) => Math.min((shares[left] + shares[left + 1]) / 2, MIN_PANE_PX / rowWidth);

  /** Moves the line after a pane: what this pane gains, the next one gives. */
  const resize = (left: number, percent: number) => {
    const both = shares[left] + shares[left + 1];
    save(shares.map((share, i) => (i === left ? percent / 100 : i === left + 1 ? both - percent / 100 : share)));
  };

  const paneStyle = (index: number) =>
    split ? { flex: `${shares[index]} 1 0%`, minWidth: MIN_PANE_PX } : { flex: "1 1 0%", minWidth: 0 };

  return (
    <div
      ref={rowRef}
      data-thread-stage={count}
      data-split-view={split ? count : undefined}
      className={`flex min-w-0 flex-1 ${split ? "overflow-x-auto" : ""}`}
    >
      <div style={paneStyle(0)} className="flex min-h-0 flex-col">
        {split && (
          <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-[var(--border)]/70 pr-1.5 pl-3.5">
            <span className="truncate text-[12px] font-medium text-[var(--fg)]">{mainTitle}</span>
            <Tooltip label="Close this pane" side="bottom">
              <button
                type="button"
                data-close-main-pane="true"
                onClick={onCloseMain}
                aria-label={`Close ${mainTitle}`}
                className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
          </div>
        )}
        {children}
      </div>
      {panes.map((threadId, i) => (
        <Fragment key={threadId}>
          <ResizeHandle
            label={`Resize ${titleFor(threadId)}`}
            unit="%"
            unitsPerPixel={100 / rowWidth}
            value={shares[i] * 100}
            min={paneMin(i) * 100}
            max={(shares[i] + shares[i + 1] - paneMin(i)) * 100}
            onChange={(percent) => resize(i, percent)}
            onReset={() => save(Array.from({ length: count }, () => 1 / count))}
          />
          <div style={paneStyle(i + 1)} className="min-h-0">
            <ThreadFrame threadId={threadId} title={titleFor(threadId)} />
          </div>
        </Fragment>
      ))}
    </div>
  );
}
