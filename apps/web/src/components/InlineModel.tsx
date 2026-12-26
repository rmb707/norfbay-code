import { Box, Minus, Plus, RotateCcw } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Nearby } from "../changes/Nearby";
import { FRAME, TOOL } from "../visuals/Visual";
import type { ModelView } from "./modelScene";

export const MODEL_EXT_RE = /\.(glb|gltf|obj|stl)$/i;

type Props = { name: string; path: string; src: string; onOpen: () => void };

export function InlineModel(props: Props) {
  return (
    <Nearby height={380} className={FRAME} data-inline-model="true" data-file-link={props.path}>
      {() => <Viewer {...props} />}
    </Nearby>
  );
}

function Viewer({ name, path, src, onOpen }: Props) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [view, setView] = useState<ModelView>();
  const [problem, setProblem] = useState("");
  const [attempt, setAttempt] = useState(0);
  const format = path.slice(path.lastIndexOf(".") + 1).toLowerCase();

  useEffect(() => {
    const el = canvas.current!;
    const controller = new AbortController();
    const { signal } = controller;
    let current: ModelView | undefined;
    setProblem("");
    setView(undefined);
    import("./modelScene").then(async ({ openModel }) => {
      const model = await openModel(el, src, format, signal);
      if (signal.aborted) model.dispose();
      else {
        current = model;
        setView(model);
      }
    }).catch((error) => {
      if (!signal.aborted) setProblem(error instanceof Error && error.name === "ModelError" ? error.message : "Couldn’t display this model.");
    });
    return () => {
      controller.abort();
      current?.dispose();
    };
  }, [src, format, attempt]);

  return (
    <div>
      <div className="flex items-center gap-1 border-b border-[var(--border)] px-3 py-1.5">
        <Box aria-hidden className="size-4 shrink-0 text-[var(--accent)]" />
        <button type="button" onClick={onOpen} title={`Open ${path}`} className="mx-1 min-w-0 flex-1 truncate text-start text-[13px] font-medium hover:underline">{name}</button>
        <span className="mr-1 text-[10px] font-medium text-[var(--fg-muted)] uppercase">{format}</span>
        {view && <>
          <button type="button" className={TOOL} aria-label="Zoom out" title="Zoom out" onClick={() => view.zoomOut()}><Minus className="size-4" /></button>
          <button type="button" className={TOOL} aria-label="Zoom in" title="Zoom in" onClick={() => view.zoomIn()}><Plus className="size-4" /></button>
          <button type="button" className={TOOL} aria-label="Reset view" title="Reset view" onClick={() => view.reset()}><RotateCcw className="size-3.5" /></button>
        </>}
      </div>
      <div className="relative h-[clamp(230px,40vh,420px)] bg-[radial-gradient(ellipse_at_center,var(--surface-elevated),var(--surface))]">
        <canvas
          key={attempt}
          ref={canvas}
          tabIndex={view ? 0 : -1}
          aria-label={`${name}. 3D model. Arrow keys rotate, plus and minus zoom, Home resets.`}
          className="block size-full cursor-grab focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[var(--accent)] active:cursor-grabbing"
          onKeyDown={(e) => {
            if (!view || e.altKey || e.ctrlKey || e.metaKey) return;
            const action = view.keys[e.key];
            if (!Object.hasOwn(view.keys, e.key)) return;
            e.preventDefault();
            e.stopPropagation();
            action();
          }}
        />
        {view ? (
          <span className="pointer-events-none absolute inset-x-0 bottom-2 text-center text-[11px] text-[var(--fg-muted)]">Drag to rotate · Pinch or use + / − to zoom</span>
        ) : (
          <div role="status" className="absolute inset-0 flex flex-col items-center justify-center gap-2 px-5 text-center text-xs text-[var(--fg-muted)]">
            {problem || "Loading model…"}
            {problem && <button className={TOOL} type="button" onClick={() => setAttempt(attempt + 1)}>Try again</button>}
          </div>
        )}
      </div>
    </div>
  );
}
