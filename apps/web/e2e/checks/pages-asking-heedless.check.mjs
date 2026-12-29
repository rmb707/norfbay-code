// The same in a browser that doesn't stop a script when it is told to. NB Code finds that out before it relies on it.
import { fileURLToPath } from "node:url";
import { options as asking } from "./pages-asking.check.mjs";

export { default } from "./pages-asking.check.mjs";
export const options = { ...asking, env: { NB_BROWSER_BIN: fileURLToPath(new URL("../heedless-chrome.mjs", import.meta.url)) } };
