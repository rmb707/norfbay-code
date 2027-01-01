// The transcript has one always available action button per message on a phone.
export const options = { projects: 1, threads: 2, messages: 2 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads: [thread] } = sandbox.projects[0];
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(`/?project=${project.id}&thread=${thread.id}`);
  const actions = 'button[aria-label="Reply actions"]';
  await phone.click(actions);
  const sheet = 'document.querySelector(\'[role=dialog][aria-label="Reply actions"]\')';
  check("reply tools and details open together", await phone.until(`${sheet}?.querySelector("[data-assistant-quote-btn]") && ${sheet}.querySelector('time') && ${sheet}.innerText.includes('Copy')`));
  check("all the actions have room for a finger", await phone.ev(`[...${sheet}.querySelectorAll('button')].every(b => b.offsetWidth >= 44 && b.offsetHeight >= 44)`));
  // Keep synthesis pending so the test needs neither a voice nor an audio device.
  await phone.ev(`(() => {
    const fetch = window.fetch;
    window.fetch = (url, options) => String(url).includes("/api/voice/speak") ?
      new Promise((_, reject) => options.signal.addEventListener("abort", () => { window.stoppedReading = true; reject(options.signal.reason); })) :
      fetch(url, options);
  })()`);
  await phone.click("[data-voice-listen-btn]");
  await phone.until("document.querySelector('[data-voice-stop-btn]')");
  await phone.key("Escape");
  check("closing restores the transcript", await phone.until(`!${sheet} && !document.querySelector("[data-assistant-quote-btn]")`));
  check("closing the sheet leaves Stop reading in reach", await phone.until("document.querySelector('[data-voice-stop-btn]')?.offsetHeight >= 44"));
  await phone.click("[data-voice-stop-btn]");
  check("Stop reading cancels synthesis", await phone.until("window.stoppedReading && !document.querySelector('[data-voice-stop-btn]')"));
  await phone.click('button[aria-label="Code actions"]');
  check("phone code starts wrapped", await phone.until("document.querySelector('[data-code-wrap-toggle]')?.ariaPressed === 'true'"));
  await phone.click("[data-code-wrap-toggle]");
  check("the reader can turn wrapping off", await phone.until("document.querySelector('[data-code-wrap-toggle]')?.ariaPressed === 'false'"));
  await phone.click("[data-code-wrap-toggle]");
  check("wrap remains available and toggles", await phone.until("document.querySelector('[data-code-wrap-toggle]')?.ariaPressed === 'true'"));
  await phone.key("Escape");
  await phone.click('button[aria-label="Table actions"]');
  check("both table exports remain available", await phone.until("document.querySelector('[data-table-copy-csv]') && document.querySelector('[data-table-copy-md]')"));
  await phone.key("Escape");
  await phone.click('button[aria-label="Message actions"]');
  check("the sent message keeps its own actions", await phone.until("document.querySelector('[data-user-copy-btn]') && document.querySelector('[data-user-reuse-btn]')"));
  check("no page errors", !phone.errors.length, phone.errors);
}
