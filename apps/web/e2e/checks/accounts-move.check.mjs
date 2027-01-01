// A sign-in that a site keeps only in a database goes along when an account changes between NB Browser and Chrome, and a
// sign-out stays one. An account with something that can't be copied stays where it is, and the agent hears why.
// With NB_BROWSER_BIN set to the real NB Browser this goes both ways. Its stand-in writes no file that could be read.
import { createHash } from "node:crypto";
import { chmodSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { networkInterfaces } from "node:os";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromes, connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

const file = (name) => fileURLToPath(new URL(`../${name}`, import.meta.url));
const given = process.env.NB_BROWSER_BIN ?? "", isReal = basename(given) === "blood-browser", program = isReal ? given : file("blood-browser.mjs");
const sum = createHash("sha256").update(readFileSync(program)).digest("hex");
export const options = { projects: 1, threads: 1, messages: 1, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_BROWSER_BIN: program, NB_BROWSER_TRIES: sum, NB_REAL_CHROME_BIN: file("hidden-chrome.sh") } };

const PAGE = `<!doctype html><title>…</title><script type="module">
  const asked = indexedDB.open("app", 1);
  asked.onupgradeneeded = () => asked.result.createObjectStore("users", { keyPath: "at" });
  const database = await new Promise((done) => (asked.onsuccess = () => done(asked.result)));
  const users = (how, ask) => new Promise((done) => (ask(database.transaction("users", how).objectStore("users")).onsuccess = ({ target }) => done(target.result)));
  const shows = async () => (document.title = (await users("readonly", (all) => all.get("me")))?.token.name ?? "Nobody");
  globalThis.signIn = async (name) => (await users("readwrite", (all) => all.put({ at: "me", token: { name, until: new Date(4e12), secret: new Uint8Array([1, 2, 3]) } })), shows());
  globalThis.signOut = async () => (await users("readwrite", (all) => all.delete("me")), shows());
  globalThis.keepKey = async () => {
    const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt"]);
    return (await users("readwrite", (all) => all.put({ at: "key", key })), shows());
  };
  shows();</script>`;

