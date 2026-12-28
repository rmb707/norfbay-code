import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent, type PointerEvent } from "react";
import { isOnThisComputer } from "../daemonTransport";
import { keyed } from "../key";

const DRAG_THRESHOLD_PX = 5;
const MAX_PREVIEW_DIM = 160;
const MAX_PREVIEW_BYTES = 200 * 1024;
const INTERACTIVE_SELECTOR = "button, a, input, textarea, select, video, audio";

const MIME_BY_EXT: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  webp: "image/webp",
  gif: "image/gif",
  svg: "image/svg+xml",
  bmp: "image/bmp",
  ico: "image/x-icon",
  avif: "image/avif",
  heic: "image/heic",
  mp4: "video/mp4",
  m4v: "video/mp4",
  webm: "video/webm",
  mov: "video/quicktime",
  mp3: "audio/mpeg",
  wav: "audio/wav",
  ogg: "audio/ogg",
  opus: "audio/ogg",
  m4a: "audio/mp4",
  aac: "audio/aac",
  flac: "audio/flac",
  glb: "model/gltf-binary",
  gltf: "model/gltf+json",
  obj: "model/obj",
  stl: "model/stl",
  pdf: "application/pdf",
  html: "text/html",
  htm: "text/html",
  json: "application/json",
  csv: "text/csv",
  tsv: "text/tab-separated-values",
  txt: "text/plain",
  md: "text/markdown",
  zip: "application/zip",
};

/** True when NB Code runs in the desktop window against this computer's own daemon. */
export function canNativeDragOut(): boolean {
  return Boolean(window.__TAURI_INTERNALS__?.invoke) && isOnThisComputer();
}

export function mimeForPath(path: string): string {
  const name = path.split(/[/\\]/).pop() ?? "";
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return "application/octet-stream";
  const ext = name.slice(dot + 1).toLowerCase();
  return MIME_BY_EXT[ext] ?? "application/octet-stream";
}

function safeDownloadName(path: string): string {
  const base = path.split(/[/\\]/).pop() ?? "";
  // DownloadURL uses ':' as field delimiter, so strip colons, slashes, and control characters.
  const cleaned = base.replace(/[:/\\\r\n\0-\x1f\x7f]/g, "").trim();
  return cleaned || "file";
}

/** Formats Chromium's `DownloadURL` drag payload (`mime:filename:absoluteUrl`) with a keyed daemon download link. */
export function downloadUrlValue(path: string): string {
  const mime = mimeForPath(path);
  const safeName = safeDownloadName(path);
  const raw = keyed(`/api/fs/raw?path=${encodeURIComponent(path)}&download=1`);
  const absoluteUrl = new URL(raw, window.location.origin).href;
  return `${mime}:${safeName}:${absoluteUrl}`;
}

