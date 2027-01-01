import { useLayoutEffect, useRef } from "react";

/** The steps in which things are hidden, see index.css. The last three only come when even a cut name has no room. */
const STEPS = 7;
const LAST = 10;

/**
 * Hides as little of a row as it takes to show the text marked `data-fit-name` in full. Widths alone can't
 * decide that, because names and labels differ a lot in length. A very long name is cut in the end.
 */
export function useRowFit<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  useLayoutEffect(() => {
    const row = ref.current;
    if (!row) return;
    const cut = () => {
      const name = row.querySelector<HTMLElement>("[data-fit-name]");
      if (!name?.parentElement) return false;
      const { scrollWidth, clientWidth } = name.parentElement;
      return scrollWidth > clientWidth || (name.scrollWidth > name.clientWidth && name.clientWidth < parseFloat(getComputedStyle(name).maxWidth));
    };
    /** The name reaches over what stands next to its button, whose own padding keeps the last pixels apart. */
    const covers = () => {
      const name = row.querySelector("[data-fit-name]");
      if (!name) return false;
      const parts = [...row.children].flatMap((part) => (part.contains(name) ? [...part.children] : [part]));
      const next = parts
        .slice(parts.findIndex((part) => part.contains(name)) + 1)
        .map((part) => part.getBoundingClientRect())
        .find((box) => box.width > 0);
      return next !== undefined && name.getBoundingClientRect().right > next.left + 4;
    };
    const fit = () => {
      row.dataset.fit = "";
      // The compact phone row has fixed controls and gives all remaining space to text.
      if (row.hasAttribute("data-one-line") && getComputedStyle(row).display === "contents") return;
      for (let step = 1; step <= STEPS; step++) {
        if (!cut()) return;
        row.dataset.fit += ` ${step}`;
      }
      if (!cut()) return;
      for (let step = STEPS + 1; step <= LAST && covers(); step++) row.dataset.fit += ` ${step}`;
    };
    const size = new ResizeObserver(fit);
    size.observe(row);
    const labels = new MutationObserver(fit);
    labels.observe(row, { childList: true, characterData: true, subtree: true, attributeFilter: ["data-one-line", "data-usage-kind", "data-usage-alert"] });
    fit();
    return () => {
      size.disconnect();
      labels.disconnect();
    };
  }, []);
  return ref;
}
