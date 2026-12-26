// Standing yes ("hands-free") for a saved sign-in: once the owner turns it on for an exact site, agents sign in
// (including TOTP codes) without any prompt or interruption, while still never seeing the password.
// Negative cases: agents cannot enable hands-free (403), tampering sign-ins.json on disk fails, and turning it off
// makes it ask again.
import { createHmac } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { button, connect } from "../helpers.mjs";
import { daemon, keyFor } from "../sandbox.mjs";

process.env.NB_BROWSER_HEADLESS = "1";
export const options = { projects: 1, threads: 2, messages: 0 };

const ADA = { account: "ada@example.com", password: "correct horse battery", code_key: "JBSWY3DPEHPK3PXP" };
const SHEET = "document.querySelector('[data-sign-in-sheet]')";

function code(steps = 0) {
  const bits = [...ADA.code_key].map((l) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(l).toString(2).padStart(5, "0")).join("");
  const key = Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2)));
  const time = Buffer.alloc(8);
  time.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + steps));
  const hash = createHmac("sha1", key).update(time).digest();
  return String((hash.readUInt32BE(hash[19] & 15) & 0x7fffffff) % 1_000_000).padStart(6, "0");
}

async function startSite(port) {
  const sent = [];
  const form = (action, fields) => `<!doctype html><title>Sign in</title><h1>Sign in</h1><form method="post" action="${action}">${fields}<button>Next</button></form>`;
  const pages = {
    "/login": form("/login", '<input name="email" type="email" placeholder="Email"><input name="password" type="password">'),
    "/code": form("/code", '<label>Enter the 6-digit code <input name="code" inputmode="numeric" autocomplete="one-time-code"></label>'),
    "/home": "<!doctype html><title>Home</title><h1>Welcome hands-free</h1>",
  };
  const answers = {
    "/login": ({ email, password }) => (email === ADA.account && password === ADA.password ? "/code" : "/login"),
    "/code": ({ code: typed }) => ([-1, 0, 1].some((s) => code(s) === typed) ? "/home" : "/code"),
  };
  const server = createServer(async (asked, answer) => {
    let body = "";
    for await (const part of asked) body += part;
    if (asked.method === "GET") return answer.setHeader("content-type", "text/html").end(pages[asked.url.split("?")[0]] ?? "");
    const typed = Object.fromEntries(new URLSearchParams(body));
    sent.push(typed);
    answer.writeHead(302, { location: answers[asked.url](typed) }).end();
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return { sent, base: `http://localhost:${port}`, close: () => (server.close(), server.closeAllConnections()) };
}

export default async function ({ sandbox, chrome, check }) {
  const { project, threads } = sandbox.projects[0];
  const site = await startSite(sandbox.port + 10);
  const mcp = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id });
  const page = await chrome.page(sandbox.base, "desktop");
  try {
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=browser`);

    // 1. Save a password with "Let agents sign in without asking" checked via the real UI.
    const field = async (label, text) => (await page.click(`[aria-label="${label}"]`), page.type(text));
    await page.until(button("Add"));
    await page.ev(`${button("Add")}.click()`);
    await field("Website, such as github.com", `localhost:${sandbox.port + 10}`);
    await field("Email or user name", ADA.account);
    await field("Password", ADA.password);
    await field("Authenticator key, if it asks for codes", ADA.code_key);
    await page.ev(`document.querySelector('section[aria-label="Sign-ins"] form input[type="checkbox"]').click()`);
    await page.key("Enter");
    const badge = await page.until(`document.querySelector('section[aria-label="Sign-ins"]')?.innerText.includes("Without asking")`, 10_000);
    check("a hands-free sign-in shows 'Without asking' in the list", Boolean(badge));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/sign-in-hands-free.jpg`);

    const list = await sandbox.api("GET", "/api/sign-ins");
    const saved = list.sign_ins[0];
    check("API reports hands_free: true and no secret", saved?.hands_free === true && !JSON.stringify(list).includes(ADA.password), saved);

    // 2. Agent signs in completely hands-free (password + TOTP code) with ZERO prompt or sheet!
    const opened = await mcp.call("computer_open", { url: `${site.base}/login` });
    const sessionId = opened.data.session_id;
    const signed = await mcp.call("computer_sign_in", { session_id: sessionId });
    check(
      "agent signs in with password and authenticator code without interrupting the owner",
      !signed.failed && signed.data?.result?.signed_in === true && signed.data?.title === "Home" && site.sent.length === 2,
      signed.data || signed.text,
    );
    check("agent still never sees the password or code", ![ADA.password, ADA.code_key, site.sent.at(-1)?.code].some((s) => s && signed.text.includes(s)));
    const sheetVisible = await page.ev(`Boolean(${SHEET})`);
    check("no sign-in prompt opened on screen", !sheetVisible, sheetVisible);
    await mcp.call("computer_close", { session_id: sessionId });

    // 3. Negative case: an agent CANNOT toggle hands_free via API (403).
    const agentAttempt = await fetch(`${sandbox.base}/api/sign-ins/${saved.id}`, {
      method: "PATCH",
      headers: { "content-type": "application/json", "x-nb-asker": threads[0].id, "x-nb-key": keyFor(sandbox.base) },
      body: JSON.stringify({ hands_free: false }),
    });
    check("an agent cannot change hands_free via the API (403)", agentAttempt.status === 403, agentAttempt.status);

    // 4. Turn hands_free OFF in the UI and verify it asks again, then use "Always allow" to turn it back ON!
    await page.ev(`${button("Without asking", "document.querySelector('section[aria-label=\"Sign-ins\"]')")}.click()`);
    const backToAsk = await page.until(`document.querySelector('section[aria-label="Sign-ins"]')?.innerText.includes("Ask each time")`, 10_000);
    check("owner can toggle back to 'Ask each time'", Boolean(backToAsk));

    site.sent.length = 0;
    const second = await mcp.call("computer_open", { url: `${site.base}/login` });
    const pending = mcp.call("computer_sign_in", { session_id: second.data.session_id });
    check("after turning hands-free off, the prompt asks again", await page.until(`${SHEET}?.innerText.includes("Always allow")`, 15_000));
    await page.ev(`${button("Always allow", SHEET)}.click()`);
    const afterAlways = await pending;
    check("clicking 'Always allow' signs in and re-enables hands-free", afterAlways.data?.result?.signed_in === true && afterAlways.data?.title === "Home", afterAlways.data || afterAlways.text);
    const listAfter = await sandbox.api("GET", "/api/sign-ins");
    check("sign-in is now hands_free again", listAfter.sign_ins[0]?.hands_free === true, listAfter.sign_ins[0]);
    await mcp.call("computer_close", { session_id: second.data.session_id });

    // 5. Negative case: turning hands-free off and tampering sign-ins.json on disk to set hands_free: true fails!
    await sandbox.api("PATCH", `/api/sign-ins/${saved.id}`, { hands_free: false });
    const file = join(sandbox.home, "sign-ins.json");
    const json = JSON.parse(readFileSync(file, "utf8"));
    json.sign_ins[0].hands_free = true;
    writeFileSync(file, JSON.stringify(json));
    const third = await mcp.call("computer_open", { url: `${site.base}/login` });
    const tampered = await mcp.call("computer_sign_in", { session_id: third.data.session_id });
    check("tampering hands_free on disk fails and never signs in", tampered.failed && !tampered.text.includes(ADA.password), tampered.text);
    await mcp.call("computer_close", { session_id: third.data.session_id });
  } finally {
    mcp.close();
    site.close();
  }
}
