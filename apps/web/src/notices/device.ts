import { useSyncExternalStore } from "react";
import { api, errorText, jsonFetch } from "../api";
import { isHostedWebOrigin } from "../daemonTransport";
import { changeAlerts, loadAlerts, type Alerts } from "./alerts";

/** How notices get here: through the browser's push service, from an open page only, or shown by the desktop app. */
type Way = "push" | "page" | "app";

declare global {
  interface Window {
    __nbApp?: { openSettings: () => void };
  }
}

interface ThisDevice {
  id: string;
  sound: boolean;
  way: Way | null;
  /** The push address the daemon has. Browsers change it now and then. */
  endpoint?: string;
}

const KEY = "nb-code-device";
/** Where older versions kept their choices, in each browser. */
const OLD_KEY = "nb-code-notify-prefs";
/** Some browsers never answer when their push service is blocked or switched off. */
const PUSH_LIMIT_MS = 12_000;

const newId = () => Array.from(crypto.getRandomValues(new Uint8Array(12)), (b) => b.toString(16).padStart(2, "0")).join("");

function read(): ThisDevice {
  try {
    const kept = JSON.parse(localStorage.getItem(KEY) ?? "null") as ThisDevice | null;
    if (kept?.id) return kept;
  } catch {
    // Storage is off or damaged. This page still works, as a new device.
  }
  return { id: newId(), sound: true, way: null };
}

let device = read();
const listeners = new Set<() => void>();

function keep(patch: Partial<ThisDevice>) {
  device = { ...device, ...patch };
  try {
    localStorage.setItem(KEY, JSON.stringify(device));
  } catch {
    // Kept for as long as the page is open.
  }
  listeners.forEach((listener) => listener());
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  // Another tab of the same browser is the same device.
  const onStorage = (e: StorageEvent) => {
    if (e.key !== KEY) return;
    device = read();
    listener();
  };
  window.addEventListener("storage", onStorage);
  return () => {
    listeners.delete(listener);
    window.removeEventListener("storage", onStorage);
  };
};

export const thisDevice = () => device;
export const useThisDevice = () => useSyncExternalStore(subscribe, thisDevice);

export const inDesktopApp = () => Boolean(window.__TAURI_INTERNALS__);
/** The app for iPhone, iPad or Android, see `apps/mobile/page.js`. It has no push: its notices come from the open page. */
export const inMobileApp = () => window.__nbApp;
/** What that app can say honestly about notices. */
export const APP_NOTICES = "Only while this app is open. When it's closed, nothing arrives";
/** The desktop app from before an update has to be started again before it can show notices itself. */
const isOldDesktopApp = () => inDesktopApp() && !window.__nbShowsNotices;

export const APPLE_TOUCH = /iPhone|iPad/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);

export const isInstalled = () =>
  window.matchMedia("(display-mode: standalone)").matches || (navigator as { standalone?: boolean }).standalone === true;

interface InstallPrompt extends Event {
  prompt: () => Promise<void>;
}
/** Chrome's own way to install the app. It offers it once, soon after the page has loaded. */
let installPrompt: InstallPrompt | null = null;
window.addEventListener("beforeinstallprompt", (e) => {
  // Otherwise Chrome puts a banner over the message box.
  e.preventDefault();
  installPrompt = e as InstallPrompt;
  listeners.forEach((listener) => listener());
});
window.addEventListener("appinstalled", () => {
  installPrompt = null;
  listeners.forEach((listener) => listener());
});
export const useInstallPrompt = () => useSyncExternalStore(subscribe, () => installPrompt);

/** Whether notices can be shown here, or what stands in the way. */
export function noticeAccess(): NotificationPermission | "not-secure" | "not-installed" | "unsupported" {
  if (inDesktopApp()) return "granted";
  if (!window.isSecureContext) return "not-secure";
  if (typeof Notification !== "undefined" && navigator.serviceWorker) return Notification.permission;
  return APPLE_TOUCH && !isInstalled() ? "not-installed" : "unsupported";
}

/** "iPhone", "Chrome on Mac": enough to tell someone's devices apart. */
function deviceName(): string {
  const ua = navigator.userAgent;
  const system =
    /iPhone/.test(ua) ? "iPhone"
    : APPLE_TOUCH ? "iPad"
    : /Android/.test(ua) ? "Android"
    : /Mac/.test(ua) ? "Mac"
    : /Windows/.test(ua) ? "Windows"
    : "Linux";
  if (inDesktopApp()) return `NB Code on ${system}`;
  if (APPLE_TOUCH) return system;
  const browser = /Edg/.test(ua) ? "Edge" : /Firefox/.test(ua) ? "Firefox" : /Chrome/.test(ua) ? "Chrome" : "Safari";
  return `${browser} on ${system}`;
}

/** On the public website it also passes on what the browser asks the connected computer for. */
export const workerAddress = () => (isHostedWebOrigin() ? "/sw.js?website" : "/sw.js");

async function worker(): Promise<ServiceWorkerRegistration> {
  await navigator.serviceWorker.register(workerAddress(), { updateViaCache: "none" });
  return navigator.serviceWorker.ready;
}

const bytes = (base64: string) =>
  Uint8Array.from(atob(base64.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0));

function withinLimit<T>(promise: Promise<T>): Promise<T> {
  return Promise.race([
    promise,
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error("the push service did not answer")), PUSH_LIMIT_MS)),
  ]);
}

