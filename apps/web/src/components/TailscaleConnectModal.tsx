import { ChevronRight } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import {
  getActiveMachine,
  isHostedWebOrigin,
  listSavedMachines,
  removeSavedMachine,
  requestPairing,
  saveMachine,
  showMachine,
  validateMachineUrl,
} from "../daemonTransport";
import type { DiscoveredTailscaleMachine, SavedMachine } from "../web/contracts";
import {
  TAILSCALE_KEYS_DEEP_LINK,
  connectPairedMachine,
  discoverMachinesWithTailscaleKey,
  listMachinesFromComputer,
  openMachineDirect,
  pairingWorks,
  probeLocalDaemon,
  probeTailscaleMachines,
} from "../web/tailscaleAuth";
import { Modal } from "./Modal";
import { ActionButton, ActionLink, ConfirmButton, Loading, TextField, useAction } from "./NBRouterWalletModal";
import { SettingsGroup, SettingsRow } from "./SettingsRows";

type Choose = (machine: DiscoveredTailscaleMachine) => void;

/**
 * The website stays where it is and shows the chosen computer, asking that computer first when they
 * aren't paired. In the desktop app the computer's own page opens beside it.
 */
async function choose(machine: DiscoveredTailscaleMachine): Promise<void> {
  if (!isHostedWebOrigin()) return openMachineDirect(machine);
  const local = machine.url.startsWith("http://");
  const saved = saveMachine({ label: machine.name, url: machine.url, os: machine.os, source: local ? "local" : "tailscale" });
  if (await pairingWorks(saved)) showMachine(saved.id);
  else requestPairing(saved.url);
}

/** Mounted only while open, so a Tailscale token typed here is forgotten on close. */
export function TailscaleConnectModal({ onClose }: { onClose: () => void }) {
  const website = isHostedWebOrigin();
  const [saved, setSaved] = useState(() => (website ? listSavedMachines() : []));
  const active = website ? getActiveMachine() : null;
  const { busy, run, notice } = useAction();
  const onChoose: Choose = (machine) => void run("choose", () => choose(machine));
  const remove = (id: string) => {
    removeSavedMachine(id);
    if (id === active?.id) window.location.reload();
    else setSaved(listSavedMachines());
  };
  return (
    <Modal title="Connect a computer" onClose={onClose} wide>
      <div data-tailscale-connect="true" className="space-y-5">
        {busy && <Loading>Connecting…</Loading>}
        {notice}
        {saved.length > 0 && (
          <SavedComputers machines={saved} activeId={active?.id ?? null} onOpen={(machine) => onChoose(machineAt(machine.url, machine.label))} onRemove={remove} />
        )}
        {website && !active ? (
          <>
            <DirectAddress website onChoose={onChoose} />
            <ThisComputer onChoose={onChoose} />
            <FindWithToken onChoose={onChoose} />
          </>
        ) : (
          <>
            <OtherComputers known={saved} onChoose={onChoose} />
            <DirectAddress website={website} onChoose={onChoose} />
          </>
        )}
      </div>
    </Modal>
  );
}

/** A computer known only by its address. */
function machineAt(url: string, label?: string): DiscoveredTailscaleMachine {
  const { hostname } = new URL(url);
  const name = label || hostname.split(".")[0];
  return { id: url, name, hostname: name, dnsName: hostname, url, os: "", online: true, nbCodeStatus: "checking" };
}

function ThisComputer({ onChoose }: { onChoose: Choose }) {
  const [found, setFound] = useState<DiscoveredTailscaleMachine | null>(null);
  const { busy, run, notice } = useAction();
  const find = () =>
    run("find", async () => {
      setFound(null);
      const machine = await probeLocalDaemon();
      if (!machine) throw new Error("NB Code didn't answer on this computer. Open the app, then try again.");
      setFound(machine);
    });
  return (
    <div className="space-y-2">
      <SettingsGroup title="This computer">
        <SettingsRow label="Is NB Code installed here?" hint="Your browser may ask to connect to apps on this device.">
          <ActionButton data-find-local="true" busy={!!busy} onClick={() => void find()}>
            Find this computer
          </ActionButton>
        </SettingsRow>
        {found && <MachineRow machine={found} onChoose={onChoose} />}
      </SettingsGroup>
      {notice}
    </div>
  );
}

/** A list of computers whose rows update as each one answers. */
function useComputers() {
  const [machines, setMachines] = useState<DiscoveredTailscaleMachine[] | null>(null);
  const check = useCallback(async (machine: DiscoveredTailscaleMachine) => {
    const show = (next: DiscoveredTailscaleMachine) => setMachines((all) => all?.map((other) => (other.id === next.id ? next : other)) ?? null);
    show({ ...machine, nbCodeStatus: "checking" });
    await probeTailscaleMachines([machine], show);
  }, []);
  const load = useCallback(
    async (find: () => Promise<DiscoveredTailscaleMachine[]>) => {
      setMachines(null);
      const found = await find();
      setMachines([...found].sort((a, b) => Number(b.online) - Number(a.online) || a.name.localeCompare(b.name)));
      for (const machine of found) if (machine.online) void check(machine);
    },
    [check],
  );
  return { machines, load, check };
}

