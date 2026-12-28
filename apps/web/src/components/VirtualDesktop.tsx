import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { AppWindow, Hand, Undo2, X, ZoomIn, ZoomOut } from "lucide-react";
import { errorText, jsonFetch } from "../api";
import { openSocket } from "../key";

const LOOK_AGAIN = 4000;
/** A field that is never empty, so a phone's keyboard can delete. */
const SENTINEL = " ";
const BUTTONS = ["left", "middle", "right"];
const NOTCH = 60;
/** How far a finger may slip and still tap. */
const TAP = 8;

interface Session {
  id: string;
  name: string;
  width: number;
  height: number;
  running: boolean;
  ended: { reason: string; output: string } | null;
  used_by: "person" | "agent" | "nobody";
}

interface Desktop {
  /** Why nothing can run here. */
  problem: string | null;
  actions: { id: string; name: string; command: string; agreed: boolean; digest: string | null }[];
  session: Session | null;
}

type Note = { type: "state"; session: Session; yours: boolean } | { type: "refused"; message: string };

const quiet =
  "inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border)] px-2.5 text-[11.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-45";
const main =
  "inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 text-[11.5px] font-medium text-[var(--accent-fg)] hover:brightness-110";

/** A program of the project that runs out of sight. Agents use it, and a person looks on or takes the mouse. */
export function VirtualDesktop({ threadId, projectId }: { threadId: string; projectId: string }) {
  // Nothing of another thread may stay on the screen.
  return <OfThread key={`${projectId} ${threadId}`} path={`/api/projects/${encodeURIComponent(projectId)}/threads/${encodeURIComponent(threadId)}/desktop`} />;
}

function OfThread({ path }: { path: string }) {
  const [desktop, setDesktop] = useState<Desktop | null>(null);
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  const session = desktop?.session;
  const isOpen = !!session && !session.ended;

  const load = useCallback(async () => {
    try {
      setDesktop(await jsonFetch<Desktop>(path));
      setProblem("");
    } catch (err) {
      setProblem(errorText(err));
    }
  }, [path]);

  // An agent can start one at any time. Once it is open, its connection says what changes.
  useEffect(() => {
    void load();
    if (isOpen) return;
    const timer = window.setInterval(() => {
      if (!document.hidden) void load();
    }, LOOK_AGAIN);
    return () => window.clearInterval(timer);
  }, [load, isOpen]);

  const ask = async (method: "POST" | "DELETE", address: string, body?: unknown) => {
    setBusy(true);
    setProblem("");
    try {
      const { session } = await jsonFetch<{ session: Session }>(address, { method, body: body === undefined ? undefined : JSON.stringify(body) });
      setDesktop((now) => now && { ...now, session });
    } catch (err) {
      const text = errorText(err);
      await load();
      setProblem(text);
    } finally {
      setBusy(false);
    }
  };

  const onSession = useCallback((next: Session) => setDesktop((now) => now && { ...now, session: next }), []);

  return (
    <section data-virtual-desktop aria-label="Program in the background" className="flex min-h-0 min-w-0 flex-1 flex-col gap-2.5 p-3 text-[12px] text-[var(--fg)]">
      {problem && (
        <p role="alert" className="shrink-0 text-[var(--danger)] [overflow-wrap:anywhere]">
          {problem}
        </p>
      )}
      {!desktop ? (
        problem ? (
          <button type="button" onClick={() => void load()} className={`${quiet} self-start`}>
            Try again
          </button>
        ) : (
          <p role="status" className="py-8 text-center text-[var(--fg-subtle)]">
            Looking…
          </p>
        )
      ) : isOpen ? (
        <Live key={session.id} path={path} session={session} onSession={onSession} onLost={load} onEnd={() => void ask("DELETE", `${path}?session=${encodeURIComponent(session.id)}`)} ending={busy} />
      ) : (
        <div className="min-h-0 space-y-3 overflow-y-auto">
          {session?.ended && (
            <div role="status" className="space-y-1.5 rounded-xl border border-[var(--border)] p-3">
              <p>
                <span className="font-medium">{session.name}</span> <span className="text-[var(--fg-muted)]">{session.ended.reason}</span>
              </p>
              {session.ended.output && <pre className="max-h-40 overflow-auto whitespace-pre-wrap text-[11px] text-[var(--fg-muted)] [overflow-wrap:anywhere]">{session.ended.output}</pre>}
            </div>
          )}
          {desktop.problem ? (
            <p className="rounded-xl border border-[var(--border)] p-3 text-[var(--fg-muted)] [overflow-wrap:anywhere]">{desktop.problem}</p>
          ) : desktop.actions.length === 0 ? (
            <p className="py-6 text-center text-[var(--fg-muted)]">This project has no action to open. Add one that starts a program with a window.</p>
          ) : (
            <>
              <p className="text-[var(--fg-muted)]">
                Opens a program with a window where only you and this thread's agent see it. It can read the project, and has no network or access to your other files.
              </p>
              <ul className="space-y-1.5">
                {desktop.actions.map((action) => (
                  <li key={action.id} className="flex items-start gap-2 rounded-xl border border-[var(--border)] p-2.5">
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-medium">{action.name}</div>
                      <pre className="max-h-32 overflow-auto whitespace-pre-wrap text-[11px] text-[var(--fg-muted)] [overflow-wrap:anywhere]">{action.command}</pre>
                    </div>
                    <button
                      type="button"
                      disabled={busy}
                      aria-label={`${action.agreed ? "Open" : "Allow and open"} ${action.name}`}
                      onClick={() => void ask("POST", path, { action: action.id, digest: action.digest })}
                      className={quiet}
                    >
                      {action.agreed ? "Open" : "Allow and open"}
                    </button>
                  </li>
                ))}
              </ul>
            </>
          )}
        </div>
      )}
    </section>
  );
}

