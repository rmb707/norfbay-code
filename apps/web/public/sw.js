// Shows what needs someone while NB Code is closed or behind other windows. It does nothing else: pages and data
// always come from the daemon, so an old copy can never get in the way of an update. On the public website, where no
// daemon answers, it also hands requests for pictures, videos and sounds to the page that made them.
const WEBSITE = self.location.search === "?website";
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

function options(notice) {
  // Browsers that can't take a text in a notice would send an empty one.
  // The website can't answer for a computer while no page is connected to it.
  const actions = WEBSITE ? [] : notice.actions.filter((action) => action.type !== "text" || "reply" in NotificationEvent.prototype);
  return {
    body: notice.body,
    tag: notice.thread_id,
    silent: notice.silent,
    renotify: !notice.silent,
    icon: "/icon-192.png",
    badge: "/icon-badge.png",
    actions,
    data: { notice },
  };
}

const show = (notice) => self.registration.showNotification(notice.title, options(notice));

async function closeAll(isOver) {
  for (const shown of await self.registration.getNotifications()) if (isOver(shown.tag)) shown.close();
}

async function setBadge(count) {
  // Not every browser has a number on the icon, and it is no reason to lose the notice.
  if (count) await self.navigator.setAppBadge?.(count).catch(() => {});
  else await self.navigator.clearAppBadge?.().catch(() => {});
}

self.addEventListener("push", (event) => {
  // Apple's devices have read the message already and hand over the notice they would show.
  const message = event.notification ?? event.data.json();
  const { notice, open, badge } = message.data ?? message.notification?.data ?? message;
  event.waitUntil(
    (async () => {
      await closeAll((thread) => !open.includes(thread));
      if (notice) await show(notice);
      await setBadge(badge);
    })(),
  );
});

// A page that is open asks for the same.
self.addEventListener("message", (event) => {
  const { show: notice, close, open, claim } = event.data;
  if (claim) event.waitUntil(self.clients.claim());
  if (notice) event.waitUntil(show(notice));
  if (close) event.waitUntil(closeAll((thread) => close.includes(thread)));
  if (open) event.waitUntil(closeAll((thread) => !open.includes(thread)));
});

async function post(path, body) {
  // The page leaves a copy of its key here, see `key.ts`.
  const key = await (await caches.match("/nb-key"))?.text();
  return fetch(path, {
    method: "POST",
    headers: { "content-type": "application/json", ...(key && { "x-nb-key": key }) },
    body: JSON.stringify(body),
  });
}

/** Sends it until NB Code answers, for as long as a browser lets this worker run. Under one name it counts once. */
async function postOnce(path, body) {
  const named = `${path}?once=${crypto.randomUUID()}`;
  for (const pause of [1000, 3000, 8000]) {
    const reply = await post(named, body).catch(() => null);
    if (reply && ![502, 503, 504].includes(reply.status)) return reply;
    await new Promise((resolve) => setTimeout(resolve, pause));
  }
  return post(named, body);
}

async function answer(notice, action, text) {
  try {
    const reply = await postOnce(`/api/alerts/threads/${encodeURIComponent(notice.thread_id)}/answer`, { notice: notice.id, action, text });
    if (reply.ok) return;
    const { error } = await reply.json();
    throw new Error(typeof error === "string" ? error : "Open NB Code and answer there.");
  } catch (e) {
    const body = e instanceof TypeError ? "NB Code could not be reached. Open it and answer there." : e.message;
    await show({ ...notice, title: "Your answer did not get through", body, actions: [], silent: false });
  }
}

async function open(notice) {
  const windows = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
  // Not a pane of split view, and not a window that shows a single thread.
  const page = windows.find((page) => page.frameType !== "nested" && !new URL(page.url).searchParams.has("pane"));
  if (!page) return self.clients.openWindow(notice.path);
  page.postMessage({ openPath: notice.path });
  return page.focus();
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const { notice } = event.notification.data;
  event.waitUntil(event.action ? answer(notice, event.action, event.reply ?? "") : open(notice));
});

// The browser gave this copy of the app a new address. Without this the notices would just stop.
self.addEventListener("pushsubscriptionchange", (event) => {
  if (WEBSITE) return; // The page tells its computer when it is opened again.
  event.waitUntil(
    (async () => {
      const { oldSubscription: old, newSubscription } = event;
      if (!old) return;
      const now = newSubscription ?? (await self.registration.pushManager.subscribe(old.options));
      const { endpoint, keys } = now.toJSON();
      await post("/api/alerts/devices/renew", { old_endpoint: old.endpoint, push: { origin: self.location.origin, endpoint, ...keys } });
    })(),
  );
});

/** Asks the page for a file of its computer. Each piece is asked for when the browser has room for it. */
async function fromPage(event, path) {
  const page = await self.clients.get(event.clientId);
  if (!page) return Response.error();
  const { port1: port, port2 } = new MessageChannel();
  const next = () => new Promise((resolve) => (port.onmessage = ({ data }) => resolve(data)));
  const { headers } = event.request;
  const head = next();
  page.postMessage({ file: { path, range: headers.get("range"), events: isEvents(event.request) } }, [port2]);
  const { failed, status, headers: shown, empty } = await head;
  if (failed) return Response.error();
  if (empty) return new Response(null, { status, headers: shown });
  let end;
  // Without this the browser may stop this worker in the middle of a file.
  event.waitUntil(new Promise((resolve) => (end = resolve)));
  const body = new ReadableStream(
    {
      async pull(stream) {
        const answer = next();
        port.postMessage("more");
        const { failed, done, piece } = await answer;
        if (piece) stream.enqueue(piece);
        else if (failed) stream.error(new TypeError("The connection to the computer was lost."));
        else if (done) stream.close();
        if (failed || done) end();
      },
      cancel() {
        port.postMessage("stop");
        end();
      },
    },
    { highWaterMark: 0 },
  );
  return new Response(body, { status, headers: shown });
}

const isEvents = (request) => request.headers.get("accept") === "text/event-stream";

// Never a page, a frame or a script: a file of the computer must not run with the website's rights.
const SHOWN_IN_PAGE = ["image", "audio", "video"];

if (WEBSITE) {
  self.addEventListener("fetch", (event) => {
    const { request } = event;
    const { origin, pathname, search } = new URL(request.url);
    if (origin !== self.location.origin || request.method !== "GET" || !pathname.startsWith("/api/")) return;
    if (SHOWN_IN_PAGE.includes(request.destination) || isEvents(request)) event.respondWith(fromPage(event, pathname + search));
  });
}
