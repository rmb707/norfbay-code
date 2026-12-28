/** A computer a thread can run on. */
export interface Machine {
  id: string;
  label: string;
  os: string;
  online: boolean;
  isLocal: boolean;
}

/** This computer first, then each computer on the tailnet. Phones and tablets can't run threads. */
export function threadMachines(status: {
  self_hostname?: string | null;
  self_os?: string;
  peers?: Array<{ hostname: string; os: string; online: boolean }>;
}): Machine[] {
  const machines: Machine[] = [
    // "mac" is this computer's id whatever it runs: threads are saved with it.
    { id: "mac", label: status.self_hostname || "This computer", os: osLabel(status.self_os || "macos"), online: true, isLocal: true },
  ];
  const seen = new Set(["mac", "localhost", ""]);
  for (const peer of status.peers ?? []) {
    const id = peer.hostname.trim().toLowerCase();
    if (seen.has(id) || /^(ios|ipados|android|tvos)$/i.test(peer.os)) continue;
    seen.add(id);
    machines.push({ id, label: peer.hostname, os: osLabel(peer.os), online: peer.online, isLocal: false });
  }
  return machines;
}

function osLabel(os: string): string {
  const known: Record<string, string> = { windows: "Windows", linux: "Linux", macos: "macOS" };
  return known[os.toLowerCase()] ?? os;
}

/** A computer that `ssh` reaches, from the person's `~/.ssh/config`. */
export interface SshHost {
  name: string;
  address: string | null;
  user: string | null;
}

/** What Tailscale says about this computer and the others. */
export interface Network {
  connected: boolean;
  self_ip?: string | null;
  self_dns?: string | null;
  self_os?: string;
  peers: Array<{ dns_name: string; tailscale_ip: string; os: string; online: boolean }>;
}

/** What is known about a computer before anything connects to it. */
export interface HostFacts {
  os: string | null;
  /** What its owner uses it for. */
  role: string | null;
  /** `null` when nobody can say. */
  online: boolean | null;
  /** What an agent there would be missing. */
  unmet: string[];
}

/** Compares what `~/.ssh/config` says with Tailscale and the computers in `fleet.json`. It connects to nothing. */
export function hostFacts(host: SshHost, network: Network | null, listed: Array<{ id: string; os: string; role?: string }>): HostFacts {
  const address = (host.address ?? host.name).replace(/^.*@/, "").replace(/^\[|\]$/g, "").replace(/\.$/, "").toLowerCase();
  // In the person's own network, the first part of a computer's name is enough.
  const names = [address, address + (network?.self_dns ?? "").toLowerCase().replace(/^[^.]*/, "")];
  const isAt = (ip?: string | null, dns?: string | null) => address === ip || Boolean(dns && names.includes(dns.toLowerCase()));
  const isHere = Boolean(network?.connected) && isAt(network?.self_ip, network?.self_dns);
  const peer = network?.connected ? network.peers.find((one) => isAt(one.tailscale_ip, one.dns_name)) : undefined;
  // "mac" in that list is this computer.
  const entry = listed.find((one) => one.id !== "mac" && one.id.toLowerCase() === host.name.toLowerCase());
  const os = isHere ? network?.self_os : (peer?.os ?? entry?.os);
  const online = isHere || (peer?.online ?? null);

  const unmet: string[] = [];
  if (network && online === null && isOnTailscale(address)) {
    unmet.push(network.connected ? "Your Tailscale network has no computer with this address." : "Its address is on Tailscale, which isn't connected on this computer.");
  }
  if (online === false) unmet.push("Turn it on before your next message.");
  if (os?.toLowerCase() === "windows") unmet.push("It runs Windows. Agents need macOS or Linux there, such as WSL.");
  return { os: os ? osLabel(os) : null, role: entry?.role?.trim() || null, online, unmet };
}

/** Whether only Tailscale leads to an address: its own names, and 100.64.0.0/10. */
function isOnTailscale(address: string): boolean {
  const [, second] = address.match(/^100\.(\d{1,3})\.\d{1,3}\.\d{1,3}$/) ?? [];
  return address.endsWith(".ts.net") || (Number(second) >= 64 && Number(second) <= 127);
}
