import { api, errorText } from "./api";

// The desktop window drops everything that would open a second window, so links to web pages did nothing
// there. The daemon runs on the same computer and hands them to the person's own browser.
if (window.__TAURI_INTERNALS__) {
  const open = (url: string) =>
    void api.openPath(new URL(url, window.location.href).href).catch((err) => window.alert(`Could not open the link: ${errorText(err)}`));
  window.open = (url) => {
    if (url) open(String(url));
    return null;
  };
  document.addEventListener("click", (e) => {
    const link = e.target instanceof Element ? e.target.closest<HTMLAnchorElement>('a[target="_blank"]') : null;
    if (!link || e.defaultPrevented) return;
    e.preventDefault();
    open(link.href);
  });
}
