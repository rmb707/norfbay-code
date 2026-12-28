import { useEffect, useSyncExternalStore } from "react";
import { api } from "../api";
import type { Bookmark } from "../types";

/** All parts of the panel show the same ones. */
let all: Bookmark[] | null = null;
const shows = new Set<() => void>();
const watch = (show: () => void) => {
  shows.add(show);
  return () => void shows.delete(show);
};
function say(bookmarks: Bookmark[]) {
  all = bookmarks;
  for (const show of shows) show();
}

export const loadBookmarks = async () => say((await api.browserBookmarks()).bookmarks);

export async function keepBookmark(bookmark: Bookmark) {
  await api.browserKeep(bookmark);
  await loadBookmarks();
}
export async function dropBookmark(url: string) {
  await api.browserUnkeep(url);
  await loadBookmarks();
}

export function useBookmarks(): Bookmark[] {
  useEffect(() => {
    if (!all) loadBookmarks().catch(() => {});
  }, []);
  return useSyncExternalStore(watch, () => all) ?? NONE;
}
const NONE: Bookmark[] = [];

/** What is in a file that a browser saved its bookmarks to. All of them write the same kind of page. */
export function readBookmarks(text: string): Bookmark[] {
  const page = new DOMParser().parseFromString(text, "text/html");
  return [...page.querySelectorAll<HTMLAnchorElement>("a[href]")].map((link) => {
    const folders: string[] = [];
    for (let list = link.closest("dl"); list; list = list.parentElement?.closest("dl") ?? null) {
      const name = list.parentElement?.querySelector(":scope > h3");
      // The bar that holds all others is no folder of its own.
      if (name && !name.hasAttribute("personal_toolbar_folder")) folders.unshift(name.textContent?.trim() ?? "");
    }
    return { url: link.getAttribute("href") ?? "", title: link.textContent?.trim() ?? "", folder: folders.join(" / "), icon: link.getAttribute("icon") ?? undefined };
  });
}
