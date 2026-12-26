import { useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type Ref } from "react";
import { createPortal } from "react-dom";
import { Sparkles } from "lucide-react";
import { closeBrackets, closeBracketsKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab, isolateHistory } from "@codemirror/commands";
import { bracketMatching, indentOnInput, indentUnit } from "@codemirror/language";
import { gotoLine, highlightSelectionMatches, openSearchPanel, search, searchKeymap } from "@codemirror/search";
import { Annotation, Compartment, EditorSelection, EditorState, Prec, StateEffect, StateField, Transaction } from "@codemirror/state";
import {
  Decoration, EditorView, drawSelection, dropCursor, highlightActiveLine, highlightActiveLineGutter, highlightSpecialChars, keymap, lineNumbers,
} from "@codemirror/view";
import { errorText } from "../api";
import { commentActions, placeOf, type ReviewComment } from "../review/comments";
import { CommentCard, NewComment } from "../review/CommentCard";
import { keysHere } from "../shortcuts";
import type { LspDiagnostic } from "./codeApi";
import { currentText, finish, look, savedPlace } from "./documents";
import { editorComments, selectedLines, showCards, type Slots } from "./editorComments";
import { editorDiagnostics, showDiagnostics } from "./editorDiagnostics";
import { editorLook } from "./editorLook";
import { findPanel } from "./findPanel";
import { InlineEditWidget } from "./InlineEditWidget";
import {
  cleanStreamingPreview, InlineEditError, inlineEditExtension, setInlineEditTarget, streamInlineEdit,
} from "./inlineEdit";
import { languageFor } from "./languages";
import type { FileTarget } from "./openFiles";
import { begunComments, restingEditors } from "./restingEditors";

export interface EditorHandle {
  find: () => void;
  goToLine: () => void;
  comment: () => void;
}

let editsBegun = 0;

interface InlineEditSession {
  /** Another one for every ⌘K, so its box starts anew and takes the keyboard. */
  id: number;
  from: number;
  to: number;
  original: string;
  prompt: string;
  streaming: boolean;
  streamRaw: string;
  proposed: string | null;
  /** The proposal that is being refined. It comes back when that fails or is stopped. */
  before: string | null;
  error: string | null;
  stale: boolean;
}

const linesOf = (state: EditorState, from: number, to: number) =>
  to <= state.doc.lines ? state.doc.sliceString(state.doc.line(from).from, state.doc.line(to).to) : null;

interface SelectionPill {
  top: number;
  left: number;
}

function measureSelectionPill(view: EditorView, container: HTMLElement | null): SelectionPill | null {
  const { from, to, empty } = view.state.selection.main;
  if (empty || to <= from) return null;
  const boxRect = container?.getBoundingClientRect();
  if (!boxRect || boxRect.width === 0) return { top: 8, left: 12 };
  const coords = view.coordsAtPos(from);
  if (!coords) return { top: 8, left: Math.max(12, Math.round(boxRect.width - 168)) };
  const rawTop = coords.top - boxRect.top - 34;
  const top = rawTop >= 6 ? rawTop : Math.min(Math.max(6, coords.bottom - boxRect.top + 6), Math.max(6, boxRect.height - 38));
  const left = Math.min(Math.max(12, coords.left - boxRect.left), Math.max(12, boxRect.width - 168));
  return { top: Math.round(top), left: Math.round(left) };
}

/** Marks text that came from the file, not from someone typing. */
const fromFile = Annotation.define<boolean>();
const language = new Compartment();
const wrapping = new Compartment();
const access = new Compartment();
const extras = new Compartment();

const setTarget = StateEffect.define<{ from: number; to: number } | null>();
/** The lines a link pointed to, until something is typed. */
const target = StateField.define({
  create: () => Decoration.none,
  update(shown, { docChanged, effects, newDoc }) {
    for (const effect of effects) {
      if (!effect.is(setTarget)) continue;
      const lines = effect.value;
      if (!lines) return Decoration.none;
      const line = Decoration.line({ class: "nb-target-line" });
      return Decoration.set(Array.from({ length: lines.to - lines.from + 1 }, (_, n) => line.range(newDoc.line(lines.from + n).from)));
    }
    return docChanged ? Decoration.none : shown;
  },
  provide: (field) => EditorView.decorations.from(field),
});

