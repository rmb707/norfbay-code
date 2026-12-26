import type { KeyboardEvent } from "react";

/** Left and Right move between the tabs of a `role="tablist"`. */
export function moveBetweenTabs(e: KeyboardEvent<HTMLElement>) {
  const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
  const tabs = Array.from(e.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]'));
  const at = tabs.indexOf(document.activeElement as HTMLElement);
  if (!step || at < 0) return;
  e.preventDefault();
  const next = tabs[(at + step + tabs.length) % tabs.length];
  next.focus();
  next.click();
}

/** Keeps `data-more` of something that scrolls sideways up to date: on which sides there is more, where it then fades out. */
export function fadeAtMore(list: HTMLElement | null, resized?: () => void) {
  if (!list) return;
  const say = () => {
    const sides = [list.scrollLeft > 1 && "left", list.scrollLeft + list.clientWidth < list.scrollWidth - 1 && "right"];
    list.dataset.more = sides.filter(Boolean).join(" ");
  };
  const watch = new ResizeObserver(() => {
    resized?.();
    say();
  });
  watch.observe(list); // Which also calls it right away.
  list.addEventListener("scroll", say, { passive: true });
  return () => {
    watch.disconnect();
    list.removeEventListener("scroll", say);
  };
}

/** A row of tabs that is too narrow for all of them shows the open one, also when it gets narrower later. */
export const keepTabInView = (list: HTMLElement | null) =>
  fadeAtMore(list, () => list!.querySelector('[role="tab"][aria-selected="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" }));
