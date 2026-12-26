/** The public website, run by its real Worker on the files just built. */
import { existsSync, readFileSync } from "node:fs";
import { extname } from "node:path";
import worker from "../cloudflare/worker.ts";

export const SITE = "https://code.norfbay.ai";
const DIST = new URL("../dist/", import.meta.url);
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json", ".woff2": "font/woff2" };

/** Cloudflare's file server: a path without a file gets the app's page. */
const ASSETS = {
  async fetch(request) {
    const file = new URL(`.${new URL(request.url).pathname}`, DIST);
    const found = !file.pathname.endsWith("/") && existsSync(file) ? file : new URL("index.html", DIST);
    return new Response(readFileSync(found), { headers: { "Content-Type": TYPES[extname(found.pathname)] ?? "application/octet-stream" } });
  },
};

/** A page whose requests to `origin` are answered by `site`. Open addresses on it with `visit`. */
export async function openSite(chrome, origin = SITE, site = (request) => worker.fetch(request, { ASSETS }), size = "desktop") {
  const page = await chrome.page(origin, size);
  await page.serve(origin, site);
  // The website has its own first screen, so there is no "app ready" signal to wait for as `goto` does.
  page.visit = async (path) => {
    // Chrome asks before a website may reach this computer, and headless Chrome can't show the question.
    // Allowing one website takes it back from the others, so each visit allows its own again.
    await page.send("Browser.grantPermissions", { origin, permissions: ["loopbackNetwork"] });
    await page.send("Page.navigate", { url: origin + path });
  };
  return page;
}
