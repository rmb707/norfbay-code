/**
 * Scrolls a list just far enough to show one of its rows. `scrollIntoView` also moves everything around the list, even a
 * page that can't be scrolled by hand.
 */
export function showInList(list: HTMLElement, row: Element) {
  const box = list.getBoundingClientRect();
  const at = row.getBoundingClientRect();
  const scale = box.width / list.offsetWidth || 1; // the app's own zoom
  const by = (start: number, end: number) => (start < 0 ? start : Math.max(0, Math.min(start, end))) / scale;
  list.scrollTop += by(at.top - box.top, at.bottom - box.bottom);
  list.scrollLeft += by(at.left - box.left, at.right - box.right);
}
