// Only the disposable test origin asks for a passkey. No authenticator replies.
import { fileURLToPath } from "node:url";
import { button, poll } from "../helpers.mjs";
import { onSites, options as defaults } from "./sign-in-safety.check.mjs";
import { SHEET } from "./sign-in.check.mjs";

export const options = { ...defaults, env: {
  NB_BROWSER_HEADLESS: "1", NB_REAL_CHROME_BIN: fileURLToPath(new URL("../hidden-chrome.sh", import.meta.url)),
} };
const pages = {
  "/choose": `<!doctype html><title>Choose</title><h1 id="statusLine">Waiting for passkey</h1>
    <button id="alternate" disabled>Try another way</button>
    <script>
      alternate.onclick = () => statusLine.textContent = "Choose a second factor";
      navigator.credentials.get({ publicKey: { challenge: new Uint8Array(32) } })
        .then(() => statusLine.textContent = "Unexpected credential", error => {
          statusLine.textContent = error.name;
          alternate.disabled = false;
        });
    </script>`
};

export default onSites(pages, ({ open, site, page, press, asks, look, click, check }) => ({
  async "owner can leave an unanswered passkey prompt"() {
    const id = await open(site.at("cancel", "/choose"));
    check("the page automatically asks",await page.until(button("Use my passkey", SHEET),15000));
    await press("Use my passkey");
    const waiting = await page.until(button("Waiting for your passkey…", SHEET),5000);
    check("the owner prompt is in progress",waiting);
    const cancel = button("Cancel passkey", SHEET);
    const canCancel = await page.until(`(() => { const cancel = ${cancel}; return cancel && !cancel.disabled; })()`,3000);
    check("Cancel passkey remains available while waiting",canCancel);
    if (!canCancel) return;
    await page.ev(`(() => {
      const real = window.fetch;
      window.fetch = (input, init) => {
        if (String(input).includes("/api/browser/asks/")) {
          window.fetch = real;
          return Promise.reject(new Error("Test connection lost"));
        }
        return real(input,init);
      };
    })()`);
    await press("Cancel passkey");
    check("after a failed cancellation the same prompt is still cancellable",await page.until(
      `${SHEET}?.querySelector('[role=alert]') && ${cancel} && !${cancel}.disabled && ${button("Waiting for your passkey…", SHEET)}?.disabled`));
    await press("Cancel passkey");
    check("the pending question closes",await poll(async () => !(await asks()).length));
    check("the site sees the cancellation",await poll(async () => (await look(id)).data?.page_text.includes("NotAllowedError")));
    await click(id, "Try another way");
    check("the page offers its own second factors",await poll(async () => (await look(id)).data?.page_text.includes("Choose a second factor")));
  },
}));
