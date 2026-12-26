import type { EditorState, StateEffect } from "@codemirror/state";

/** Undo steps, selection and place of files that are open but not on screen. */
export const restingEditors = new Map<string, { state: EditorState; place: StateEffect<unknown> }>();

/** Comments that were begun and not added yet, by file. They are there again when the file is opened the next time. */
export const begunComments = new Map<string, { from: number; to: number; text: string }>();
