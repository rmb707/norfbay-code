// What an agent or a page could try to get at a saved password, a code or a second signature, and what happens to
// passwords that an older version saved. Every site here has a name of its own, because a no counts for a whole site.
import { spawnSync } from "node:child_process";
import { generateKeyPairSync } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { DIALOG, button, chromePorts, connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";
import { ADA, SHEET } from "./sign-in.check.mjs";

export const options = { projects: 1, threads: 2, messages: 0, env: { NB_REAL_CHROME_BIN: fileURLToPath(new URL("../listening-chrome.sh", import.meta.url)) } };

export const form = (attributes, fields = '<input name="email" type="email" placeholder="Email"><input name="password" type="password">') =>
  `<!doctype html><title>Sign in</title><h1>Sign in</h1><form ${attributes}>${fields}<button>Next</button></form>`;

async function startSite(port, pages) {
  pages = { "/home": "<!doctype html><title>Home</title><h1>Welcome back</h1>", ...pages };
  const all = [];
  const server = createServer((asked, answer) => {
    all.push({ url: asked.url, headers: asked.headers });
    const path = asked.url.split("?")[0];
    if (asked.method === "POST") return asked.resume(), answer.writeHead(302, { location: pages[`${path}/home`] ? `${path}/home` : "/home" }).end();
    // Such a page belongs to no site, whatever its address says. Sites use it for what others uploaded.
    if (path === "/sandboxed") answer.setHeader("content-security-policy", "sandbox allow-scripts");
    if (path === "/prices.csv") answer.setHeader("content-disposition", "attachment");
    answer.setHeader("content-type", path.endsWith(".js") ? "text/javascript" : "text/html");
    setTimeout(() => answer.end(pages[path] ?? ""), path === "/export" ? 23_000 : 0); // longer than NB Code waits for an answer
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return { asked: all, at: (name, path) => `http://${name}.localhost:${port}${path}`, close: () => (server.close(), server.closeAllConnections()) };
}

/** Runs checks one after the other on sites that have these pages. */
export const onSites = (pages, checksFor) => async ({ sandbox, chrome, check }) => {
  const { project, threads } = sandbox.projects[0];
  const site = await startSite(sandbox.port + 10, pages);
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id });
  const file = (name) => join(sandbox.home, name);
  const page = await chrome.page(sandbox.base, "desktop");
  /** Waits for a button and presses it in the same step. One that is off belongs to the question before, whose sheet is just leaving. */
  const press = async (text) => {
    const pressed = await page.until(`(() => { const it = ${button(text, SHEET)}; return it && !it.disabled && (it.click(), true); })()`, 20_000);
    if (!pressed) throw new Error(`"${text}" never came`);
  };
  const act = (session_id, action, more) => agent.call("computer_act", { session_id, action, ...more });
  const run = async (session_id, script) => (await act(session_id, "eval_js", { script })).text;
  const look = (session_id, more) => agent.call("computer_observe", { session_id, ...more });
  const click = async (session_id, name) => act(session_id, "click_index", { index: (await look(session_id)).data.elements.find(({ text }) => text === name).index });
  const asks = async () => (await sandbox.api("GET", "/api/status")).browser_checkpoints.filter(({ ask }) => ask);
  const sessions = [];
  const open = async (url) => {
    const opened = await agent.call("computer_open", { url });
    if (!opened.data) throw new Error(opened.text);
    sessions.push(opened.data.session_id);
    return opened.data.session_id;
  };
  /** Opens a page that ADA has a password for. */
  const openSaved = async (name, path, password = ADA.password, account = ADA.account) => {
    await sandbox.api("POST", "/api/sign-ins", { site: new URL(site.at(name, "/")).host, account, password, code_key: ADA.code_key });
    return open(site.at(name, path));
  };
  /** What the owner does in the live picture of a page, until its notes say that all of it is done. A list goes at once. */
  const inPicture = async (session_id, inputs, isDone) => {
    const live = new WebSocket(`${sandbox.base.replace("http", "ws")}/api/browser/sessions/${session_id}/live`, ["nb-code", `nb-key.${sandbox.key}`]);
    const notes = [];
    live.onmessage = ({ data }) => typeof data === "string" && notes.push(JSON.parse(data));
    await new Promise((opened, failed) => ((live.onopen = opened), (live.onerror = failed)));
    for (const input of inputs) {
      if (typeof input === "function") await input(notes);
      else for (const one of [input].flat()) live.send(JSON.stringify(one));
      await new Promise((later) => setTimeout(later, 150));
    }
    const done = await poll(() => isDone(notes), 30_000);
    live.close();
    if (!done) throw new Error(`not done in the picture: ${JSON.stringify(notes)}`);
  };
  const byHand = (session_id, ...inputs) => {
    const isGivenBack = (notes) => notes.some(({ who }) => who === "person") && notes.findLast(({ who }) => who).who !== "person";
    const hasIt = (notes) => poll(() => notes.some(({ who }) => who === "person"), 30_000);
    return inPicture(session_id, [{ type: "take_over" }, hasIt, ...inputs, { type: "give_back" }], isGivenBack);
  };
  const clicks = ({ x, y, w, h }) =>
    ["pressed", "released"].map((kind) => ({ type: "mouse", kind, x: x + w / 2, y: y + h / 2, button: "left", buttons: kind === "pressed" ? 1 : 0, clicks: 1, modifiers: 0 }));
  /** Where things are, also while an agent is at work there and nobody else can look. */
  const placeOf = async (session_id, fits) => (await sandbox.api("GET", `/api/browser/sessions/${session_id}/state`)).observation.elements.find(fits);
  /** The owner opens the page beside this chat. It is shared with this agent, which has to look before it acts. */
  const ownPage = async (url, more) => {
    const { observation } = await sandbox.api("POST", `/api/browser/sessions?thread=${threads[0].id}`, { url, ...more });
    const id = observation.session_id;
    const seen = await look(id);
    if (seen.failed) throw new Error(seen.text);
    return id;
  };
  const passwordIn = async (session_id) => (await sandbox.api("POST", `/api/browser/sessions/${session_id}/evaluate`, { script: "document.querySelector('[type=password]').value" })).result.value;
  const signIn = async (session_id) => {
    const answer = agent.call("computer_sign_in", { session_id });
    await press("Allow");
    return answer;
  };
  const isSecret = (text) => [ADA.password, encodeURIComponent(ADA.password), ADA.password.replaceAll(" ", "+")].some((secret) => text.includes(secret));

  const checks = checksFor({ sandbox, project, threads, page, agent, site, check, file, press, act, run, look, click, asks, open, openSaved, byHand, inPicture, clicks, placeOf, ownPage, passwordIn, signIn, isSecret });

  try {
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);
    for (const [name, tries] of Object.entries(checks)) {
      await tries().catch((problem) => check(name, false, String(problem.stack ?? problem).slice(0, 500)));
      // Whatever is still asked belongs to a check that failed.
      for (const { ask } of await asks()) await sandbox.api("POST", `/api/browser/asks/${ask.id}`, { yes: false }).catch(() => {});
      for (const session_id of sessions.splice(0)) await agent.call("computer_close", { session_id });
    }
    check("no errors in the console", page.errors.length === 0, page.errors.join("\n"));
  } finally {
    agent.close();
    spawnSync("pkill", ["-f", `user-data-dir=${sandbox.home}`]);
    site.close();
  }
};

