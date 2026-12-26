// Choosing a computer on the public website: its owner allows the website there, and the browser comes back
// connected, with one wallet. The wallet's answers are made up in the page, so no real Keychain or account is used.
import { readFileSync } from "node:fs";
import { sleep } from "../browser.mjs";
import { SITE, openSite } from "../website.mjs";

const ACCOUNT_KEY = `nbr_sub_${"0f".repeat(16)}_${"Ab-_".repeat(10)}xyz`;

const { model: machineModel, key: machineKey } = JSON.parse(readFileSync(new URL("../../../../crates/nb-providers/src/sealed_machines.json", import.meta.url), "utf8")).find(({ id }) => id === "near/qwen3.8-27b");
const QWEN = { id: "near/qwen3.8-27b", owned_by: "near_ai", nbrouter: { configured: true, context_window: 262144, sealed: { model: machineModel, machine_key: machineKey } } };

const FAKE_WALLETS = `(() => {
  if (location.origin !== ${JSON.stringify(SITE)}) return;
  const real = window.fetch;
  window.__askedRouter = 0;
  const saved = (name) => JSON.parse(sessionStorage.getItem(name) ?? "false");
  window.fetch = async (input, init) => {
    const url = new URL(input instanceof Request ? input.url : input, location.href);
    const inRouter = url.hostname === "router.norfbay.ai";
    if (!inRouter && !url.pathname.startsWith("/api/nbrouter/")) return real(input, init);
    window.__askedRouter += inRouter;
    if (url.pathname.endsWith("/models")) return Response.json({ data: [${JSON.stringify(QWEN)}] });
    if (url.pathname.endsWith("/machines/evidence")) return Response.json({ nonces: [], machines: [], software: { list: "", signature: "" } });
    if (url.pathname.endsWith("/chat/completions")) window.__sentPrompts = (window.__sentPrompts ?? 0) + 1;
    if (url.pathname.endsWith("/pricing")) return Response.json({ models: [] });
    if (url.pathname.endsWith("/attestation")) return Response.json({});
    if (url.pathname.endsWith("/audio/transcriptions")) {
      const file = await init.body.arrayBuffer();
      const samples = new Int16Array(file, 44);
      window.__heard = { start: new TextDecoder().decode(file.slice(0, 4)), seconds: samples.length / 16_000, loudest: Math.max(...samples), tier: init.headers["X-NB-Privacy-Tier"] };
      return Response.json({ text: "Make the header smaller" });
    }
    if (inRouter) return Response.json({ user_id: "0f", balanceUsd: "12.5" });
    if (url.pathname.endsWith("/accounts/import")) sessionStorage.setItem("fake-imported", JSON.stringify(JSON.parse(init.body).accountKey === ${JSON.stringify(ACCOUNT_KEY)}));
    const balance = { accountId: "0f", balanceUsd: 12.5, topupCode: "r4nd0m", checkoutUrls: { 10: "https://buy.stripe.com/test" } };
    const configured = saved("fake-imported");
    return Response.json({ configured, routerUrl: "https://router.norfbay.ai", keyPrefix: configured ? "nbr_sub_0f0f0f0…" : null, balance: configured ? balance : null });
  };
})()`;

