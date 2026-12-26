/**
 * Has the machines of a private model prove what they are before this browser sends them anything. The router only passes
 * the proof on. For software that is newer than NEAR's list, the browser asks GitHub itself. `crates/nb-attest` does the
 * checking, here as WebAssembly: `scripts/attest-wasm.sh` builds it.
 */

/** What the machines have proven. Must match `Verdict` in crates/nb-attest/src/lib.rs. */
export interface MachineVerdict {
  hardware: "intel" | "amd";
  machines: number;
  cards: number;
  cardModels: string[];
  systems: string[];
  /** When NEAR published the list of approved software, in seconds since 1970. */
  listedAt: number;
  /** What the proof can't show. */
  open: ("keyServer" | "cards" | "new" | "built")[];
}

export interface MachineRefusal {
  kind: "unproven" | "unlisted";
  reason: string;
  /** An address on GitHub. The check might pass with what is there. */
  wanted?: string;
}

/** The machines didn't prove themselves, so nothing was sent to them. */
export class ProofError extends Error {}

const LASTS_MS = 60 * 60_000;
/** A refusal is looked at again this soon, because NEAR may have fixed it. */
const REFUSED_FOR_MS = 60_000;

type Answer = { verdict: MachineVerdict } | { refusal: MachineRefusal };
const known = new Map<string, { at: number; answer: Answer }>();

let compiled: Promise<WebAssembly.Module> | null = null;

function load(): Promise<WebAssembly.Module> {
  compiled ??= (async () => {
    const response = await fetch(new URL("./nb_attest.wasm", import.meta.url));
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    return WebAssembly.compile(await response.arrayBuffer());
  })();
  // A lost connection must not stop the next try.
  compiled.catch(() => (compiled = null));
  return compiled;
}

interface Checker {
  memory: WebAssembly.Memory;
  room(length: number): number;
  run(evidence: number, evidenceLength: number, question: number, questionLength: number): number;
}

interface Question {
  key: string;
  nonce: string;
  now: number;
  /** GitHub's answers by address, and nothing where it had none. */
  found?: Record<string, string | null>;
}

/** Checks the evidence for one question. Each check gets an instance of its own, which is thrown away with its memory. */
export async function checkEvidence(evidence: Uint8Array, question: Question): Promise<Answer> {
  const { exports } = await WebAssembly.instantiate(await load());
  const { memory, room, run } = exports as unknown as Checker;
  const write = (bytes: Uint8Array): [number, number] => {
    const at = room(bytes.length) >>> 0;
    new Uint8Array(memory.buffer, at, bytes.length).set(bytes);
    return [at, bytes.length];
  };
  const answer = run(...write(evidence), ...write(new TextEncoder().encode(JSON.stringify(question)))) >>> 0;
  const length = new DataView(memory.buffer).getUint32(answer, true);
  return JSON.parse(new TextDecoder().decode(new Uint8Array(memory.buffer, answer + 4, length))) as Answer;
}

/** Where `wanted` may point to. Nothing about the visitor goes there, only what NEAR's machines run. */
const GITHUB = ["https://api.github.com/", "https://raw.githubusercontent.com/"];
/** More than one check needs. GitHub answers 60 questions an hour for each internet connection. */
const MOST_QUESTIONS = 40;
const ANSWER_LASTS_MS = 5 * 60_000;
/** For what can't change, because its address names the content by a hash. */
const FIXED_LASTS_MS = 24 * 60 * 60_000;
const answers = new Map<string, { at: number; answer: string | null }>();

/** What GitHub has at an address. */
async function lookUp(address: string): Promise<string | null> {
  const last = answers.get(address);
  const age = last ? Date.now() - last.at : 0;
  const fixed = last?.answer != null && /[0-9a-f]{40}/.test(address);
  if (last && age >= 0 && age < (fixed ? FIXED_LASTS_MS : ANSWER_LASTS_MS)) return last.answer;
  let answer: string | null = null;
  try {
    if (GITHUB.some((start) => address.startsWith(start))) {
      const response = await fetch(address, { credentials: "omit", referrerPolicy: "no-referrer", signal: AbortSignal.timeout(15_000) });
      if (response.ok) answer = await response.text();
    }
  } catch {
    // Offline or blocked. The check then says what it couldn't find.
  }
  answers.set(address, { at: Date.now(), answer });
  return answer;
}

/** Checks the evidence, and looks up what the check still wants to know. */
export async function settle(evidence: Uint8Array, question: Question): Promise<Answer> {
  const found: Record<string, string | null> = {};
  for (let asked = 0; ; asked += 1) {
    const answer = await checkEvidence(evidence, { ...question, found });
    const wanted = "refusal" in answer ? answer.refusal.wanted : undefined;
    if (!wanted || asked === MOST_QUESTIONS) return answer;
    found[wanted] = await lookUp(wanted);
  }
}

/**
 * What a model's machines have proven in the last hour, or prove now. `ask` gets the evidence for a random number from
 * the router. Throws `ProofError` when the proof doesn't hold, and whatever `ask` throws when there is none.
 */
export async function proveMachines(place: string, id: string, key: string, ask: (nonce: string) => Promise<Uint8Array>): Promise<MachineVerdict> {
  const slot = `${place} ${id}`;
  const now = Date.now();
  let last = known.get(slot);
  const age = last ? now - last.at : 0;
  // A clock that was set back must not make a proof last longer.
  if (!last || age < 0 || age >= ("verdict" in last.answer ? LASTS_MS : REFUSED_FOR_MS)) {
    const nonce = Array.from(crypto.getRandomValues(new Uint8Array(32)), (byte) => byte.toString(16).padStart(2, "0")).join("");
    const evidence = await ask(nonce);
    let answer: Answer;
    try {
      answer = await settle(evidence, { key, nonce, now: Math.floor(now / 1000) });
    } catch {
      throw new ProofError("This browser couldn't check the model's machines, so nothing was sent. Update it, or reload the page.");
    }
    last = { at: now, answer };
    known.set(slot, last);
  }
  if ("verdict" in last.answer) return last.answer.verdict;
  throw new ProofError(`${id} couldn't prove that it runs on locked hardware with public software, so nothing was sent. ${last.answer.refusal.reason}.`);
}

const GAPS: Record<MachineVerdict["open"][number], string> = {
  keyServer: "AMD's proof doesn't show which server gave the machines their key.",
  cards: "Intel's proof doesn't show that the cards are in these machines.",
  new: "Some of the software is too new for NEAR's signed list, so this browser looked it up in NEAR's public code.",
  built: "A program beside the model was put together on the machine, so nobody else can check exactly what is in it.",
};

/** The proof in a few sentences. Like `in_words` in crates/nb-providers/src/machine_proof.rs. */
export function proofInWords({ hardware, machines, cards, cardModels, open }: MachineVerdict): string {
  const processors = hardware === "intel" ? "Intel TDX" : "AMD SEV-SNP";
  return [
    `${machines === 1 ? "1 locked machine" : `${machines} locked machines`} (${processors}, ${cards} NVIDIA ${cardModels.join(" and ")} ${cards === 1 ? "card" : "cards"}), with software that NEAR has made public.`,
    ...open.map((gap) => GAPS[gap]),
  ].join(" ");
}
