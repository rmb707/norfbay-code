// An agent signs in with what its owner saved, once they agree: a password in one or more steps, the code of an
// authenticator app, and passkeys. It never sees a password, and nothing is typed or signed after a no.
import { spawnSync } from "node:child_process";
import { createHash, createHmac, createPublicKey, randomBytes, verify } from "node:crypto";
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { DIALOG, button, connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

process.env.NB_BROWSER_HEADLESS = "1";
export const options = { projects: 1, threads: 3, messages: 0 };

export const ADA = { account: "ada@example.com", password: "correct horse battery", code_key: "JBSWY3DPEHPK3PXP" };
const DAN = { account: "dan@example.com", password: "copper violin meadow" };
const BEN = { account: "ben@example.com", password: "staple tower lantern" };
export const SHEET = "document.querySelector('[data-sign-in-sheet]')";

/** The code an authenticator app shows for ADA's key, for now or `steps` half minutes away. */
export function code(steps = 0) {
  const bits = [...ADA.code_key].map((letter) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(letter).toString(2).padStart(5, "0")).join("");
  const key = Buffer.from(bits.match(/.{8}/g).map((byte) => parseInt(byte, 2)));
  const time = Buffer.alloc(8);
  time.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + steps));
  const hash = createHmac("sha1", key).update(time).digest();
  return String((hash.readUInt32BE(hash[19] & 15) & 0x7fffffff) % 1_000_000).padStart(6, "0");
}

const PASSKEYS = `<!doctype html><title>Passkeys</title><h1 id="said">Hello</h1>
<button id="make">Create a passkey</button><button id="use">Sign in with a passkey</button><button id="both">Create and sign in</button><button id="leave">Create and leave</button><script>
const text = (bytes) => btoa(String.fromCharCode(...new Uint8Array(bytes)));
const send = (path, body) => fetch(path, { method: "POST", body: JSON.stringify(body) }).then((answer) => answer.text());
const challenge = async () => Uint8Array.from(atob(await send("/challenge", {})), (letter) => letter.charCodeAt(0));
const run = (work) => async () => { try { said.textContent = await work(); } catch (problem) { said.textContent = problem.name; } };
const create = async (challenge) => {
  const user = { id: new Uint8Array([7, 7]), name: "ada@example.com", displayName: "Ada" };
  return navigator.credentials.create({ publicKey: { rp: { name: "Site" }, user, challenge, pubKeyCredParams: [{ type: "public-key", alg: Number(location.search.slice(1)) || -7 }], authenticatorSelection: { residentKey: "required", userVerification: "required" } } });
};
const tell = (made) => send("/made", { id: made.id, key: text(made.response.getPublicKey()) });
const signIn = (challenge) => navigator.credentials.get({ publicKey: { challenge, userVerification: "required" } });
const check = ({ id, response }) => send("/used", { id, client: text(response.clientDataJSON), data: text(response.authenticatorData), signature: text(response.signature) });
make.onclick = run(async () => tell(await create(await challenge())));
use.onclick = run(async () => check(await signIn(await challenge())));
both.onclick = run(async () => {
  const same = await challenge();
  const made = await create(same);
  const used = await signIn(same);
  await tell(made);
  return check(used);
});
leave.onclick = run(async () => { await create(await challenge()); location.href = "/home"; });
</script>`;

