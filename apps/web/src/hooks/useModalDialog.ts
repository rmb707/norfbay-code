import { useEffect, useRef, type RefObject } from "react";
import { closeOnBack } from "../backButton";
import { hostWindow } from "../deepLinks";
import { dialogHasPopover } from "../escapeLayers";

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled]):not([type='hidden'])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  "[tabindex]:not([tabindex='-1'])",
  "[contenteditable='true']",
].join(", ");

/** Open dialogs, the newest last. Only that one reacts to Escape and Tab. */
const openDialogs: RefObject<HTMLElement | null>[] = [];

/** How many are open. When there are more than before, one lies over what was there. */
export const dialogsOpen = () => openDialogs.length;

const layerOf = (dialog: HTMLElement | null | undefined) => dialog?.closest<HTMLElement>(".nb-overlay") ?? dialog;
const heightOf = (layer: HTMLElement) => Number(getComputedStyle(layer).zIndex) || 0;

// Kept in the window around a split pane, where dialogs open for all of them.
const stage = (hostWindow() ?? window) as Window & { nbLastTyped?: number };
const isTextField = (target: EventTarget | null) =>
  target instanceof HTMLElement &&
  (target.isContentEditable || target.matches("textarea, input:not([type=checkbox]):not([type=radio]):not([type=button]):not([type=submit]):not([type=range])"));
window.addEventListener("keydown", (e) => {
  stage.nbLastTyped = isTextField(e.target) ? Date.now() : 0;
}, true);
window.addEventListener("input", (e) => {
  if (isTextField(e.target)) stage.nbLastTyped = Date.now();
}, true);
window.addEventListener("pointerdown", () => (stage.nbLastTyped = 0), true);
const isTyping = () => Date.now() - (stage.nbLastTyped ?? 0) < 1500;

/** For a dialog that opens by itself: it waits for a pause, or it would take the words someone is writing. Returns how to call it off. */
export function inAPause(open: () => void): () => void {
  if (!isTyping()) return open(), () => {};
  const timer = window.setInterval(() => {
    if (isTyping()) return;
    window.clearInterval(timer);
    open();
  }, 200);
  return () => window.clearInterval(timer);
}

/**
 * Presses the innermost Cancel of a dialog: a question, a form or a search marked with `data-escape`.
 * False when there is none, so Escape can close the dialog itself.
 */
export function cancelInnermost(dialog: HTMLElement | null): boolean {
  const cancel = [...(dialog?.querySelectorAll<HTMLElement>("[data-escape]") ?? [])].at(-1);
  cancel?.click();
  return Boolean(cancel);
}

/**
 * Unified Apple HIG / Raycast modal dialog hook:
 * - Saves previously focused element and restores it on close
 * - Moves initial focus to the given field, else to the dialog itself, so no button opens with a focus ring
 * - Traps Tab / Shift+Tab within the dialog
 * - Handles Escape cleanly with stopPropagation() so background turn-stop never fires accidentally
 * - Lies over those that were open before, and has the keys as long as it does
 */
export function useModalDialog<T extends HTMLElement = HTMLDivElement>({
  open = true,
  onClose,
  initialFocusRef,
  allowEscapeFromInputs = true,
  escapeLast = false,
}: {
  open?: boolean;
  onClose: () => void;
  initialFocusRef?: RefObject<HTMLElement | null>;
  allowEscapeFromInputs?: boolean;
  /** An editor, a search or an open comment inside gets the key first. */
  escapeLast?: boolean;
}) {
  const dialogRef = useRef<T>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  // Read while rendering: by the time effects run, a field with `autoFocus` has taken the focus.
  const opener = useRef<Element | null>(null);
  const wasOpen = useRef(false);
  if (open && !wasOpen.current) opener.current = document.activeElement;
  wasOpen.current = open;

  useEffect(() => {
    if (!open) return;
    const prevFocused = opener.current as HTMLElement | null;
    const layer = layerOf(dialogRef.current);
    const below = layerOf(openDialogs.at(-1)?.current);
    if (layer && below && layer !== below && heightOf(layer) <= heightOf(below)) layer.style.zIndex = String(heightOf(below) + 1);
    openDialogs.push(dialogRef);
    window.dispatchEvent(new Event("nb-dialog-opened"));
    const closed = closeOnBack(() => onCloseRef.current());

    // Now, not in the next frame: what is typed right after the shortcut belongs in this field.
    initialFocusRef?.current?.focus();
    const raf = window.requestAnimationFrame(() => {
      const container = dialogRef.current;
      if (!container) return;
      const active = document.activeElement;
      if (active && container.contains(active)) return;
      container.focus();
    });

    const onKeyDown = (e: KeyboardEvent) => {
      const container = dialogRef.current;
      if (!container || openDialogs.at(-1) !== dialogRef) return;
      // The document hears it after everything inside, the window before.
      if ((e.currentTarget === document) !== (escapeLast && e.key === "Escape")) return;

      if (e.key === "Escape") {
        if (e.defaultPrevented || e.isComposing || e.repeat || dialogHasPopover(container)) return;
        const target = e.target instanceof HTMLElement ? e.target : null;
        // A program in a terminal has its own use for the key.
        if (target?.closest(".xterm")) return;
        if (
          !allowEscapeFromInputs &&
          target &&
          (target.isContentEditable || target.closest("input, textarea, select, [role='combobox']"))
        ) {
          return;
        }
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
        return;
      }

      if (e.key === "Tab") {
        // An editor indents with it.
        if ((e.target as HTMLElement).isContentEditable) return;
        const focusables = Array.from(
          container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR),
        ).filter((el) => el.offsetParent !== null || el === document.activeElement);
        if (focusables.length === 0) {
          e.preventDefault();
          container.focus();
          return;
        }
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        const current = document.activeElement as HTMLElement | null;
        if (e.shiftKey) {
          if (!current || current === first || current === container || !container.contains(current)) {
            e.preventDefault();
            last.focus();
          }
        } else {
          if (!current || current === last || !container.contains(current)) {
            e.preventDefault();
            first.focus();
          }
        }
      }
    };

    window.addEventListener("keydown", onKeyDown, true);
    if (escapeLast) document.addEventListener("keydown", onKeyDown);
    return () => {
      window.cancelAnimationFrame(raf);
      openDialogs.splice(openDialogs.indexOf(dialogRef), 1);
      layer?.style.removeProperty("z-index");
      closed();
      window.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("keydown", onKeyDown);
      if (prevFocused && typeof prevFocused.focus === "function" && document.contains(prevFocused)) {
        // Unless another dialog opened in its place and took the focus.
        window.requestAnimationFrame(() => document.activeElement === document.body && prevFocused.focus());
      }
    };
  }, [open, initialFocusRef, allowEscapeFromInputs, escapeLast]);

  return dialogRef;
}
