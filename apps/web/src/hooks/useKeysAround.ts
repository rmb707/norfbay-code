import { useEffect, useRef, type RefObject } from "react";

/** Hears the keys of the whole dialog or file view around `ref`: right after opening, the focus is on its frame. */
export function useKeysAround(ref: RefObject<HTMLElement | null>, hear: (e: KeyboardEvent) => void) {
  const latest = useRef(hear);
  latest.current = hear;
  useEffect(() => {
    const el = ref.current!;
    const around = el.closest<HTMLElement>("[role=dialog]") ?? el.closest<HTMLElement>("[data-file-view]") ?? el;
    const onKey = (e: KeyboardEvent) => latest.current(e);
    around.addEventListener("keydown", onKey);
    return () => around.removeEventListener("keydown", onKey);
  }, []);
}

/**
 * Hears the keys of the panel at `ref` that would reach nobody. When what had the keyboard goes away, such as a page that
 * stopped, the browser gives it to the whole window, although the person is still in the panel.
 */
export function useLostKeys(ref: RefObject<HTMLElement | null>, hear: (e: KeyboardEvent) => void) {
  const latest = useRef(hear);
  latest.current = hear;
  useEffect(() => {
    let isHere = false;
    const onMove = (e: Event) => (isHere = Boolean(ref.current?.contains(e.target as Node)));
    const onKey = (e: KeyboardEvent) => isHere && e.target === document.body && latest.current(e);
    document.addEventListener("focusin", onMove);
    document.addEventListener("pointerdown", onMove, true);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("focusin", onMove);
      document.removeEventListener("pointerdown", onMove, true);
      document.removeEventListener("keydown", onKey);
    };
  }, []);
}
