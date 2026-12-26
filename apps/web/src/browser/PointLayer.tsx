import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { Trash2 } from "lucide-react";
import { api, errorText } from "../api";
import { CommentEditor } from "../review/CommentCard";
import { newItemId } from "../composer/draftItems";
import type { PageFrame } from "../components/BrowserLiveView";
import { layerIsOpen } from "../escapeLayers";
import { NUMBER } from "./NoteChips";
import { sourceLabel } from "../composer/message";
import { around, PEN, RED, touches, type Line, type Point } from "./drawing";
import { addPageNote, noteTitle, removePageNote, samePage, updatePageNote, usePageNotes, type Area, type Origin, type Pointed, type Spot } from "./pageNotes";

/** What `browser_page.js` answers. */
export type PointNote =
  | { type: "hover"; place: Area | null; name: string }
  | { type: "picked"; id: string; about: Pointed | null }
  | { type: "places"; places: Record<string, Area | null> };

interface Extras {
  picture?: { path: string; preview_url: string };
  origin?: Origin;
}

/** A new note, before it is saved. */
interface Writing {
  id: string;
  about: Pointed;
  /** It is about a drawing, which is on the page already. */
  drawn: boolean;
  origin?: Origin;
  extras: Promise<Extras>;
}

/** What a pointer does on the page. */
type PointTool = "select" | "draw" | "erase";

/** A click that shakes a little is no box and no line. */
const DRAWS = 6;
const EDITOR = { width: 300, height: 176 };

/** How far down a frame has to go, so that the field of a note fits below what it is about. Nothing if it fits above. */
export const roomForNote = (bottom: number, { y }: Area) => (y > EDITOR.height + 8 ? 0 : bottom + EDITOR.height + 16);

/** Shows what a note is about in its picture: with the lines someone drew, or a frame around it. */
async function outlined(jpeg: string, shown: Area, thing: Area, lines: Line[]): Promise<string> {
  const image = await createImageBitmap(new Blob([Uint8Array.from(atob(jpeg), (byte) => byte.charCodeAt(0))]));
  const canvas = Object.assign(document.createElement("canvas"), { width: image.width, height: image.height });
  const scale = image.width / shown.w;
  const pen = canvas.getContext("2d")!;
  pen.drawImage(image, 0, 0);
  pen.strokeStyle = RED;
  pen.lineJoin = pen.lineCap = "round";
  pen.lineWidth = Math.max(2, (lines.length > 0 ? PEN : 2) * scale);
  if (lines.length === 0) pen.strokeRect((thing.x - shown.x - 2) * scale, (thing.y - shown.y - 2) * scale, (thing.w + 4) * scale, (thing.h + 4) * scale);
  for (const line of lines) {
    pen.beginPath();
    for (const { x, y } of line) pen.lineTo((x - shown.x) * scale, (y - shown.y) * scale);
    pen.stroke();
  }
  return canvas.toDataURL("image/jpeg", 0.88);
}

