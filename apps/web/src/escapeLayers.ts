// Escape closes the topmost menu, popover or dialog. It must not also reach the
// "stop the running turn" shortcut. Some layers mark the event as handled and
// some don't, so the stop shortcut asks this module instead of trusting each one.

const LAYER = [
  '[role="menu"]',
  '[role="dialog"]',
  '[role="alertdialog"]',
  '[role="listbox"]',
  '.nb-pop:not([role="status"])',
].join(",");

function isVisible(el: Element): boolean {
  return el.getClientRects().length > 0;
}

/** Any menu, popover or dialog on screen, other than `except`. */
export function layerIsOpen(except?: Element | null): boolean {
  return Array.from(document.querySelectorAll(LAYER)).some((el) => el !== except && isVisible(el));
}

/** A menu or popover opened from this dialog, inside it or drawn over it. */
export function dialogHasPopover(dialog: Element): boolean {
  return Array.from(document.querySelectorAll('[role="menu"], .nb-pop:not([role="status"], [aria-modal="true"])')).some(
    (el) =>
      !el.contains(dialog) &&
      Boolean(
        dialog.compareDocumentPosition(el) &
          (Node.DOCUMENT_POSITION_CONTAINED_BY | Node.DOCUMENT_POSITION_FOLLOWING),
      ) &&
      isVisible(el),
  );
}

/**
 * Capture-phase snapshot of what Escape could close. Layers without a role are
 * found through their trigger's `aria-expanded`, or by the pressed element
 * (an inline editor) leaving the page.
 */
export function watchEscapeLayers(): { stop: () => void; claimed: (e: KeyboardEvent) => boolean } {
  let event: KeyboardEvent | null = null;
  let layerOpen = false;
  let expanded: Element[] = [];

  const onCapture = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    event = e;
    layerOpen = layerIsOpen();
    expanded = Array.from(document.querySelectorAll('[aria-expanded="true"]'));
  };
  window.addEventListener("keydown", onCapture, true);

  return {
    stop: () => window.removeEventListener("keydown", onCapture, true),
    claimed: (e) => {
      if (e.defaultPrevented) return true;
      if (e !== event) return false;
      const target = e.target instanceof Element ? e.target : null;
      return (
        layerOpen ||
        expanded.some((el) => !el.isConnected || el.getAttribute("aria-expanded") !== "true") ||
        (target !== null && !target.isConnected)
      );
    },
  };
}
