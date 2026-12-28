// What the menu says about each computer before a thread goes there. The network is made up, and nothing connects to it.
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const folder = mkdtempSync(join(tmpdir(), "nb-machines-"));
const hosts = { "linux-box": "100.64.0.5", studio: "studio.example.ts.net", sleeper: "100.64.0.7", gone: "100.64.0.99", elsewhere: "192.0.2.10" };
// Nothing listens on port 1, so this one refuses at once.
const config = Object.entries(hosts).map(([name, address]) => `Host ${name}\n  HostName ${address}\n  User builder\n`).join("") + "Host refuses\n  HostName 127.0.0.1\n  Port 1\n";
writeFileSync(join(folder, "config"), config);

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_SSH_CONFIG: join(folder, "config"), NB_DOCKER_BIN: join(folder, "docker") } };

const peer = (name, tailscale_ip, os, online) => ({ hostname: name, dns_name: `${name}.example.ts.net`, tailscale_ip, os, online, nb_code_reachable: false, nb_code_url: `http://${tailscale_ip}:7337` });
const NETWORK = {
  installed: true, connected: true, self_hostname: "desk", self_ip: "100.64.0.1", self_dns: "desk.example.ts.net", self_os: "macos", listen_port: 7337, tailscale_bind_enabled: false,
  peers: [peer("linux-box", "100.64.0.5", "linux", true), peer("studio", "100.64.0.6", "windows", true), peer("sleeper", "100.64.0.7", "linux", false)],
};
const LISTED = { available: false, targets: [{ id: "studio", label: "Studio", os: "windows", transport: "nb-screen", available: true, role: "Graphics and game builds" }] };

const MENU = "document.querySelector('[data-environment-menu]')";
const row = (name) => `${MENU}?.querySelector('[data-environment-host="${name}"]')`;
const says = (name, text) => `${row(name)}?.textContent.includes(${JSON.stringify(text)})`;
const WHERE = "document.querySelector('[data-workspace-mode]')?.dataset.workspaceMode";

/** A page that hears this about the network, or that the question failed. */
async function open({ sandbox, chrome }, size, network, look) {
  const page = await chrome.page(sandbox.base, size, look);
  const source = `const ask = window.fetch; window.fetch = async (...call) => {
    const { pathname } = new URL(call[0]?.url ?? call[0], location.href);
    if (pathname === "/api/computer/targets") return Response.json(${JSON.stringify(LISTED)});
    if (pathname !== "/api/tailscale/status") return ask(...call);
    await window.nbHeld;
    return ${network ? `Response.json(${JSON.stringify(network)})` : `Response.json({ error: "no answer" }, { status: 500 })`};
  };`;
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source });
  return page;
}

