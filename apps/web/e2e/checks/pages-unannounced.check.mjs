// Chrome now and then never says that a page is there. Whoever opened it doesn't wait for that, which took 10 seconds.
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";

const keeps = fileURLToPath(new URL("../dropping-chrome.mjs", import.meta.url));
export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_BIN: keeps, NB_BROWSER_KEEPS_ARRIVALS: "1" } };

export default async function ({ sandbox, check }) {
  const asked = [];
  const web = createServer(({ url }, answer) => {
    asked.push(url);
    answer.setHeader("content-type", "text/html").end("<!doctype html><title>Shop</title><h1>Every lamp is made by hand</h1>");
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  try {
    await sandbox.api("POST", "/api/browser/sessions", {}); // Starting Chrome takes time of its own.
    const began = Date.now();
    const { observation } = await sandbox.api("POST", "/api/browser/sessions", { url: `http://127.0.0.1:${sandbox.port + 10}/` });
    const took = Date.now() - began;
    check("a page that Chrome doesn't announce opens", observation.title === "Shop" && asked.filter((url) => url === "/").length === 1, [observation.title, asked]);
    check("without waiting 10 seconds for that", took < 10_000, took);
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