/** Captures a compact base64 PNG snapshot from a loaded video frame or image element for the native drag ghost. */
export function capturePreviewPng(el: HTMLVideoElement | HTMLImageElement | null): string | undefined {
  if (!el || typeof document === "undefined") return undefined;
  let width = 0;
  let height = 0;
  if ("videoWidth" in el) {
    if (el.readyState < 2 || el.videoWidth <= 0 || el.videoHeight <= 0) return undefined;
    width = el.videoWidth;
    height = el.videoHeight;
  } else {
    if (!el.complete || el.naturalWidth <= 0 || el.naturalHeight <= 0) return undefined;
    width = el.naturalWidth;
    height = el.naturalHeight;
  }

  try {
    const scale = Math.min(1, MAX_PREVIEW_DIM / Math.max(width, height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(width * scale));
    canvas.height = Math.max(1, Math.round(height * scale));
    const ctx = canvas.getContext("2d");
    if (!ctx) return undefined;
    ctx.drawImage(el, 0, 0, canvas.width, canvas.height);
    const dataUrl = canvas.toDataURL("image/png");
    const prefix = "data:image/png;base64,";
    if (!dataUrl.startsWith(prefix)) return undefined;
    const base64 = dataUrl.slice(prefix.length);
    if (!base64 || Math.ceil((base64.length * 3) / 4) > MAX_PREVIEW_BYTES) return undefined;
    return base64;
  } catch {
    return undefined;
  }
}

function isInteractiveDescendant(target: EventTarget | null, currentTarget: EventTarget | null): boolean {
  if (typeof Element === "undefined" || !(target instanceof Element) || !(currentTarget instanceof Element) || target === currentTarget) {
    return false;
  }
  const hit = target.closest(INTERACTIVE_SELECTOR);
  return Boolean(hit && hit !== currentTarget && currentTarget.contains(hit));
}

export interface UseMediaDragOutOptions {
  path: string;
  enabled?: boolean;
  getPreviewEl?: () => HTMLVideoElement | HTMLImageElement | null;
  onError?: (err: unknown) => void;
}

export interface MediaDragOutHandle {
  dragging: boolean;
  /** True immediately after a native pointer drag, so trailing click handlers can ignore it. */
  wasDragged: () => boolean;
  dragProps: {
    draggable: boolean;
    onDragStart: (e: DragEvent) => void;
    onDragEnd: () => void;
    onPointerDown: (e: PointerEvent) => void;
  };
}

export interface MediaDragController {
  onPointerDown: (e: {
    button: number;
    pointerType?: string;
    clientX: number;
    clientY: number;
    target: EventTarget | null;
    currentTarget: EventTarget | null;
  }) => void;
  onDragStart: (e: {
    target: EventTarget | null;
    currentTarget: EventTarget | null;
    preventDefault: () => void;
    dataTransfer: { effectAllowed: string; setData: (type: string, value: string) => void };
  }) => void;
  onDragEnd: () => void;
  wasDragged: () => boolean;
  dispose: () => void;
}

/**
 * Pure event controller backing `useMediaDragOut` so pointer-threshold, desktop IPC, and browser `DownloadURL`
 * behavior can also be verified directly in unit tests.
 */
export function createMediaDragController(options: {
  path: string;
  enabled?: boolean;
  getPreviewEl?: () => HTMLVideoElement | HTMLImageElement | null;
  onDraggingChange?: (dragging: boolean) => void;
  onError?: (err: unknown) => void;
}): MediaDragController {
  const active = Boolean(options.enabled ?? true) && Boolean(options.path);
  let dragged = false;
  let clearDraggedTimer: number | null = null;
  let clearPointer: (() => void) | null = null;
  let clearEnd: (() => void) | null = null;

  const stopPointer = () => {
    clearPointer?.();
    clearPointer = null;
  };
  const stopEnd = () => {
    clearEnd?.();
    clearEnd = null;
  };
  const markDragged = () => {
    dragged = true;
    if (clearDraggedTimer !== null) window.clearTimeout(clearDraggedTimer);
    clearDraggedTimer = window.setTimeout(() => {
      dragged = false;
      clearDraggedTimer = null;
    }, 250);
  };

  return {
    wasDragged: () => dragged,
    dispose: () => {
      stopPointer();
      stopEnd();
      if (clearDraggedTimer !== null) window.clearTimeout(clearDraggedTimer);
      clearDraggedTimer = null;
    },
    onPointerDown: (e) => {
      if (!active || !canNativeDragOut()) return;
      if (e.button !== 0 || e.pointerType === "touch" || e.pointerType === "pen") return;
      if (isInteractiveDescendant(e.target, e.currentTarget)) return;

      stopPointer();
      const startX = e.clientX;
      const startY = e.clientY;
      let started = false;

      const onMove = (ev: globalThis.PointerEvent) => {
        if (started) return;
        if (typeof ev.buttons === "number" && (ev.buttons & 1) === 0) {
          stopPointer();
          return;
        }
        if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < DRAG_THRESHOLD_PX) return;
        started = true;
        stopPointer();
        markDragged();
        options.onDraggingChange?.(true);

        const finish = () => {
          stopEnd();
          options.onDraggingChange?.(false);
        };
        stopEnd();
        window.addEventListener("nb-native-drag-out-end", finish, { once: true });
        clearEnd = () => window.removeEventListener("nb-native-drag-out-end", finish);

        const previewPngBase64 = capturePreviewPng(options.getPreviewEl?.() ?? null);
        const invoke = window.__TAURI_INTERNALS__?.invoke;
        if (!invoke) {
          finish();
          return;
        }
        Promise.resolve(invoke("start_file_drag", { path: options.path, previewPngBase64 })).catch((err) => {
          finish();
          options.onError?.(err);
        });
      };

      const onUp = () => {
        stopPointer();
      };

      window.addEventListener("pointermove", onMove, true);
      window.addEventListener("pointerup", onUp, true);
      window.addEventListener("pointercancel", onUp, true);
      clearPointer = () => {
        window.removeEventListener("pointermove", onMove, true);
        window.removeEventListener("pointerup", onUp, true);
        window.removeEventListener("pointercancel", onUp, true);
      };
    },
    onDragStart: (e) => {
      if (!active) return;
      if (canNativeDragOut()) {
        e.preventDefault();
        return;
      }
      if (isInteractiveDescendant(e.target, e.currentTarget)) return;
      e.dataTransfer.effectAllowed = "copy";
      // Only set DownloadURL so apps like Discord attach the file rather than pasting a localhost URL string.
      e.dataTransfer.setData("DownloadURL", downloadUrlValue(options.path));
      options.onDraggingChange?.(true);
    },
    onDragEnd: () => {
      options.onDraggingChange?.(false);
    },
  };
}

/**
 * Enables dragging a local file out of NB Code into external apps.
 * - Desktop (Tauri): initiates a native OS file drag via `start_file_drag` after a 5px pointer move.
 * - Web browser: populates Chromium's `DownloadURL` only (never `text/plain` or `text/uri-list`).
 */
export function useMediaDragOut({ path, enabled = true, getPreviewEl, onError }: UseMediaDragOutOptions): MediaDragOutHandle {
  const [dragging, setDragging] = useState(false);
  const getPreviewRef = useRef(getPreviewEl);
  const onErrorRef = useRef(onError);
  getPreviewRef.current = getPreviewEl;
  onErrorRef.current = onError;

  const controller = useMemo(
    () =>
      createMediaDragController({
        path,
        enabled,
        getPreviewEl: () => getPreviewRef.current?.() ?? null,
        onDraggingChange: setDragging,
        onError: (err) => onErrorRef.current?.(err),
      }),
    [path, enabled],
  );

  useEffect(() => {
    return () => {
      controller.dispose();
    };
  }, [controller]);

  const native = canNativeDragOut();
  const active = Boolean(enabled && path);

  const wasDragged = useCallback(() => controller.wasDragged(), [controller]);
  const onPointerDown = useCallback((e: PointerEvent) => controller.onPointerDown(e), [controller]);
  const onDragStart = useCallback((e: DragEvent) => controller.onDragStart(e), [controller]);
  const onDragEnd = useCallback(() => controller.onDragEnd(), [controller]);

  return {
    dragging,
    wasDragged,
    dragProps: {
      draggable: active && !native,
      onDragStart,
      onDragEnd,
      onPointerDown,
    },
  };
}
