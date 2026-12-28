import { Box, Check, Copy, Download, GripVertical, MapPin, Minus, Plus, RotateCcw, Trash2 } from "lucide-react";
import { useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { api } from "../api";
import { NUMBER } from "../browser/NoteChips";
import { Nearby } from "../changes/Nearby";
import { isOnThisComputer } from "../daemonTransport";
import { useMediaDragOut } from "../files/dragOut";
import { SaveLink } from "../files/FileItems";
import { CommentEditor } from "../review/CommentCard";
import { MAC } from "../shortcuts";
import { FRAME, TOOL } from "../visuals/Visual";
import { AnswerDraft } from "./MarkdownView";
import { addModelPoint, nextNumber, removeModelPoint, useModelPoints, type ModelPoint, type Spot } from "./modelPoints";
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

/** The numbers on the model. The list below it is what people press, so these never get in the way of turning it. */
function Marks({ view, marks }: { view: ModelView; marks: (Spot & { number: number })[] }) {
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => view.follow(() => {
    marks.forEach((mark, at) => {
      const { x, y, away, behind } = view.project(mark);
      const { style } = box.current!.children[at] as HTMLElement;
      style.transform = `translate(${x}px, ${y}px) translate(-50%, -50%)`;
      style.opacity = behind ? "0" : away ? "0.35" : "1";
    });
  }), [view, marks]);
  return (
    <div ref={box} aria-hidden className="pointer-events-none absolute inset-0 overflow-hidden">
      {marks.map(({ number }, at) => <span key={at} data-model-mark={number} className={`${NUMBER} absolute top-0 left-0 shadow-md ring-2 ring-white/90`}>{number}</span>)}
    </div>
  );
}

const MIDDLE = { x: 0.5, y: 0.5 };
const AIM_STEPS: Record<string, [number, number]> = { ArrowLeft: [-0.04, 0], ArrowRight: [0.04, 0], ArrowUp: [0, -0.04], ArrowDown: [0, 0.04] };
const inside = (value: number) => Math.min(1, Math.max(0, value));

