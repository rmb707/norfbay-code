// Whoever signed in once stays signed in: in the next page, after NB Code or Chrome ended, beside other agents, and
// between the pages of agents and a Chrome window. The sites here remember it in the ways that real ones do.
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { chromePorts, poll } from "../helpers.mjs";
import { onSites, options as sizes } from "./sign-in-safety.check.mjs";

const hidden = fileURLToPath(new URL("../hidden-chrome.sh", import.meta.url));
export const options = { ...sizes, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_REAL_CHROME_BIN: hidden } };

const later = (ms) => new Promise((done) => setTimeout(done, ms));
const page = (script) => `<!doctype html><title>Account</title><h1 id="who">…</h1><script type="module">
  const says = (name) => (who.textContent = name || "Nobody"), get = (path) => fetch(path).then((answer) => answer.text());
  ${script}</script>`;

/** How a site remembers who signed in. Each page has a `signIn()` for its button, and shows the name or "Nobody". */
const WAYS = {
  // A new token for every use of the old one. An old one that turns up again was stolen, so nobody stays signed in.
  "/renews": page(`globalThis.signIn = () => get("/renews/in").then(says); globalThis.again = () => get("/renews/me").then(says); again();`),
  "/until-it-closes": page(`globalThis.signIn = () => get("/until-it-closes/in").then(says); get("/until-it-closes/me").then(says);`),
  // The same token, and a new end with every visit.
  "/longer-each-time": page(`globalThis.signIn = () => get("/longer-each-time/in").then(says); get("/longer-each-time/me").then(says);`),
  // Like most apps, it keeps something else there too as soon as it opens.
  "/storage": page(`localStorage.theme ??= "dark"; globalThis.signIn = () => ((localStorage.token = "Ada"), says("Ada")); says(localStorage.token);`),
  "/database": page(`const open = indexedDB.open("app", 1);
    open.onupgradeneeded = () => open.result.createObjectStore("tokens");
    const tokens = await new Promise((done) => (open.onsuccess = () => done((how) => open.result.transaction("tokens", how).objectStore("tokens"))));
    globalThis.signIn = () => new Promise((done) => (tokens("readwrite").put("Ada", "me").onsuccess = () => done(says("Ada"))));
    const found = tokens("readonly").get("me"); found.onsuccess = () => says(found.result);`),
  // An account in a frame of another site, whose cookie counts only inside this one.
  "/framed": `<!doctype html><title>Account</title><h1 id="who">…</h1><iframe id="frame"></iframe><script>
    frame.src = location.origin.replace("//", "//frame-") + "/frame";
    globalThis.signIn = () => frame.contentWindow.postMessage("in", "*");
    addEventListener("message", ({ data }) => (who.textContent = data || "Nobody"));</script>`,
  "/frame": page(`const tell = (name) => parent.postMessage(name, "*");
    addEventListener("message", () => get("/framed/in").then(tell)); get("/framed/me").then(tell);`),
};

