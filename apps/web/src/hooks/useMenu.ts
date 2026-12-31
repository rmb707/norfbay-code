import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { closeOnBack } from "../backButton";
import { dialogsOpen } from "./useModalDialog";

/** A button that opens a menu: focus moves in, arrows walk the items, Escape or a click outside closes it. */
export function useMenu() {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    if (!open) return;
    const find = (selector: string) => menuRef.current?.querySelector<HTMLButtonElement>(selector);
    (find("[aria-selected='true']") ?? find("button:not([disabled])"))?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const close = () => setOpen(false);
    const closed = closeOnBack(close);
    const dialogs = dialogsOpen();
    const onDown = (e: MouseEvent) => {
      if (!wrapRef.current?.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => {
      // A question that something in the menu asks has the keys.
      if (dialogsOpen() > dialogs) return;
      // A nested control owns Escape and arrows until its list closes.
      if (wrapRef.current?.querySelector('[data-model-controls]')?.querySelector('[aria-expanded="true"]')) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        close();
        triggerRef.current?.focus();
      } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        const all = Array.from(
          menuRef.current?.querySelectorAll<HTMLButtonElement>("button:not([disabled])") ?? [],
        );
        if (all.length === 0) return;
        e.preventDefault();
        const step = e.key === "ArrowDown" ? 1 : -1;
        const at = all.indexOf(document.activeElement as HTMLButtonElement);
        all[(at + step + all.length) % all.length].focus();
      }
    };
    window.addEventListener("mousedown", onDown, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("nb-close-popovers", close);
    return () => {
      window.removeEventListener("mousedown", onDown, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("nb-close-popovers", close);
      closed();
    };
  }, [open]);

  return { open, setOpen, wrapRef, triggerRef, menuRef };
}

/**
 * Ref for a popover: slides it back when it would run past either side of the window, and lets it scroll when there
 * is less room above or below than it needs. On a start page that is the room up to where the page itself scrolls.
 */
export function keepOnScreen(el: HTMLElement | null) {
  const parent = el?.offsetParent?.getBoundingClientRect();
  if (!el || !parent) return;
  const scale = parent.width / (el.offsetParent as HTMLElement).offsetWidth || 1; // the app's own zoom
  const left = parent.left / scale + el.offsetLeft;
  const past = left + el.offsetWidth - (window.innerWidth / scale - 8);
  if (past > 0) el.style.marginLeft = `${-past}px`;
  else if (left < 8) el.style.marginRight = `${left - 8}px`;

  let frame = el.offsetParent!.parentElement;
  while (frame && getComputedStyle(frame).overflowY === "visible") frame = frame.parentElement;
  const room = frame?.getBoundingClientRect() ?? { top: 0, bottom: window.innerHeight };
  const top = parent.top / scale + el.offsetTop;
  const over = Math.max(Math.max(0, room.top) / scale + 8 - top, top + el.offsetHeight - (Math.min(window.innerHeight, room.bottom) / scale - 8));
  if (over > 0) Object.assign(el.style, { maxHeight: `${el.offsetHeight - over}px`, overflowY: "auto" });
}
