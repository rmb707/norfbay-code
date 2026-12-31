// A small Chrome driver for the sandbox app. Needs only Chrome and Node.
//   const chrome = await launch();
//   const page = await chrome.page(sandbox.base, "phone");   desktop | laptop | tablet | phone
// `page.emit(threadId, event)` feeds the app an event as if the daemon had sent it.
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { patient } from "./helpers.mjs";
import { keyFor } from "./sandbox.mjs";

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const HOOK = readFileSync(new URL("./hook.js", import.meta.url), "utf8");
const SIZES = { desktop: [1440, 900, false, 1], laptop: [1180, 760, false, 1], tablet: [820, 1180, true, 1], phone: [390, 844, true, 2] };
const KEY_CODES = { Escape: 27, Enter: 13, Tab: 9, Backspace: 8, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, "\\": 220, "/": 191, "?": 191, ",": 188 };
const CHROMES = ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"];

export async function launch({ models = false } = {}) {
  const envBin = process.env.NB_BROWSER_BIN;
  const bin = (envBin && basename(envBin) !== "blood-browser" ? envBin : null) ?? CHROMES.find(existsSync);
  if (!bin) throw new Error("Chrome or Chromium is required for the web test driver");
  const profile = mkdtempSync(join(tmpdir(), "nb-chrome-"));
  const args = ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-dev-shm-usage", "--hide-scrollbars", "about:blank"];
  // Chrome keeps the notifications of a page to itself, instead of showing them on this computer's screen.
  args.unshift("--disable-features=SystemNotifications");
  // A microphone that beeps, and nobody to ask whether it may be used.
  args.unshift("--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream");
  // On a Mac Chrome would otherwise ask the person at the screen about their keychain.
  if (process.platform === "darwin") args.unshift("--use-mock-keychain");
  // Checks answer for the public website themselves (`serve`). What Chrome asks for on its own, such as a newer service worker a
  // second after a page opens, isn't handed to them, and would bring in the published one in the middle of a check.
  args.unshift("--host-resolver-rules=MAP *.norfbay.ai ~NOTFOUND, MAP *.norfbay.com ~NOTFOUND");
  // Without a mouse attached, Chrome on Linux says that nothing can hover, which is how the app knows a phone.
  if (process.platform === "linux") args.unshift("--no-sandbox", "--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4");
  // Hosted Linux runners have no GPU. Only the local model fixtures need WebGL 2.
  if (models && process.platform === "linux" && process.env.GITHUB_ACTIONS === "true") {
    args.unshift("--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader");
  }
  const chrome = spawn(bin, args, { stdio: "ignore" });
  let stopped;
  const gone = new Promise((resolve) => {
    chrome.once("error", (error) => resolve(stopped = error.code));
    chrome.once("exit", (code, signal) => resolve(stopped = signal ?? "exit " + code));
  });
  const close = async () => {
    if (!stopped) chrome.kill();
    await gone;
    rmSync(profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
  };
  let port = 0;
  // The first one on a computer that has just built everything reads all of Chrome from the disk, for tens of seconds.
  const deadline = Date.now() + patient(60_000);
  while (!stopped && !port && Date.now() < deadline) {
    await sleep(100);
    try { port = Number(readFileSync(join(profile, "DevToolsActivePort"), "utf8").split("\n")[0]); } catch { /* still starting */ }
  }
  if (!port || stopped) {
    const reason = stopped ?? "timed out waiting for DevToolsActivePort";
    await close();
    throw new Error("Chrome did not start: " + reason);
  }
  return { port, close, page: (base, size, options) => openPage(port, base, size, options) };
}

async function openPage(port, base, size = "desktop", { theme = "obsidian", key = keyFor(base) } = {}) {
  const [width, height, touch, deviceScaleFactor] = SIZES[size];
  const target = await (await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: "PUT" })).json();
  const socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve) => (socket.onopen = resolve));
  const waiting = new Map(), hoped = new Map(), errors = [], requests = [];
  let id = 0, dead, answerSite, whole;
  const lost = () => {
    for (const { reject } of waiting.values()) reject(dead ?? new Error("Chrome went away"));
    waiting.clear();
  };
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    if (message.id) {
      const { resolve, reject } = waiting.get(message.id);
      waiting.delete(message.id);
      if (message.error) reject(new Error(JSON.stringify(message.error))); else resolve(message.result);
    } else if (message.method === "Inspector.targetCrashed") {
      // Nothing answers any more. Without this the check would wait for ever.
      dead = new Error("the page's process died, most likely because the computer ran out of memory");
      lost();
    } else if (message.method === "Runtime.exceptionThrown") {
      errors.push(message.params.exceptionDetails.exception?.description ?? message.params.exceptionDetails.text);
    } else if (message.method === "Runtime.consoleAPICalled" && message.params.type === "error") {
      errors.push(message.params.args.map((arg) => arg.value ?? arg.description).join(" ").slice(0, 400));
    } else if (message.method === "Network.requestWillBeSent") {
      const { method, url, postData } = message.params.request;
      requests.push({ method, url: url.replace(base, ""), body: postData });
    } else if (message.method === "Fetch.requestPaused") {
      answerSite(message.params).catch(() => {}); // The page went away meanwhile.
    }
    hoped.get(message.method)?.(message.params);
  };
  const ended = new Promise((resolve) => (socket.onclose = () => { lost(); resolve(); }));
  // Chrome sometimes freezes on a busy computer; without the limit the run would never end.
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    waiting.set(++id, { resolve, reject });
    if (dead || socket.readyState !== 1) return lost();
    socket.send(JSON.stringify({ id, method, params }));
    setTimeout(reject, 60_000, new Error(`the browser did not answer ${method}`)).unref();
  });
  for (const domain of ["Inspector", "Page", "Runtime", "Network", "Performance"]) await send(`${domain}.enable`);
  await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor, mobile: touch });
  if (touch) await send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 5 });
  const keyScript = key
    ? `if(self===top&&self.origin===${JSON.stringify(new URL(base).origin)})Object.defineProperty(self,"__nbKey",{value:${JSON.stringify(key)}});\n`
    : "";
  await send("Page.addScriptToEvaluateOnNewDocument", { source: `${keyScript}try{localStorage.setItem("nb-code-theme",${JSON.stringify(theme)})}catch{}\n${HOOK}` });

  const page = {
    send, errors, requests, size,
    /** The next time that Chrome tells about this. */
    next: (method) => new Promise((resolve) => hoped.set(method, resolve)),
    /** Runs an expression in the page and returns its value. */
    async ev(expression) {
      const result = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true, userGesture: true });
      if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
      return result.result.value;
    },
    /** Answers every request to `origin` with `site(request)`, so a public website can be tested without publishing it. */
    async serve(origin, site) {
      const answer = async ({ requestId, request: { url, method, headers, postData } }) => {
        const response = await site(new Request(url, { method, headers, body: postData }));
        const body = Buffer.from(await response.arrayBuffer()).toString("base64");
        return { requestId, responseCode: response.status, responseHeaders: [...response.headers].map(([name, value]) => ({ name, value })), body };
      };
      answerSite = async (asked) => send("Fetch.fulfillRequest", await answer(asked));
      await send("Fetch.enable", { patterns: [{ urlPattern: `${origin}/*` }] });
      // A service worker is asked for by the browser itself, not by the page.
      whole = new WebSocket((await (await fetch(`http://127.0.0.1:${port}/json/version`)).json()).webSocketDebuggerUrl);
      await new Promise((resolve) => (whole.onopen = resolve));
      const tell = (method, params) => whole.send(JSON.stringify({ id: ++id, method, params }));
      const enabled = new Promise((resolve) => (whole.onmessage = ({ data }) => {
        const { method, params } = JSON.parse(data);
        if (!method) return resolve();
        if (method === "Fetch.requestPaused") answer(params).then((response) => tell("Fetch.fulfillRequest", response));
      }));
      tell("Fetch.enable", { patterns: [{ urlPattern: `${origin}/sw.js*` }] });
      await enabled;
    },
    async goto(path) {
      // On a phone the app takes a step back a moment after a panel closes. On a busy computer that can end this, and the old page stays.
      for (let again = 3; (await send("Page.navigate", { url: base + path })).errorText === "net::ERR_ABORTED" && again; again--) await sleep(100);
      await page.ready();
    },
    async ready() { if (!(await page.until("document.documentElement.dataset.nbReady==='1' && document.readyState==='complete'", 20_000))) throw new Error("the app never became ready"); },
    async until(expression, ms = 6000) {
      for (const end = Date.now() + patient(ms); Date.now() < end; await sleep(40)) {
        if (await page.ev(`Promise.resolve(${expression}).then(Boolean)`).catch(() => { if (dead) throw dead; })) return true;
      }
      return false;
    },
    /** Waits for fonts and finite animations, so pictures and measurements are steady. */
    settled: () => page.ev(`(async()=>{await document.fonts.ready;for(let i=0;i<40;i++){if(!document.getAnimations().some(a=>a.playState==="running"&&a.effect?.getComputedTiming().iterations!==Infinity))break;await new Promise(r=>setTimeout(r,40))}await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))})()`),
    async shot(path) { await page.settled(); const { data } = await send("Page.captureScreenshot", { format: "jpeg", quality: 82 }); writeFileSync(path, Buffer.from(data, "base64")); },
    /** What is still opening or scrolling moves, on a busy computer for longer: the click waits until it stands still. A window behind
     *  another one draws no frames, so there the clock decides. When it moved all the same, right before the press, and
     *  something else was under it, the click is done again. */
    async click(selector, again = 2) {
      const at = await page.ev(`(async()=>{const find=()=>document.querySelector(${JSON.stringify(selector)});const moves=(a)=>a.playState==="running"&&a.effect?.getComputedTiming().iterations!==Infinity&&a.effect?.target?.contains(find());for(let i=0;i<50&&find()&&document.getAnimations().some(moves);i++)await new Promise(r=>setTimeout(r,20));find()?.scrollIntoView({block:'nearest'});const place=()=>{const b=find()?.getBoundingClientRect();return b?[b.x+b.width/2,b.y+b.height/2]:null};let at=place();for(let i=0;i<60;i++){await new Promise(r=>{requestAnimationFrame(r);setTimeout(r,100)});const now=place();if(String(now)===String(at))break;at=now}const aim=find();self.__missed=null;addEventListener("pointerdown",({target})=>{const now=aim?.getBoundingClientRect();self.__missed=!!aim?.isConnected&&!aim.contains(target)&&String([now.x+now.width/2,now.y+now.height/2])!==String(at)},{capture:true,once:true});return at})()`);
      if (!at) throw new Error(`no element ${selector}`);
      const [x, y] = at;
      if (touch) {
        await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
        await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      } else {
        await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
        for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
      }
      await sleep(150);
      if (again && (await page.ev("self.__missed===true").catch(() => false))) await page.click(selector, again - 1);
    },
    /** `mods`: a = Alt, c = Ctrl, m = Cmd, s = Shift, e.g. key("k", "m"). */
    async key(key, mods = "") {
      const modifiers = ["a", "c", "m", "s"].reduce((sum, mod, bit) => sum | (mods.includes(mod) ? 1 << bit : 0), 0);
      const text = key === "Enter" ? "\r" : key.length === 1 && !(modifiers & 7) ? key : undefined;
      const event = { key, modifiers, windowsVirtualKeyCode: KEY_CODES[key] ?? key.toUpperCase().charCodeAt(0) };
      // On a Mac the menu of the browser does these, and it doesn't see keys that are sent this way.
      const edit = process.platform === "darwin" && mods === "m" && { a: "selectAll", z: "undo" }[key];
      await send("Input.dispatchKeyEvent", { ...event, type: text ? "keyDown" : "rawKeyDown", text, commands: edit ? [edit] : [] });
      await send("Input.dispatchKeyEvent", { ...event, type: "keyUp" });
      await sleep(80);
    },
    async type(text) { await send("Input.insertText", { text }); await sleep(100); },
    async emit(threadId, event, projectId = null) {
      if (!(await page.until(`__emit(${JSON.stringify(threadId)},${JSON.stringify(event)},${JSON.stringify(projectId)})`))) throw new Error("the app never opened its event connection");
    },
    async metrics() { return Object.fromEntries((await send("Performance.getMetrics")).metrics.map(({ name, value }) => [name, value])); },
    /** Chrome takes back what this page was allowed when it is gone, and with it what another page was allowed before that. */
    close: async () => { whole?.close(); await fetch(`http://127.0.0.1:${port}/json/close/${target.id}`); await ended; },
  };
  return page;
}
