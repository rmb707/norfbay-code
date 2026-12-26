import { useEffect, useRef } from "react";
import { closeOnBack } from "../backButton";
import { layerIsOpen } from "../escapeLayers";

/**
 * A side panel shown over the page on small screens: takes focus while open,
 * closes on Escape (after any menu inside it) and gives focus back.
 */
export function useDrawer<T extends HTMLElement>(open: boolean, onClose: () => void) {
  const ref = useRef<T>(null);
  const close = useRef(onClose);
  close.current = onClose;

  useEffect(() => {
    if (!open) return;
    const before = document.activeElement as HTMLElement | null;
    ref.current?.focus({ preventScroll: true });
    const closed = closeOnBack(() => close.current());
    let nested = false;
    const onCapture = (e: KeyboardEvent) => {
      if (e.key === "Escape") nested = layerIsOpen(ref.current);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || nested) return;
      e.preventDefault();
      close.current();
    };
    window.addEventListener("keydown", onCapture, true);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onCapture, true);
      window.removeEventListener("keydown", onKey);
      closed();
      if (before?.isConnected) before.focus({ preventScroll: true });
    };
  }, [open]);

  return ref;
}