function Viewer({ name, path, src, onOpen }: Props) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [view, setView] = useState<ModelView>();
  const [problem, setProblem] = useState("");
  const [attempt, setAttempt] = useState(0);
  const draft = useContext(AnswerDraft);
  const points = useModelPoints(draft, path);
  const [placing, setPlacing] = useState(false);
  const [spot, setSpot] = useState<Spot | null>(null);
  /** Where Enter places a point, for people without a mouse. */
  const [aim, setAim] = useState(MIDDLE);
  const [said, setSaid] = useState("");
  const pressed = useRef(MIDDLE);
  const editor = useRef<HTMLDivElement>(null);
  const [copied, setCopied] = useState(false);
  const copyTimer = useRef<number | null>(null);
  const number = spot && draft !== null ? nextNumber(draft, path, points) : 0;
  const format = path.slice(path.lastIndexOf(".") + 1).toLowerCase();
  const basename = path.split(/[/\\]/).pop() || name;
  const modelDrag = useMediaDragOut({ path, enabled: Boolean(path) });
  const here = isOnThisComputer();

  useEffect(() => {
    return () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    };
  }, []);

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

  // The message box lies over the end of the conversation.
  useEffect(() => {
    if (spot) editor.current!.scrollIntoView({ block: "nearest" });
  }, [spot]);

  const startPlacing = () => {
    setPlacing(true);
    setAim(MIDDLE);
    setSaid("");
    canvas.current!.focus({ preventScroll: true });
  };
  const stopPlacing = () => {
    setPlacing(false);
    setSpot(null);
    setSaid("");
  };
  const place = (across: number, down: number) => {
    const found = view!.pick(across, down);
    if (found) setSpot(found);
    setSaid(found ? "" : "There is nothing of the model there. Choose a point on it.");
  };
  const goTo = (point: ModelPoint) => {
    stopPlacing();
    view!.lookFrom(point.eye);
    setSaid(`Showing point ${point.number}`);
  };
  const isHere = (point: ModelPoint) => point.revision === view?.revision;
  const marks = [...points.filter(isHere), ...(spot ? [{ ...spot, number }] : [])];

  const copyFile = () => {
    void api.copyFile(path).then(() => {
      setCopied(true);
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(false), 2000);
    }).catch(() => {});
  };

  return (
    <div>
      <div className="flex flex-wrap items-center gap-0.5 border-b border-[var(--border)] px-2 py-1.5">
        <div
          {...modelDrag.dragProps}
          data-drag-file={path}
          data-dragging={modelDrag.dragging ? "true" : undefined}
          title="Drag into Discord, Mail, a post, or Finder"
          className={`flex min-w-0 flex-1 cursor-grab items-center gap-1 rounded-md px-1 py-0.5 transition active:cursor-grabbing ${
            modelDrag.dragging ? "bg-[var(--accent-soft)] text-[var(--accent)]" : "hover:bg-[var(--surface-hover)]"
          }`}
        >
          <GripVertical aria-hidden className="size-3.5 shrink-0 text-[var(--fg-subtle)]" />
          <Box aria-hidden className="size-4 shrink-0 text-[var(--accent)]" />
          <span
            role="button"
            tabIndex={0}
            onClick={() => {
              if (!modelDrag.wasDragged()) onOpen();
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                onOpen();
              }
            }}
            title={`Open ${path}`}
            className="mx-0.5 min-w-0 flex-1 truncate text-start text-[13px] font-medium hover:underline"
          >
            {name}
          </span>
        </div>
        <span className="mr-1 hidden text-[10px] font-medium text-[var(--fg-muted)] uppercase sm:inline">{format}</span>
        {here && MAC ? (
          <button type="button" data-media-copy="true" className={TOOL} aria-label="Copy file" title={copied ? "Copied" : "Copy file"} onClick={copyFile}>
            {copied ? <Check className="size-3.5 text-[var(--success)]" /> : <Copy className="size-3.5" />}
          </button>
        ) : (
          <SaveLink path={path} name={basename} data-media-save="true" className={TOOL} aria-label="Save file" title="Save file">
            <Download className="size-3.5" />
          </SaveLink>
        )}
        {view && <>
          {draft !== null && (
            <button type="button" className={`${TOOL} aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]`} aria-label="Comment on a point" title="Comment on a point" aria-pressed={placing} onClick={placing ? stopPlacing : startPlacing}><MapPin className="size-3.5" /></button>
          )}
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
          aria-label={`${name}. 3D model. Arrow keys rotate, plus and minus zoom, Home resets.${placing ? " Enter places a point at the cross, Shift and the arrow keys move it." : ""}`}
          className={`peer block size-full ${placing ? "cursor-crosshair" : "cursor-grab"} focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[var(--accent)] active:cursor-grabbing`}
          onPointerDown={(e) => {
            if (e.isPrimary) pressed.current = { x: e.clientX, y: e.clientY };
            setSaid("");
          }}
          onClick={(e) => {
            // Turning the model ends in a click as well.
            if (!placing || Math.hypot(e.clientX - pressed.current.x, e.clientY - pressed.current.y) > 5) return;
            const { left, top, width, height } = e.currentTarget.getBoundingClientRect();
            place((e.clientX - left) / width, (e.clientY - top) / height);
          }}
          onKeyDown={(e) => {
            if (!view || e.altKey || e.ctrlKey || e.metaKey) return;
            const step = e.shiftKey && AIM_STEPS[e.key];
            if (placing && (step || e.key === "Enter" || e.key === "Escape")) {
              e.preventDefault();
              e.stopPropagation();
              if (step) setAim({ x: inside(aim.x + step[0]), y: inside(aim.y + step[1]) });
              else if (e.key === "Enter") place(aim.x, aim.y);
              else stopPlacing();
              return;
            }
            const action = view.keys[e.key];
            if (!Object.hasOwn(view.keys, e.key)) return;
            e.preventDefault();
            e.stopPropagation();
            action();
          }}
        />
        {placing && <Plus aria-hidden data-model-aim="true" style={{ left: `${aim.x * 100}%`, top: `${aim.y * 100}%` }} className="pointer-events-none absolute hidden size-6 -translate-1/2 text-[var(--accent)] peer-focus-visible:block" />}
        {view && <Marks view={view} marks={marks} />}
        {view ? (
          <span role="status" className="pointer-events-none absolute inset-x-0 bottom-2 px-3 text-center text-[11px] text-[var(--fg-muted)]">
            {said || (placing ? "Choose a point on the model · Drag to rotate" : "Drag to rotate · Pinch or use + / − to zoom")}
          </span>
        ) : (
          <div role="status" className="absolute inset-0 flex flex-col items-center justify-center gap-2 px-5 text-center text-xs text-[var(--fg-muted)]">
            {problem || "Loading model…"}
            {problem && <button className={TOOL} type="button" onClick={() => setAttempt(attempt + 1)}>Try again</button>}
          </div>
        )}
      </div>
      {view && draft !== null && spot && (
        <div ref={editor} data-model-note="true" className="scroll-mb-[calc(var(--dock-height,0px)+8px)] border-t border-[var(--border)] px-3 pt-2 pb-3 text-[12px]">
          <span className="font-medium">Point {number}</span>
          <CommentEditor
            label={`Comment on point ${number}`}
            initial=""
            action="Add to message"
            onCancel={() => {
              stopPlacing();
              canvas.current!.focus({ preventScroll: true });
            }}
            onSave={(note) => {
              addModelPoint(draft, { ...spot, path, revision: view.revision, number, note });
              stopPlacing();
              setSaid(`Point ${number} is in your message`);
            }}
          />
        </div>
      )}
      {view && draft !== null && points.length > 0 && (
        <ul aria-label={`Points on ${name}`} className="max-h-44 overflow-y-auto border-t border-[var(--border)] p-1.5 text-[12px]">
          {points.map((point) => (
            <li key={point.id} data-model-point={point.number} className="flex items-center gap-1">
              <button
                type="button"
                disabled={!isHere(point)}
                onClick={() => goTo(point)}
                className="flex min-w-0 flex-1 items-center gap-2 rounded-lg px-1.5 py-1 text-start enabled:hover:bg-[var(--surface-hover)] touch:min-h-11"
              >
                <span className={`${NUMBER} shrink-0 ${isHere(point) ? "" : "opacity-50"}`}>{point.number}</span>
                <span className="min-w-0 flex-1 leading-snug">
                  <span dir="auto" className="block truncate">{point.note}</span>
                  {!isHere(point) && <span className="block text-[11px] text-[var(--fg-muted)]">The file has changed since, so this point can’t be shown.</span>}
                </span>
              </button>
              <button type="button" className={TOOL} aria-label={`Remove point ${point.number}`} title="Remove point. Your message stays as it is." onClick={() => removeModelPoint(draft, point.id)}><Trash2 className="size-3.5" /></button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
