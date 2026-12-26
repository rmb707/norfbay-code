/**
 * Reads the answer of NorfBay sign-in as the very first thing on the public website, and puts the address back to
 * where the page was. The app reads that address as soon as it is loaded, so this comes before it in `main.tsx`.
 */
import { isHostedWebOrigin } from "../daemonTransport";
import { consumeAuthCallback } from "./auth";

export const authCallbackAtStart = isHostedWebOrigin() ? consumeAuthCallback() : null;