function ComputerList({ machines, onChoose, onCheck }: { machines: DiscoveredTailscaleMachine[]; onChoose: Choose; onCheck: (machine: DiscoveredTailscaleMachine) => Promise<void> }) {
  return (
    <SettingsGroup title="On your Tailscale network">
      {machines.length === 0 && <p className="px-3.5 py-3 text-[12px] text-[var(--fg-subtle)]">There are no other computers here yet.</p>}
      {machines.map((machine) => (
        <MachineRow key={machine.id} machine={machine} onChoose={onChoose} onCheck={onCheck} />
      ))}
    </SettingsGroup>
  );
}

/** The computer in use already knows the others, so nothing has to be typed. */
function OtherComputers({ known, onChoose }: { known: SavedMachine[]; onChoose: Choose }) {
  const { machines, load, check } = useComputers();
  const { busy, run, notice } = useAction();
  const find = useCallback(() => run("find", () => load(listMachinesFromComputer)), [run, load]);
  useEffect(() => void find(), [find]);
  const listed = new Set(known.map((machine) => new URL(machine.url).hostname));
  return (
    <div data-other-computers="true" className="space-y-2">
      {busy && !machines && <Loading>Finding your computers…</Loading>}
      {notice}
      {notice && <ActionButton onClick={() => void find()}>Try again</ActionButton>}
      {machines && <ComputerList machines={machines.filter((machine) => !listed.has(machine.dnsName))} onChoose={onChoose} onCheck={check} />}
    </div>
  );
}

function FindWithToken({ onChoose }: { onChoose: Choose }) {
  const [token, setToken] = useState("");
  const { machines, load, check } = useComputers();
  const { busy, run, notice } = useAction();
  const find = () =>
    run("find", () =>
      load(async () => {
        const key = token.trim();
        if (!key.startsWith("tskey-api-")) throw new Error("A Tailscale API access token starts with tskey-api-");
        setToken("");
        return discoverMachinesWithTailscaleKey(key);
      }),
    );
  return (
    <details data-find-with-token="true" className="group">
      <summary className="flex min-h-8 touch:min-h-11 cursor-pointer list-none items-center gap-1.5 px-1 text-[13px] font-semibold text-[var(--fg)] [&::-webkit-details-marker]:hidden">
        <ChevronRight className="h-3.5 w-3.5 text-[var(--fg-subtle)] transition-transform group-open:rotate-90" />
        Don't know the address?
      </summary>
      <div className="space-y-2">
        <SettingsGroup>
          <SettingsRow label="1. Create an API access token" hint="You need to be an owner or admin of your Tailscale network. Choose the shortest expiry, 1 day.">
            <ActionLink href={TAILSCALE_KEYS_DEEP_LINK}>Open Tailscale</ActionLink>
          </SettingsRow>
          <form
            className="space-y-2.5 px-3.5 py-3"
            onSubmit={(event) => {
              event.preventDefault();
              void find();
            }}
          >
            <div className="flex flex-wrap items-end gap-2">
              <TextField
                label="2. Paste it here"
                mono
                type="password"
                value={token}
                placeholder="tskey-api-…"
                data-tailscale-token="true"
                onChange={(event) => setToken(event.target.value)}
              />
              <ActionButton type="submit" data-find-computers="true" busy={!!busy} disabled={!token.trim()}>
                Find my computers
              </ActionButton>
            </div>
            <p data-token-warning="true" className="text-[11.5px] leading-relaxed text-[var(--fg-muted)]">
              Tailscale API tokens have full access to your tailnet. NB Code uses it once to list your computers, never saves it, and you can revoke it right after.
            </p>
          </form>
        </SettingsGroup>
        {notice}
        {machines && <ComputerList machines={machines} onChoose={onChoose} onCheck={check} />}
      </div>
    </details>
  );
}