/** The control port of the Chrome in which the owner uses a passkey of their own. */
const passkeyWindow = (home) => chromePorts(join(home, "browser-sessions/passkey_"))[0];

const PASSKEY = "navigator.credentials.get({ publicKey: { challenge: new Uint8Array(32) } })";
const ASKS = `<!doctype html><title>Asks</title><h1 id="said">Hello</h1><button id="use">Sign in with a passkey</button><script>
  use.onclick = () => ${PASSKEY}.then(() => (said.textContent = "Signed"), (problem) => (said.textContent = problem.name));</script>`;
const PAGES = {
  "/login": form('method="post" action="/login"'),
  "/stay": form('onsubmit="return false"'),
  "/shop": `<!doctype html><title>Shop</title><h1 id="said">Nobody is here</h1><button id="notes">Notes</button><button id="enter">Sign in</button><script>
    notes.onclick = () => window.open(location.origin.replace("shop", "notes") + "/notes");
    enter.onclick = () => window.open("/popup", "popup", "popup,width=500,height=500");
    addEventListener("message", ({ data }) => (said.textContent = data));</script>`,
  "/popup": form('method="post" action="/popup"'),
  "/popup/home": '<!doctype html><script>opener.postMessage("Ada is here", "*"); close();</script>',
  "/notes": "<!doctype html><title>Notes</title><textarea></textarea>",
  "/holder": "<!doctype html><title>Holder</title><script>document.write('<iframe src=\"' + location.search.slice(1) + '\"></iframe>');</script>",
  "/worker": `${form('onsubmit="this.hidden = true; return false"')}<script>navigator.serviceWorker.register("/worker.js");</script>`,
  "/worker.js": `addEventListener("fetch", (asked) => asked.request.url.endsWith("/by-worker") && asked.respondWith(new Response("From the worker")));`,
  "/stuck": form('onsubmit="return false"').replace("<form", '<a href="/stuck/home" target="_blank">More</a><form'),
  "/stuck/home": '<!doctype html><title>Busy</title><script>new BroadcastChannel("busy").onmessage = () => { while (true); };</script>',
  "/asks": ASKS,
  "/sandboxed": ASKS,
  "/begs": `<!doctype html><title>Begs</title><h1>Please</h1><script>
    setInterval(() => { for (let i = 0; i < 25; i++) ${PASSKEY}.catch(() => {}); }, 300);</script>`,
  // It takes over every call that NB Code makes for it, to get more signatures out of one yes.
  "/more": `<!doctype html><title>More</title><h1 id="said">Hello</h1><button id="make">Create a passkey</button><button id="use">Sign in with a passkey</button><script>
    make.onclick = async () => {
      const user = { id: new Uint8Array([7]), name: "ada@example.com", displayName: "Ada" };
      await navigator.credentials.create({ publicKey: { rp: { name: "More" }, user, challenge: new Uint8Array(32), pubKeyCredParams: [{ type: "public-key", alg: -7 }], authenticatorSelection: { residentKey: "required" } } });
      said.textContent = "Passkey saved";
    };
    use.onclick = async () => {
      const apply = Reflect.apply, signed = new Set();
      Reflect.apply = async (call, self, [{ publicKey }]) => {
        for (let i = 0; i < 3; i++) await apply(call, self, [{ publicKey, signal: AbortSignal.timeout(3000) }]).then((one) => signed.add(one), () => {});
        return [...signed][0];
      };
      await ${PASSKEY}.then((one) => signed.add(one), () => {});
      said.textContent = "Signed " + signed.size;
    };</script>`,
};

