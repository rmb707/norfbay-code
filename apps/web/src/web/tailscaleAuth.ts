/**
 * Finds the owner's computers on their Tailscale network and connects to them.
 *
 * A connected computer lists the others itself. Before that, someone types an address or lists them
 * once with a Tailscale token. "Sign in with Tailscale" isn't possible for a public website: a
 * Tailscale OAuth app only works for people on the tailnet that made it.
 */
import { isHostedWebOrigin, isPairToken, saveMachine, validateMachineUrl } from "../daemonTransport";
import type { DiscoveredTailscaleMachine, SavedMachine } from "./contracts";

export const TAILSCALE_KEYS_DEEP_LINK = "https://login.tailscale.com/admin/settings/keys";

const PROBE_TIMEOUT_MS = 6_000;
const RETRY_AFTER_MS = 600;
const DAEMON_PORT = 7337;
const LOCAL_URL = `http://127.0.0.1:${DAEMON_PORT}`;

const HAS_NO_NB_CODE = /^(?:ios|ipados|android|tvos)$/i;

interface TailscalePeer {
  hostname: string;
  dns_name: string;
  os: string;
  online: boolean;
  same_owner: boolean;
}

type MachineList = { machines?: DiscoveredTailscaleMachine[]; error?: string };

/** Keeps only computers whose address is safe to open. */
function readMachines(answer: MachineList | null): DiscoveredTailscaleMachine[] {
  if (answer?.error) throw new Error(answer.error);
  if (!Array.isArray(answer?.machines)) throw new Error("Couldn't read the list of computers. Try again.");
  return answer.machines.filter((machine) => validateMachineUrl(machine.url) === machine.url);
}

/** The owner's other computers, as seen by the one NB Code is running on. Other people's are left out. */
export async function listMachinesFromComputer(): Promise<DiscoveredTailscaleMachine[]> {
  const response = await fetch("/api/tailscale/status?refresh=true");
  const answer = (await response.json().catch(() => null)) as { connected?: boolean; peers?: TailscalePeer[] } | null;
  if (!response.ok || !answer?.connected) throw new Error("Turn on Tailscale on this computer to see your other computers.");
  const machines = (answer.peers ?? []).filter((peer) => peer.same_owner).map((peer): DiscoveredTailscaleMachine => {
    const dnsName = peer.dns_name.toLowerCase().replace(/\.$/, "");
    return {
      id: dnsName,
      name: dnsName.split(".")[0],
      hostname: peer.hostname,
      dnsName,
      url: `https://${dnsName}`,
      os: peer.os,
      online: peer.online,
      nbCodeStatus: peer.online ? "checking" : "unreachable",
    };
  });
  return readMachines({ machines }).filter((machine) => !HAS_NO_NB_CODE.test(machine.os));
}

/** Lists the tailnet's computers. The website passes the key on to Tailscale once and keeps nothing. */
export async function discoverMachinesWithTailscaleKey(apiKey: string): Promise<DiscoveredTailscaleMachine[]> {
  const response = await fetch("/api/tailscale/devices", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ apiKey: apiKey.trim() }),
  });
  return readMachines((await response.json().catch(() => null)) as MachineList | null);
}

/** Whether a computer still accepts the pairing saved for it. Fails when the computer can't be reached at all. */
export async function pairingWorks(machine: SavedMachine): Promise<boolean> {
  if (!machine.pairToken) return false;
  try {
    await connectPairedMachine(machine.url, machine.pairToken);
    return true;
  } catch (error) {
    // With web access off the computer hides its answer, so ask only whether something is there.
    if ((await answers(machine.url)) !== "yes") throw error;
    return false;
  }
}

type Answer = "yes" | "refused" | "silent";

/** Whether anything answers there. The computer hides what it is until this website is paired. */
async function answers(url: string): Promise<Answer> {
  if (!isHostedWebOrigin()) {
    // A computer's own page may only talk to that computer, so NB Code there looks instead.
    const response = await fetch(`/api/tailscale/answers?url=${encodeURIComponent(url)}`);
    return response.ok ? ((await response.json()) as { answer: Answer }).answer : "silent";
  }
  const signal = AbortSignal.timeout(PROBE_TIMEOUT_MS);
  try {
    await fetch(`${url}/`, { mode: "no-cors", cache: "no-store", credentials: "omit", referrerPolicy: "no-referrer", signal });
    return "yes";
  } catch {
    return signal.aborted ? "silent" : "refused";
  }
}

