// Runs in NB Code's page before anything else, in the iOS app and in the Android app. A web view in an app has no notices
// and no service worker that could show one, which the page uses for them (`apps/web/src/notices/device.ts`), so both are
// stood in for here and end up as notices of the device.
(() => {
  // Android has one channel for text, iOS one for each name, with a reply.
  const android = window.nbAndroid;
  const replies = new Map();
  let asked = 0;
  if (android) {
    android.onmessage = ({ data }) => {
      const { id, reply } = JSON.parse(data);
      replies.get(id)?.(reply);
      replies.delete(id);
    };
  }
  const send = android
    ? (name, message) =>
        new Promise((resolve) => {
          replies.set(++asked, resolve);
          android.postMessage(JSON.stringify({ id: asked, name, message }));
        })
    : (name, message) => window.webkit.messageHandlers[name].postMessage(message);

  /** What was shared into the app goes into the message box, where the person still sends it. False without a box. */
  window.__nbShare = (texts, files) => {
    const box = document.querySelector("[data-composer-shell] textarea");
    if (!box || document.querySelector("[role='dialog']")) return false;
    box.focus();
    // Both are what the page itself listens for: a paste from the desktop app's menu, and files dropped on the window.
    if (texts.length) window.dispatchEvent(new CustomEvent("nb-paste-text", { detail: { text: texts.join("\n") } }));
    if (files.length) {
      const dropped = new DataTransfer();
      for (const { name, type, base64 } of files) dropped.items.add(new File([Uint8Array.from(atob(base64), (c) => c.charCodeAt(0))], name, { type }));
      window.dispatchEvent(new DragEvent("drop", { dataTransfer: dropped, bubbles: true, cancelable: true }));
    }
    return true;
  };

  /** The page offers what only the app can do: its computers, its lock. */
  window.__nbApp = { openSettings: () => void send("nbApp", "settings") };

  // Android's web view saves nothing that only the page holds, or that needs the page's key. So the page reads the file
  // and the app keeps it.
  if (android) {
    // The page's security rules don't let it read its own `blob:` addresses, so what stands behind them is kept here.
    const blobs = new Map();
    const { createObjectURL, revokeObjectURL } = URL;
    URL.createObjectURL = (object) => {
      const address = createObjectURL.call(URL, object);
      if (object instanceof Blob) blobs.set(address, object);
      return address;
    };
    URL.revokeObjectURL = (address) => {
      blobs.delete(address);
      revokeObjectURL.call(URL, address);
    };
    const save = async (link) => {
      let file = blobs.get(link.href);
      if (!file) {
        const answer = await fetch(link.href);
        if (!answer.ok) return;
        file = await answer.blob();
      }
      const reader = new FileReader();
      reader.onload = () => send("nbApp", { save: { name: link.download, type: file.type, base64: String(reader.result).split(",")[1] } });
      reader.readAsDataURL(file);
    };
    // The page often clicks a link that it never puts into the document.
    const click = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function () {
      if (this.hasAttribute("download")) void save(this);
      else click.call(this);
    };
    window.addEventListener("click", (event) => {
      const link = event.target.closest?.("a[download]");
      // The page may take care of the click itself.
      if (!link || event.defaultPrevented) return;
      event.preventDefault();
      void save(link);
    });
  }

  const canvas = document.createElement("canvas").getContext("2d");
  let shown = "";
  const tellColours = () => {
    const root = document.documentElement;
    const own = root && getComputedStyle(root).getPropertyValue("--bg").trim();
    canvas.fillStyle = own || document.querySelector('meta[name="theme-color"]')?.content || "#09090c";
    // However it was written, this reads back as #rrggbb.
    if (canvas.fillStyle !== shown) send("nbColour", (shown = canvas.fillStyle));
  };
  const watch = () => new MutationObserver(tellColours).observe(document.documentElement, { attributeFilter: ["data-theme", "style"] });
  if (document.documentElement) watch();
  else document.addEventListener("readystatechange", watch, { once: true });
  document.addEventListener("DOMContentLoaded", tellColours);
  window.addEventListener("load", tellColours);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => setTimeout(tellColours));

  // The page asks for this before it offers notices.
  Object.defineProperty(navigator, "standalone", { value: true, configurable: true });

  let permission = "PERMISSION";
  // The app for iPhone and iPad may learn it only after the page has loaded.
  window.__nbPermission = (known) => (permission = known);
  const show = ({ title, body, tag, silent, path }) =>
    void send("nbNotify", { show: { title, body: body ?? "", tag: tag || String(Date.now()), silent: Boolean(silent), path: path ?? "" } });

  class Notice extends EventTarget {
    static get permission() {
      return permission;
    }
    static async requestPermission(told) {
      permission = await send("nbNotify", { ask: true });
      told?.(permission);
      return permission;
    }
    constructor(title, options = {}) {
      super();
      Object.assign(this, { title: String(title), body: options.body ?? "", tag: options.tag || String(Date.now()) });
      if (permission === "granted") show({ ...options, title: this.title, tag: this.tag });
    }
    close() {
      void send("nbNotify", { close: [this.tag] });
    }
  }
  Object.defineProperty(window, "Notification", { value: Notice, configurable: true, writable: true });

  // Android's web view has service workers, but they can't show a notice.
  if (!android && "serviceWorker" in navigator) return;
  // The same messages as `apps/web/public/sw.js` takes from an open page.
  const active = {
    state: "activated",
    postMessage({ show: notice, close, open }) {
      if (notice) show({ ...notice, tag: notice.thread_id });
      if (close) void send("nbNotify", { close });
      if (open) void send("nbNotify", { open });
    },
  };
  const registration = Object.assign(new EventTarget(), { active, installing: null, waiting: null, scope: `${location.origin}/` });
  const container = Object.assign(new EventTarget(), {
    controller: null,
    ready: Promise.resolve(registration),
    // The public website needs one that fetches files, too.
    register: async (address) => {
      if (String(address).includes("?website")) throw new Error("not in this app");
      return registration;
    },
    getRegistration: async () => registration,
    getRegistrations: async () => [registration],
  });
  Object.defineProperty(navigator, "serviceWorker", { value: container, configurable: true });
  /** Somebody tapped a notice. */
  window.__nbOpen = (openPath) => container.dispatchEvent(new MessageEvent("message", { data: { openPath } }));
})();
