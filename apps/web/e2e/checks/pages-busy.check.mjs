// While builds keep the computer busy, Chrome can take long to start. NB Code waits for it instead of starting over, and
// only those wait who want a page of that account.
import { createServer } from "node:http";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromes } from "../helpers.mjs";

const slow = fileURLToPath(new URL("../slow-chrome.sh", import.meta.url));
export const options = { projects: 1, threads: 1, messages: 1, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "6", NB_BROWSER_BIN: slow, NB_BROWSER_SLOW: "prof_slow", NB_BROWSER_BROKEN: "prof_broken" } };

export default async function ({ sandbox, check }) {
  let askedForNext;
  const next = new Promise((resolve) => (askedForNext = resolve));
  const web = createServer(async (asked, answer) => {
    if (asked.url === "/next") askedForNext();
    if (asked.url === "/first") await next;
    answer.setHeader("content-type", "text/html").end("<!doctype html><title>Here</title><h1>Here</h1>");
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const open = async (account, path = "") => {
    const url = `http://localhost:${sandbox.port + 10}/${path}`;
    const answer = await sandbox.api("POST", "/api/browser/sessions", { url, profile_id: `prof_${account}` }).catch((problem) => ({ error: problem.message }));
    return { id: answer.observation?.session_id, title: answer.observation?.title, error: answer.error, done: Date.now() };
  };
  try {
    for (const name of ["Slow", "Quick", "Broken"]) await sandbox.api("POST", "/api/browser/profiles", { name });
    const started = Date.now();
    const slowOnes = () => chromes(join(sandbox.home, "browser-profiles/prof_slow/")).filter(({ isMain }) => isMain);
    // The first one who asks for it gives up long before it is there.
    const asks = { url: `http://localhost:${sandbox.port + 10}/`, profile_id: "prof_slow" };
    await fetch(`${sandbox.base}/api/browser/sessions`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key }, body: JSON.stringify(asks), signal: AbortSignal.timeout(3000) }).catch(() => {});
    const slowly = Promise.all([open("slow"), open("slow"), open("slow")]);
    const broken = await open("broken");
    check("a Chrome that ends right away says so", /closed right after it started/.test(broken.error), broken);
    // The first one gets its answer once the next one asks.
    const [first, second] = await Promise.all([open("quick", "first"), open("quick", "next")]);
    check("a page doesn't wait until another one of its account has loaded", first.title === "Here" && second.title === "Here", [first, second]);
    const waited = await slowly;
    check("a Chrome that takes 25 seconds to start is waited for", waited.every((page) => page.title === "Here" && page.done - started > 25_000), waited);
    check("the other accounts had their pages before", [broken, first, second].every((page) => waited.every((late) => page.done < late.done)), [broken, first, second].map((page) => page.done - started));
    const running = slowOnes();
    check("and it started once for all of them", running.length === 1, running);
    const last = await open("quick");
    check("a sixth page opens, because the broken one gave its place back", last.title === "Here", last);
    const more = await Promise.all([open("quick"), open("slow")]);
    check("there are never more than six", more.every((page) => /^.*6 browser sessions are open and in use/.test(page.error)), more);
    await sandbox.api("DELETE", `/api/browser/sessions/${last.id}`);
    const again = await open("slow");
    check("and a closed one makes room", again.title === "Here", again);
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