export default async function ({ sandbox, chrome, check }) {
  const access = () => sandbox.api("GET", "/api/tailscale/web-access");
  for (const size of ["desktop", "phone"]) {
    const page = await openSite(chrome, SITE, undefined, size);
    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: FAKE_WALLETS });
    // This browser is already allowed on the owner's computer (never on the hosted website's origin).
    await page.send("Page.addScriptToEvaluateOnNewDocument", {
      source: `if (self === top && self.origin === ${JSON.stringify(new URL(sandbox.base).origin)}) Object.defineProperty(self, "__nbKey", { value: ${JSON.stringify(sandbox.key)} });`,
    });
    const text = (selector) => page.ev(`document.querySelector(${JSON.stringify(selector)})?.innerText ?? ""`);
    const button = (selector, name) => page.ev(`[...document.querySelectorAll(${JSON.stringify(`${selector} button`)})].find((b) => b.innerText.trim() === ${JSON.stringify(name)}).click()`);
    const tooSmall = (selector) => page.settled().then(() => page.ev(`[...document.querySelectorAll(${JSON.stringify(`${selector} :is(button:not([aria-label=Close]), a, input, summary)`)})].filter((e) => { const r = e.getBoundingClientRect(); return r.width && r.height < 44; }).map((e) => e.innerText || e.placeholder)`));
    const wide = () => page.ev("document.documentElement.scrollWidth > innerWidth || [...document.querySelectorAll('[data-machine-bar] button')].some((b) => b.getBoundingClientRect().right > innerWidth + 1)");
    const pairings = async () => (await access()).activeTokens.map((token) => token.id).join();
    const before = await pairings();

    await page.visit("/");
    await page.until("document.querySelector('[data-hosted-start], [data-hosted-chat], [data-machine-bar]')");
    await page.ev("localStorage.clear()");
    await page.visit("/?new=1");
    check(`${size}: a new visitor is asked to connect a computer`, await page.until("document.querySelector('[data-hosted-start] [data-connect-computer]')"));
    const start = await text("[data-hosted-start]");
    check(`${size}: signing in with NorfBay is not offered before its relay runs`, !/NorfBay account|sign in with norfbay/i.test(start) && !(await page.ev("document.querySelector('[data-norfbay-sign-in]')")), start);
    check(`${size}: and reads about local models and other routers, not about ours`, /Ollama/.test(start) && /OpenRouter/.test(start) && !/wallet|private chat|nbrouter/i.test(start), start);
    const download = await page.ev("document.querySelector('[data-download-app]')?.href ?? ''");
    check(`${size}: the app is offered where it runs`, (await page.ev("/Mac/.test(navigator.platform) && !navigator.maxTouchPoints")) ? /\/releases\/latest\/download\/NB-Code-macos-arm64\.dmg$/.test(download) : download === "", download);
    check(`${size}: which nobody has asked for anything`, (await page.ev("window.__askedRouter")) === 0);
    check(`${size}: the first page fits`, !(await wide()));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/start-${size}.jpg`);
    await page.ev(`localStorage.setItem("nb-router:key:https://router.norfbay.ai", ${JSON.stringify(ACCOUNT_KEY)})`);
    await page.visit("/?fresh=1");
    check(`${size}: the website shows its wallet`, await page.until("document.querySelector('[data-open-wallet]')?.innerText === 'Wallet $12.50'"));
    await page.click("[data-voice=idle]");
    check(`${size}: speaking first says that others can hear it`, await page.until("/our router .* can hear the recording/.test(document.body.innerText)") && !(await page.ev("!!document.querySelector('[data-voice=recording]')")));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/voice-${size}.jpg`);
    await page.click("[data-voice=idle]");
    await page.until("document.querySelector('[data-voice=recording]')");
    await sleep(1500);
    await page.click("[data-voice=recording]");
    check(`${size}: what is said there becomes text`, await page.until("document.querySelector('.nb-composer-input').value === 'Make the header smaller'"));
    const heard = await page.ev("window.__heard");
    check(`${size}: from a recording the router can measure`, heard?.start === "RIFF" && heard.seconds > 1 && heard.seconds < 10 && heard.loudest > 1000 && heard.tier === "zdr_speed", heard);

    // The check of the machines is WebAssembly, which the website's policy has to let run.
    await page.click(".nb-composer-input");
    await page.key("Enter");
    check(`${size}: nothing is sent to machines that don't prove what they are`, (await page.until("/couldn't prove that it runs on locked hardware/.test(document.querySelector('[data-reply=done]')?.innerText)")) && !(await page.ev("window.__sentPrompts")), await text("[data-reply]"));
    check(`${size}: and the check could run`, (await text("[data-reply=done]")).includes("The proof doesn’t answer this device"), await text("[data-reply]"));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/unproven-${size}.jpg`);

    const ask = async () => {
      await page.until("document.querySelector('[data-connect-computer]')");
      await page.click("[data-connect-computer]");
      await page.until("document.querySelector('[data-machine-address]')");
      await page.click("[data-machine-address]");
      await page.type(sandbox.base);
      await page.click("[data-connect-address]");
      return page.until(`location.origin === ${JSON.stringify(sandbox.base)} && document.querySelector('[data-allow-website]')`, 15_000);
    };
    await page.click("[data-connect-computer]");
    await page.until("document.querySelector('[data-tailscale-connect]')");
    await page.settled();
    if (size === "phone") check(`${size}: connect buttons are big enough to touch`, (await tooSmall("[data-tailscale-connect]")).length === 0, await tooSmall("[data-tailscale-connect]"));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/connect-${size}.jpg`);
    await page.key("Escape");

    check(`${size}: choosing a computer asks its owner on the computer's own page`, await ask());
    const asked = await text("[data-approve-website]");
    check(`${size}: which names the website and what it can do`, asked.includes("code.norfbay.ai") && asked.includes("run commands"));
    check(`${size}: nothing is allowed before the owner says so`, (await pairings()) === before);
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/approve-${size}.jpg`);
    await button("[data-approve-website]", "Don't allow");
    check(`${size}: refusing goes back to the website, still not connected`, (await page.until(`location.origin === ${JSON.stringify(SITE)} && document.querySelector('[data-hosted-chat]')`, 15_000)) && (await pairings()) === before);

    await ask();
    await page.click("[data-allow-website]");
    check(`${size}: allowing it comes back connected, on the website`, (await page.until("document.querySelector('[data-machine-bar=connected]') && document.querySelector('.nb-composer-input')", 20_000)) && (await page.ev("location.origin")) === SITE);
    check(`${size}: with that computer's projects`, await page.until("fetch('/api/workspace/tree').then((r) => r.text()).then((t) => t.includes('Project 1'))", 10_000));
    check(`${size}: and no token left in the address bar`, !(await page.ev("location.href")).includes("nb_pair_"));

    check(`${size}: the wallet can come along`, await page.until("document.querySelector('[data-bar=share-wallet]')"));
    check(`${size}: the bar fits`, !(await wide()));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/share-${size}.jpg`);
    await page.click("[data-bar=share-wallet]");
    check(`${size}: after naming the computer that gets it`, (await page.until("document.querySelector('[data-share-wallet]')")) && (await text("[data-share-wallet]")).includes(new URL(sandbox.base).host));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/share-ask-${size}.jpg`);
    await page.click("[data-share-confirm]");
    check(`${size}: then the computer has it`, await page.until("document.querySelector('[data-bar=wallet]')?.innerText === 'Wallet $12.50'"));
    check(`${size}: the bar still fits`, !(await wide()));
    await page.click("[data-bar=wallet]");
    check(`${size}: money is added without leaving`, await page.until("document.querySelector('[data-nbrouter-wallet] a[href^=\"https://buy.stripe.com/test?client_reference_id=r4nd0m\"]')"));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/wallet-${size}.jpg`);
    await page.key("Escape");

    await button("[data-machine-bar]", "Switch");
    check(`${size}: switching lists computers without a token`, (await page.until("document.querySelector('[data-other-computers]')")) && !(await page.ev("!!document.querySelector('[data-tailscale-token]')")));
    await page.key("Escape");
    check(`${size}: allowing it again replaced this browser's pairing`, (await access()).activeTokens.length === 1 && (await pairings()) !== before);
    check(`${size}: nothing is logged as an error`, page.errors.length === 0, page.errors.slice(0, 3));

    await sandbox.api("PUT", "/api/tailscale/web-access", { enabled: false });
    await button("[data-machine-bar]", "Leave");
    check(`${size}: after web access was turned off, connecting asks the owner again`, await ask());
    await page.close();
  }

  const framed = await fetch(sandbox.base);
  check("another website can't show the approval page inside its own", framed.headers.get("x-frame-options") === "SAMEORIGIN");
}
