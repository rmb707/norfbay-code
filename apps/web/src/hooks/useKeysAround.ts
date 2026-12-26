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
