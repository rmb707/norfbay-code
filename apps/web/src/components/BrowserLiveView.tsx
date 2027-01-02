import { useEffect, useImperativeHandle, useRef, useState, type KeyboardEvent, type MouseEvent, type PointerEvent, type ReactNode, type Ref } from "react";
import { Volume2, VolumeX } from "lucide-react";
import { errorText } from "../api";
import { ControlPill, type PageControl } from "../browser/ControlPill";
import { LiveAudioPlayer } from "../browser/liveAudio";
import type { RecordingNow } from "../browser/RecordingBar";
import { see, seenOf } from "../browser/pageMemory";
import type { PageSpot } from "../browser/PageContextMenu";
import type { PointNote } from "../browser/PointLayer";
import { MAC } from "../keyboard/keys";
import { openSocket } from "../key";
import type { Download } from "../types";

/** What the daemon says about the page next to its pictures (`browser_live.rs`). */
export type PageNote =
  | { type: "address"; url: string }
  | { type: "loading"; loading: boolean }
  /** The page or its browser is no longer there. */
  | { type: "gone"; message: string }
  /** Nothing of the page moves until it is loaded again. */
  | { type: "crashed"; crashed: boolean }
  /** How many different errors the page has by now. */
  | { type: "problems"; count: number }
  | { type: "downloads"; files: Download[] }
  | { type: "found"; at: number; count: number }
  /** A click made the page ask for files. */
  | { type: "files_wanted"; several: boolean }
  | { type: "failed"; message: string }
  | { type: "recording"; now: RecordingNow | null }
  | PointNote;

interface PageQuestion {
  kind: "alert" | "confirm" | "prompt" | "beforeunload";
  message: string;
  text: string;
}

/** A dropdown of the page and where it is, in the page's own pixels. */
interface PageChoices {
  x: number;
  y: number;
  left: number;
  bottom: number;
  width: number;
  selected: number;
  options: Array<{ label: string; disabled: boolean }>;
}

type Note =
  | PageNote
  | { type: "size"; width: number; height: number }
  | ({ type: "question" } & PageQuestion)
  | { type: "answered" }
  | ({ type: "control" } & PageControl)
  /** Whether the person has to say if the page is loaded again before they type a password, or before the page sends anything. */
  | { type: "load_again"; asks: boolean; closed: boolean }
  | { type: "copied"; text: string }
  | { type: "link"; url: string | null }
  /** What the pointer is over: its look, where a click leads, and whether the text one types there can be bold. */
  | { type: "pointer"; cursor: string; link: string; formats: boolean }
  | ({ type: "menu" } & PageSpot)
  | ({ type: "choices" } & PageChoices)
  | { type: "audio"; data: string; sampleRate: number; channels: number; timestamp: number };

/** Where the page is in the room it has, for what is drawn over it. */
export interface PageFrame {
  left: number;
  /** Screen pixels for one of the page's own. */
  scale: number;
  size: { width: number; height: number };
  room: { width: number; height: number };
  /** What the pill about who has the page takes of it at the bottom. */
  foot: number;
}

export interface LiveViewHandle {
  /** Presses the left button once at a place on the page. */
  click: (x: number, y: number) => void;
  /** Sends the keys typed from now on to the page. Opens the keyboard on a phone. */
  focus: () => void;
  /** Copies what is selected on the page. */
  copy: (cut: boolean) => void;
  selectAll: () => void;
  /** One of the inputs in `browser_live.rs`. */
  send: (message: Record<string, unknown>) => void;
}

/** What was typed goes after this space, so deleting on a phone's keyboard still has something to delete. */
const SENTINEL = " ";
/** What lands somewhere on the page. */
const ON_PAGE = new Set(["mouse", "wheel", "key", "text", "link", "menu", "choices", "choose"]);
const TYPES = new Set(["key", "text"]);
/** Whoever types on hesitates less than this between two keys. */
const PAUSE = 1000;
const PAGE_CHANGERS = new Set(["wheel", "key", "text", "answer", "choose"]);
const BUTTONS = ["left", "middle", "right"];
/** Shortcuts with Ctrl or Cmd that belong to the page. The others stay with NB Code. */
const PAGE_SHORTCUTS = new Set(["a", "z", ...(MAC ? [] : ["y"]), "arrowleft", "arrowright", "arrowup", "arrowdown", "home", "end", "backspace", "delete", "enter"]);
/** They make text bold, italic and underlined where that is possible, and are NB Code's own elsewhere. */
const FORMATS = new Set(["b", "i", "u"]);
const POINTER_EVERY = 50;
const AUDIO_IDLE_MS = 4000;
const modifiers = (e: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }) =>
  (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);

