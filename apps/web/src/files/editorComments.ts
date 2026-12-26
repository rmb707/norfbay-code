import { StateEffect, StateField, type Extension } from "@codemirror/state";
import { Decoration, EditorView, GutterMarker, ViewPlugin, WidgetType, gutter, type DecorationSet } from "@codemirror/view";

/** A card under some lines. React draws what is in it. */
export interface CardPlace {
  id: string;
  from: number;
  to: number;
}
/** Where the cards on screen are, by id. */
export type Slots = Map<string, HTMLElement>;

const setCards = StateEffect.define<CardPlace[]>();
const setHovered = StateEffect.define<number>();

class Card extends WidgetType {
  constructor(
    readonly id: string,
    private readonly slots: Slots,
    private readonly onSlots: () => void,
  ) {
    super();
  }
  eq(other: Card) {
    return other.id === this.id;
  }
  get estimatedHeight() {
    return 76;
  }
  ignoreEvent() {
    return true;
  }
  toDOM(view: EditorView) {
    const dom = document.createElement("div");
    // The margins of the card have to count in its height, or the line numbers below it are off.
    dom.className = "flow-root font-sans";
    dom.contentEditable = "false";
    // The editor plans its lines by the height of everything between them.
    const watch = new ResizeObserver(() => view.requestMeasure());
    watch.observe(dom);
    this.slots.set(this.id, dom);
    window.queueMicrotask(this.onSlots);
    return dom;
  }
  destroy(dom: HTMLElement) {
    if (this.slots.get(this.id) !== dom) return;
    this.slots.delete(this.id);
    window.queueMicrotask(this.onSlots);
  }
}

class AddMarker extends GutterMarker {
  toDOM() {
    const dot = document.createElement("span");
    dot.className = "mt-[2px] flex h-4 w-4 items-center justify-center rounded bg-[var(--accent)] text-[13px] leading-none text-[var(--accent-fg)] touch:h-6 touch:w-6";
    dot.textContent = "+";
    dot.title = "Comment on this line. Drag for several.";
    dot.dataset.fileComment = "true";
    return dot;
  }
}
const ADD = new AddMarker();

const hovered = StateField.define<number>({
  create: () => 0,
  update: (line, { effects }) => effects.reduce((at, effect) => (effect.is(setHovered) ? effect.value : at), line),
});

/** The lines someone means: those that are selected, without a last one the selection only touches. */
export function selectedLines(view: EditorView): { from: number; to: number } {
  const { from, to } = view.state.selection.main;
  const first = view.state.doc.lineAt(from);
  const last = view.state.doc.lineAt(to);
  return { from: first.number, to: to > from && to === last.from ? last.number - 1 : last.number };
}

/** Comments under the lines of a file, and a plus in the margin to add one. */
export function editorComments(slots: Slots, onSlots: () => void, onAdd: (lines: { from: number; to: number }) => void): Extension {
  const cards = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(shown, { changes, effects, newDoc }) {
      shown = shown.map(changes);
      for (const effect of effects) {
        if (!effect.is(setCards)) continue;
        shown = Decoration.set(
          effect.value.flatMap(({ id, from, to }) => [
            ...Array.from({ length: to - from + 1 }, (_, n) => Decoration.line({ class: "nb-commented-line" }).range(newDoc.line(from + n).from)),
            Decoration.widget({ widget: new Card(id, slots, onSlots), block: true, side: 1 }).range(newDoc.line(to).to),
          ]),
          true,
        );
      }
      return shown;
    },
    provide: (field) => EditorView.decorations.from(field),
  });

  /** From the line where the mouse went down to the one it is at, as a selection. */
  const drag = (view: EditorView, start: number) => {
    const select = (end: number) => {
      const [first, last] = [view.state.doc.line(Math.min(start, end)), view.state.doc.line(Math.max(start, end))];
      view.dispatch({ selection: { anchor: first.from, head: last.to } });
    };
    const lineAt = (y: number) => view.state.doc.lineAt(view.lineBlockAtHeight(y - view.documentTop).from).number;
    const onMove = (e: PointerEvent) => lineAt(e.clientY) !== start && select(lineAt(e.clientY));
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      onAdd(selectedLines(view));
    };
    const chosen = selectedLines(view);
    // Pressed inside a selection of several lines, it is about all of them.
    if (chosen.from === chosen.to || start < chosen.from || start > chosen.to) select(start);
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp, { once: true });
  };

  return [
    cards,
    hovered,
    ViewPlugin.define(() => ({}), {
      eventHandlers: {
        mousemove(event, view) {
          const block = view.lineBlockAtHeight(event.clientY - view.documentTop);
          const line = view.state.doc.lineAt(block.from).number;
          if (line !== view.state.field(hovered)) view.dispatch({ effects: setHovered.of(line) });
        },
        mouseleave(_, view) {
          if (view.state.field(hovered)) view.dispatch({ effects: setHovered.of(0) });
        },
      },
    }),
    gutter({
      class: "nb-comment-gutter",
      lineMarker: (view, block) => {
        const line = view.state.doc.lineAt(block.from).number;
        return line === (view.state.field(hovered) || (view.hasFocus && selectedLines(view).to)) ? ADD : null;
      },
      lineMarkerChange: (update) => update.selectionSet || update.focusChanged || update.startState.field(hovered) !== update.state.field(hovered),
      initialSpacer: () => ADD,
      domEventHandlers: {
        pointerdown(view, block, event) {
          if ((event as PointerEvent).button !== 0) return false;
          event.preventDefault();
          drag(view, view.state.doc.lineAt(block.from).number);
          return true;
        },
      },
    }),
  ];
}

export const showCards = (view: EditorView, places: CardPlace[]) => view.dispatch({ effects: setCards.of(places) });