/** Pointing at things on a page and writing notes about them. */
export function usePointing({ draft, url, view, closer, send, onError }: {
  /** The message the notes go out with. */
  draft: string;
  url: string;
  view: { width: number; height: number };
  /** Takes a picture of a place and finds where it was written. A demo in an answer has neither. */
  closer?: (spot: Spot) => ReturnType<typeof api.browserCloser>;
  send: (message: Record<string, unknown>) => void;
  onError?: (message: string) => void;
}) {
  const notes = usePageNotes(draft);
  const [on, setOn] = useState(false);
  const [hover, setHover] = useState<{ place: Area | null; name: string } | null>(null);
  const [places, setPlaces] = useState<Record<string, Area | null>>({});
  const [writing, setWriting] = useState<Writing | null>(null);
  const [opened, setOpened] = useState<string | null>(null);
  const [scrolling, setScrolling] = useState(false);
  const [tool, setTool] = useState<PointTool>("select");
  const [lines, setLines] = useState<Line[]>([]);
  /** What the drawing lies on. Once that is somewhere else, the drawing is on the wrong thing. */
  const underRef = useRef<{ id: string; selector: string; place: Area | null } | null>(null);
  const askedRef = useRef<{ id: string; drawn: boolean; place: (area: Area) => void; extras: Promise<Extras> } | null>(null);
  const here = notes.map((note, at) => ({ note, number: at + 1 })).filter(({ note }) => samePage(note.url, url));
  const old = here.find(({ note }) => note.id === opened);
  /** Where the thing is that the open note is about. */
  const about = writing ? writing.about.place : old ? places[old.note.id] : null;

  const ask = useRef(() => {});
  ask.current = () => {
    const under = lines.length > 0 && underRef.current?.place ? [{ id: underRef.current.id, selector: underRef.current.selector }] : [];
    const asked = [...here.map(({ note }) => ({ id: note.id, selector: note.selector, box: note.shift && { ...note.shift, w: note.place.w, h: note.place.h } })), ...under];
    if (asked.length > 0) send({ type: "places", notes: asked });
  };
  const askTimer = useRef(0);
  /** The page looks different, so things may be somewhere else. */
  const onPicture = () => {
    if (askTimer.current) return;
    askTimer.current = window.setTimeout(() => {
      askTimer.current = 0;
      ask.current();
    }, 120);
  };
  const known = here.map(({ note }) => note.id).join();
  useEffect(() => ask.current(), [known]);
  useEffect(() => () => window.clearTimeout(askTimer.current), []);

  const scrollTimer = useRef(0);
  /** Numbers would lag behind the page, so they come back when it rests. */
  const onScroll = () => {
    setHover(null);
    if (here.length === 0 && lines.length === 0) return;
    setScrolling(true);
    window.clearTimeout(scrollTimer.current);
    scrollTimer.current = window.setTimeout(() => {
      ask.current();
      setScrolling(false);
    }, 220);
  };
  useEffect(() => () => window.clearTimeout(scrollTimer.current), []);

  const stop = () => {
    setOn(false);
    setHover(null);
    setWriting(null);
    setTool("select");
    setLines([]);
  };
  useEffect(() => setLines((all) => (all.length > 0 ? [] : all)), [url]);
  // With nothing left to erase, the next thing is to draw it again.
  useEffect(() => {
    if (tool === "erase" && lines.length === 0) setTool("draw");
  }, [tool, lines]);

  const choose = (next: PointTool) => {
    setHover(null);
    setTool(next);
  };
  const startLine = (point: Point) => {
    if (lines.length === 0) {
      underRef.current = { id: newItemId(), selector: "", place: null };
      send({ type: "pick", id: underRef.current.id, spot: { at: point } });
    }
    setLines((all) => [...all, [point]]);
  };
  const extendLine = (point: Point) => setLines((all) => all.map((line, i) => (i === all.length - 1 ? [...line, point] : line)));
  /** One that goes no further than `least` was only a click. */
  const endLine = (least: number) => setLines((all) => all.filter((line, i) => i < all.length - 1 || line.some(({ x, y }) => Math.hypot(x - line[0].x, y - line[0].y) > least)));
  const erase = (from: Point, to: Point, reach: number) => setLines((all) => all.filter((line) => !touches(line, from, to, reach)));

  const pick = (spot: Spot, drawing: Line[] = []) => {
    const id = newItemId();
    let place: (area: Area) => void = () => {};
    const placed = "box" in spot ? Promise.resolve(spot.box) : new Promise<Area>((resolve) => (place = resolve));
    const look = async (): Promise<Extras> => {
      if (!closer) return {};
      const { picture, shown, ...origin } = await closer(spot);
      setWriting((now) => (now?.id === id ? { ...now, origin } : now));
      const { path, preview_url } = await api.uploadAttachment({ filename: "note.jpg", mime_type: "image/jpeg", data_base64: await outlined(picture, shown, await placed, drawing) });
      return { origin, picture: { path, preview_url } };
    };
    const extras = look();
    extras.catch(() => {}); // Said when the note is saved.
    askedRef.current = { id, drawn: drawing.length > 0, place, extras };
    send({ type: "pick", id, spot });
  };
  const pickDrawing = () => pick({ box: around(lines) }, lines);

  const onNote = (note: PointNote) => {
    if (note.type === "places") {
      setPlaces(note.places);
      const under = underRef.current;
      const now = under ? note.places[under.id] : undefined;
      if (under?.place && now !== undefined && !(now && Math.hypot(now.x - under.place.x, now.y - under.place.y) < 2)) setLines([]);
    } else if (note.type === "hover") setHover(note);
    else if (note.id === underRef.current?.id) {
      if (note.about) underRef.current = { id: note.id, selector: note.about.selector, place: note.about.place };
    } else if (note.id === askedRef.current?.id) {
      const { id, drawn, place, extras } = askedRef.current;
      askedRef.current = null; // One answer for each question.
      if (!note.about) return onError?.("There is nothing at this place");
      place(note.about.place);
      setOpened(null);
      setWriting({ id, drawn, extras, about: note.about });
    }
  };

  const save = (text: string) => {
    if (!writing) return;
    const { id, about, drawn, origin, extras } = writing;
    addPageNote(draft, { ...about, id, note: text, view, origin });
    extras.then((found) => updatePageNote(draft, id, found)).catch((err) => onError?.(`The note has no picture: ${errorText(err)}`));
    setWriting(null);
    if (drawn) setLines([]);
  };

  return { on, start: () => setOn(true), stop, hover, places, writing, here, old, about, scrolling, tool, choose, lines, startLine, extendLine, endLine, erase, pickDrawing, setOpened, setWriting, pick, save, onNote, onPicture, onScroll, send, draft };
}

