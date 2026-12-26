// Someone is told when an agent needs them: on every device they chose, once, in words only that device can read, and
// only while nobody looks at the thread. An answer given in the notice counts once.
import { createDecipheriv, createECDH, hkdfSync, randomBytes } from "node:crypto";
import { createServer } from "node:http";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 4, messages: 2 };

/** A browser maker's push service, and the keys of each device that signs up with it. */
async function pushService() {
  const devices = new Map();
  const server = createServer(async (req, res) => {
    const device = devices.get(req.url.slice(1));
    const parts = [];
    for await (const part of req) parts.push(part);
    if (!device || device.gone) return res.writeHead(410).end();
    device.got.push({ headers: req.headers, message: open(device, Buffer.concat(parts)) });
    res.writeHead(201).end();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    device(name) {
      const keys = createECDH("prime256v1");
      const device = { got: [], keys, auth: randomBytes(16) };
      keys.generateKeys();
      devices.set(name, device);
      const subscription = {
        endpoint: `http://127.0.0.1:${server.address().port}/${name}`,
        keys: { p256dh: keys.getPublicKey("base64url"), auth: device.auth.toString("base64url") },
      };
      return Object.assign(device, { subscription });
    },
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

/** What only the device can do: read a message sealed as RFC 8291 says. */
function open({ keys, auth }, body) {
  const salt = body.subarray(0, 16);
  const sender = body.subarray(21, 21 + body[20]);
  const sealed = body.subarray(21 + body[20]);
  const derive = (secret, salt, info, length) => Buffer.from(hkdfSync("sha256", secret, salt, info, length));
  const shared = derive(keys.computeSecret(sender), auth, Buffer.concat([Buffer.from("WebPush: info\0"), keys.getPublicKey(), sender]), 32);
  const decipher = createDecipheriv("aes-128-gcm", derive(shared, salt, "Content-Encoding: aes128gcm\0", 16), derive(shared, salt, "Content-Encoding: nonce\0", 12));
  decipher.setAuthTag(sealed.subarray(-16));
  const text = Buffer.concat([decipher.update(sealed.subarray(0, -16)), decipher.final()]);
  return JSON.parse(text.subarray(0, text.lastIndexOf(2)).toString());
}

/** Chrome's own push service needs the internet, so signing up goes to the one above. `__away`: nobody looks at the window. */
const browser = ({ subscription }) => `(() => {
  const made = (key) => ({ ...${JSON.stringify(subscription)}, options: { applicationServerKey: Uint8Array.from(key).buffer }, toJSON: () => (${JSON.stringify(subscription)}), unsubscribe: async () => { localStorage.removeItem("test-push"); return true; } });
  PushManager.prototype.getSubscription = async () => { const kept = localStorage.getItem("test-push"); return kept && made(JSON.parse(kept)); };
  PushManager.prototype.subscribe = async ({ applicationServerKey: key }) => { localStorage.setItem("test-push", JSON.stringify([...key])); return made(key); };
  window.__away = sessionStorage.getItem("away") === "1";
  document.hasFocus = () => !window.__away;
  window.__sounds = 0;
  window.AudioContext = class { state = "running"; currentTime = 0; createOscillator() { window.__sounds += 0.5; return { frequency: { setValueAtTime() {} }, connect() {}, start() {}, stop() {} }; } createGain() { return { gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} }, connect() {} }; } };
})()`;

/** The app's service worker as Chrome runs it. */
async function workerOf(chrome, page, address) {
  // Before that a message is lost.
  await page.ev("navigator.serviceWorker.ready.then(() => true)");
  const known = page.next("ServiceWorker.workerRegistrationUpdated");
  await page.send("ServiceWorker.enable");
  const { registrationId } = (await known).registrations.find(({ scopeURL }) => scopeURL.startsWith(address));
  return {
    async deliver(message) {
      await page.send("ServiceWorker.deliverPushMessage", { origin: address, registrationId, data: JSON.stringify(message) });
      // Asked for its notices at once, Chrome drops the ones that a Mac doesn't list yet.
      await pause(500);
    },
    /** Runs an expression in the worker, where a click on a notice arrives. */
    async ev(expression) {
      const targets = await (await fetch(`http://127.0.0.1:${chrome.port}/json/list`)).json();
      const socket = new WebSocket(targets.find(({ type, url }) => type === "service_worker" && url.startsWith(address)).webSocketDebuggerUrl);
      await new Promise((resolve) => (socket.onopen = resolve));
      // A worker that is just starting says that first.
      const answer = new Promise((resolve) => (socket.onmessage = ({ data }) => JSON.parse(data).id && resolve(JSON.parse(data).result)));
      socket.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
      const { result } = await answer;
      socket.close();
      return result.value;
    },
  };
}

const row = (label) => `document.querySelector('[role=switch][aria-label=${JSON.stringify(label)}]')`;
const isOn = (label) => `${row(label)}?.ariaChecked === "true"`;

/** Fires what a click on the notice, or on one of its buttons, fires. */
const click = (thread, action, reply) => `(async () => {
  const notification = (await self.registration.getNotifications()).find((shown) => shown.tag === ${JSON.stringify(thread.id)});
  if (!notification) return "nothing is shown";
  const event = new NotificationEvent("notificationclick", { notification, action: ${JSON.stringify(action ?? "")} });
  let done;
  // Chrome only lets its own events wait.
  Object.defineProperties(event, { waitUntil: { value: (work) => (done = work) }, reply: { value: ${JSON.stringify(reply ?? null)} } });
  self.dispatchEvent(event);
  // Without a real click it may not bring the window to the front.
  await done.catch(() => {});
  return (await self.registration.getNotifications()).filter((shown) => shown.tag === ${JSON.stringify(thread.id)}).map((shown) => shown.title).join();
})()`;

/** Longer than the daemon takes to decide. */
const DECIDED = 2600;
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export default async function ({ sandbox, chrome, check }) {
  const { base, api, projects: [{ project, threads: [one, two, three, four] }] } = sandbox;
  const service = await pushService();
  try {
    const laptop = service.device("laptop"), phone = service.device("phone");
    const at = (thread) => `/?project=${project.id}&thread=${thread.id}`;
    /** Another host name is another device to a browser: own storage, own worker. */
    const elsewhere = base.replace("127.0.0.1", "localhost");
    const visit = async (device, address, size, prepare = "") => {
      // Let in like a person's own browser, before the app opens there. The worker finds the key where `keepKey` leaves it.
      const page = await chrome.page(address, size, { key: null });
      const code = (await api("POST", "/api/devices/link")).address.split("#allow=")[1];
      const opened = page.next("Page.loadEventFired");
      await page.send("Page.navigate", { url: `${address}/api/health` });
      await opened;
      const got = await page.ev(`(async () => {
        const answer = await fetch("/api/key/redeem", { method: "POST", headers: { "content-type": "application/json" }, body: ${JSON.stringify(JSON.stringify({ code }))} });
        const { key } = await answer.json();
        localStorage.setItem("nb-key", key);
        await (await caches.open("nb-key")).put("/nb-key", new Response(key));
        return key.length;
      })()`);
      if (got !== 64) throw new Error("the browser was not let in");
      await permit(page, address, "prompt");
      await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `${browser(device)};${prepare}` });
      return page;
    };
    /** What the browser has been told: "prompt" is nothing yet. */
    const permit = (page, origin, setting = "granted") => page.send("Browser.setPermission", { origin, permission: { name: "notifications" }, setting });
    const look = (page, there) => page.ev(`window.__away = ${!there}; sessionStorage.setItem("away", "${there ? 0 : 1}"); window.dispatchEvent(new Event("${there ? "focus" : "blur"}"))`);
    const notices = (device) => device.got.map(({ message }) => message.notification?.data.notice).filter(Boolean);
    const about = (device, thread) => notices(device).findLast((notice) => notice.thread_id === thread.id);
    const settings = () => api("GET", "/api/alerts");
    const ask = (thread, question, options = []) => api("POST", `/api/threads/${thread.id}/ask`, { question, options, timeout_secs: 60 }).then((reply) => reply.answer, (e) => String(e));
    const answered = (notice, action, text) =>
      fetch(`${base}/api/alerts/threads/${notice.thread_id}/answer`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key }, body: JSON.stringify({ notice: notice.id, action, text }) }).then((r) => r.status);

    // Turning it on.
    const desk = await visit(laptop, base, "desktop");
    await desk.goto("/?settings=notifications");
    // It has looked for what an older version kept by the time it has an id.
    await desk.until(`${row("Notifications")} && localStorage.getItem("nb-code-device")`);
    await desk.settled();
    check("nobody is signed up before they ask for it", (await desk.ev(isOn("Notifications"))) === false && (await settings()).devices.length === 0, await settings());
    await permit(desk, base);
    await desk.click('[role=switch][aria-label="Notifications"]');
    check("one switch turns them on", (await desk.until(isOn("Notifications"))) && (await settings()).devices.length === 1);
    await desk.click("[data-notice-test]");
    check("a test arrives, and only that browser can read it", await poll(() => notices(laptop)[0]?.title === "Notifications work"), notices(laptop));
    const { headers } = laptop.got[0];
    check("signed for the push service, and not kept for ever", /^vapid t=.+, k=.+/.test(headers.authorization) && headers["content-encoding"] === "aes128gcm" && Number(headers.ttl) > 0, headers);
    await desk.goto(at(one));

    // What an older version kept in the browser.
    const old = `if (!localStorage.getItem("nb-code-device")) localStorage.setItem("nb-code-notify-prefs", JSON.stringify({ desktopEnabled: true, soundEnabled: true, onError: false, minCompleteSeconds: 45 }))`;
    const hand = await visit(phone, elsewhere, "phone", old);
    await permit(hand, elsewhere);
    await hand.goto(at(four));
    check("a browser that had them on before keeps them, with its choices", await poll(async () => {
      const { devices, rules } = await settings();
      return devices.length === 2 && rules.failed === false && rules.finished_after_secs === 45;
    }), await settings());
    const signedUpAt = (page, { subscription }) => page.until(`JSON.parse(localStorage.getItem("nb-code-device")).endpoint === ${JSON.stringify(subscription.endpoint)}`);
    check("both signed up with the stand-in, and nothing leaves this computer", (await signedUpAt(desk, laptop)) && (await signedUpAt(hand, phone)));
    // The second page has covered the first.
    await look(hand, false);
    await desk.send("Page.bringToFront");
    await desk.until("!document.hidden");
    // The window reports that it came to the front. After the question, that would mean it has been seen.
    await desk.ev("new Promise((done) => setTimeout(done, 200))");

    // A question while someone looks at the thread, and after they have left.
    const before = laptop.got.length + phone.got.length;
    let answer = ask(one, "Which colour?");
    await desk.until("document.querySelector('[data-question]')");
    await pause(DECIDED);
    check("no device tells about a thread that someone looks at on one of them", laptop.got.length + phone.got.length === before, [...laptop.got, ...phone.got].map(({ message }) => message));
    await look(desk, false);
    check("once they look away, every device does", await poll(() => about(phone, one) && about(laptop, one)), [notices(laptop), notices(phone)]);
    const [here, there] = [about(laptop, one), about(phone, one)];
    check("in words that say where and what", there.title === `${one.title} needs an answer` && there.body === `Which colour?\n${project.title}`, there);
    check("and one of them makes the sound", (await desk.until("window.__sounds === 1")) && here.silent && !there.silent && (await hand.ev("window.__sounds")) === 0, [here.silent, there.silent]);

    // Chrome hands the message to the real worker, which shows it.
    const worker = await workerOf(chrome, desk, base);
    const shown = () => worker.ev("self.registration.getNotifications().then((all) => all.map((one) => one.tag + ' ' + one.title))");
    const sent = (thread) => laptop.got.findLast(({ message }) => message.notification?.data.notice.thread_id === thread.id).message;
    await worker.deliver(sent(one));
    check("the system shows it", await poll(async () => (await shown()).join() === `${one.id} ${here.title}`), await shown());
    await worker.deliver(sent(one));
    check("a second one takes the place of the first", await poll(async () => (await shown()).length === 1), await shown());
    check("an answer typed into it reaches the agent", (await worker.ev(click(one, "reply", "Blue"))) === "" && (await answer) === "Blue");
    check("and counts once", (await answered(there, "reply", "Red")) === 409);

    // From here on the phone has the app closed, so only the push service reaches it.
    await hand.send("Page.navigate", { url: `${elsewhere}/api/health` });

    // An approval.
    const allow = ["Allow", "Allow for the rest of this reply", "Don't allow"];
    answer = ask(two, "Claude wants to run `make deploy`", allow);
    check("an approval says exactly what it is for, with its two answers", await poll(() => about(laptop, two)?.actions.map((button) => button.title).join() === "Approve,Don't allow" && about(laptop, two).body.startsWith("Claude wants to run `make deploy`")), about(laptop, two));
    const outdated = about(laptop, two);
    check("a closed app hears of it too", await poll(() => about(phone, two)?.id === outdated.id));
    await worker.deliver(sent(two));
    await poll(async () => (await shown()).length === 1);
    check("a click on it opens the thread", (await worker.ev(click(two))) === "" && (await desk.until(`location.search.includes("${two.id}")`)));
    await worker.deliver(sent(two));
    await poll(async () => (await shown()).length === 1);
    await api("POST", `/api/threads/${two.id}/input`, { answer: "Don't allow" });
    check("an approval that comes too late is refused and says so", (await answer) === "Don't allow" && (await answered(outdated, "approve")) === 409);
    check("every device takes a notice away that was dealt with elsewhere", (await poll(async () => (await shown()).length === 0)) && (await poll(() => phone.got.at(-1).message.open?.length === 0)), [await shown(), phone.got.at(-1).message]);
    answer = ask(two, "Claude wants to run `rm -rf build`", allow);
    await pause(DECIDED);
    check("the old notice can't approve the new request", (await answered(outdated, "approve")) === 409);
    check("the new one can", (await answered(about(laptop, two), "approve")) === 200 && (await answer) === "Allow");

    // Muted, and hidden.
    await desk.ev(`document.querySelector('[data-thread-id="${three.id}"]').dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 100, clientY: 230 }))`);
    await desk.until("document.querySelector('[data-mute]')");
    await desk.settled();
    await desk.click('[data-mute="true"]');
    check("a thread is muted from its menu", await poll(async () => (await settings()).muted_threads[0]?.id === three.id));
    void ask(three, "Anyone?");
    await pause(DECIDED);
    check("a muted thread stays quiet and isn't counted", !about(phone, three) && !about(laptop, three) && !(await desk.ev("document.title")).startsWith("("), await desk.ev("document.title"));

    await desk.goto("/?settings=notifications");
    await look(desk, false);
    await desk.until(row("Hide details"));
    await desk.settled();
    await desk.click('[role=switch][aria-label="Hide details"]');
    await poll(async () => (await settings()).rules.hide_text);
    void ask(four, "What is the launch date?");
    check("hidden details stay hidden", await poll(() => about(phone, four)?.title === "NB Code") && !JSON.stringify(about(phone, four)).includes("launch") && about(phone, four).actions.length === 0, about(phone, four));

    // Gone and off.
    phone.gone = true;
    void ask(one, "Still there?");
    check("a device that is gone is forgotten", await poll(async () => (await settings()).devices.length === 1));
    await desk.click('[role=switch][aria-label="Notifications"]');
    check("and the switch turns this one off", await desk.until(`!(${isOn("Notifications")})`) && (await settings()).devices.length === 0);

    await phoneSetup({ chrome, check, base });
    check("no page reported an error", [...desk.errors, ...hand.errors].length === 0, [...desk.errors, ...hand.errors]);
  } finally {
    await service.close();
  }
}

