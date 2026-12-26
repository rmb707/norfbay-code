/**
 * Window pixels per page pixel. While the app is zoomed, `getBoundingClientRect` and pointer
 * positions count window pixels, but the lengths set in styles are scaled again.
 */
export function pageScale(): number {
  const { body } = document;
  return body.getBoundingClientRect().width / body.offsetWidth || 1;
}
