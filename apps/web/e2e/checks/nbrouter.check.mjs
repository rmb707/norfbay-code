// The optional private router, remote access and "Connect a computer". The daemon's answers for these are
// made up in the page, so nothing here can touch the real Keychain, Tailscale or a real account.
const FAKE_DAEMON = `(() => {
  const real = window.fetch;
  const router = { configured: false, routerUrl: "https://router.example.com", keyPrefix: null, balance: null };
  const access = { enabled: false, allowedOrigin: "https://code.example.com", tailscaleUrl: "https://mac.example.ts.net", tailscaleServeActive: false, activeTokens: [] };
  const calls = (window.__calls = []);
  const later = (days) => new Date(Date.now() + days * 86400000).toISOString();
  const answer = (method, path, body) => {
    switch (method + " " + path) {
      case "GET /api/nbrouter/status": return router;
      case "POST /api/nbrouter/accounts/import":
        return Object.assign(router, { configured: true, keyPrefix: body.accountKey.slice(0, 15) + "…", balance: { accountId: "a1", balanceUsd: 5, topupCode: null, checkoutUrls: {} } });
      case "DELETE /api/nbrouter/key": return Object.assign(router, { configured: false, keyPrefix: null, balance: null });
      case "GET /api/nbrouter/receipts": return { receipts: [{ id: "r1", createdAt: later(0), model: "near/qwen3.8-27b", provider: "near_ai", privacyTier: "tee", attested: true, promptTokens: 120, completionTokens: 30, totalCostUsd: 0.000123 }] };
      case "GET /api/tailscale/web-access": return access;
      case "PUT /api/tailscale/web-access": access.enabled = body.enabled; return access;
      case "POST /api/tailscale/serve/enable": access.tailscaleServeActive = true; return { ok: true };
      case "POST /api/tailscale/pair-tokens": {
        const made = { id: "pair_1", label: body.label, expiresAt: later(30) };
        access.activeTokens = [{ ...made, scopes: ["workspace:read"], createdAt: later(0), lastUsedAt: null }];
        return { ...made, token: "nb_pair_test", pairUrl: "https://code.example.com/#connect=https%3A%2F%2Fmac.example.ts.net&token=nb_pair_test" };
      }
      case "DELETE /api/tailscale/pair-tokens/pair_1": access.activeTokens = []; return { ok: true };
      case "GET /api/tailscale/status": return { connected: true, peers: [
        { hostname: "Studio", dns_name: "studio.example.ts.net.", os: "macOS", online: false, same_owner: true },
        { hostname: "Laptop", dns_name: "laptop.example.ts.net.", os: "windows", online: true, same_owner: true },
        { hostname: "Phone", dns_name: "phone.example.ts.net.", os: "iOS", online: true, same_owner: true },
        { hostname: "Guest", dns_name: "guest.example.ts.net.", os: "macOS", online: true, same_owner: false },
      ] };
      case "GET /api/tailscale/answers": return { answer: "yes" };
    }
  };
  window.fetch = async (input, init) => {
    const url = new URL(input instanceof Request ? input.url : input, location.href);
    const method = (init?.method ?? "GET").toUpperCase();
    const outside = url.origin !== location.origin;
    if (!outside && !/^\\/api\\/(nbrouter|tailscale\\/(web-access|serve|pair-tokens|status|answers))/.test(url.pathname)) return real(input, init);
    calls.push(method + " " + (outside ? url.origin : "") + url.pathname);
    const body = outside ? undefined : answer(method, url.pathname, init?.body ? JSON.parse(init.body) : undefined);
    return body ? Response.json(structuredClone(body)) : Response.json({ error: "not in this test" }, { status: 404 });
  };
})()`;

