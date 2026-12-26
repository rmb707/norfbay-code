import { useEffect, useRef } from "react";
import { MergeView, unifiedMergeView } from "@codemirror/merge";
import { EditorState } from "@codemirror/state";
import { EditorView, lineNumbers } from "@codemirror/view";
import { editorLook } from "./editorLook";
import { languageFor } from "./languages";

/** Narrower than this, two columns of text would break every line. */
const TWO_COLUMNS = 620;

/** What the file holds now and what was typed here, one next to the other or one after the other. */
export default function CompareTexts({ name, theirs, mine }: { name: string; theirs: string; mine: string }) {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const parent = box.current!;
    let shown: { destroy: () => void } | undefined;
    let gone = false;
    void languageFor(name).then((language) => {
      if (gone) return;
      const extensions = [lineNumbers(), EditorState.readOnly.of(true), EditorView.editable.of(false), EditorView.lineWrapping, language, editorLook];
      const folded = { collapseUnchanged: { margin: 3, minSize: 6 } };
      shown =
        parent.clientWidth >= TWO_COLUMNS
          ? new MergeView({ a: { doc: theirs, extensions }, b: { doc: mine, extensions }, parent, ...folded })
          : new EditorView({ doc: mine, extensions: [extensions, unifiedMergeView({ original: theirs, mergeControls: false, ...folded })], parent });
    });
    return () => {
      gone = true;
      shown?.destroy();
    };
  }, [name, theirs, mine]);
  return (
    <div className="flex h-full min-h-0 flex-col bg-[var(--code-bg)]">
      <p className="flex shrink-0 gap-4 border-b border-[var(--border)] px-3 py-1.5 text-[11.5px] text-[var(--fg-muted)]">
        <span><span className="mr-1.5 inline-block h-2 w-2 rounded-full bg-[var(--danger)]" />In the file now</span>
        <span><span className="mr-1.5 inline-block h-2 w-2 rounded-full bg-[var(--success)]" />Yours</span>
      </p>
      <div ref={box} className="min-h-0 flex-1 overflow-auto font-mono text-[12px] [&_.cm-content]:!pb-2" />
    </div>
  );
}