function MachineRow({
  machine,
  onChoose,
  onCheck,
}: {
  machine: DiscoveredTailscaleMachine;
  onChoose: Choose;
  onCheck?: (machine: DiscoveredTailscaleMachine) => Promise<void>;
}) {
  const [helping, setHelping] = useState(false);
  const ready = machine.online && machine.nbCodeStatus === "ready";
  const blocked = machine.online && (machine.nbCodeStatus === "needs_serve" || machine.nbCodeStatus === "unreachable");
  return (
    <div data-machine-row={machine.name} data-machine-status={machine.online ? machine.nbCodeStatus : "offline"}>
      <SettingsRow
        label={machine.name}
        hint={
          <>
            {machine.os && <span>{machine.os} · </span>}
            {machine.owner && <span>{machine.owner} · </span>}
            <span className="font-mono break-all">{new URL(machine.url).host}</span>
          </>
        }
      >
        {ready && (
          <>
            <span className="rounded-full bg-[var(--success)]/12 px-2 py-0.5 text-[11px] font-medium text-[var(--success)]">Ready</span>
            <ActionButton tone="primary" aria-label={`Connect ${machine.name}`} onClick={() => onChoose(machine)}>Connect</ActionButton>
          </>
        )}
        {blocked && (
          <ActionButton aria-expanded={helping} onClick={() => setHelping(!helping)}>Enable remote access</ActionButton>
        )}
        {!machine.online && <span className="text-[11px] text-[var(--fg-subtle)]">Offline</span>}
        {machine.online && machine.nbCodeStatus === "checking" && <Loading>Checking…</Loading>}
      </SettingsRow>
      {blocked && helping && (
        <div className="space-y-2.5 px-3.5 pb-3 text-[12px] leading-relaxed text-[var(--fg-muted)]">
          <p>
            On {machine.name}, open NB Code and go to Settings, Computers, Remote browser access. Choose Turn on, then check again here. This device also needs to be signed in to the same Tailscale network.
          </p>
          <div className="flex flex-wrap gap-2">
            {onCheck && <ActionButton onClick={() => void onCheck(machine)}>Check again</ActionButton>}
            <ActionButton onClick={() => onChoose(machine)}>Try anyway</ActionButton>
          </div>
        </div>
      )}
    </div>
  );
}

/** Reads a pairing link, whichever order its two parts were named in. Null when the text isn't one. */
function readPairLink(text: string): { address: string; token: string } | null {
  try {
    const parts = new URLSearchParams(new URL(text).hash.slice(1));
    const address = parts.get("connect") ?? parts.get("machine");
    const token = parts.get("token") ?? parts.get("pair");
    return address && token ? { address, token } : null;
  } catch {
    return null;
  }
}

/** An address, or a whole pairing link made in Settings on that computer. */
function DirectAddress({ website, onChoose }: { website: boolean; onChoose: Choose }) {
  const [address, setAddress] = useState("");
  const { busy, run, notice } = useAction();
  const connect = () =>
    run("connect", async () => {
      const link = website ? readPairLink(address.trim()) : null;
      const typed = link?.address ?? address.trim();
      const url = validateMachineUrl(typed.includes("://") ? typed : `https://${typed}`);
      if (!url) throw new Error("Enter your computer's Tailscale address. It ends in .ts.net");
      if (link) showMachine((await connectPairedMachine(url, link.token)).id);
      else onChoose(machineAt(url));
    });
  return (
    <div data-direct-address="true" className="space-y-2">
      <SettingsGroup
        title="Computer address"
        hint={website ? "Find it on that computer in NB Code: Settings, Computers, Remote browser access. This device has to be on the same Tailscale network." : "NB Code opens at that computer's own address."}
      >
        <form
          className="flex flex-wrap items-end gap-2 px-3.5 py-3"
          onSubmit={(event) => {
            event.preventDefault();
            void connect();
          }}
        >
          <TextField
            label={website ? "Address or pairing link" : "Address"}
            mono
            inputMode="url"
            value={address}
            placeholder="my-computer.example.ts.net"
            data-machine-address="true"
            onChange={(event) => setAddress(event.target.value)}
          />
          <ActionButton type="submit" tone="primary" data-connect-address="true" busy={!!busy} disabled={!address.trim()}>
            Connect
          </ActionButton>
        </form>
      </SettingsGroup>
      {notice}
    </div>
  );
}

function SavedComputers({
  machines,
  activeId,
  onOpen,
  onRemove,
}: {
  machines: SavedMachine[];
  activeId: string | null;
  onOpen: (machine: SavedMachine) => void;
  onRemove: (id: string) => void;
}) {
  const paired = machines.some((machine) => machine.pairToken);
  return (
    <SettingsGroup
      title="Saved computers"
      hint={paired ? "Removing a paired computer only forgets it here. To end the pairing, revoke it in Settings on that computer." : undefined}
    >
      {machines.map((machine) => (
        <div key={machine.id} data-saved-machine={machine.id}>
          <SettingsRow label={machine.label} hint={<span className="font-mono break-all">{new URL(machine.url).host}</span>}>
            {machine.id === activeId ? (
              <span className="rounded-full bg-[var(--success)]/12 px-2 py-0.5 text-[11px] font-medium text-[var(--success)]">Connected</span>
            ) : (
              <ActionButton aria-label={`Connect ${machine.label}`} onClick={() => onOpen(machine)}>Connect</ActionButton>
            )}
            <ConfirmButton label="Remove" name={machine.label} busy={false} disabled={false} onConfirm={() => onRemove(machine.id)} />
          </SettingsRow>
        </div>
      ))}
    </SettingsGroup>
  );
}
