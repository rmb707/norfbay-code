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