/** The screen of a session. Mouse and keys go to it while the person has taken them. */
function Live({
  path,
  session,
  onSession,
  onLost,
  onEnd,
  ending,
}: {
  path: string;
  session: Session;
  onSession: (session: Session) => void;
  /** The connection broke off: is it still there? */
  onLost: () => Promise<void>;
  onEnd: () => void;
  ending: boolean;
}) {
  const [yours, setYours] = useState(false);
  const [actualSize, setActualSize] = useState(false);
  const [isLive, setIsLive] = useState(false);
  const [refused, setRefused] = useState("");
  const [isTyping, setIsTyping] = useState(false);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const keysRef = useRef<HTMLTextAreaElement>(null);
  const takeRef = useRef<HTMLButtonElement>(null);
  const socketRef = useRef<WebSocket | null>(null);
  const moveRef = useRef<{ x: number; y: number } | null>(null);
  const fingerRef = useRef<{ x: number; y: number; slid: boolean } | null>(null);

  const send = useCallback((message: unknown) => {
    if (socketRef.current?.readyState === WebSocket.OPEN) socketRef.current.send(JSON.stringify(message));
  }, []);
  const act = useCallback((act: unknown) => send({ type: "input", act }), [send]);

  useEffect(() => {
    let done = false;
    let timer = 0;
    let wait = 500;
    const draw = async (png: ArrayBuffer) => {
      const image = await createImageBitmap(new Blob([png], { type: "image/png" })).catch(() => null);
      if (image && !done) {
        canvasRef.current?.getContext("2d")?.drawImage(image, 0, 0);
        setIsLive(true);
      }
      image?.close();
      send({ type: "drawn" });
    };
    const open = () => {
      const socket = openSocket(`${path}/live?session=${encodeURIComponent(session.id)}`);
      socket.binaryType = "arraybuffer";
      socketRef.current = socket;
      socket.onmessage = ({ data }: MessageEvent<ArrayBuffer | string>) => {
        wait = 500;
        if (typeof data !== "string") return void draw(data);
        const note = JSON.parse(data) as Note;
        if (note.type === "refused") return setRefused(note.message);
        setRefused("");
        setYours(note.yours);
        onSession(note.session);
      };
      socket.onclose = () => {
        if (done) return;
        setYours(false);
        setIsLive(false);
        void onLost();
        timer = window.setTimeout(open, wait);
        wait = Math.min(wait * 2, 5000);
      };
    };
    open();
    return () => {
      done = true;
      window.clearTimeout(timer);
      socketRef.current?.close();
    };
  }, [path, session.id, send, onSession, onLost]);

  useEffect(() => {
    if (yours) keysRef.current?.focus({ preventScroll: true });
  }, [yours]);

  /** The place on the program's screen under the pointer. */
  const place = useCallback(
    (e: { clientX: number; clientY: number }) => {
      const box = canvasRef.current!.getBoundingClientRect();
      // In a low panel the picture is narrower than its box, and stands in the middle of it.
      const scale = Math.min(box.width / session.width, box.height / session.height);
      const on = (at: number, room: number, size: number) => Math.min(size - 1, Math.max(0, Math.round((at - (room - size * scale) / 2) / scale)));
      return { x: on(e.clientX - box.left, box.width, session.width), y: on(e.clientY - box.top, box.height, session.height) };
    },
    [session.width, session.height],
  );

  // React listens for the wheel passively, but the panel must not scroll with the program.
  useEffect(() => {
    const canvas = canvasRef.current!;
    if (!yours) return;
    let dx = 0;
    let dy = 0;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const unit = e.deltaMode === WheelEvent.DOM_DELTA_LINE ? 24 : 1;
      dx += e.deltaX * unit;
      dy += e.deltaY * unit;
      const notches = { dx: Math.trunc(dx / NOTCH), dy: Math.trunc(dy / NOTCH) };
      if (!notches.dx && !notches.dy) return;
      dx -= notches.dx * NOTCH;
      dy -= notches.dy * NOTCH;
      act({ do: "scroll", ...place(e), ...notches });
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [yours, act, place]);

  const flushMove = () => {
    if (moveRef.current) act({ do: "pointer", press: "move", ...moveRef.current });
    moveRef.current = null;
  };

  const onPointerDown = (e: PointerEvent<HTMLCanvasElement>) => {
    if (!yours) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    if (e.pointerType === "touch") {
      fingerRef.current = { x: e.clientX, y: e.clientY, slid: false };
      return;
    }
    // Otherwise the press would take the focus away from the keyboard field.
    e.preventDefault();
    keysRef.current?.focus({ preventScroll: true });
    moveRef.current = null;
    act({ do: "pointer", press: "down", ...place(e), button: BUTTONS[e.button] ?? "left" });
  };

  const onPointerMove = (e: PointerEvent<HTMLCanvasElement>) => {
    if (!yours) return;
    const finger = fingerRef.current;
    if (finger) {
      const dx = finger.x - e.clientX;
      const dy = finger.y - e.clientY;
      finger.slid ||= Math.hypot(dx, dy) > TAP;
      const notches = { dx: Math.trunc(dx / 24), dy: Math.trunc(dy / 24) };
      if (!notches.dx && !notches.dy) return;
      finger.x -= notches.dx * 24;
      finger.y -= notches.dy * 24;
      act({ do: "scroll", ...place(e), ...notches });
      return;
    }
    if (!moveRef.current) requestAnimationFrame(flushMove);
    moveRef.current = place(e);
  };

  const onPointerUp = (e: PointerEvent<HTMLCanvasElement>) => {
    if (!yours) return;
    const finger = fingerRef.current;
    fingerRef.current = null;
    if (finger) {
      if (!finger.slid && e.type === "pointerup") act({ do: "click", ...place(e) });
      return;
    }
    moveRef.current = null;
    act({ do: "pointer", press: "up", ...place(e), button: BUTTONS[e.button] ?? "left" });
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    // An input method: the finished text arrives with the input event.
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    e.stopPropagation();
    if (e.key === "Escape" && e.shiftKey) {
      e.preventDefault();
      takeRef.current?.focus();
      return;
    }
    // Cmd does on a Mac what Ctrl does in these programs.
    const ctrl = (e.ctrlKey || e.metaKey) && !e.getModifierState("AltGraph");
    const isLetter = [...e.key].length === 1;
    // Letters come with the input event, and what is pasted with the paste event.
    if (isLetter && (!ctrl || e.key.toLowerCase() === "v")) return;
    if (!isLetter && !/^(Enter|Escape|Tab|Backspace|Delete|Insert|Home|End|Page(Up|Down)|Arrow(Left|Right|Up|Down)|ContextMenu|F([1-9]|1[0-2]))$/.test(e.key)) return;
    e.preventDefault();
    const modifiers = [ctrl && "ctrl", e.altKey && "alt", e.shiftKey && "shift"].filter(Boolean);
    act({ do: "key", key: e.key, modifiers });
  };

  const takeText = (field: HTMLTextAreaElement, inputType: string) => {
    const text = field.value.slice(SENTINEL.length);
    if (inputType.startsWith("deleteContent")) act({ do: "key", key: "Backspace" });
    else if (text) act({ do: "text", text });
    field.value = SENTINEL;
  };

  const status = !isLive
    ? "Connecting…"
    : yours
      ? isTyping
        ? "You have the mouse and keyboard. Keys go to the window under the mouse, and Shift+Esc leaves"
        : "You have the mouse and keyboard"
      : session.used_by === "agent"
        ? "The agent is using it"
        : session.used_by === "person"
          ? "You are using it in another window"
          : "Nobody is using it";

  return (
    <>
      <div className="flex shrink-0 flex-wrap items-center gap-1.5">
        <AppWindow className="h-4 w-4 shrink-0 text-[var(--fg-muted)]" aria-hidden />
        <h3 className="min-w-0 flex-1 truncate font-semibold">{session.name}</h3>
        <button type="button" className={quiet} aria-pressed={actualSize} title={actualSize ? "Fit to panel" : "Actual size"}
          aria-label={actualSize ? "Fit to panel" : "Actual size"} onClick={() => setActualSize(!actualSize)}>
          {actualSize ? <ZoomOut className="size-4" /> : <ZoomIn className="size-4" />}
        </button>
        <button ref={takeRef} type="button" disabled={!isLive} onClick={() => send({ type: "control", take: !yours })} className={yours ? quiet : main}>
          {yours ? <Undo2 className="h-3.5 w-3.5" aria-hidden /> : <Hand className="h-3.5 w-3.5" aria-hidden />}
          {yours ? "Give it back" : "Use it yourself"}
        </button>
        <button type="button" disabled={ending} onClick={onEnd} className={quiet}>
          <X className="h-3.5 w-3.5" aria-hidden />
          End
        </button>
      </div>
      <p role="status" className="shrink-0 text-[11px] text-[var(--fg-subtle)]">
        {status}
      </p>
      {refused && (
        <p role="alert" className="shrink-0 text-[11px] text-[var(--danger)]">
          {refused}
        </p>
      )}
      <div className={`relative min-h-0 ${actualSize ? "overflow-auto" : ""}`}>
        <canvas
          ref={canvasRef}
          width={session.width}
          height={session.height}
          role="img"
          aria-label={`Window: ${session.name}`}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={onPointerUp}
          onContextMenu={(e) => yours && e.preventDefault()}
          style={{ aspectRatio: `${session.width} / ${session.height}` }}
          className={`block ${actualSize ? "max-w-none" : "max-h-full w-full"} select-none rounded-lg bg-black object-contain ${yours ? "touch-none ring-2 ring-[var(--accent)]" : "ring-1 ring-[var(--border-strong)]"} ${isLive ? "" : "opacity-60"}`}
        />
        {yours && (
          <textarea
            ref={keysRef}
            defaultValue={SENTINEL}
            aria-label="Keyboard of the program. What you type goes to it. Shift+Escape leaves it."
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            onFocus={(e) => {
              setIsTyping(true);
              e.currentTarget.setSelectionRange(1, 1);
            }}
            onBlur={() => setIsTyping(false)}
            onKeyDown={onKeyDown}
            onInput={(e) => {
              const input = e.nativeEvent as InputEvent;
              if (!input.isComposing) takeText(e.currentTarget, input.inputType);
            }}
            onCompositionEnd={(e) => takeText(e.currentTarget, "")}
            onPaste={(e) => {
              e.preventDefault();
              const text = e.clipboardData.getData("text/plain");
              if (text) act({ do: "text", text });
            }}
            className="pointer-events-none absolute left-1/2 top-1/2 h-px w-px resize-none overflow-hidden border-0 p-0 text-[16px] opacity-0"
          />
        )}
      </div>
    </>
  );
}
