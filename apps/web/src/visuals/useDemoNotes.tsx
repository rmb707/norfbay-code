import { useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { demoUrl } from "../browser/demoUrl";
import { PointLayer, roomForNote, usePointing } from "../browser/PointLayer";
import type { Area } from "../browser/pageNotes";
import { readAnswer } from "./demoAnswers";

/**
 * Notes on a demo in an answer, made where it stands: `over` goes over the frame that `stage` holds. A demo that is as
 * high as what it shows has a `height`; one that fills the stage has none.
 */
export function useDemoNotes({ stage, frame, draft, name, source, scale = 1, height }: {
  stage: RefObject<HTMLElement | null>;
  frame: RefObject<HTMLIFrameElement | null>;
  /** The message the notes go out with. Without one, nobody can make any. */
  draft: string | null;
  name: string;
  source: string;
  scale?: number;
  height?: number;
}) {
  const [room, setRoom] = useState({ width: 0, height: 0 });
  const [things, setThings] = useState<Area[]>([]);
  const rolls = useRef(false);
  const title = name.replace(/\s+/g, " ");
  const url = useMemo(() => demoUrl(source), [source]);
  const size = { width: room.width / scale, height: (height ?? room.height) / scale };
  /** The frame whose page can answer. Before that, it takes the first message for the demo itself. */
  const answers = useRef<HTMLIFrameElement | null>(null);
  const send = (nbDemo: Record<string, unknown>) => {
    if (answers.current && answers.current === frame.current) answers.current.contentWindow?.postMessage({ nbDemo }, "*");
  };
  const pointing = usePointing({ draft: draft ?? "", url, view: { width: Math.round(size.width), height: Math.round(size.height) }, send });
  const { on, about } = pointing;

  const latest = useRef({ on, pointing, title, url });
  latest.current = { on, pointing, title, url };
  // Also while no notes can be made: the demo of an answer that is still written speaks before they can.
  useEffect(() => {
    const watch = new ResizeObserver(([{ contentRect }]) => setRoom({ width: contentRect.width, height: contentRect.height }));
    watch.observe(stage.current!);
    const hear = (e: MessageEvent) => {
      if (!frame.current || e.source !== frame.current.contentWindow) return;
      const { on, pointing, title, url } = latest.current;
      const said = readAnswer(e.data, { title, url });
      if (said) answers.current = frame.current;
      if (said?.type === "moved") {
        pointing.onPicture();
        if (on) send({ type: "things" });
      } else if (said?.type === "scrolled") pointing.onScroll();
      else if (said?.type === "things") setThings(said.things);
      else if (said) {
        if (said.type === "hover") rolls.current = said.rolls;
        pointing.onNote(said);
      }
    };
    window.addEventListener("message", hear);
    return () => {
      watch.disconnect();
      window.removeEventListener("message", hear);
    };
  }, []);

  useEffect(() => {
    if (!on) return;
    send({ type: "things" });
    // The frame doesn't feel the wheel under the layer. What can't scroll in it leaves that to the conversation.
    const el = stage.current!;
    const onWheel = (e: WheelEvent) => {
      if (!rolls.current || e.ctrlKey || e.metaKey || (e.target as HTMLElement).closest("[data-note-editor]")) return;
      e.preventDefault();
      const box = frame.current!.getBoundingClientRect();
      const page = frame.current!.clientWidth / box.width;
      const unit = (e.deltaMode === WheelEvent.DOM_DELTA_LINE ? 24 : 1) * page;
      send({ type: "wheel", x: (e.clientX - box.left) * page, y: (e.clientY - box.top) * page, dx: e.deltaX * unit, dy: e.deltaY * unit });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [on]);

  // The message box lies over the end of the conversation, and over a field that only just got its place there.
  const writes = Boolean(about);
  useEffect(() => {
    if (writes) stage.current!.querySelector("[data-note-editor]")?.scrollIntoView({ block: "nearest" });
  }, [writes]);

  /** A low demo gets room below it for the field of a note. */
  const tall = height === undefined ? room.height : Math.max(height, about ? roomForNote(Math.min(about.y + about.h, height), about) : 0);
  const over = draft !== null && room.width > 0 && <PointLayer frame={{ left: 0, scale, size, room: { width: room.width, height: tall } }} pointing={pointing} elements={things} />;
  return { pointing, over, tall };
}