export type Pointing = ReturnType<typeof usePointing>;

const LAYER = {
  select: "Point at something on the page. Arrow keys go from one thing to the next, Enter chooses, Escape ends.",
  draw: "Draw on the page. Enter writes a note about the drawing, Escape ends.",
  erase: "Go over a line to remove it. Enter writes a note about the drawing, Escape ends.",
};

/** Over the page: what is under the pointer, what is drawn, the numbers of the notes, and the field to write one in. */
export function PointLayer({ frame, pointing, elements }: { frame: Omit<PageFrame, "foot">; pointing: Pointing; elements: Area[] }) {
  const { on, hover, places, writing, here, old, about, tool, lines, send, stop } = pointing;
  const layerRef = useRef<HTMLDivElement>(null);
  const downRef = useRef<Point | null>(null);
  const [drawn, setDrawn] = useState<Area | null>(null);
  const moving = useRef(0);
  const keyed = useRef(-1);

  // The keyboard goes back to where it was when this ends.
  useEffect(() => {
    if (!on) return;
    const before = document.activeElement as HTMLElement | null;
    return () => {
      if (document.activeElement === document.body) before?.focus({ preventScroll: true });
    };
  }, [on]);
  useEffect(() => {
    if (on && !writing) layerRef.current?.focus({ preventScroll: true });
  }, [on, writing, tool]);

  // Also when the keyboard is somewhere else, where Escape would close the window around this or stop the agent.
  const resting = on && !about;
  useEffect(() => {
    if (!resting) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      const target = e.target as HTMLElement;
      const elsewhere = target !== layerRef.current && (target.matches("input, textarea, [contenteditable]") || layerIsOpen(layerRef.current!.closest("[role=dialog]")));
      if (e.key !== "Escape" || elsewhere) return;
      e.preventDefault();
      e.stopPropagation();
      stop();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [resting]);

  const at = (e: { clientX: number; clientY: number }): Point => {
    const box = layerRef.current!.getBoundingClientRect();
    return { x: ((e.clientX - box.left) / box.width) * frame.size.width, y: ((e.clientY - box.top) / box.height) * frame.size.height };
  };
  const boxFrom = (from: Point, to: Point): Area => ({ x: Math.min(from.x, to.x), y: Math.min(from.y, to.y), w: Math.abs(from.x - to.x), h: Math.abs(from.y - to.y) });

  /** A finger is wider than a pointer. */
  const reach = (e: PointerEvent) => (e.pointerType === "touch" ? 14 : 7) / frame.scale;

  const onPointerDown = (e: PointerEvent) => {
    if (e.button !== 0 || (writing && tool !== "select")) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const now = (downRef.current = at(e));
    if (tool === "draw") pointing.startLine(now);
    else if (tool === "erase") pointing.erase(now, now, reach(e));
  };
  const onPointerMove = (e: PointerEvent) => {
    const now = at(e);
    if (tool !== "select") {
      if (!downRef.current) return;
      if (tool === "draw") pointing.extendLine({ x: Math.min(Math.max(now.x, 0), frame.size.width), y: Math.min(Math.max(now.y, 0), frame.size.height) });
      else pointing.erase(downRef.current, now, reach(e));
      downRef.current = now;
      return;
    }
    if (downRef.current) {
      const box = boxFrom(downRef.current, now);
      if (drawn || Math.max(box.w, box.h) * frame.scale > DRAWS) setDrawn(box);
      return;
    }
    cancelAnimationFrame(moving.current);
    moving.current = requestAnimationFrame(() => send({ type: "hover", x: now.x, y: now.y }));
  };
  const onPointerUp = (e: PointerEvent) => {
    const from = downRef.current;
    downRef.current = null;
    if (!from) return;
    if (tool === "draw") pointing.endLine(DRAWS / frame.scale);
    if (tool !== "select") return;
    pointing.pick(drawn ? { box: boxFrom(from, at(e)) } : { at: from });
    setDrawn(null);
  };
  const onKeyDown = (e: KeyboardEvent) => {
    const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
    const middle = ({ x, y, w, h }: Area) => ({ x: x + w / 2, y: y + h / 2 });
    if (tool !== "select") {
      if (e.key !== "Enter" || lines.length === 0) return;
      pointing.pickDrawing();
    } else if (step && elements.length > 0) {
      keyed.current = (keyed.current + step + elements.length) % elements.length;
      send({ type: "hover", ...middle(elements[keyed.current]) });
    } else if (e.key === "Enter" && elements[keyed.current]) pointing.pick({ at: middle(elements[keyed.current]) });
    else return;
    e.preventDefault();
    e.stopPropagation();
  };

  const place = ({ x, y, w, h }: Area) => ({ left: frame.left + x * frame.scale, top: y * frame.scale, width: w * frame.scale, height: h * frame.scale });
  const inView = ({ x, y, w, h }: Area) => x + w > 0 && y + h > 0 && x < frame.size.width && y < frame.size.height;
  const outline = drawn ?? (writing?.drawn ? null : about) ?? (on && tool === "select" ? hover?.place : null);

  /** Beside what it is about: below if there is room, else above, else at the bottom. */
  const editorPlace = (area: Area) => {
    const { left, top, height } = place(area);
    const width = Math.min(EDITOR.width, frame.room.width - 16);
    const x = Math.max(8, Math.min(left, frame.room.width - width - 8));
    if (top + height + EDITOR.height + 8 < frame.room.height) return { left: x, top: top + height + 8, width };
    if (top > EDITOR.height + 8) return { left: x, bottom: frame.room.height - top + 8, width };
    return { left: x, bottom: 8, width };
  };

  const title = writing ? noteTitle(writing.about) : old && noteTitle(old.note);
  const origin = writing?.origin ?? old?.note.origin;
  const endWriting = () => {
    pointing.setWriting(null);
    pointing.setOpened(null);
  };

  return (
    <>
      {on && (
        <div
          ref={layerRef}
          role="application"
          tabIndex={0}
          data-pointing="true"
          aria-label={LAYER[tool]}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={() => {
            downRef.current = null;
            setDrawn(null);
          }}
          onKeyDown={onKeyDown}
          style={{ left: frame.left, width: frame.size.width * frame.scale, height: frame.size.height * frame.scale }}
          className={`absolute top-0 touch-none rounded-[var(--nb-page-corners,8px)] outline-none ring-2 ring-inset ring-[var(--accent)] ${tool === "erase" ? "cursor-cell" : "cursor-crosshair"}`}
        />
      )}
      {lines.length > 0 && (
        <svg
          aria-hidden="true"
          viewBox={`0 0 ${frame.size.width} ${frame.size.height}`}
          style={{ left: frame.left, width: frame.size.width * frame.scale, height: frame.size.height * frame.scale }}
          className={`pointer-events-none absolute top-0 motion-safe:transition-opacity motion-safe:duration-150 ${pointing.scrolling ? "opacity-0" : ""}`}
        >
          {lines.map((line, i) => (
            <polyline key={i} data-drawn-line="true" points={line.map(({ x, y }) => `${x},${y}`).join(" ")} fill="none" stroke={RED} strokeWidth={PEN} strokeLinecap="round" strokeLinejoin="round" vectorEffect="non-scaling-stroke" />
          ))}
        </svg>
      )}
      {outline && inView(outline) && (
        <div style={place(outline)} className="pointer-events-none absolute rounded-[3px] bg-[var(--accent)]/12 outline-2 outline-[var(--accent)]">
          {!about && !drawn && hover?.name && (
            <span className={`absolute left-0 max-w-60 truncate rounded bg-[var(--accent)] px-1.5 py-px font-mono text-[10px] text-[var(--accent-fg)] ${outline.y * frame.scale > 20 ? "bottom-full mb-1" : "top-full mt-1"}`}>{hover.name}</span>
          )}
        </div>
      )}
      <span aria-live="polite" className="sr-only">
        {on && hover?.name}
      </span>
      {here.map(({ note, number }) => {
        const area = places[note.id];
        if (!area || !inView(area)) return null;
        const { left, top } = place(area);
        return (
          <button
            key={note.id}
            type="button"
            data-page-note-number={number}
            aria-label={`Note ${number}: ${note.note}`}
            title={note.note}
            onClick={() => {
              pointing.setWriting(null);
              pointing.setOpened(old?.note.id === note.id ? null : note.id);
            }}
            style={{ left: Math.max(left - 9, 0), top: Math.max(top - 9, 0) }}
            className={`${NUMBER} nb-inline-target absolute shadow-md ring-2 ring-white/90 transition-opacity duration-150 before:absolute before:-inset-2 touch:before:-inset-3.5 ${pointing.scrolling ? "opacity-0" : ""}`}
          >
            {number}
          </button>
        );
      })}
      {about && title && (
        <div data-note-editor="true" style={{ ...editorPlace(about), boxShadow: "var(--shadow-popover)" }} className="nb-pop absolute z-20 scroll-mb-[calc(var(--dock-height,0px)+8px)] rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal)] px-3 pb-3 pt-2 text-[12px] text-[var(--fg)]">
          <div className="flex min-h-7 items-center gap-2">
            {old && <span className={NUMBER}>{old.number}</span>}
            <span className="min-w-0 flex-1 truncate font-medium">{title}</span>
            {old && (
              <button
                type="button"
                aria-label={`Delete note ${old.number}`}
                title="Delete"
                onClick={() => {
                  removePageNote(pointing.draft, old.note.id);
                  endWriting();
                }}
                className="nb-tool-btn"
              >
                <Trash2 className="h-3 w-3" />
              </button>
            )}
          </div>
          {origin?.file && <div className="truncate font-mono text-[10.5px] text-[var(--fg-muted)]">{sourceLabel(origin)}</div>}
          <CommentEditor
            key={writing?.id ?? old?.note.id}
            label={`Note on ${title}`}
            initial={old?.note.note ?? ""}
            action={old ? "Save" : "Add note"}
            onCancel={endWriting}
            onSave={(text) => {
              if (old) updatePageNote(pointing.draft, old.note.id, { note: text });
              else pointing.save(text);
              endWriting();
            }}
          />
        </div>
      )}
    </>
  );
}
