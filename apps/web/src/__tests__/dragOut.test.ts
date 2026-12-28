// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { afterEach, beforeEach, expect, test } from "bun:test";
import { keepKey } from "../key";
import { canNativeDragOut, capturePreviewPng, createMediaDragController, downloadUrlValue, mimeForPath } from "../files/dragOut";

type Listener = (ev: unknown) => void;

let listeners: Map<string, Set<Listener>>;
let origWindow: Record<string, unknown>;
let origDocument: unknown;

function installFakeWindow(overrides: Record<string, unknown> = {}) {
  listeners = new Map();
  const win: Record<string, unknown> = {
    location: new URL("http://127.0.0.1:7337/"),
    setTimeout,
    clearTimeout,
    addEventListener(type: string, fn: Listener) {
      let set = listeners.get(type);
      if (!set) {
        set = new Set();
        listeners.set(type, set);
      }
      set.add(fn);
    },
    removeEventListener(type: string, fn: Listener) {
      listeners.get(type)?.delete(fn);
    },
    dispatchEvent(ev: { type: string }) {
      const set = listeners.get(ev.type);
      if (set) {
        for (const fn of [...set]) fn(ev);
      }
      return true;
    },
    ...overrides,
  };
  (globalThis as Record<string, unknown>).window = win;
  return win;
}

function emitWindow(type: string, payload: Record<string, unknown> = {}) {
  const set = listeners.get(type);
  if (!set) return;
  for (const fn of [...set]) fn({ type, ...payload });
}

beforeEach(() => {
  origWindow = (globalThis as Record<string, unknown>).window as Record<string, unknown>;
  origDocument = (globalThis as Record<string, unknown>).document;
  installFakeWindow();
  keepKey("a".repeat(64));
});

afterEach(() => {
  (globalThis as Record<string, unknown>).window = origWindow;
  (globalThis as Record<string, unknown>).document = origDocument;
});

test("mimeForPath resolves media, 3D, html, document, and generic extensions", () => {
  expect(mimeForPath("/tmp/demo.mp4")).toBe("video/mp4");
  expect(mimeForPath("/tmp/demo.MOV")).toBe("video/quicktime");
  expect(mimeForPath("/tmp/shot.png")).toBe("image/png");
  expect(mimeForPath("/tmp/song.wav")).toBe("audio/wav");
  expect(mimeForPath("/tmp/mesh.glb")).toBe("model/gltf-binary");
  expect(mimeForPath("/tmp/mesh.stl")).toBe("model/stl");
  expect(mimeForPath("/tmp/page.html")).toBe("text/html");
  expect(mimeForPath("/tmp/doc.pdf")).toBe("application/pdf");
  expect(mimeForPath("/tmp/archive.unknownext")).toBe("application/octet-stream");
  expect(mimeForPath("/tmp/Makefile")).toBe("application/octet-stream");
});

test("downloadUrlValue sanitizes colons and special chars and appends keyed download URL", () => {
  const value = downloadUrlValue("/tmp/clip 12:30\nname.mp4");
  const firstColon = value.indexOf(":");
  const secondColon = value.indexOf(":", firstColon + 1);
  expect(value.slice(0, firstColon)).toBe("video/mp4");
  expect(value.slice(firstColon + 1, secondColon)).toBe("clip 1230name.mp4");
  const url = new URL(value.slice(secondColon + 1));
  expect(url.origin).toBe("http://127.0.0.1:7337");
  expect(url.pathname).toBe("/api/fs/raw");
  expect(url.searchParams.get("path")).toBe("/tmp/clip 12:30\nname.mp4");
  expect(url.searchParams.get("download")).toBe("1");
  expect(url.searchParams.get("k")?.length).toBe(32);
});

test("canNativeDragOut requires both Tauri IPC and local loopback daemon", () => {
  expect(canNativeDragOut()).toBe(false);
  installFakeWindow({ __TAURI_INTERNALS__: { invoke: async () => {} } });
  expect(canNativeDragOut()).toBe(true);
  installFakeWindow({
    location: new URL("https://remote.example/"),
    __TAURI_INTERNALS__: { invoke: async () => {} },
  });
  expect(canNativeDragOut()).toBe(false);
});

test("web mode sets only DownloadURL on dragstart and never leaks text/plain or text/uri-list", () => {
  const setCalls: [string, string][] = [];
  let effectAllowed = "";
  let dragging = false;
  const ctrl = createMediaDragController({
    path: "/tmp/demo.mp4",
    onDraggingChange: (v) => (dragging = v),
  });
  let prevented = false;
  ctrl.onDragStart({
    target: null,
    currentTarget: null,
    preventDefault: () => (prevented = true),
    dataTransfer: {
      get effectAllowed() {
        return effectAllowed;
      },
      set effectAllowed(v: string) {
        effectAllowed = v;
      },
      setData(type: string, value: string) {
        setCalls.push([type, value]);
      },
    },
  });
  expect(prevented).toBe(false);
  expect(effectAllowed).toBe("copy");
  expect(dragging).toBe(true);
  expect(setCalls.map(([t]) => t)).toEqual(["DownloadURL"]);
  expect(setCalls[0][1].startsWith("video/mp4:demo.mp4:http://127.0.0.1:7337/api/fs/raw?")).toBe(true);
  ctrl.onDragEnd();
  expect(dragging).toBe(false);
  ctrl.dispose();
});