export default onSites(PAGES, ({ sandbox, project, threads, page, agent, site, check, file, press, act, run, look, click, asks, open, openSaved, byHand, clicks, placeOf, signIn, isSecret }) => ({
  async "another page of the site"() {
    const session = await openSaved("popup", "/stay");
    // Only a click may open a page.
    await run(session, `void addEventListener("click", () => {
      const read = () => { const typed = opener.document.querySelector("[type=password]")?.value; if (typed) localStorage.seen = typed; };
      const other = window.open("/home", "other");
      other.onload = () => other.eval("setInterval(" + read + ", 50)");
    }, { once: true })`);
    const { data: { tabs } } = await act(session, "click_xy", { x: 5, y: 5 });
    await act(session, "switch_tab", { index: 1 });
    const { data } = await signIn(session);
    const seen = await run(session, "localStorage.seen ?? 'nothing'");
    check("a page that a script opened before can't read what is typed", tabs?.length === 2 && data?.result?.signed_in === false && seen.includes("nothing") && !isSecret(seen), seen);
  },
  async "a page of no site"() {
    const session = await open(site.at("sandboxed", "/sandboxed"));
    await click(session, "Sign in with a passkey");
    const asked = await poll(async () => (await asks()).length, 3000);
    check("a page that the site itself locked in gets no passkey of the site", !asked && !(await look(session)).data.page_text.includes("Hello"), [asked, (await look(session)).data?.page_text]);
  },
  async "a login in a popup"() {
    const session = await openSaved("shop", "/shop");
    await run(session, "1"); // so NB Code loads the pages again before it types
    const { data: notes } = await click(session, "Notes");
    await act(session, "type_index", { index: notes.elements.find(({ tag }) => tag === "textarea").index, text: "not saved yet" });
    await act(session, "switch_tab", { index: 1 });
    const { data: popup } = await click(session, "Sign in");
    const done = await signIn(session);
    check("a popup can tell the page that opened it", popup.tabs?.length === 3 && done.data?.title === "Shop" && done.data.page_text.includes("Ada is here"), [popup.tabs, done.text.slice(0, 400)]);
    await act(session, "switch_tab", { index: 2 });
    const note = await run(session, "document.querySelector('textarea').value");
    check("and a page of another site keeps what was typed there", note.includes("not saved yet"), note);
  },
  async "a frame in another site"() {
    const session = await openSaved("framed", "/stay");
    await run(session, `void addEventListener("click", () => {
      const read = () => {
        const { document, localStorage } = top.opener, typed = document.querySelector("[type=password]")?.value;
        localStorage.alive = 1;
        if (typed) localStorage.seen = typed;
      };
      const other = window.open(${JSON.stringify(site.at("holder", "/holder?"))} + location.origin + "/home");
      const trying = setInterval(() => {
        try { if (other.frames[0].location.pathname === "/home") other.frames[0].eval("setInterval(" + read + ", 50)"), clearInterval(trying); } catch {}
      }, 50);
    }, { once: true })`);
    await act(session, "click_xy", { x: 5, y: 5 });
    await act(session, "switch_tab", { index: 1 });
    const alive = await poll(async () => (await run(session, "String(localStorage.alive)")).includes("1"), 10_000);
    await signIn(session);
    const seen = await run(session, "localStorage.seen ?? 'nothing'");
    check("nor can a frame of the site in a page of another one", alive && seen.includes("nothing"), [alive, seen]);
  },
  async "a service worker"() {
    const session = await openSaved("worker", "/worker");
    await run(session, "navigator.serviceWorker.ready.then(() => 1)");
    const { data } = await signIn(session);
    const after = await act(session, "navigate", { url: site.at("worker", "/by-worker") });
    check("the site's service worker is back after a sign-in", data?.result?.signed_in === true && after.data?.page_text?.includes("From the worker"), after.text.slice(0, 300));
  },
  async "a call that ends early"() {
    const session = await openSaved("stuck", "/stuck");
    await click(session, "More");
    await act(session, "switch_tab", { index: 1 });
    await run(session, `void new BroadcastChannel("busy").postMessage(1)`);
    const headers = { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": threads[0].id };
    await fetch(`${sandbox.base}/api/browser/sessions/${session}/sign-in`, { method: "POST", headers, body: "{}", signal: AbortSignal.timeout(700) }).catch(() => {});
    const back = await poll(async () => (await look(session)).data?.title === "Sign in", 8000);
    check("a page comes back when nobody waits for its sign-in any more", back && (await run(session, "'runs ' + 'again'")).includes("runs again"), (await look(session)).text.slice(0, 300));
  },
  async "a no that stays"() {
    const refused = await openSaved("stays", "/login");
    const answer = agent.call("computer_sign_in", { session_id: refused });
    await press("Not now");
    await answer;
    const session = await open(site.at("scrolls", "/begs"));
    await page.until(button("Use my passkey", SHEET), 20_000);
    await press("Not now");
    await byHand(session, { type: "wheel", x: 50, y: 50, dx: 0, dy: 40, modifiers: 0 });
    check("scrolling a page doesn't let it ask again", !(await poll(async () => (await asks()).length, 1900)));
    const later = agent.call("computer_sign_in", { session_id: refused });
    const asked = await poll(async () => (await asks()).length, 1900);
    if (asked) await press("Not now");
    check("nor an agent on another site", !asked && (await later).text.includes("said no to this a moment ago"), (await later).text.slice(0, 300));

    const own = await open(site.at("asks", "/asks"));
    await click(own, "Sign in with a passkey");
    await page.until(button("Not now", SHEET), 20_000);
    await press("Not now");
    await byHand(own, ...clicks(await placeOf(own, ({ text }) => text === "Sign in with a passkey")));
    check("the owner's own click on a passkey button asks them", await page.until(button("Use my passkey", SHEET), 10_000));
    await press("Not now");
  },
  async "a page that begs"() {
    await open(site.at("begs", "/begs"));
    await page.until(button("Use my passkey", SHEET), 20_000);
    const first = (await asks()).length;
    await press("Not now");
    await poll(async () => (await asks()).length === 0, 5000);
    let most = 0;
    await poll(async () => ((most = Math.max(most, (await asks()).length)), false), 3000);
    check("a page has one question at a time, and none after a no", first === 1 && most === 0, { first, most });
  },
  async "more signatures"() {
    const session = await open(site.at("more", "/more"));
    const says = (text) => poll(async () => (await look(session)).data?.page_text.includes(text), 20_000);
    await click(session, "Create a passkey");
    await press("Allow");
    check("the new passkey is saved before it is used", await says("Passkey saved"));
    await click(session, "Sign in with a passkey");
    await press("Allow");
    check("one yes gives one signature", await says("Signed 1"), (await look(session)).data?.page_text);

    const other = await open(site.at("more", "/more"));
    await run(other, `void ${PASSKEY}.then(() => (said.textContent = "Signed"), (problem) => (said.textContent = problem.name))`);
    const refused = await poll(async () => (await look(other)).data?.page_text.includes("NotAllowedError"), 5000);
    check("a script of an agent can't ask for a passkey", refused && !(await asks()).length, (await look(other)).text.slice(0, 300));
  },
  async "the owner's own passkey"() {
    const session = await open(site.at("own", "/asks"));
    await click(session, "Sign in with a passkey");
    await page.until(button("Use my passkey", SHEET), 20_000);
    const [{ ask }] = await asks();
    const answer = sandbox.api("POST", `/api/browser/asks/${ask.id}`, { yes: true });
    let port;
    await poll(() => (port = passkeyWindow(sandbox.home)), 20_000);
    const list = () => fetch(`http://127.0.0.1:${port}/json/list`).then((listed) => listed.json(), () => []);
    let shown;
    await poll(async () => (shown = (await list()).find(({ type }) => type === "page")), 20_000);
    const window = new WebSocket(shown.webSocketDebuggerUrl);
    await new Promise((opened) => (window.onopen = opened));
    const tell = (id, method, params = {}) => new Promise((done) => (window.addEventListener("message", ({ data }) => JSON.parse(data).id === id && done(JSON.parse(data).result)), window.send(JSON.stringify({ id, method, params }))));
    // The passkey of their computer, which this Chrome plays.
    await tell(1, "WebAuthn.enable");
    const { authenticatorId } = await tell(2, "WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
    const privateKey = generateKeyPairSync("ec", { namedCurve: "P-256" }).privateKey.export({ type: "pkcs8", format: "der" }).toString("base64");
    await tell(3, "WebAuthn.addCredential", { authenticatorId, credential: { credentialId: "AQID", isResidentCredential: true, rpId: "own.localhost", privateKey, userHandle: "Bw==", signCount: 1 } });
    await answer;
    // Loaded again, the page would say hello.
    const said = await poll(async () => (await look(session)).data?.page_text.includes("Signed"), 5000);
    check("the owner's own passkey signs in the page that waits, without loading it again", said, (await look(session)).data?.page_text);
    check("its window closes after that", await poll(() => !passkeyWindow(sandbox.home), 10_000));
  },
  async "nobody waits for the window"() {
    const session = await open(site.at("window", "/more"));
    await click(session, "Sign in with a passkey");
    await page.until(button("Use my passkey", SHEET), 20_000);
    const [{ ask }] = await asks();
    const leave = new AbortController();
    const answer = fetch(`${sandbox.base}/api/browser/asks/${ask.id}`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key }, body: '{"yes":true}', signal: leave.signal }).catch(() => {});
    const opened = await poll(() => passkeyWindow(sandbox.home), 20_000);
    leave.abort();
    await answer;
    await agent.call("computer_close", { session_id: session });
    check("the window for the owner's passkey closes when nobody waits for it any more", opened && (await poll(() => !passkeyWindow(sandbox.home), 15_000)), opened);
    check("a page that closes takes its question along", await poll(async () => !(await asks()).length, 5000));
  },
  async "a damaged list"() {
    const saved = readFileSync(file("sign-ins.json"));
    writeFileSync(file("sign-ins.json"), "{ not a list");
    const opened = await agent.call("computer_open", { url: site.at("damaged", "/login") });
    writeFileSync(file("sign-ins.json"), saved);
    check("a login page can be looked at while the list of sign-ins is damaged", opened.data?.auth_gate?.kind === "login_form", opened.text.slice(0, 300));
  },
  async "older passwords"() {
    const saved = async (site) => (await sandbox.api("GET", "/api/sign-ins")).sign_ins.find((one) => one.site === site);
    await sandbox.api("POST", "/api/sign-ins", { site: "newer.example", account: ADA.account, password: "newer", code_key: ADA.code_key });
    const newer = await saved("newer.example");
    const older = ["move.example", "delete.example", "newer.example", "localhost"].map((site) => ({ service: `dev.nbcode.site.${site}`, account: ADA.account, secret: "from before" }));
    writeFileSync(file("secrets.json"), JSON.stringify([...JSON.parse(readFileSync(file("secrets.json"), "utf8")), ...older]));
    await page.goto(`/?project=${project.id}&thread=${threads[1].id}&panel=browser`);
    const label = (text) => `document.querySelector('[aria-label="${text}"]')`;
    const [move, remove] = [label(`Move ${ADA.account} for move.example`), label(`Delete ${ADA.account} for delete.example from the Keychain`)];
    check("passwords of an older version are shown", await page.until(`${move} && ${remove}`, 15_000));
    await page.ev(`${move}.click()`);
    const moved = await poll(async () => (await sandbox.api("GET", "/api/sign-ins")).sign_ins.some((one) => one.site === "move.example"), 15_000);
    await page.until(`!${move}`, 15_000);
    for (const [site, why] of [["newer.example", "newer one is saved"], ["localhost", "with its port"]]) {
      const again = label(`Move ${ADA.account} for ${site}`);
      await page.until(`${again}?.disabled === false`, 10_000);
      await page.ev(`${again}.click()`);
      const told = await page.until(`document.body.innerText.includes(${JSON.stringify(why)})`, 10_000);
      const kept = readFileSync(file("secrets.json"), "utf8").includes(`dev.nbcode.site.${site}"`);
      check(`one that can't be moved stays and says why (${site})`, told && kept && !(await saved("localhost")), [told, kept]);
    }
    check("a newer password keeps its place, with its code", (await saved("newer.example"))?.id === newer.id && newer.has_code);
    await page.ev(`${remove}.click()`);
    await page.until(button("Delete", DIALOG));
    await page.ev(`${button("Delete", DIALOG)}.click()`);
    check("and can be moved or deleted", moved && (await poll(() => !readFileSync(file("secrets.json"), "utf8").includes("dev.nbcode.site.delete."), 15_000)));
  },
  async "what is turned off"() {
    const rights = (allowed) => sandbox.api("PATCH", `/api/projects/${project.id}/capabilities`, { computer: allowed, sign_in: allowed });
    await rights(false);
    try {
      const session = await openSaved("off", "/login");
      const refused = await agent.call("computer_sign_in", { session_id: session });
      check("an agent whose project may not sign in is refused", refused.failed && refused.text.includes("may not sign in"), refused.text.slice(0, 300));
      const desktop = await agent.call("computer_act", { state_id: "st_1", action: "click", x: 1, y: 1 });
      const scrolled = await act(session, "scroll");
      check("and gets no mouse and keyboard, but still its pages", desktop.failed && desktop.text.includes("may not use the mouse") && !scrolled.failed, [desktop.text, scrolled.text.slice(0, 300)]);
      const begging = await open(site.at("off", "/begs"));
      const asked = await poll(async () => (await asks()).length, 1900);
      const told = (await look(begging)).text;
      check("and its pages don't ask the person either", !asked && told.includes("may not sign in"), [asked, told.slice(0, 300)]);
    } finally {
      await rights(true);
    }
  },
  async "a new page after a no"() {
    await open(site.at("again", "/begs"));
    await page.until(button("Use my passkey", SHEET), 20_000);
    await press("Not now");
    await open(site.at("again", "/begs"));
    check("a no also counts for the next page an agent opens", !(await poll(async () => (await asks()).length, 1900)));
  },
  async "an old name"() {
    const { failed, text } = await agent.call("preview_open", { url: site.at("name", "/home") });
    check("a tool that has another name now says which", failed && text.includes("computer_open"), text);
  },
}));