const ACCOUNT_KEY = `nbr_sub_${"0f".repeat(16)}_${"Ab-_".repeat(10)}xyz`;
const WALLET = "[data-nbrouter-wallet]";

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  for (const size of ["desktop", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: FAKE_DAEMON });
    const called = (call) => page.ev(`__calls.filter((c) => c === ${JSON.stringify(call)}).length`);
    const text = (selector) => page.ev(`document.querySelector(${JSON.stringify(selector)})?.innerText ?? ""`);
    const tooSmall = (selector) => page.settled().then(() => page.ev(`[...document.querySelectorAll(${JSON.stringify(`${selector} :is(button:not(.nb-switch, [role=radio], [aria-label=Close]), a, input, summary)`)})].filter((e) => { const r = e.getBoundingClientRect(); return r.width && r.height < ${size === "phone" ? 44 : 30}; }).map((e) => e.innerText || e.placeholder)`));
    const outside = (selector) => page.ev(`(() => { const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return [...document.querySelectorAll(${JSON.stringify(`${selector} :is(button, input, a, code)`)})].filter((e) => { const r = e.getBoundingClientRect(); return r.width && (r.left < box.left - 1 || r.right > box.right + 1); }).map((e) => e.innerText || e.placeholder); })()`);

    await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
    await page.ev(`localStorage.removeItem("nb-router:preview")`);
    await page.key(",", "m");
    await page.until("document.querySelector('[data-settings-modal] nav button')");
    await page.ev(`[...document.querySelectorAll('[data-settings-modal] nav button')].find((b) => b.innerText.trim() === "Providers").click()`);
    await page.until(`__calls.includes("GET /api/nbrouter/status")`);
    await page.settled();
    const offered = await text("[data-settings-modal]");
    check(`${size}: other routers and local models are offered`, ["OpenRouter", "Ollama", "LM Studio"].every((name) => offered.includes(name)));
    check(`${size}: the private router isn't, without a key for it`, !/private router|wallet|nbrouter/i.test(offered));

    // The rest is what people see who may try it.
    await page.ev(`localStorage.setItem("nb-router:preview", "on")`);
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
    await page.key(",", "m");
    await page.until("document.querySelector('[data-settings-modal] nav button')");
    const section = (name) => page.ev(`[...document.querySelectorAll('[data-settings-modal] nav button')].find((b) => b.innerText.trim() === ${JSON.stringify(name)}).click()`);
    await section("Providers");
    check(`${size}: the router says it isn't set up`, await page.until("document.querySelector('[data-router-status]')?.innerText === 'Not set up'"));
    check(`${size}: and that NB Code works without it`, (await text("[data-nbrouter-settings]")).includes("NB Code works without it"));

    check(`${size}: router buttons are big enough to touch`, (await tooSmall("[data-nbrouter-settings]")).length === 0, await tooSmall("[data-nbrouter-settings]"));
    check(`${size}: the router stays inside its column`, (await outside("[data-nbrouter-settings]")).length === 0, await outside("[data-nbrouter-settings]"));

    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/router-${size}.jpg`);
    await section("Computers");
    const toggle = "[data-remote-access] .nb-switch";
    check(`${size}: a website can't control this computer by default`, (await page.until(`document.querySelector("${toggle}")`)) && (await page.ev(`document.querySelector("${toggle}").getAttribute("aria-checked")`)) === "false");
    await page.click(toggle);
    check(`${size}: switching it on explains the risk first`, (await text("[data-confirm-pairing]")).includes("run commands on this computer") && (await called("PUT /api/tailscale/web-access")) === 0);
    await page.click("[data-confirm-pairing-on]");
    await page.until("document.querySelector('[data-pairing-name]')");
    await page.click("[data-pairing-name]");
    await page.type("Work laptop");
    await page.click("[data-create-pairing]");
    check(`${size}: a pairing link is shown once`, (await page.until("document.querySelector('[data-new-pairing] code')")) && (await text("[data-new-pairing] code")).includes("#connect="));
    check(`${size}: settings buttons are big enough to touch`, (await tooSmall("[data-remote-access]")).length === 0, await tooSmall("[data-remote-access]"));
    check(`${size}: settings stay inside their column`, (await outside("[data-remote-access]")).length === 0, await outside("[data-remote-access]"));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/remote-${size}.jpg`);
    await page.click("[data-pairing-row] button");
    await page.click("[data-pairing-row] button");
    check(`${size}: revoking removes the pairing and its link`, await page.until("!document.querySelector('[data-pairing-row], [data-new-pairing]')"));
    await page.click("[data-enable-serve]");
    check(`${size}: turning on remote access shows the address`, await page.until("document.querySelector('[data-remote-access] a[href=\"https://mac.example.ts.net\"]')"));

    await section("Providers");
    await page.until("document.querySelector('[data-open-wallet]')");
    await page.click("[data-open-wallet]");
    await page.until("document.querySelector('[data-get-credit]')");
    const link = (selector) => page.ev(`(({ href, target, rel }) => [href, target, rel])(document.querySelector(${JSON.stringify(selector)}))`);
    const accountPage = ["https://router.example.com/account", "_blank", "noreferrer"].join();
    check(`${size}: credit is bought on the router's own page, which isn't told who opened it`, (await link("[data-get-credit]")).join() === accountPage, await link("[data-get-credit]"));
    check(`${size}: wallet buttons are big enough to touch`, (await tooSmall(WALLET)).length === 0, await tooSmall(WALLET));
    check(`${size}: the wallet stays inside its window`, (await outside(WALLET)).length === 0, await outside(WALLET));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/wallet-new-${size}.jpg`);
    const paste = async (key) => {
      await page.click("[data-private-key]");
      await page.key("a", "m");
      await page.type(key);
      await page.click("[data-import-key]");
    };
    await paste(ACCOUNT_KEY);
    check(`${size}: a key that is pasted connects the wallet`, (await page.until("document.querySelector('[data-wallet-balance]')?.innerText === '$5.00'")) && (await called("POST /api/nbrouter/accounts/import")) === 1);
    check(`${size}: only the start of the key is shown`, (await text(WALLET)).includes("nbr_sub_0f0f0f0…") && !(await text(WALLET)).includes("Ab-_"));
    check(`${size}: keys and payments are managed on the router's page`, (await link("[data-account-page]")).join() === accountPage, await link("[data-account-page]"));
    check(`${size}: the connected wallet's buttons are big enough to touch`, (await tooSmall(WALLET)).length === 0, await tooSmall(WALLET));
    check(`${size}: and stay inside its window`, (await outside(WALLET)).length === 0, await outside(WALLET));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/wallet-account-${size}.jpg`);
    await page.ev(`[...document.querySelectorAll('${WALLET} [role=radio]')].find((it) => it.innerText === "Receipts").click()`);
    check(`${size}: receipts are listed`, await page.until("document.querySelector('[data-receipt-row]')?.innerText.includes('Verified hardware')"));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/wallet-receipts-${size}.jpg`);
    const listed = `performance.getEntriesByType("resource").filter((e) => new URL(e.name).pathname === "/api/status").length`;
    const before = await page.ev(listed);
    await page.key("Escape");
    check(`${size}: closing the wallet reloads the chat models`, await page.until(`${listed} > ${before}`, 3000));
    check(`${size}: closing the wallet returns to settings`, (await page.until("!document.querySelector('[data-nbrouter-wallet]')")) && (await page.ev("!!document.querySelector('[data-settings-modal]')")));
    check(`${size}: which now shows the balance`, await page.until("document.querySelector('[data-router-balance]')?.innerText === '$5.00'"));

    await page.click("[data-open-wallet]");
    await page.until("document.querySelector('[aria-label=\"Disconnect this device\"]')");
    await page.click('[aria-label="Disconnect this device"]');
    check(`${size}: disconnecting asks once more`, (await called("DELETE /api/nbrouter/key")) === 0);
    await page.click('[aria-label="Confirm: disconnect this device"]');
    check(`${size}: then the key is gone and another one can be added`, (await page.until("document.querySelector('[data-get-credit]')")) && (await called("DELETE /api/nbrouter/key")) === 1);
    await page.key("Escape");

    await section("Computers");
    await page.until("document.querySelector('[data-connect-computer]')");
    await page.click("[data-connect-computer]");
    check(`${size}: Connect a computer opens`, await page.until("document.querySelector('[data-tailscale-connect]')"));
    check(`${size}: the owner's other computers are listed, without phones or other people's`, (await page.until("document.querySelector('[data-machine-row=studio][data-machine-status=offline]')")) && (await page.ev("document.querySelectorAll('[data-machine-row]').length")) === 2);
    check(`${size}: one that is on can be opened`, await page.until("document.querySelector('[data-machine-row=laptop][data-machine-status=ready]')"));
    check(`${size}: and no token is asked for`, !(await page.ev("!!document.querySelector('[data-tailscale-token]')")));
    if (process.env.E2E_SHOTS) await page.shot(`${process.env.E2E_SHOTS}/computers-${size}.jpg`);
    await page.click("[data-machine-address]");
    await page.type("https://example.com");
    await page.click("[data-connect-address]");
    check(`${size}: an address outside Tailscale is refused`, await page.until("document.querySelector('[data-direct-address] [role=alert]')?.innerText.includes('.ts.net')"));
    check(`${size}: and nothing left the app`, (await page.ev("__calls.filter((c) => c.includes('http'))")).length === 0, await page.ev("__calls.filter((c) => c.includes('http'))"));
    check(`${size}: connect buttons are big enough to touch`, (await tooSmall("[data-tailscale-connect]")).length === 0, await tooSmall("[data-tailscale-connect]"));
    check(`${size}: connect stays inside its window`, (await outside("[data-tailscale-connect]")).length === 0, await outside("[data-tailscale-connect]"));
    check(`${size}: nothing is logged as an error`, page.errors.length === 0, page.errors.slice(0, 3));
    await page.close();
  }
}