test("desktop mode triggers start_file_drag after 5px move, suppresses trailing click, and clears on drag-out-end", async () => {
  const invoked: Array<[string, Record<string, unknown>]> = [];
  installFakeWindow({
    __TAURI_INTERNALS__: {
      invoke: async (cmd: string, args: Record<string, unknown>) => {
        invoked.push([cmd, args]);
      },
    },
  });
  let dragging = false;
  const ctrl = createMediaDragController({
    path: "/tmp/shot.png",
    onDraggingChange: (v) => (dragging = v),
  });

  // Small jitter (<5px) preserves normal click without triggering native drag.
  ctrl.onPointerDown({ button: 0, pointerType: "mouse", clientX: 100, clientY: 100, target: null, currentTarget: null });
  emitWindow("pointermove", { clientX: 103, clientY: 102, buttons: 1 });
  emitWindow("pointerup", { clientX: 103, clientY: 102, buttons: 0 });
  expect(invoked).toEqual([]);
  expect(ctrl.wasDragged()).toBe(false);
  expect(dragging).toBe(false);

  // Move >=5px triggers native start_file_drag and suppresses trailing click.
  ctrl.onPointerDown({ button: 0, pointerType: "mouse", clientX: 100, clientY: 100, target: null, currentTarget: null });
  emitWindow("pointermove", { clientX: 108, clientY: 101, buttons: 1 });
  expect(invoked.length).toBe(1);
  expect(invoked[0][0]).toBe("start_file_drag");
  expect(invoked[0][1]).toEqual({ path: "/tmp/shot.png", previewPngBase64: undefined });
  expect(ctrl.wasDragged()).toBe(true);
  expect(dragging).toBe(true);

  // HTML5 dragstart is prevented in desktop mode.
  let prevented = false;
  ctrl.onDragStart({
    target: null,
    currentTarget: null,
    preventDefault: () => (prevented = true),
    dataTransfer: { effectAllowed: "", setData() {} },
  });
  expect(prevented).toBe(true);

  // Native end event clears dragging state.
  emitWindow("nb-native-drag-out-end");
  expect(dragging).toBe(false);
  ctrl.dispose();
});

test("desktop mode surfaces invoke errors and resets dragging state", async () => {
  installFakeWindow({
    __TAURI_INTERNALS__: {
      invoke: async () => {
        throw new Error("That file can't be dragged from here.");
      },
    },
  });
  let dragging = false;
  let caught = "";
  const ctrl = createMediaDragController({
    path: "/Users/test/.ssh/id_rsa",
    onDraggingChange: (v) => (dragging = v),
    onError: (err) => (caught = err instanceof Error ? err.message : String(err)),
  });
  ctrl.onPointerDown({ button: 0, pointerType: "mouse", clientX: 10, clientY: 10, target: null, currentTarget: null });
  emitWindow("pointermove", { clientX: 25, clientY: 10, buttons: 1 });
  await new Promise((r) => setTimeout(r, 10));
  expect(dragging).toBe(false);
  expect(caught).toBe("That file can't be dragged from here.");
  ctrl.dispose();
});

test("desktop mode cancels drag tracking when primary button was released outside the window", () => {
  const invoked: string[] = [];
  installFakeWindow({
    __TAURI_INTERNALS__: {
      invoke: async (cmd: string) => {
        invoked.push(cmd);
      },
    },
  });
  let dragging = false;
  const ctrl = createMediaDragController({
    path: "/tmp/shot.png",
    onDraggingChange: (v) => (dragging = v),
  });
  ctrl.onPointerDown({ button: 0, pointerType: "mouse", clientX: 50, clientY: 50, target: null, currentTarget: null });
  // Mouse was released outside the window, then re-entered with buttons === 0 and moved >=5px.
  emitWindow("pointermove", { clientX: 90, clientY: 50, buttons: 0 });
  // Subsequent moves with buttons === 1 also must not trigger since tracking was stopped.
  emitWindow("pointermove", { clientX: 120, clientY: 50, buttons: 1 });
  expect(invoked).toEqual([]);
  expect(dragging).toBe(false);
  expect(ctrl.wasDragged()).toBe(false);
  ctrl.dispose();
});

test("capturePreviewPng returns base64 for loaded media and undefined when unloaded or oversized", () => {
  expect(capturePreviewPng(null)).toBeUndefined();
  expect(capturePreviewPng({ readyState: 1, videoWidth: 64, videoHeight: 36 } as unknown as HTMLVideoElement)).toBeUndefined();
  expect(capturePreviewPng({ complete: false, naturalWidth: 64, naturalHeight: 64 } as unknown as HTMLImageElement)).toBeUndefined();

  let drawn = false;
  (globalThis as Record<string, unknown>).document = {
    createElement: () => ({
      width: 0,
      height: 0,
      getContext: () => ({
        drawImage: () => {
          drawn = true;
        },
      }),
      toDataURL: () => "data:image/png;base64,iVBORw0KGgo=",
    }),
  };
  const b64 = capturePreviewPng({ complete: true, naturalWidth: 320, naturalHeight: 160 } as unknown as HTMLImageElement);
  expect(drawn).toBe(true);
  expect(b64).toBe("iVBORw0KGgo=");
});
