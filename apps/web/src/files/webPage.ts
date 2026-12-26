import { rawUrl, readFile, type Place } from "./fileApi";

/** Keeps a page from sending anything out: only what is in it, and what was put in it here, runs. */
const OFFLINE = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:">`;
const PARTS = 60;
const LARGEST_PART = 4 * 1024 * 1024;

/** The file a page means with a relative address, when it is in the project. */
function partOf(place: Place, page: string, address: string | null): string | null {
  if (!address || /^(?:[a-z][\w+.-]*:|\/\/|#)/i.test(address)) return null;
  const from = address.startsWith("/") ? `${place.root}/` : page;
  const path = decodeURIComponent(new URL(address, `file://${from.split("/").map(encodeURIComponent).join("/")}`).pathname);
  return path.startsWith(`${place.root}/`) ? path : null;
}

async function dataUrl(path: string): Promise<string | null> {
  const answer = await fetch(rawUrl(path));
  const blob = answer.ok ? await answer.blob() : null;
  if (!blob || blob.size > LARGEST_PART) return null;
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

async function textOf(place: Place, path: string): Promise<string | null> {
  const file = await readFile(place, path);
  return "content" in file ? file.content : null;
}

/** Puts the pictures and fonts a stylesheet names into it. */
async function filledStyle(place: Place, path: string, css: string): Promise<string> {
  const names = [...new Set([...css.matchAll(/url\(\s*["']?([^"')]+)["']?\s*\)/g)].map((match) => match[1]))].slice(0, PARTS);
  for (const name of names) {
    const part = partOf(place, path, name);
    const data = part && (await dataUrl(part).catch(() => null));
    if (data) css = css.replaceAll(name, data);
  }
  return css;
}

/**
 * A page of the project with its own styles, scripts and pictures inside it. It is shown apart from NB Code, where
 * it can't load them, or anything else, itself.
 */
export async function wholePage(place: Place, path: string, html: string): Promise<string> {
  const page = new DOMParser().parseFromString(html, "text/html");
  const fill = async (el: Element) => {
    const name = el.hasAttribute("src") ? "src" : "href";
    const part = partOf(place, path, el.getAttribute(name));
    if (!part) return;
    if (el.tagName === "LINK") {
      const css = await textOf(place, part);
      if (css === null) return;
      const style = page.createElement("style");
      style.textContent = await filledStyle(place, part, css);
      el.replaceWith(style);
    } else if (el.tagName === "SCRIPT") {
      const code = await textOf(place, part);
      if (code === null) return;
      el.removeAttribute("src");
      el.textContent = code.replaceAll("</script", "<\\/script");
    } else {
      const data = await dataUrl(part);
      if (data) el.setAttribute(name, data);
    }
  };
  const parts = [...page.querySelectorAll("link[rel~=stylesheet][href], script[src], img[src], source[src], video[src], audio[src]")].slice(0, PARTS);
  await Promise.all(parts.map((el) => fill(el).catch(() => {}))); // A missing part is missing, as in a browser.
  for (const style of page.querySelectorAll("style")) style.textContent = await filledStyle(place, path, style.textContent);
  return `<!doctype html>${OFFLINE}${page.documentElement.outerHTML}`;
}
