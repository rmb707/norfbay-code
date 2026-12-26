import { useEffect } from "react";

/** Smaller gaps come from browser bars sliding away, not from a keyboard. */
const MIN_KEYBOARD_HEIGHT = 80;

/** With less height than this, the message box and a line of the thread only just fit. */
const SHORT = 300;

/**
 * iOS lays the on-screen keyboard over the page instead of shrinking it. Publish the covered
 * height as `--nb-keyboard`, so the app ends where the keyboard starts. `data-short` marks the
 * little that is left above the keyboard of a phone on its side.
 */
export function useKeyboardInset() {
  useEffect(() => {
    const viewport = window.visualViewport;
    if (!viewport) return;
    const root = document.documentElement;
    const update = () => {
      // Pinch zoom shrinks the visible area as well.
      const pinched = viewport.scale > 1.01;
      root.toggleAttribute("data-short", !pinched && viewport.height < SHORT);
      const covered = pinched ? 0 : window.innerHeight - viewport.height;
      if (covered < MIN_KEYBOARD_HEIGHT) {
        root.style.removeProperty("--nb-keyboard");
        return;
      }
      const zoom = Number(root.style.zoom) || 1;
      root.style.setProperty("--nb-keyboard", `${Math.round(covered / zoom)}px`);
      // The page scrolled to reveal the field; the app now fits, so put it back.
      window.scrollTo(0, 0);
    };
    viewport.addEventListener("resize", update);
    return () => {
      viewport.removeEventListener("resize", update);
      root.style.removeProperty("--nb-keyboard");
      root.removeAttribute("data-short");
    };
  }, []);
}
