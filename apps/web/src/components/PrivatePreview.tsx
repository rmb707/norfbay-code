import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type PointerEvent } from "react";
import { ArrowLeft, ArrowRight, Globe, Loader2, RefreshCw, Square } from "lucide-react";
import { errorText, jsonFetch } from "../api";
import { openSocket } from "../key";
import { CopyButton } from "./CopyButton";
import { FIELD, PRIMARY } from "./formStyles";

interface Service {
  id: string;
  label: string;
  host: string;
  port: number;
}

interface Preview {
  id: string;
  service: Service;
  status: "starting" | "open" | "ended";
  reason: string | null;
}

interface Look {
  services: Service[];
  /** Why the owner's list can't be used. */
  problem: string | null;
  /** Where that list is. */
  file: string;
  preview: Preview | null;
}

const LOOK_AGAIN_MS = 2_000;
const QUIET =
  "inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border)] px-3 text-xs font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50 touch:min-h-11";

/**
 * Websites that only a server of the owner can reach, each opened over SSH in a browser of its own. That browser is for
 * people: agents don't have it, and what arrives here are pictures.
 * It is none of the browser sessions that `BrowserPane` shows.
 */
export function PrivatePreview({ threadId, projectId }: { threadId: string; projectId: string }) {
  const url = `/api/projects/${encodeURIComponent(projectId)}/threads/${encodeURIComponent(threadId)}/preview`;
  const [look, setLook] = useState<Look | null>(null);
  const [error, setError] = useState("");
  const [opening, setOpening] = useState<string | null>(null);
  const [stopping, setStopping] = useState(false);
  const asked = useRef(0);

  const lookAgain = useCallback(async () => {
    const mine = ++asked.current;
    try {
      const answer = await jsonFetch<Look>(url);
      if (mine !== asked.current) return;
      setLook(answer);
      setError("");
    } catch (err) {
      if (mine === asked.current) setError(errorText(err));
    }
  }, [url]);

  useEffect(() => {
    setLook(null);
    setError("");
    setOpening(null);
    setStopping(false);
    void lookAgain();
    const timer = window.setInterval(() => !document.hidden && void lookAgain(), LOOK_AGAIN_MS);
    return () => {
      window.clearInterval(timer);
      asked.current++;
    };
  }, [lookAgain]);

  const preview = look?.preview ?? null;
  const openId = preview?.status === "open" ? preview.id : null;

  // An answer can come after another chat was chosen.
  const urlRef = useRef(url);
  urlRef.current = url;
  const [refusal, setRefusal] = useState("");
  useEffect(() => setRefusal(""), [url]);

  const open = async (service: string) => {
    setOpening(service);
    setRefusal("");
    let why = "";
    try {
      await jsonFetch(url, { method: "POST", body: JSON.stringify({ service }) });
    } catch (err) {
      why = errorText(err);
    }
    if (urlRef.current !== url) return;
    setRefusal(why);
    await lookAgain();
    setOpening(null);
  };

  const stop = async (id: string) => {
    setStopping(true);
    let why = "";
    try {
      await jsonFetch(`${url}?id=${encodeURIComponent(id)}`, { method: "DELETE" });
    } catch (err) {
      why = errorText(err);
    }
    if (urlRef.current !== url) return;
    setRefusal(why);
    await lookAgain();
    setStopping(false);
  };

  const active = preview && preview.status !== "ended" ? preview : null;
  const starting = opening !== null || active?.status === "starting";

  return (
    <section aria-label="Private preview" data-private-preview={preview?.status ?? "none"} className="flex min-h-0 min-w-0 flex-1 flex-col text-xs text-[var(--fg)]">
      <div className="flex shrink-0 items-center gap-2 border-b border-[var(--border)] px-3 py-2">
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-[12.5px] font-semibold">{active ? active.service.label : "Private previews"}</h2>
          <p className="truncate text-[11px] text-[var(--fg-muted)]">
            {active ? `Port ${active.service.port} on ${active.service.host}. Agents can't see it.` : "Sites on your own servers, over SSH"}
          </p>
        </div>
        {active && (
          <button type="button" data-private-preview-stop disabled={stopping} onClick={() => void stop(active.id)} className={QUIET}>
            {stopping ? <Loader2 className="h-3 w-3 animate-spin" /> : <Square className="h-2.5 w-2.5 fill-current" />}
            {stopping ? "Stopping…" : "Stop"}
          </button>
        )}
      </div>

      {(error || refusal) && (
        <p role="alert" className="shrink-0 px-3 pt-2.5 text-[var(--warning)] [overflow-wrap:anywhere]">
          {refusal || error}
        </p>
      )}

      {openId && <PreviewPage key={openId} address={`${url}/live?id=${encodeURIComponent(openId)}`} title={preview!.service.label} />}

      {!openId && (
        <div className="min-h-0 flex-1 space-y-2.5 overflow-y-auto p-3">
          {preview?.status === "ended" && (
            <p role="status" className="text-[var(--fg-muted)] [overflow-wrap:anywhere]">
              {preview.service.label} is closed. {preview.reason}
            </p>
          )}
          {look?.problem && (
            <p role="alert" className="text-[var(--warning)] [overflow-wrap:anywhere]">
              {look.problem}
            </p>
          )}
          {!look && !error && <p role="status" className="py-3 text-center text-[var(--fg-muted)]">Looking…</p>}
          {look && look.services.length > 0 && (
            <ul className="space-y-1.5">
              {look.services.map((service) => {
                const opens = opening === service.id || (active?.status === "starting" && active.service.id === service.id);
                return (
                  <li key={service.id} className="flex items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)] p-2.5">
                    <Globe className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
                    <div className="min-w-0 flex-1">
                      <p className="truncate font-medium">{service.label}</p>
                      <p className="truncate text-[11px] text-[var(--fg-muted)]">
                        Port {service.port} on {service.host}
                      </p>
                    </div>
                    <button
                      type="button"
                      data-private-preview-open={service.id}
                      aria-label={`${opens ? "Opening" : "Open"} ${service.label}`}
                      disabled={starting}
                      onClick={() => void open(service.id)}
                      className={PRIMARY}
                    >
                      {opens && <Loader2 className="h-3 w-3 animate-spin" />}
                      {opens ? "Opening…" : "Open"}
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
          {look && !look.problem && look.services.length === 0 && <HowToAllow file={look.file} projectId={projectId} />}
        </div>
      )}
    </section>
  );
}

/** Only the owner can allow a site, in a file that no page and no agent's tool changes. */
function HowToAllow({ file, projectId }: { file: string; projectId: string }) {
  const example = JSON.stringify({ [projectId]: [{ id: "staging", label: "Staging", host: "my-server", port: 3000 }] }, null, 2);
  return (
    <div className="space-y-2 text-[var(--fg-muted)]">
      <p>No site is allowed for this project yet. Allow one in this file. The host is a name from your SSH settings.</p>
      <p className="font-mono text-[11px] [overflow-wrap:anywhere]">{file}</p>
      <pre className="overflow-x-auto rounded-lg border border-[var(--border)] bg-[var(--bg)] p-2.5 text-[11px] text-[var(--fg)]">{example}</pre>
      <CopyButton text={example} label="Copy" className={QUIET} />
    </div>
  );
}

/** What `private_preview.rs` says about the page next to its pictures. */
interface Now {
  width: number;
  height: number;
  address: string;
  loading: boolean;
  crashed: boolean;
  question: { kind: string; message: string; text: string } | null;
}

interface Choices {
  x: number;
  y: number;
  left: number;
  bottom: number;
  width: number;
  selected: number;
  options: string[];
}

const BUTTONS = ["left", "middle", "right"];
/** Shortcuts with Ctrl or Cmd that belong to the page. The others stay with NB Code. */
const PAGE_SHORTCUTS = new Set(["a", "z", "y", "arrowleft", "arrowright", "arrowup", "arrowdown", "home", "end", "backspace", "delete", "enter"]);
const modifiers = (e: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }) =>
  (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
/** What was typed goes after this space, so deleting on a phone's keyboard still has something to delete. */
const SENTINEL = " ";

/** The page as it is now. Clicks, scrolling and keys go to it. */
function PreviewPage({ address, title }: { address: string; title: string }) {
  const [now, setNow] = useState<Now | null>(null);
  const [link, setLink] = useState<"connecting" | "live" | "lost">("connecting");
  const [choices, setChoices] = useState<Choices | null>(null);
  const [focused, setFocused] = useState(false);
  const [answerText, setAnswerText] = useState("");
  const socketRef = useRef<WebSocket | null>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const roomRef = useRef<HTMLDivElement>(null);
  const keysRef = useRef<HTMLTextAreaElement>(null);
  const nowRef = useRef(now);
  nowRef.current = now;
  const touchRef = useRef<{ x: number; y: number } | null>(null);
  const moveRef = useRef<Record<string, unknown> | null>(null);

  const send = useCallback((message: Record<string, unknown>) => {
    if (socketRef.current?.readyState === WebSocket.OPEN) socketRef.current.send(JSON.stringify(message));
  }, []);

  /** The page gets the size of the room it has here. */
  const tellSize = useCallback(() => {
    const { width, height } = roomRef.current!.getBoundingClientRect();
    if (width > 0 && height > 0) send({ type: "size", width: Math.round(width), height: Math.round(height), scale: window.devicePixelRatio });
  }, [send]);

  useEffect(() => {
    let timer = 0;
    const watcher = new ResizeObserver(() => {
      window.clearTimeout(timer);
      timer = window.setTimeout(tellSize, 150);
    });
    watcher.observe(roomRef.current!);
    return () => {
      window.clearTimeout(timer);
      watcher.disconnect();
    };
  }, [tellSize]);

  useEffect(() => {
    let done = false;
    let wait = 500;
    let timer = 0;
    let newest = 0;
    let drawn = 0;
    const draw = async (jpeg: ArrayBuffer) => {
      const turn = ++newest;
      const image = await createImageBitmap(new Blob([jpeg], { type: "image/jpeg" })).catch(() => null);
      const canvas = canvasRef.current;
      if (image && canvas && !done && turn > drawn) {
        drawn = turn;
        if (canvas.width !== image.width || canvas.height !== image.height) {
          canvas.width = image.width;
          canvas.height = image.height;
        }
        canvas.getContext("2d")?.drawImage(image, 0, 0);
        setLink("live");
      }
      image?.close();
    };
    const connect = () => {
      const socket = openSocket(address);
      socket.binaryType = "arraybuffer";
      socketRef.current = socket;
      socket.onopen = tellSize;
      socket.onmessage = ({ data }: MessageEvent<ArrayBuffer | string>) => {
        wait = 500;
        if (typeof data !== "string") return void draw(data);
        const said = JSON.parse(data) as { now?: Now; choices?: Choices };
        if (said.now) setNow(said.now);
        if (said.choices) setChoices(said.choices);
      };
      socket.onclose = () => {
        if (done) return;
        setLink("lost");
        setChoices(null);
        timer = window.setTimeout(connect, wait);
        wait = Math.min(wait * 2, 5000);
      };
    };
    connect();
    return () => {
      done = true;
      window.clearTimeout(timer);
      socketRef.current?.close();
    };
  }, [address, tellSize]);

  const question = now?.question ?? null;
  useEffect(() => setAnswerText(question?.text ?? ""), [question?.text, question?.message]);

  /** The place on the page under the pointer. */
  const place = (e: { clientX: number; clientY: number }) => {
    const box = canvasRef.current!.getBoundingClientRect();
    const size = nowRef.current ?? box;
    return {
      x: Math.round(((e.clientX - box.left) / box.width) * size.width),
      y: Math.round(((e.clientY - box.top) / box.height) * size.height),
    };
  };
  const focus = () => keysRef.current?.focus({ preventScroll: true });
  const press = (key: string, keyCode: number, text?: string) => {
    for (const down of [true, false]) send({ type: "key", down, key, code: key, key_code: keyCode, text, modifiers: 0 });
  };

  const onMouseDown = (e: MouseEvent) => {
    e.preventDefault();
    setChoices(null);
    focus();
    const mouse = { type: "mouse", button: BUTTONS[e.button] ?? "left", clicks: e.detail, modifiers: modifiers(e) };
    send({ ...mouse, kind: "pressed", ...place(e), buttons: e.buttons });
    const release = (up: globalThis.MouseEvent) => {
      const at = place(up);
      send({ ...mouse, kind: "released", ...at, buttons: up.buttons });
      if (up.button === 0) send({ type: "choices", ...at });
    };
    window.addEventListener("mouseup", release, { once: true });
  };

  const onMouseMove = (e: MouseEvent) => {
    const waiting = moveRef.current !== null;
    moveRef.current = { type: "mouse", kind: "moved", ...place(e), button: e.buttons & 1 ? "left" : "none", buttons: e.buttons, clicks: 0, modifiers: modifiers(e) };
    if (waiting) return;
    requestAnimationFrame(() => {
      if (moveRef.current) send(moveRef.current);
      moveRef.current = null;
    });
  };

  const onPointerMove = (e: PointerEvent) => {
    const from = touchRef.current;
    if (!from || e.pointerType !== "touch") return;
    send({ type: "wheel", ...place(e), dx: from.x - e.clientX, dy: from.y - e.clientY, modifiers: 0 });
    touchRef.current = { x: e.clientX, y: e.clientY };
  };

  // React listens for the wheel passively, but the panel must not scroll with the page.
  useEffect(() => {
    const canvas = canvasRef.current!;
    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey) return;
      e.preventDefault();
      setChoices(null);
      const unit = e.deltaMode === WheelEvent.DOM_DELTA_LINE ? 24 : 1;
      send({ type: "wheel", ...place(e), dx: e.deltaX * unit, dy: e.deltaY * unit, modifiers: modifiers(e) });
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [send]);

  const onKey = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    // An input method or a phone's keyboard: the finished text arrives with the input event.
    if (e.nativeEvent.isComposing || e.keyCode === 229 || e.key === "Dead" || e.key === "Unidentified") return;
    const down = e.type === "keydown";
    if (e.key === "Escape" && e.shiftKey) {
      e.preventDefault();
      e.stopPropagation();
      if (down) e.currentTarget.blur();
      return;
    }
    const altGraph = e.getModifierState("AltGraph");
    const shortcut = (e.ctrlKey || e.metaKey) && !altGraph;
    // Pasted text comes with the paste event.
    if (shortcut && !PAGE_SHORTCUTS.has(e.key.toLowerCase())) return;
    e.preventDefault();
    e.stopPropagation();
    const types = e.key.length === 1 && !shortcut;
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
    if (inputType.startsWith("deleteContent")) press("Backspace", 8);
    else if (text === "\n") press("Enter", 13, "\r");
    else if (text) send({ type: "text", text });
    field.value = SENTINEL;
  };

  const answer = (accept: boolean) => {
    send({ type: "answer", accept, text: answerText });
    focus();
  };
  const choose = (list: Choices, index: number) => {
    press("Escape", 27); // closes the list that Chrome opened out of sight
    send({ type: "choose", x: list.x, y: list.y, index });
    setChoices(null);
    focus();
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-center gap-0.5 px-2 py-1">
        <button type="button" aria-label="Back" onClick={() => send({ type: "go", to: "back" })} className="nb-tool-btn">
          <ArrowLeft className="h-3.5 w-3.5" />
        </button>
        <button type="button" aria-label="Forward" onClick={() => send({ type: "go", to: "forward" })} className="nb-tool-btn">
          <ArrowRight className="h-3.5 w-3.5" />
        </button>
        <button type="button" aria-label="Load again" onClick={() => send({ type: "go", to: "again" })} className="nb-tool-btn">
          <RefreshCw className={`h-3.5 w-3.5 ${now?.loading ? "animate-spin" : ""}`} />
        </button>
        <span data-private-preview-address className="min-w-0 flex-1 truncate px-1.5 font-mono text-[11px] text-[var(--fg-muted)]">
          {now?.address}
        </span>
      </div>
      <div ref={roomRef} className="relative min-h-0 flex-1 overflow-hidden border-t border-[var(--border)]">
        <canvas
          ref={canvasRef}
          role="img"
          aria-label={`Page: ${title}`}
          onContextMenu={(e) => e.preventDefault()}
          onMouseDown={onMouseDown}
          onMouseMove={onMouseMove}
          onPointerDown={(e) => (touchRef.current = e.pointerType === "touch" ? { x: e.clientX, y: e.clientY } : null)}
          onPointerMove={onPointerMove}
          className={`absolute left-0 top-0 max-w-full touch-none select-none ${link === "live" ? "" : "opacity-60"} ${focused ? "outline outline-1 -outline-offset-1 outline-[var(--accent)]" : ""}`}
          style={{ width: "100%" }}
        />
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

        {(link !== "live" || now?.crashed) && (
          <p role="status" className="nb-glass-popover absolute bottom-4 left-1/2 -translate-x-1/2 whitespace-nowrap rounded-full px-3 py-1 text-[11px] text-[var(--fg-muted)]">
            {now?.crashed ? "The page stopped. Load it again." : link === "lost" ? "Lost the page. Trying again…" : "Loading…"}
          </p>
        )}

        {choices && now && (
          <div
            role="listbox"
            aria-label="Choices"
            onKeyDown={(e) => {
              const items = Array.from(e.currentTarget.querySelectorAll("button"));
              const step = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
              if (step) {
                e.preventDefault();
                items[(items.indexOf(document.activeElement as HTMLButtonElement) + step + items.length) % items.length]?.focus();
              } else if (e.key === "Escape") {
                e.stopPropagation();
                press("Escape", 27);
                setChoices(null);
                focus();
              }
            }}
            style={{ left: `${(choices.left / now.width) * 100}%`, top: `${Math.min(choices.bottom / now.height, 0.6) * 100}%`, minWidth: Math.max(choices.width, 140) }}
            className="nb-pop nb-glass-popover absolute z-10 max-h-[40%] max-w-full overflow-y-auto rounded-xl p-1 text-[12px]"
          >
            {choices.options.map((option, index) => (
              <button
                key={index}
                type="button"
                role="option"
                aria-selected={index === choices.selected}
                autoFocus={index === choices.selected}
                onClick={() => choose(choices, index)}
                className="block w-full truncate rounded-lg px-2.5 py-1 text-left hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] aria-selected:text-[var(--accent)] touch:min-h-11"
              >
                {option || "\u00a0"}
              </button>
            ))}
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
            className="nb-pop absolute left-1/2 top-6 w-[min(340px,calc(100%-24px))] -translate-x-1/2 space-y-3 rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal)] p-3.5 text-[12.5px]"
          >
            <p className="text-[11px] text-[var(--fg-subtle)]">The page asks</p>
            <p className="max-h-40 overflow-y-auto whitespace-pre-wrap [overflow-wrap:anywhere]">
              {question.message || (question.kind === "beforeunload" ? "Leave this page? What you entered may not be saved." : "")}
            </p>
            {question.kind === "prompt" && (
              <input autoFocus aria-label="Answer" value={answerText} onChange={(e) => setAnswerText(e.target.value)} className={`${FIELD} h-8 w-full touch:h-11`} />
            )}
            <div className="flex justify-end gap-2">
              {question.kind !== "alert" && (
                <button type="button" onClick={() => answer(false)} className={QUIET}>
                  {question.kind === "beforeunload" ? "Stay" : "Cancel"}
                </button>
              )}
              <button type="submit" autoFocus={question.kind !== "prompt"} className={PRIMARY}>
                {question.kind === "beforeunload" ? "Leave" : "OK"}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}