/** What one press of Tab adds: whatever the file uses already. */
function indentationOf(text: string): string {
  const start = text.slice(0, 20_000);
  if (/^\t/m.test(start)) return "\t";
  const steps = [...start.matchAll(/^( {2,8})\S/gm)].map((match) => match[1].length);
  return steps.length > 0 && Math.min(...steps) >= 4 ? "    " : "  ";
}

/** Replaces only the part that is different, so the cursor and the view stay where they are. */
function takeOver(view: EditorView, text: string, undoable: boolean) {
  const doc = view.state.toText(text);
  if (doc.eq(view.state.doc)) return;
  const before = view.state.doc.toString();
  const shorter = Math.min(before.length, text.length);
  let start = 0;
  while (start < shorter && before[start] === text[start]) start++;
  let end = 0;
  while (end < shorter - start && before[before.length - 1 - end] === text[text.length - 1 - end]) end++;
  view.dispatch({
    changes: { from: start, to: before.length - end, insert: text.slice(start, text.length - end) },
    annotations: [fromFile.of(true), Transaction.addToHistory.of(undoable)],
  });
}

const accessOf = (locked: boolean) => [
  EditorState.readOnly.of(locked),
  // Without this a phone opens its keyboard for a file that can't be edited.
  EditorView.editable.of(!locked),
  locked ? EditorView.contentAttributes.of({ tabindex: "0" }) : [],
];

