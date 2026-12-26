// @ts-nocheck Bun runs this and has types for the modules below. The app itself doesn't install them.
import { afterEach, beforeEach, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { gunzipSync } from "node:zlib";
import { checkEvidence, proofInWords, ProofError, proveMachines, settle, type MachineVerdict } from "../machineProof";

const ROOT = join(import.meta.dir, "../../../../..");
/** What the router really collected on December 24, 2026. The Rust tests use the same files. */
const recorded = (model: string) => new Uint8Array(gunzipSync(readFileSync(join(ROOT, `crates/nb-attest/tests/evidence/${model}.json.gz`))));
const NOW = 1_798_100_398;

const realNow = Date.now;
let now = NOW * 1000;
beforeEach(() => {
  now = NOW * 1000;
  Date.now = () => now;
});
afterEach(() => void (Date.now = realNow));

const questionFor = (evidence: Uint8Array) => {
  const { nonces, machines } = JSON.parse(new TextDecoder().decode(evidence)) as { nonces: string[]; machines: { key: string }[] };
  return { key: machines[0].key, nonce: nonces[0], now: NOW };
};

test("the WebAssembly was built from the sources next to it", () => {
  const files = (folder: string): string[] =>
    readdirSync(join(ROOT, folder), { withFileTypes: true }).flatMap((entry) => {
      if (entry.name.startsWith(".") || entry.name === "Cargo.lock" || entry.name === "target") return [];
      return entry.isDirectory() ? files(join(folder, entry.name)) : [relative(ROOT, join(ROOT, folder, entry.name))];
    });
  const hash = (data: string | Uint8Array) => createHash("sha256").update(data).digest("hex");
  const all = ["crates/nb-attest/Cargo.toml", ...files("crates/nb-attest/src"), ...files("third_party")].sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)));
  const list = all.map((file) => `${hash(readFileSync(join(ROOT, file)))}  ${file}\n`).join("");
  // If this fails, run scripts/attest-wasm.sh.
  expect(readFileSync(join(import.meta.dir, "../nb_attest.sources"), "utf8").trim()).toBe(hash(list));
});

test("real machines pass, and nothing else does", async () => {
  for (const [model, words] of [
    ["qwen3.8-27b", "2 locked machines (Intel TDX, 8 NVIDIA GH100 cards), with software that NEAR has made public. Intel's proof doesn't show that the cards are in these machines. A program beside the model was put together on the machine, so nobody else can check exactly what is in it."],
    [
      "kimi-k3.1-pro",
      "2 locked machines (AMD SEV-SNP, 16 NVIDIA GB100 cards), with software that NEAR has made public. AMD's proof doesn't show which server gave the machines their key.",
    ],
  ]) {
    const evidence = recorded(model);
    const question = questionFor(evidence);
    const answer = (await checkEvidence(evidence, question)) as { verdict: MachineVerdict };
    expect(proofInWords(answer.verdict)).toBe(words);
    for (const wrong of [{ nonce: "0".repeat(64) }, { key: "0".repeat(64) }, { now: NOW + 7_200 }]) {
      expect(await checkEvidence(evidence, { ...question, ...wrong })).toMatchObject({ refusal: { kind: "unproven" } });
    }
    expect(await checkEvidence(evidence.slice(1), question)).toMatchObject({ refusal: { kind: "unproven" } });
  }
});

test("software that is too new for the list is looked up on GitHub", async () => {
  const read = (name: string) => JSON.parse(new TextDecoder().decode(recorded(name)));
  // This machine ran a setup before NEAR's list had it.
  const evidence = { ...read("qwen3.8-27b"), software: read("older-list") };
  evidence.machines.shift();
  const bytes = new TextEncoder().encode(JSON.stringify(evidence));
  const realFetch = globalThis.fetch;
  const asked: string[] = [];
  let online = false;
  const commit = (at: number) => String(at).padStart(40, "0");
  globalThis.fetch = (async (input: string | URL, init?: RequestInit) => {
    const address = String(input);
    if (!address.startsWith("https://")) return realFetch(input, init);
    asked.push(address);
    expect(init).toMatchObject({ credentials: "omit", referrerPolicy: "no-referrer" });
    if (!online) throw new TypeError("offline");
    const file = address.match(/^https:\/\/raw\.githubusercontent\.com\/nearai\/cvm-compose-files\/(\d{40})\/prod\/qwen3\.8-27b-sglang-tp1\.yaml$/);
    if (file) return new Response(evidence.setups[Number(file[1])]);
    expect(address).toBe("https://api.github.com/repos/nearai/cvm-compose-files/commits?sha=main&path=prod/qwen3.8-27b-sglang-tp1.yaml&per_page=12");
    return new Response(JSON.stringify(evidence.setups.map((_: string, at: number) => ({ sha: commit(at) }))));
  }) as typeof fetch;
  try {
    const refused = { refusal: { kind: "unlisted", reason: expect.stringContaining("NEAR’s public list doesn’t have the setup") } };
    expect(await settle(bytes, questionFor(bytes))).toMatchObject(refused);
    online = true;
    // It isn't asked again at once.
    expect(await settle(bytes, questionFor(bytes))).toMatchObject(refused);
    expect(asked.length).toBe(1);
    now += 5 * 60_000;
    expect(await settle(bytes, questionFor(bytes))).toMatchObject({ verdict: { open: ["cards", "new"] } });
    const count = asked.length;
    expect(count).toBeGreaterThan(2);
    // Only the changes can be different later, not the files in them.
    now += 23 * 60 * 60_000;
    expect(await settle(bytes, questionFor(bytes))).toMatchObject({ verdict: {} });
    expect(asked.length).toBe(count + 1);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test("each try has a random number of its own, and its answer counts for a while", async () => {
  const nonces: string[] = [];
  const ask = async (nonce: string) => {
    nonces.push(nonce);
    return recorded("kimi-k3.1-pro");
  };
  // Recorded evidence never answers a new number.
  const prove = () => proveMachines("https://router.example.com", "near/kimi-k3.1-pro", "aa", ask).then(() => null, (error: unknown) => error);
  const refusal = (await prove()) as Error;
  expect(refusal).toBeInstanceOf(ProofError);
  expect(refusal.message).toBe("near/kimi-k3.1-pro couldn't prove that it runs on locked hardware with public software, so nothing was sent. The proof doesn’t answer this device.");
  now += 59_000;
  await prove();
  expect(nonces.length).toBe(1);
  now += 1_000;
  await prove();
  now -= 1;
  await prove();
  expect(nonces.length).toBe(3);
  expect(new Set(nonces).size).toBe(3);
  expect(nonces.every((nonce) => /^[0-9a-f]{64}$/.test(nonce))).toBe(true);
});

test("no proof is not a refusal, and the next message asks again", async () => {
  let asked = 0;
  const prove = () =>
    proveMachines("https://router.example.com", "near/qwen3.8-27b", "aa", () => {
      asked += 1;
      return Promise.reject(new TypeError("offline"));
    });
  for (const count of [1, 2]) {
    expect(await prove().catch((error: unknown) => error)).toBeInstanceOf(TypeError);
    expect(asked).toBe(count);
  }
});
