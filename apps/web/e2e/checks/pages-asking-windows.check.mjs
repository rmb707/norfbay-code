// The same in a Chrome window, where NB Code also watches every page that opens for its owner.
import ask, { options as hidden } from "./pages-asking.check.mjs";
import { options as inWindows } from "./sign-in-by-hand.check.mjs";

export const options = { ...hidden, env: inWindows.env };
export default (all) => ask({ ...all, window: true });
