import { useEffect, useRef, useState } from "react";
import { threadRowAt } from "../composer/useFileDrop";

interface Dropped {
  threadId: string;
  /** Tells the message box of that thread about the drop, as if it had happened there. */
  deliver: () => void;
}

const dropFiles = (files: FileList) => {
  const data = new DataTransfer();
  for (const file of files) data.items.add(file);
  return () => void window.dispatchEvent(new DragEvent("drop", { dataTransfer: data }));
};
const dropPaths = (paths: string[]) => () => void window.dispatchEvent(new CustomEvent("nb-native-file-drop", { detail: { paths } }));

/** Files dropped on a thread in the list open it and are attached to its message. */
export function useDropOnThread({ chosen, loaded, onOpen }: {
  /** The thread that is chosen, and the one the message box belongs to by now. */
  chosen: string | null;
  loaded: string | null;
  onOpen: (threadId: string) => void;
}) {
  const [dropped, setDropped] = useState<Dropped | null>(null);
  const open = useRef(onOpen);
  open.current = onOpen;

  useEffect(() => {
    if (!dropped) return;
    if (loaded === dropped.threadId) dropped.deliver();
    if (loaded === dropped.threadId || chosen !== dropped.threadId) setDropped(null);
  }, [dropped, chosen, loaded]);

  useEffect(() => {
    let marked: HTMLElement | null = null;
    const mark = (row: HTMLElement | null) => {
      if (row === marked) return;
      delete marked?.dataset.dropTarget;
      marked = row;
      if (row) row.dataset.dropTarget = "true";
    };
    const take = (e: Event, row: HTMLElement | null, deliver: () => void) => {
      mark(null);
      if (!row) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      open.current(row.dataset.threadId!);
      setDropped({ threadId: row.dataset.threadId!, deliver });
    };
    const onOver = (e: DragEvent) => mark(e.dataTransfer?.types.includes("Files") ? threadRowAt(e) : null);
    const onLeave = (e: DragEvent) => {
      if (!e.relatedTarget) mark(null);
    };
    const onDrop = (e: DragEvent) => {
      if (e.dataTransfer?.files.length) take(e, threadRowAt(e), dropFiles(e.dataTransfer.files));
    };
    const onNativeDrag = (e: Event) => mark(threadRowAt(e));
    const onNativeDrop = (e: Event) => take(e, threadRowAt(e), dropPaths((e as CustomEvent<{ paths: string[] }>).detail.paths));

    // Before the message box hears of it, which takes files dropped anywhere else.
    window.addEventListener("dragover", onOver, true);
    window.addEventListener("dragleave", onLeave, true);
    window.addEventListener("drop", onDrop, true);
    window.addEventListener("nb-native-drag-state", onNativeDrag, true);
    window.addEventListener("nb-native-file-drop", onNativeDrop, true);
    return () => {
      mark(null);
      window.removeEventListener("dragover", onOver, true);
      window.removeEventListener("dragleave", onLeave, true);
      window.removeEventListener("drop", onDrop, true);
      window.removeEventListener("nb-native-drag-state", onNativeDrag, true);
      window.removeEventListener("nb-native-file-drop", onNativeDrop, true);
    };
  }, []);
}
