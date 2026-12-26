// The public website, run by its real Worker, drives a real daemon after pairing and loses access when the pairing ends.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { openSite } from "../website.mjs";

// Counts the packed pieces of the event connection.
const COUNT = `(() => { const Socket = window.WebSocket; window.__packed = 0;
  window.WebSocket = class extends Socket { constructor(...a) { super(...a); if (String(a[0]).includes("/api/events/ws")) this.addEventListener("message", ({ data }) => { if (typeof data !== "string") window.__packed++; }); } };
})()`;

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  /** The status a page gets from the daemon, or "blocked" when the browser won't let it see the answer. */
  const reach = (page, path, token) => page.ev(`fetch(${JSON.stringify(sandbox.base + path)}, { headers: ${JSON.stringify(token ? { "X-NB-Pair-Token": token } : {})} }).then((r) => r.status, () => "blocked")`);

  const page = await openSite(chrome);
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: COUNT });
  await page.visit("/");
  check("the website works without a computer", await page.until("document.querySelector('[data-hosted-start]')"));
  check("and can't read this one while web access is off", (await reach(page, "/api/projects/tree")) === "blocked");

  await sandbox.api("PUT", "/api/tailscale/web-access", { enabled: true });
  const pairing = await sandbox.api("POST", "/api/tailscale/pair-tokens", { label: "Test laptop" });
  check("nor once it is on, without a pairing", (await reach(page, "/api/projects/tree")) === 401);

  const evil = await openSite(chrome, "https://evil.example", () => new Response("<!doctype html><title>x</title>", { headers: { "Content-Type": "text/html" } }));
  await evil.visit("/");
  await evil.until("document.title === 'x'");
  check("another website can't use a stolen pairing", (await reach(evil, "/api/projects/tree", pairing.token)) === "blocked");
  await evil.close();

  await page.visit(`/?project=${project.id}&thread=${threads[0].id}#connect=${encodeURIComponent(sandbox.base)}&token=${pairing.token}`);
  check("a pairing link asks first and names the computer", (await page.until("document.querySelector('[data-confirm-link]')")) && (await page.ev("document.querySelector('[data-confirm-link]').innerText")).includes(new URL(sandbox.base).host));
  check("the token is gone from the address bar", !(await page.ev("location.href")).includes("nb_pair_"));
  await page.ev("[...document.querySelectorAll('[data-confirm-link] button')].find((b) => b.innerText.trim() === 'Connect').click()");
  check("connecting opens the full app", (await page.until("document.querySelector('[data-machine-bar=connected]') && document.querySelector('.nb-composer-input')", 15_000)), await page.ev("document.body.innerText.slice(0, 400)"));
  check("with this computer's projects", await page.until("document.body.innerText.includes('Project 1')"));

  await page.click(".nb-composer-input");
  await page.type("[[think]] Change the header");
  await page.key("Enter");
  check("a message runs there and the reply streams back", await page.until("document.querySelector('[data-timeline-scroll]')?.innerText.includes('Here is the plan')", 15_000));
  await page.until("!document.querySelector('[data-stop-turn-btn]')", 15_000);
  const { timeline } = await sandbox.api("GET", `/api/threads/${threads[0].id}/state`);
  check("its events come packed, as on any other device", (await page.ev("window.__packed")) > 5, await page.ev("window.__packed"));
  check("and is saved on the computer", timeline.at(-1).content.includes("Here is the plan"));
  check("no token is ever put in a URL", !page.requests.some(({ url }) => url.includes("nb_pair_")));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));

  await page.ev(`fetch("/api/tailscale/pair-tokens", { method: "POST", headers: { "Content-Type": "application/json" }, body: '{"label":"Another"}' }).catch(() => null)`);
  check("it can't make itself another pairing", (await sandbox.api("GET", "/api/tailscale/web-access")).activeTokens.length === 1);
  const useTool = (name) => page.ev(`fetch("/api/mcp", { method: "POST", headers: { "Content-Type": "application/json" }, body: ${JSON.stringify(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: {} } }))} }).then((r) => r.text())`);
  for (const tool of ["nb_secret_run", "nb_mcp_save"]) check(`it can't use ${tool}`, (await useTool(tool)).includes("only runs for agents on NB Code's own computer"));

  // A program that prints but never reads fills the terminal's input, which must not keep it open.
  writeFileSync(join(sandbox.home, ".zshrc"), "");
  const type = (data) => `window.__shell.send(${JSON.stringify(JSON.stringify({ type: "input", data }))})`;
  await page.ev(`(() => { window.__out = ""; const s = window.__shell = new WebSocket("/api/projects/${project.id}/terminal/ws?session=test&cols=80&rows=24"); s.binaryType = "arraybuffer"; s.onmessage = (e) => { if (typeof e.data !== "string") window.__out += new TextDecoder().decode(e.data); }; s.onclose = () => { window.__shut = true; }; })()`);
  await page.until("window.__shell.readyState === 1");
  await page.ev(type("while :; do echo tick-$((1+1)); sleep 0.05; done\n"));
  check("its terminal runs on the computer", await page.until("window.__out.split('tick-2').length > 3"));
  await page.ev(type("\n" + "x".repeat(8000)));
  await page.until("false", 300);
  await sandbox.api("DELETE", `/api/tailscale/pair-tokens/${pairing.id}`);
  check("revoking closes a terminal that ignores its input", await page.until("window.__shut", 3000));
  check("revoking says so on the website", await page.until("document.querySelector('[data-machine-bar=ended]')", 15_000));
  check("and the token stops working", (await reach(page, "/api/projects/tree", pairing.token)) === 401);
  await page.close();
}
