import { convertToHtml } from "mammoth";

/** What a document can become. Anything else, such as a script someone wrote into the file, keeps only its text. */
const KEPT: Record<string, string[]> = {
  P: [], H1: [], H2: [], H3: [], H4: [], H5: [], H6: [], UL: [], OL: [], LI: [], BR: [],
  STRONG: [], EM: [], S: [], U: [], SUB: [], SUP: [], TABLE: [], THEAD: [], TBODY: [], TR: [],
  TD: ["colspan", "rowspan"], TH: ["colspan", "rowspan"], A: ["href"], IMG: ["src", "alt"],
};
const ADDRESS: Record<string, RegExp> = { href: /^(?:https?:|mailto:)/i, src: /^data:image\//i };

/** Everything in a page that a document may have, with links that open outside. */
export function onlyKept(html: string): DocumentFragment {
  const page = new DOMParser().parseFromString(html, "text/html");
  for (const el of [...page.body.querySelectorAll("*")].reverse()) {
    const names = el.namespaceURI === "http://www.w3.org/1999/xhtml" ? KEPT[el.tagName] : undefined;
    for (const { name, value } of [...el.attributes]) {
      if (!names?.includes(name) || (ADDRESS[name] && !ADDRESS[name].test(value))) el.removeAttribute(name);
    }
    if (el.tagName === "SCRIPT" || el.tagName === "STYLE" || (el.tagName === "IMG" && !el.hasAttribute("src"))) el.remove();
    else if (!names || (el.tagName === "A" && !el.hasAttribute("href"))) el.replaceWith(...el.childNodes);
    else if (el instanceof HTMLAnchorElement) Object.assign(el, { target: "_blank", rel: "noopener noreferrer", title: el.href });
  }
  const all = document.createDocumentFragment();
  all.append(...document.importNode(page.body, true).childNodes);
  return all;
}

/** Reads a Word file: its words, headings, lists, tables and pictures. */
export async function readWord(address: string): Promise<DocumentFragment> {
  const answer = await fetch(address);
  if (!answer.ok) throw new Error(`HTTP ${answer.status}`);
  const { value } = await convertToHtml({ arrayBuffer: await answer.arrayBuffer() }, { externalFileAccess: false });
  return onlyKept(value);
}