/** A server for all of them, which knows every site by its own name. */
async function startKeeper(port) {
  const accounts = new Map();
  const server = createServer((asked, answer) => {
    const site = asked.headers.host, [, way, what] = asked.url.split("?")[0].split("/");
    if (!what) return answer.setHeader("content-type", "text/html"), answer.end(WAYS[`/${way}`] ?? "");
    const token = /(?:^|; )token=(\w+)/.exec(asked.headers.cookie ?? "")?.[1];
    const account = accounts.get(site) ?? { token: null, old: new Set(), nth: 0, log: [] };
    accounts.set(site, account);
    const gives = (rest) => answer.setHeader("set-cookie", `token=${account.token}; Path=/; HttpOnly${rest}`);
    if (what === "in") account.token = `t${++account.nth}`;
    else if (account.old.has(token)) account.token = null; // stolen
    const known = what === "in" || (token && token === account.token);
    account.log.push(`${what} ${token ?? "-"} ${known ? "yes" : "no"}`);
    if (known && way === "renews") {
      if (what === "me") account.old.add(account.token), (account.token = `t${++account.nth}`);
      gives("; Max-Age=2592000");
    } else if (known && way === "until-it-closes") gives("");
    else if (known && way === "longer-each-time") gives(`; Max-Age=${what === "in" ? 12 : 2592000}`);
    else if (known && way === "framed") gives("; Max-Age=2592000; Secure; SameSite=None; Partitioned");
    answer.end(known ? "Ada" : "");
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return {
    at: (name, way) => `http://${name}.localhost:${port}/${way}`,
    /** What a site saw, for a check that failed. Its tokens are only numbers. */
    log: (name) => accounts.get(`${name}.localhost:${port}`)?.log.slice(-8).join(", "),
    close: () => (server.close(), server.closeAllConnections()),
  };
}

const checksOn = (keeper) => ({ sandbox, agent, check, open }) => {
  // The owner does what the page asks for, because an agent has to ask them first.
  const run = async (session, script) => (await sandbox.api("POST", `/api/browser/sessions/${session}/evaluate`, { script })).result?.value;
  // The page does it itself, because an action waits for a picture, and on Linux a page beside a window gives none.
  const reload = (session) => run(session, "who.textContent = 'Loading', void location.reload()");
  const now = (session) => run(session, "document.querySelector('h1')?.textContent").catch((problem) => String(problem)); // while it loads
  const shows = (session, name) => poll(async () => (await now(session)) === name, 8000);
  const enter = async (session) => (await run(session, "void signIn()"), shows(session, "Ada"));
  const close = (session) => agent.call("computer_close", { session_id: session });
  /** Opens a site, says whether someone is signed in there, and closes it again. */
  const isSignedIn = async (name, way) => {
    const session = await open(keeper.at(name, way)), known = await shows(session, "Ada");
    await close(session);
    return known;
  };
  const start = async (name, way) => {
    const session = await open(keeper.at(name, way));
    if (!(await shows(session, "Nobody")) || !(await enter(session))) throw new Error(`no sign-in at ${name}: ${await now(session)}`);
    return session;
  };
  /** Lets a page get new tokens by itself, for `ms`. It waits for each answer, and the last one is there at the end: a token that is asked for twice, or on its way when NB Code ends, is lost for good. */
  const renews = async (session, every, ms) => {
    await run(session, `void (async () => { while (!globalThis.enough) { await again(); await new Promise((next) => setTimeout(next, ${every})); } globalThis.enough = "done"; })()`);
    await later(ms);
    await run(session, "void (globalThis.enough = true)");
    if (!(await poll(async () => (await run(session, "globalThis.enough")) === "done", 8000))) throw new Error("the page still asks for tokens");
  };
  const inWindow = (name, way) => sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: keeper.at(name, way) }).then(({ session_id }) => session_id);
  const doneInWindow = (session) => sandbox.api("POST", `/api/browser/sessions/${session}/window-done`);

  return {
    async "the next page"() {
      for (const way of ["renews", "until-it-closes", "storage", "database", "framed"]) {
        const name = `next-${way}`;
        await close(await start(name, way));
        const first = await isSignedIn(name, way), second = await isSignedIn(name, way);
        check(`a sign-in is still there in the next pages (${way})`, first && second, [first, second, keeper.log(name)]);
      }
    },
    async "a sign-in that gets longer"() {
      const session = await start("longer", "longer-each-time");
      const until = Date.now() + 13_000;
      await reload(session);
      await shows(session, "Ada");
      await close(session);
      await later(until - Date.now());
      check("a sign-in lasts as long as the site last said", await isSignedIn("longer", "longer-each-time"), keeper.log("longer"));
    },
    async "two agents at once"() {
      const one = await start("both", "renews"), two = await open(keeper.at("both", "renews"));
      const known = [await shows(two, "Ada")];
      for (const session of [one, two, one, two]) known.push((await run(session, "void again()"), await later(500), await shows(session, "Ada")));
      check("agents who use one account at the same time stay signed in", known.every(Boolean), [known, keeper.log("both")]);
      await close(one);
      await close(two);
      check("and so does whoever comes next", await isSignedIn("both", "renews"), keeper.log("both"));
    },
    async "without an action"() {
      // The page itself gets a new token, while its agent does something else.
      const session = await start("alone", "renews");
      await renews(session, 1000, 8000);
      await sandbox.restart("SIGKILL");
      check("a token that a page renewed by itself is there after a crash of NB Code", await isSignedIn("alone", "renews"), keeper.log("alone"));
      const short = await start("alone-short", "until-it-closes"), long = await start("alone-long", "renews");
      await renews(long, 200, 1500);
      await sandbox.restart("SIGTERM");
      const known = [await isSignedIn("alone-short", "until-it-closes"), await isSignedIn("alone-long", "renews")];
      check("and after NB Code was closed and opened", known.every(Boolean), [known, short, keeper.log("alone-short"), keeper.log("alone-long")]);
    },
    async "signed out everywhere"() {
      const ways = ["renews", "until-it-closes", "storage", "database"];
      for (const way of ways) await start(`out-${way}`, way);
      await sandbox.api("DELETE", "/api/browser/profiles/nb-default/cookies");
      for (const way of ways) check(`signing out of everything ends this one too (${way})`, !(await isSignedIn(`out-${way}`, way)), keeper.log(`out-${way}`));
    },
    async "the owner quits Chrome"() {
      const window = await inWindow("quit", "until-it-closes");
      await enter(window);
      const about = await fetch(`http://127.0.0.1:${chromePorts(sandbox.home)[0]}/json/version`).then((answer) => answer.json());
      const chrome = new WebSocket(about.webSocketDebuggerUrl);
      await new Promise((opened) => (chrome.onopen = opened));
      chrome.send(JSON.stringify({ id: 1, method: "Browser.close" })); // what "Quit" in its menu does
      check("a sign-in is there after its owner quit Chrome right away", await isSignedIn("quit", "until-it-closes"), keeper.log("quit"));
    },
    async "Chrome crashes"() {
      const session = await start("crash", "until-it-closes");
      await later(6000);
      spawnSync("pkill", ["-KILL", "-f", `user-data-dir=${sandbox.home}`]);
      await later(1000);
      check("a sign-in is there after a crash of Chrome", await isSignedIn("crash", "until-it-closes"), [session, keeper.log("crash")]);
    },
    ...Object.fromEntries(["renews", "until-it-closes", "storage", "database"].flatMap((way) => [
      [`from an agent to the window, ${way}`, async () => {
        const name = `to-window-${way}`;
        await close(await start(name, way));
        const window = await inWindow(name, way), known = await shows(window, "Ada");
        await doneInWindow(window);
        check(`the owner's window has what an agent signed in to (${way})`, known, keeper.log(name));
        check(`and the next agent still has it (${way})`, await isSignedIn(name, way), keeper.log(name));
      }],
      [`from the window to an agent, ${way}`, async () => {
        const name = `from-window-${way}`;
        const other = await start(`beside-${way}`, "renews"), waits = await open(keeper.at(name, way));
        const window = await inWindow(name, way);
        await enter(window);
        await doneInWindow(window);
        await reload(waits);
        check(`an agent's open page gets what its owner signed in to in the window (${way})`, await shows(waits, "Ada"), keeper.log(name));
        await reload(other);
        check(`and another agent's page keeps what it had (${way})`, await shows(other, "Ada"), keeper.log(`beside-${way}`));
        const second = await inWindow(name, way);
        check(`the window opens again beside those pages (${way})`, await shows(second, "Ada"), keeper.log(name));
        await doneInWindow(second);
        await close(waits);
        await close(other);
        check(`the next page has both (${way})`, (await isSignedIn(name, way)) && (await isSignedIn(`beside-${way}`, "renews")), keeper.log(name));
      }],
    ])),
  };
};

export default async (context) => {
  const keeper = await startKeeper(context.sandbox.port + 11);
  try {
    await onSites({}, checksOn(keeper))(context);
  } finally {
    keeper.close();
  }
};
