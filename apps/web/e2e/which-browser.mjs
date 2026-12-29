// Proves in which browser the pages of a check were, when it runs with the real NB Browser (NB_BROWSER_BIN, or the one
// beside nbd). NB Code goes on in Chrome when that can't show something, so a check can pass without NB Browser having shown a single page.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, readdirSync, readlinkSync } from "node:fs";
import { basename } from "node:path";
import { bundledBrowser } from "./sandbox.mjs";

/** All programs that run: the number of each, that of what started it, and its file. */
function running() {
  if (process.platform !== "linux") {
    const lines = execFileSync("ps", ["-axo", "pid=,ppid=,comm="], { encoding: "utf8" }).matchAll(/^ *(\d+) +(\d+) (.+)$/gm);
    return [...lines].map(([, id, parent, file]) => [Number(id), Number(parent), file.trim()]);
  }
  return readdirSync("/proc").filter(Number).flatMap((id) => {
    try {
      return [[Number(id), Number(/\) \S (\d+)/.exec(readFileSync(`/proc/${id}/stat`, "utf8"))[1]), readlinkSync(`/proc/${id}/exe`)]];
    } catch {
      return []; // It ended meanwhile, or isn't ours.
    }
  });
}

/** The files of the programs below this process. */
function programsOf(pid) {
  const all = running(), parents = new Map(all.map(([id, parent]) => [id, parent]));
  const isBelow = (id) => id > 1 && (id === pid || isBelow(parents.get(id) ?? 0));
  return new Set(all.filter(([id]) => isBelow(id)).map(([, , file]) => file));
}

const EVERY = 200;

// What NB Code says when it opens Chrome on purpose. Any other reason fails the check, and so does NB Browser once it can do this.
const SUPERVISED = "NB Browser can't stop everything yet that an agent has to ask for in a supervised chat";
const WINDOW = "NB Browser has no window yet";
const OWN_WINDOW = "NB Browser can't show NB Code itself to an agent yet";
const STILL_IN_CHROME = "NB Browser can't take over here (the sign-ins of this account are still in Chrome and move when its pages there are closed)";
const IN_NB = new Set([
  "sign-in", "sign-in-by-hand", "sign-in-hands-free", "sign-in-returns", "sign-in-typed",
  "pages", "pages-asking", "pages-asking-windows", "private-preview",
]);
const IN_CHROME = {
  "agent-browser": [SUPERVISED],
  "agent-rights": [OWN_WINDOW],
  background: [SUPERVISED],
  "chrome-line": [SUPERVISED, WINDOW],
  "held-when-ending": [SUPERVISED],
  "inline-edit-hunks": [OWN_WINDOW],
  "page-attacks-asleep": [SUPERVISED, STILL_IN_CHROME],
  "page-attacks-turns": [SUPERVISED],
  "pages-after-no": [SUPERVISED],
  "pages-click-after-no": [SUPERVISED],
  "pages-concurrent-close": [WINDOW],
  "pages-dead-tab": [WINDOW],
  "pages-everyday": [SUPERVISED, WINDOW],
  "pages-handoff": [SUPERVISED],
  "pages-held": [SUPERVISED],
  "pages-last-words": [SUPERVISED],
  "pages-late-yes": [SUPERVISED],
  "pages-leaving": [WINDOW],
  "pages-left-after-no": [SUPERVISED],
  "pages-old-question": [SUPERVISED],
  "pages-stuck-move": [SUPERVISED, WINDOW],
  replay: [SUPERVISED],
  "sign-in-dropped": [WINDOW],
  "sign-in-slow": [WINDOW],
  "sign-ins-last": [SUPERVISED, WINDOW],
  "thread-sessions": [SUPERVISED],
};

/** Whether this is a script that plays NB Browser, which some checks bring themselves. */
const standsIn = (file) => !!file && readFileSync(file).subarray(0, 2).toString() === "#!";

/** Watches what the daemon of a sandbox starts when it was told to use `named`, or the one beside it. The returned function ends that and tells what it
 * saw. A check that opens no page says so with `opensPages: false` in its options. */
export function watchBrowsers(name, sandbox, named, opensPages, check) {
  const chosen = named ?? bundledBrowser(), isNamed = !!named;
  if (basename(chosen ?? "") !== "blood-browser" || (standsIn(chosen) && !process.env.NB_BROWSER_BIN)) return () => {};
  const seen = new Map();
  const looks = setInterval(() => {
    for (const file of programsOf(sandbox.pid)) {
      if (!/blood-browser|chrome/i.test(basename(file))) continue;
      if (!seen.has(file)) {
        try {
          seen.set(file, { looks: 0, sum: createHash("sha256").update(readFileSync(file)).digest("hex") });
        } catch {
          continue; // Exiting processes appear in parentheses on macOS.
        }
      }
      seen.get(file).looks++;
    }
  }, EVERY);
  return () => {
    clearInterval(looks);
    const reasons = [...new Set([...readFileSync(`${sandbox.root}/nbd.log`, "utf8").matchAll(/Chrome opens instead: (.+?)(?: profile_id=|$)/gm)].map(([, why]) => why))];
    const programs = [...reasons, ...[...seen].map(([file, { looks, sum }]) => `${file} for ${Math.round((looks * EVERY) / 1000)} s, sha256 ${sum}`)].join("; ");
    if (!opensPages) return check("no page is opened here, so this says nothing about NB Browser", seen.size === 0, programs);
    const shown = [...seen.keys()].some((file) => basename(file) === "blood-browser"), expected = IN_CHROME[name];
    // This check also uses a separate Chrome window as the owner's hardware authenticator.
    if (name === "sign-in-safety") {
      return check("NB Browser handled the pages without a fallback", shown && !reasons.length, programs || "no browser ran");
    }
    if (IN_NB.has(name)) {
      const onlyBundled = shown && [...seen.keys()].every((file) => basename(file) === "blood-browser");
      return check("only NB Browser handled the pages", onlyBundled && !reasons.length, programs || "no browser ran");
    }
    if (expected) return check("Chrome shows the pages here, only for the known reasons", !shown && reasons.length === expected.length && reasons.every((why) => expected.includes(why)), programs);
    // Most checks open no page. Only who names NB Browser for a check wants to see it there.
    if (!seen.size && !isNamed) return;
    check("NB Browser showed pages here, not only Chrome", shown, programs || "no browser ran");
  };
}
