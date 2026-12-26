import { useEffect, useRef, useState } from "react";

const dialogOpen = () => Boolean(document.querySelector("[role='dialog']"));

/** True when the keyboard belongs to something other than the message box. */
export function typingElsewhere(target: EventTarget | null, box: HTMLElement | null): boolean {
  const el = target as HTMLElement | null;
  if (!el || el === box || !(el instanceof Element)) return false;
  return (
    /^(?:INPUT|TEXTAREA|SELECT)$/.test(el.tagName) ||
    el.isContentEditable ||
    Boolean(el.closest("[role='dialog'], .xterm, [data-thread-find-bar='true'], [data-command-palette='true']"))
  );
}

export function filesIn(data: DataTransfer | null | undefined): File[] {
  return Array.from(data?.items ?? [])
    .filter((item) => item.kind === "file")
    .map((item) => item.getAsFile())
    .filter((file): file is File => file !== null);
}

/** The thread in the list under a drag. The desktop app names the point itself, in points of the window. */
export function threadRowAt(e: Event): HTMLElement | null {
  const { x, y } = (e as CustomEvent<{ x?: number; y?: number } | null>).detail ?? {};
  const zoom = window.__nbNativeZoom ?? 1;
  const under = x !== undefined && y !== undefined ? document.elementFromPoint(x / zoom, y / zoom) : e.target;
  return under instanceof Element ? under.closest<HTMLElement>("nav [data-thread-id]") : null;
}

/** Files dropped anywhere in the window. Returns how many are being dragged over it, or 0. */
export function useFileDrop(attachFiles: (files: File[]) => void, attachPaths: (paths: string[]) => void, onFolder: () => void): number {
  const [dragging, setDragging] = useState(0);
  const depth = useRef(0);
  const folder = useRef(onFolder);
  folder.current = onFolder;

  useEffect(() => {
    const carriesFiles = (e: DragEvent) => Boolean(e.dataTransfer?.types.includes("Files")) && !dialogOpen();
    const stop = () => {
      depth.current = 0;
      setDragging(0);
    };

    // The desktop app reports Finder drags itself, with real paths.
    const onNativeDrag = (e: Event) => {
      const { active, count } = (e as CustomEvent<{ active?: boolean; count?: number }>).detail ?? {};
      setDragging((before) => (active && !dialogOpen() && !threadRowAt(e) ? count || before || 1 : 0));
    };
    const onNativeDrop = (e: Event) => {
      stop();
      const paths = (e as CustomEvent<{ paths?: string[] }>).detail?.paths ?? [];
      if (paths.length > 0 && !dialogOpen()) attachPaths(paths);
    };

    const onEnter = (e: DragEvent) => {
      if (!carriesFiles(e)) return;
      e.preventDefault();
      depth.current += 1;
      setDragging(threadRowAt(e) ? 0 : e.dataTransfer?.items.length || 1);
    };
    const onOver = (e: DragEvent) => {
      if (!carriesFiles(e)) return;
      e.preventDefault();
      e.dataTransfer!.dropEffect = "copy";
    };
    const onLeave = (e: DragEvent) => {
      if (!carriesFiles(e)) return;
      depth.current -= 1;
      if (depth.current <= 0) stop();
    };
    const onDrop = (e: DragEvent) => {
      if (!carriesFiles(e)) return stop();
      stop();
      e.preventDefault();
      const dropped = Array.from(e.dataTransfer?.items ?? []).filter((item) => item.kind === "file");
      // A folder looks like a file that can't be read.
      const files = dropped.filter((item) => !item.webkitGetAsEntry()?.isDirectory).map((item) => item.getAsFile());
      if (files.length < dropped.length) folder.current();
      if (files.length > 0) attachFiles(files.filter((file) => file !== null));
    };

    window.addEventListener("nb-native-drag-state", onNativeDrag);
    window.addEventListener("nb-native-file-drop", onNativeDrop);
    window.addEventListener("dragenter", onEnter);
    window.addEventListener("dragover", onOver);
    window.addEventListener("dragleave", onLeave);
    window.addEventListener("drop", onDrop);
    return () => {
      window.removeEventListener("nb-native-drag-state", onNativeDrag);
      window.removeEventListener("nb-native-file-drop", onNativeDrop);
      window.removeEventListener("dragenter", onEnter);
      window.removeEventListener("dragover", onOver);
      window.removeEventListener("dragleave", onLeave);
      window.removeEventListener("drop", onDrop);
    };
  }, [attachFiles, attachPaths]);

  return dragging;
}
