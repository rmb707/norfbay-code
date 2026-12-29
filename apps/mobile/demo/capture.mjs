// Records what NB Code answers about the made-up projects, as the data of the demo in the apps:
//   node apps/mobile/demo/capture.mjs      writes data.json beside this file. Needs a built daemon and interface.
// Run it again when the page asks for something new. It refuses to write anything that looks like it is about this computer.
import { writeFileSync } from "node:fs";
import { homedir, hostname, userInfo } from "node:os";
import { fileURLToPath } from "node:url";
import { launch, sleep } from "../../web/e2e/browser.mjs";
import { startWorld } from "./world.mjs";

/** What an answer would say about the computer that records it, field by field. */
const NEUTRAL = {
  "/api/health": { aqua_session: null, pid: 1, build_sha: null, safe_to_swap: false },
  "/api/status": {
    browser_available: false,
    browser_binary: null,
    cluster: { local_models_count: 0, local_nodes: [], local_router_ok: false, observed_pacific: null, pools: [] },
    computer_targets: [],
  },
};
/** Answers that are about that computer as a whole. */
const FIXED = {
  "/api/devices": { devices: [], waiting: [] },
  "/api/storage": null,
  "/api/tailscale/status": null,
  "/api/updates/status": null,
  "/api/company": null,
};

const sandbox = await startWorld(7433);
const chrome = await launch();
const data = {};
try {
  const asked = new Set();
  // Opening the Changes panel also requests patch bodies with POST. Capture
  // these explicitly instead of relying on which panels happen to be open.
  for (const project of sandbox.world) {
    const path = `/api/projects/${project.id}/changes`;
    const diff = await sandbox.api("GET", path + "?from=uncommitted&ignore_whitespace=false");
    const paths = diff.files.map(file => file.path);
    data[path] = diff;
    const reviews = `/api/projects/${project.id}/reviews`;
    data[reviews] = await sandbox.api("GET", reviews + "?target=uncommitted");
    const settings = await sandbox.api("GET", reviews + "/settings?target=uncommitted");
    data[reviews + "/settings"] = { ...settings, choices: settings.choices.filter(item => item.provider_id === "mock") };
    asked.add(`/api/projects/${project.id}/git/undone-hunks`);
    data[path + "/choices"] = await sandbox.api("GET", path + "/choices");
    data[path + "/patches"] = await sandbox.api("POST", path + "/patches", { from: "uncommitted", ignore_whitespace: false, paths });
  }
  for (const size of ["phone", "desktop"]) {
    const page = await chrome.page(sandbox.base, size);
    for (const project of sandbox.world) {
      for (const thread of project.threads) {
        await page.goto(`/?project=${project.id}&thread=${thread.id}`);
        await sleep(900);
      }
    }
    await page.goto("/");
    await sleep(900);
    // Settings, opened the way a person does it.
    await page.key(",", "m");
    await sleep(900);
    for (const { method, url } of page.requests) if (method === "GET" && url.startsWith("/api/")) asked.add(url);
    await page.close();
  }
  for (const url of [...asked].sort()) {
    const path = url.split("?")[0];
    if (path in FIXED) {
      if (FIXED[path]) data[path] = FIXED[path];
      continue;
    }
    try {
      data[url] = { ...(await sandbox.api("GET", url)), ...NEUTRAL[path] };
    } catch {
      // Refused or not JSON: the demo answers such a one as not found, as the daemon did.
    }
  }
} finally {
  await chrome.close();
  await sandbox.close();
}

// Where the sandbox and this checkout lie, and the computer's name, stand in some answers.
let text = JSON.stringify({ start: `/?project=${sandbox.world[0].id}&thread=${sandbox.approval.id}`, approval: "appr_demo", thread: sandbox.approval.id, get: data });
const here = [`/private${sandbox.root}`, sandbox.root, fileURLToPath(new URL("../../..", import.meta.url)).replace(/\/$/, "")];
for (const folder of here) text = text.replaceAll(folder, "/demo").replaceAll(encodeURIComponent(folder), encodeURIComponent("/demo"));
text = text.replaceAll(new RegExp(hostname().split(".")[0], "gi"), "demo");
// A folder called `home` reads as somebody's home folder to the check for private values.
text = text.replaceAll("/demo/home", "/demo/settings");
const own = [homedir(), "/var/folders/", "/Users/", hostname().split(".")[0], userInfo().username, ".ts.net", "tailscale.com/"];
const found = own.filter((word) => word.length > 2 && text.toLowerCase().includes(word.toLowerCase()));
if (found.length) {
  console.error("Private computer details detected. Demo was not written.");
  process.exit(1);
}
writeFileSync(new URL("./data.json", import.meta.url), `${text}\n`);
console.log(`data.json: ${Object.keys(data).length} answers, ${Math.round(text.length / 1024)} KB`);
console.log(Object.keys(data).join("\n"));
