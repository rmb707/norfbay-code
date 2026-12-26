import { diff } from "@codemirror/merge";
import { StateEffect, StateField, type Extension } from "@codemirror/state";
import { Decoration, EditorView, WidgetType, type DecorationSet } from "@codemirror/view";

export interface InlineEditRequest {
  project_id: string;
  thread_id?: string;
  path: string;
  start_line: number;
  end_line: number;
  prompt: string;
  base_sha: string;
  previous_proposed?: string;
  follow_up?: string;
}

export interface InlineEditCallbacks {
  onDelta: (text: string) => void;
  onDone: (answer: { replacement: string }) => void;
  onError: (message: string) => void;
}

export class InlineEditError extends Error {
  constructor(
    message: string,
    /** The file changed after it was read. */
    readonly stale: boolean,
  ) {
    super(message);
  }
}

export interface InlineDiffLine {
  kind: "ctx" | "del" | "add";
  text: string;
  oldLine: number | null;
  newLine: number | null;
}

interface InlineEditTarget {
  /** Another one for every ⌘K. */
  id: number;
  from: number;
  to: number;
  previewing: boolean;
}

export const setInlineEditTarget = StateEffect.define<InlineEditTarget | null>();

function dispatchSseFrame(frame: string, callbacks: InlineEditCallbacks) {
  let eventName = "message";
  const dataLines: string[] = [];

  for (const rawLine of frame.split("\n")) {
    if (!rawLine || rawLine.startsWith(":")) continue;
    const colon = rawLine.indexOf(":");
    const field = colon === -1 ? rawLine : rawLine.slice(0, colon);
    let value = colon === -1 ? "" : rawLine.slice(colon + 1);
    if (value.startsWith(" ")) value = value.slice(1);
    if (field === "event") eventName = value;
    else if (field === "data") dataLines.push(value);
  }

  if (dataLines.length === 0) return;
  const data = JSON.parse(dataLines.join("\n"));
  if (eventName === "delta") callbacks.onDelta(data.text);
  else if (eventName === "done") callbacks.onDone(data);
  else if (eventName === "error") callbacks.onError(data.error);
}

/** Streams an inline edit proposal from the daemon over SSE. */
export async function streamInlineEdit(
  req: InlineEditRequest,
  callbacks: InlineEditCallbacks,
  signal?: AbortSignal,
): Promise<void> {
  const res = await fetch("/api/files/inline-edit", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Accept: "text/event-stream",
    },
    body: JSON.stringify(req),
    signal,
  });

  if (!res.ok) {
    const { error } = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
    throw new InlineEditError(error, res.status === 409);
  }

  const reader = res.body!.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let trailingCr = false;

  const consumeChunk = (chunk: string) => {
    let text = trailingCr ? `\r${chunk}` : chunk;
    trailingCr = false;
    // Hold a lone trailing \r until the next chunk so a split \r\n never becomes two line breaks.
    if (text.endsWith("\r")) {
      trailingCr = true;
      text = text.slice(0, -1);
    }
    buffer += text.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
    let sep = buffer.indexOf("\n\n");
    while (sep !== -1) {
      const frame = buffer.slice(0, sep);
      buffer = buffer.slice(sep + 2);
      if (frame.trim()) dispatchSseFrame(frame, callbacks);
      sep = buffer.indexOf("\n\n");
    }
  };

  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      if (value) consumeChunk(decoder.decode(value, { stream: true }));
    }
    const rest = decoder.decode();
    if (rest) consumeChunk(rest);
    if (trailingCr) {
      buffer += "\n";
      trailingCr = false;
    }
    if (buffer.trim()) {
      for (const frame of buffer.split("\n\n")) {
        if (frame.trim()) dispatchSseFrame(frame, callbacks);
      }
    }
  } finally {
    reader.releaseLock();
  }
}