/** Looks for NB Code on the computer the browser runs on. Call it only on a click: browsers ask first. */
export async function probeLocalDaemon(): Promise<DiscoveredTailscaleMachine | null> {
  if ((await answers(LOCAL_URL)) !== "yes") return null;
  return {
    id: LOCAL_URL,
    name: machineLabel(LOCAL_URL),
    hostname: "localhost",
    dnsName: "127.0.0.1",
    url: LOCAL_URL,
    os: "",
    online: true,
    nbCodeStatus: "ready",
  };
}

async function probeMachine(machine: DiscoveredTailscaleMachine): Promise<DiscoveredTailscaleMachine> {
  const url = validateMachineUrl(machine.url);
  if (!url || !machine.online) return { ...machine, nbCodeStatus: "unreachable" };
  // NB Code is either at the plain address or, when something else already is, on its own port.
  const ownPort = new URL(url);
  ownPort.port = String(DAEMON_PORT);
  const [plain, own] = await Promise.all([answers(url), answers(ownPort.origin)]);
  if (own === "yes") return { ...machine, url: ownPort.origin, nbCodeStatus: "ready" };
  if (plain === "yes") return { ...machine, url, nbCodeStatus: "ready" };
  return { ...machine, nbCodeStatus: plain === "refused" || own === "refused" ? "needs_serve" : "unreachable" };
}

/** Checks which computers can be opened from here. `onUpdate` gets each one as soon as it answers. */
export function probeTailscaleMachines(
  machines: DiscoveredTailscaleMachine[],
  onUpdate?: (machine: DiscoveredTailscaleMachine) => void,
): Promise<DiscoveredTailscaleMachine[]> {
  return Promise.all(
    machines.map(async (machine) => {
      const checked = await probeMachine(machine);
      onUpdate?.(checked);
      return checked;
    }),
  );
}

/** Opens the computer's own address in a new tab. */
export function openMachineDirect(machine: Pick<DiscoveredTailscaleMachine, "url">): void {
  const url = validateMachineUrl(machine.url);
  if (!url) throw new Error("That isn't a Tailscale address, so NB Code didn't open it.");
  window.open(url, "_blank", "noopener,noreferrer");
}

/** A short name for a computer known only by its address. */
export function machineLabel(url: string): string {
  const { hostname } = new URL(url);
  return hostname.endsWith(".ts.net") ? hostname.split(".")[0] : "This computer";
}

/** Checks that a computer accepts this pairing, then saves it. */
export async function connectPairedMachine(url: string, pairToken: string): Promise<SavedMachine> {
  const base = validateMachineUrl(url);
  if (!base) throw new Error("Enter your computer's Tailscale address. It ends in .ts.net");
  if (!isPairToken(pairToken)) throw new Error("That pairing token isn't complete. Copy the whole link from your computer.");
  const ask = () =>
    fetch(`${base}/api/tailscale/discover`, {
      headers: { "X-NB-Pair-Token": pairToken },
      cache: "no-store",
      credentials: "omit",
      referrerPolicy: "no-referrer",
      redirect: "error",
      signal: AbortSignal.timeout(PROBE_TIMEOUT_MS * 2),
    });
  // A browser can drop its first connection to another computer, so one that fails at once is tried again.
  const response = await ask()
    .catch(async (error: unknown) => {
      if (error instanceof DOMException) throw error;
      await new Promise((resolve) => window.setTimeout(resolve, RETRY_AFTER_MS));
      return ask();
    })
    .catch(() => {
      throw new Error("That computer didn't answer. Check that it is awake, that remote browser access is on, that this device is signed in to the same Tailscale network, and that your browser lets this website reach your local network.");
    });
  if (response.status === 401) throw new Error("That pairing has ended. Create a new pairing link on your computer.");
  if (!response.ok) throw new Error(`That computer refused the pairing (HTTP ${response.status}).`);
  return saveMachine({ label: machineLabel(base), url: base, pairToken, source: "pair_link" });
}
