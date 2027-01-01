import { PhoneLayout } from "./hooks/usePhone";
import { Fragment, StrictMode, Suspense, lazy } from "react";
import { createRoot } from "react-dom/client";
import "./index.css";
import "./desktopLinks";
import "./link/callback";
import App from "./App";
import { BrowserWindow } from "./browser/BrowserWindow";
import { CompanyGate } from "./company/CompanyGate";
import { AnswersOnTheirWay } from "./components/AnswersOnTheirWay";
import { LinkDeviceRequest } from "./link/LinkDeviceRequest";
import { ErrorBoundary, reloadForNewVersion } from "./components/ErrorBoundary";
import { listenForShortcuts } from "./keyboard/listen";
import { asksForApproval, isHostedWebOrigin } from "./daemonTransport";
import { isChunkLoadError, reportErrors } from "./health/reportError";
import { sendKey } from "./key";
import { KeyGate } from "./KeyGate";

/** The public website's first screens, and a computer's question about letting that website in. */
const Gate =
  isHostedWebOrigin() || asksForApproval() ? lazy(() => import("./web/HostedWebGate").then((m) => ({ default: m.HostedWebGate }))) : Fragment;

// A part of the app that loads on demand is gone after an update. An error boundary shows the
// ones that belong to a view; this also covers those loaded from an event.
window.addEventListener("unhandledrejection", (event) => {
  if (isChunkLoadError(event.reason)) reloadForNewVersion();
});

// While someone is choosing characters in Japanese, Chinese or Korean, Enter and the arrow keys belong to that
// choice, so no shortcut or "Enter to send" may see them. The terminal handles this itself.
window.addEventListener(
  "keydown",
  (event) => {
    const composing = event.isComposing || event.keyCode === 229;
    if (composing && !(event.target instanceof Element && event.target.closest(".xterm"))) event.stopImmediatePropagation();
  },
  true,
);
const browser = new URLSearchParams(location.search).get("browser");
if (!browser) listenForShortcuts();
if (!isHostedWebOrigin()) sendKey();
reportErrors();

// Puts what turns or pulses without end on one beat (see `--animate-spin` in index.css). Each would otherwise tick from
// the moment it appeared, and the window would be drawn for every one of them. Only ours: an editor starts the blinking of
// its cursor again at each key, so that the cursor can be seen while someone types.
document.addEventListener("animationstart", (event) => {
  for (const animation of (event.target as Element).getAnimations({ subtree: true })) {
    const isOurs = /^(spin|pulse|nb-)/.test((animation as CSSAnimation).animationName);
    if (isOurs && animation.effect?.getTiming().iterations === Infinity) animation.startTime = 0;
  }
});

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <ErrorBoundary scope="app" label="NB Code">
      <Suspense fallback={null}>
        <KeyGate>
          <Gate>
            <CompanyGate>
              {browser ? <BrowserWindow sessionId={browser} /> : (
                <>
                  <PhoneLayout><App /></PhoneLayout>
                  <LinkDeviceRequest />
                  <AnswersOnTheirWay />
                </>
              )}
            </CompanyGate>
          </Gate>
        </KeyGate>
      </Suspense>
    </ErrorBoundary>
  </StrictMode>,
);
