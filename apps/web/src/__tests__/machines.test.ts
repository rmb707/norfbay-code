// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { hostFacts, type Network, type SshHost } from "../machines";

const host = (name: string, address: string | null = null): SshHost => ({ name, address, user: null });
const peer = (name: string, tailscale_ip: string, os: string, online: boolean) => ({ dns_name: `${name}.example.ts.net`, tailscale_ip, os, online });
const network: Network = {
  connected: true,
  self_ip: "100.64.0.1",
  self_dns: "desk.example.ts.net",
  self_os: "macos",
  peers: [peer("linux-box", "100.64.0.5", "linux", true), peer("pc", "100.64.0.6", "windows", true), peer("sleeper", "100.64.0.7", "linux", false)],
};
const online = (one: SshHost, on: Network | null = network) => hostFacts(one, on, []).online;

test("a computer is found by its address, its name on Tailscale, or the short form of that", () => {
  for (const one of [host("a", "100.64.0.5"), host("a", "Linux-Box.example.ts.net."), host("linux-box"), host("me@linux-box")]) {
    expect(hostFacts(one, network, [])).toEqual({ os: "Linux", role: null, online: true, unmet: [] });
  }
  expect(hostFacts(host("a", "desk"), network, [])).toMatchObject({ os: "macOS", online: true, unmet: [] });
});

test("nothing is said about a computer that nobody knows", () => {
  const nothing = { os: null, role: null, online: null, unmet: [] };
  // The name somebody gave it in a file is not its address, and neither is part of another name.
  for (const one of [host("linux-box", "192.0.2.9"), host("linux"), host("linux-box.example.com"), host("a", "100.63.0.5"), host("a", "100.128.0.5")]) {
    expect(hostFacts(one, network, [])).toEqual(nothing);
  }
  expect(hostFacts(host("a", "100.64.0.5"), null, [])).toEqual(nothing);
  // The short name of a computer that somebody shared from their own network leads nowhere here.
  const shared = { ...network, peers: [{ ...peer("theirs", "100.64.0.8", "linux", true), dns_name: "theirs.other.ts.net" }] };
  expect(online(host("theirs"), shared)).toBeNull();
  expect(online(host("theirs.other.ts.net"), shared)).toBe(true);
  // An address that was added by hand always counts as online, and has no name.
  const byHand = { ...network, peers: [{ dns_name: "", tailscale_ip: "http://192.0.2.9:7337", os: "manual", online: true }] };
  expect(online(host("a", "192.0.2.9"), byHand)).toBeNull();
});

test("what an agent would be missing is said", () => {
  const unmet = (one: SshHost, on = network) => hostFacts(one, on, []).unmet;
  expect(unmet(host("sleeper"))).toEqual(["Turn it on before your next message."]);
  expect(unmet(host("pc"))[0]).toContain("Agents need macOS or Linux");
  expect(unmet(host("a", "100.64.0.99"))[0]).toContain("no computer with this address");
  expect(unmet(host("a", "old.example.ts.net"))[0]).toContain("no computer with this address");
  // While Tailscale is off, what it said about the others last doesn't count.
  const off = { ...network, connected: false };
  expect(unmet(host("a", "100.64.0.5"), off)).toEqual(["Its address is on Tailscale, which isn't connected on this computer."]);
  expect(online(host("a", "100.64.0.5"), off)).toBeNull();
});

test("the owner's own list says what a computer is for", () => {
  const listed = [{ id: "mac", os: "macos", role: "" }, { id: "Studio", os: "windows", role: " Graphics " }];
  expect(hostFacts(host("studio", "192.0.2.9"), network, listed)).toMatchObject({ os: "Windows", role: "Graphics", online: null });
  expect(hostFacts(host("mac", "192.0.2.9"), network, listed)).toMatchObject({ os: null, role: null });
});