export default function CodeEditor({
  docKey, name, path, revision, undoable, locked, wrap, scale, goTo, findFirst, draft, comments, diagnostics, onEdit, ref,
}: {
  docKey: string;
  name: string;
  /** From the project's folder, for comments. */
  path: string;
  /** Goes up when the text changed for another reason than typing here. */
  revision: number;
  undoable: boolean;
  locked: boolean;
  wrap: boolean;
  /** Times the usual size of the text. */
  scale: number;
  goTo?: FileTarget;
  /** Opens with the search. */
  findFirst: boolean;
  draft: string;
  comments: ReviewComment[];
  diagnostics?: LspDiagnostic[];
  onEdit: (read: () => string) => void;
  ref: Ref<EditorHandle>;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<EditorView | null>(null);
  const [slots] = useState<Slots>(() => new Map());
  const inlineSlotRef = useRef<HTMLElement | null>(null);
  const inlineAbortRef = useRef<AbortController | null>(null);
  /** Where the lines of the session are right now. The session itself only follows with the next drawing. */
  const inlineLines = useRef({ from: 1, to: 1 });
  const [, redraw] = useState(0);
  const [writing, setWriting] = useState<{ from: number; to: number } | null>(null);
  const [inlineSession, setInlineSession] = useState<InlineEditSession | null>(null);
  const [selectionPill, setSelectionPill] = useState<SelectionPill | null>(null);
  const typed = useRef("");
  const begun = useRef(writing);
  begun.current = writing;
  const actions = useMemo(() => commentActions(draft), [draft]);

  const openInlineEdit = (targetView?: EditorView | null) => {
    const editor = targetView ?? view;
    if (!editor || locked) return;
    const lines = selectedLines(editor);
    inlineAbortRef.current?.abort();
    inlineAbortRef.current = null;
    inlineLines.current = lines;
    setInlineSession({
      id: editsBegun++,
      ...lines,
      original: linesOf(editor.state, lines.from, lines.to)!,
      prompt: "",
      streaming: false,
      streamRaw: "",
      proposed: null,
      before: null,
      error: null,
      stale: false,
    });
    editor.dispatch({
      effects: EditorView.scrollIntoView(editor.state.doc.line(lines.from).from, { y: "nearest" }),
    });
  };

  const latest = useRef({ onEdit, locked, openInlineEdit });
  latest.current = { onEdit, locked, openInlineEdit };

  const syncSelectionPill = (editor: EditorView) => {
    const next = latest.current.locked ? null : measureSelectionPill(editor, box.current);
    setSelectionPill((prev) => {
      if (prev === next) return prev;
      if (prev && next && prev.top === next.top && prev.left === next.left) return prev;
      return next;
    });
  };

  // Its place can only be read while it is still on the page, which is too late for `useEffect`.
  useLayoutEffect(() => {
    const kept = restingEditors.get(docKey);
    const text = currentText(docKey);
    const own = [
      EditorView.updateListener.of((update) => {
        if (update.selectionSet || update.docChanged || update.geometryChanged || update.viewportChanged) {
          syncSelectionPill(update.view);
        }
        if (update.docChanged) {
          // Lines that move while the model writes are still the same lines.
          const line = (at: number, side: -1 | 1) => update.state.doc.lineAt(update.changes.mapPos(at, side)).number;
          const old = update.startState.doc;
          const { from, to } = inlineLines.current;
          const lines = { from: line(old.line(Math.min(from, old.lines)).from, -1), to: line(old.line(Math.min(to, old.lines)).to, 1) };
          inlineLines.current = lines;
          setInlineSession((prev) => prev && { ...prev, ...lines });
        }
        if (!update.docChanged || update.transactions.some((change) => change.annotation(fromFile))) return;
        const { doc } = update.state;
        latest.current.onEdit(() => doc.toString());
      }),
      editorComments(slots, () => redraw((n) => n + 1), setWriting),
      inlineEditExtension(inlineSlotRef, () => redraw((n) => n + 1)),
      EditorView.contentAttributes.of({ "aria-label": `Text of ${name}` }),
      Prec.highest(
        keymap.of([
          {
            key: "Mod-k",
            run: (editor) => {
              if (latest.current.locked) return false;
              latest.current.openInlineEdit(editor);
              return true;
            },
          },
        ]),
      ),
      keymap.of([{ key: "Mod-Alt-m", run: (editor) => (setWriting(selectedLines(editor)), true) }]),
    ];
    const state =
      kept?.state ??
      EditorState.create({
        doc: text,
        extensions: [
          extras.of(own),
          editorDiagnostics(),
          lineNumbers(),
          highlightActiveLineGutter(),
          highlightSpecialChars(),
          history(),
          drawSelection(),
          dropCursor(),
          EditorState.allowMultipleSelections.of(true),
          indentOnInput(),
          indentUnit.of(indentationOf(text)),
          EditorState.tabSize.of(4),
          bracketMatching(),
          closeBrackets(),
          highlightActiveLine(),
          highlightSelectionMatches(),
          search({ top: true, createPanel: findPanel }),
          target,
          keymap.of([...closeBracketsKeymap, ...defaultKeymap, ...searchKeymap, ...historyKeymap, indentWithTab]),
          language.of([]),
          wrapping.of(wrap ? EditorView.lineWrapping : []),
          access.of(accessOf(locked)),
          editorLook,
        ],
      });
    const editor = new EditorView({ state, parent: box.current!, scrollTo: kept?.place });
    if (kept) editor.dispatch({ effects: extras.reconfigure(own) });
    void languageFor(name).then((found) => editor.dispatch({ effects: language.reconfigure(found) }));
    const comment = begunComments.get(docKey);
    if (comment) {
      const last = editor.state.doc.lines;
      const from = Math.min(comment.from, last);
      typed.current = comment.text;
      setWriting({ from, to: Math.min(comment.to, last) });
      if (!goTo?.from) editor.dispatch({ effects: EditorView.scrollIntoView(editor.state.doc.line(from).from, { y: "center" }) });
    }
    if (findFirst) openSearchPanel(editor);
    setView(editor);
    syncSelectionPill(editor);
    return () => {
      inlineAbortRef.current?.abort();
      inlineAbortRef.current = null;
      setInlineSession(null);
      setSelectionPill(null);
      if (begun.current && typed.current.trim()) begunComments.set(docKey, { ...begun.current, text: typed.current });
      else begunComments.delete(docKey);
      restingEditors.set(docKey, { state: editor.state, place: editor.scrollSnapshot() });
      editor.destroy();
      setView(null);
    };
  }, [docKey]);

  useEffect(() => {
    if (view) takeOver(view, currentText(docKey), undoable);
  }, [view, revision]);
  useEffect(() => {
    view?.dispatch({ effects: access.reconfigure(accessOf(locked)) });
    if (locked) setSelectionPill(null);
    else if (view) syncSelectionPill(view);
  }, [view, locked]);
  useEffect(() => view?.dispatch({ effects: wrapping.reconfigure(wrap ? EditorView.lineWrapping : []) }), [view, wrap]);

  // The lines have another height now, which the editor doesn't notice by itself.
  useEffect(() => view?.requestMeasure(), [view, scale]);

  useEffect(() => {
    if (!view || !goTo) return;
    if (goTo.from) {
      const from = Math.min(goTo.from, view.state.doc.lines);
      const to = Math.min(Math.max(goTo.to ?? from, from), view.state.doc.lines);
      const at = view.state.doc.line(from).from;
      view.dispatch({
        selection: EditorSelection.cursor(at),
        effects: [setTarget.of({ from, to }), EditorView.scrollIntoView(at, { y: "center" })],
      });
    }
    if (goTo.focus) view.focus();
  }, [view, goTo]);

  const places = useMemo(() => {
    if (!view) return [];
    const { doc } = view.state;
    const lines = { length: doc.lines, at: (line: number) => doc.line(line).text };
    const placed = comments.map((comment) => ({ id: comment.id, ...placeOf(comment, lines) }));
    return writing ? [...placed, { id: "new", ...writing }] : placed;
  }, [view, comments, writing, revision]);
  useEffect(() => {
    if (view) showCards(view, places);
  }, [view, places]);

  useEffect(() => {
    if (view) showDiagnostics(view, diagnostics ?? []);
  }, [view, diagnostics, revision]);

  const inlinePreview = inlineSession
    ? inlineSession.proposed !== null
      ? inlineSession.proposed
      : inlineSession.streaming
        ? cleanStreamingPreview(inlineSession.streamRaw)
        : null
    : null;
  const inlineId = inlineSession?.id ?? null;
  const inlineFrom = inlineSession?.from ?? null;
  const inlineTo = inlineSession?.to ?? null;
  const inlinePreviewing = Boolean(
    inlinePreview !== null && (inlineSession?.proposed !== null || inlinePreview.length > 0),
  );
  useEffect(() => {
    if (!view) return;
    view.dispatch({
      effects: setInlineEditTarget.of(
        inlineId !== null && inlineFrom !== null && inlineTo !== null ? { id: inlineId, from: inlineFrom, to: inlineTo, previewing: inlinePreviewing } : null,
      ),
    });
  }, [view, inlineId, inlineFrom, inlineTo, inlinePreviewing]);

  /** Whether the lines are still the ones the model was asked about. The proposal would replace something else otherwise. */
  const inlineLinesChanged = (session: InlineEditSession) =>
    !view || linesOf(view.state, inlineLines.current.from, inlineLines.current.to) !== session.original;
  const catchUp = async () => {
    await look(docKey);
    if (view) takeOver(view, currentText(docKey), false);
  };
  const latestSession = useRef(inlineSession);
  latestSession.current = inlineSession;
  const updateSession = (change: Partial<InlineEditSession>) => setInlineSession((prev) => prev && { ...prev, ...change });

  const runInlineEdit = async (prompt: string, refine?: { previous: string; instruction: string }) => {
    inlineAbortRef.current?.abort();
    const controller = new AbortController();
    inlineAbortRef.current = controller;
    const isCurrent = () => inlineAbortRef.current === controller;
    const before = refine?.previous ?? null;
    const fail = (error: string, stale = false) => isCurrent() && updateSession({ streaming: false, proposed: before, error, stale });
    updateSession({ prompt, streaming: true, streamRaw: "", proposed: null, before, error: null, stale: false });

    // The model reads the file, so that has to hold what was typed.
    const isSaved = await finish(docKey);
    const session = latestSession.current;
    const saved = savedPlace(docKey);
    if (!isCurrent() || !session || !saved) return;
    if (!isSaved) return fail("Your text isn’t saved yet, so the model can’t read it.");
    if (inlineLinesChanged(session)) return fail("", true);

    let answered = false;
    try {
      await streamInlineEdit(
        {
          project_id: saved.place.projectId,
          thread_id: saved.place.threadId ?? undefined,
          path: saved.path,
          start_line: inlineLines.current.from,
          end_line: inlineLines.current.to,
          prompt,
          base_sha: saved.version,
          previous_proposed: refine?.previous,
          follow_up: refine?.instruction,
        },
        {
          onDelta: (text) => isCurrent() && setInlineSession((prev) => prev && { ...prev, streamRaw: prev.streamRaw + text }),
          onDone: ({ replacement }) => {
            answered = true;
            if (isCurrent()) updateSession({ streaming: false, proposed: replacement });
          },
          onError: (message) => {
            answered = true;
            fail(message);
          },
        },
        controller.signal,
      );
      if (!answered) fail("The answer stopped halfway. Try again.");
    } catch (err) {
      if (err instanceof InlineEditError && err.stale) await catchUp();
      fail(errorText(err), err instanceof InlineEditError && err.stale);
    } finally {
      if (isCurrent()) inlineAbortRef.current = null;
    }
  };

  const stopInlineEdit = () => {
    inlineAbortRef.current?.abort();
    inlineAbortRef.current = null;
  };

  // Half an answer would replace all of the lines, so it is never offered.
  const handleInlineStop = () => {
    stopInlineEdit();
    setInlineSession((prev) => prev && { ...prev, streaming: false, proposed: prev.before });
  };

  const handleInlineReject = () => {
    stopInlineEdit();
    setInlineSession(null);
    view?.focus();
  };

  const handleInlineAccept = async () => {
    // Someone else may have changed the file since the editor last looked.
    await catchUp();
    const session = latestSession.current;
    if (!view || !session || session.proposed === null) return;
    if (inlineLinesChanged(session)) return updateSession({ stale: true });
    const { from } = view.state.doc.line(inlineLines.current.from);
    const { to } = view.state.doc.line(inlineLines.current.to);
    setInlineSession(null);
    view.dispatch({
      changes: { from, to, insert: session.proposed },
      selection: EditorSelection.cursor(from + session.proposed.length),
      // One undo takes back the whole edit and nothing else.
      annotations: isolateHistory.of("full"),
    });
    view.focus();
  };

  const handleInlineReload = async () => {
    await catchUp();
    if (!view) return;
    const original = linesOf(view.state, inlineLines.current.from, inlineLines.current.to)!;
    updateSession({ original, streamRaw: "", proposed: null, before: null, error: null, stale: false });
  };

  useImperativeHandle(
    ref,
    () => ({
      find: () => view && openSearchPanel(view),
      goToLine: () => view && gotoLine(view),
      comment: () => view && setWriting(selectedLines(view)),
    }),
    [view],
  );

  const done = () => {
    setWriting(null);
    view?.focus();
  };
  const cards = [...slots].map(([id, slot]) => {
    const comment = comments.find((other) => other.id === id);
    const card = comment ? (
      <CommentCard comment={comment} actions={actions} />
    ) : id === "new" && writing && view ? (
      <NewComment
        {...writing}
        typed={typed}
        onCancel={done}
        onSave={(words) => {
          const { doc } = view.state;
          const quote = doc.sliceString(doc.line(writing.from).from, doc.line(writing.to).to);
          actions.add({ path, ...writing, side: "new", quote, text: words });
          done();
        }}
      />
    ) : null;
    return createPortal(card, slot, id);
  });

  const inlinePortal =
    inlineSession && inlineSlotRef.current
      ? createPortal(
          <InlineEditWidget
            key={inlineSession.id}
            startLine={inlineSession.from}
            endLine={inlineSession.to}
            original={inlineSession.original}
            prompt={inlineSession.prompt}
            onPromptChange={(value) => setInlineSession((prev) => (prev ? { ...prev, prompt: value } : prev))}
            streaming={inlineSession.streaming}
            previewText={inlinePreview}
            hasProposal={inlineSession.proposed !== null}
            error={inlineSession.error}
            stale={inlineSession.stale}
            onSubmit={(text) => void runInlineEdit(text)}
            onFollowUp={(instruction) => void runInlineEdit(inlineSession.prompt, { previous: inlineSession.proposed!, instruction })}
            onStop={handleInlineStop}
            onAccept={() => void handleInlineAccept()}
            onReject={handleInlineReject}
            onReload={() => void handleInlineReload()}
          />,
          inlineSlotRef.current,
          "inline-edit",
        )
      : null;

  return (
    <div
      ref={box}
      data-code-editor={name}
      style={{ "--nb-file-scale": scale } as CSSProperties}
      // Keys the editor used are its own: ⌘D selects the next match here and doesn't open the changes.
      onKeyDown={(e) => e.defaultPrevented && e.stopPropagation()}
      className="relative h-full min-h-0 bg-[var(--code-bg)] font-mono"
    >
      {!locked && !inlineSession && selectionPill && (
        <button
          type="button"
          data-inline-edit-trigger="true"
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => openInlineEdit(view)}
          style={{ top: selectionPill.top, left: selectionPill.left }}
          className="nb-glass-chip nb-pop absolute z-20 inline-flex h-7 items-center gap-1.5 rounded-lg px-2.5 font-sans text-[11.5px] font-medium text-[var(--fg)] hover:border-[var(--border-strong)] hover:text-[var(--accent)] touch:h-11"
        >
          <Sparkles className="h-3 w-3 text-[var(--accent)]" />
          Edit with AI
          <kbd className="text-[10.5px] text-[var(--fg-muted)]">{keysHere("⌘K")}</kbd>
        </button>
      )}
      {cards}
      {inlinePortal}
    </div>
  );
}