/** The page as it is now. Clicks, scrolling and keys go straight to it. */
export function BrowserLiveView({
  sessionId,
  threadId,
  title,
  picture,
  viewport,
  zoom = 1,
  onRoom,
  onNote,
  onInput,
  onLive,
  onLeave,
  onFind,
  onOpen,
  onMenu,
  onError,
  onPicture,
  onScroll,
  over,
  children,
  ref,
}: {
  sessionId: string;
  threadId?: string;
  title: string;
  /** Shown until the first live picture arrives. */
  picture?: string | null;
  /** The page's size until the first live picture arrives. */
  viewport: { width: number; height: number };
  /** Enlarged by this, as in any browser. */
  zoom?: number;
  /** How much space there is for the page on screen. */
  onRoom?: (width: number, height: number) => void;
  onNote: (note: PageNote) => void;
  /** The person did something, so what is known about the page may be out of date. */
  onInput?: () => void;
  onLive?: (live: boolean) => void;
  /** Shift+Escape: the keyboard goes back to NB Code. */
  onLeave: () => void;
  /** The usual keys to find something on a page. */
  onFind?: () => void;
  /** A link was clicked the way that opens it in another tab, with Shift to go there. */
  onOpen?: (url: string, show: boolean) => void;
  /** A right-click, at a place on the screen. */
  onMenu?: (spot: PageSpot, at: { x: number; y: number }) => void;
  onError: (message: string) => void;
  /** The page looks different. */
  onPicture?: () => void;
  onScroll?: () => void;
  /** Drawn over the page and the room around it. */
  over?: (frame: PageFrame) => ReactNode;
  /** Drawn over the page, in percent of its size. */
  children?: ReactNode;
  ref?: Ref<LiveViewHandle>;
}) {
  const [link, setLink] = useState<"connecting" | "live" | "lost">("connecting");
  const [question, setQuestion] = useState<PageQuestion | null>(null);
  const [choices, setChoices] = useState<PageChoices | null>(null);
  const [focused, setFocused] = useState(false);
  /** Says for a moment how the keyboard leaves the page. After that it would only be in the way. */
  const [tells, setTells] = useState(false);
  useEffect(() => {
    setTells(focused);
    if (!focused) return;
    const timer = window.setTimeout(() => setTells(false), 4000);
    return () => window.clearTimeout(timer);
  }, [focused]);
  const [hidden, setHidden] = useState(document.hidden);
  const [control, setControl] = useState<PageControl>({ who: "nobody" });
  const [nudge, setNudge] = useState(0);
  const [asksToLoad, setAsksToLoad] = useState<false | "read" | "closed">(false);
  const [under, setUnder] = useState({ cursor: "default", link: "" });
  const [audioMuted, setAudioMuted] = useState(false);
  const [audioActive, setAudioActive] = useState(false);
  const [audioUnlocked, setAudioUnlocked] = useState(false);
  const audioMutedRef = useRef(false);
  const audioPlayerRef = useRef<LiveAudioPlayer | null>(null);
  const audioIdleRef = useRef<number | null>(null);
  const formatsRef = useRef(false);
  const socketRef = useRef<WebSocket | null>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const keysRef = useRef<HTMLTextAreaElement>(null);
  const roomRef = useRef<HTMLDivElement>(null);
  const [room, setRoom] = useState({ width: 0, height: 0 });
  const [size, setSize] = useState(seenOf(sessionId).size ?? viewport);
  const scale = Math.min(room.width / size.width, room.height / size.height, zoom);
  /** How many of the screen's own pixels the page fills. The daemon sends no more than that. */
  const sharpness = Math.round(size.width * scale * window.devicePixelRatio);
  const sharpnessRef = useRef(sharpness);
  const sizeRef = useRef(size);
  sizeRef.current = size;
  const touchRef = useRef<{ x: number; y: number } | null>(null);
  const copiedRef = useRef<((text: string) => void) | null>(null);
  const moveRef = useRef<Record<string, unknown> | null>(null);
  /** A click that opens a link in another tab, until the page says which link it is. */
  const linkRef = useRef<{ press: Record<string, unknown>; show: boolean } | null>(null);
  const menuRef = useRef({ x: 0, y: 0 });
  const callbacks = useRef({ onNote, onInput, onLive, onRoom, onPicture, onScroll, onOpen, onMenu });
  callbacks.current = { onNote, onInput, onLive, onRoom, onPicture, onScroll, onOpen, onMenu };

  /** The page itself is on screen, and not its picture from before, which can be hours old. */
  const [isThere, setIsThere] = useState(false);
  const isThereRef = useRef(false);
  const there = (now: boolean) => {
    isThereRef.current = now;
    setIsThere(now);
  };
  /** A click came before the page did. What was typed after it was meant for the same place. */
  const missedRef = useRef(false);
  /** When the page last missed something typed. The rest of it stays away too: half a word is worse than none. */
  const missedTypingRef = useRef(-Infinity);
  const send = (message: Record<string, unknown>) => {
    if (ON_PAGE.has(String(message.type))) {
      const begins = message.kind === "pressed" || message.type === "link";
      if (begins) {
        missedRef.current = !isThereRef.current;
        missedTypingRef.current = -Infinity;
      }
      const types = TYPES.has(String(message.type));
      const goesOn = types && performance.now() - missedTypingRef.current < PAUSE;
      if (!isThereRef.current || goesOn || (missedRef.current && message.type !== "wheel" && message.kind !== "moved")) {
        if (types) missedTypingRef.current = performance.now();
        return;
      }
    }
    if (socketRef.current?.readyState !== WebSocket.OPEN) return;
    socketRef.current.send(JSON.stringify(message));
    if (message.kind === "pressed" || message.kind === "released" || PAGE_CHANGERS.has(String(message.type))) callbacks.current.onInput?.();
  };

  useEffect(() => {
    const player = new LiveAudioPlayer();
    audioPlayerRef.current = player;
    player.setHidden(document.hidden);
    player.setMuted(audioMutedRef.current);
    return () => {
      if (audioIdleRef.current !== null) window.clearTimeout(audioIdleRef.current);
      audioIdleRef.current = null;
      player.dispose();
      audioPlayerRef.current = null;
    };
  }, []);

  useEffect(() => {
    audioPlayerRef.current?.setHidden(hidden);
  }, [hidden]);

  useEffect(() => {
    audioMutedRef.current = false;
    setAudioMuted(false);
    setAudioActive(false);
    audioPlayerRef.current?.setMuted(false);
  }, [sessionId]);

  const unlockAudio = () => {
    const player = audioPlayerRef.current;
    if (!player || player.isUnlocked) return;
    if (player.unlock()) setAudioUnlocked(true);
  };

  const toggleAudio = () => {
    const player = audioPlayerRef.current;
    if (!audioMutedRef.current && !player?.isUnlocked) {
      unlockAudio();
      return;
    }
    const nextMuted = !audioMutedRef.current;
    audioMutedRef.current = nextMuted;
    setAudioMuted(nextMuted);
    if (!nextMuted) unlockAudio();
    player?.setMuted(nextMuted);
    send({ type: "mute", muted: nextMuted });
  };

  useEffect(() => {
    const onChange = () => setHidden(document.hidden);
    document.addEventListener("visibilitychange", onChange);
    return () => document.removeEventListener("visibilitychange", onChange);
  }, []);

  useEffect(() => {
    const watcher = new ResizeObserver(([{ contentRect: { width, height } }]) => {
      setRoom({ width, height });
      callbacks.current.onRoom?.(Math.floor(width), Math.floor(height));
    });
    watcher.observe(roomRef.current!);
    return () => watcher.disconnect();
  }, []);

  // Not for every step while someone drags the panel wider.
  useEffect(() => {
    const first = sharpnessRef.current === 0;
    const tell = () => {
      sharpnessRef.current = sharpness;
      if (sharpness > 0) send({ type: "view", width: sharpness });
    };
    if (first) return tell();
    const timer = window.setTimeout(tell, 150);
    return () => window.clearTimeout(timer);
  }, [sharpness]);

  useEffect(() => {
    if (hidden) return;
    let done = false;
    let wait = 500;
    let timer = 0;
    let newest = 0;
    let drawn = 0;
    const show = async (picture: Blob) => {
      const turn = ++newest;
      const image = await createImageBitmap(picture).catch(() => null);
      const canvas = canvasRef.current;
      if (image && canvas && !done && turn > drawn) {
        drawn = turn;
        if (canvas.width !== image.width || canvas.height !== image.height) {
          canvas.width = image.width;
          canvas.height = image.height;
        }
        canvas.getContext("2d")?.drawImage(image, 0, 0);
        callbacks.current.onPicture?.();
      }
      image?.close();
      return Boolean(image) && !done;
    };
    const draw = async (jpeg: ArrayBuffer) => {
      const picture = new Blob([jpeg], { type: "image/jpeg" });
      if (await show(picture)) {
        see(sessionId, { picture });
        setLink("live");
        there(socketRef.current?.readyState === WebSocket.OPEN); // It can have ended while the picture was read.
        callbacks.current.onLive?.(true);
      }
      if (!done) send({ type: "drawn" });
    };
    const before = seenOf(sessionId).picture;
    if (before) void show(before);
    const open = () => {
      const scope = threadId ? `?thread=${encodeURIComponent(threadId)}` : "";
      const socket = openSocket(`/api/browser/sessions/${encodeURIComponent(sessionId)}/live${scope}`);
      socket.binaryType = "arraybuffer";
      socketRef.current = socket;
      socket.onopen = () => {
        if (sharpnessRef.current > 0) send({ type: "view", width: sharpnessRef.current });
        if (audioMutedRef.current) send({ type: "mute", muted: true });
      };
      socket.onmessage = ({ data }: MessageEvent<ArrayBuffer | string>) => {
        wait = 500;
        if (typeof data !== "string") {
          void draw(data);
          return;
        }
        const note = JSON.parse(data) as Note;
        if (note.type === "size") {
          setSize(note);
          see(sessionId, { size: { width: note.width, height: note.height } });
        } else if (note.type === "audio") {
          setAudioActive(true);
          if (audioIdleRef.current !== null) window.clearTimeout(audioIdleRef.current);
          audioIdleRef.current = window.setTimeout(() => {
            audioIdleRef.current = null;
            if (!audioMutedRef.current) setAudioActive(false);
          }, AUDIO_IDLE_MS);
          audioPlayerRef.current?.push(note);
        } else if (note.type === "pointer") {
          formatsRef.current = note.formats;
          setUnder((before) => (before.cursor === note.cursor && before.link === note.link ? before : { cursor: note.cursor, link: note.link }));
        } else if (note.type === "link") openLink(note.url);
        else if (note.type === "menu") callbacks.current.onMenu?.(note, menuRef.current);
        else if (note.type === "question") setQuestion(note);
        else if (note.type === "answered") setQuestion(null);
        else if (note.type === "choices") setChoices(note);
        else if (note.type === "control") setControl(note);
        else if (note.type === "load_again") setAsksToLoad(note.asks && (note.closed ? "closed" : "read"));
        else if (note.type === "copied") copiedRef.current?.(note.text);
        else callbacks.current.onNote(note);
      };
      socket.onclose = () => {
        if (done) return;
        there(false);
        setQuestion(null);
        setControl({ who: "nobody" });
        setAsksToLoad(false);
        if (!audioMutedRef.current) setAudioActive(false);
        setLink("lost");
        callbacks.current.onLive?.(false);
        timer = window.setTimeout(open, wait);
        wait = Math.min(wait * 2, 5000);
      };
    };
    open();
    return () => {
      done = true;
      there(false);
      if (audioIdleRef.current !== null) {
        window.clearTimeout(audioIdleRef.current);
        audioIdleRef.current = null;
      }
      setAudioActive(false);
      window.clearTimeout(timer);
      socketRef.current?.close();
      if (!threadId) callbacks.current.onLive?.(false);
    };
  }, [sessionId, threadId, hidden]);

  /** The place on the page under the pointer. */
  const place = (e: { clientX: number; clientY: number }) => {
    const box = canvasRef.current!.getBoundingClientRect();
    return {
      x: Math.round(((e.clientX - box.left) / box.width) * sizeRef.current.width),
      y: Math.round(((e.clientY - box.top) / box.height) * sizeRef.current.height),
    };
  };

  const click = (x: number, y: number) => {
    for (const kind of ["pressed", "released"]) {
      send({ type: "mouse", kind, x, y, button: "left", buttons: kind === "pressed" ? 1 : 0, clicks: 1, modifiers: 0 });
    }
  };
  const focus = () => keysRef.current?.focus({ preventScroll: true });

  const openLink = (url: string | null) => {
    const asked = linkRef.current;
    linkRef.current = null;
    if (!asked) return;
    if (url) return callbacks.current.onOpen?.(url, asked.show);
    // It means something else to this page, such as to select one more.
    send({ ...asked.press, kind: "pressed", buttons: 1 });
    send({ ...asked.press, kind: "released", buttons: 0 });
  };

  const onMouseDown = (e: MouseEvent) => {
    e.preventDefault();
    unlockAudio();
    if (control.who === "agent") {
      setNudge((n) => n + 1);
      return;
    }
    setChoices(null);
    // A tap would open the phone's keyboard every time. The keyboard button does that instead.
    if (!touchRef.current) focus();
    // A Mac has a click with Ctrl for the right button.
    const right = e.button === 2 || (MAC && e.button === 0 && e.ctrlKey);
    const press = { type: "mouse", button: right ? "right" : (BUTTONS[e.button] ?? "left"), clicks: e.detail, modifiers: modifiers(e) };
    if (onOpen && (e.button === 1 || (e.button === 0 && (MAC ? e.metaKey : e.ctrlKey)))) {
      const at = place(e);
      linkRef.current = { press: { ...press, ...at }, show: e.shiftKey };
      send({ type: "link", ...at });
      return;
    }
    send({ ...press, kind: "pressed", ...place(e), buttons: right ? 2 : e.buttons });
    const release = (up: globalThis.MouseEvent) => {
      const at = place(up);
      send({ ...press, kind: "released", ...at, buttons: up.buttons });
      askPointer(at);
      if (right) {
        menuRef.current = { x: up.clientX, y: up.clientY };
        send({ type: "menu", ...at });
      } else if (up.button === 0) send({ type: "choices", ...at });
    };
    window.addEventListener("mouseup", release, { once: true });
  };

  const pointerRef = useRef<{ x: number; y: number } | null>(null);
  /** Asks what is there now, but not for every step on the way. */
  const askPointer = (at: { x: number; y: number }) => {
    const waits = pointerRef.current !== null;
    pointerRef.current = at;
    if (waits) return;
    window.setTimeout(() => {
      send({ type: "pointer", ...pointerRef.current });
      pointerRef.current = null;
    }, POINTER_EVERY);
  };

  const onMouseMove = (e: MouseEvent) => {
    if (!touchRef.current) askPointer(place(e));
    const next = { type: "mouse", kind: "moved", ...place(e), button: e.buttons & 1 ? "left" : "none", buttons: e.buttons, clicks: 0, modifiers: modifiers(e) };
    if (!moveRef.current) {
      requestAnimationFrame(() => {
        if (moveRef.current) send(moveRef.current);
        moveRef.current = null;
      });
    }
    moveRef.current = next;
  };

  const onPointerMove = (e: PointerEvent) => {
    const from = touchRef.current;
    if (!from || e.pointerType !== "touch") return;
    send({ type: "wheel", ...place(e), dx: (from.x - e.clientX) / scale, dy: (from.y - e.clientY) / scale, modifiers: 0 });
    touchRef.current = { x: e.clientX, y: e.clientY };
  };

  // React listens for the wheel passively, but the panel must not scroll with the page.
  useEffect(() => {
    const room = roomRef.current!;
    let dx = 0;
    let dy = 0;
    const onWheel = (e: WheelEvent) => {
      const { x, y } = place(e);
      const onPage = x >= 0 && y >= 0 && x < sizeRef.current.width && y < sizeRef.current.height;
      if (e.ctrlKey || !onPage || (e.target as HTMLElement).closest("textarea, [role='listbox']")) return;
      e.preventDefault();
      callbacks.current.onScroll?.();
      const waiting = dx !== 0 || dy !== 0;
      const unit = e.deltaMode === WheelEvent.DOM_DELTA_LINE ? 24 : 1;
      dx += e.deltaX * unit;
      dy += e.deltaY * unit;
      if (waiting) return;
      requestAnimationFrame(() => {
        send({ type: "wheel", x, y, dx, dy, modifiers: modifiers(e) });
        dx = dy = 0;
      });
    };
    room.addEventListener("wheel", onWheel, { passive: false });
    return () => room.removeEventListener("wheel", onWheel);
  }, []);

  const press = (key: string, code: string, keyCode: number) => {
    for (const down of [true, false]) send({ type: "key", down, key, code, key_code: keyCode, text: key === "Enter" ? "\r" : undefined, modifiers: 0 });
  };

  const copy = async (cut: boolean) => {
    const selected = new Promise<string>((resolve) => (copiedRef.current = resolve));
    send({ type: "copy" });
    const blob = selected.then((text) => (text ? new Blob([text], { type: "text/plain" }) : Promise.reject(new Error("Nothing is selected"))));
    try {
      // Safari only allows copying when it starts in the key press, so it gets the text as a promise.
      await navigator.clipboard.write([new ClipboardItem({ "text/plain": blob })]);
      if (cut) press("Backspace", "Backspace", 8);
    } catch (err) {
      if (await selected) onError(`The text could not be copied: ${errorText(err)}`);
    }
  };

  const selectAll = () => {
    for (const down of [true, false]) send({ type: "key", down, key: "a", code: "KeyA", key_code: 65, modifiers: MAC ? 4 : 2 });
  };
  useImperativeHandle(ref, () => ({ click, focus, send, copy: (cut) => void copy(cut), selectAll }));

  const onKey = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    const down = e.type === "keydown";
    if (down) unlockAudio();
    // An input method or a phone's keyboard: the finished text arrives with the input event.
    if (e.nativeEvent.isComposing || e.keyCode === 229 || e.key === "Dead" || e.key === "Unidentified") return;
    if (e.key === "Escape" && e.shiftKey) {
      e.preventDefault();
      e.stopPropagation();
      if (down) onLeave();
      return;
    }
    if (e.key === "F5") return;
    const altGraph = e.getModifierState("AltGraph");
    const key = e.key.toLowerCase();
    if ((e.ctrlKey || e.metaKey) && !altGraph) {
      if (key === "f" && onFind) {
        e.preventDefault();
        e.stopPropagation();
        if (down) onFind();
        return;
      }
      if (key === "v") return; // the paste event brings the text
      if (key === "c" || key === "x") {
        e.preventDefault();
        if (down) void copy(key === "x");
        return;
      }
      if (e.key.length > 0 && !PAGE_SHORTCUTS.has(key) && !(FORMATS.has(key) && formatsRef.current && !e.shiftKey) && key !== "control" && key !== "meta") return;
    }
    e.preventDefault();
    e.stopPropagation();
    const types = e.key.length === 1 && (altGraph || !(e.ctrlKey || e.metaKey));
    send({
      type: "key",
      down,
      key: e.key,
      code: e.code,
      key_code: e.keyCode,
      text: types ? e.key : e.key === "Enter" ? "\r" : undefined,
      modifiers: types ? modifiers(e) & 8 : modifiers(e),
    });
  };

  const takeText = (field: HTMLTextAreaElement, inputType: string) => {
    const text = field.value.slice(SENTINEL.length);
    if (inputType.startsWith("deleteContent")) press("Backspace", "Backspace", 8);
    else if (text === "\n") press("Enter", "Enter", 13);
    else if (text) send({ type: "text", text });
    field.value = SENTINEL;
  };

  const choose = (index: number) => {
    press("Escape", "Escape", 27); // closes the list Chrome opened out of sight
    send({ type: "choose", x: choices!.x, y: choices!.y, index });
    setChoices(null);
    focus();
  };

  const answer = (accept: boolean) => {
    send({ type: "answer", accept, text: question?.text });
    setQuestion(null);
    focus();
  };

  return (
    <div className={`relative m-2.5 flex min-h-0 flex-1 ${control.who === "person" ? "pb-12" : ""}`}>
      <div ref={roomRef} className="relative flex min-h-0 min-w-0 flex-1 items-start justify-center">
        <div
          style={{ width: size.width * scale, height: size.height * scale, cursor: under.cursor }}
          onMouseLeave={() => setUnder({ cursor: "default", link: "" })}
          className={`relative overflow-hidden rounded-lg shadow-lg ${control.who === "agent" ? "ring-2 ring-[var(--accent)]" : focused ? "ring-1 ring-[var(--accent)]" : "ring-1 ring-[var(--border-strong)]"}`}
          onContextMenu={(e) => e.preventDefault()}
          onMouseDown={onMouseDown}
          onMouseMove={onMouseMove}
          onPointerDown={(e) => {
            unlockAudio();
            touchRef.current = e.pointerType === "touch" ? { x: e.clientX, y: e.clientY } : null;
          }}
          onPointerMove={onPointerMove}
        >
          <canvas
            ref={canvasRef}
            role="img"
            aria-label={`Page: ${title}`}
            aria-busy={!isThere}
            className={`block h-full w-full touch-none select-none ${link === "lost" ? "opacity-60" : ""} ${isThere ? "" : "cursor-progress"}`}
          />
          {link === "connecting" && picture && (
            <img src={`data:image/jpeg;base64,${picture}`} alt="" draggable={false} className="pointer-events-none absolute inset-0 h-full w-full" />
          )}
          {(audioActive || audioMuted) && (
            <button
              type="button"
              data-page-audio={audioMuted ? "muted" : audioUnlocked ? "playing" : "locked"}
              aria-label={audioMuted ? "Unmute page audio" : audioUnlocked ? "Mute page audio" : "Enable page audio"}
              aria-pressed={audioMuted}
              onMouseDown={(e) => e.stopPropagation()}
              onPointerDown={(e) => e.stopPropagation()}
              onClick={toggleAudio}
              className="nb-glass-popover absolute right-2.5 top-2.5 z-10 flex h-7 items-center gap-1.5 rounded-full px-2.5 text-[11px] font-medium text-[var(--fg)] transition-opacity hover:brightness-110"
            >
              {audioMuted || !audioUnlocked ? <VolumeX className="h-3.5 w-3.5 text-[var(--fg-muted)]" /> : <Volume2 className="h-3.5 w-3.5 text-[var(--accent)]" />}
              <span>{audioMuted ? "Muted" : audioUnlocked ? "Sound" : "Unmute"}</span>
            </button>
          )}
          {children}
          <textarea
            ref={keysRef}
            defaultValue={SENTINEL}
            aria-label="Page keyboard. What you type goes to the page. Shift+Escape leaves it."
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            onFocus={(e) => {
              setFocused(true);
              e.currentTarget.setSelectionRange(1, 1);
            }}
            onBlur={() => setFocused(false)}
            onKeyDown={onKey}
            onKeyUp={onKey}
            onInput={(e) => {
              const input = e.nativeEvent as InputEvent;
              if (!input.isComposing) takeText(e.currentTarget, input.inputType);
            }}
            onCompositionEnd={(e) => takeText(e.currentTarget, "")}
            onPaste={(e) => {
              e.preventDefault();
              const text = e.clipboardData.getData("text/plain");
              if (text) send({ type: "text", text });
            }}
            className="pointer-events-none absolute left-1/2 top-1/2 h-px w-px resize-none overflow-hidden border-0 p-0 text-[16px] opacity-0"
          />
        </div>

        {over?.({ left: (room.width - size.width * scale) / 2, scale, size, room, foot: control.who === "agent" ? 44 : 0 })}

        {under.link && (
          <div
            data-page-link="true"
            style={{ left: (room.width - size.width * scale) / 2, maxWidth: size.width * scale * 0.7, top: size.height * scale }}
            className="nb-glass-popover pointer-events-none absolute z-10 -translate-y-full truncate rounded-bl-lg rounded-tr-lg px-2 py-0.5 text-[11px] text-[var(--fg-muted)]"
          >
            {under.link}
          </div>
        )}

        {choices && (
          <div
            role="listbox"
            aria-label="Choices"
            onKeyDown={(e) => {
              const items = Array.from(e.currentTarget.querySelectorAll<HTMLButtonElement>("button:not([disabled])"));
              const step = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
              if (step) {
                e.preventDefault();
                items[(items.indexOf(document.activeElement as HTMLButtonElement) + step + items.length) % items.length]?.focus();
              } else if (e.key === "Escape") {
                e.stopPropagation();
                press("Escape", "Escape", 27);
                setChoices(null);
                focus();
              }
            }}
            style={{
              left: (room.width - size.width * scale) / 2 + choices.left * scale,
              top: Math.min(choices.bottom * scale, room.height * 0.6),
              minWidth: Math.max(choices.width * scale, 140),
              maxHeight: room.height * 0.4,
            }}
            className="nb-pop nb-glass-popover absolute z-10 max-w-full overflow-y-auto rounded-xl p-1 text-[12px] text-[var(--fg)]"
          >
            {choices.options.map((option, index) => (
              <button
                key={index}
                type="button"
                role="option"
                aria-selected={index === choices.selected}
                autoFocus={index === choices.selected}
                disabled={option.disabled}
                onClick={() => choose(index)}
                className="block w-full truncate rounded-lg px-2.5 py-1 text-left hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] disabled:opacity-45 aria-selected:text-[var(--accent)]"
              >
                {option.label || "\u00a0"}
              </button>
            ))}
          </div>
        )}

        {(link === "lost" || (tells && control.who === "nobody")) && (
          <div
            role="status"
            className={`nb-glass-popover pointer-events-none absolute bottom-4 left-1/2 -translate-x-1/2 whitespace-nowrap rounded-full px-3 py-1 text-[11px] text-[var(--fg-muted)] ${link === "lost" ? "" : "touch:hidden"}`}
          >
            {link === "lost" ? "Lost the page. Trying again…" : "You are typing in the page. Shift+Esc to leave"}
          </div>
        )}

        {asksToLoad && (
          <div
            role="status"
            aria-label="Load the page again"
            style={{ boxShadow: "var(--shadow-popover)" }}
            className="nb-pop absolute bottom-3 left-1/2 z-10 w-[min(360px,calc(100%-24px))] -translate-x-1/2 space-y-2.5 rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal)] p-3.5 text-[12.5px] text-[var(--fg)]"
          >
            <p>
              {asksToLoad === "closed"
                ? "An agent's script still runs here after your no, so this page sends nothing until it is loaded again. That also removes what is filled in."
                : "An agent ran a script in this page, which could read a password that you type. Loading the page again removes it, and what is filled in too."}
            </p>
            <div className="flex justify-end gap-2">
              <button type="button" onClick={() => setAsksToLoad(false)} className="h-8 rounded-lg px-3 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11">
                Not now
              </button>
              <button
                type="button"
                onClick={() => {
                  send({ type: "load_again" });
                  setAsksToLoad(false);
                }}
                className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110 touch:h-11"
              >
                Load again
              </button>
            </div>
          </div>
        )}

        {question && (
          <form
            role="alertdialog"
            aria-label="Question from the page"
            onSubmit={(e) => {
              e.preventDefault();
              answer(true);
            }}
            onKeyDown={(e) => {
              if (e.key !== "Escape") return;
              e.stopPropagation();
              answer(false);
            }}
            style={{ boxShadow: "var(--shadow-popover)" }}
            className="nb-pop absolute left-1/2 top-6 w-[min(340px,calc(100%-24px))] -translate-x-1/2 space-y-3 rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal)] p-3.5 text-[12.5px] text-[var(--fg)]"
          >
            <div className="text-[11px] text-[var(--fg-subtle)]">The page asks</div>
            <div className="max-h-40 overflow-y-auto whitespace-pre-wrap [overflow-wrap:anywhere]">
              {question.message || (question.kind === "beforeunload" ? "Leave this page? What you entered may not be saved." : "")}
            </div>
            {question.kind === "prompt" && (
              <input
                autoFocus
                aria-label="Answer"
                value={question.text}
                onChange={(e) => setQuestion({ ...question, text: e.target.value })}
                className="h-8 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 focus:border-[var(--border-strong)] focus:outline-none touch:h-11"
              />
            )}
            <div className="flex justify-end gap-2">
              {question.kind !== "alert" && (
                <button type="button" onClick={() => answer(false)} className="h-8 rounded-lg px-3 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11">
                  {question.kind === "beforeunload" ? "Stay" : "Cancel"}
                </button>
              )}
              <button
                type="submit"
                autoFocus={question.kind !== "prompt"}
                className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110 touch:h-11"
              >
                {question.kind === "beforeunload" ? "Leave" : "OK"}
              </button>
            </div>
          </form>
        )}
      </div>
      <ControlPill control={control} nudge={nudge} onTakeOver={() => send({ type: "take_over" })} onGiveBack={() => send({ type: "give_back" })} />
    </div>
  );
}