/** Signs this browser up with its push service. Null when that service can't be used. */
async function pushAddress(): Promise<PushSubscription | null> {
  const { pushManager } = await worker();
  if (!pushManager) return null;
  const { key } = await jsonFetch<{ key: string }>("/api/alerts/key");
  try {
    const before = await pushManager.getSubscription();
    const usedKey = before?.options.applicationServerKey;
    if (before && usedKey && bytes(key).every((byte, at) => byte === new Uint8Array(usedKey)[at])) return before;
    // It belongs to another NB Code that was at this address before.
    await before?.unsubscribe();
    return await withinLimit(pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: bytes(key) }));
  } catch (e) {
    console.warn("No notifications while NB Code is closed:", e);
    return null;
  }
}

async function signUp() {
  if (inDesktopApp()) {
    if (isOldDesktopApp()) return keep({ way: "page" });
    await changeAlerts("PUT", `devices/${device.id}`, { name: deviceName(), sound: device.sound, push: null });
    return keep({ way: "app" });
  }
  const subscription = await pushAddress();
  if (!subscription) return keep({ way: "page", endpoint: undefined });
  const { endpoint, keys } = subscription.toJSON();
  await changeAlerts("PUT", `devices/${device.id}`, {
    name: deviceName(),
    sound: device.sound,
    push: { origin: window.location.origin, endpoint, ...keys },
  });
  keep({ way: "push", endpoint });
}

/** Keep an existing registration when this browser upgrades from owner trust. */
export async function refreshApprovedNotices() {
  if (device.way !== "app" && device.way !== "push") return;
  const alerts = await loadAlerts();
  if (!alerts.devices.some(d => d.id === device.id)) return;
  if (device.way === "app") {
    await changeAlerts("PUT", `devices/${device.id}`, { name: deviceName(), sound: device.sound, push: null });
  } else if (noticeAccess() === "granted") {
    await signUp();
  }
}

/** Asks for permission, so only after someone chose this. False when they said no. */
export async function turnOn(): Promise<boolean> {
  if (noticeAccess() === "default") await Notification.requestPermission();
  if (noticeAccess() !== "granted") return false;
  await signUp();
  return true;
}

export async function turnOff() {
  if (device.way !== "page") await changeAlerts("DELETE", `devices/${device.id}`);
  keep({ way: null, endpoint: undefined });
  if (inDesktopApp()) return;
  const registration = await navigator.serviceWorker.getRegistration();
  await (await registration?.pushManager?.getSubscription())?.unsubscribe();
}

export async function setSound(sound: boolean) {
  keep({ sound });
  if (device.way && device.way !== "page") await signUp();
}

/** What an older version kept in this browser moves to where it is now. True when notices were on here. */
async function takeOverOldChoices(alerts: Alerts): Promise<boolean> {
  let old: Partial<Record<"desktopEnabled" | "soundEnabled" | "onAttention" | "onError" | "onComplete", boolean> & { minCompleteSeconds: number }>;
  try {
    // It was only written once someone changed something. Until then everything was on.
    old = JSON.parse(localStorage.getItem(OLD_KEY) ?? "{}");
  } catch {
    old = {};
  }
  if (Object.keys(old).length && !alerts.rules_saved) {
    await changeAlerts("PUT", "rules", {
      ...alerts.rules,
      needs_you: old.onAttention ?? true,
      failed: old.onError ?? true,
      finished: old.onComplete ?? true,
      finished_after_secs: old.minCompleteSeconds ?? alerts.rules.finished_after_secs,
    });
  }
  keep({ sound: old.soundEnabled ?? true });
  localStorage.removeItem(OLD_KEY);
  return old.desktopEnabled ?? true;
}

/** Makes this device and the daemon agree again, each time the page connects. */
export async function keepUp() {
  const alerts = await loadAlerts();
  const isKnown = alerts.devices.some((known) => known.id === device.id);
  let isStored = true;
  try {
    isStored = localStorage.getItem(KEY) !== null;
  } catch {
    // Nothing from before either.
  }
  if (!isStored) {
    const wasOn = await takeOverOldChoices(alerts);
    const mayGoOn = inDesktopApp() ? alerts.desktop_app_from_before : noticeAccess() === "granted";
    if (wasOn && mayGoOn) await signUp();
  } else if (device.way === "page" && (!inDesktopApp() || !isOldDesktopApp())) {
    // The push service may answer today, or the desktop app is the new one by now.
    if (noticeAccess() === "granted") await signUp();
    else keep({ way: null });
  } else if (device.way && !isKnown) {
    // Turned off from another device, or the browser stopped taking notices.
    keep({ way: null, endpoint: undefined });
  } else if (device.way === "push") {
    if (noticeAccess() !== "granted") await turnOff();
    else if ((await pushAddress())?.endpoint !== device.endpoint) await signUp();
  }
  tellWorker({ open: alerts.open });
}

interface Notice {
  path?: string;
  silent?: boolean;
  id: string;
  thread_id: string;
  title: string;
  body: string;
}

/** Only a worker that is there already: without one, no notice can be on screen. */
export function tellWorker(message: { close: string[] } | { open: string[] }) {
  if (inDesktopApp()) return;
  void navigator.serviceWorker?.getRegistration().then((found) => found?.active?.postMessage(message));
}

export async function showHere(notice: Notice) {
  try {
    if (inDesktopApp()) await api.notify(notice.title, notice.body);
    else (await worker()).active?.postMessage({ show: notice });
  } catch (e) {
    console.warn("Could not show the notification:", errorText(e));
  }
}
