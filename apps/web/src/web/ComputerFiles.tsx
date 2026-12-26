/**
 * Pictures, videos and sounds on the public website. A browser asks for those by itself, at the website's own address,
 * where the connected computer isn't. The service worker sees these requests and hands them to the page that made
 * them (`public/sw.js`), and this answers them the way the app asks for everything else.
 */
import { useEffect, useState, type ReactNode } from "react";
import { Loading } from "../components/NBRouterWalletModal";
import { connectedMachineId } from "../daemonTransport";
import { workerAddress } from "../notices/device";
import { answerFile, type FileQuestion } from "./answerFile";

/** Then the app opens without its pictures: some private windows have no service worker. */
const LONGEST_WAIT_MS = 3_000;

function onQuestion({ data, ports: [port] }: MessageEvent<{ file?: FileQuestion } | null>) {
  if (!data?.file || !port) return;
  // Without a computer the request would go to the website, which has no such file and shouldn't hear of it.
  if (connectedMachineId()) void answerFile(data.file, port);
  else port.postMessage({ failed: true });
}

const isReady = () => navigator.serviceWorker?.controller?.scriptURL.endsWith(workerAddress()) ?? false;

async function takeOver(): Promise<void> {
  const { serviceWorker } = navigator;
  serviceWorker.addEventListener("message", onQuestion);
  const registration = await serviceWorker.register(workerAddress(), { updateViaCache: "none" });
  if (isReady()) return;
  const inCharge = new Promise<void>((resolve) => {
    serviceWorker.addEventListener("controllerchange", () => isReady() && resolve());
  });
  // One that is new takes over by itself. After a reload that skipped it, it has to be told.
  if (!registration.installing && !registration.waiting) registration.active?.postMessage({ claim: true });
  await inCharge;
}

let ready: Promise<void> | null = null;

/** Called as soon as it is clear that this page will show a computer, so that the app rarely has to wait for it. */
export function prepareComputerFiles(): Promise<void> {
  ready ??= Promise.race([
    navigator.serviceWorker ? takeOver().catch((error) => console.warn("Pictures can't be shown here:", error)) : Promise.resolve(),
    new Promise<void>((resolve) => setTimeout(resolve, LONGEST_WAIT_MS)),
  ]);
  return ready;
}

/** The app, once the pictures in it can load. One that failed isn't asked for again. */
export function ComputerFiles({ children }: { children: ReactNode }) {
  const [shown, setShown] = useState(isReady);
  useEffect(() => {
    void prepareComputerFiles().then(() => setShown(true));
  }, []);
  return shown ? children : <div className="flex h-full items-center justify-center"><Loading>Opening NB Code…</Loading></div>;
}