export default async function ({ sandbox, check }) {
  const { base, home, port, projects } = sandbox;
  const site = createServer((request, answer) => {
    const token = /name=(\w+)/.exec(request.headers.cookie ?? "")?.[1];
    if (request.url === "/cookie/in") answer.setHeader("set-cookie", "name=Ada; Max-Age=2592000; HttpOnly");
    if (request.url === "/cookie/renewed") answer.setHeader("set-cookie", "name=Bea; Max-Age=2592000; HttpOnly");
    if (request.url === "/cookie/out") answer.setHeader("set-cookie", "name=; Max-Age=0; HttpOnly");
    answer.setHeader("content-type", "text/html; charset=utf-8");
    if (request.url.startsWith("/around")) return answer.end(`<title>…</title><script>onmessage = ({ data }) => (document.title = data)</script><iframe src="${at}/inside${request.url.slice(7)}"></iframe>`);
    if (request.url.startsWith("/inside/database")) return answer.end(`<script>const ask = indexedDB.open("app", 1);
      ask.onupgradeneeded = () => ask.result.createObjectStore("who");
      ask.onsuccess = () => {
        const who = ask.result.transaction("who", "readwrite").objectStore("who");
        if (location.search) who.put("Ada", "name");
        who.get("name").onsuccess = ({ target }) => parent.postMessage(target.result ?? "Nobody", "*");
      };</script>`);
    if (request.url.startsWith("/inside")) return answer.end(`<script>if (location.search) localStorage.name = "Ada"; parent.postMessage(localStorage.name ?? "Nobody", "*")</script>`);
    if (request.url.startsWith("/cookie")) return answer.end(`<title>${token ?? "Nobody"}</title>`);
    answer.end(request.url === "/film" ? "<title>Film</title><video width=480 height=270></video>" : PAGE);
  });
  await new Promise((resolve) => site.listen(port + 10, resolve));
  const host = Object.values(networkInterfaces()).flat().find((net) => net.family === "IPv4" && !net.internal).address;
  const at = `http://${host}:${port + 10}`, safe = `http://app.localhost:${port + 10}`; // Only there a page gets keys.
  await sandbox.api("PATCH", `/api/projects/${projects[0].project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy: "full_bypass" });
  const newAgent = () => connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: base, NB_CODE_HOME: home, HOME: home, NB_CODE_THREAD_ID: projects[0].threads[0].id });
  let agent = newAgent();
  const open = async (profile_id, url) => (await agent.call("computer_open", { url, profile_id })).data ?? {};
  const look = async (page) => (await agent.call("computer_observe", { session_id: page.session_id })).data ?? {};
  const close = (page) => agent.call("computer_close", { session_id: page.session_id });
  const run = (page, script) => sandbox.api("POST", `/api/browser/sessions/${page.session_id}/evaluate`, { script });
  const account = async (name) => (await sandbox.api("POST", "/api/browser/profiles", { name })).profile.id;
  const says = (page) => [page.browser, page.title, page.load_error, page.notice].filter(Boolean).join(" | ");
  /** Opens the site in this browser and says who is signed in, after `script` did something there. */
  const visit = async (profile, browser, script, url = at) => {
    const film = browser === "Chrome" && (await open(profile, `${at}/film`)), page = await open(profile, url);
    let seen = {};
    const isReady = () => poll(async () => (seen = await look(page)).title !== "…", 5000);
    if (script) {
      // The page only then has what the script calls. What it could not do here says nothing about the other browser.
      await isReady();
      const { result } = await run(page, script);
      if (!result.ok) throw new Error(`${script}: ${result.error}`);
    }
    await isReady();
    await close(page);
    if (film) await close(film);
    return { ...seen, is: `${seen.title} in ${seen.browser?.startsWith("Chrome") ? "Chrome" : "NB Browser"}`, film };
  };
  try {
    const one = await account("One");
    const steps = [
      isReal && ["NB Browser", "signIn('Ada')", "Ada", "someone signs in"],
      isReal && ["Chrome", null, "Ada", "a sign-in in a database goes along to Chrome"],
      !isReal && ["Chrome", "signIn('Ada')", "Ada", "someone signs in"],
      ["NB Browser", null, "Ada", "and to NB Browser"],
      isReal && ["NB Browser", "signOut()", "Nobody", "whoever signs out there"],
      isReal && ["Chrome", null, "Nobody", "is signed out in Chrome too"],
      ["Chrome", "signIn('Bea')", "Bea", "someone else signs in"],
      ["NB Browser", null, "Bea", "and is the one who is signed in afterwards"],
      isReal && ["Chrome", "signOut()", "Nobody", "whoever signs out in Chrome"],
      isReal && ["NB Browser", null, "Nobody", "is signed out in NB Browser too"],
    ];
    for (const [browser, script, name, what] of steps.filter(Boolean)) {
      const seen = await visit(one, browser, script);
      check(what, seen.is === `${name} in ${browser}`, says(seen));
    }

    // Chrome gives a frame of another site a storage of its own for each site around it. NB Browser has nothing like that.
    for (const [what, path] of [["stored", "/around"], ["stored in a database", "/around/database"]]) {
      const framed = await account(`Framed, ${what}`);
      await visit(framed, "Chrome", null, `${safe}${path}?in`);
      const without = await visit(framed, "NB Browser", null, `${safe}${path}`), again = await visit(framed, "Chrome", null, `${safe}${path}`);
      check(`what a frame of another site ${what} stays in Chrome, and the agent hears that`, without.title === "Nobody" && /^NB Browser\. Only Chrome has what these frames stored: http:\/\/[\d.]+:\d+ in http:\/\/app\.localhost/.test(without.browser), says(without));
      check("and is still there when the account comes back", again.is === "Ada in Chrome", says(again));
    }

    const two = await account("Two");
    await visit(two, "Chrome", "signIn('Ada').then(keepKey)", safe);
    const kept = await visit(two, "NB Browser", null, safe);
    check("an account with a key that can't be copied stays in Chrome, with the reason", kept.is === "Ada in Chrome" && /app\.localhost:\d+ stored a key that can't be copied/.test(kept.browser), says(kept));
    if (isReal) {
      const three = await account("Three");
      await visit(three, "NB Browser", "signIn('Ada').then(keepKey)", safe);
      const stays = await visit(three, "Chrome", null, safe);
      check("or in NB Browser, although a page would need Chrome", stays.is === "Ada in NB Browser" && /although NB Browser can't show videos yet.*a key that can't be copied/.test(stays.browser), says(stays));
    }

    const four = await account("Four");
    for (const [last, name] of [["/cookie/in", "Ada"], ["/cookie/out", "Nobody"], ["/cookie/in", "Ada"]]) {
      await close(await open(four, at + last));
      const page = await open(four, `${at}/cookie`);
      check(`what happened right before the browser closed counts: ${last}`, page.title === name && page.browser === "NB Browser", says(page));
      await close(page);
    }

    // NB Browser can't write here any more, as when its disk is full. NB Code saves every 5 seconds.
    const five = await account("Five"), folder = join(home, "browser-profiles", five, "chromium", "nb-browser");
    await close(await open(five, `${at}/cookie/in`));
    const page = await open(five, `${at}/cookie`);
    chmodSync(folder, 0o500);
    await open(five, `${at}/cookie/renewed`);
    await new Promise((resolve) => setTimeout(resolve, 7000));
    await sandbox.restart("SIGKILL");
    for (const { pid } of chromes(folder)) process.kill(pid, "SIGKILL");
    chmodSync(folder, 0o700);
    agent.close();
    agent = newAgent();
    const after = await open(five, `${at}/cookie`);
    check("after a crash of both, a sign-in that NB Browser could not save is the new one", page.title === "Ada" && after.title === "Bea" && after.browser === "NB Browser", [says(page), says(after)]);
  } finally {
    agent.close();
    site.close();
  }
}
