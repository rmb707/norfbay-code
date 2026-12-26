/**
 * What the list of threads does when it receives the focus itself. From the keyboard that is the open thread.
 * Safari and the Mac app focus the list instead of a pressed button, and then the list must stay where it is.
 */
export function focusInList(list: HTMLElement, pressed: Element | null) {
  if (pressed) pressed.closest<HTMLElement>("button")?.focus({ preventScroll: true });
  // Coming back to the window focuses the list again, without a key.
  else if (list.matches(":focus-visible")) {
    (list.querySelector<HTMLElement>("[data-nav-row][aria-current]") ?? list.querySelector<HTMLElement>("[data-nav-row]"))?.focus();
  }
}

/**
 * Brings a thread that was just opened into view, once its row is there. Answers with the thread that was brought
 * into view last: when its row moves or is drawn again, the list stays where the person scrolled it.
 */
export function revealThread(list: HTMLElement, threadId: string | null, revealed: string | null): string | null {
  if (!threadId || threadId === revealed) return threadId;
  const row = list.querySelector(`[data-thread-id="${CSS.escape(threadId)}"]`);
  if (!row) return null;
  row.scrollIntoView({ block: "nearest" });
  return threadId;
}

/** Rows in the order they were shown in before. One that is new goes where it belongs: before the row that follows it now. */
export function keepOrder<T>(now: T[], before: string[] | undefined, idOf: (row: T) => string): T[] {
  if (!before) return now;
  const places = new Map(before.map((id, at) => [id, at]));
  const kept = now.filter((row) => places.has(idOf(row))).sort((a, b) => places.get(idOf(a))! - places.get(idOf(b))!);
  for (let i = now.length - 1; i >= 0; i--) {
    if (places.has(idOf(now[i]))) continue;
    const next = i + 1 < now.length ? kept.indexOf(now[i + 1]) : kept.length;
    kept.splice(next, 0, now[i]);
  }
  return kept.every((row, i) => row === now[i]) ? now : kept;
}