/** Strips reasoning tags and an optional outer markdown code fence from streaming model output. */
export function cleanStreamingPreview(raw: string): string {
  if (!raw) return "";
  const normalized = raw.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  let text = normalized.replace(/^\s*<think>[\s\S]*?(?:<\/think>\n*|$)/i, "");

  // Hide an incomplete opening fence header (e.g. "```ts") before the first line of code arrives.
  if (/^[ \t]*```[^\n]*$/.test(text)) return "";

  const openFence = /^(?:\n)*[ \t]*```[^\n]*\n/;
  if (openFence.test(text)) {
    text = text.replace(openFence, "");
    if (/^```[ \t]*\n*$/.test(text)) return "";
    text = text.replace(/\n```[ \t]*\n*$/, "");
  }
  return text;
}

/** What a proposal takes away, adds and leaves, line by line. */
export function computeInlineDiff(original: string, proposed: string): InlineDiffLine[] {
  // Each different line becomes one letter, so that comparing the letters compares whole lines.
  const letters = new Map<string, string>();
  const spell = (lines: string[]) =>
    lines.map((line) => letters.get(line) ?? letters.set(line, String.fromCharCode(letters.size)).get(line)!).join("");
  // Without any text there is no line, not an empty one.
  const old = original ? original.split("\n") : [];
  const next = proposed ? proposed.split("\n") : [];

  const lines: InlineDiffLine[] = [];
  let a = 0;
  let b = 0;
  const same = (until: number) => {
    for (; a < until; a++, b++) lines.push({ kind: "ctx", text: old[a], oldLine: a + 1, newLine: b + 1 });
  };
  for (const { fromA, toA, toB } of diff(spell(old), spell(next))) {
    same(fromA);
    for (; a < toA; a++) lines.push({ kind: "del", text: old[a], oldLine: a + 1, newLine: null });
    for (; b < toB; b++) lines.push({ kind: "add", text: next[b], oldLine: null, newLine: b + 1 });
  }
  same(old.length);
  return lines;
}

class InlineEditSlotWidget extends WidgetType {
  private observer: ResizeObserver | null = null;

  constructor(
    private readonly id: number,
    private readonly slotRef: { current: HTMLElement | null },
    private readonly onSlotChange: () => void,
  ) {
    super();
  }

  /** The same box for as long as it is about the same edit: another one would take the keyboard from what is being typed. */
  eq(other: InlineEditSlotWidget) {
    return other.id === this.id;
  }

  get estimatedHeight() {
    return 140;
  }

  ignoreEvent() {
    return true;
  }

  toDOM(view: EditorView) {
    const dom = document.createElement("div");
    dom.className = "flow-root font-sans";
    dom.contentEditable = "false";
    // As wide as what can be seen of the text, also when a line is longer. Otherwise its buttons are out of reach.
    dom.style.position = "sticky";
    const fit = () => {
      const margin = view.contentDOM.offsetLeft;
      dom.style.left = `${margin}px`;
      dom.style.width = `${view.scrollDOM.clientWidth - margin}px`;
      view.requestMeasure();
    };
    this.observer = new ResizeObserver(fit);
    this.observer.observe(dom);
    this.observer.observe(view.scrollDOM);
    this.slotRef.current = dom;
    window.queueMicrotask(this.onSlotChange);
    return dom;
  }

  destroy(dom: HTMLElement) {
    this.observer?.disconnect();
    this.observer = null;
    if (this.slotRef.current !== dom) return;
    this.slotRef.current = null;
    window.queueMicrotask(this.onSlotChange);
  }
}

/** Highlights target lines and mounts a portal slot directly above the selected range. */
export function inlineEditExtension(
  slotRef: { current: HTMLElement | null },
  onSlotChange: () => void,
): Extension {
  const field = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(shown, { changes, effects, newDoc }) {
      shown = shown.map(changes);
      for (const effect of effects) {
        if (!effect.is(setInlineEditTarget)) continue;
        const target = effect.value;
        if (!target) {
          shown = Decoration.none;
          continue;
        }
        const from = Math.max(1, Math.min(target.from, newDoc.lines));
        const to = Math.max(from, Math.min(target.to, newDoc.lines));
        const lineClass = target.previewing ? "nb-inline-edit-target nb-inline-edit-replaced" : "nb-inline-edit-target";
        const lineDeco = Decoration.line({ class: lineClass });
        shown = Decoration.set(
          [
            Decoration.widget({
              widget: new InlineEditSlotWidget(target.id, slotRef, onSlotChange),
              block: true,
              side: -1,
            }).range(newDoc.line(from).from),
            ...Array.from({ length: to - from + 1 }, (_, n) => lineDeco.range(newDoc.line(from + n).from)),
          ],
          true,
        );
      }
      return shown;
    },
    provide: (f) => EditorView.decorations.from(f),
  });

  return field;
}
