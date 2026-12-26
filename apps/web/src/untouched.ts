/** When someone last scrolled, pressed or typed something. */
let last = 0;
const note = (event: Event) => {
  // A key that is held down and the second press of a double click belong to what was done before.
  if (!(event as KeyboardEvent).repeat && (event as UIEvent).detail <= 1) last = performance.now();
};
for (const type of ["wheel", "touchmove", "mousedown", "keydown"]) globalThis.addEventListener(type, note, { capture: true, passive: true });

/** Whether the page was left alone since `time`. If not, scrolling to what has finished would take it away from under them. */
export const untouchedSince = (time: number) => last <= time;
