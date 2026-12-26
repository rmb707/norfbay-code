import { RangeSet, StateEffect, StateField, type Extension, type Range } from "@codemirror/state";
import { Decoration, EditorView, GutterMarker, gutter, type DecorationSet } from "@codemirror/view";
import type { DiagnosticSeverity, LspDiagnostic } from "./codeApi";

const setDiagnostics = StateEffect.define<LspDiagnostic[]>();

const SEVERITY_RANK: Record<DiagnosticSeverity, number> = {
  error: 4,
  warning: 3,
  info: 2,
  hint: 1,
};

function markerKind(severity: DiagnosticSeverity): "error" | "warning" | "info" {
  if (severity === "error") return "error";
  if (severity === "warning") return "warning";
  return "info";
}

class DiagnosticMarker extends GutterMarker {
  constructor(
    readonly severity: DiagnosticSeverity,
    readonly tooltip: string,
  ) {
    super();
  }

  eq(other: GutterMarker): boolean {
    return other instanceof DiagnosticMarker && this.severity === other.severity && this.tooltip === other.tooltip;
  }

  toDOM(): HTMLElement {
    const kind = markerKind(this.severity);
    const dot = document.createElement("span");
    dot.className = `nb-diag-dot nb-diag-dot-${kind}`;
    dot.dataset.diagMarker = kind;
    dot.title = this.tooltip;
    dot.setAttribute("aria-label", this.tooltip);
    return dot;
  }
}

interface LineBucket {
  highest: DiagnosticSeverity;
  messages: string[];
}

function clampPosition(doc: EditorView["state"]["doc"], lineNo: number, column: number): number {
  const safeLineNo = Math.min(Math.max(1, Math.trunc(lineNo || 1)), doc.lines);
  const line = doc.line(safeLineNo);
  const safeCol = Math.max(1, Math.trunc(column || 1));
  return Math.min(line.from + (safeCol - 1), line.to);
}

function buildDiagnosticDecorations(
  doc: EditorView["state"]["doc"],
  items: LspDiagnostic[],
): { decorations: DecorationSet; markers: RangeSet<GutterMarker> } {
  if (doc.lines === 0 || items.length === 0) {
    return { decorations: Decoration.none, markers: RangeSet.empty };
  }

  const byLine = new Map<number, LineBucket>();
  const marks: Array<{ from: number; to: number; severity: DiagnosticSeverity }> = [];

  for (const item of items) {
    const lineNo = Math.min(Math.max(1, Math.trunc(item.line || 1)), doc.lines);
    const line = doc.line(lineNo);
    const label = item.source ? `${item.message} (${item.source})` : item.message;

    const existing = byLine.get(lineNo);
    if (existing) {
      existing.messages.push(label);
      if (SEVERITY_RANK[item.severity] > SEVERITY_RANK[existing.highest]) {
        existing.highest = item.severity;
      }
    } else {
      byLine.set(lineNo, { highest: item.severity, messages: [label] });
    }

    const from = clampPosition(doc, lineNo, item.column);
    let to = from;
    if (item.end_line !== null && item.end_column !== null && item.end_line >= lineNo) {
      to = clampPosition(doc, item.end_line, item.end_column);
    } else if (from < line.to) {
      to = line.to;
    }

    if (to <= from && line.to > line.from) {
      const clampedFrom = Math.min(Math.max(line.from, from), line.to - 1);
      marks.push({ from: clampedFrom, to: clampedFrom + 1, severity: item.severity });
    } else if (to > from) {
      marks.push({ from, to, severity: item.severity });
    }
  }

  const decoRanges: Array<Range<Decoration>> = [];
  const markerRanges: Array<Range<GutterMarker>> = [];

  for (const [lineNo, bucket] of byLine.entries()) {
    const line = doc.line(lineNo);
    const kind = markerKind(bucket.highest);
    if (kind === "error" || kind === "warning") {
      decoRanges.push(Decoration.line({ class: `nb-diag-line-${kind}` }).range(line.from));
    }
    markerRanges.push(new DiagnosticMarker(bucket.highest, bucket.messages.join("\n")).range(line.from));
  }

  for (const mark of marks) {
    const kind = markerKind(mark.severity);
    if (kind === "error" || kind === "warning") {
      decoRanges.push(Decoration.mark({ class: `nb-diag-mark-${kind}` }).range(mark.from, mark.to));
    }
  }

  return {
    decorations: Decoration.set(decoRanges, true),
    markers: RangeSet.of(markerRanges, true),
  };
}

const diagnosticDecorations = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(shown, { changes, effects, newDoc }) {
    let next = shown.map(changes);
    for (const effect of effects) {
      if (effect.is(setDiagnostics)) {
        next = buildDiagnosticDecorations(newDoc, effect.value).decorations;
      }
    }
    return next;
  },
  provide: (field) => EditorView.decorations.from(field),
});

const diagnosticMarkers = StateField.define<RangeSet<GutterMarker>>({
  create: () => RangeSet.empty,
  update(shown, { changes, effects, newDoc }) {
    let next = shown.map(changes);
    for (const effect of effects) {
      if (effect.is(setDiagnostics)) {
        next = buildDiagnosticDecorations(newDoc, effect.value).markers;
      }
    }
    return next;
  },
});

const diagnosticTheme = EditorView.baseTheme({
  ".nb-diag-gutter": {
    width: "14px",
    minWidth: "14px",
  },
  ".nb-diag-gutter .cm-gutterElement": {
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
  },
  ".nb-diag-dot": {
    display: "inline-block",
    width: "7px",
    height: "7px",
    borderRadius: "9999px",
    cursor: "help",
  },
  ".nb-diag-dot-error": {
    backgroundColor: "var(--danger)",
  },
  ".nb-diag-dot-warning": {
    backgroundColor: "var(--warning)",
  },
  ".nb-diag-dot-info": {
    backgroundColor: "var(--fg-subtle)",
  },
  ".nb-diag-line-error": {
    backgroundColor: "color-mix(in srgb, var(--danger) 8%, transparent)",
  },
  ".nb-diag-line-warning": {
    backgroundColor: "color-mix(in srgb, var(--warning) 8%, transparent)",
  },
  ".nb-diag-mark-error": {
    textDecoration: "underline wavy var(--danger)",
    textUnderlineOffset: "2px",
  },
  ".nb-diag-mark-warning": {
    textDecoration: "underline wavy var(--warning)",
    textUnderlineOffset: "2px",
  },
});

/** CodeMirror extension showing inline underlines, line highlights and gutter dots for diagnostics. */
export function editorDiagnostics(): Extension {
  return [
    diagnosticDecorations,
    diagnosticMarkers,
    diagnosticTheme,
    gutter({
      class: "nb-diag-gutter",
      markers: (view) => view.state.field(diagnosticMarkers),
    }),
  ];
}

/** Replace the diagnostics shown in a CodeMirror view. */
export function showDiagnostics(view: EditorView, diagnostics: LspDiagnostic[]): void {
  view.dispatch({ effects: setDiagnostics.of(diagnostics) });
}
