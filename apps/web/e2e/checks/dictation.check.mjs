// Dictation: you see that it listens, it can be stopped or thrown away, and what was said is never lost to an error.
import { poll } from "../helpers.mjs";
export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const [first, second] = threads;
  const page = await chrome.page(sandbox.base);
  // The recognizer is made up. The voice is a tone that swells.
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `
    window.__heard = []; window.__downloads = 0; window.__rikuDelay = 0; window.__rikuChecks = 0; window.__rikuDone = 0;
    window.__riku = { installed: null, other: false, offer: { version: 4, bytes: 57925939 } }; window.__answer = { text: "Make the header smaller" };
    navigator.mediaDevices.getUserMedia = async () => { const c = new AudioContext({ sinkId: { type: 'none' } }), tone = c.createOscillator(), loud = c.createGain(), slow = c.createOscillator(), swing = c.createGain(), out = c.createMediaStreamDestination(); slow.frequency.value = 1.7; loud.gain.value = 0.16; swing.gain.value = 0.14; slow.connect(swing).connect(loud.gain); tone.connect(loud).connect(out); tone.start(); slow.start(); return out.stream; };
    const real = window.fetch;
    window.fetch = async (url, options) => {
      const path = String(url?.url ?? url);
      const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
      if (path.includes("/api/voice/status")) return json({ stt_ready: true, has_recognizer: window.__riku.installed !== null || window.__riku.other });
      if (path.includes("/api/voice/riku")) {
        if (options?.method !== "POST") {
          window.__rikuChecks++;
          if (window.__rikuDelay === "hang") {
            return new Promise((_, no) => options?.signal?.addEventListener("abort", () => { window.__rikuAborted = true; no(new DOMException("", "AbortError")); }));
          }
          if (window.__rikuDelay === "manual") {
            await new Promise((resolve) => { window.__resolveRiku = resolve; });
          }
          window.__rikuDone++;
          return json({ ok: true, ...window.__riku });
        }
        window.__downloads++;
        window.__riku = { installed: window.__riku.offer.version, other: false, offer: null };
        return json({ ok: true, installed: window.__riku.installed });
      }
      if (!path.includes("/api/voice/transcribe")) return real(url, options);
      const sent = JSON.parse(options.body);
      window.__heard.push({ type: sent.mime_type, size: sent.audio_base64.length });
      const answer = window.__answer;
      if (answer === "wait") return new Promise((_, no) => options.signal.addEventListener("abort", () => { window.__aborted = true; no(new DOMException("", "AbortError")); }));
      return answer.error ? json(answer, 500) : json({ ok: true, ...answer });
    };` });
  const box = "document.querySelector('.nb-composer-input')";
  const bar = (phase) => `document.querySelector('[data-dictation="${phase}"]')`;
  const kept = "document.querySelector('[data-kept-recording]')";
  const text = () => page.ev(`${box}.value`);
  const answer = (value) => page.ev(`window.__answer=${JSON.stringify(value)}`);
  const heard = () => page.ev("window.__heard.length");
  const speak = async (ms = 500) => {
    await page.click("[data-voice-mic-btn]");
    await page.until(bar("recording"));
    await page.ev(`new Promise(r=>setTimeout(r,${ms}))`);
  };
  const press = (words) => page.ev(`[...document.querySelectorAll('[data-composer-shell] button')].find((b)=>b.textContent.trim()===${JSON.stringify(words)}).click()`);
  const sends = () => page.requests.filter((r) => r.method === "POST" && /\/(send|steer|thoughts|stop)\b/.test(r.url)).length;

  await page.goto(`/?project=${project.id}&thread=${first.id}`);
  await page.until("document.querySelector('[data-voice-mic-btn]')");

  // Riku is downloaded only when the person says so, and the microphone never hangs on the network.
  const riku = (value) => page.ev(`window.__riku=${JSON.stringify(value)}`);
  const offer = `document.querySelector('[data-dictation="offer"]')`;
  const mic = () => page.click("[data-voice-mic-btn]");
  const gone = () => page.until(`!document.querySelector('[data-dictation]')`);

  // Without a recognizer, a hanging update check gives up after ~3 s with a clear message.
  await page.ev(`window.__rikuDelay="hang"; window.__rikuAborted=false`);
  const hangStart = Date.now();
  await mic();
  const gaveUp = await page.until("window.__rikuAborted && !document.querySelector('[data-dictation]') && document.body.innerText.includes('Could not check for Riku in time')", 6000);
  const hangMs = Date.now() - hangStart;
  check("without a recognizer a slow update check gives up after ~3 s", gaveUp && hangMs >= 2500 && hangMs < 5500, { gaveUp, hangMs });
  await page.ev(`window.__rikuDelay=0`);

  await riku({ installed: null, other: false, offer: { version: 4, bytes: 57925939 } });
  await mic();
  check("without a recognizer Riku is offered, with its size", await page.until(offer) && (await page.ev(`${offer}.innerText`)).includes("Download 58 MB?"), await page.ev(`${offer}?.innerText`));
  await press("Not now");
  check("Not now downloads nothing and records nothing", await gone() && (await page.ev("window.__downloads")) === 0);
  await mic();
  check("and it is offered again", await page.until(offer));
  await press("Download");
  check("Download fetches it once and then listens", await page.until(bar("recording")) && (await page.ev("window.__downloads")) === 1);
  await page.key("Escape");
  await gone();

  // With a recognizer on this computer, recording starts at once while /api/voice/riku is still in flight,
  // and the newer Riku found in the background is offered on the next try.
  await riku({ installed: 4, other: false, offer: { version: 5, bytes: 57925939 } });
  const doneBefore = await page.ev("window.__rikuDone");
  await page.ev(`window.__rikuDelay="manual"; window.__resolveRiku=null`);
  await mic();
  const startedWhilePending = (await page.until(bar("recording"))) && (await page.ev(`window.__rikuDone === ${doneBefore}`));
  check("with a recognizer the microphone starts at once despite a slow check", startedWhilePending, await page.ev("({ done: window.__rikuDone, checks: window.__rikuChecks })"));
  await page.key("Escape");
  await gone();
  await page.until("typeof window.__resolveRiku === 'function'", 3000);
  await page.ev("window.__resolveRiku()");
  await page.until(`window.__rikuDone > ${doneBefore}`, 3000);
  await page.ev(`window.__rikuDelay=0`);
  await mic();
  check("a newer Riku found in the background is offered next time", await page.until(offer) && (await page.ev(`${offer}.innerText`)).includes("newer Riku"), await page.ev(`${offer}?.innerText`));
  await press("Not now");
  check("turning it down goes on with the one here", await page.until(bar("recording")) && (await page.ev("window.__downloads")) === 1);
  await page.key("Escape");
  await gone();
  await mic();
  check("and it isn't asked again for that version", await page.until(bar("recording")));
  await page.key("Escape");
  await gone();
  await riku({ installed: 4, other: false, offer: null });

  await speak(900);
  check("the bar shows a clock", /^0:0\d$/m.test(await page.ev(`${bar("recording")}.innerText.trim()`)), await page.ev(`${bar("recording")}.innerText`));
  const share = () => page.ev(`(()=>{const c=${bar("recording")}.querySelector("canvas");const d=c.getContext("2d").getImageData(0,0,c.width,c.height).data;let tall=0;for(let x=0;x<c.width;x++){let n=0;for(let y=0;y<c.height;y++)if(d[(y*c.width+x)*4+3]>150)n++;tall=Math.max(tall,n)}return tall/c.height})()`);
  let painted = 0; // The clock runs ahead of the picture on a busy computer.
  await poll(async () => (painted = await share()) > 0.4, 3000);
  check("and the voice", painted > 0.4, painted);
  await page.click(".nb-composer-input");
  await page.key("Enter");
  check("Return writes it down", await page.until(`${box}.value==='Make the header smaller'`), await text());
  check("without sending anything", sends() === 0 && (await page.ev("window.__heard[0].size")) > 500, await page.ev("window.__heard"));
  check("as plain sound every recognizer reads", (await page.ev("window.__heard[0].type")) === "audio/wav", await page.ev("window.__heard"));

  await answer({ text: "And keep the logo." });
  await page.key("d", process.platform === "darwin" ? "ms" : "cs");
  check("the keys start it with text in the box", await page.until(bar("recording")));
  await page.ev("new Promise(r=>setTimeout(r,400))");
  await page.key("d", process.platform === "darwin" ? "ms" : "cs");
  check("and add to the text", await page.until(`${box}.value.endsWith('And keep the logo.')`) && (await text()).startsWith("Make the header smaller"), await text());

  const before = await text();
  await page.key("d", process.platform === "darwin" ? "ms" : "cs");
  await page.until(bar("recording"));
  await page.key("Escape");
  await page.until(`!document.querySelector('[data-dictation]')`);
  check("Escape drops it and leaves the text alone", (await text()) === before && (await heard()) === 2 && sends() === 0, [await text(), await heard()]);

  await answer({ error: "The speech recognizer stopped. ValueError: no audio" });
  await page.key("d", process.platform === "darwin" ? "ms" : "cs");
  await page.until(bar("recording"));
  await page.ev("new Promise(r=>setTimeout(r,400))");
  await page.click('[aria-label="Write it down"]');
  check("a failure says why", await page.until(kept) && (await page.ev(`${kept}.innerText`)).includes("no audio"), await page.ev(`${kept}?.innerText`));
  await page.click(`[data-thread-id='${second.id}']`);
  await page.until(`location.search.includes('${second.id}')`);
  await answer({ text: "Third try" });
  await press("Try again");
  await page.until(`!${kept}`);
  check("the text goes to the draft it was meant for", (await text()) === "", await text());
  await page.click(`[data-thread-id='${first.id}']`);
  check("and nothing that was said is lost", await page.until(`${box}.value.endsWith('Third try')`), await text());

  await answer("wait");
  await page.click(`[data-thread-id='${second.id}']`);
  await page.until(`location.search.includes('${second.id}') && document.querySelector('[data-voice-mic-btn]')`);
  await speak();
  await page.click('[aria-label="Write it down"]');
  await page.until(bar("writing"));
  await page.click('[aria-label="Discard the dictation"]');
  check("writing it down can be stopped", await page.until("window.__aborted && document.querySelector('[data-kept-recording=dropped]')"));
  await answer({ text: "" });
  await press("Write it down");
  check("and taken up again", await page.until("document.querySelector('[data-kept-recording=failed]')?.innerText.includes('No speech was heard')"), await page.ev(`${kept}?.innerText`));
  await press("Discard");
  check("the row goes for good", await page.until(`!${kept}`));

  await page.ev(`window.mic = navigator.mediaDevices.getUserMedia; navigator.mediaDevices.getUserMedia=()=>Promise.reject(new DOMException("","NotAllowedError"))`);
  await page.click("[data-voice-mic-btn]");
  check("a refused microphone is explained", await page.until("document.body.innerText.includes(\"can't use the microphone\")") && !(await page.ev("!!document.querySelector('[data-dictation]')")));
  await page.ev("navigator.mediaDevices.getUserMedia = window.mic");

  await page.send("Emulation.setTouchEmulationEnabled", { enabled: true });
  await page.send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, mobile: true, deviceScaleFactor: 2 });
  await page.until("document.querySelector('[data-phone-dock]')");
  await page.click(".nb-composer-input");
  await page.type("Keep this draft");
  await page.click("[data-composer-more]");
  await page.click("[data-more-item=dictate]");
  const visible = `${box}.offsetHeight >= 44`;
  check("phone dictation leaves the draft visible", await page.until(`${bar("recording")} && ${visible} && ${box}.value.includes("Keep this draft")`));
  await page.click("[data-show-sidebar-btn]");
  await page.click(`[data-thread-id='${first.id}'] [data-nav-row]`);
  check("even another thread keeps its own field", await page.until(`location.search.includes('${first.id}') && ${bar("recording")} && ${visible} && !${box}.value.includes("Keep this draft")`));
  await page.click('[aria-label="Discard the dictation"]');
  check("no errors in the page", page.errors.length === 0, page.errors.slice(0, 3));
}