/** The way onto a phone. The computer's real Tailscale is left alone: the page gets made-up answers. */
async function phoneSetup({ chrome, check, base }) {
  const code = { size: 21, path: "M0 0h7v1h-7z" };
  const states = {
    install: { step: "install_tailscale", address: null, code: null, account: null, computer: null },
    share: { step: "share", address: null, code: null, account: "sam@example.com", computer: "studio" },
    ready: { step: "ready", address: "https://studio.tail1.ts.net:7337", code, account: "sam@example.com", computer: "studio" },
  };
  const page = await chrome.page(base, "laptop");
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `
    window.__phone = ${JSON.stringify(states.install)};
    const real = window.fetch;
    window.fetch = (url, options) => {
      if (!String(url).startsWith("/api/phone")) return real(url, options);
      if (options?.method === "POST" && window.__refusal) return Promise.resolve(new Response(JSON.stringify({ error: window.__refusal }), { status: 409 }));
      if (options?.method === "POST") window.__phone = ${JSON.stringify(states.ready)};
      return Promise.resolve(new Response(JSON.stringify(window.__phone)));
    };` });
  await page.goto("/?settings=phone");
  const now = "document.querySelector('[data-phone-step][data-state=now]')?.dataset.phoneStep";
  check("the phone page starts with what is missing", await page.until(`${now} === "1" && document.querySelector('a[href="https://tailscale.com/download"]')`));
  await page.ev(`window.__phone = ${JSON.stringify(states.share)}; window.__refusal = "Turn on https first."`);
  check("it goes on by itself once Tailscale runs", await page.until(`${now} === "2"`, 9000));
  await page.click("[data-phone-share]");
  check("a refusal says what to do", await page.until("document.querySelector('[role=alert]')?.innerText.includes('Turn on https first.')"));
  await page.ev("window.__refusal = null");
  await page.click("[data-phone-share]");
  check("then there is a code to scan", await page.until(`${now} === "3" && document.querySelector("[data-phone-code] path") && document.body.innerText.includes("studio.tail1.ts.net")`));
  check("without errors", page.errors.length === 0, page.errors);
}
