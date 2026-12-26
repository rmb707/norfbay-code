import { useSyncExternalStore } from "react";
import { jsonFetch } from "./api";
import { sanitizeModelId } from "./modelLabels";

/** A model someone wants at hand, with the provider it runs on. */
export interface FavoriteModel {
  provider_id: string;
  model: string;
}

/** The daemon keeps them, the same for every window and device. */
let favorites: FavoriteModel[] = [];
/** Changes that are on their way. What was read before them is out of date. */
let changing = 0;
const listeners = new Set<() => void>();

function show(next: FavoriteModel[]) {
  if (JSON.stringify(next) === JSON.stringify(favorites)) return;
  favorites = next;
  listeners.forEach((tell) => tell());
}

const subscribe = (tell: () => void) => {
  listeners.add(tell);
  return () => void listeners.delete(tell);
};

export const useFavoriteModels = () => useSyncExternalStore(subscribe, () => favorites);

export function learnFavoriteModels(next: FavoriteModel[] | undefined) {
  if (next && !changing) show(next);
}

export const sameModel = (a: FavoriteModel, b: FavoriteModel) =>
  a.provider_id === b.provider_id && sanitizeModelId(a.model).toLowerCase() === sanitizeModelId(b.model).toLowerCase();

/** Shows at once, and goes back to how it was when it can't be saved. */
export async function setFavoriteModel(one: FavoriteModel, favorite: boolean) {
  const before = favorites;
  const others = favorites.filter((saved) => !sameModel(saved, one));
  show(favorite ? [...others, one] : others);
  changing++;
  try {
    const saved = await jsonFetch<{ favorite_models: FavoriteModel[] }>("/api/favorite-models", {
      method: "PUT",
      body: JSON.stringify({ ...one, favorite }),
    });
    if (changing === 1) show(saved.favorite_models);
  } catch (e) {
    if (changing === 1) show(before);
    throw e;
  } finally {
    changing--;
  }
}