/** A site with every kind of sign-in. `sent` is what people typed into it. */
async function startSite(port) {
  const sent = [], keys = new Map();
  let challenge = "";
  const form = (action, fields) => `<!doctype html><title>Sign in</title><h1>Sign in</h1><form method="post" action="${action}">${fields}<button>Next</button></form>`;
  const pages = {
    "/login": form("/login", '<input name="email" type="email" placeholder="Email"><input name="password" type="password">'),
    "/steps": form("/steps", '<input name="email" type="email" autocomplete="username">'),
    "/password": form("/password", '<input name="password" type="password" autocomplete="current-password">'),
    "/code": form("/code", '<label>Enter the 6-digit code <input name="code" inputmode="numeric" autocomplete="one-time-code"></label>'),
    "/stay": form("/stay", '<input name="email" type="email"><input name="password" type="password">').replace("<form", '<form onsubmit="return false"'),
    "/home": "<!doctype html><title>Home</title><h1>Welcome back</h1>",
    "/passkeys": PASSKEYS,
  };
  const answers = {
    "/login": ({ email, password }) => ((password === ADA.password && email === ADA.account) || password === DAN.password ? "/code" : password === BEN.password ? "/home" : "/login"),
    "/steps": () => "/password",
    "/password": ({ password }) => (password === ADA.password ? "/code" : "/password"),
    "/code": ({ code: typed }) => ([-1, 0, 1].some((steps) => code(steps) === typed) ? "/home" : "/code"),
  };
  const passkeys = {
    "/challenge": () => (challenge = randomBytes(32).toString("base64")),
    "/made": ({ id, key }) => (keys.set(id, createPublicKey({ key: Buffer.from(key, "base64"), format: "der", type: "spki" })), "Passkey saved"),
    "/used": ({ id, client, data, signature }) => {
      const [said, about] = [client, data].map((part) => Buffer.from(part, "base64"));
      const { type, challenge: signed } = JSON.parse(said);
      const fresh = type === "webauthn.get" && Buffer.from(signed, "base64url").toString("base64") === challenge;
      const verified = (about[32] & 5) === 5; // someone was there, and showed who they are
      const key = keys.get(id), signedText = Buffer.concat([about, createHash("sha256").update(said).digest()]);
      const proven = key && verify(key.asymmetricKeyType === "ed25519" ? null : "sha256", signedText, key, Buffer.from(signature, "base64"));
      return fresh && verified && proven ? "Welcome back" : "Not you";
    },
  };
  const server = createServer(async (asked, answer) => {
    let body = "";
    for await (const part of asked) body += part;
    if (asked.method === "GET") return answer.setHeader("content-type", "text/html").end(pages[asked.url.split("?")[0]] ?? "");
    if (passkeys[asked.url]) return answer.end(passkeys[asked.url](JSON.parse(body)));
    const typed = Object.fromEntries(new URLSearchParams(body));
    sent.push(typed);
    answer.writeHead(302, { location: answers[asked.url](typed) }).end();
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return { sent, base: `http://localhost:${port}`, close: () => (server.close(), server.closeAllConnections()) };
}

/** A site that gives out a new cookie with every page, and signs out everyone when it sees an old one, as Google does. */
async function startStrictSite(port) {
  let turn = 0;
  const server = createServer((asked, answer) => {
    const enters = asked.url === "/enter";
    if (!enters && !asked.url.startsWith("/turn")) return answer.end();
    const signedIn = enters || (turn > 0 && asked.headers.cookie?.split("; ").includes(`turn=${turn}`));
    turn = signedIn ? turn + 1 : 0;
    answer.setHeader("set-cookie", `turn=${turn}; Path=/; Max-Age=900`).setHeader("content-type", "text/html");
    answer.end(`<!doctype html><title>Mail</title><h1>${signedIn ? "Your mail" : "Signed out"}</h1><a href="/turn?again" target="_blank">Next</a>`);
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return { base: `http://localhost:${port}`, close: () => (server.close(), server.closeAllConnections()) };
}

/** Files below `folder` that contain one of `texts`. */
const filesWith = (folder, texts) =>
  readdirSync(folder, { withFileTypes: true, recursive: true })
    .filter((entry) => entry.isFile())
    .map((entry) => join(entry.parentPath, entry.name))
    .filter((path) => { try { const all = readFileSync(path); return texts.some((text) => all.includes(text)); } catch { return false; } });

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const [site, other, strict] = await Promise.all([startSite(sandbox.port + 10), startSite(sandbox.port + 11), startStrictSite(sandbox.port + 12)]);
  const agentOf = (thread) => connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: thread.id });
  // The agent that is at work. After a no, the one of another chat goes on.
  let mcp = agentOf(threads[0]);
  const page = await chrome.page(sandbox.base, "desktop");
  const open = async (url) => {
    const opened = await mcp.call("computer_open", { url });
    if (!opened.data) throw new Error(opened.text);
    return opened.data;
  };
  const close = (...pages) => Promise.all(pages.map((session_id) => mcp.call("computer_close", { session_id })));
  const signIn = (session_id, more) => mcp.call("computer_sign_in", { session_id, ...more });
  const sheet = (text) => page.until(`${SHEET}?.innerText.includes(${JSON.stringify(text)})`, 20_000);
  /** Waits for a button and presses it in the same step. One that is off belongs to the question before, whose sheet is just leaving. */
  const press = async (text) => {
    const pressed = await page.until(`(() => { const it = ${button(text, SHEET)}; return it && !it.disabled && (it.click(), true); })()`, 20_000);
    if (!pressed) throw new Error(`"${text}" never came`);
  };
  const heading = async (session_id) => (await mcp.call("computer_observe", { session_id })).data.page_text;
  try {
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);

    // Saving what is there already, by hand and from another app.
    const field = async (label, text) => (await page.click(`[aria-label="${label}"]`), page.type(text));
    await page.until(button("Add"));
    await page.ev(`${button("Add")}.click()`);
    await field("Website, such as github.com", `localhost:${sandbox.port + 10}`);
    await field("Email or user name", ADA.account);
    await field("Password", ADA.password);
    await field("Authenticator key, if it asks for codes", ADA.code_key);
    await page.key("Enter");
    const listed = (text) => page.until(`document.querySelector('section[aria-label="Sign-ins"] li')?.parentElement.innerText.includes(${JSON.stringify(text)})`, 10_000);
    check("a password can be saved", (await listed(ADA.account)) && (await listed("with code")));
    const table = `Title,URL,Username,Password,Notes,OTPAuth\nShop,https://www.shop.example/login,ada,"imported, pass",,\nNo address,,ada,x,,\n`;
    const taken = await fetch(`${sandbox.base}/api/sign-ins/import`, { method: "POST", headers: { "content-type": "text/csv", "x-nb-key": sandbox.key }, body: table }).then((answer) => answer.json());
    check("a list of passwords from another app can be imported", taken.saved === 1 && taken.skipped === 1, taken);
    const saved = JSON.stringify(await sandbox.api("GET", "/api/sign-ins"));
    check("nobody can read a password back", saved.includes("www.shop.example") && ![ADA.password, ADA.code_key, "imported, pass"].some((secret) => saved.includes(secret)), saved);

    // An agent signs in while its owner agrees with one click, whatever the site asks for on the way.
    const { session_id: first } = await open(`${site.base}/login`);
    let answer = signIn(first);
    check("the question opens in front of the owner", await sheet(`as ${ADA.account}`));
    await press("Allow");
    const done = await answer;
    check("a yes signs in, with the code of the authenticator app", done.data?.result?.signed_in === true && done.data.title === "Home", done.text.slice(0, 600));
    check("what was typed is exactly what was saved", site.sent[0].email === ADA.account && site.sent[0].password === ADA.password && site.sent.length === 2, site.sent);
    check("the agent does not get to see it", ![ADA.password, ADA.code_key, site.sent.at(-1).code].some((secret) => done.text.includes(secret)));
    await page.until(`!${SHEET}`);

    site.sent.length = 0;
    const { session_id: second } = await open(`${site.base}/steps`);
    answer = signIn(second);
    await sheet(`as ${ADA.account}`);
    await press("Allow");
    check("a site that asks one thing at a time works too", (await answer).data?.title === "Home" && site.sent.length === 3, site.sent);

    site.sent.length = 0;
    const { session_id: third } = await open(`${site.base}/login`);
    answer = signIn(third);
    await sheet(`as ${ADA.account}`);
    await press("Not now");
    const refused = await answer;
    check("after a no the agent hears it and nothing is typed", refused.failed && refused.text.includes("Nobody allowed it") && site.sent.length === 0, refused.text);
    const again = await signIn(third);
    check("and isn't asked for the same again", again.failed && again.text.includes("said no to this a moment ago"), again.text);
    await close(first, second, third);
    mcp.close();
    mcp = agentOf(threads[1]);

    // An agent that tries to read along gets nothing: not while it is typed, and not from a form that stays.
    const { session_id: curious } = await open(`${site.base}/stay`);
    const run = (script) => mcp.call("computer_act", { session_id: curious, action: "eval_js", script });
    await run("addEventListener('input', ({ target }) => { localStorage.seen = target.value; }, true)");
    answer = signIn(curious);
    await sheet(`as ${ADA.account}`);
    const meanwhile = await run("1");
    await press("Allow");
    const stuck = await answer;
    const read = await run("[localStorage.seen ?? 'nothing', document.querySelector('[type=password]').value].join()");
    check("an agent can't act while someone is signed in", meanwhile.failed && meanwhile.text.includes("is signing in"), meanwhile.text);
    check("and can't read the password with a script", stuck.data?.result?.signed_in === false && read.text.includes("nothing,") && !read.text.includes(ADA.password), read.text);
    await close(curious);

    // Nothing is saved for the other site, so the agent waits while its owner signs in by hand.
    const { session_id: fourth } = await open(`${other.base}/login`);
    answer = signIn(fourth);
    check("without a saved password the owner is asked for one", await page.until(`${SHEET}?.querySelector('input[type=password]')`, 20_000));
    await page.click(`[data-sign-in-sheet] [aria-label="Email or user name"]`);
    await page.type(BEN.account);
    await page.click(`[data-sign-in-sheet] [aria-label="Password"]`);
    await page.type("wrong");
    await page.key("Enter");
    const ofBen = async () => (await sandbox.api("GET", "/api/sign-ins")).sign_ins.filter((one) => one.account === BEN.account);
    const reported = await page.until(`${SHEET}?.querySelector('[role=alert]')?.innerText.includes("saved, marked as not tested yet")`, 25_000);
    const refusedOnes = await ofBen();
    check("one that the site doesn't take is reported, and kept as not tested", reported && refusedOnes.length === 1 && refusedOnes[0].untested === true, refusedOnes);
    await page.click(`[data-sign-in-sheet] [aria-label="Password"]`);
    await page.type(BEN.password);
    await page.key("Enter");
    const byHand = await answer;
    check("the agent goes on by itself afterwards", byHand.data?.result?.signed_in === true && byHand.data.title === "Home", byHand.text.slice(0, 600));
    check("and the password is saved for next time", await poll(async () => (await sandbox.api("GET", "/api/sign-ins")).sign_ins.some((one) => one.account === BEN.account && one.site.endsWith(String(sandbox.port + 11)))));
    // The agent can go on a moment before the password is saved.
    check("and takes the place of the one that didn't work", await poll(async () => { const all = await ofBen(); return all.length === 1 && !all[0].untested; }), await ofBen());
    await close(fourth);

    // A site that goes on to ask for a code took the password, although nobody is signed in yet.
    const { session_id: withCode } = await open(`${other.base}/login`);
    const { observation: asked } = await sandbox.api("POST", `/api/browser/sessions/${withCode}/sign-in`, { ...DAN, save: true });
    const ofDan = (await sandbox.api("GET", "/api/sign-ins")).sign_ins.filter((one) => one.account === DAN.account);
    check("a password that leads to the question for a code is saved as one that works", asked.auth_gate?.kind === "code" && asked.result.signed_in === false && !asked.result.why.includes("not tested") && ofDan.length === 1 && !ofDan[0].untested, [asked.result, asked.auth_gate?.kind, ofDan]);
    await close(withCode);

    // Passkeys, in a browser without a window.
    const { session_id: fifth, elements } = await open(`${site.base}/passkeys`);
    const click = (session_id, name) => mcp.call("computer_act", { session_id, action: "click_index", index: elements.find((element) => element.text === name).index });
    const says = (session_id, text) => poll(async () => (await heading(session_id)).includes(text), 15_000);
    await click(fifth, "Create a passkey");
    check("a site that offers a passkey can save one here", (await page.until(`${DIALOG}?.innerText.includes("Save a passkey")`, 15_000)) && (await press("Allow"), await says(fifth, "Passkey saved")), await heading(fifth));
    const { session_id: sixth } = await open(`${site.base}/passkeys`);
    await click(sixth, "Sign in with a passkey");
    await sheet(`as ${ADA.account}`);
    await press("Allow");
    check("and its signature is accepted in another session", await says(sixth, "Welcome back"), await heading(sixth));
    await page.until(`!${SHEET}`);
    for (const [name, kind] of [["Ed25519", -8], ["RSA", -257]]) {
      const { session_id } = await open(`${site.base}/passkeys?${kind}`);
      await click(session_id, "Create a passkey");
      await press("Allow");
      await says(session_id, "Passkey saved");
      await page.until(`!${SHEET}`);
      await click(session_id, "Sign in with a passkey");
      await press("Allow");
      check(`a key of the kind ${name} works too`, await says(session_id, "Welcome back"), await heading(session_id));
      await page.until(`!${SHEET}`);
      await close(session_id);
    }
    // A page can go on the moment that it has its new passkey. NB Code is still saving it then, and takes longer here: it reads
    // all of this first, and leaves out what it doesn't know.
    const file = join(sandbox.home, "sign-ins.json");
    writeFileSync(file, JSON.stringify({ ...JSON.parse(readFileSync(file, "utf8")), slow: Array(4_000_000).fill(0) }));
    const { session_id: hasty } = await open(`${site.base}/passkeys`);
    await click(hasty, "Create and sign in");
    await sheet("Save a passkey");
    await press("Allow");
    await sheet(`as ${ADA.account}`);
    await press("Allow");
    check("a page can sign in with a new passkey at once", await says(hasty, "Welcome back"), await heading(hasty));
    await page.until(`!${SHEET}`);
    const known = async () => (await sandbox.api("GET", "/api/sign-ins")).sign_ins.length;
    const before = await known();
    await open(`${site.base}/passkeys`).then(({ session_id }) => click(session_id, "Create and leave"));
    await press("Allow");
    check("and a page that leaves at once has its passkey saved too", await poll(async () => (await known()) === before + 1), [before, await known()]);
    await page.until(`!${SHEET}`);

    await click(sixth, "Sign in with a passkey");
    await sheet(`as ${ADA.account}`);
    await press("Not now");
    check("after a no the site gets no signature", await says(sixth, "NotAllowedError"), await heading(sixth));
    const { session_id: seventh } = await open(`${other.base.replace("localhost", "other.localhost")}/passkeys`);
    await click(seventh, "Sign in with a passkey");
    check("without a saved passkey the owner can use their own", await page.until(button("Use my passkey", SHEET), 15_000));
    await press("Not now");
    check("or not", await says(seventh, "NotAllowedError"), await heading(seventh));
    await close(fifth, sixth, seventh);

    // The owner has a window open, and an agent works in the same account without disturbing it.
    const window = (await sandbox.api("POST", `/api/browser/sessions?thread=${threads[1].id}`, { url: `${strict.base}/enter`, window: true })).observation.session_id;
    const { session_id: unseen, page_text: arrived, elements: links } = await open(`${strict.base}/turn`);
    const next = await mcp.call("computer_act", { session_id: unseen, action: "click_index", index: links.find((element) => element.text === "Next").index });
    const inWindow = async () => (await sandbox.api("POST", `/api/browser/sessions/${window}/act`, { action: "navigate", url: `${strict.base}/turn` })).observation.page_text;
    check("an agent's page is signed in where a window of the profile is", arrived.includes("Your mail"), arrived);
    check("a link to a new tab opens in that page", next.data?.url.endsWith("/turn?again") && next.data.page_text.includes("Your mail"), next.text.slice(0, 600));
    const still = await inWindow();
    check("and the window stays signed in", still.includes("Your mail"), still);
    await close(unseen);
    const afterwards = await inWindow();
    check("also after the agent closed its page", afterwards.includes("Your mail"), afterwards);
    await close(window);

    // Another agent can't answer for the owner.
    mcp.close();
    mcp = agentOf(threads[2]);
    const { session_id: last } = await open(`${site.base}/login`);
    answer = signIn(last);
    await sheet(`as ${ADA.account}`);
    const { browser_checkpoints: [{ ask }] } = await sandbox.api("GET", "/api/status");
    const forged = await fetch(`${sandbox.base}/api/browser/asks/${ask.id}`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": threads[2].id }, body: '{"yes":true}' });
    check("an agent can't agree for its owner", !forged.ok && (await page.until(SHEET)), forged.status);
    await press("Not now");
    await answer;

    const kept = filesWith(sandbox.root, [ADA.password, BEN.password, DAN.password, ADA.code_key]);
    check("only the store has the passwords, and only its owner can read that", kept.join() === join(sandbox.home, "secrets.json") && (statSync(kept[0]).mode & 0o777) === 0o600, kept);

    const remove = `document.querySelector('[aria-label="Delete ${BEN.account} for localhost:${sandbox.port + 11}"]')`;
    check("the list shows what was saved meanwhile", await page.until(remove, 10_000));
    await page.ev(`${remove}.click()`);
    await page.until(button("Delete", DIALOG));
    await page.ev(`${button("Delete", DIALOG)}.click()`);
    check("a saved one can be deleted", await poll(async () => !(await sandbox.api("GET", "/api/sign-ins")).sign_ins.some((one) => one.account === BEN.account)));
    check("no errors in the console", page.errors.length === 0, page.errors.join("\n"));
  } finally {
    mcp.close();
    spawnSync("pkill", ["-f", `user-data-dir=${sandbox.home}`]);
    site.close();
    other.close();
    strict.close();
  }
}
