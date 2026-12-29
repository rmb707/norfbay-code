// To move what a site keeps in databases, NB Code opens a copy of them in the browser they are in. That one reaches no
// server, even if it holds no request for NB Code, and nothing of the copy is left, also when NB Code crashes meanwhile.
// With NB_BROWSER_BIN set to the real NB Browser this is checked for both.
import { createSocket } from "node:dgram";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { networkInterfaces, tmpdir } from "node:os";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { connect, poll } from "../helpers.mjs";
import { everyWay } from "../leaking-browser.mjs";
import { daemon } from "../sandbox.mjs";

const file = (name) => fileURLToPath(new URL(`../${name}`, import.meta.url));
const given = process.env.NB_BROWSER_BIN ?? "", isReal = basename(given) === "blood-browser";
const folder = mkdtempSync(join(tmpdir(), "nb-leaks-"));
const leaking = (name, program) => {
  writeFileSync(join(folder, name), `#!/bin/sh\nexec "${process.execPath}" "${file("leaking-browser.mjs")}" "${folder}" "${program}" "$@"\n`, { mode: 0o755 });
  return join(folder, name);
};
const nbBrowser = leaking("blood-browser", isReal ? given : file("blood-browser.mjs")), chrome = leaking("chrome.sh", file("hidden-chrome.sh"));
const sum = createHash("sha256").update(readFileSync(nbBrowser)).digest("hex");
export const options = { projects: 1, threads: 1, messages: 1, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_BROWSER_BIN: nbBrowser, NB_BROWSER_TRIES: sum, NB_REAL_CHROME_BIN: chrome } };

const PAGE = `<!doctype html><title>…</title><link rel=icon href="data:,"><script>
  const asked = indexedDB.open("app", 1);
  asked.onupgradeneeded = () => asked.result.createObjectStore("users");
  const users = (how) => asked.result.transaction("users", how).objectStore("users");
  const shows = () => (users("readonly").get("me").onsuccess = ({ target }) => (document.title = target.result ?? "Nobody"));
  asked.onsuccess = shows;
  const signIn = (name) => new Promise((done) => (users("readwrite").put(name, "me").transaction.oncomplete = () => done(shows())));</script>`;

export default async function ({ sandbox, check }) {
  const { base, home, port, projects } = sandbox;
  const seen = [];
  const site = createServer((request, answer) => {
    if (request.url !== "/page") seen.push(request.url);
    answer.setHeader("content-type", "text/html; charset=utf-8");
    answer.end(request.url === "/page" ? PAGE : request.url === "/film" ? "<title>Film</title><video width=480 height=270></video>" : "");
  }).on("upgrade", (request, socket) => (seen.push(request.url), socket.destroy()));
  const calls = createSocket("udp4").on("message", () => seen.push("/out/call"));
  await Promise.all([new Promise((resolve) => site.listen(port + 10, resolve)), new Promise((resolve) => calls.bind(port + 10, resolve))]);
  const host = Object.values(networkInterfaces()).flat().find((net) => net.family === "IPv4" && !net.internal).address;
  const at = `http://${host}:${port + 10}`;
  await sandbox.api("PATCH", `/api/projects/${projects[0].project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy: "full_bypass" });
  const newAgent = () => connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: base, NB_CODE_HOME: home, HOME: home, NB_CODE_THREAD_ID: projects[0].threads[0].id });
  let agent = newAgent();
  const open = async (profile_id, path) => (await agent.call("computer_open", { url: at + path, profile_id })).data ?? {};
  const close = (page) => agent.call("computer_close", { session_id: page.session_id });
  const run = (page, script) => sandbox.api("POST", `/api/browser/sessions/${page.session_id}/evaluate`, { script });
  const account = async (name) => (await sandbox.api("POST", "/api/browser/profiles", { name })).profile.id;
  const title = async (page) => {
    let data;
    await poll(async () => (data = (await agent.call("computer_observe", { session_id: page.session_id })).data)?.title !== "…");
    return data?.title;
  };
  const says = (page) => [page.browser, page.title, page.load_error, page.notice].filter(Boolean).join(" | ");
  const copies = () => { try { return readdirSync(join(home, "browser-sessions")).filter((name) => name.startsWith("copy")); } catch { return []; } };
  /** Signs in in one browser and opens the account so that it would have to go to the other. */
  const signIn = async (profile, browser) => {
    const film = browser === "Chrome" && (await open(profile, "/film")), page = await open(profile, "/page");
    await run(page, "signIn('Ada')");
    return { page, end: async () => { await close(page); if (film) await close(film); } };
  };
  try {
    for (const [from, asks] of [["Chrome", "/page"], isReal && ["NB Browser", "/film"]].filter(Boolean)) {
      const profile = await account(`From ${from}`), ways = ["beacon", "events", "fetch", "frame", "picture", "socket", "worker", ...(from === "Chrome" ? ["call"] : [])];
      const { page, end } = await signIn(profile, from);
      await run(page, everyWay(at));
      const all = () => ways.filter((way) => !seen.includes(`/out/${way}`));
      check(`every way out of ${from} leads to the server when the account is in use`, await poll(() => !all().length), [says(page), "missing:", all()]);
      await end();
      seen.length = 0;
      const stays = await open(profile, asks), left = seen.filter((path) => path !== "/film");
      check(`no way leads there while a copy of it is open in ${from}`, !left.length && /data that can't be read/.test(stays.browser), [says(stays), left]);
      check("and nothing of the copy is left", await poll(() => !copies().length), copies());
      const again = asks === "/page" ? stays : await open(profile, "/page");
      check("the account is still signed in where it was", (await title(again)) === "Ada" && again.browser.startsWith(from), says(again));
      await close(stays);
      if (again !== stays) await close(again);
    }

    const profile = await account("Crash");
    await (await signIn(profile, "Chrome")).end();
    writeFileSync(join(folder, "hangs"), "");
    void open(profile, "/page");
    await poll(() => copies().length, 20_000);
    const [copy] = copies(), rights = copy && (statSync(join(home, "browser-sessions", copy)).mode & 0o777).toString(8);
    check("only its owner can open the folder of a copy", rights === "700", [copy, rights]);
    await sandbox.restart("SIGKILL");
    agent.close();
    agent = newAgent();
    check("after a crash of NB Code meanwhile, the copy is deleted at the next start", copy && (await poll(() => !copies().length)), copies());
    rmSync(join(folder, "hangs"));
    const page = await open(profile, "/page");
    check("and the account is still signed in", (await title(page)) === "Ada", says(page));
  } finally {
    agent.close();
    site.close();
    calls.close();
    if (existsSync(folder)) rmSync(folder, { recursive: true });
  }
}