export default async function (all) {
  const { sandbox, check } = all;
  const { api, projects } = sandbox;
  const { project } = projects[0];
  const make = async (title) => (await api("POST", `/api/projects/${project.id}/threads`, { title })).thread;
  const [thread, other, own] = [await make("Elsewhere"), await make("Refused"), await make("Typed in")];
  const at = (one) => `/?project=${project.id}&thread=${one.id}`;
  const where = async (one) => JSON.parse((await api("GET", `/api/threads/${one.id}/state`)).thread.execution_env ?? "null");
  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(join(process.env.E2E_SHOTS, name))));
  const menu = async (page) => {
    await page.until("document.querySelector('[data-environment-picker]')", 15_000);
    await page.click("[data-environment-picker]");
    return page.until(row("linux-box"), 10_000);
  };
  // A start that fails takes a while, so that goes on beside the rest.
  const refused = api("PUT", `/api/threads/${other.id}/environment`, { environment: { kind: "ssh", host: "refuses" } }).then(() => api("POST", `/api/threads/${other.id}/send`, { content: "Hello" }));

  const desktop = async () => {
    const page = await open(all, "desktop", NETWORK);
    await page.goto(at(thread));
    await page.ev("void (window.nbHeld = new Promise((done) => (window.nbAnswer = done)))");
    await menu(page);
    check("it says that it is still looking", await page.until(`${MENU}?.querySelector('[role=status]')`));
    check("and claims nothing meanwhile", !(await page.ev(`/Online|Offline/.test(${MENU}.textContent)`)));
    await page.ev("window.nbAnswer()");
    check("a computer that is on says so, with its system", await page.until(`${says("linux-box", "Online")} && ${says("linux-box", "Linux")}`, 10_000));
    check("and lacks nothing", !(await page.ev(`${row("linux-box")}.querySelector('[data-host-unmet]')`)));
    check("one with Windows says what it is for", await page.ev(says("studio", "Graphics and game builds")));
    check("and what an agent would need there", await page.ev(`${row("studio")}.querySelector('[data-host-unmet]')?.textContent.includes('macOS or Linux')`));
    check("one that is off says so", await page.ev(`${says("sleeper", "Offline")} && ${says("sleeper", "Turn it on")}`));
    check("one that left the network doesn't look ready", await page.ev(`${says("gone", "no computer with this address")} && !${says("gone", "Online")}`));
    check("nothing is claimed about one nobody can see", await page.ev(`${row("elsewhere")}.dataset.hostOnline === 'unknown' && !/Online|Offline/.test(${row("elsewhere")}.textContent)`));
    check("and the menu says why", await page.ev(`Boolean(${MENU}.querySelector('[data-host-unknown]'))`));
    check("what every one of them needs is said", await page.ev(`${MENU}.querySelector('[data-host-needs]').textContent.includes('Git, Python 3')`));
    await page.ev(`${row("elsewhere")}.scrollIntoView({ block: 'end' })`);
    await shot(page, "machines-desktop.jpg");
    const asked = page.requests.filter(({ url }) => url.includes("probe"));
    check("looking starts nothing over SSH and moves no thread", asked.length === 0 && (await where(thread)) === null, asked);
    await page.click('[data-environment-host="sleeper"]');
    check("one that is off can be chosen for later", await page.until(`!${MENU} && ${WHERE} === 'ssh'`, 15_000));
    check("and that one is saved", (await where(thread)).host === "sleeper");
    return page;
  };

  const trouble = async () => {
    await refused;
    const page = await open(all, "desktop", { ...NETWORK, connected: false }, { theme: "light" });
    await page.goto(at(other));
    check("a thread that could not start says so", await page.until("document.querySelector('[data-environment-status=error]')", 30_000));
    await page.click("[data-environment-status]");
    check("and its menu says why", await page.until(`${MENU}?.querySelector('[data-environment-trouble]')?.textContent.includes('refuses could not be reached')`, 10_000));
    check("Tailscale that is off is named", await page.until(says("linux-box", "isn't connected on this computer"), 10_000));
    check("and what it knew before doesn't count", !(await page.ev(`/Online|Offline/.test(${MENU}.textContent)`)));
    await shot(page, "machines-trouble-light.jpg");
    return page;
  };

  const typed = async () => {
    const place = { kind: "ssh", host: "me@typed.example.com", port: 2222, folder: "/srv/work" };
    await api("PUT", `/api/threads/${own.id}/environment`, { environment: place });
    const page = await open(all, "phone", null);
    await page.goto(at(own));
    await page.until("document.querySelector('[data-environment-status]')", 15_000);
    await page.click("[data-environment-status]");
    check("a computer that was typed in is in the list", await page.until(`${row(place.host)}?.getAttribute('aria-checked') === 'true' && ${says(place.host, "Not in ~/.ssh/config")}`, 10_000));
    check("without an answer about the network, nothing is claimed", (await page.until(`${MENU} && !${MENU}.querySelector('[role=status]')`, 10_000)) && !(await page.ev(`/Online|Offline/.test(${MENU}.textContent)`)));
    check("the menu fits on a phone", await page.ev(`(() => { const all = [${MENU}, ...${MENU}.querySelectorAll('button, p, span')].map((one) => one.getBoundingClientRect()); return all.every((box) => box.left >= 0 && box.right <= innerWidth); })()`));
    await shot(page, "machines-phone.jpg");
    await page.click(`[data-environment-host="${place.host}"]`);
    await page.until(`!${MENU}`, 10_000);
    const now = await where(own);
    check("choosing it again keeps its port and folder", now.port === 2222 && now.folder === "/srv/work", now);
    return page;
  };

  const settings = async () => {
    await api("PUT", `/api/projects/${project.id}/environments/default`, { environment: { kind: "ssh", host: "sleeper" } });
    const page = await open(all, "laptop", NETWORK);
    await page.goto(at(own));
    await page.until("document.querySelector('[data-open-settings]')", 15_000);
    await page.click("[data-open-settings]");
    await page.until("document.querySelector('[data-settings-tab=harness]')", 10_000);
    await page.click("[data-settings-tab=harness]");
    const hint = `document.querySelector('[data-setting="Computer"]')?.textContent`;
    check("settings warn when new threads start on one that is off", await page.until(`${hint}?.includes('Linux · Offline. Turn it on')`, 10_000), await page.ev(hint));
    await page.ev("document.querySelector('[data-environment-default]').scrollIntoView({ block: 'center' })");
    await shot(page, "machines-settings.jpg");
    return page;
  };

  try {
    // One after the other: Chrome draws only the page in front.
    const pages = [await desktop(), await trouble(), await typed(), await settings()];
    const errors = pages.flatMap((page) => page.errors);
    check("no page errors", errors.length === 0, errors.join("; "));
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
}
