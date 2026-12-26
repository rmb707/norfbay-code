// Someone new sees no release notes, an unanswered check never reads "up to date", a new version is offered
// once, a failed installation is reported, and an open window loads the new version by itself, once.
import http from "node:http";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { version } = await sandbox.api("GET", "/api/health");
  const status = () => sandbox.api("GET", "/api/updates/status");
  const notice = (kind) => `document.querySelector('[data-update-notice-popup=${kind}]')`;
  const page = await chrome.page(sandbox.base);
  // A stand-in for the health answer of another build.
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `(()=>{const real=window.fetch;window.fetch=async(url,init)=>{const sha=localStorage.getItem('test-sha');if(url==='/api/health')window.__healthAsked=true;return url==='/api/health'&&sha?new Response(JSON.stringify({web_dist_sha:sha,frontend_backend_matched:true})):real(url,init)}})()` });

  // First start
  await page.goto("/");
  await page.until("document.querySelector('.nb-composer-input')");
  const first = await status();
  check("someone new gets no release notes", !first.should_show_whats_new && first.preferences.last_seen_version === version);

  // Checking
  const releases = (newest) => ({ latest: { stable: newest }, releases: [{ version: newest, released_at: "2027-01-01", headline: "A test release", highlights: [{ badge: "NEW", title: "Something new", summary: "Use `this`." }] }] });
  let answer = null;
  let slowAnswer = null;
  const feed = http.createServer((req, res) => {
    if (req.url === "/slow.json") slowAnswer = () => res.end(JSON.stringify(releases("98.0.0")));
    else if (answer) res.end(JSON.stringify(answer));
    else res.writeHead(503).end();
  });
  await new Promise((resolve) => feed.listen(0, "127.0.0.1", resolve));
  try {
    const feedUrl = `http://127.0.0.1:${feed.address().port}/feed.json`;
    await sandbox.api("PUT", "/api/updates/preferences", { ...first.preferences, custom_feed_url: feedUrl });
    const refused = await sandbox.api("PUT", "/api/updates/preferences", { ...first.preferences, custom_feed_url: "http://example.com/feed.json" }).then(() => "", (error) => error.message);
    check("an address without https is refused", refused.includes("https://") && (await status()).preferences.custom_feed_url === feedUrl, refused.slice(0, 160));

    await page.key(",", "m");
    await page.until("document.querySelector('[data-settings-tab=updates]')");
    await page.click("[data-settings-tab=updates]");
    const panel = "document.querySelector('[data-updates-panel]')";
    const checkNow = async () => {
      const before = (await status()).checked_at;
      await page.until("document.querySelector('[data-check-updates-now]:enabled')");
      await page.click("[data-check-updates-now]");
      for (const end = Date.now() + 30_000; Date.now() < end; await new Promise((r) => setTimeout(r, 100))) if ((await status()).checked_at !== before) return;
      throw new Error("the check for updates never finished");
    };
    await checkNow();
    check("a check without an answer is not called up to date", await page.until(`${panel}.innerText.includes('Latest version unknown')`) && !(await page.ev(`${panel}.innerText.split('Command-line')[0].includes('Up to date')`)), (await status()).app.error);
    answer = releases("99.0.0");
    await checkNow();
    check("a new version is offered with its notes", await page.until(`${panel}.innerText.includes('99.0.0 is available')&&${panel}.innerText.includes('Something new')`));
    check("but not installed without a checksum", !(await page.ev("!!document.querySelector('[data-install-app-update]')")) && await sandbox.api("POST", "/api/updates/app/install").then(() => false, () => true));

    // An older check that answers last
    await sandbox.api("PUT", "/api/updates/preferences", { ...first.preferences, custom_feed_url: feedUrl.replace("feed", "slow") });
    const older = sandbox.api("GET", "/api/updates/status?force=true");
    while (!slowAnswer) await new Promise((r) => setTimeout(r, 20));
    await sandbox.api("PUT", "/api/updates/preferences", { ...first.preferences, custom_feed_url: feedUrl });
    await sandbox.api("GET", "/api/updates/status?force=true");
    slowAnswer();
    await older;
    check("an older check does not replace a newer answer", (await status()).app.latest_version === "99.0.0", (await status()).app.latest_version);

    // The notice
    await page.key("Escape");
    check("a notice offers it", await page.until(notice("available")));
    await page.click("[data-update-notice-popup] button");
    check("the notice opens the notes", await page.until("document.querySelector('[data-whats-new-modal]')?.innerText.includes('A test release')", 20_000));
    await page.key("Escape");
    await page.until(notice("available"));
    await page.click("[data-update-notice-popup] [aria-label=Dismiss]");
    await page.until(`!${notice("available")}`);
    await page.goto("/");
    await page.until("document.querySelector('.nb-composer-input')");
    check("a dismissed notice stays away", await page.until(`performance.getEntriesByType('resource').some(e=>e.name.includes('/api/updates/status'))`) && (await status()).preferences.dismissed_notice_version === "app:99.0.0" && !(await page.ev(`!!${notice("available")}`)));
  } finally {
    feed.close();
    feed.closeAllConnections();
  }

  // After an installation
  await sandbox.api("POST", "/api/updates/whats-new/ack", { version: "0.1.0" });
  writeFileSync(join(sandbox.home, "last-swap-result.json"), JSON.stringify({ ok: false, rolled_back: true, target_version: "99.0.0", pid: 1, message: "NB Code 99.0.0 did not start, so the old version is back.", updated_at: "2027-01-01T00:00:00Z" }));
  await page.goto("/");
  check("after an update a notice offers the notes", await page.until(notice("installed")) && await page.ev(`${notice("installed")}.innerText.includes(${JSON.stringify(version)})`));
  const words = await page.ev(`(() => { const el = ${notice("installed")}.querySelector("span"); return [el.innerText, el.scrollWidth, el.clientWidth]; })()`);
  check("with the whole version in it", words[1] <= words[2], words);
  await page.click("[data-update-notice-popup] [aria-label=Dismiss]");
  await page.until(`!${notice("installed")}`);
  const saved = () => JSON.parse(readFileSync(join(sandbox.home, "settings.json"), "utf8")).updates.last_seen_version;
  check("once", await poll(() => saved() === version), saved());
  await page.key(",", "m");
  await page.until("document.querySelector('[data-settings-tab=updates]')");
  await page.click("[data-settings-tab=updates]");
  check("a failed installation is reported", await page.until("document.querySelector('[data-last-install-failed]')?.innerText.includes('the old version is back')"));

  // The open window
  const loads = async (act, ms = 1500) => { await page.ev("window.__sameLoad=1"); await act(); return page.until("window.__sameLoad!==1&&document.readyState==='complete'", ms); };
  await page.ev("localStorage.setItem('test-sha','one')");
  await page.goto("/");
  await page.until("window.__healthAsked");
  check("a window that is current is left alone", !(await loads(() => page.ev("window.dispatchEvent(new Event('focus'))"))));
  check("a new version is loaded", await loads(() => page.ev("localStorage.setItem('test-sha','two');window.dispatchEvent(new Event('focus'))"), 8000));
  await page.ready();
  check("once", !(await loads(() => page.ev("window.dispatchEvent(new Event('focus'))"))));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
