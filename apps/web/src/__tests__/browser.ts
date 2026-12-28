// What the app asks of its browser while it loads. Bun runs this before every test file (`bunfig.toml`), so that no
// file depends on another one that ran before it. A test that needs more puts its own in place.
const nothing = () => {};
const kept = new Map<string, string>();
const has = globalThis as Record<string, unknown>;
has.window ??= {
  addEventListener: nothing,
  removeEventListener: nothing,
  dispatchEvent: () => true,
  matchMedia: () => ({ matches: false, addEventListener: nothing, removeEventListener: nothing }),
  location: new URL("http://127.0.0.1:7337/"),
  setTimeout,
  clearTimeout,
};
has.document ??= { addEventListener: nothing, removeEventListener: nothing, visibilityState: "visible", documentElement: { dataset: {} } };
has.localStorage ??= {
  getItem: (key: string) => kept.get(key) ?? null,
  setItem: (key: string, value: string) => void kept.set(key, String(value)),
  removeItem: (key: string) => void kept.delete(key),
};
