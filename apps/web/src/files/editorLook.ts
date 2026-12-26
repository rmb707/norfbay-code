import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { tags } from "@lezer/highlight";

const colours = HighlightStyle.define([
  { tag: [tags.comment, tags.meta], color: "var(--syn-com)" },
  { tag: [tags.string, tags.regexp, tags.special(tags.string)], color: "var(--syn-str)" },
  { tag: [tags.number, tags.bool, tags.null, tags.atom, tags.escape], color: "var(--syn-num)" },
  { tag: [tags.keyword, tags.modifier, tags.operatorKeyword, tags.tagName, tags.processingInstruction], color: "var(--syn-kw)" },
  { tag: [tags.typeName, tags.className, tags.namespace, tags.propertyName, tags.definition(tags.propertyName)], color: "var(--syn-type)" },
  { tag: [tags.function(tags.variableName), tags.function(tags.propertyName), tags.macroName, tags.labelName], color: "var(--syn-fn)" },
  { tag: [tags.attributeName, tags.annotation], color: "var(--syn-attr)" },
  { tag: tags.heading, color: "var(--syn-kw)", fontWeight: "600" },
  { tag: [tags.link, tags.url], color: "var(--syn-fn)" },
  { tag: tags.strong, fontWeight: "600" },
  { tag: tags.emphasis, fontStyle: "italic" },
  { tag: tags.inserted, color: "var(--success)" },
  { tag: tags.deleted, color: "var(--danger)" },
]);

const theme = EditorView.theme({
  "&": { height: "100%", color: "var(--fg)", backgroundColor: "transparent", fontSize: "calc(12px * var(--nb-file-scale, 1))" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "inherit", lineHeight: "1.6", overflow: "auto" },
  ".cm-content": { padding: "8px 0 40vh", caretColor: "var(--accent)" },
  ".cm-line": { padding: "0 12px 0 6px" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--accent)", borderLeftWidth: "2px" },
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground": {
    background: "color-mix(in srgb, var(--accent) 26%, transparent)",
  },
  ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--fg) 4%, transparent)" },
  ".cm-gutters": { backgroundColor: "var(--code-bg)", color: "var(--fg-subtle)", border: "none" },
  ".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--fg)" },
  ".cm-lineNumbers .cm-gutterElement": { padding: "0 6px 0 4px", minWidth: "30px", fontSize: "0.92em", fontVariantNumeric: "tabular-nums" },
  "&.cm-focused .cm-matchingBracket": { backgroundColor: "color-mix(in srgb, var(--accent) 24%, transparent)", outline: "none" },
  "&.cm-focused .cm-nonmatchingBracket": { backgroundColor: "color-mix(in srgb, var(--danger) 24%, transparent)" },
  ".cm-selectionMatch": { backgroundColor: "color-mix(in srgb, var(--fg) 10%, transparent)" },
  ".cm-searchMatch": { backgroundColor: "color-mix(in srgb, #ffd60a 32%, transparent)" },
  ".cm-searchMatch.cm-searchMatch-selected": { backgroundColor: "#ffd60a", color: "#1c1c1e" },
  ".cm-panels": { backgroundColor: "transparent", color: "var(--fg)", border: "none", zIndex: "20" },
  ".cm-panels.cm-panels-top": { borderBottom: "1px solid var(--border)" },
  ".cm-specialChar": { color: "var(--danger)" },
  ".nb-target-line": { backgroundColor: "var(--accent-soft)" },
  ".nb-inline-edit-target": {
    backgroundColor: "var(--accent-soft)",
    boxShadow: "inset 2px 0 var(--accent)",
  },
  ".nb-inline-edit-replaced": {
    backgroundColor: "color-mix(in srgb, var(--danger) 10%, transparent)",
    boxShadow: "inset 2px 0 var(--danger)",
    opacity: "0.55",
    textDecoration: "line-through",
    textDecorationColor: "color-mix(in srgb, var(--danger) 55%, transparent)",
  },
  ".nb-commented-line": { boxShadow: "inset 2px 0 var(--accent)" },
  ".nb-comment-gutter": { width: "20px" },
  ".nb-comment-gutter .cm-gutterElement": { display: "flex", justifyContent: "center", cursor: "pointer" },
});

/** What the editor says in its own small forms and to screen readers. */
const words = EditorState.phrases.of({ go: "Go" });

export const editorLook = [theme, syntaxHighlighting(colours), words];
